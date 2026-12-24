//! Core settings registry implementation.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

// ── Setting value types ────────────────────────────────────────────────

/// A single setting value with metadata.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SettingEntry {
    pub value: serde_json::Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema: Option<SettingSchema>,
}

/// Schema metadata for a setting, used by the frontend to render forms.
#[derive(Debug, Clone, Serialize, Deserialize, utoipa::ToSchema)]
pub struct SettingSchema {
    /// Human-readable label
    pub label: String,
    /// Longer description
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Value type hint: "string", "number", "bool", "select", "secret"
    #[serde(rename = "type")]
    pub value_type: String,
    /// Default value
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default: Option<serde_json::Value>,
    /// Allowed values for "select" type
    #[serde(skip_serializing_if = "Option::is_none")]
    pub options: Option<Vec<String>>,
    /// Whether this setting requires a restart to take effect
    #[serde(default)]
    pub requires_restart: bool,
    /// Whether the value should be masked in UI (passwords, keys)
    #[serde(default)]
    pub secret: bool,
}

// ── Settings Registry ──────────────────────────────────────────────────

/// Thread-safe settings registry with namespace isolation.
///
/// Keys use dot-separated namespaces:
/// - `core.server.port`           — server settings
/// - `plugin.zigbee.bridge_host`  — plugin settings
#[derive(Clone)]
pub struct SettingsRegistry {
    inner: Arc<RwLock<RegistryInner>>,
    updates: Arc<tokio::sync::Mutex<()>>,
    persistence: Arc<tokio::sync::Mutex<()>>,
}

struct RegistryInner {
    /// All settings, keyed by dotted path
    entries: BTreeMap<String, SettingEntry>,
    /// Path to persist settings (e.g. config/settings.toml)
    persist_path: Option<PathBuf>,
}

impl RegistryInner {
    fn validate_keys<'a>(&self, keys: impl Iterator<Item = &'a String>) -> anyhow::Result<()> {
        for key in keys {
            anyhow::ensure!(
                key.starts_with("plugin.")
                    || self
                        .entries
                        .get(key)
                        .is_some_and(|entry| entry.schema.is_some()),
                "unknown setting {key}"
            );
        }
        Ok(())
    }
}

impl SettingsRegistry {
    pub fn new() -> Self {
        Self {
            updates: Arc::default(),
            persistence: Arc::default(),
            inner: Arc::new(RwLock::new(RegistryInner {
                entries: BTreeMap::new(),
                persist_path: None,
            })),
        }
    }

    pub async fn lock_updates(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.updates.lock().await
    }

    /// Set the file path for persisting runtime settings.
    pub async fn set_persist_path(&self, path: PathBuf) {
        let _persistence = self.persistence.lock().await;
        self.inner.write().await.persist_path = Some(path);
    }

    // ── Read operations ────────────────────────────────────────────

    /// Get a single setting value by key.
    pub async fn get(&self, key: &str) -> Option<serde_json::Value> {
        let inner = self.inner.read().await;
        inner.entries.get(key).map(|e| e.value.clone())
    }

    /// Get a single setting entry (value + schema).
    pub async fn get_entry(&self, key: &str) -> Option<SettingEntry> {
        let inner = self.inner.read().await;
        inner.entries.get(key).cloned()
    }

    /// List all settings under a namespace prefix.
    /// e.g. `list("core.ai")` returns all AI settings.
    pub async fn list(&self, prefix: &str) -> BTreeMap<String, SettingEntry> {
        let inner = self.inner.read().await;
        let prefix_dot = if prefix.is_empty() {
            String::new()
        } else if prefix.ends_with('.') {
            prefix.to_string()
        } else {
            format!("{prefix}.")
        };

        inner
            .entries
            .iter()
            .filter(|(k, _)| prefix.is_empty() || k.starts_with(&prefix_dot) || *k == prefix)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    /// Get all settings as a flat map (for serialization).
    pub async fn all(&self) -> BTreeMap<String, SettingEntry> {
        self.inner.read().await.entries.clone()
    }

    /// List registered namespaces (unique first-level prefixes).
    pub async fn namespaces(&self) -> Vec<String> {
        let inner = self.inner.read().await;
        let mut ns: Vec<String> = inner
            .entries
            .keys()
            .filter_map(|k| k.split('.').next().map(String::from))
            .collect();
        ns.dedup();
        ns
    }

    // ── Write operations ───────────────────────────────────────────

    /// Set a value (upsert). Preserves existing schema if not provided.
    pub async fn set(&self, key: &str, value: serde_json::Value) {
        let mut inner = self.inner.write().await;
        if let Some(entry) = inner.entries.get_mut(key) {
            entry.value = value;
        } else {
            inner.entries.insert(
                key.to_string(),
                SettingEntry {
                    value,
                    schema: None,
                },
            );
        }
    }

    /// Set a value with schema metadata (used during registration).
    pub async fn register(&self, key: &str, value: serde_json::Value, schema: SettingSchema) {
        let mut inner = self.inner.write().await;
        inner.entries.insert(
            key.to_string(),
            SettingEntry {
                value,
                schema: Some(schema),
            },
        );
    }

    /// Batch update: apply a map of key→value changes.
    /// Returns list of keys that were actually changed.
    pub async fn batch_update(&self, updates: &BTreeMap<String, serde_json::Value>) -> Vec<String> {
        let mut inner = self.inner.write().await;
        let mut changed = Vec::new();

        for (key, value) in updates {
            if let Some(entry) = inner.entries.get_mut(key) {
                if entry.value != *value {
                    entry.value = value.clone();
                    changed.push(key.clone());
                }
            } else {
                inner.entries.insert(
                    key.clone(),
                    SettingEntry {
                        value: value.clone(),
                        schema: None,
                    },
                );
                changed.push(key.clone());
            }
        }

        changed
    }

    /// Remove a setting by key.
    pub async fn remove(&self, key: &str) -> bool {
        self.inner.write().await.entries.remove(key).is_some()
    }

    /// Remove all settings under a namespace prefix.
    pub async fn remove_namespace(&self, prefix: &str) {
        let mut inner = self.inner.write().await;
        let prefix_dot = format!("{prefix}.");
        inner
            .entries
            .retain(|k, _| !k.starts_with(&prefix_dot) && k != prefix);
    }

    // ── Plugin support ─────────────────────────────────────────────

    /// Register a plugin's settings with schema.
    /// Keys are automatically namespaced as `plugin.<plugin_name>.<key>`.
    pub async fn register_plugin(
        &self,
        plugin_name: &str,
        settings: Vec<(String, serde_json::Value, SettingSchema)>,
    ) {
        let mut inner = self.inner.write().await;
        for (key, value, schema) in settings {
            let full_key = format!("plugin.{plugin_name}.{key}");
            inner.entries.insert(
                full_key,
                SettingEntry {
                    value,
                    schema: Some(schema),
                },
            );
        }
    }

    /// Unregister all settings for a plugin.
    pub async fn unregister_plugin(&self, plugin_name: &str) {
        self.remove_namespace(&format!("plugin.{plugin_name}"))
            .await;
    }

    /// Get all settings for a specific plugin.
    pub async fn plugin_settings(&self, plugin_name: &str) -> BTreeMap<String, SettingEntry> {
        self.list(&format!("plugin.{plugin_name}")).await
    }

    // ── Persistence ────────────────────────────────────────────────

    /// Persist current settings to disk as TOML.
    pub async fn save(&self) -> anyhow::Result<()> {
        // Take the snapshot only after admission, so an older save cannot
        // publish after a newer request that was waiting for persistence.
        let _persistence = self.persistence.lock().await;
        let (path, values) = {
            let inner = self.inner.read().await;
            let path = inner.persist_path.clone().ok_or_else(|| {
                super::SettingsSaveError::not_published(anyhow::anyhow!(
                    "no persist path configured"
                ))
            })?;
            let values: BTreeMap<String, serde_json::Value> = inner
                .entries
                .iter()
                .filter(|(key, entry)| {
                    !crate::settings::context_policy::owns(key) && !entry.value.is_null()
                })
                .map(|(key, entry)| (key.clone(), entry.value.clone()))
                .collect();
            inner
                .validate_keys(values.keys())
                .map_err(super::SettingsSaveError::not_published)?;
            (path, values)
        };
        let content =
            toml::to_string_pretty(&values).map_err(super::SettingsSaveError::not_published)?;
        super::storage::save(&path, &content).map_err(Into::into)
    }

    /// Core settings require a registered schema. Plugins own a separate namespace.
    pub(crate) async fn validate_keys(
        &self,
        updates: &BTreeMap<String, serde_json::Value>,
    ) -> anyhow::Result<()> {
        let inner = self.inner.read().await;
        inner.validate_keys(updates.keys())
    }

    /// Load persisted settings from disk (values only, schemas are preserved).
    pub async fn load_persisted(&self, path: &Path) -> anyhow::Result<Vec<String>> {
        let _persistence = self.persistence.lock().await;
        let content = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error.into()),
        };
        let values: BTreeMap<String, serde_json::Value> = toml::from_str(&content)?;

        let mut inner = self.inner.write().await;
        inner.validate_keys(values.keys())?;
        let loaded = values.keys().cloned().collect();
        for (key, value) in values {
            if let Some(entry) = inner.entries.get_mut(&key) {
                entry.value = value;
            } else {
                inner.entries.insert(
                    key,
                    SettingEntry {
                        value,
                        schema: None,
                    },
                );
            }
        }

        inner.persist_path = Some(path.to_path_buf());
        Ok(loaded)
    }

    // ── Config reflection ──────────────────────────────────────────

    /// Populate the registry from a loaded ServerConfig.
    /// This seeds `core.*` keys so the frontend can read/modify them.
    pub async fn seed_from_config(&self, config: &crate::config::ServerConfig) {
        use serde_json::json;

        let mut inner = self.inner.write().await;

        let entries = vec![
            // Server
            (
                "core.server.host",
                json!(config.server.host),
                schema("Host", "string", false),
            ),
            (
                "core.server.port",
                json!(config.server.port),
                schema("Port", "number", true),
            ),
            (
                "core.server.log_level",
                json!(config.server.log_level),
                schema_select(
                    "Log Level",
                    &["trace", "debug", "info", "warn", "error"],
                    true,
                ),
            ),
            // Database
            (
                "core.database.url",
                json!(config.database.url),
                schema_secret("Database URL", true),
            ),
            (
                "core.database.max_connections",
                json!(config.database.max_connections),
                schema("Max Connections", "number", true),
            ),
            // Policies
            (
                "core.policies.affect.enabled",
                json!(config.policies.affect.enabled),
                schema("Enable Affect Runtime", "bool", true),
            ),
            (
                "core.policies.affect.baseline_valence",
                json!(config.policies.affect.baseline_valence),
                schema("Affect Baseline Valence", "number", true),
            ),
            (
                "core.policies.affect.baseline_arousal",
                json!(config.policies.affect.baseline_arousal),
                schema("Affect Baseline Arousal", "number", true),
            ),
            (
                "core.policies.affect.baseline_calmness",
                json!(config.policies.affect.baseline_calmness),
                schema("Affect Baseline Calmness", "number", true),
            ),
            (
                "core.policies.affect.baseline_engagement",
                json!(config.policies.affect.baseline_engagement),
                schema("Social Baseline Engagement", "number", true),
            ),
            (
                "core.policies.affect.baseline_fatigue",
                json!(config.policies.affect.baseline_fatigue),
                schema("Resource Baseline Fatigue", "number", true),
            ),
            (
                "core.policies.affect.baseline_battery_stress",
                json!(config.policies.affect.baseline_battery_stress),
                schema("Resource Baseline Battery Stress", "number", true),
            ),
            (
                "core.policies.affect.baseline_thermal_stress",
                json!(config.policies.affect.baseline_thermal_stress),
                schema("Resource Baseline Thermal Stress", "number", true),
            ),
            (
                "core.policies.affect.baseline_sleepiness",
                json!(config.policies.affect.baseline_sleepiness),
                schema("Resource Baseline Sleepiness", "number", true),
            ),
            (
                "core.policies.affect.baseline_interaction_load",
                json!(config.policies.affect.baseline_interaction_load),
                schema("Resource Baseline Interaction Load", "number", true),
            ),
            (
                "core.policies.affect.baseline_trust",
                json!(config.policies.affect.baseline_trust),
                schema("Social Baseline Trust", "number", true),
            ),
            (
                "core.policies.affect.baseline_familiarity",
                json!(config.policies.affect.baseline_familiarity),
                schema("Social Baseline Familiarity", "number", true),
            ),
            (
                "core.policies.affect.homeostasis_rate",
                json!(config.policies.affect.homeostasis_rate),
                schema("Affect Homeostasis Rate", "number", true),
            ),
            (
                "core.policies.affect.max_delta_per_turn",
                json!(config.policies.affect.max_delta_per_turn),
                schema("Affect Max Delta Per Turn", "number", true),
            ),
            (
                "core.policies.affect.fatigue_per_turn",
                json!(config.policies.affect.fatigue_per_turn),
                schema("Affect Fatigue Per Turn", "number", true),
            ),
            (
                "core.policies.affect.long_response_fatigue_delta",
                json!(config.policies.affect.long_response_fatigue_delta),
                schema("Affect Long Response Fatigue Delta", "number", true),
            ),
            (
                "core.policies.affect.turn_appraisal_ttl_sec",
                json!(config.policies.affect.turn_appraisal_ttl_sec),
                schema("Affect Turn Appraisal TTL", "number", true),
            ),
            (
                "core.policies.affect.session_appraisal_ttl_sec",
                json!(config.policies.affect.session_appraisal_ttl_sec),
                schema("Affect Session Appraisal TTL", "number", true),
            ),
            (
                "core.policies.affect.relationship_appraisal_ttl_sec",
                json!(config.policies.affect.relationship_appraisal_ttl_sec),
                schema("Relationship Appraisal TTL", "number", true),
            ),
            (
                "core.policies.affect.appraisal_half_life_sec",
                json!(config.policies.affect.appraisal_half_life_sec),
                schema("Affect Appraisal Half-Life", "number", true),
            ),
            (
                "core.policies.affect.relationship_appraisal_half_life_sec",
                json!(config.policies.affect.relationship_appraisal_half_life_sec),
                schema("Relationship Appraisal Half-Life", "number", true),
            ),
            (
                "core.policies.affect.max_active_appraisal_events",
                json!(config.policies.affect.max_active_appraisal_events),
                schema("Affect Max Active Appraisal Events", "number", true),
            ),
            (
                "core.policies.affect.min_appraisal_confidence",
                json!(config.policies.affect.min_appraisal_confidence),
                schema("Affect Min Appraisal Confidence", "number", true),
            ),
            (
                "core.policies.affect.relationship_persistence_enabled",
                json!(config.policies.affect.relationship_persistence_enabled),
                schema("Persist Relationship Appraisals", "bool", true),
            ),
            (
                "core.policies.affect.prune_persisted_appraisals_on_startup",
                json!(config.policies.affect.prune_persisted_appraisals_on_startup),
                schema("Prune Persisted Appraisals On Startup", "bool", true),
            ),
            (
                "core.policies.affect.persist_appraisal_evidence",
                json!(config.policies.affect.persist_appraisal_evidence),
                schema("Persist Appraisal Evidence", "bool", true),
            ),
            (
                "core.policies.affect.persist_relationship_evidence",
                json!(config.policies.affect.persist_relationship_evidence),
                schema("Persist Relationship Evidence", "bool", true),
            ),
            (
                "core.policies.affect.max_persisted_evidence_chars",
                json!(config.policies.affect.max_persisted_evidence_chars),
                schema("Max Persisted Evidence Characters", "number", true),
            ),
            (
                "core.policies.regulation.enabled",
                json!(config.policies.regulation.enabled),
                schema("Enable Expression Regulation", "bool", true),
            ),
            (
                "core.policies.regulation.max_negative_expression",
                json!(config.policies.regulation.max_negative_expression),
                schema("Max Negative Expression", "number", true),
            ),
            (
                "core.policies.regulation.low_trust_threshold",
                json!(config.policies.regulation.low_trust_threshold),
                schema("Low Trust Threshold", "number", true),
            ),
            (
                "core.policies.regulation.fatigue_threshold",
                json!(config.policies.regulation.fatigue_threshold),
                schema("Fatigue Regulation Threshold", "number", true),
            ),
            (
                "core.policies.regulation.deescalated_max_intensity",
                json!(config.policies.regulation.deescalated_max_intensity),
                schema("De-escalated Max Intensity", "number", true),
            ),
            (
                "core.policies.regulation.open_trust_threshold",
                json!(config.policies.regulation.open_trust_threshold),
                schema("Open Expression Trust Threshold", "number", true),
            ),
            (
                "core.policies.expression.enabled",
                json!(config.policies.expression.enabled),
                schema("Enable Expression Runtime", "bool", true),
            ),
            (
                "core.policies.expression.auto_motion_enabled",
                json!(config.policies.expression.auto_motion_enabled),
                schema("Enable Automatic Expression Motion", "bool", true),
            ),
            (
                "core.policies.expression.default_style",
                json!(config.policies.expression.default_style),
                schema("Default Expression Style", "string", true),
            ),
            (
                "core.policies.expression.max_expression_intensity",
                json!(config.policies.expression.max_expression_intensity),
                schema("Max Expression Intensity", "number", true),
            ),
            (
                "core.policies.expression.max_motion_intensity",
                json!(config.policies.expression.max_motion_intensity),
                schema("Max Expression Motion Intensity", "number", true),
            ),
            (
                "core.policies.expression.max_timeline_actions",
                json!(config.policies.expression.max_timeline_actions),
                schema("Max Expression Timeline Actions", "number", true),
            ),
            (
                "core.policies.expression.max_action_duration_ms",
                json!(config.policies.expression.max_action_duration_ms),
                schema("Max Expression Action Duration", "number", true),
            ),
            (
                "core.policies.expression.allowed_motion_actions",
                json!(config.policies.expression.allowed_motion_actions),
                schema("Allowed Expression Motion Actions", "string[]", true),
            ),
            (
                "core.policies.expression.external_plugin_timeout_ms",
                json!(config.policies.expression.external_plugin_timeout_ms),
                schema("External Expression Plugin Timeout", "number", true),
            ),
            (
                "core.policies.duplex.barge_in_enabled",
                json!(config.policies.duplex.barge_in_enabled),
                schema("Allow Voice Interruption", "bool", true),
            ),
            (
                "core.policies.conversation.streaming_enabled",
                json!(config.policies.conversation.streaming_enabled),
                schema("Streaming", "bool", false),
            ),
            (
                "core.policies.conversation.max_context_messages",
                json!(config.policies.conversation.max_context_messages),
                schema("Max Context Turns", "number", false),
            ),
            (
                "core.policies.conversation.focus_enabled",
                json!(config.policies.conversation.focus_enabled),
                schema("Enable Working Focus", "bool", false),
            ),
            (
                "core.policies.conversation.focus_max_messages",
                json!(config.policies.conversation.focus_max_messages),
                schema("Focus Message Limit", "number", false),
            ),
            (
                "core.policies.conversation.focus_idle_reset_seconds",
                json!(config.policies.conversation.focus_idle_reset_seconds),
                schema("Focus Idle Reset (Seconds)", "number", false),
            ),
            (
                "core.policies.cache.enabled",
                json!(config.policies.cache.enabled),
                schema("Enable Cache", "bool", false),
            ),
            (
                "core.policies.cache.exact_match_enabled",
                json!(config.policies.cache.exact_match_enabled),
                schema("Enable Exact Cache", "bool", false),
            ),
            (
                "core.policies.cache.semantic_match_enabled",
                json!(config.policies.cache.semantic_match_enabled),
                schema("Enable Semantic Cache", "bool", false),
            ),
            (
                "core.policies.cache.semantic_threshold",
                json!(config.policies.cache.semantic_threshold),
                schema("Semantic Cache Threshold", "number", false),
            ),
            (
                "core.policies.cache.default_ttl_seconds",
                json!(config.policies.cache.default_ttl_seconds),
                schema("Cache TTL", "number", false),
            ),
            (
                "core.policies.cache.skill_cache_ttl_seconds",
                json!(config.policies.cache.skill_cache_ttl_seconds),
                schema("Skill Cache TTL", "number", false),
            ),
            (
                "core.policies.memory.enabled",
                json!(config.policies.memory.enabled),
                schema("Enable Memory", "bool", false),
            ),
            (
                "core.policies.memory.capture_mode",
                json!(config.policies.memory.capture_mode),
                schema("Memory Capture Mode", "string", false),
            ),
            (
                "core.policies.memory.capture_timeout_sec",
                json!(config.policies.memory.capture_timeout_sec),
                schema("Memory Capture Timeout", "number", false),
            ),
            (
                "core.policies.memory.capture_min_confidence",
                json!(config.policies.memory.capture_min_confidence),
                schema("Memory Capture Min Confidence", "number", false),
            ),
            (
                "core.policies.memory.capture_min_importance",
                json!(config.policies.memory.capture_min_importance),
                schema("Memory Capture Min Importance", "number", false),
            ),
            (
                "core.policies.memory.sensitive_filter_enabled",
                json!(config.policies.memory.sensitive_filter_enabled),
                schema("Block Sensitive Automatic Memories", "bool", false),
            ),
            (
                "core.policies.memory.active_embedding_profile",
                serde_json::Value::Null,
                schema(
                    "Active Memory Embedding Profile (read-only)",
                    "string",
                    false,
                ),
            ),
            (
                "core.policies.memory.graph_depth",
                json!(config.policies.memory.graph_depth),
                schema("Memory Graph Depth", "number", false),
            ),
            (
                "core.policies.memory.consolidation_enabled",
                json!(config.policies.memory.consolidation_enabled),
                schema("Memory Consolidation", "bool", false),
            ),
            (
                "core.policies.memory.paused_until",
                json!(config.policies.memory.paused_until),
                schema("Memory Paused Until", "string", false),
            ),
            (
                "core.policies.memory.retrieval_layers",
                json!(config.policies.memory.retrieval_layers),
                schema("Memory Retrieval Layers", "array", false),
            ),
            (
                "core.policies.memory.max_injected_memory_chars",
                json!(config.policies.memory.max_injected_memory_chars),
                schema("Max Injected Memory Characters", "number", false),
            ),
            (
                "core.policies.memory.max_retrieval_results",
                json!(config.policies.memory.max_retrieval_results),
                schema("Memory Retrieval Limit", "number", false),
            ),
            (
                "core.policies.memory.similarity_threshold",
                json!(config.policies.memory.similarity_threshold),
                schema("Memory Similarity Threshold", "number", false),
            ),
            (
                "core.policies.insights.memory_extraction_prompt",
                json!(config.policies.insights.memory_extraction_prompt),
                schema("Insights Memory Extraction Prompt", "string", true),
            ),
            (
                "core.policies.insights.memory_consolidation_prompt",
                json!(config.policies.insights.memory_consolidation_prompt),
                schema("Insights Memory Consolidation Prompt", "string", true),
            ),
            (
                "core.policies.insights.reflection_prompt",
                json!(config.policies.insights.reflection_prompt),
                schema("Insights Reflection Prompt", "string", true),
            ),
            (
                "core.policies.insights.habit_detection_prompt",
                json!(config.policies.insights.habit_detection_prompt),
                schema("Insights Habit Detection Prompt", "string", true),
            ),
            (
                "core.policies.tools.max_tool_call_depth",
                json!(config.policies.tools.max_tool_call_depth),
                schema("Max Tool Call Depth", "number", false),
            ),
            (
                "core.policies.tools.tool_call_timeout_sec",
                json!(config.policies.tools.tool_call_timeout_sec),
                schema("Tool Call Timeout", "number", false),
            ),
            (
                "core.policies.tools.max_tools_per_turn",
                json!(config.policies.tools.max_tools_per_turn),
                schema("Max Tools Per Turn", "number", false),
            ),
            (
                "core.policies.tools.candidate_pool_size",
                json!(config.policies.tools.candidate_pool_size),
                schema("Tool Candidate Pool", "number", false),
            ),
            (
                "core.policies.tools.allow_plugin_tools",
                json!(config.policies.tools.allow_plugin_tools),
                schema("Allow Plugin Tools", "bool", false),
            ),
            (
                "core.policies.tools.indexed_search_enabled",
                json!(config.policies.tools.indexed_search_enabled),
                schema("Enable Indexed Tool Search", "bool", false),
            ),
            (
                "core.policies.tools.indexed_search_min_similarity",
                json!(config.policies.tools.indexed_search_min_similarity),
                schema("Tool Search Similarity Threshold", "number", false),
            ),
            (
                "core.policies.tools.indexed_search_refresh_missing_embeddings",
                json!(
                    config
                        .policies
                        .tools
                        .indexed_search_refresh_missing_embeddings
                ),
                schema("Refresh Tool Search Embeddings", "bool", false),
            ),
            (
                crate::config::RUNNER_SETTING,
                json!(config.modules.runner_name()),
                schema_select("Agent Runner", crate::config::RUNNER_OPTIONS, true),
            ),
        ];

        for (key, value, s) in entries {
            inner.entries.insert(
                key.to_string(),
                SettingEntry {
                    value,
                    schema: Some(s),
                },
            );
        }
        // These values are only startup seeds. ServerBuilder replaces this
        // projection with the committed policy before any interpretation runs.
        let appraisal = crate::modules::memory::context::AppraisalPolicy::from_config(config);
        let value = serde_json::to_value(&appraisal).expect("appraisal policy is serializable");
        for (field, value) in value["affect"].as_object().expect("affect is an object") {
            let key = format!("core.policies.affect.{field}");
            let value_type = if value.is_boolean() { "bool" } else { "number" };
            inner
                .entries
                .entry(key)
                .and_modify(|entry| {
                    if let Some(schema) = &mut entry.schema {
                        schema.requires_restart = false;
                    }
                })
                .or_insert_with(|| SettingEntry {
                    value: value.clone(),
                    schema: Some(schema(field, value_type, false)),
                });
        }
        for (field, value_type) in [
            ("interpreter_version", "string"),
            ("reducer_version", "string"),
            ("interpretation_timeout_ms", "number"),
            ("approved_interpreters", "object"),
        ] {
            let label = if field.ends_with("_version") {
                format!("{field} (read-only)")
            } else {
                field.to_owned()
            };
            inner.entries.insert(
                format!("core.policies.appraisal.{field}"),
                SettingEntry {
                    value: value[field].clone(),
                    schema: Some(schema(&label, value_type, false)),
                },
            );
        }
        inner.entries.insert(
            "core.resources.appraisal_lexicons".into(),
            SettingEntry {
                value: value["lexicons"].clone(),
                schema: Some(schema("Appraisal Lexicons", "object", false)),
            },
        );
    }
}

// ── Schema helpers ─────────────────────────────────────────────────────

fn schema(label: &str, value_type: &str, requires_restart: bool) -> SettingSchema {
    SettingSchema {
        label: label.to_string(),
        description: None,
        value_type: value_type.to_string(),
        default: None,
        options: None,
        requires_restart,
        secret: false,
    }
}

fn schema_secret(label: &str, requires_restart: bool) -> SettingSchema {
    SettingSchema {
        label: label.to_string(),
        description: None,
        value_type: "secret".to_string(),
        default: None,
        options: None,
        requires_restart,
        secret: true,
    }
}

fn schema_select(label: &str, options: &[&str], requires_restart: bool) -> SettingSchema {
    SettingSchema {
        label: label.to_string(),
        description: None,
        value_type: "select".to_string(),
        default: None,
        options: Some(options.iter().map(|s| s.to_string()).collect()),
        requires_restart,
        secret: false,
    }
}
