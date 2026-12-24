use std::collections::BTreeMap;

use axum::extract::{Query, State};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::auth::AuthUser;
use crate::error::Result;
use crate::state::AppState;

#[derive(Deserialize, Default)]
struct ListQuery {
    /// Optional namespace prefix filter (e.g. "core.ai", "plugin.zigbee")
    #[serde(default)]
    prefix: Option<String>,
}

#[derive(Debug, Serialize)]
struct SettingsUpdateResponse {
    success: bool,
    changed: Vec<String>,
    ignored_secret_values: Vec<String>,
    applied: Vec<String>,
    requires_restart: Vec<String>,
    ignored_runtime: Vec<String>,
    module_reports: Vec<crate::module::registry::ModuleSettingsApplyReport>,
    errors: Vec<String>,
}

async fn get_settings(
    State(state): State<AppState>,
    auth: AuthUser,
    Query(query): Query<ListQuery>,
) -> Result<Json<serde_json::Value>> {
    auth.require_admin()?;
    let entries = match query.prefix.as_deref() {
        Some(prefix) => state.settings.list_redacted(prefix).await,
        None => state.settings.all_redacted().await,
    };

    Ok(Json(serde_json::to_value(entries).unwrap_or_default()))
}

async fn update_settings(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(body): Json<BTreeMap<String, serde_json::Value>>,
) -> Result<Json<serde_json::Value>> {
    auth.require_admin()?;
    let (body, ignored_secret_values) = state.settings.filter_secret_placeholders(&body).await;
    let mut previous_values = BTreeMap::new();
    for key in body.keys() {
        previous_values.insert(key.clone(), state.settings.get(key).await);
    }
    let changed = state.settings.batch_update(&body).await;

    let mut requires_restart = Vec::new();
    let mut hot_updates = BTreeMap::new();
    for key in &changed {
        let value = body.get(key).cloned().unwrap_or(serde_json::Value::Null);
        let requires = state
            .settings
            .get_entry(key)
            .await
            .and_then(|entry| entry.schema)
            .is_some_and(|schema| schema.requires_restart);
        if requires {
            requires_restart.push(key.clone());
        } else {
            hot_updates.insert(key.clone(), value);
        }
    }

    let mut module_reports = Vec::new();
    let mut applied = Vec::new();
    let mut errors = Vec::new();
    if !hot_updates.is_empty() {
        let runtime_report = state.modules.apply_llm_runtime_settings(&hot_updates).await;
        if let Some(error) = &runtime_report.error {
            errors.push(format!("{}: {}", runtime_report.module, error));
            module_reports.push(runtime_report);
            rollback_settings(&state.settings, previous_values).await;
            return Ok(Json(
                serde_json::to_value(SettingsUpdateResponse {
                    success: false,
                    changed: Vec::new(),
                    ignored_secret_values,
                    applied: Vec::new(),
                    requires_restart: Vec::new(),
                    ignored_runtime: Vec::new(),
                    module_reports,
                    errors,
                })
                .unwrap_or_default(),
            ));
        }
        if !runtime_report.applied.is_empty() {
            applied.extend(runtime_report.applied.iter().cloned());
            module_reports.push(runtime_report);
        }

        module_reports.extend(state.modules.apply_settings(&hot_updates).await);
        for report in &module_reports {
            applied.extend(report.applied.iter().cloned());
            if let Some(error) = &report.error {
                errors.push(format!("{}: {}", report.module, error));
            }
        }

        let pipeline_applied = state
            .pipeline_policies
            .write()
            .await
            .apply_settings(&hot_updates);
        applied.extend(pipeline_applied);
        applied.sort();
        applied.dedup();
    }

    let ignored_runtime = hot_updates
        .keys()
        .filter(|key| !applied.contains(key))
        .cloned()
        .collect::<Vec<_>>();

    if !changed.is_empty() {
        if let Err(e) = state.settings.save().await {
            tracing::warn!(error = %e, "failed to persist settings");
        }
    }

    Ok(Json(
        serde_json::to_value(SettingsUpdateResponse {
            success: errors.is_empty(),
            changed,
            ignored_secret_values,
            applied,
            requires_restart,
            ignored_runtime,
            module_reports,
            errors,
        })
        .unwrap_or_default(),
    ))
}

async fn rollback_settings(
    settings: &crate::settings::SettingsRegistry,
    previous_values: BTreeMap<String, Option<serde_json::Value>>,
) {
    for (key, value) in previous_values {
        match value {
            Some(value) => settings.set(&key, value).await,
            None => {
                settings.remove(&key).await;
            }
        }
    }
}

pub fn routes() -> Router<AppState> {
    Router::new().route("/settings", get(get_settings).patch(update_settings))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::settings::SettingsRegistry;

    #[tokio::test]
    async fn failed_runtime_update_restores_existing_values_and_removes_new_keys() {
        let settings = SettingsRegistry::new();
        settings.set("core.llm.roles.major", json!("major")).await;
        let previous = BTreeMap::from([
            ("core.llm.roles.major".to_string(), Some(json!("major"))),
            ("core.llm.roles.temporary".to_string(), None),
        ]);
        settings
            .set("core.llm.roles.major", json!("invalid-profile"))
            .await;
        settings
            .set("core.llm.roles.temporary", json!("temporary"))
            .await;

        rollback_settings(&settings, previous).await;

        assert_eq!(
            settings.get("core.llm.roles.major").await,
            Some(json!("major"))
        );
        assert_eq!(settings.get("core.llm.roles.temporary").await, None);
    }
}
