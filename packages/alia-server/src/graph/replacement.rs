//! Replacement is a pure edit proposal. Preserve the identity of every
//! boundary edge, never synthesize a compensating conversion outside the cut.
use super::bindings::{accepts, required_gap};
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

pub fn can_simplify(plan: &CompiledGraph, config: &DeploymentConfig) -> bool {
    let now = chrono::Utc::now().timestamp();
    plan.bindings.get("summarize").is_some_and(|binding| {
        binding
            .candidates
            .iter()
            .any(|id| accepts(config, id, "mixed", now) && accepts(config, id, "video_audio", now))
    })
}

fn destinations(plan: &CompiledGraph, config: &DeploymentConfig) -> String {
    let mut routes = Vec::new();
    for (kind, label) in [
        ("describe_image", "图片描述"),
        ("describe_video", "视频描述"),
        ("transcribe", "语音转写"),
        ("summarize", "派生文字归纳"),
        ("native", "原件回答"),
        ("native_text", "纯文字回答"),
    ] {
        if let Some(binding) = plan.bindings.get(kind) {
            let ids = binding
                .candidates
                .iter()
                .map(|id| format!("{id}（{}）", config.profiles[id].provider))
                .collect::<Vec<_>>();
            routes.push(format!("{label} → {}", ids.join("、")));
        }
    }
    if plan.steps.contains_key("journal") {
        routes.push("日记只接收转写，保留在本轮内存".into());
    }
    if plan.steps.contains_key("tts")
        && let Some(tts) = &config.tts
    {
        routes.push(format!("最终文字 → {tts}"));
    }
    routes.join("，")
}

fn changes(
    before: &CompiledGraph,
    after: &CompiledGraph,
    config: &DeploymentConfig,
) -> Vec<Impact> {
    let native = after.steps.contains_key("native");
    let diary = after.steps.contains_key("journal");
    let budget = after.budget;
    let now = chrono::Utc::now().timestamp();
    let supported = |kind: &str, input: &str| {
        after
            .bindings
            .get(kind)
            .into_iter()
            .flat_map(|b| &b.candidates)
            .filter(|id| accepts(config, id, input, now))
            .cloned()
            .collect::<Vec<_>>()
    };
    let mixed = supported("native", "mixed");
    let video = supported(
        if native { "native" } else { "describe_video" },
        "video_audio",
    );
    let audio = supported(if native { "native" } else { "transcribe" }, "audio");
    let image = supported(if native { "native" } else { "describe_image" }, "image");
    let office = supported("native", "office");
    let pdf = supported("native", "pdf");
    let label = |ids: &[String]| {
        if ids.is_empty() {
            "受限，缺少合格部署".into()
        } else {
            ids.join("、")
        }
    };
    // Count converter and final model calls against the same ceiling.
    let tool_round = |plan: &CompiledGraph, images: bool| {
        let raw = plan.steps.contains_key("native");
        let service = if raw { "native" } else { "summarize" };
        let combination = if raw {
            "multimodal_tools"
        } else {
            "text_tools"
        };
        plan.scope.iter().any(|name| name == "tools")
            && plan.budget >= if raw && !diary { 2 } else { 3 }
            && plan.bindings[service].candidates.iter().any(|id| {
                let profile = &config.profiles[id];
                let supports = |name: &str| {
                    profile.combinations.iter().any(|s| s == name)
                        && (config
                            .autoflow
                            .policies
                            .get(id)
                            .is_none_or(|p| !p.require_evidence)
                            || crate::deployment::evidence::confirmed(config, id, name, now))
                };
                profile.request.tool_choice.as_deref() != Some("none")
                    && supports(combination)
                    && (!images || supports("tool_images"))
            })
    };
    let tools = if tool_round(after, true) {
        "可申请工具，协议允许回填文字和图片。"
    } else if tool_round(after, false) {
        "可申请工具，协议只允许回填文字。"
    } else {
        "无法保证工具续轮，范围、组合声明或累计预算不支持。"
    };
    let scope = if after.scope.is_empty() {
        "无".into()
    } else {
        after.scope.join("、")
    };
    let media = if native { "preserve" } else { "convert" };
    vec![
        impact(
            "原始部件",
            if image.is_empty() || audio.is_empty() {
                "loss"
            } else {
                media
            },
            &format!(
                "图片 → {}。语音 → {}。{}",
                label(&image),
                label(&audio),
                if native {
                    "回答直接接收原件。"
                } else {
                    "逐件转换，归纳只见派生文字。"
                }
            ),
        ),
        impact(
            "部件顺序",
            "preserve",
            "保留原始序号与重复文字，不按坐标或完成时间重排。",
        ),
        impact(
            "图文与原声混排",
            if native && mixed.is_empty() {
                "loss"
            } else {
                media
            },
            &if native {
                format!(
                    "可整组接收 → {}。没有同一合格部署时拒绝整轮，不拆发。",
                    label(&mixed)
                )
            } else {
                "按已确认的转换分支处理，回答不再接收混排原件。".into()
            },
        ),
        impact(
            "视频时序和音轨",
            if video.is_empty() { "loss" } else { media },
            &format!(
                "带声视频 → {}。{}",
                label(&video),
                if native {
                    "保留视频原件和同步音轨。"
                } else {
                    "描述步骤读取完整视频及音轨，归纳只读描述。"
                }
            ),
        ),
        impact(
            "文档结构",
            if native && !office.is_empty() && !pdf.is_empty() {
                "preserve"
            } else {
                "loss"
            },
            &if native {
                format!("PDF → {}。DOCX 和 ODT → {}。", label(&pdf), label(&office))
            } else {
                "复合图拒绝文档，不能将文档转写为文字。".into()
            },
        ),
        if diary {
            impact(
                "独立转写",
                "preserve",
                "转写到日记的连线和绑定保留，每段录音仍只转写一次。",
            )
        } else if native {
            impact("独立转写", "loss", "不再产生单独的描述或转写。")
        } else {
            impact(
                "独立转写",
                "convert",
                "语音转写为带来源的文字，仅用于本次归纳。",
            )
        },
        impact(
            "输入音色",
            if native && !audio.is_empty() {
                "preserve"
            } else {
                "loss"
            },
            if native && !audio.is_empty() {
                "回答模型直接接收原声与环境声。"
            } else {
                "回答阶段无法保留原始音色。不会自动改用转写。"
            },
        ),
        impact(
            "工具结果",
            if [true, false]
                .into_iter()
                .any(|images| tool_round(before, images) && !tool_round(after, images))
            {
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
            if after.steps.contains_key("tts") {
                "保留显式 TTS 和交付门控，停止后禁止恢复旧输出。"
            } else {
                "只交付最终文字，仍由宿主处理取消与撤权。"
            },
        ),
        impact(
            "外发对象",
            media,
            &format!(
                "当前候选为{}。替换后候选为{}。每个步骤只选一个合格目标。",
                destinations(before, config),
                destinations(after, config)
            ),
        ),
        impact(
            "延迟与预算",
            media,
            &format!(
                "累计上限 {budget} 次。{}实际耗时以运行记录为准。",
                if diary {
                    "每段录音转写一次，主回答一次，共用预算。"
                } else if native {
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
    let answer_only = target == "answer";
    let native = target == "native" || answer_only;
    let target = if answer_only { "native" } else { target };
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
    let impacts = vec![];
    if chosen != expected {
        return blocked(selection_error(), impacts);
    }
    let Some(source) = graph
        .nodes
        .iter()
        .find(|n| n.kind == if native { "summarize" } else { "native" })
    else {
        return blocked(selection_error(), impacts);
    };
    if source.text_only.is_some() {
        return blocked(
            vec![Diagnostic::new(
                "text_branch",
                &source.id,
                "text_only",
                "保留纯文字分支",
                "当前目标没有对应分支",
                "请先检查独立文字分支，再明确合并绑定",
            )],
            impacts,
        );
    }
    let has_diary = compiled.steps.contains_key("journal");
    if has_diary && !answer_only {
        return blocked(
            vec![Diagnostic::new(
                "required_transcript",
                &compiled.steps["journal"],
                "transcript",
                "独立语音转写",
                "日记仍在使用转写结果",
                "保留这条连线，选择仅替换回答分支",
            )],
            impacts,
        );
    }
    let transcript = graph
        .nodes
        .iter()
        .find(|n| has_diary && n.kind == "transcribe");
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
    let retained = |id: &str| transcript.is_some_and(|t| t.id == id);
    let removed = expanded
        .iter()
        .filter(|(_, members)| members.is_subset(&chosen) && !members.iter().any(|id| retained(id)))
        .map(|(id, _)| id.clone())
        .collect::<BTreeSet<_>>();
    candidate
        .nodes
        .retain(|n| retained(&n.id) || !chosen.contains(&n.id));
    candidate.groups.retain(|g| !removed.contains(&g.id));
    candidate
        .edges
        .retain(|e| retained(&e.to) || !chosen.contains(&e.from) || !chosen.contains(&e.to));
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
        if new.auto {
            new.profile.clone_from(&source.profile);
            new.auto = source.auto;
            new.candidates.clone_from(&source.candidates);
            new.preferred.clone_from(&source.preferred);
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
            if !has_diary
                || expanded[&group.id].contains(&source.id)
                    && group
                        .members
                        .iter()
                        .all(|m| !expanded[m].contains(&source.id))
            {
                group.members.push(parent_member.clone());
            }
        }
    }
    let mut mapping = Vec::new();
    for edge in &mut candidate.edges {
        if retained(&edge.to) {
            edge.from.clone_from(&graph.entry);
        } else if retained(&edge.from) {
            // The journal is an external consumer. Its edge is unchanged.
        } else if chosen.contains(&edge.from) && edge.out == "text" {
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
    if mapping.len() != if has_diary { 7 } else { 4 } {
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
    candidate.confirmed = (!native || has_diary) && graph.confirmed;
    let after = match compile(&candidate, config) {
        Ok(plan) => plan,
        Err(diagnostics) => return blocked(diagnostics, impacts),
    };
    let impacts = changes(&compiled, &after, config);
    if let Some(diagnostic) = required_gap(config, &after) {
        return blocked(vec![diagnostic], impacts);
    }
    Replacement {
        graph: Some(candidate),
        diagnostics: vec![],
        impacts,
        mapping,
    }
}
