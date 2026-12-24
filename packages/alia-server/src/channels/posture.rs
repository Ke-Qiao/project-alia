use std::{sync::Arc, time::Duration};

use crate::channels::ChannelRegistry;
use uuid::Uuid;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::ToSchema;

use crate::channels::adapter::{ChannelAction, ChannelAdapter};
use crate::error::{AppError, Result};

// Paired device SensorProvider id. ReadSensor requires the paired server credential.
pub(crate) const SENSOR_ID: &str = "head_posture";
const FRESH_MS: i64 = 10_000;

#[derive(Debug, PartialEq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PostureStatus {
    Fresh,
    Stale,
    NoSample,
    SensorMissing,
    InvalidSample,
}

#[derive(Serialize, ToSchema)]
pub struct DevicePosture {
    pub status: PostureStatus,
    pub sample: Option<PostureSample>,
}

/// Angles from one physical head sensor sample in degrees.
#[derive(Serialize, ToSchema)]
pub struct PostureSample {
    pub pitch: f64,
    pub yaw: f64,
    pub roll: f64,
    pub sensor_id: String,
    pub sampled_at: DateTime<Utc>,
    pub quality: f64,
    pub age_ms: i64,
}

#[derive(Deserialize)]
struct Angles {
    kind: String,
    pitch_deg: f64,
    yaw_deg: f64,
    roll_deg: f64,
}

impl DevicePosture {
    fn empty(status: PostureStatus) -> Self {
        Self {
            status,
            sample: None,
        }
    }
}

pub(crate) async fn resolve_embedded_channel(
    channels: &ChannelRegistry,
    user_id: Uuid,
    admin: bool,
    channel_id: Option<&str>,
) -> Result<Arc<dyn ChannelAdapter>> {
    let permitted =
        |channel: &Arc<dyn ChannelAdapter>| admin || channel.owner_user_id() == Some(user_id);
    if let Some(channel_id) = channel_id {
        let channel = channels
            .get(channel_id)
            .await
            .ok_or_else(|| AppError::NotFound(format!("channel '{channel_id}' not found")))?;
        if channel.channel_type() != "embedded" {
            return Err(AppError::Validation(format!(
                "channel '{channel_id}' is not an embedded channel"
            )));
        }
        if !permitted(&channel) {
            return Err(AppError::Forbidden);
        }
        return Ok(channel);
    }

    let channels = channels
        .list()
        .await
        .into_iter()
        .filter(|channel| channel.channel_type() == "embedded" && permitted(channel))
        .collect::<Vec<_>>();
    match channels.as_slice() {
        [] => Err(AppError::NotFound(
            "no accessible embedded channel registered".into(),
        )),
        [channel] => Ok(channel.clone()),
        _ => Err(AppError::Validation(
            "multiple accessible embedded channels; specify channel_id".into(),
        )),
    }
}

pub(crate) async fn read_posture(channel: &dyn ChannelAdapter) -> Result<DevicePosture> {
    let read = channel.execute_action(ChannelAction {
        name: "read_head_posture".into(),
        params: serde_json::json!({}),
    });
    let response = match tokio::time::timeout(Duration::from_secs(5), read).await {
        Ok(Ok(response)) => response,
        #[cfg(feature = "channel-embedded")]
        Ok(Err(error))
            if error
                .downcast_ref::<tonic::Status>()
                .is_some_and(|status| status.code() == tonic::Code::NotFound) =>
        {
            return Ok(DevicePosture::empty(PostureStatus::SensorMissing));
        }
        _ => return Err(AppError::Unavailable("device posture unavailable")),
    };
    Ok(parse_sample(&response, channel.channel_id(), Utc::now()))
}

fn parse_sample(reading: &Value, channel_id: &str, now: DateTime<Utc>) -> DevicePosture {
    let invalid = || DevicePosture::empty(PostureStatus::InvalidSample);
    if reading["remote_sensor_id"].as_str() != Some(SENSOR_ID) {
        return invalid();
    }
    if reading["available"].as_bool() == Some(false) {
        return DevicePosture::empty(PostureStatus::NoSample);
    }
    let Ok(angles) = serde_json::from_value::<Angles>(reading["value"].clone()) else {
        return invalid();
    };
    let Some(quality) = reading["quality"].as_f64() else {
        return invalid();
    };
    let Some(sampled_at) = reading["timestamp_us"]
        .as_i64()
        .filter(|v| *v > 0)
        .and_then(DateTime::from_timestamp_micros)
    else {
        return invalid();
    };
    let age_ms = (now - sampled_at).num_milliseconds();
    if reading["available"].as_bool() != Some(true)
        || angles.kind != "measured"
        || angles.pitch_deg.abs() > 90.0
        || !(quality > 0.0 && quality <= 1.0)
        || age_ms < -1_000
        || [angles.pitch_deg, angles.yaw_deg, angles.roll_deg]
            .iter()
            .any(|v| !v.is_finite() || v.abs() > 180.0)
    {
        return invalid();
    }
    DevicePosture {
        status: if age_ms > FRESH_MS {
            PostureStatus::Stale
        } else {
            PostureStatus::Fresh
        },
        sample: Some(PostureSample {
            pitch: angles.pitch_deg,
            yaw: angles.yaw_deg,
            roll: angles.roll_deg,
            sensor_id: format!("{channel_id}:{SENSOR_ID}"),
            sampled_at,
            quality,
            age_ms: age_ms.max(0),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reports_fresh_and_stale_measured_samples_without_refreshing_their_timestamp() {
        let now = Utc::now();
        let reading = json!({
            "remote_sensor_id": SENSOR_ID, "available": true, "quality": 0.9,
            "timestamp_us": now.timestamp_micros(),
            "value": { "kind": "measured", "pitch_deg": -4.5, "yaw_deg": 11, "roll_deg": 0 }
        });
        let fresh = parse_sample(&reading, "pi", now);
        let old = parse_sample(&reading, "pi", now + chrono::Duration::seconds(20));
        assert_eq!(fresh.status, PostureStatus::Fresh);
        assert_eq!(old.status, PostureStatus::Stale);
        let sample = old.sample.unwrap();
        assert_eq!(sample.sampled_at.timestamp_micros(), now.timestamp_micros());
        assert_eq!(sample.age_ms, 20_000);
        assert_eq!([sample.pitch, sample.yaw, sample.roll], [-4.5, 11.0, 0.0]);
    }

    #[test]
    fn rejects_commands_partial_axes_bad_clock_and_wrong_sensor() {
        let now = Utc::now();
        let good = json!({
            "remote_sensor_id": SENSOR_ID, "available": true, "quality": 1.0,
            "timestamp_us": now.timestamp_micros(),
            "value": {"kind":"measured","pitch_deg":3.0,"yaw_deg":1.0,"roll_deg":0.0}
        });
        for (field, value) in [
            ("/remote_sensor_id", json!("servo_target")),
            ("/value/kind", json!("command")),
            ("/value/yaw_deg", Value::Null),
            ("/value/roll_deg", json!(200)),
            ("/value/pitch_deg", json!(95)),
            ("/timestamp_us", json!(0)),
            ("/timestamp_us", json!(now.timestamp_micros() + 5_000_000)),
            ("/quality", json!(0)),
        ] {
            let mut bad = good.clone();
            *bad.pointer_mut(field).unwrap() = value;
            let result = parse_sample(&bad, "pi", now);
            assert_eq!(result.status, PostureStatus::InvalidSample);
            assert!(result.sample.is_none());
        }
    }
}
