use super::{
    CompiledGraph, Diagnostic, GraphDefinition, Layout, Node, NodeSpec, catalog, validate_draft,
    validation::paths,
};
use super::{NodeBinding, bindings::bind};
use crate::config::DeploymentConfig;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const MAX_REQUESTS: u32 = 16;
const COMPILER: &str = "alia.graph.v1";

type Diagnostics = Vec<Diagnostic>;
type Paths = BTreeMap<String, String>;
type Nodes<'a> = BTreeMap<&'a str, &'a Node>;

/// The two legal control loops (host wait and tool continuation) live inside
/// the bounded turn, never on a wire. Reject cycles even if the cycle also
/// contains a malformed port or a second submitter.
fn topology(graph: &GraphDefinition, nodes: &Nodes<'_>, path: &Paths) -> Diagnostics {
    let mut errors = Vec::new();
    let mut indegree: BTreeMap<_, usize> = nodes.keys().map(|id| (*id, 0)).collect();
    for edge in &graph.edges {
        if !nodes.contains_key(edge.from.as_str()) || !nodes.contains_key(edge.to.as_str()) {
            errors.push(Diagnostic::new(
                "dangling_edge",
                &edge.id,
                &edge.id,
                "两端均存在",
                "缺少节点",
                "重新连接到现有节点",
            ));
        } else if let Some(count) = indegree.get_mut(edge.to.as_str()) {
            *count += 1;
        }
    }
    if !errors.is_empty() {
        return errors;
    }
    let mut queue: Vec<_> = indegree
        .iter()
        .filter_map(|(id, n)| (*n == 0).then_some(*id))
        .collect();
    let mut order = Vec::new();
    while let Some(id) = queue.pop() {
        order.push(id);
        for edge in graph.edges.iter().filter(|e| e.from == id) {
            let count = indegree.get_mut(edge.to.as_str()).unwrap();
            *count -= 1;
            if *count == 0 {
                queue.push(&edge.to);
            }
        }
    }
    if order.len() != nodes.len() {
        for edge in &graph.edges {
            if indegree[edge.from.as_str()] != 0 && indegree[edge.to.as_str()] != 0 {
                errors.push(Diagnostic::new(
                    "cycle",
                    &path[&edge.to],
                    &edge.id,
                    "无环连线",
                    "循环或即时事件自激",
                    "断开反馈边，等待和工具续轮仅由宿主按预算管理",
                ));
            }
        }
        return errors;
    }
    let mut reachable = BTreeSet::from([graph.result.as_str()]);
    reachable.extend(
        graph
            .nodes
            .iter()
            .filter(|n| n.kind == "journal")
            .map(|n| n.id.as_str()),
    );
    for id in order.into_iter().rev() {
        if !reachable.contains(id) {
            errors.push(Diagnostic::new(
                "unreachable",
                &path[id],
                "result",
                "通往交付门控",
                "没有输出路径",
                "连接到结果或移除孤立节点",
            ));
        } else {
            reachable.extend(
                graph
                    .edges
                    .iter()
                    .filter(|e| e.to == id)
                    .map(|e| e.from.as_str()),
            );
        }
    }
    errors
}

fn wiring(graph: &GraphDefinition, specs: &BTreeMap<&str, &NodeSpec>, path: &Paths) -> Diagnostics {
    let mut errors = Vec::new();
    let mut counts = BTreeMap::new();
    for edge in &graph.edges {
        let (Some(source), Some(target)) =
            (specs.get(edge.from.as_str()), specs.get(edge.to.as_str()))
        else {
            continue;
        };
        let Some(out) = source
            .ports
            .iter()
            .find(|p| p.id == edge.out && p.direction == "out")
        else {
            errors.push(Diagnostic::new(
                "output_port",
                &path[&edge.from],
                &edge.id,
                "已声明的输出端口",
                &edge.out,
                "从节点的输出端开始接线",
            ));
            continue;
        };
        let Some(input) = target
            .ports
            .iter()
            .find(|p| p.id == edge.input && p.direction == "in")
        else {
            errors.push(Diagnostic::new(
                "input_port",
                &path[&edge.to],
                &edge.id,
                "已声明的输入端口",
                &edge.input,
                "连接到目标节点的输入端",
            ));
            continue;
        };
        if input.kind != out.kind || input.data_type != out.data_type {
            errors.push(Diagnostic::new(
                "port_type",
                &path[&edge.to],
                &edge.id,
                &input.data_type,
                &out.data_type,
                "按模式、线种和数据类型接线，按轮文字播放须显式合成",
            ));
            continue;
        }
        // The presence event and data must describe the same part kind.
        if out.data_type == "Present"
            && !target.ports.iter().any(|p| {
                p.kind == "data"
                    && p.direction == "in"
                    && out.id.strip_prefix("when_") == Some(p.id.as_str())
            })
        {
            errors.push(Diagnostic::new(
                "trigger_type",
                &path[&edge.to],
                &edge.id,
                "对应部件的触发条件",
                &out.id,
                "将该类部件的条件与数据接到同一节点",
            ));
            continue;
        }
        for (node, port) in [(&edge.from, out), (&edge.to, input)] {
            *counts
                .entry((node.as_str(), port.direction.as_str(), port.id.as_str()))
                .or_insert(0usize) += 1;
        }
    }
    for (id, spec) in specs {
        let mut incoming = 0;
        for port in &spec.ports {
            let n = counts
                .get(&(*id, port.direction.as_str(), port.id.as_str()))
                .copied()
                .unwrap_or(0);
            if port.direction == "in" {
                incoming += n;
            }
            if n == 0 && port.required {
                errors.push(Diagnostic::new(
                    "required_port",
                    &path[*id],
                    &port.id,
                    &port.data_type,
                    "未连接",
                    "补齐必需连线",
                ));
            } else if n > 1 && !port.many {
                errors.push(Diagnostic::new(
                    if port.data_type == "Commit" {
                        "multiple_committers"
                    } else {
                        "cardinality"
                    },
                    &path[*id],
                    &port.id,
                    "最多一条连线",
                    &n.to_string(),
                    "移除重复的输入或扇出",
                ));
            }
        }
        if spec.kind == "delivery" && incoming != 1 {
            errors.push(Diagnostic::new(
                "delivery_input",
                &path[*id],
                "result",
                "一个受控的最终输出",
                &incoming.to_string(),
                "选择最终文字或可播放音频中的一个",
            ));
        }
    }
    errors
}

fn digest(
    graph: &GraphDefinition,
    config: &DeploymentConfig,
    profile: &str,
    specs: &BTreeMap<&str, &NodeSpec>,
    bindings: &BTreeMap<String, NodeBinding>,
) -> Result<String, Diagnostics> {
    let mut canonical = graph.clone();
    let legacy = config.autoflow.empty()
        && canonical
            .nodes
            .iter()
            .all(|n| !n.auto && n.text_only.is_none() && n.kind != "journal");
    canonical.confirmed &= canonical
        .nodes
        .iter()
        .any(|n| matches!(n.kind.as_str(), "summarize" | "journal"));
    canonical.nodes.sort_by(|a, b| a.id.cmp(&b.id));
    canonical.edges.sort_by(|a, b| a.id.cmp(&b.id));
    canonical.groups.sort_by(|a, b| a.id.cmp(&b.id));
    for group in &mut canonical.groups {
        group.members.sort();
    }
    for node in &mut canonical.nodes {
        node.scope.sort();
        if legacy && specs[node.id.as_str()].accepts_profile {
            node.profile = Some(profile.into());
        }
    }
    let mut deployment = config.clone();
    deployment.publication = None;
    deployment.evidence.clear();
    deployment.version = 1;
    deployment.conversation = if canonical.nodes.iter().any(|n| n.kind == "live") {
        String::new()
    } else {
        profile.into()
    };
    for value in deployment.profiles.values_mut() {
        value.combinations.sort();
    }
    // Only executable policy and destinations affect the plan. Saving a
    // directory entry or evidence must not change the active digest.
    let bytes = if legacy {
        serde_json::to_vec(&(COMPILER, canonical, deployment))
    } else {
        let ids = bindings
            .values()
            .flat_map(|b| b.candidates.iter())
            .collect::<BTreeSet<_>>();
        let live = bindings.contains_key("live");
        deployment
            .profiles
            .retain(|id, _| !live && ids.contains(id));
        deployment.providers.retain(|id, _| {
            if live {
                ids.contains(id)
            } else {
                deployment.profiles.values().any(|p| &p.provider == id)
            }
        });
        deployment.live = deployment
            .live
            .filter(|l| live && ids.contains(&l.provider));
        let policy = &mut deployment.autoflow;
        policy.live.retain(|l| live && ids.contains(&l.provider));
        policy.enabled.clear();
        policy.disabled.clear();
        policy.preferred = None;
        policy.policies.retain(|id, _| ids.contains(id));
        policy.synthesis.clear();
        serde_json::to_vec(&("alia.graph.v2", canonical, deployment, bindings))
    }
    .map_err(|_| {
        vec![Diagnostic::new(
            "digest",
            "graph",
            "profile",
            "可序列化的部署",
            "格式错误",
            "检查部署字段",
        )]
    })?;
    Ok(format!("{:x}", Sha256::digest(bytes)))
}

/// Type-check every wire before lowering the bounded DAG to host operations.
/// Each operation has one implementation and at most one instance. The typed
/// ports enforce the required ingress, conditionals, join and final delivery.
pub fn compile(
    graph: &GraphDefinition,
    config: &DeploymentConfig,
) -> Result<CompiledGraph, Diagnostics> {
    validate_draft(graph, &Layout::default())?;
    let paths = paths(graph)?;
    let catalog = catalog();
    let mut specs = BTreeMap::new();
    let mut nodes = Nodes::new();
    let mut by_kind = Nodes::new();
    let mut errors = Vec::new();
    for node in &graph.nodes {
        let path = &paths[&node.id];
        let Some(spec) = catalog.iter().find(|spec| spec.kind == node.kind) else {
            errors.push(Diagnostic::new(
                "forbidden_node",
                path,
                "kind",
                "服务端目录中的节点",
                &node.kind,
                "移除脚本、私有历史、伪造审批或直接设备操作",
            ));
            continue;
        };
        specs.insert(node.id.as_str(), spec);
        nodes.insert(node.id.as_str(), node);
        if by_kind.insert(&node.kind, node).is_some() {
            errors.push(Diagnostic::new(
                if node.kind == "session" {
                    "multiple_committers"
                } else {
                    "duplicate_operation"
                },
                path,
                "kind",
                "每个宿主操作一个实例",
                &node.kind,
                "删除重复节点或多余的提交者",
            ));
        }
        if (!spec.accepts_profile
            && (node.profile.is_some()
                || node.auto
                || node.preferred.is_some()
                || !node.candidates.is_empty()))
            || (node.text_only.is_some() && node.kind != "native")
        {
            errors.push(Diagnostic::new(
                "invalid_parameter",
                path,
                "profile",
                "无部署覆盖",
                "存在额外参数",
                "移除不支持的部署引用",
            ));
        }
        let mut seen = BTreeSet::new();
        if node
            .scope
            .iter()
            .any(|s| !spec.scope_options.contains(s) || !seen.insert(s))
        {
            errors.push(Diagnostic::new(
                "invalid_scope",
                path,
                "scope",
                "能力节点上不重复的 tools、skills 或 memory",
                "无效或越权申请",
                "移除重复或未声明的范围，不能在图上授予权限",
            ));
        }
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let live = by_kind.contains_key("live");
    let composite = by_kind.contains_key("summarize");
    let diary = by_kind.contains_key("journal");
    // The optional audio tap is reserved for explicit native + journal
    // wiring. Never feed a composite conversion from a second ingress.
    if let Some(transcribe) = by_kind.get("transcribe") {
        let source = if composite { "split" } else { "turn" };
        if (!composite && (!diary || !by_kind.contains_key("native")))
            || graph.edges.iter().any(|e| {
                e.to == transcribe.id && nodes.get(e.from.as_str()).is_none_or(|n| n.kind != source)
            })
        {
            errors.push(Diagnostic::new(
                "transcript_source",
                &paths[&transcribe.id],
                "audio",
                source,
                "来源不匹配",
                "让录音和触发条件来自同一入口，并保留日记的转写步骤",
            ));
        }
    }
    if let Some(journal) = by_kind.get("journal")
        && (!by_kind.contains_key("transcribe")
            || !graph
                .edges
                .iter()
                .any(|e| e.to == journal.id && e.input == "transcript"))
    {
        errors.push(Diagnostic::new(
            "required_transcript",
            &paths[&journal.id],
            "transcript",
            "独立语音转写",
            "缺少转写",
            "保留转写到日记的连线，或仅替换回答分支",
        ));
    }
    let expected_entry = if live { "session" } else { "turn" };
    for (field, id, kind) in [
        ("entry", &graph.entry, expected_entry),
        ("result", &graph.result, "delivery"),
    ] {
        if nodes.get(id.as_str()).is_none_or(|node| node.kind != kind) {
            errors.push(Diagnostic::new(
                "endpoint",
                paths.get(id).map_or("graph", String::as_str),
                field,
                kind,
                id,
                "指定正确的入口和交付门控",
            ));
        }
    }
    errors.extend(topology(graph, &nodes, &paths));
    errors.extend(wiring(graph, &specs, &paths));
    if !(if composite || diary { 2 } else { 1 }..=MAX_REQUESTS).contains(&graph.budget) {
        errors.push(Diagnostic::new(
            "request_budget",
            "graph",
            "budget",
            if composite || diary {
                "2–16"
            } else {
                "1–16"
            },
            &graph.budget.to_string(),
            "设置累计请求上限，包含逐件转换、归纳、重试和工具续轮",
        ));
    }
    if (composite || diary) && !graph.confirmed {
        errors.push(Diagnostic::new(
            "conversion_confirmation",
            &paths[&by_kind[if composite { "summarize" } else { "journal" }].id],
            "confirmed",
            "已确认转换损失和外发对象",
            "未确认",
            "检查描述、转写及其外发范围后确认",
        ));
    }
    if !errors.is_empty() {
        return Err(errors);
    }
    let (profile, bindings) = bind(&by_kind, &paths, config)?;
    let mode = if live {
        "live"
    } else if composite {
        "composite"
    } else if by_kind.contains_key("tts") {
        "spoken"
    } else {
        "native"
    };
    let mut scope = by_kind
        .get("scope")
        .ok_or_else(|| {
            vec![Diagnostic::new(
                "missing_scope",
                "graph",
                "scope",
                "显式能力范围",
                "未声明",
                "接入范围节点，留空表示不申请",
            )]
        })?
        .scope
        .clone();
    scope.sort();
    let mut steps: BTreeMap<_, _> = by_kind
        .iter()
        .map(|(kind, node)| (kind.to_string(), paths[&node.id].clone()))
        .collect();
    if bindings.contains_key("native_text") {
        steps.insert("native_text".to_owned(), steps["native"].clone());
    }
    Ok(CompiledGraph {
        digest: digest(graph, config, &profile, &specs, &bindings)?,
        bindings,
        mode: mode.into(),
        profile,
        scope,
        steps,
        budget: graph.budget,
    })
}
