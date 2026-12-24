//! Bind only published, eligible deployments. The node's allow-list narrows
//! the published order and never adds a saved-only or background profile.
use super::{CompiledGraph, Diagnostic, GraphDefinition, Node, NodeBinding, validation::paths};
use crate::config::{DeploymentConfig, LlmProfileKind};
use std::collections::{BTreeMap, BTreeSet};

/// Assess authoring-time coverage against a single candidate at a time.
/// Combining two providers' independent successes cannot prove mixed input.
pub(super) fn accepts(config: &DeploymentConfig, id: &str, input: &str, now: i64) -> bool {
    let Some(profile) = config.profiles.get(id) else {
        return false;
    };
    if !config.allows(id, "conversation") || profile.kind != LlmProfileKind::Chat {
        return false;
    }
    let policy = config.autoflow.policies.get(id);
    let declared = |name: &str| profile.combinations.iter().any(|c| c == name);
    let verified = |name: &str| {
        policy.is_none_or(|p| !p.require_evidence)
            || crate::deployment::evidence::confirmed(config, id, name, now)
    };
    if !declared("text") || !verified("text") {
        return false;
    }
    if input == "text" {
        return true;
    }
    if !declared("multimodal") {
        return false;
    }
    if input == "office" && !declared("office_documents") {
        return false;
    }
    if let Some(policy) = policy.filter(|p| !p.inputs.is_empty()) {
        let has = |name: &str| policy.inputs.iter().any(|c| c == name) && verified(name);
        has(input) && (input != "mixed" || has("image") && has("audio"))
    } else {
        verified("multimodal")
    }
}

fn required_input(kind: &str) -> &'static str {
    match kind {
        "describe_image" => "image",
        "describe_video" => "video_audio",
        "transcribe" => "audio",
        _ => "text",
    }
}

/// Dynamic eligibility is checked at preview and again at publish. Never
/// consult the current clock when loading a stored graph or verifying its hash.
pub(crate) fn required_gap(config: &DeploymentConfig, plan: &CompiledGraph) -> Option<Diagnostic> {
    let now = chrono::Utc::now().timestamp();
    plan.bindings.iter().find_map(|(kind, binding)| {
        let input = required_input(kind);
        if kind == "live"
            || binding
                .candidates
                .iter()
                .any(|id| accepts(config, id, input, now))
        {
            return None;
        }
        Some(Diagnostic::new(
            "required_evidence",
            plan.steps.get(kind).map_or(kind.as_str(), String::as_str),
            if kind == "native_text" {
                "text_only"
            } else {
                "profile"
            },
            input,
            "没有有效的组合证据",
            "请在模型接入页验证该组合，或为当前节点选择已验证的部署",
        ))
    })
}

pub fn check_required(config: &DeploymentConfig, plan: &CompiledGraph) -> anyhow::Result<()> {
    if let Some(gap) = required_gap(config, plan) {
        anyhow::bail!(
            "missing verified {} capability at {}",
            gap.expected,
            gap.path
        );
    }
    Ok(())
}

/// Only hard references prevent disabling a deployment. A soft preference may
/// go away, and is reconsidered if that deployment becomes available again.
pub fn references(graph: &GraphDefinition, profile: &str) -> Vec<String> {
    let paths = paths(graph).unwrap_or_default();
    let mut references = vec![];
    for node in &graph.nodes {
        let path = paths.get(&node.id).unwrap_or(&node.id);
        if node.profile.as_deref() == Some(profile) {
            references.push(path.clone());
        }
        if node.text_only.as_ref().and_then(|b| b.profile.as_deref()) == Some(profile) {
            references.push(format!("{path}/纯文字"));
        }
    }
    references
}

enum Request<'a> {
    Auto {
        preferred: Option<&'a String>,
        allowed: &'a [String],
    },
    Fixed(&'a String),
}

fn request<'a>(
    profile: Option<&'a String>,
    preferred: Option<&'a String>,
    allowed: &'a [String],
    path: &str,
) -> Result<Request<'a>, Vec<Diagnostic>> {
    if profile.is_some() && (preferred.is_some() || !allowed.is_empty())
        || allowed.iter().collect::<BTreeSet<_>>().len() != allowed.len()
        || preferred.is_some_and(|p| !allowed.is_empty() && !allowed.contains(p))
    {
        return Err(vec![Diagnostic::new(
            "binding_conflict",
            path,
            "profile",
            "固定部署或自动候选范围",
            "约束冲突",
            "固定时清除首选和候选范围。自动时去掉重复候选，并在范围内选择首选",
        )]);
    }
    Ok(match profile {
        Some(profile) => Request::Fixed(profile),
        None => Request::Auto { preferred, allowed },
    })
}

fn resolve(
    config: &DeploymentConfig,
    kind: &str,
    path: &str,
    request: Request<'_>,
) -> Result<NodeBinding, Vec<Diagnostic>> {
    let live = kind == "live";
    let converter = matches!(kind, "describe_image" | "describe_video" | "transcribe");
    let published = if live {
        config.live_candidates()
    } else {
        config.chat_candidates()
    };
    let mut binding = match request {
        Request::Fixed(id) => NodeBinding {
            fixed: true,
            preferred: None,
            candidates: vec![id.clone()],
        },
        Request::Auto { preferred, allowed } => NodeBinding {
            fixed: false,
            preferred: preferred.or(config.autoflow.preferred.as_ref()).cloned(),
            candidates: published
                .iter()
                .filter(|id| allowed.is_empty() || allowed.contains(id))
                .cloned()
                .collect(),
        },
    };
    let mut seen = BTreeSet::new();
    binding.candidates.retain(|id| {
        seen.insert(id.clone())
            && !config.autoflow.disabled.contains(id)
            && if live {
                published.contains(id)
            } else {
                config.allows(id, "conversation")
                    && config
                        .profiles
                        .get(id)
                        .is_some_and(|p| p.kind == LlmProfileKind::Chat)
                    && (published.contains(id)
                        || config
                            .autoflow
                            .policies
                            .get(id)
                            .is_none_or(|p| !p.require_evidence))
            }
    });
    if binding.candidates.is_empty() {
        return Err(vec![Diagnostic::new(
            if live {
                if published.is_empty() {
                    "live_unavailable"
                } else {
                    "live_binding"
                }
            } else {
                "chat_profile"
            },
            path,
            "profile",
            if live {
                "已启用的 Live 部署"
            } else {
                "允许用于对话的部署"
            },
            "未找到可用目标",
            "检查部署、用途和候选范围，或仅将当前绑定改为自动",
        )]);
    }
    if converter {
        binding.candidates.retain(|id| {
            let input = required_input(kind);
            config.autoflow.policies.get(id).is_none_or(|policy| {
                policy.inputs.is_empty() || policy.inputs.iter().any(|v| v == input)
            }) && config.profiles[id]
                .combinations
                .iter()
                .any(|s| s == "multimodal")
        });
        if binding.candidates.is_empty() {
            return Err(vec![Diagnostic::new(
                "multimodal_required",
                path,
                "profile",
                "已验证的 multimodal 组合",
                "未获准直接接收原件",
                "为该步骤启用可接收原件的部署",
            )]);
        }
    }
    binding.preferred = binding.preferred.filter(|p| binding.candidates.contains(p));
    Ok(binding)
}

pub(super) fn bind(
    by_kind: &BTreeMap<&str, &Node>,
    paths: &BTreeMap<String, String>,
    config: &DeploymentConfig,
) -> Result<(String, BTreeMap<String, NodeBinding>), Vec<Diagnostic>> {
    if config.validate().is_err() {
        return Err(vec![Diagnostic::new(
            "deployment",
            "graph",
            "profile",
            "通过验证的部署快照",
            "部署无效",
            "先校验模型、协议与组合声明",
        )]);
    }
    let mut bindings = BTreeMap::new();
    for (&kind, node) in by_kind {
        if !matches!(
            kind,
            "live" | "native" | "summarize" | "describe_image" | "describe_video" | "transcribe"
        ) {
            continue;
        }
        let path = &paths[&node.id];
        let legacy = if kind == "live" {
            config.live.as_ref().map(|v| &v.provider)
        } else {
            Some(&config.conversation)
        };
        let profile = node
            .profile
            .as_ref()
            .or(if node.auto { None } else { legacy });
        let policy = request(profile, node.preferred.as_ref(), &node.candidates, path)?;
        let binding = resolve(config, kind, path, policy)?;
        bindings.insert(kind.to_owned(), binding);
        if let Some(branch) = &node.text_only {
            let path = &format!("{path}/纯文字");
            let policy = request(
                branch.profile.as_ref(),
                branch.preferred.as_ref(),
                &branch.candidates,
                path,
            )?;
            bindings.insert(
                "native_text".into(),
                resolve(config, "native_text", path, policy)?,
            );
        }
    }
    let main = ["live", "native", "summarize"]
        .into_iter()
        .find_map(|kind| bindings.get(kind))
        .ok_or_else(|| {
            vec![Diagnostic::new(
                "missing_model",
                "graph",
                "result",
                "可执行的对话模型",
                "无模型",
                "接入原生模型或完整的复合子图",
            )]
        })?;
    let profile = &main.candidates[0];
    if by_kind.contains_key("summarize") {
        // An old single-destination conversion confirmation cannot authorize
        // a second endpoint. Additional targets require explicit publication.
        for (_, kind, _, _, _) in super::catalog::CONVERSIONS {
            let Some(converter) = by_kind.get(kind) else {
                return Err(vec![Diagnostic::new(
                    "missing_converter",
                    "graph",
                    "parts",
                    kind,
                    "缺少转换节点",
                    "补齐转换步骤，禁止隐式回退",
                )]);
            };
            if bindings[kind]
                .candidates
                .iter()
                .any(|id| id != profile && !config.chat_candidates().contains(id))
            {
                return Err(vec![Diagnostic::new(
                    "egress_changed",
                    &paths[&converter.id],
                    "profile",
                    "已获准的转换部署",
                    "外发对象不同",
                    "先明确启用转换目标，或选择与归纳相同的部署",
                )]);
            }
        }
    }
    if let Some(tts) = by_kind.get("tts")
        && config.tts.is_none()
    {
        return Err(vec![Diagnostic::new(
            "tts_unavailable",
            &paths[&tts.id],
            "audio",
            "已配置的合成服务",
            "未配置",
            "配置 TTS 或直接交付文字",
        )]);
    }
    Ok((profile.clone(), bindings))
}
