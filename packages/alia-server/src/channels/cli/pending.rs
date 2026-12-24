//! The process owns one interactive terminal. Associate its current line with
//! the existing source stamp without putting a callback on the broadcast bus.
use super::ChannelEvent;
use crate::modules::interaction::plan::TURN_DEADLINE;
use chrono::{DateTime, Utc};
use std::sync::{Arc, Mutex, Weak};
use std::time::Instant;
use tokio_util::sync::{CancellationToken, DropGuard};

static PENDING: Mutex<Weak<Input>> = Mutex::new(Weak::new());

pub(super) struct Input {
    channel: String,
    owner: String,
    received: DateTime<Utc>,
    expires: Instant,
    done: CancellationToken,
}

impl Input {
    pub(super) fn register(channel: &str, owner: &str, received: DateTime<Utc>) -> Arc<Self> {
        let elapsed = (Utc::now() - received).to_std().unwrap_or_default();
        let input = Arc::new(Self {
            channel: channel.to_owned(),
            owner: owner.to_owned(),
            received,
            expires: Instant::now() + TURN_DEADLINE.saturating_sub(elapsed),
            done: CancellationToken::new(),
        });
        *PENDING.lock().unwrap() = Arc::downgrade(&input);
        input
    }

    pub(super) fn finished(&self, now: Instant) -> bool {
        // A lost broadcast (lagged receiver or no subscriber) has no worker.
        self.done.is_cancelled() || now >= self.expires
    }
}

pub(crate) fn claim_input(event: &ChannelEvent) -> Option<DropGuard> {
    let ChannelEvent::TextMessage {
        channel_id,
        user_id,
        source_received_at,
        ..
    } = event
    else {
        return None;
    };
    let mut pending = PENDING.lock().unwrap();
    let input = pending.upgrade()?;
    if *source_received_at != input.received
        || *channel_id != input.channel
        || *user_id != input.owner
    {
        return None;
    }
    *pending = Weak::new();
    Some(input.done.clone().drop_guard())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::event::{EventBus, ServerEvent};

    #[tokio::test]
    async fn p1_01_silent_rejected_and_lost_inputs_release_only_their_own_console_wait() {
        let bus = EventBus::new(4);
        let mut receiver = bus.subscribe();
        let event = |stamp, channel: &str, owner: &str| ChannelEvent::TextMessage {
            channel_id: channel.into(),
            user_id: owner.into(),
            text: "probe".into(),
            source_received_at: stamp,
            source_privacy_epoch: 1,
            source_relationship_epoch: 1,
        };
        let stamp = Utc::now();
        let first = Input::register("cli", "owner", stamp);
        assert!(claim_input(&event(stamp, "other", "owner")).is_none());
        assert!(claim_input(&event(stamp, "cli", "other")).is_none());
        bus.publish(ServerEvent::ChannelInput(event(stamp, "cli", "owner")));
        let ServerEvent::ChannelInput(line) = receiver.recv().await.unwrap() else {
            panic!("missing console event");
        };
        let worker = claim_input(&line).unwrap();
        assert!(claim_input(&line).is_none());
        assert!(!first.finished(Instant::now()));
        // A silent worker finishes without opening any output writer.
        drop(worker);
        assert!(first.finished(Instant::now()));

        let second_stamp = stamp + chrono::Duration::microseconds(1);
        let second = Input::register("cli", "owner", second_stamp);
        assert!(claim_input(&line).is_none());
        let delayed = claim_input(&event(second_stamp, "cli", "owner")).unwrap();
        assert!(!second.finished(Instant::now()));
        assert!(second.finished(second.expires));
        let third_stamp = second_stamp + chrono::Duration::microseconds(1);
        let third = Input::register("cli", "owner", third_stamp);
        drop(delayed);
        assert!(!third.finished(Instant::now()));
        // Rejection drops the claim immediately without scheduling a worker.
        drop(claim_input(&event(third_stamp, "cli", "owner")).unwrap());
        assert!(third.finished(Instant::now()));

        let lost = Input::register("cli", "owner", Utc::now());
        assert!(!lost.finished(Instant::now()));
        assert!(lost.finished(lost.expires));
    }
}
