//! A saved draft may have disconnected ports. It must still be bounded,
//! contain only identifiers and editor metadata, and be safe to diagnose.
use super::{Diagnostic, GraphDefinition, Layout};
use std::collections::{BTreeMap, BTreeSet};

const MAX_NODES: usize = 64;
const MAX_EDGES: usize = 192;
const MAX_GROUPS: usize = 16;
const MAX_DEPTH: usize = 4;
const MAX_MEMBERS: usize = 128;

fn sensitive(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    [
        "://",
        "data:",
        "bearer",
        "authorization",
        "cookie",
        "token",
        "secret",
        "credential",
        "private key",
        "api_key",
        "api-key",
        "apikey",
        "password",
        "base64",
        "ghp_",
        "github_pat_",
        "alia_model_",
        "密钥",
        "令牌",
        "密码",
    ]
    .iter()
    .any(|pattern| lower.contains(pattern))
        || lower
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|part| {
                ["sk-", "xoxb-", "xoxp-", "xoxa-"]
                    .iter()
                    .any(|p| part.starts_with(p))
                    || (part.len() >= 16
                        && ["eyj", "akia", "aiza", "ivborw0", "jvberi0"]
                            .iter()
                            .any(|p| part.starts_with(p)))
            })
}

fn identifier(value: &str, limit: usize) -> bool {
    (1..=limit).contains(&value.len())
        && value
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, b'_' | b'-' | b'.'))
        && !matches!(
            value,
            "." | ".." | "__proto__" | "prototype" | "constructor"
        )
        && !sensitive(value)
}

fn note(value: &str) -> bool {
    value.chars().count() <= 96
        && !value.chars().any(char::is_control)
        && !value.contains(['<', '>', '{', '}', '=', '\\', '/'])
        && !value
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|word| word.len() >= 24)
        && !sensitive(value)
}

pub fn validate_draft(graph: &GraphDefinition, layout: &Layout) -> Result<(), Vec<Diagnostic>> {
    let too_large = || {
        vec![Diagnostic::new(
            "size_limit",
            "graph",
            "size",
            "≤64 节点、192 条边、16 组、128 个成员引用、128 KiB",
            "超出限制",
            "减少节点、连线或布局数据",
        )]
    };
    if graph.nodes.len() > MAX_NODES
        || graph.edges.len() > MAX_EDGES
        || graph.groups.len() > MAX_GROUPS
        || graph.groups.iter().map(|g| g.members.len()).sum::<usize>() > MAX_MEMBERS
        || graph.nodes.iter().any(|n| {
            n.scope.len() > 3
                || n.candidates.len() > 128
                || n.text_only
                    .as_ref()
                    .is_some_and(|b| b.candidates.len() > 128)
        })
        || layout.positions.len() > MAX_NODES
        || layout.collapsed.len() > MAX_NODES
        || layout.notes.len() > MAX_NODES
    {
        return Err(too_large());
    }
    let id = |value: &str| identifier(value, 64);
    let reference = |value: &str| value.is_empty() || id(value);
    if !reference(&graph.entry)
        || !reference(&graph.result)
        || graph.nodes.iter().any(|n| {
            !id(&n.id)
                || !id(&n.kind)
                || n.profile
                    .iter()
                    .chain(&n.preferred)
                    .chain(&n.candidates)
                    .chain(
                        n.text_only.iter().flat_map(|b| {
                            b.profile.iter().chain(&b.preferred).chain(&b.candidates)
                        }),
                    )
                    .any(|p| !identifier(p, 128))
                || n.scope.iter().any(|name| !id(name))
        })
        || graph.edges.iter().any(|e| {
            !id(&e.id)
                || ![&e.from, &e.out, &e.to, &e.input]
                    .into_iter()
                    .all(|s| reference(s))
        })
        || graph
            .groups
            .iter()
            .any(|g| !id(&g.id) || !g.members.iter().all(|m| id(m)))
        || !layout
            .positions
            .keys()
            .chain(layout.notes.keys())
            .chain(&layout.collapsed)
            .all(|s| id(s))
    {
        return Err(vec![Diagnostic::new(
            "invalid_identifier",
            "graph",
            "id",
            "短标识符或部署引用",
            "非法内容已隐藏",
            "使用字母、数字、点、短横线或下划线，不要粘贴凭据或正文",
        )]);
    }
    if !(0.05..=8.0).contains(&layout.zoom)
        || layout
            .positions
            .values()
            .any(|p| [p.x, p.y].iter().any(|n| !n.is_finite() || n.abs() > 1e6))
        || !layout.notes.values().all(|value| note(value))
    {
        return Err(vec![Diagnostic::new(
            "invalid_layout",
            "layout",
            "metadata",
            "有限坐标、缩放 0.05–8、单行短注释",
            "不安全或超限",
            "移除载荷、链接、凭据和正文，注释最多 96 字",
        )]);
    }
    if !serde_json::to_vec(&(graph, layout)).is_ok_and(|bytes| bytes.len() <= 128 * 1024) {
        return Err(too_large());
    }
    Ok(())
}

/// Each node or group has at most one parent, so no graph expansion can
/// duplicate a host operation. Check parent chains iteratively before use.
pub(super) fn paths(graph: &GraphDefinition) -> Result<BTreeMap<String, String>, Vec<Diagnostic>> {
    let mut ids = BTreeSet::new();
    for id in graph
        .nodes
        .iter()
        .map(|v| &v.id)
        .chain(graph.groups.iter().map(|v| &v.id))
    {
        if !ids.insert(id) {
            return Err(vec![Diagnostic::new(
                "duplicate_id",
                id,
                "id",
                "唯一标识",
                "重复",
                "为节点或子图更换标识",
            )]);
        }
    }
    let mut parents = BTreeMap::new();
    for group in &graph.groups {
        if group.members.is_empty() {
            return Err(vec![Diagnostic::new(
                "empty_group",
                &group.id,
                "members",
                "至少一个子项",
                "空",
                "添加节点或解组",
            )]);
        }
        for member in &group.members {
            if !ids.contains(member) || parents.insert(member, &group.id).is_some() {
                return Err(vec![Diagnostic::new(
                    "group_member",
                    &group.id,
                    "members",
                    "存在且仅有一个父组的节点或子图",
                    member,
                    "修复子图引用，禁止重复展开",
                )]);
            }
        }
    }
    let mut paths = BTreeMap::new();
    for id in &ids {
        let mut current = *id;
        let mut path = vec![current.as_str()];
        while let Some(parent) = parents.get(current) {
            if path.contains(&parent.as_str()) {
                return Err(vec![Diagnostic::new(
                    "recursive_group",
                    parent,
                    "members",
                    "无环的子图",
                    "递归引用",
                    "移除指向自己或祖先的引用",
                )]);
            }
            if path.len() > MAX_DEPTH {
                return Err(vec![Diagnostic::new(
                    "group_depth",
                    id,
                    "members",
                    "最多四层子图",
                    "嵌套过深",
                    "展开最深的子图",
                )]);
            }
            path.push(parent.as_str());
            current = parent;
        }
        path.reverse();
        paths.insert((*id).clone(), path.join("/"));
    }
    for edge in &graph.edges {
        if !ids.insert(&edge.id) {
            return Err(vec![Diagnostic::new(
                "duplicate_id",
                &edge.id,
                "id",
                "唯一连线标识",
                "重复",
                "为连线更换标识",
            )]);
        }
    }
    Ok(paths)
}
