use std::sync::Arc;

use sea_orm::DatabaseConnection;
use tokio_util::sync::CancellationToken;

use crate::affective_shadow::AffectiveShadowService;
use crate::api::affective_lab::AffectiveLabPreviewStore;
use crate::auth::JwtKeys;
use crate::channels::{ChannelRegistry, SharedPipelinePolicies};
use crate::config::ServerConfig;
use crate::event::EventBus;
use crate::module::ModuleRegistry;
use crate::plugins::PluginStorageService;
use crate::proactive::ProactiveService;
use crate::providers::sensor::SensorRegistry;
use crate::registry::ArtifactRegistry;
use crate::scheduler::{ActionRegistry, ConditionRegistry};
use crate::settings::SettingsRegistry;

/// Application global state, passed to Axum handlers via State extractor
#[derive(Clone)]
pub struct AppState {
    pub db: DatabaseConnection,
    pub channels: Arc<ChannelRegistry>,
    pub event_bus: EventBus,
    pub affective_shadow: Arc<AffectiveShadowService>,
    pub affective_lab_previews: AffectiveLabPreviewStore,
    pub artifacts: Arc<ArtifactRegistry>,
    pub plugin_storage: Arc<PluginStorageService>,
    pub proactive: Arc<ProactiveService>,
    pub modules: Arc<ModuleRegistry>,
    pub sensors: Arc<SensorRegistry>,
    pub conditions: Arc<ConditionRegistry>,
    pub actions: Arc<ActionRegistry>,
    pub config: Arc<ServerConfig>,
    pub jwt_keys: Arc<JwtKeys>,
    pub settings: SettingsRegistry,
    pub pipeline_policies: SharedPipelinePolicies,
    pub cancel_token: CancellationToken,
}
