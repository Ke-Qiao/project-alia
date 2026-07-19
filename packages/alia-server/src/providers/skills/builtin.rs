//! Builtin Skills Provider
//!
//! DB-backed skill provider that loads skill definitions from PostgreSQL.
//! On first init, seeds default built-in skills if the table is empty.
//! Supports keyword-based intent matching with priority-based conflict resolution.
//!
//! Skills extend what the LLM **knows how to do well**. Each skill carries:
//! - Intent patterns for matching user messages
//! - A prompt template providing domain-specific LLM instructions
//! - Preferred tool bindings through the `skill_preferred_tools` junction table

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_trait::async_trait;
use chrono::Utc;
use sea_orm::{
    AccessMode, ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait,
    IsolationLevel, QueryFilter, QueryOrder, Set, TransactionTrait,
};
use tokio::sync::{Mutex, RwLock};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::markdown;
use crate::entity::{registry_artifact, registry_dependency, skill, skill_preferred_tool, tool};
use crate::module::lifecycle::{ModuleContext, ModuleHealth, ModuleLifecycle};
use crate::providers::adapter::{
    PluginSkillDefinition, ResolvedSkillMatch, SkillInfo, SkillMatch, SkillProvider,
    SkillResolution, SkillRoutingSnapshot,
};
use crate::registry::{ArtifactRef, ArtifactRegistry, KIND_SKILL};

const OBSOLETE_BUILTIN_SKILLS: &[&str] =
    &["smart_light_control", "smart_ac_control", "smart_appliance"];
const RELOAD_RETRY_INITIAL_DELAY: Duration = Duration::from_secs(1);
const RELOAD_RETRY_MAX_DELAY: Duration = Duration::from_secs(30);

/// A loaded skill with its metadata for in-memory matching.
///
/// A skill is not callable. It is routing/context metadata plus a list of
/// preferred tool names resolved from `skill_preferred_tools`.
#[derive(Clone)]
pub struct LoadedSkill {
    pub info: SkillInfo,
    /// Keywords that trigger this skill (from intent_patterns)
    pub keywords: Vec<String>,
    /// Tool names to prefer during this skill's execution.
    /// Empty means this skill only contributes prompt context.
    pub preferred_tools: Vec<String>,
    /// Response template / system prompt for LLM context
    pub prompt_template: Option<String>,
    /// Whether the response is cacheable
    pub cacheable: bool,
    /// Priority for conflict resolution (higher wins)
    pub priority: i32,
}

struct SkillCatalog {
    revision: u64,
    skills: HashMap<String, LoadedSkill>,
}

impl Default for SkillCatalog {
    fn default() -> Self {
        Self {
            // Runtime caches may outlive a server process. Starting from wall
            // clock time avoids reusing low revisions after ordinary restarts
            // while subsequent publishes remain process-local and monotonic.
            revision: Utc::now().timestamp_micros().max(0) as u64,
            skills: HashMap::new(),
        }
    }
}

/// DB-backed skills provider
#[derive(Clone)]
pub struct BuiltinSkills {
    db: Option<DatabaseConnection>,
    /// Last-known-good in-memory catalog and its monotonic revision.
    catalog: Arc<RwLock<SkillCatalog>>,
    /// Serializes the complete DB snapshot -> publish reload cycle.
    reload_lock: Arc<Mutex<()>>,
    /// Internal reload failure detail. Health responses only expose a sanitized
    /// degraded message; the detailed cause is emitted through tracing.
    last_reload_error: Arc<RwLock<Option<String>>>,
    retry_running: Arc<AtomicBool>,
    retry_pending: Arc<AtomicBool>,
    cancel_token: Option<CancellationToken>,
    /// Minimum confidence threshold for matching
    min_confidence: f32,
    /// Optional directory for markdown skill files
    skills_dir: Option<PathBuf>,
    /// Unified artifact/dependency graph manager.
    artifacts: Option<Arc<ArtifactRegistry>>,
}

impl Default for BuiltinSkills {
    fn default() -> Self {
        Self::new()
    }
}

impl BuiltinSkills {
    pub fn new() -> Self {
        Self {
            db: None,
            catalog: Arc::new(RwLock::new(SkillCatalog::default())),
            reload_lock: Arc::new(Mutex::new(())),
            last_reload_error: Arc::new(RwLock::new(None)),
            retry_running: Arc::new(AtomicBool::new(false)),
            retry_pending: Arc::new(AtomicBool::new(false)),
            cancel_token: None,
            min_confidence: 0.3,
            skills_dir: None,
            artifacts: None,
        }
    }

    fn db(&self) -> anyhow::Result<&DatabaseConnection> {
        self.db
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("BuiltinSkills not initialized"))
    }

    fn artifacts(&self) -> anyhow::Result<&ArtifactRegistry> {
        self.artifacts
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("BuiltinSkills not initialized"))
    }

    /// Build a complete enabled-skill catalog without touching live state.
    async fn build_catalog(
        &self,
        db: &impl ConnectionTrait,
    ) -> anyhow::Result<HashMap<String, LoadedSkill>> {
        let rows = skill::Entity::find()
            .filter(skill::Column::Enabled.eq(true))
            .order_by_desc(skill::Column::Priority)
            .all(db)
            .await?;
        let mut skills = HashMap::with_capacity(rows.len());

        for row in rows {
            let mut seen = HashSet::new();
            let keywords = row
                .intent_patterns
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|value| value.as_str())
                        .map(str::trim)
                        .filter(|pattern| !pattern.is_empty())
                        .map(str::to_lowercase)
                        .filter(|pattern| seen.insert(pattern.clone()))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            if keywords.is_empty() {
                tracing::warn!(
                    skill = %row.name,
                    "enabled skill has no valid intent patterns and cannot be matched"
                );
            }

            let preferred_tools = preferred_tool_names_for_skill(db, row.id).await?;

            skills.insert(
                row.name.clone(),
                LoadedSkill {
                    info: SkillInfo {
                        name: row.name,
                        display_name: row.display_name,
                        description: row.description.unwrap_or_default(),
                        category: row.category,
                    },
                    keywords,
                    preferred_tools,
                    prompt_template: row.prompt_template,
                    cacheable: row.cacheable,
                    priority: row.priority,
                },
            );
        }

        Ok(skills)
    }

    /// Reload and atomically publish one consistent database snapshot.
    async fn reload_catalog(&self) -> anyhow::Result<()> {
        let _reload_guard = self.reload_lock.lock().await;
        let db = self.db()?;

        let result: anyhow::Result<()> = async {
            let tx = db
                .begin_with_config(
                    Some(IsolationLevel::RepeatableRead),
                    Some(AccessMode::ReadOnly),
                )
                .await?;
            let candidate = self.build_catalog(&tx).await?;
            tx.commit().await?;

            let mut catalog = self.catalog.write().await;
            let revision = catalog.revision.saturating_add(1);
            *catalog = SkillCatalog {
                revision,
                skills: candidate,
            };
            let count = catalog.skills.len();
            drop(catalog);

            self.retry_pending.store(false, Ordering::Release);
            *self.last_reload_error.write().await = None;
            tracing::info!(count, revision, "loaded skills from database");
            Ok(())
        }
        .await;

        if let Err(error) = &result {
            *self.last_reload_error.write().await = Some(error.to_string());
        }

        result
    }

    fn schedule_reload_retry(&self) {
        self.retry_pending.store(true, Ordering::Release);
        let Some(cancel_token) = self.cancel_token.clone() else {
            return;
        };

        if self
            .retry_running
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return;
        }

        let provider = self.clone();
        tokio::spawn(async move {
            let mut delay = RELOAD_RETRY_INITIAL_DELAY;

            loop {
                tokio::select! {
                    _ = cancel_token.cancelled() => break,
                    _ = tokio::time::sleep(delay) => {}
                }

                if !provider.retry_pending.load(Ordering::Acquire) {
                    break;
                }

                let reload_result = tokio::select! {
                    _ = cancel_token.cancelled() => break,
                    result = provider.reload_catalog() => result,
                };

                match reload_result {
                    Ok(()) => {
                        tracing::info!("skill catalog reload retry succeeded");
                        break;
                    }
                    Err(error) => {
                        tracing::warn!(
                            error = %error,
                            retry_delay_secs = delay.as_secs(),
                            "skill catalog reload retry failed"
                        );
                        delay = delay.saturating_mul(2).min(RELOAD_RETRY_MAX_DELAY);
                    }
                }
            }

            provider.retry_running.store(false, Ordering::Release);
            if provider.retry_pending.load(Ordering::Acquire) && !cancel_token.is_cancelled() {
                provider.schedule_reload_retry();
            }
        });
    }

    /// Ensure default built-in skills are present.
    async fn seed_defaults(&self) -> anyhow::Result<()> {
        let db = self.db()?;
        self.remove_obsolete_builtin_skills().await?;
        let defaults = builtin_skill_seeds();
        tracing::info!(count = defaults.len(), "ensuring default built-in skills");
        skill::Entity::insert_many(defaults)
            .on_conflict(
                sea_orm::sea_query::OnConflict::column(skill::Column::Name)
                    // Builtin definition fields are code-owned and receive
                    // shipped upgrades. `enabled` is a user-owned runtime
                    // override and must survive module/server restarts.
                    .update_columns([
                        skill::Column::DisplayName,
                        skill::Column::Description,
                        skill::Column::Category,
                        skill::Column::IntentPatterns,
                        skill::Column::PromptTemplate,
                        skill::Column::Cacheable,
                        skill::Column::Priority,
                        skill::Column::Source,
                        skill::Column::UpdatedAt,
                    ])
                    .to_owned(),
            )
            .exec(db)
            .await?;
        self.artifacts()?.sync_existing_skill_artifacts().await?;

        Ok(())
    }

    async fn remove_obsolete_builtin_skills(&self) -> anyhow::Result<()> {
        let db = self.db()?;
        let tx = db.begin().await?;
        let skill_names = OBSOLETE_BUILTIN_SKILLS.to_vec();

        registry_dependency::Entity::delete_many()
            .filter(registry_dependency::Column::DependentKind.eq(KIND_SKILL))
            .filter(registry_dependency::Column::DependentName.is_in(skill_names.clone()))
            .exec(&tx)
            .await?;
        registry_dependency::Entity::delete_many()
            .filter(registry_dependency::Column::DependencyKind.eq(KIND_SKILL))
            .filter(registry_dependency::Column::DependencyName.is_in(skill_names.clone()))
            .exec(&tx)
            .await?;

        let skill_delete = skill::Entity::delete_many()
            .filter(skill::Column::Source.eq("builtin"))
            .filter(skill::Column::Name.is_in(skill_names.clone()))
            .exec(&tx)
            .await?;
        let artifact_delete = registry_artifact::Entity::delete_many()
            .filter(registry_artifact::Column::ArtifactKind.eq(KIND_SKILL))
            .filter(registry_artifact::Column::ArtifactName.is_in(skill_names))
            .filter(registry_artifact::Column::OwnerKind.eq("builtin"))
            .exec(&tx)
            .await?;
        tx.commit().await?;

        if skill_delete.rows_affected > 0 || artifact_delete.rows_affected > 0 {
            tracing::info!(
                skills = ?OBSOLETE_BUILTIN_SKILLS,
                rows = skill_delete.rows_affected,
                artifacts = artifact_delete.rows_affected,
                "removed obsolete built-in noop skills"
            );
        }
        Ok(())
    }

    /// Calculate match score between intent and skill keywords
    pub fn calculate_match_score(intent: &str, skill: &LoadedSkill) -> f32 {
        let intent_lower = intent.to_lowercase();
        let mut matched_keywords = 0usize;
        let mut longest_match = 0usize;

        for keyword in &skill.keywords {
            let keyword = keyword.trim();
            let keyword_lower = keyword.to_lowercase();
            if !keyword_lower.is_empty()
                && Self::intent_contains_trigger(&intent_lower, &keyword_lower)
            {
                matched_keywords += 1;
                longest_match = longest_match.max(keyword_lower.chars().count());
            }
        }

        if matched_keywords == 0 {
            return 0.0;
        }

        // Any valid trigger clears the configured 0.3 threshold. Longer and
        // multiple matches monotonically improve ranking without penalizing a
        // skill for having a richer trigger catalog.
        let length_bonus = (longest_match.min(12) as f32) * 0.025;
        let additional_match_bonus = ((matched_keywords - 1).min(5) as f32) * 0.08;
        (0.35 + length_bonus + additional_match_bonus).min(1.0)
    }

    fn intent_contains_trigger(intent: &str, trigger: &str) -> bool {
        if !trigger.is_ascii() {
            return intent.contains(trigger);
        }

        intent.match_indices(trigger).any(|(start, _)| {
            let end = start + trigger.len();
            let before_is_word = intent[..start]
                .chars()
                .next_back()
                .is_some_and(|character| character.is_ascii_alphanumeric() || character == '_');
            let after_is_word = intent[end..]
                .chars()
                .next()
                .is_some_and(|character| character.is_ascii_alphanumeric() || character == '_');
            !before_is_word && !after_is_word
        })
    }

    fn match_in_catalog(
        &self,
        intent: &str,
        skills: &HashMap<String, LoadedSkill>,
    ) -> Option<SkillMatch> {
        let mut best: Option<(SkillMatch, i32)> = None;

        for (name, skill) in skills {
            let score = Self::calculate_match_score(intent, skill);
            if score < self.min_confidence {
                continue;
            }

            let dominates = match &best {
                Some((best_match, best_priority)) => {
                    score > best_match.confidence
                        || (score == best_match.confidence && skill.priority > *best_priority)
                        || (score == best_match.confidence
                            && skill.priority == *best_priority
                            && name < &best_match.name)
                }
                None => true,
            };

            if dominates {
                best = Some((
                    SkillMatch {
                        name: name.clone(),
                        confidence: score,
                    },
                    skill.priority,
                ));
            }
        }

        best.map(|(matched, _)| matched)
    }

    fn resolve_in_catalog(
        skills: &HashMap<String, LoadedSkill>,
        matched: &SkillMatch,
    ) -> anyhow::Result<SkillResolution> {
        let loaded = skills
            .get(&matched.name)
            .ok_or_else(|| anyhow::anyhow!("Skill '{}' not found", matched.name))?;

        Ok(SkillResolution {
            skill_name: matched.name.clone(),
            system_prompt: loaded.prompt_template.clone(),
            preferred_tools: loaded.preferred_tools.clone(),
            cacheable: loaded.cacheable,
        })
    }

    /// Reload skills from DB into memory
    pub async fn reload(&self) -> anyhow::Result<()> {
        match self.reload_catalog().await {
            Ok(()) => Ok(()),
            Err(error) => {
                self.schedule_reload_retry();
                Err(error)
            }
        }
    }

    /// Sync markdown skill files into DB (upsert by name).
    ///
    /// File-defined skills overwrite DB rows with the same name on every init,
    /// making the files the authoritative source. Skills created via API that
    /// don't collide with file names are unaffected.
    async fn sync_markdown_skills(&self, dir: &std::path::Path) -> anyhow::Result<()> {
        let db = self.db()?;
        let files = markdown::load_skill_files(dir).await?;

        for parsed in files {
            let fm = &parsed.frontmatter;
            let now = Utc::now();
            let tool_ids = resolve_tool_ids(db, self.artifacts()?, &fm.preferred_tools).await?;

            let intent_patterns = serde_json::Value::Array(
                fm.intent_patterns
                    .iter()
                    .map(|s| serde_json::json!(s))
                    .collect(),
            );

            // Upsert: find by name → update or insert
            let existing = skill::Entity::find()
                .filter(skill::Column::Name.eq(&fm.name))
                .one(db)
                .await?;

            let skill_id = match existing {
                Some(row) => {
                    let skill_id = row.id;
                    let mut active: skill::ActiveModel = row.into();
                    active.display_name = Set(fm.display_name.clone());
                    active.description = Set(fm.description.clone());
                    active.category = Set(fm.category.clone());
                    active.intent_patterns = Set(intent_patterns);
                    active.source = Set("file".to_string());
                    active.prompt_template = Set(parsed.prompt_template);
                    active.cacheable = Set(fm.cacheable);
                    active.enabled = Set(fm.enabled);
                    active.priority = Set(fm.priority);
                    active.updated_at = Set(now);
                    active.update(db).await?;
                    tracing::debug!(skill = %fm.name, "updated skill from markdown file");
                    skill_id
                }
                None => {
                    let skill_id = Uuid::new_v4();
                    let active = skill::ActiveModel {
                        id: Set(skill_id),
                        name: Set(fm.name.clone()),
                        display_name: Set(fm.display_name.clone()),
                        description: Set(fm.description.clone()),
                        category: Set(fm.category.clone()),
                        intent_patterns: Set(intent_patterns),
                        source: Set("file".to_string()),
                        prompt_template: Set(parsed.prompt_template),
                        cacheable: Set(fm.cacheable),
                        enabled: Set(fm.enabled),
                        priority: Set(fm.priority),
                        created_at: Set(now),
                        updated_at: Set(now),
                    };
                    active.insert(db).await?;
                    tracing::debug!(skill = %fm.name, "inserted skill from markdown file");
                    skill_id
                }
            };

            self.artifacts()?
                .upsert_artifact(&ArtifactRef::skill(fm.name.clone()), "file")
                .await?;
            replace_skill_preferred_tool_ids(db, self.artifacts()?, skill_id, &fm.name, &tool_ids)
                .await?;
        }

        Ok(())
    }

    /// Get a skill by name from DB
    pub async fn get_by_name(&self, name: &str) -> anyhow::Result<Option<skill::Model>> {
        let db = self.db()?;
        Ok(skill::Entity::find()
            .filter(skill::Column::Name.eq(name))
            .one(db)
            .await?)
    }

    /// Create a new skill in DB
    pub async fn create(&self, model: skill::ActiveModel) -> anyhow::Result<skill::Model> {
        let db = self.db()?;
        let result = model.insert(db).await?;
        self.artifacts()?
            .upsert_artifact(&ArtifactRef::skill(result.name.clone()), &result.source)
            .await?;
        BuiltinSkills::reload(self).await?;
        Ok(result)
    }

    /// Update a skill in DB
    pub async fn update(&self, model: skill::ActiveModel) -> anyhow::Result<skill::Model> {
        let db = self.db()?;
        let result = model.update(db).await?;
        self.artifacts()?
            .upsert_artifact(&ArtifactRef::skill(result.name.clone()), &result.source)
            .await?;
        BuiltinSkills::reload(self).await?;
        Ok(result)
    }

    /// Delete a skill by ID
    pub async fn delete(&self, id: Uuid) -> anyhow::Result<bool> {
        let db = self.db()?;
        let Some(existing) = skill::Entity::find_by_id(id).one(db).await? else {
            return Ok(false);
        };
        let artifact = ArtifactRef::skill(existing.name);
        self.artifacts()?
            .ensure_no_external_dependents(std::slice::from_ref(&artifact))
            .await?;
        let result = skill::Entity::delete_by_id(id).exec(db).await?;
        self.artifacts()?.delete_artifact(&artifact).await?;
        BuiltinSkills::reload(self).await?;
        Ok(result.rows_affected > 0)
    }

    /// List all skills from DB (including disabled)
    pub async fn list_all_db(&self) -> anyhow::Result<Vec<skill::Model>> {
        let db = self.db()?;
        Ok(skill::Entity::find()
            .order_by_desc(skill::Column::Priority)
            .all(db)
            .await?)
    }
}

#[async_trait]
impl ModuleLifecycle for BuiltinSkills {
    fn name(&self) -> &'static str {
        "builtin_skills"
    }

    async fn init(&mut self, ctx: &ModuleContext) -> anyhow::Result<()> {
        self.db = Some(ctx.db.clone());
        self.artifacts = Some(ctx.artifacts.clone());
        self.cancel_token = Some(ctx.cancel_token.clone());
        self.skills_dir = ctx
            .config
            .resources
            .skills_dir
            .as_ref()
            .map(|d| ctx.config.resolve_path(d));
        self.seed_defaults().await?;

        // Sync markdown skill files into DB (if configured)
        if let Some(dir) = &self.skills_dir {
            if let Err(e) = self.sync_markdown_skills(dir).await {
                tracing::warn!(error = %e, dir = %dir.display(), "failed to sync markdown skills");
            }
        }

        if let Err(e) = ensure_builtin_skill_preferred_tools(self.db()?, self.artifacts()?).await {
            tracing::warn!(error = %e, "failed to ensure builtin skill preferred tools");
        }

        self.reload_catalog().await?;
        Ok(())
    }

    async fn health_check(&self) -> ModuleHealth {
        if self.db.is_none() {
            return ModuleHealth::Unhealthy("Database not initialized".into());
        }

        if self.last_reload_error.read().await.is_some() {
            let revision = self.catalog.read().await.revision;
            return ModuleHealth::Degraded(format!(
                "skill catalog reload failed; serving last-known-good revision {revision}"
            ));
        }

        ModuleHealth::Healthy
    }
}

#[async_trait]
impl SkillProvider for BuiltinSkills {
    async fn match_skill(&self, intent: &str) -> anyhow::Result<Option<SkillMatch>> {
        let catalog = self.catalog.read().await;
        let matched = self.match_in_catalog(intent, &catalog.skills);
        if let Some(matched) = &matched {
            tracing::debug!(
                skill = %matched.name,
                confidence = matched.confidence,
                intent_chars = intent.chars().count(),
                catalog_revision = catalog.revision,
                "matched skill"
            );
        } else {
            tracing::debug!(
                intent_chars = intent.chars().count(),
                catalog_revision = catalog.revision,
                "no skill matched"
            );
        }
        Ok(matched)
    }

    async fn resolve(&self, skill: &SkillMatch) -> anyhow::Result<SkillResolution> {
        let catalog = self.catalog.read().await;
        Self::resolve_in_catalog(&catalog.skills, skill)
    }

    async fn match_and_resolve(&self, intent: &str) -> anyhow::Result<SkillRoutingSnapshot> {
        let catalog = self.catalog.read().await;
        let matched = self
            .match_in_catalog(intent, &catalog.skills)
            .map(|matched| {
                let resolution = Self::resolve_in_catalog(&catalog.skills, &matched)?;
                Ok::<ResolvedSkillMatch, anyhow::Error>(ResolvedSkillMatch {
                    matched,
                    resolution,
                })
            })
            .transpose()?;

        Ok(SkillRoutingSnapshot {
            catalog_revision: catalog.revision,
            matched,
        })
    }

    async fn list_skills(&self) -> anyhow::Result<Vec<SkillInfo>> {
        let catalog = self.catalog.read().await;
        Ok(catalog
            .skills
            .values()
            .map(|skill| skill.info.clone())
            .collect())
    }

    async fn reload(&self) -> anyhow::Result<()> {
        BuiltinSkills::reload(self).await
    }

    async fn register_plugin_skill(
        &self,
        plugin_name: &str,
        def: PluginSkillDefinition,
    ) -> anyhow::Result<()> {
        let db = self.db()?;
        let now = Utc::now();
        let intent_patterns = markdown::normalize_intent_patterns(&def.intent_patterns)?;
        let intent_patterns = serde_json::Value::Array(
            intent_patterns
                .into_iter()
                .map(serde_json::Value::String)
                .collect(),
        );
        let tool_ids = resolve_tool_ids(db, self.artifacts()?, &def.preferred_tools).await?;

        // Upsert by name
        let existing = skill::Entity::find()
            .filter(skill::Column::Name.eq(&def.name))
            .one(db)
            .await?;

        let skill_id = match existing {
            Some(row) => {
                let skill_id = row.id;
                let mut active: skill::ActiveModel = row.into();
                active.display_name = Set(def.display_name);
                active.description = Set(def.description);
                active.category = Set(def.category);
                active.intent_patterns = Set(intent_patterns);
                active.source = Set(plugin_name.to_string());
                active.prompt_template = Set(def.prompt_template);
                active.cacheable = Set(def.cacheable);
                active.enabled = Set(true);
                active.priority = Set(def.priority);
                active.updated_at = Set(now);
                active.update(db).await?;
                skill_id
            }
            None => {
                let skill_id = Uuid::new_v4();
                let active = skill::ActiveModel {
                    id: Set(skill_id),
                    name: Set(def.name.clone()),
                    display_name: Set(def.display_name),
                    description: Set(def.description),
                    category: Set(def.category),
                    intent_patterns: Set(intent_patterns),
                    source: Set(plugin_name.to_string()),
                    prompt_template: Set(def.prompt_template),
                    cacheable: Set(def.cacheable),
                    enabled: Set(true),
                    priority: Set(def.priority),
                    created_at: Set(now),
                    updated_at: Set(now),
                };
                active.insert(db).await?;
                skill_id
            }
        };

        self.artifacts()?
            .upsert_artifact(&ArtifactRef::skill(def.name.clone()), plugin_name)
            .await?;
        replace_skill_preferred_tool_ids(db, self.artifacts()?, skill_id, &def.name, &tool_ids)
            .await?;

        tracing::info!(plugin = %plugin_name, skill = %def.name, "registered plugin skill");
        BuiltinSkills::reload(self).await?;
        Ok(())
    }

    async fn unregister_plugin_skills(&self, plugin_name: &str) -> anyhow::Result<u64> {
        let db = self.db()?;
        let tx = db.begin().await?;
        let artifacts = self
            .artifacts()?
            .owned_artifacts_in(&tx, "plugin", plugin_name, Some(KIND_SKILL))
            .await?;

        self.artifacts()?
            .ensure_no_external_dependents_in(&tx, &artifacts)
            .await?;

        let mut removed = 0;
        for artifact in &artifacts {
            let result = skill::Entity::delete_many()
                .filter(skill::Column::Name.eq(&artifact.name))
                .exec(&tx)
                .await?;
            removed += result.rows_affected;
            self.artifacts()?.delete_artifact_in(&tx, artifact).await?;
        }
        tx.commit().await?;

        if removed > 0 {
            tracing::info!(
                plugin = %plugin_name,
                count = removed,
                "unregistered plugin skills"
            );
            BuiltinSkills::reload(self).await?;
        }

        Ok(removed)
    }
}

async fn preferred_tool_names_for_skill(
    db: &impl ConnectionTrait,
    skill_id: Uuid,
) -> anyhow::Result<Vec<String>> {
    let bindings = skill_preferred_tool::Entity::find()
        .filter(skill_preferred_tool::Column::SkillId.eq(skill_id))
        .all(db)
        .await?;
    let mut names = Vec::with_capacity(bindings.len());

    for binding in bindings {
        if let Some(row) = tool::Entity::find_by_id(binding.tool_id).one(db).await? {
            if row.enabled {
                names.push(row.name);
            }
        }
    }

    Ok(names)
}

async fn replace_skill_preferred_tools(
    db: &DatabaseConnection,
    artifacts: &ArtifactRegistry,
    skill_id: Uuid,
    skill_name: &str,
    preferred_tool_names: &[String],
) -> anyhow::Result<()> {
    let tool_ids = resolve_tool_ids(db, artifacts, preferred_tool_names).await?;
    replace_skill_preferred_tool_ids(db, artifacts, skill_id, skill_name, &tool_ids).await
}

async fn resolve_tool_ids(
    db: &DatabaseConnection,
    artifacts: &ArtifactRegistry,
    tool_names: &[String],
) -> anyhow::Result<Vec<Uuid>> {
    let mut seen = HashSet::new();
    let mut tool_ids = Vec::new();

    for name in tool_names {
        if !seen.insert(name.as_str()) {
            tracing::warn!(tool = %name, "duplicate skill preferred tool ignored");
            continue;
        }
        let Some(tool) = tool::Entity::find()
            .filter(tool::Column::Name.eq(name))
            .one(db)
            .await?
        else {
            anyhow::bail!("skill references unknown tool '{name}'");
        };
        artifacts
            .upsert_artifact(&ArtifactRef::tool(tool.name.clone()), &tool.source)
            .await?;
        tool_ids.push(tool.id);
    }

    Ok(tool_ids)
}

async fn replace_skill_preferred_tool_ids(
    db: &DatabaseConnection,
    artifacts: &ArtifactRegistry,
    skill_id: Uuid,
    skill_name: &str,
    tool_ids: &[Uuid],
) -> anyhow::Result<()> {
    skill_preferred_tool::Entity::delete_many()
        .filter(skill_preferred_tool::Column::SkillId.eq(skill_id))
        .exec(db)
        .await?;

    let now = Utc::now();
    for tool_id in tool_ids {
        skill_preferred_tool::ActiveModel {
            skill_id: Set(skill_id),
            tool_id: Set(*tool_id),
            created_at: Set(now),
        }
        .insert(db)
        .await?;
    }

    let mut dependencies = Vec::with_capacity(tool_ids.len());
    for tool_id in tool_ids {
        if let Some(row) = tool::Entity::find_by_id(*tool_id).one(db).await? {
            dependencies.push(ArtifactRef::tool(row.name));
        }
    }
    artifacts
        .replace_dependencies(&ArtifactRef::skill(skill_name.to_string()), &dependencies)
        .await?;

    Ok(())
}

async fn ensure_builtin_skill_preferred_tools(
    db: &DatabaseConnection,
    artifacts: &ArtifactRegistry,
) -> anyhow::Result<()> {
    for (skill_name, preferred_tool_names) in builtin_skill_preferred_tools() {
        let Some(skill) = skill::Entity::find()
            .filter(skill::Column::Name.eq(*skill_name))
            .one(db)
            .await?
        else {
            continue;
        };
        let preferred_tool_names = preferred_tool_names
            .iter()
            .map(|name| name.to_string())
            .collect::<Vec<_>>();
        artifacts
            .upsert_artifact(&ArtifactRef::skill(*skill_name), "builtin")
            .await?;
        if let Err(error) = replace_skill_preferred_tools(
            db,
            artifacts,
            skill.id,
            skill_name,
            &preferred_tool_names,
        )
        .await
        {
            tracing::warn!(
                skill = %skill_name,
                preferred_tools = ?preferred_tool_names,
                error = %error,
                "failed to ensure builtin skill preferred tools"
            );
        }
    }
    Ok(())
}

pub fn builtin_skill_preferred_tools() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        ("timer_alarm", &["schedule_task"]),
        ("weather_query", &["sensor_read"]),
        ("device_status", &["sensor_read", "sensor_list"]),
        (
            "home_assistant_lights",
            &["home_assistant_list_lights", "home_assistant_light_control"],
        ),
        ("embedded_volume_control", &["embedded_volume_control"]),
        ("memory_query", &["memory_search"]),
        ("rule_management", &["schedule_task"]),
    ]
}

/// Generate seed data for all default built-in skills
pub fn builtin_skill_seeds() -> Vec<skill::ActiveModel> {
    let now = Utc::now();

    vec![
        // timer_alarm
        skill::ActiveModel {
            id: Set(Uuid::new_v4()),
            name: Set("timer_alarm".into()),
            display_name: Set("定时器/闹钟".into()),
            description: Set(Some("设置倒计时定时器或闹钟提醒".into())),
            category: Set("utility".into()),
            intent_patterns: Set(serde_json::json!([
                "定时",
                "计时",
                "提醒",
                "倒计时",
                "闹钟",
                "timer",
                "remind",
                "countdown",
                "alarm",
                "分钟后",
                "小时后",
                "秒后"
            ])),
            source: Set("builtin".to_string()),
            prompt_template: Set(Some(
                "You are in the timer/reminder skill context. Prefer schedule_task for timers, alarms, countdowns, and reminders. Convert relative times into structured schedule arguments; ask only if the time is ambiguous.".into(),
            )),
            cacheable: Set(false),
            enabled: Set(true),
            priority: Set(8),
            created_at: Set(now),
            updated_at: Set(now),
        },
        // weather_query
        skill::ActiveModel {
            id: Set(Uuid::new_v4()),
            name: Set("weather_query".into()),
            display_name: Set("天气查询".into()),
            description: Set(Some("查询当前天气或天气预报".into())),
            category: Set("information".into()),
            intent_patterns: Set(serde_json::json!([
                "天气",
                "气温",
                "温度",
                "下雨",
                "下雪",
                "预报",
                "湿度",
                "weather",
                "temperature",
                "forecast",
                "rain",
                "snow"
            ])),
            source: Set("builtin".to_string()),
            prompt_template: Set(Some(
                "You are in the weather/sensor information skill context. Prefer sensor tools when live or local readings are needed. If weather data is unavailable from sensors, say so instead of inventing it.".into(),
            )),
            cacheable: Set(true),
            enabled: Set(true),
            priority: Set(8),
            created_at: Set(now),
            updated_at: Set(now),
        },
        // device_status
        skill::ActiveModel {
            id: Set(Uuid::new_v4()),
            name: Set("device_status".into()),
            display_name: Set("设备状态查询".into()),
            description: Set(Some("查询智能设备的当前状态".into())),
            category: Set("information".into()),
            intent_patterns: Set(serde_json::json!([
                "设备状态",
                "查看设备",
                "检查设备",
                "多少度",
                "开着",
                "device status",
                "device state",
                "check device"
            ])),
            source: Set("builtin".to_string()),
            prompt_template: Set(Some(
                "You are in the device-status skill context. Prefer sensor tools to inspect available devices and readings. Do not claim a state unless it came from a tool result or known context.".into(),
            )),
            cacheable: Set(true),
            enabled: Set(true),
            priority: Set(6),
            created_at: Set(now),
            updated_at: Set(now),
        },
        // home_assistant_lights
        skill::ActiveModel {
            id: Set(Uuid::new_v4()),
            name: Set("home_assistant_lights".into()),
            display_name: Set("Home Assistant 灯光控制".into()),
            description: Set(Some("列出、查询或控制 Home Assistant 灯光实体".into())),
            category: Set("device".into()),
            intent_patterns: Set(serde_json::json!([
                "home assistant",
                "home assistant light",
                "灯",
                "灯光",
                "台灯",
                "这盏灯",
                "开灯",
                "关灯",
                "打开灯",
                "关闭灯",
                "照明",
                "有哪些灯",
                "列出灯",
                "能看到灯",
                "light",
                "lights",
                "lamp",
                "turn on light",
                "turn off light",
                "list lights"
            ])),
            source: Set("builtin".to_string()),
            prompt_template: Set(Some(
                "You are in the Home Assistant lights skill context. Use home_assistant_list_lights to inspect available Home Assistant light entities and home_assistant_light_control to turn lights on or off. If the user says this light, that light, 这盏灯, or 刚才那盏灯 and recent context names exactly one light entity, use that entity; otherwise list lights or ask a short clarification. Do not claim a light state changed unless it came from a tool result.".into(),
            )),
            cacheable: Set(false),
            enabled: Set(true),
            priority: Set(10),
            created_at: Set(now),
            updated_at: Set(now),
        },
        // embedded_volume_control
        skill::ActiveModel {
            id: Set(Uuid::new_v4()),
            name: Set("embedded_volume_control".into()),
            display_name: Set("嵌入式音量控制".into()),
            description: Set(Some("调整 alia-embedded 麦克风/扬声器音量".into())),
            category: Set("device".into()),
            intent_patterns: Set(serde_json::json!([
                "麦克风",
                "麦克風",
                "麥克風",
                "话筒",
                "話筒",
                "拾音",
                "收音",
                "扬声器",
                "揚聲器",
                "喇叭",
                "音量",
                "输入音量",
                "輸入音量",
                "播放音量",
                "声音调大",
                "聲音調大",
                "声音调小",
                "聲音調小",
                "调整音量",
                "調整音量",
                "microphone",
                "mic",
                "speaker",
                "volume",
                "capture volume",
                "playback volume",
                "audio volume",
                "louder",
                "quieter"
            ])),
            source: Set("builtin".to_string()),
            prompt_template: Set(Some(
                "You are in the embedded volume control skill context. Prefer embedded_volume_control for microphone/capture gain and speaker/playback volume. Map microphone, mic, 麦克风, 麥克風, 话筒, 話筒, 收音, 拾音, 输入音量, and 輸入音量 to capture_volume. Map speaker, 扬声器, 揚聲器, 喇叭, 播放音量, and output volume to playback_volume. For set requests, pass operation='set' and the numeric volume value.".into(),
            )),
            cacheable: Set(false),
            enabled: Set(true),
            priority: Set(9),
            created_at: Set(now),
            updated_at: Set(now),
        },
        // memory_query
        skill::ActiveModel {
            id: Set(Uuid::new_v4()),
            name: Set("memory_query".into()),
            display_name: Set("记忆查询".into()),
            description: Set(Some("查询自己的记忆（\"我之前说过什么\"）".into())),
            category: Set("memory".into()),
            intent_patterns: Set(serde_json::json!([
                "记得",
                "记忆",
                "之前说",
                "上次",
                "以前",
                "remember",
                "memory",
                "previously",
                "last time",
                "我说过",
                "你记得",
                "你还记得"
            ])),
            source: Set("builtin".to_string()),
            prompt_template: Set(Some(
                "You are in the memory-query skill context. Prefer memory_search to retrieve relevant memories before answering questions about prior preferences, conversations, or remembered facts.".into(),
            )),
            cacheable: Set(false),
            enabled: Set(true),
            priority: Set(7),
            created_at: Set(now),
            updated_at: Set(now),
        },
        // rule_management
        skill::ActiveModel {
            id: Set(Uuid::new_v4()),
            name: Set("rule_management".into()),
            display_name: Set("自动化规则管理".into()),
            description: Set(Some("语音管理自动化规则（创建/修改/删除）".into())),
            category: Set("automation".into()),
            intent_patterns: Set(serde_json::json!([
                "规则",
                "自动化",
                "rule",
                "automation",
                "automate",
                "schedule",
                "触发",
                "条件"
            ])),
            source: Set("builtin".to_string()),
            prompt_template: Set(Some(
                "You are in the automation-rules skill context. Prefer scheduling/automation tools for creating or changing rules. For destructive changes, ask for confirmation before claiming completion.".into(),
            )),
            cacheable: Set(false),
            enabled: Set(true),
            priority: Set(5),
            created_at: Set(now),
            updated_at: Set(now),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn weather_skill() -> LoadedSkill {
        LoadedSkill {
            info: SkillInfo {
                name: "weather_query".into(),
                display_name: "天气查询".into(),
                description: "查询天气".into(),
                category: "information".into(),
            },
            keywords: vec!["天气".into()],
            preferred_tools: vec!["sensor_read".into()],
            prompt_template: Some("Use live weather data.".into()),
            cacheable: true,
            priority: 8,
        }
    }

    #[tokio::test]
    async fn failed_reload_preserves_last_known_good_catalog_and_revision() {
        let mut provider = BuiltinSkills::new();
        provider.db = Some(DatabaseConnection::Disconnected);

        const LAST_GOOD_REVISION: u64 = 42;
        {
            let mut catalog = provider.catalog.write().await;
            catalog.revision = LAST_GOOD_REVISION;
            catalog
                .skills
                .insert("weather_query".into(), weather_skill());
        }

        let before = provider
            .match_and_resolve("今天天气如何")
            .await
            .expect("last-known-good catalog should be routable");
        let error = provider
            .reload()
            .await
            .expect_err("disconnected database should fail reload");
        assert!(error.to_string().contains("Disconnected"));

        let after = provider
            .match_and_resolve("今天天气如何")
            .await
            .expect("failed reload must retain last-known-good catalog");
        assert_eq!(before.catalog_revision, LAST_GOOD_REVISION);
        assert_eq!(after.catalog_revision, LAST_GOOD_REVISION);

        let before_match = before.matched.expect("weather should match before reload");
        let after_match = after
            .matched
            .expect("weather should still match after reload");
        assert_eq!(after_match.matched.name, before_match.matched.name);
        assert_eq!(
            after_match.resolution.skill_name,
            before_match.resolution.skill_name
        );
        assert_eq!(
            after_match.resolution.system_prompt,
            before_match.resolution.system_prompt
        );
        assert_eq!(
            after_match.resolution.preferred_tools,
            before_match.resolution.preferred_tools
        );

        assert!(matches!(
            provider.health_check().await,
            ModuleHealth::Degraded(message)
                if message.contains("serving last-known-good revision 42")
        ));
    }

    #[test]
    fn ascii_triggers_require_word_boundaries() {
        for (trigger, false_positive, positive) in [
            ("mic", "dynamic volume", "set mic volume"),
            ("light", "a delightful answer", "turn on light"),
            ("rain", "training plan", "rain tomorrow"),
        ] {
            let mut skill = weather_skill();
            skill.keywords = vec![trigger.into()];

            assert_eq!(
                BuiltinSkills::calculate_match_score(false_positive, &skill),
                0.0,
                "{trigger} must not match inside another ASCII word"
            );
            assert!(
                BuiltinSkills::calculate_match_score(positive, &skill) > 0.3,
                "{trigger} should match as a standalone ASCII word"
            );
        }
    }
}
