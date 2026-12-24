//! Only this entry point may start a capability check. No input from the
//! conversation, the media store or the provider directory enters the sample.
use super::{Evidence, Source, State, adapter_accepts, record, status};
use crate::{config::DeploymentConfig, media::NativePart, providers::llm::LlmService};
use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Serialize;
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::sync::watch;
use uuid::Uuid;

const OUTPUT_LIMIT: u32 = 16;
const PROBE_TTL: i64 = 86400;
const TIMEOUT: Duration = Duration::from_secs(15);
const COOLDOWN: i64 = 30;
const PROMPT: &str = "Synthetic protocol check. Reply with exactly OK.";
const MEDIA_PROMPT: &str = "Inspect the attached parts. Return only their types in order, comma-separated, using image, audio, pdf, video or video_audio (video with sound).";
fn challenge(combination: &str) -> (&'static str, &str) {
    match combination {
        "text" => (PROMPT, "OK"),
        "device_audio" => (MEDIA_PROMPT, "audio"),
        "mixed" => (MEDIA_PROMPT, "image,audio"),
        other => (MEDIA_PROMPT, other),
    }
}
const PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";

#[derive(Clone, Debug, Serialize, utoipa::ToSchema)]
pub struct ProbeOffer {
    pub destination: String,
    pub sample: String,
    pub combination: String,
    pub max_calls: u32,
    pub cost: String,
    pub approval: String,
}

fn sample(combination: &str) -> Option<(&'static str, Vec<NativePart>)> {
    let mut parts = vec![NativePart::Text {
        text: challenge(combination).0.into(),
    }];
    let image = || NativePart::Image {
        mime_type: "image/png".into(),
        data: PNG.into(),
    };
    let silence = || {
        // The same short silent PCM fixture used in server_runtime::deployment.
        let mut bytes = b"RIFF\x24\x01\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x80\x3e\0\0\x00\x7d\0\0\x02\0\x10\0data\0\x01\0\0".to_vec();
        bytes.extend([0u8; 256]);
        NativePart::Audio {
            mime_type: "audio/wav".into(),
            data: STANDARD.encode(bytes),
            start_ms: None,
            end_ms: None,
        }
    };
    let label = match combination {
        "text" => "一行合成文字",
        "image" => {
            parts.push(image());
            "合成文字和 1 像素图片"
        }
        "audio" | "device_audio" => {
            parts.push(silence());
            "合成文字和 8 毫秒静音 WAV"
        }
        "mixed" => {
            parts.push(image());
            parts.push(silence());
            "合成文字、1 像素图片和 8 毫秒静音 WAV，按此顺序混排"
        }
        "pdf" => {
            parts.push(NativePart::Document {
                data: STANDARD.encode(include_bytes!("../../../tests/fixtures/native-probe.pdf")),
                start_page: None,
                end_page: None,
            });
            "合成文字和测试 PDF"
        }
        "video_audio" => {
            parts.push(NativePart::Video {
                data: STANDARD.encode(include_bytes!("../../../tests/fixtures/av-probe.mp4")),
                start_ms: None,
                end_ms: None,
            });
            "合成文字和 1 秒带音轨测试视频"
        }
        // Never verify a different or weaker combination in its place.
        _ => return None,
    };
    Some((label, parts))
}

fn digest(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

pub fn offer(
    config: &DeploymentConfig,
    id: &str,
    combination: &str,
    now: i64,
) -> Result<Option<ProbeOffer>> {
    if matches!(
        status(config, id, combination, now),
        State::Confirmed | State::Unsupported
    ) || !adapter_accepts(config, id, combination)
    {
        return Ok(None);
    }
    let Some((sample, _)) = sample(combination) else {
        return Ok(None);
    };
    let key = record(
        config,
        id,
        combination,
        Source::Synthetic,
        State::Confirmed,
        0,
    )?;
    let provider = config.llm_provider_profile(&key.provider)?;
    crate::config::validate_provider("connection", provider)?;
    // A reference already scoped to another endpoint is never tried here.
    if !key.credential_env.is_empty() {
        for other in config.providers.values() {
            use crate::config::LlmProviderProfileRef::*;
            let (reference, endpoint) = match other.as_ref() {
                OpenAi(p) => (&p.credential_env, &p.base_url),
                Gemini(p) => (&p.credential_env, &p.base_url),
                Anthropic(p) => (&p.credential_env, &p.base_url),
            };
            ensure!(
                reference != &key.credential_env || endpoint == &key.endpoint,
                "credential already belongs to another endpoint"
            );
        }
        ensure!(
            !config
                .evidence
                .iter()
                .any(|item| item.credential_env == key.credential_env
                    && item.endpoint != key.endpoint),
            "credential already belongs to another endpoint"
        );
    }
    static OWNER: OnceLock<Uuid> = OnceLock::new();
    let approval = digest(&(
        OWNER.get_or_init(Uuid::new_v4),
        config.version,
        id,
        &key,
        sample,
        OUTPUT_LIMIT,
        now.div_euclid(300),
    ))?;
    Ok(Some(ProbeOffer {
        destination: key.endpoint,
        sample: sample.to_owned(),
        combination: combination.to_owned(),
        max_calls: 1,
        cost: format!("最多生成 {OUTPUT_LIMIT} 个 token，服务商可能收取输入和输出费用。"),
        approval,
    }))
}

type Outcome = std::result::Result<Evidence, &'static str>;
struct Attempt {
    receiver: watch::Receiver<Option<Outcome>>,
    approval: String,
    until: i64,
}

#[derive(Default)]
struct Ledger {
    attempts: HashMap<String, Attempt>,
    cooldowns: HashMap<String, i64>,
    starts: u64,
    reported_usd: f64,
    unpriced: u64,
}

#[derive(Default)]
pub struct ProbeRegistry(Arc<Mutex<Ledger>>);

impl ProbeRegistry {
    /// Starts, provider-reported cost, and attempts for which a cost was not
    /// reported. A missing price is never recorded as a free call.
    pub fn accounting(&self) -> (u64, f64, u64) {
        let ledger = self.0.lock().unwrap();
        (ledger.starts, ledger.reported_usd, ledger.unpriced)
    }

    pub async fn verify(
        &self,
        config: &DeploymentConfig,
        id: &str,
        combination: &str,
        approval: &str,
        now: i64,
    ) -> Result<Evidence> {
        let Some(preview) = offer(config, id, combination, now)? else {
            bail!("verification is unnecessary or unavailable")
        };
        ensure!(
            preview.approval == approval,
            "verification approval does not match the preview"
        );
        let mut evidence = record(
            config,
            id,
            combination,
            Source::Synthetic,
            State::Confirmed,
            0,
        )?;
        let key = digest(&evidence)?;
        let lane = digest(&(
            &evidence.provider,
            &evidence.credential_env,
            &evidence.endpoint,
            &evidence.protocol,
            &evidence.mode,
            &evidence.gateway_revision,
            &evidence.model,
            &evidence.revision,
        ))?;
        let mut receiver = {
            let mut ledger = self.0.lock().unwrap();
            ledger.cooldowns.retain(|_, until| *until > now);
            ledger
                .attempts
                .retain(|_, attempt| attempt.until > now || attempt.receiver.borrow().is_none());
            if let Some(attempt) = ledger.attempts.get(&key).filter(|a| {
                a.approval == approval || !matches!(&*a.receiver.borrow(), Some(Err(_)))
            }) {
                attempt.receiver.clone()
            } else {
                ensure!(
                    !ledger.cooldowns.contains_key(&lane),
                    "verification is cooling down"
                );
                ensure!(ledger.attempts.len() < 512, "verification capacity reached");
                let mut profile = config.llm_profile(id)?.clone();
                profile.request = crate::config::LlmRequestOptionsSection {
                    max_output_tokens: OUTPUT_LIMIT,
                    ..Default::default()
                };
                let client = LlmService::from_profile(
                    id,
                    &profile,
                    config.llm_provider_profile(&profile.provider)?,
                )?;
                let (_, parts) = sample(combination).expect("preview requires a sample");
                let (sender, receiver) = watch::channel(None);
                ledger.attempts.insert(
                    key.clone(),
                    Attempt {
                        receiver: receiver.clone(),
                        approval: approval.into(),
                        until: now.saturating_add(300),
                    },
                );
                ledger.starts += 1;
                ledger.unpriced += 1;
                let owner = Arc::clone(&self.0);
                // Dropping the first HTTP waiter cannot restart a billable call.
                // A fresh task also isolates this probe from any turn-local media.
                tokio::spawn(async move {
                    let (prompt, expected) = challenge(&evidence.combination);
                    let result = tokio::time::timeout(
                        TIMEOUT,
                        crate::media::with_parts(parts.into(), client.synthetic_probe(prompt)),
                    )
                    .await;
                    let mut ledger = owner.lock().unwrap();
                    let outcome = match result {
                        Ok(Ok((reply, cost))) => {
                            if let Some(cost) = cost.filter(|c| c.is_finite() && *c >= 0.0) {
                                ledger.reported_usd += cost;
                                ledger.unpriced -= 1;
                            }
                            if reply.trim() == expected {
                                evidence.expires_at = now.saturating_add(PROBE_TTL);
                                if let Some(attempt) = ledger.attempts.get_mut(&key) {
                                    attempt.until = evidence.expires_at;
                                }
                                Ok(evidence)
                            } else {
                                Err("the synthetic response did not match")
                            }
                        }
                        _ => {
                            ledger.cooldowns.insert(lane, now.saturating_add(COOLDOWN));
                            Err("verification failed; retry after cooldown with a new preview")
                        }
                    };
                    sender.send_replace(Some(outcome));
                });
                receiver
            }
        };
        let result = receiver
            .wait_for(Option::is_some)
            .await
            .map_err(|_| anyhow::anyhow!("verification unavailable"))?;
        result.clone().unwrap().map_err(anyhow::Error::msg)
    }
}
