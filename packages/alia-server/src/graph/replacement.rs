//! Replacement is a pure edit proposal. Preserve the identity of every
//! boundary edge, never synthesize a compensating conversion outside the cut.
use super::{
    CompiledGraph, Diagnostic, Edge, GraphDefinition, Group, Impact, Replacement, compile,
    templates,
};
use crate::config::DeploymentConfig;
use std::collections::{BTreeMap, BTreeSet};

fn impact(item: &str, status: &str, detail: &str) -> Impact {
    Impact {
        item: item.into(),
        status: status.into(),
        detail: detail.into(),
    }
}

fn changes(native: bool, plan: &CompiledGraph, config: &DeploymentConfig) -> Vec<Impact> {
    let profile = &plan.profile;
    let binding = &config.profiles[profile];
    let speech = plan.steps.contains_key("tts");
    let budget = plan.budget;
    let supports = |key: &str| binding.combinations.iter().any(|s| s == key);
    // A single media part is the minimum useful request for this comparison.
    // A tool result must fit on the same allowance as the first answer.
    let tool_round = |raw: bool| {
        plan.scope.iter().any(|name| name == "tools")
            && binding.request.tool_choice.as_deref() != Some("none")
            && supports(if raw {
                "multimodal_tools"
            } else {
                "text_tools"
            })
            && budget >= if raw { 2 } else { 3 }
    };
    let tools = if tool_round(native) {
        if supports("tool_images") {
            "可申请工具，协议允许回填文字和图片。"
        } else {
            "可申请工具，协议只允许回填文字。"
        }
    } else {
        "无法保证工具续轮，范围、组合声明或累计预算不支持。"
    };
    let scope = if plan.scope.is_empty() {
        "无".into()
    } else {
        plan.scope.join("、")
    };
    let media = if native { "preserve" } else { "convert" };
    vec![
        impact(
            "原始部件",
            media,
            if native {
                "原件直接进入模型，无独立描述或转写。"
            } else {
                "仅对出现的图片、视频、语音逐件转换，归纳只见派生文字。"
            },
        ),
        impact(
            "部件顺序",
            "preserve",
            "保留原始序号与重复文字，不按坐标或完成时间重排。",
        ),
        impact(
            "视频时序和音轨",
            media,
            if native {
                "保留 MP4 与同步音轨，缺少音轨时拒绝。"
            } else {
                "描述步骤读取完整视频及音轨，归纳阶段不再接收时间序列。"
            },
        ),
        impact(
            "文档结构",
            if native { "preserve" } else { "loss" },
            if native && supports("office_documents") {
                "已声明 PDF、DOCX 和 ODT 原件输入。"
            } else if native {
                "可发送 PDF 原件。当前部署未声明 DOCX 和 ODT 输入。"
            } else {
                "复合图拒绝文档，不能将文档转写为文字。"
            },
        ),
        impact(
            "独立转写",
            if native { "loss" } else { "convert" },
            if native {
                "不再产生单独的描述或转写，依赖它们的下游必须先断开。"
            } else {
                "语音转写为带来源的文字，仅用于本次归纳。"
            },
        ),
        impact(
            "输入音色",
            if native { "preserve" } else { "loss" },
            if native {
                "模型直接接收原声与环境声。"
            } else {
                "归纳阶段没有原声音色，环境声不能由文字还原。"
            },
        ),
        impact(
            "工具结果",
            if tool_round(!native) && !tool_round(native) {
                "loss"
            } else {
                "preserve"
            },
            &format!(
                "申请范围为{scope}。单个媒体部件下，{tools}实际申请仍受可见目录、当轮策略和授权限制。转换步骤禁用工具。"
            ),
        ),
        impact(
            "可中断性",
            "preserve",
            if speech {
                "保留显式 TTS 和交付门控，停止后禁止恢复旧输出。"
            } else {
                "只交付最终文字，仍由宿主处理取消与撤权。"
            },
        ),
        impact(
            "外发对象",
            media,
            &format!(
                "使用同一部署 {profile}。{}",
                if native {
                    "直接发送有序原件。"
                } else {
                    "每件原件独立发送，随后另发文字给归纳步骤。"
                }
            ),
        ),
        impact(
            "延迟与预算",
            media,
            &format!(
                "累计上限 {budget} 次。{}实际耗时以运行记录为准。",
                if native {
                    "无工具直答请求一次。"
                } else {
                    "每个媒体部件一次转换，再请求一次归纳。"
                }
            ),
        ),
    ]
}

fn blocked(diagnostics: Vec<Diagnostic>, mut impacts: Vec<Impact>) -> Replacement {
    for diagnostic in &diagnostics {
        impacts.push(impact(&diagnostic.expected, "block", &diagnostic.fix));
    }
    Replacement {
        graph: None,
        diagnostics,
        impacts,
        mapping: vec![],
    }
}

fn selection_error() -> Vec<Diagnostic> {
    vec![Diagnostic::new(
        "replacement_boundary",
        "graph",
        "selected",
        "完整复合子图或一个原生模型",
        "选择与目标不匹配",
        "选择分派、三种转换、合并与归纳，或单独选择原生模型。保留输入、范围和交付节点",
    )]
}

fn fresh(base: &str, used: &mut BTreeSet<String>) -> String {
    let mut id = base.to_owned();
    let mut n = 1;
    while !used.insert(id.clone()) {
        n += 1;
        id = format!("{base}_{n}");
    }
    id
}

/// Return the expanded leaf IDs for each subgraph. Only called after
/// compilation has established unique IDs and bounded, acyclic nesting.
fn regions(graph: &GraphDefinition) -> BTreeMap<String, BTreeSet<String>> {
    let mut result: BTreeMap<String, BTreeSet<String>> = graph
        .nodes
        .iter()
        .map(|n| (n.id.clone(), BTreeSet::from([n.id.clone()])))
        .collect();
    for _ in 0..graph.groups.len() {
        for group in &graph.groups {
            if group.members.iter().all(|id| result.contains_key(id)) {
                let members = group
                    .members
                    .iter()
                    .flat_map(|id| result[id].iter().cloned())
                    .collect();
                result.insert(group.id.clone(), members);
            }
        }
    }
    result
}

pub fn replacement(
    graph: &GraphDefinition,
    selected: &[String],
    target: &str,
    config: &DeploymentConfig,
) -> Replacement {
    let compiled = match compile(graph, config) {
        Ok(plan) => plan,
        Err(diagnostics) => return blocked(diagnostics, vec![]),
    };
    let native = target == "native";
    if selected.is_empty()
        || selected.len() > graph.nodes.len() + graph.groups.len()
        || !matches!(
            (compiled.mode.as_str(), target),
            ("composite", "native") | ("native" | "spoken", "composite")
        )
    {
        return blocked(selection_error(), vec![]);
    }
    let expanded = regions(graph);
    let Some(selected_regions) = selected
        .iter()
        .map(|id| expanded.get(id))
        .collect::<Option<Vec<_>>>()
    else {
        return blocked(selection_error(), vec![]);
    };
    let chosen: BTreeSet<_> = selected_regions.into_iter().flatten().cloned().collect();
    let templates = templates(config);
    let composite = &templates["composite"];
    let kinds = &composite.groups[0].members;
    let inside = |kind: &String| {
        if native {
            kinds.contains(kind)
        } else {
            kind == "native"
        }
    };
    let expected = graph
        .nodes
        .iter()
        .filter(|n| inside(&n.kind))
        .map(|n| n.id.clone())
        .collect::<BTreeSet<_>>();
    let impacts = changes(native, &compiled, config);
    if chosen != expected {
        return blocked(selection_error(), impacts);
    }
    // A partially overlapping group has no unambiguous replacement parent.
    if let Some(group) = graph.groups.iter().find(|g| {
        let region = &expanded[&g.id];
        !region.is_disjoint(&chosen) && !region.is_subset(&chosen) && !region.is_superset(&chosen)
    }) {
        return blocked(
            vec![Diagnostic::new(
                "crossing_group",
                &group.id,
                "members",
                "单一子图边界",
                "分组交叉",
                "先解开跨越替换区域的分组",
            )],
            impacts,
        );
    }
    let mut candidate = graph.clone();
    let removed = expanded
        .iter()
        .filter(|(_, members)| members.is_subset(&chosen))
        .map(|(id, _)| id.clone())
        .collect::<BTreeSet<_>>();
    candidate.nodes.retain(|n| !chosen.contains(&n.id));
    candidate.groups.retain(|g| !removed.contains(&g.id));
    candidate
        .edges
        .retain(|e| !chosen.contains(&e.from) || !chosen.contains(&e.to));
    // Do not give a new operation an old node or group ID. Editors key
    // positions and annotations by ID and must not silently copy them.
    let mut used = expanded
        .keys()
        .cloned()
        .chain(candidate.edges.iter().map(|e| e.id.clone()))
        .collect::<BTreeSet<_>>();
    let mut renamed = BTreeMap::new();
    for node in &templates[target].nodes {
        if !(kinds.contains(&node.kind) || node.kind == "native") {
            continue;
        }
        let mut new = node.clone();
        new.id = fresh(&node.kind, &mut used);
        if new.profile.is_some() {
            new.profile = Some(compiled.profile.clone());
        }
        renamed.insert(node.id.clone(), new.id.clone());
        candidate.nodes.push(new);
    }
    let first = &renamed[if native { "native" } else { "split" }];
    let last = &renamed[if native { "native" } else { "summarize" }];
    let parent_member = if native {
        last.clone()
    } else {
        let id = fresh("composite", &mut used);
        candidate.groups.push(Group {
            id: id.clone(),
            members: kinds.iter().map(|kind| renamed[kind].clone()).collect(),
        });
        id
    };
    for group in &mut candidate.groups {
        if group.members.iter().any(|m| removed.contains(m)) {
            group.members.retain(|m| !removed.contains(m));
            group.members.push(parent_member.clone());
        }
    }
    let mut mapping = Vec::new();
    for edge in &mut candidate.edges {
        if chosen.contains(&edge.from) && edge.out == "text" {
            edge.from = last.clone();
        } else if chosen.contains(&edge.to) {
            edge.to = match edge.input.as_str() {
                "parts" | "admit" => first.clone(),
                "scope" => last.clone(),
                _ => return blocked(selection_error(), impacts),
            };
        } else {
            continue;
        }
        mapping.push(edge.clone());
    }
    if mapping.len() != 4 {
        return blocked(selection_error(), impacts);
    }
    for edge in &templates[target].edges {
        if let (Some(from), Some(to)) = (renamed.get(&edge.from), renamed.get(&edge.to)) {
            candidate.edges.push(Edge {
                id: fresh(&edge.id, &mut used),
                from: from.clone(),
                to: to.clone(),
                ..edge.clone()
            });
        }
    }
    candidate.confirmed = !native && graph.confirmed;
    if let Err(diagnostics) = compile(&candidate, config) {
        return blocked(diagnostics, impacts);
    }
    Replacement {
        graph: Some(candidate),
        diagnostics: vec![],
        impacts,
        mapping,
    }
}
