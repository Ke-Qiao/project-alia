//! Skill registry
//!
//! DB-backed skill registry that loads skill definitions from PostgreSQL.
//! On first init, seeds default built-in skills if the table is empty.
//! Supports keyword-based intent matching with priority-based conflict resolution.
//!
//! Skills extend what the LLM **knows how to do well**. Each skill carries:
//! - Intent patterns for matching user messages
//! - A prompt template providing domain-specific LLM instructions
//! - Preferred tool bindings through the `skill_preferred_tools` junction table

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Utc;
use sea_orm::{
    ActiveModelTrait, ColumnTrait, ConnectionTrait, DatabaseConnection, DatabaseTransaction,
    EntityTrait, IsolationLevel, QueryFilter, QueryOrder, Set, TransactionTrait,
};
use sha2::{Digest, Sha256};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock, oneshot};
use uuid::Uuid;

use super::markdown;
use super::{SkillCandidate, SkillCatalog, SkillInfo, SkillMatch, SkillResolution};
use crate::entity::{registry_artifact, registry_dependency, skill, skill_preferred_tool, tool};
use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle, RuntimeTasks};
use crate::registry::{ArtifactRef, ArtifactRegistry, KIND_SKILL};

const OBSOLETE_BUILTIN_SKILLS: &[&str] =
    &["smart_light_control", "smart_ac_control", "smart_appliance"];

/// A loaded skill with its metadata for in-memory matching.
///
/// A skill is not callable. It is routing/context metadata plus a list of
/// preferred tool names resolved from `skill_preferred_tools`.
#[derive(Clone)]
pub struct LoadedSkill {
    pub id: Uuid,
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

/// DB-backed skill registry
pub struct SkillRegistry {
    db: Option<DatabaseConnection>,
    /// In-memory skill index (loaded from DB)
    skills: Arc<RwLock<Option<HashMap<String, LoadedSkill>>>>,
    changes: Arc<Mutex<bool>>,
    commits: RuntimeTasks,
    /// Minimum confidence threshold for matching
    min_confidence: f32,
    /// Optional directory for markdown skill files
    skills_dir: Option<PathBuf>,
    /// Unified artifact/dependency graph manager.
    artifacts: Option<Arc<ArtifactRegistry>>,
}

pub(crate) struct SkillChange {
    registry: Arc<SkillRegistry>,
    _guard: OwnedMutexGuard<bool>,
    transaction: DatabaseTransaction,
}

impl SkillChange {
    pub(crate) fn transaction(&self) -> &DatabaseTransaction {
        &self.transaction
    }

    pub(crate) async fn commit(self) -> anyhow::Result<()> {
        let snapshot = load_snapshot(&self.transaction).await?;
        let mut index = self.registry.skills.clone().write_owned().await;
        let (send, receive) = oneshot::channel();
        let registry = self.registry.clone();
        registry.commits.try_spawn("skill index commit", async move {
            let Self {
                registry,
                _guard,
                transaction,
            } = self;
            // A lost commit acknowledgement must never leave a stale index readable.
            *index = None;
            let result = transaction.commit().await;
            match &result {
                Ok(()) => *index = Some(snapshot),
                Err(error) => {
                    tracing::warn!(%error, "skill commit failed; reconciling index with database");
                    match registry.read_snapshot().await {
                        Ok(snapshot) => *index = Some(snapshot),
                        Err(error) => {
                            tracing::error!(%error, "skill index unavailable after commit failure");
                        }
                    }
                }
            }
            let _ = send.send(result);
            Ok(())
        })?;
        receive
            .await
            .map_err(|error| anyhow::anyhow!("skill commit owner exited: {error}"))??;
        Ok(())
    }
}

async fn load_snapshot(db: &impl ConnectionTrait) -> anyhow::Result<HashMap<String, LoadedSkill>> {
    let rows = skill::Entity::find()
        .filter(skill::Column::Enabled.eq(true))
        .order_by_desc(skill::Column::Priority)
        .all(db)
        .await?;
    let bindings = skill_preferred_tool::Entity::find().all(db).await?;
    let tools = tool::Entity::find()
        .filter(tool::Column::Enabled.eq(true))
        .all(db)
        .await?
        .into_iter()
        .map(|tool| (tool.id, tool.name))
        .collect::<HashMap<_, _>>();
    let mut preferred_tools: HashMap<Uuid, Vec<String>> = HashMap::new();
    for binding in bindings {
        if let Some(name) = tools.get(&binding.tool_id) {
            preferred_tools
                .entry(binding.skill_id)
                .or_default()
                .push(name.clone());
        }
    }
    Ok(rows
        .into_iter()
        .map(|row| {
            let keywords = row
                .intent_patterns
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(|s| s.to_lowercase()))
                        .collect()
                })
                .unwrap_or_default();
            (
                row.name.clone(),
                LoadedSkill {
                    id: row.id,
                    info: SkillInfo {
                        name: row.name,
                        display_name: row.display_name,
                        description: row.description.unwrap_or_default(),
                        category: row.category,
                    },
                    keywords,
                    preferred_tools: preferred_tools.remove(&row.id).unwrap_or_default(),
                    prompt_template: row.prompt_template,
                    cacheable: row.cacheable,
                    priority: row.priority,
                },
            )
        })
        .collect())
}

fn definition_digest(skill: &LoadedSkill) -> anyhow::Result<String> {
    let mut preferred_tools = skill.preferred_tools.iter().collect::<Vec<_>>();
    preferred_tools.sort();
    let bytes = serde_json::to_vec(&(
        "skill-definition-v1",
        skill.id,
        &skill.info,
        &skill.keywords,
        preferred_tools,
        &skill.prompt_template,
        skill.cacheable,
        skill.priority,
    ))?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

fn definition_digests(
    skills: &HashMap<String, LoadedSkill>,
) -> anyhow::Result<BTreeMap<String, String>> {
    skills
        .iter()
        .map(|(name, skill)| Ok((name.clone(), definition_digest(skill)?)))
        .collect()
}

fn catalog_fingerprint(definitions: &BTreeMap<String, String>) -> anyhow::Result<String> {
    Ok(format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&("skill-catalog-v1", definitions))?)
    ))
}

impl Default for SkillRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SkillRegistry {
    pub fn new() -> Self {
        Self {
            db: None,
            skills: Arc::new(RwLock::new(Some(HashMap::new()))),
            changes: Arc::new(Mutex::new(false)),
            commits: RuntimeTasks::default(),
            min_confidence: 0.3,
            skills_dir: None,
            artifacts: None,
        }
    }

    pub fn with_runtime(
        db: DatabaseConnection,
        artifacts: Arc<ArtifactRegistry>,
        skills_dir: Option<PathBuf>,
    ) -> Self {
        Self {
            db: Some(db),
            artifacts: Some(artifacts),
            skills_dir,
            ..Self::new()
        }
    }

    fn db(&self) -> anyhow::Result<&DatabaseConnection> {
        self.db
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("SkillRegistry not initialized"))
    }

    fn artifacts(&self) -> anyhow::Result<&ArtifactRegistry> {
        self.artifacts
            .as_deref()
            .ok_or_else(|| anyhow::anyhow!("SkillRegistry not initialized"))
    }

    async fn begin_snapshot(&self) -> anyhow::Result<DatabaseTransaction> {
        let tx = self
            .db()?
            .begin_with_config(Some(IsolationLevel::RepeatableRead), None)
            .await?;
        // Wait for an uncertain earlier COMMIT before establishing the read snapshot.
        tx.execute_unprepared("LOCK TABLE skills IN SHARE ROW EXCLUSIVE MODE")
            .await?;
        Ok(tx)
    }

    async fn read_snapshot(&self) -> anyhow::Result<HashMap<String, LoadedSkill>> {
        let tx = self.begin_snapshot().await?;
        let snapshot = load_snapshot(&tx).await?;
        tx.commit().await?;
        Ok(snapshot)
    }

    pub(crate) async fn begin_change(self: &Arc<Self>) -> anyhow::Result<SkillChange> {
        let guard = self.changes.clone().lock_owned().await;
        anyhow::ensure!(!*guard, "skill registry is stopping");
        let transaction = self.begin_snapshot().await?;
        Ok(SkillChange {
            registry: self.clone(),
            _guard: guard,
            transaction,
        })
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
                    .update_columns([
                        skill::Column::DisplayName,
                        skill::Column::Description,
                        skill::Column::Category,
                        skill::Column::IntentPatterns,
                        skill::Column::PromptTemplate,
                        skill::Column::Cacheable,
                        skill::Column::Enabled,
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
        let mut matched_keywords = 0;
        let mut total_weight = 0.0;

        for keyword in &skill.keywords {
            if intent_lower.contains(keyword) {
                matched_keywords += 1;
                // Longer keywords get higher weight (CJK chars count more)
                total_weight += keyword.chars().count() as f32 / 10.0;
            }
        }

        if matched_keywords == 0 {
            return 0.0;
        }

        let count_score = matched_keywords as f32 / skill.keywords.len().max(1) as f32;
        let weight_score = total_weight.min(1.0);

        (count_score * 0.6 + weight_score * 0.4).min(1.0)
    }

    /// Reload skills from DB into memory
    pub async fn reload(&self) -> anyhow::Result<()> {
        let guard = self.changes.lock().await;
        anyhow::ensure!(!*guard, "skill registry is stopping");
        let snapshot = self.read_snapshot().await?;
        tracing::info!(count = snapshot.len(), "loaded skills from database");
        *self.skills.write().await = Some(snapshot);
        Ok(())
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
}

#[async_trait]
impl ModuleLifecycle for SkillRegistry {
    fn name(&self) -> &'static str {
        "builtin_skills"
    }

    async fn init(&mut self) -> anyhow::Result<()> {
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

        self.reload().await?;
        Ok(())
    }

    async fn stop(&self) -> anyhow::Result<()> {
        *self.changes.lock().await = true;
        self.commits.close();
        self.commits.wait().await
    }

    async fn health_check(&self) -> ModuleHealth {
        if self.db.is_none() {
            ModuleHealth::Unhealthy("Database not initialized".into())
        } else if self.skills.read().await.is_none() {
            ModuleHealth::Degraded("Skill index unavailable".into())
        } else {
            ModuleHealth::Healthy
        }
    }
}

impl SkillRegistry {
    pub async fn catalog(&self) -> anyhow::Result<SkillCatalog> {
        let index = self.skills.read().await;
        let skills = index
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Skill index unavailable"))?;
        let mut ordered = skills.values().collect::<Vec<_>>();
        ordered.sort_by(|left, right| {
            right
                .priority
                .cmp(&left.priority)
                .then_with(|| left.info.name.cmp(&right.info.name))
        });
        let candidates = ordered
            .into_iter()
            .map(|skill| SkillCandidate {
                name: skill.info.name.clone(),
                display_name: skill.info.display_name.clone(),
                description: skill.info.description.clone(),
                category: skill.info.category.clone(),
                keywords: skill.keywords.clone(),
            })
            .collect();
        let definitions = definition_digests(skills)?;
        Ok(SkillCatalog {
            candidates,
            fingerprint: catalog_fingerprint(&definitions)?,
            definitions,
        })
    }

    pub async fn is_current(&self, catalog: &SkillCatalog) -> anyhow::Result<bool> {
        let index = self.skills.read().await;
        let skills = index
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Skill index unavailable"))?;
        Ok(catalog_fingerprint(&definition_digests(skills)?)? == catalog.fingerprint)
    }

    pub async fn match_skill(&self, intent: &str) -> anyhow::Result<Option<SkillMatch>> {
        let index = self.skills.read().await;
        let skills = index
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Skill index unavailable"))?;

        // Find best matching skill, using priority to break ties
        let mut best: Option<(&str, f32, i32)> = None; // (name, score, priority)

        for (name, skill) in skills.iter() {
            let score = Self::calculate_match_score(intent, skill);
            if score >= self.min_confidence {
                let dominated = match best {
                    Some((best_name, best_score, best_prio)) => {
                        score > best_score
                            || (score == best_score
                                && (skill.priority > best_prio
                                    || (skill.priority == best_prio && name.as_str() < best_name)))
                    }
                    None => true,
                };
                if dominated {
                    best = Some((name, score, skill.priority));
                }
            }
        }

        match best {
            Some((name, confidence, _)) => {
                tracing::debug!(skill = %name, confidence, "matched skill");
                Ok(Some(SkillMatch {
                    name: name.to_string(),
                    confidence,
                }))
            }
            None => {
                tracing::debug!("no skill matched");
                Ok(None)
            }
        }
    }

    pub async fn resolve(
        &self,
        catalog: &SkillCatalog,
        name: &str,
    ) -> anyhow::Result<Option<SkillResolution>> {
        let index = self.skills.read().await;
        let skills = index
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Skill index unavailable"))?;

        let Some(expected) = catalog.definitions.get(name) else {
            return Ok(None);
        };
        let Some(loaded) = skills.get(name) else {
            return Ok(None);
        };
        if definition_digest(loaded)? != *expected {
            return Ok(None);
        }

        Ok(Some(SkillResolution {
            skill_name: name.to_string(),
            system_prompt: loaded.prompt_template.clone(),
            preferred_tools: loaded.preferred_tools.clone(),
            cacheable: loaded.cacheable,
        }))
    }

    pub async fn list_skills(&self) -> anyhow::Result<Vec<SkillInfo>> {
        let index = self.skills.read().await;
        let skills = index
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("Skill index unavailable"))?;
        Ok(skills.values().map(|s| s.info.clone()).collect())
    }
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
        #[cfg(feature = "channel-embedded")]
        (
            "device_status",
            &["device_posture_read", "sensor_read", "sensor_list"],
        ),
        #[cfg(not(feature = "channel-embedded"))]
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
                "设备",
                "状态",
                "查看",
                "检查",
                "多少度",
                "开着",
                "device",
                "status",
                "check",
                "state"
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
                "ha",
                "灯",
                "灯光",
                "台灯",
                "这盏灯",
                "开灯",
                "关灯",
                "打开灯",
                "关闭灯",
                "打开",
                "关闭",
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
                "You are in the Home Assistant lights skill context. Use home_assistant_list_lights to inspect available Home Assistant light entities and home_assistant_light_control to turn lights on or off. Ask one short question if the target is unclear. Never list or control a device to guess which target the user meant. Do not claim a light state changed unless it came from a tool result.".into(),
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
                "声音",
                "聲音",
                "语音",
                "語音",
                "输入音量",
                "輸入音量",
                "播放音量",
                "调大",
                "調大",
                "调小",
                "調小",
                "调整",
                "調整",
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
                "自动",
                "每天",
                "当",
                "rule",
                "automation",
                "automate",
                "schedule",
                "如果",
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
#[path = "registry_tests.rs"]
mod tests;
