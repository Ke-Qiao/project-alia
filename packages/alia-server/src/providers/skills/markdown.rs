//! Markdown skill file loader
//!
//! Loads skill definitions from `.md` files with TOML frontmatter (`+++`).
//! File body (after the closing `+++`) becomes the `prompt_template`.
//!
//! ## Format
//!
//! ```markdown
//! +++
//! name = "my_skill"
//! display_name = "我的技能"
//! category = "utility"
//! intent_patterns = ["关键词1", "关键词2"]
//! preferred_tools = ["sensor_read", "memory_search"]
//! priority = 5
//! +++
//!
//! Prompt template content here...
//! ```

use std::collections::HashSet;
use std::path::Path;

use serde::Deserialize;

/// Parsed TOML frontmatter from a skill markdown file.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillFrontmatter {
    pub name: String,
    pub display_name: String,
    #[serde(default)]
    pub description: Option<String>,
    pub category: String,
    pub intent_patterns: Vec<String>,
    /// Tool names to prefer during this skill's execution.
    #[serde(default)]
    pub preferred_tools: Vec<String>,
    #[serde(default)]
    pub cacheable: bool,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
    #[serde(default)]
    pub priority: i32,
}

fn default_enabled() -> bool {
    true
}

/// A fully parsed skill file: frontmatter + body.
pub struct ParsedSkillFile {
    pub frontmatter: SkillFrontmatter,
    pub prompt_template: Option<String>,
}

/// Validate and normalize intent patterns shared by API, plugin, and markdown
/// skill definitions.
///
/// Patterns are trimmed and de-duplicated case-insensitively while preserving
/// the spelling of the first occurrence.
pub(crate) fn normalize_intent_patterns(patterns: &[String]) -> anyhow::Result<Vec<String>> {
    let mut normalized = Vec::with_capacity(patterns.len());
    let mut seen = HashSet::new();

    for pattern in patterns {
        let pattern = pattern.trim();
        if pattern.is_empty() {
            anyhow::bail!("intent_patterns must contain only non-empty strings");
        }

        if seen.insert(pattern.to_lowercase()) {
            normalized.push(pattern.to_string());
        }
    }

    if normalized.is_empty() {
        anyhow::bail!("intent_patterns must contain at least one non-empty string");
    }

    Ok(normalized)
}

/// Validate a JSON skill intent-pattern array and return normalized strings.
pub(crate) fn normalize_intent_patterns_json(
    value: &serde_json::Value,
) -> anyhow::Result<Vec<String>> {
    let values = value
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("intent_patterns must be a non-empty array of strings"))?;
    let mut patterns = Vec::with_capacity(values.len());

    for value in values {
        let pattern = value.as_str().ok_or_else(|| {
            anyhow::anyhow!("intent_patterns must be a non-empty array of strings")
        })?;
        patterns.push(pattern.to_string());
    }

    normalize_intent_patterns(&patterns)
}

/// Parse a single markdown skill file with TOML frontmatter.
///
/// The file must start with `+++`, followed by TOML content, then a closing `+++`.
/// Everything after the closing delimiter is the prompt template.
pub fn parse_skill_file(content: &str) -> anyhow::Result<ParsedSkillFile> {
    let content = content.trim();

    if !content.starts_with("+++") {
        anyhow::bail!("skill file must start with +++ TOML frontmatter delimiter");
    }

    let after_first = &content[3..];
    let end_pos = after_first
        .find("+++")
        .ok_or_else(|| anyhow::anyhow!("missing closing +++ delimiter"))?;

    let toml_str = &after_first[..end_pos];
    let body = after_first[end_pos + 3..].trim();

    let mut frontmatter: SkillFrontmatter = toml::from_str(toml_str)?;
    frontmatter.intent_patterns = normalize_intent_patterns(&frontmatter.intent_patterns)?;

    let prompt_template = if body.is_empty() {
        None
    } else {
        Some(body.to_string())
    };

    Ok(ParsedSkillFile {
        frontmatter,
        prompt_template,
    })
}

/// Load all `.md` skill files from a directory.
///
/// Files that fail to parse are logged and skipped (non-fatal).
pub async fn load_skill_files(dir: &Path) -> anyhow::Result<Vec<ParsedSkillFile>> {
    let mut skills = Vec::new();

    if !dir.exists() {
        tracing::debug!(path = %dir.display(), "skills directory does not exist, skipping");
        return Ok(skills);
    }

    let mut entries = tokio::fs::read_dir(dir).await?;
    while let Some(entry) = entries.next_entry().await? {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("md") {
            continue;
        }

        match tokio::fs::read_to_string(&path).await {
            Ok(content) => match parse_skill_file(&content) {
                Ok(parsed) => {
                    tracing::debug!(
                        file = %path.display(),
                        skill = %parsed.frontmatter.name,
                        "loaded skill from markdown"
                    );
                    skills.push(parsed);
                }
                Err(e) => {
                    tracing::warn!(
                        file = %path.display(),
                        error = %e,
                        "failed to parse skill file, skipping"
                    );
                }
            },
            Err(e) => {
                tracing::warn!(
                    file = %path.display(),
                    error = %e,
                    "failed to read skill file, skipping"
                );
            }
        }
    }

    tracing::info!(count = skills.len(), dir = %dir.display(), "loaded markdown skill files");
    Ok(skills)
}
