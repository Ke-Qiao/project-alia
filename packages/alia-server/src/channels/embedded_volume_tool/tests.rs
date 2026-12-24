use super::*;
use crate::channels::adapter::ChannelCapabilities;
use crate::modules::delivery::transport::DeliveryTransport;
use crate::modules::platform::lifecycle::ModuleLifecycle;
use serde_json::{Value, json};
use std::sync::Mutex;
use uuid::Uuid;

struct Device {
    id: &'static str,
    configured: Uuid,
    current: Mutex<Option<Uuid>>,
    actions: Mutex<Vec<String>>,
}

impl Device {
    async fn register(channels: &ChannelRegistry, id: &'static str, owner: Uuid) -> Arc<Self> {
        let device = Arc::new(Self {
            id,
            configured: owner,
            current: Mutex::new(Some(owner)),
            actions: Mutex::default(),
        });
        channels.register(device.clone()).await.unwrap();
        device
    }
}

#[async_trait::async_trait]
impl ModuleLifecycle for Device {
    fn name(&self) -> &'static str {
        "volume-probe"
    }
}

#[async_trait::async_trait]
impl DeliveryTransport for Device {
    fn channel_id(&self) -> &str {
        self.id
    }
    fn owner_user_id(&self) -> Option<Uuid> {
        Some(self.configured)
    }
}

#[async_trait::async_trait]
impl ChannelAdapter for Device {
    fn channel_type(&self) -> &'static str {
        "embedded"
    }
    fn capabilities(&self) -> ChannelCapabilities {
        ChannelCapabilities::default()
    }
    async fn authenticated_owner(&self) -> anyhow::Result<Uuid> {
        (*self.current.lock().unwrap()).ok_or_else(|| anyhow::anyhow!("inactive"))
    }
    async fn execute_action(&self, action: ChannelAction) -> anyhow::Result<Value> {
        self.actions.lock().unwrap().push(action.name);
        Ok(json!({"capture_volume":1.0,"playback_volume":2.0}))
    }
}

fn context(user_id: Uuid, source: Option<&str>) -> ToolContext {
    ToolContext {
        user_id,
        context_id: None,
        request_id: Uuid::new_v4(),
        source_received_at: chrono::Utc::now(),
        source_privacy_epoch: None,
        source_event_id: None,
        invocation_key: "tool:1".into(),
        conversation_id: None,
        source: "ai".into(),
        channel_id: source.map(str::to_owned),
        cancel: None,
    }
}

async fn denied(entry: &ToolEntry, ctx: &ToolContext, args: Value) {
    assert!(entry.check_target(ctx, &args).await.is_err());
    assert!(entry.execute(args, ctx).await.is_err());
}

#[tokio::test]
async fn p1_02_05_volume_checks_both_owners_before_read_and_write() {
    let channels = Arc::new(ChannelRegistry::new());
    let a = Device::register(&channels, "pi-a", Uuid::new_v4()).await;
    let b = Device::register(&channels, "pi-b", Uuid::new_v4()).await;
    let entry = EmbeddedVolumeTool::new(channels).entry().unwrap();
    for (own, other) in [(&a, &b), (&b, &a)] {
        let ctx = context(own.configured, Some("web"));
        for mut args in [
            json!({"operation":"get","channel_id":own.id}),
            json!({"operation":"set","channel_id":own.id,"playback_volume":2.0}),
        ] {
            entry.check_target(&ctx, &args).await.unwrap();
            assert!(entry.execute(args.clone(), &ctx).await.unwrap().success);
            args["channel_id"] = json!(other.id);
            denied(&entry, &ctx, args).await;
        }
        denied(&entry, &ctx, json!({"operation":"set","channel_id":own.id})).await;
        denied(&entry, &ctx, json!({"operation":"get"})).await;
    }
    for device in [a, b] {
        assert_eq!(
            *device.actions.lock().unwrap(),
            ["get_volume", "set_volume"]
        );
    }
}

#[tokio::test]
async fn p1_02_05_volume_requires_a_target_and_rechecks_revocation_after_admission() {
    let channels = Arc::new(ChannelRegistry::new());
    let owner = Uuid::new_v4();
    let device = Device::register(&channels, "pi-first", owner).await;
    let entry = EmbeddedVolumeTool::new(channels.clone()).entry().unwrap();
    let get = json!({"operation":"get"});
    let set = json!({"operation":"set","capture_volume":1.0});
    // Neither a single registered device nor multiple owned devices imply intent.
    denied(&entry, &context(owner, None), get.clone()).await;
    let other = Device::register(&channels, "pi-second", owner).await;
    denied(&entry, &context(owner, None), set.clone()).await;
    let ctx = context(owner, Some(device.id));
    denied(&entry, &ctx, json!({"operation":"get","channel_id":" "})).await;
    entry.check_target(&ctx, &get).await.unwrap();
    assert!(entry.execute(get.clone(), &ctx).await.unwrap().success);
    for args in [get, set] {
        for revoked in [Some(Uuid::new_v4()), None] {
            *device.current.lock().unwrap() = Some(owner);
            entry.check_target(&ctx, &args).await.unwrap();
            *device.current.lock().unwrap() = revoked;
            denied(&entry, &ctx, args.clone()).await;
        }
    }
    assert_eq!(*device.actions.lock().unwrap(), ["get_volume"]);
    assert!(other.actions.lock().unwrap().is_empty());
}
