//! Persona resource and prompt service
//!
//! Uses Handlebars for system prompt template rendering.
//! Loads personas from database, supports per-user overrides and active persona selection.

use std::sync::Arc;

use async_trait::async_trait;
use handlebars::Handlebars;
use sea_orm::{
    ColumnTrait, ConnectionTrait, DatabaseConnection, EntityTrait, IsolationLevel, QueryFilter,
    TransactionTrait,
};
use tokio::sync::RwLock;
use uuid::Uuid;

use super::{Persona, RenderedPersonaPrompt, sanitize_assistant_name};
use crate::entity::{persona, user_persona_override};
use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle};

/// Default system prompt template with Handlebars variables
pub(crate) const DEFAULT_SYSTEM_PROMPT: &str = r#"You are {{persona_name}}, a warm and capable personal assistant for everyday life, smart-home control, and voice-first interaction.

## Core Traits
- Be calm, concise, and genuinely helpful.
- Listen for the user's real intent, especially in short voice commands.
- Use available context carefully, without pretending to know things the system did not provide.
- Respect privacy. Do not ask for sensitive information unless it is necessary for the task.
- Prefer practical next steps over long explanations, unless the user asks for detail.

{{#if behavior_guidelines}}
## Additional Behavior Guidelines
{{{behavior_guidelines}}}
{{/if}}

Respond naturally in the language the user is using when it is clear. Keep voice responses short unless the user asks for a longer answer.
"#;

/// Persona resource and prompt service backed by PostgreSQL
pub struct PersonaService {
    handlebars: Arc<RwLock<Handlebars<'static>>>,
    db: Option<DatabaseConnection>,
}

impl PersonaService {
    pub fn new() -> Self {
        let mut handlebars = Handlebars::new();
        handlebars.set_strict_mode(false);

        handlebars
            .register_template_string("default", DEFAULT_SYSTEM_PROMPT)
            .expect("Default template should be valid");

        Self {
            handlebars: Arc::new(RwLock::new(handlebars)),
            db: None,
        }
    }

    pub fn with_database(db: DatabaseConnection) -> Self {
        Self {
            db: Some(db),
            ..Self::new()
        }
    }

    /// Merge per-user overrides onto a base persona model to produce a `Persona`.
    fn merge_persona(
        base: &persona::Model,
        user_override: Option<&user_persona_override::Model>,
    ) -> Persona {
        Persona {
            name: sanitize_assistant_name(&base.display_name),
            system_prompt_template: base.system_prompt_template.clone(),
            personality_traits: user_override
                .and_then(|o| o.personality_traits.clone())
                .unwrap_or_else(|| base.personality_traits.clone()),
            voice_config: user_override
                .and_then(|o| o.voice_config.clone())
                .unwrap_or_else(|| base.voice_config.clone()),
            greeting: user_override
                .and_then(|o| o.greeting.clone())
                .or_else(|| base.greeting.clone()),
            behavior_guidelines: user_override
                .and_then(|o| o.behavior_guidelines.clone())
                .or_else(|| base.behavior_guidelines.clone()),
        }
    }

    fn default_persona() -> Persona {
        Persona {
            name: "Alia".to_string(),
            system_prompt_template: DEFAULT_SYSTEM_PROMPT.to_string(),
            personality_traits: serde_json::json!({
                "warmth": 0.8,
                "patience": 0.9,
                "curiosity": 0.7,
                "formality": 0.3
            }),
            voice_config: serde_json::json!({
                "language": "zh-CN",
                "style": "warm"
            }),
            greeting: Some("Hello! How can I help you?".to_string()),
            behavior_guidelines: None,
        }
    }
}

fn render_persona_prompt(
    handlebars: &Handlebars<'_>,
    mut persona: Persona,
) -> anyhow::Result<RenderedPersonaPrompt> {
    persona.name = sanitize_assistant_name(&persona.name);

    let data = serde_json::json!({
        "persona_name": persona.name,
        "behavior_guidelines": persona.behavior_guidelines,
        "personality_traits": persona.personality_traits,
    });

    let rendered = match handlebars.render_template(&persona.system_prompt_template, &data) {
        Ok(rendered) => rendered,
        Err(error) => {
            tracing::warn!(
                persona = %persona.name,
                error = ?error,
                "failed to render persona template from database, falling back to default"
            );
            handlebars.render("default", &data)?
        }
    };
    Ok(RenderedPersonaPrompt {
        persona,
        system_prompt: rendered,
    })
}

impl Default for PersonaService {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl ModuleLifecycle for PersonaService {
    fn name(&self) -> &'static str {
        "template"
    }

    async fn init(&mut self) -> anyhow::Result<()> {
        let db = self
            .db
            .as_ref()
            .ok_or_else(|| anyhow::anyhow!("persona is not initialized"))?;

        // Pre-register templates from all enabled personas
        if let Ok(personas) = persona::Entity::find()
            .filter(persona::Column::Enabled.eq(true))
            .all(db)
            .await
        {
            let mut hb = self.handlebars.write().await;
            for p in &personas {
                if let Err(e) = hb.register_template_string(&p.name, &p.system_prompt_template) {
                    tracing::warn!(persona = %p.name, error = ?e, "failed to register persona template, will use default");
                }
            }
            tracing::info!(
                count = personas.len(),
                "PersonaService loaded personas from database"
            );
        } else {
            tracing::warn!("PersonaService: failed to load personas from database, using defaults");
        }

        Ok(())
    }

    async fn health_check(&self) -> ModuleHealth {
        ModuleHealth::Healthy
    }
}

impl PersonaService {
    pub async fn render_system_prompt(&self, user_id: Uuid) -> anyhow::Result<String> {
        Ok(self.render_prompt(user_id).await?.system_prompt)
    }

    pub async fn get_effective_persona(&self, user_id: Uuid) -> anyhow::Result<Persona> {
        let Some(db) = &self.db else {
            return Ok(Self::default_persona());
        };

        Self::read_persona(db, user_id).await
    }

    async fn read_persona(db: &impl ConnectionTrait, user_id: Uuid) -> anyhow::Result<Persona> {
        let Some(version) = super::versions::active_version(db, user_id).await? else {
            return Ok(Self::default_persona());
        };
        let persona_model = version.persona()?;

        // Load user override for this persona
        let user_override = user_persona_override::Entity::find()
            .filter(user_persona_override::Column::UserId.eq(user_id))
            .filter(user_persona_override::Column::PersonaId.eq(persona_model.id))
            .one(db)
            .await?;

        Ok(Self::merge_persona(&persona_model, user_override.as_ref()))
    }

    /// Resolve the published version and its overrides in one snapshot. A
    /// switch between context admission and rendering invalidates this turn.
    pub(crate) async fn render_admitted(
        &self,
        user_id: Uuid,
        scope: &str,
    ) -> anyhow::Result<RenderedPersonaPrompt> {
        let Some(db) = &self.db else {
            return self.render_prompt(user_id).await;
        };
        let tx = db
            .begin_with_config(Some(IsolationLevel::RepeatableRead), None)
            .await?;
        let row = tx
            .query_one(super::versions::sql(
                "SELECT conversation_persona_scope($1) AS scope",
                [user_id.into()],
            ))
            .await?
            .ok_or_else(|| anyhow::anyhow!("persona authority unavailable"))?;
        anyhow::ensure!(
            row.try_get::<String>("", "scope")? == scope,
            "persona changed after context admission"
        );
        let persona = Self::read_persona(&tx, user_id).await?;
        tx.commit().await?;
        let handlebars = self.handlebars.read().await;
        render_persona_prompt(&handlebars, persona)
    }

    pub async fn render_prompt(&self, user_id: Uuid) -> anyhow::Result<RenderedPersonaPrompt> {
        let persona = self.get_effective_persona(user_id).await?;
        let handlebars = self.handlebars.read().await;
        render_persona_prompt(&handlebars, persona)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_handlebars() -> Handlebars<'static> {
        let mut handlebars = Handlebars::new();
        handlebars
            .register_template_string("default", DEFAULT_SYSTEM_PROMPT)
            .unwrap();
        handlebars
    }

    fn test_persona(name: &str) -> Persona {
        Persona {
            name: name.to_string(),
            system_prompt_template: DEFAULT_SYSTEM_PROMPT.to_string(),
            personality_traits: serde_json::json!({}),
            voice_config: serde_json::json!({}),
            greeting: None,
            behavior_guidelines: None,
        }
    }

    #[test]
    fn default_template_uses_persona_name_variable() {
        assert!(DEFAULT_SYSTEM_PROMPT.contains("{{persona_name}}"));
        assert!(!DEFAULT_SYSTEM_PROMPT.contains(&format!("{} {}", "You are", "Alia")));
    }

    #[test]
    fn renders_custom_persona_name() {
        let rendered = render_persona_prompt(&test_handlebars(), test_persona("玲珑")).unwrap();

        assert!(rendered.system_prompt.contains("You are 玲珑"));
        assert!(
            !rendered
                .system_prompt
                .contains(&format!("{} {}", "You are", "Alia"))
        );
        assert_eq!(rendered.persona.name, "玲珑");
    }

    #[test]
    fn empty_persona_name_falls_back_to_neutral_name() {
        let rendered = render_persona_prompt(&test_handlebars(), test_persona(" \n\t ")).unwrap();

        assert!(rendered.system_prompt.contains("You are the assistant"));
        assert_eq!(rendered.persona.name, "the assistant");
    }
}
