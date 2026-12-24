use super::*;
use crate::config::DeploymentConfig;
use serde_json::json;

fn config() -> DeploymentConfig {
    let config:DeploymentConfig=serde_json::from_value(json!({
        "version":1,"conversation":"chat","tts":"gpt_sovits",
        "live":{"provider":"local","model":"gemini-4-live","combination":"manual_av_image_text_audio"},
        "providers":{"local":{"type":"gemini","base_url":"http://127.0.0.1:1","credential_env":""}},
        "profiles":{
            "chat":{"provider":"local","model":"probe","combinations":["text","multimodal","text_tools","office_documents"]},
            "other":{"provider":"local","model":"probe2","combinations":["text","multimodal"]},
            "text":{"provider":"local","model":"probe3","combinations":["text"]}
        }
    })).unwrap();
    config.validate().unwrap();
    config
}

fn node<'a>(graph: &'a mut GraphDefinition, kind: &str) -> &'a mut Node {
    graph.nodes.iter_mut().find(|n| n.kind == kind).unwrap()
}

fn edge<'a>(graph: &'a mut GraphDefinition, id: &str) -> &'a mut Edge {
    graph.edges.iter_mut().find(|e| e.id == id).unwrap()
}

fn rejected(g: &GraphDefinition, c: &DeploymentConfig, code: &str) -> Diagnostic {
    let errors = compile(g, c).unwrap_err();
    assert!(errors.iter().all(|d| !d.code.is_empty()
        && !d.fix.is_empty()
        && !d.port.is_empty()
        && !d.path.is_empty()
        && !d.expected.is_empty()));
    errors
        .iter()
        .find(|error| error.code == code)
        .unwrap_or_else(|| panic!("missing {code} in {errors:?}"))
        .clone()
}

#[test]
fn p5_01_editable_samples_share_a_stable_compiler_and_catalog() {
    let config = config();
    let examples = templates(&config);
    assert_eq!(examples.len(), 4);
    assert_eq!(default_graph(&config), examples["spoken"]);
    assert_eq!(default_live(&config).unwrap(), examples["live"]);
    let mut adjusted = config.clone();
    adjusted.version += 1;
    adjusted
        .profiles
        .get_mut("chat")
        .unwrap()
        .combinations
        .reverse();
    for (name, mut graph) in examples {
        graph.confirmed = name == "composite";
        let plan = compile(&graph, &config).unwrap();
        assert_eq!(plan.mode, name);
        assert_eq!(plan.steps.len(), graph.nodes.len());
        if name == "composite" {
            assert_eq!(plan.steps["describe_video"], "composite/describe_video");
        }
        let serialized = toml::to_string(&graph).unwrap();
        let mut restored: GraphDefinition = toml::from_str(&serialized).unwrap();
        assert_eq!(restored, graph);
        restored.nodes.reverse();
        restored.edges.reverse();
        for group in &mut restored.groups {
            group.members.reverse();
        }
        node(&mut restored, "scope").scope.reverse();
        for n in &mut restored.nodes {
            n.profile = None;
        }
        assert_eq!(compile(&restored, &adjusted).unwrap(), plan);
        node(&mut restored, "scope").scope.clear();
        let empty = compile(&restored, &adjusted).unwrap();
        assert_ne!(empty.digest, plan.digest);
        assert!(empty.scope.is_empty());
    }
}

#[test]
fn p5_01_bound_profile_changes_the_plan_and_not_the_version_counter() {
    let mut c = config();
    c.tts = None;
    c.live = None;
    c.conversation = "text".into();
    let mut g = default_graph(&c);
    let original = compile(&g, &c).unwrap();
    assert_eq!(original.mode, "native");
    assert!(default_live(&c).is_none());
    node(&mut g, "native").profile = Some("other".into());
    let rebound = compile(&g, &c).unwrap();
    assert_ne!(original.digest, rebound.digest);
    assert_eq!(rebound.profile, "other");
    c.conversation = "other".into();
    assert_eq!(rebound, compile(&g, &c).unwrap());
    c.profiles.get_mut("other").unwrap().model = "probe4".into();
    assert_ne!(rebound.digest, compile(&g, &c).unwrap().digest);
    rejected(&templates(&c)["spoken"], &c, "tts_unavailable");
    rejected(&templates(&c)["live"], &c, "live_unavailable");
}

#[test]
fn p5_02_every_missing_node_or_wire_is_incomplete_and_never_panics() {
    let c = config();
    for (_, mut g) in templates(&c) {
        g.confirmed = true;
        compile(&g, &c).unwrap();
        for index in 0..g.nodes.len() {
            let mut broken = g.clone();
            broken.nodes.remove(index);
            assert!(compile(&broken, &c).is_err());
        }
        for index in 0..g.edges.len() {
            let mut broken = g.clone();
            broken.edges.remove(index);
            validate_draft(&broken, &Layout::default()).unwrap();
            rejected(&broken, &c, "required_port");
        }
    }
}

#[test]
fn p5_02_adversarial_edges_events_and_privilege_changes_are_rejected() {
    let c = config();
    let examples = templates(&c);
    let native = &examples["native"];
    let mut g = native.clone();
    edge(&mut g, "turn.admit").out = "scope".into();
    rejected(&g, &c, "output_port");
    let mut g = native.clone();
    edge(&mut g, "native.text").input = "audio".into();
    rejected(&g, &c, "port_type");
    let mut g = native.clone();
    edge(&mut g, "turn.parts").from = "missing".into();
    rejected(&g, &c, "dangling_edge");
    let mut g = native.clone();
    g.result = "native".into();
    rejected(&g, &c, "endpoint");
    let mut g = native.clone();
    node(&mut g, "scope").scope = vec!["auto_approve".into()];
    rejected(&g, &c, "invalid_scope");
    let mut g = native.clone();
    node(&mut g, "native").profile = Some("missing".into());
    rejected(&g, &c, "chat_profile");
    for kind in [
        "private_history",
        "approved",
        "device_write",
        "retry",
        "script",
        "translate_voice",
        "full_duplex",
    ] {
        let mut g = native.clone();
        node(&mut g, "native").kind = kind.into();
        rejected(&g, &c, "forbidden_node");
    }
    let mut g = examples["live"].clone();
    let new = Edge {
        id: "again".into(),
        ..edge(&mut g, "session.commit").clone()
    };
    g.edges.push(new);
    rejected(&g, &c, "multiple_committers");
    let mut g = examples["live"].clone();
    let n = Node {
        id: "second".into(),
        ..node(&mut g, "session").clone()
    };
    g.nodes.push(n);
    rejected(&g, &c, "multiple_committers");
    let mut g = examples["live"].clone();
    edge(&mut g, "session.frame").input = "image".into();
    rejected(&g, &c, "port_type");
    let mut g = examples["composite"].clone();
    g.confirmed = true;
    edge(&mut g, "split.when_image").to = "describe_video".into();
    assert_eq!(
        rejected(&g, &c, "trigger_type").path,
        "composite/describe_video"
    );
    let mut g = examples["composite"].clone();
    g.confirmed = true;
    for (a, b) in [("turn.admit", "merge.admit"), ("turn.parts", "merge.parts")] {
        let mut looped = g.clone();
        edge(&mut looped, a).to = "summarize".into();
        edge(&mut looped, b).to = "split".into();
        rejected(&looped, &c, "cycle");
    }
    node(&mut g, "transcribe").profile = Some("other".into());
    rejected(&g, &c, "egress_changed");
}

#[test]
fn p5_02_invalid_nesting_and_request_ceilings_are_bounded() {
    let c = config();
    let mut g = templates(&c)["composite"].clone();
    rejected(&g, &c, "conversion_confirmation");
    g.confirmed = true;
    for budget in [0, 1, 17, u32::MAX] {
        g.budget = budget;
        rejected(&g, &c, "request_budget");
    }
    g.budget = 2;
    g.groups[0].members.push("composite".into());
    rejected(&g, &c, "recursive_group");
    g.groups[0].members.pop();
    for level in 1..=4 {
        g.groups.push(Group {
            id: format!("outer{level}"),
            members: vec![g.groups.last().unwrap().id.clone()],
        });
        if level == 3 {
            assert_eq!(
                compile(&g, &c).unwrap().steps["merge"],
                "outer3/outer2/outer1/composite/merge"
            );
        }
    }
    rejected(&g, &c, "group_depth");
    let mut g = default_graph(&c);
    g.edges[0].id = g.nodes[0].id.clone();
    rejected(&g, &c, "duplicate_id");
    g.nodes.resize(65, g.nodes[0].clone());
    rejected(&g, &c, "size_limit");
}

#[test]
fn p5_02_drafts_reject_hidden_payloads_and_do_not_echo_them() {
    let c = config();
    let g = default_graph(&c);
    for key in [
        "api_key",
        "token",
        "raw_text",
        "media",
        "approval",
        "retry",
        "connection",
    ] {
        let mut raw = serde_json::to_value(&g).unwrap();
        raw["nodes"][0][key] = json!("sensitive_marker");
        assert!(serde_json::from_value::<GraphDefinition>(raw).is_err());
    }
    let mut layout = Layout::default();
    layout.notes.insert("turn".into(), "保留语音顺序".into());
    validate_draft(&g, &layout).unwrap();
    for value in [
        "private\nbody",
        "Bearer sensitive_marker",
        "data:image/png;base64,fixture",
        "https://example.invalid",
    ] {
        layout.notes.insert("turn".into(), value.into());
        let errors = validate_draft(&g, &layout).unwrap_err();
        assert!(!format!("{errors:?}").contains(value));
    }
    let mut g = g;
    g.nodes[0].id = "sk-sensitive_marker".into();
    let errors = compile(&g, &c).unwrap_err();
    assert!(!format!("{errors:?}").contains("sensitive_marker"));
}

#[test]
fn p5_04_boundary_ids_scope_and_explicit_synthesis_survive_both_directions() {
    let c = config();
    for mode in ["native", "spoken"] {
        let mut original = templates(&c)[mode].clone();
        node(&mut original, "scope").scope = vec!["memory".into()];
        node(&mut original, "native").profile = Some("other".into());
        original.budget = 3;
        let pending = replacement(&original, &["native".into()], "composite", &c);
        assert!(pending.graph.is_none());
        assert!(pending.impacts.iter().any(|i| i.status == "block"));
        original.confirmed = true;
        let expansion = replacement(&original, &["native".into()], "composite", &c);
        let expanded = expansion.graph.unwrap();
        let plan = compile(&expanded, &c).unwrap();
        assert_eq!(expansion.mapping.len(), 4);
        assert_eq!(plan.scope, vec!["memory"]);
        assert_eq!(plan.profile, "other");
        assert_eq!(plan.budget, 3);
        assert_eq!(plan.mode, "composite");
        assert_eq!(plan.steps.contains_key("tts"), mode == "spoken");
        assert!(expansion.impacts.iter().any(|v| v.status == "loss"));
        let collapse = replacement(&expanded, &["composite".into()], "native", &c);
        assert_eq!(collapse.mapping.len(), 4);
        for e in collapse.mapping {
            assert!(original.edges.contains(&e));
        }
        original.confirmed = false;
        let restored = collapse.graph.unwrap();
        assert_eq!(
            compile(&restored, &c).unwrap(),
            compile(&original, &c).unwrap()
        );
        assert!(expanded.confirmed);
    }
}

#[test]
fn p5_04_missing_permissions_or_required_outputs_block_the_entire_edit() {
    let c = config();
    let mut g = templates(&c)["composite"].clone();
    g.confirmed = true;
    let selected = g.groups[0].members.clone();
    let result = replacement(&g, &selected, "native", &c);
    assert_eq!(result.mapping.len(), 4);
    assert!(result.graph.is_some());
    let incomplete = replacement(&g, &selected[1..], "native", &c);
    assert!(incomplete.graph.is_none());
    let mut downstream = g.clone();
    downstream.edges.push(Edge {
        id: "extra".into(),
        from: "transcribe".into(),
        out: "derived".into(),
        to: "delivery".into(),
        input: "text".into(),
    });
    assert!(
        replacement(&downstream, &selected, "native", &c)
            .graph
            .is_none()
    );
    for n in &mut g.nodes {
        if n.auto || n.profile.is_some() {
            n.profile = Some("text".into());
        }
    }
    rejected(&g, &c, "multimodal_required");
    assert!(replacement(&g, &selected, "native", &c).graph.is_none());
}

#[test]
fn p5_04_nested_replacement_preserves_parent_and_avoids_id_collisions() {
    let c = config();
    let mut source = templates(&c)["spoken"].clone();
    source.confirmed = true;
    // The old model and its group already use the proposed subgraph's names.
    node(&mut source, "native").id = "split".into();
    for edge in &mut source.edges {
        if edge.to == "native" {
            edge.to = "split".into();
        }
        if edge.from == "native" {
            edge.from = "split".into();
        }
    }
    source.groups = vec![
        Group {
            id: "composite".into(),
            members: vec!["split".into()],
        },
        Group {
            id: "outer".into(),
            members: vec!["composite".into(), "tts".into()],
        },
    ];
    let expanded = replacement(&source, &["composite".into()], "composite", &c)
        .graph
        .unwrap();
    let plan = compile(&expanded, &c).unwrap();
    assert_eq!(plan.steps["tts"], "outer/tts");
    assert_eq!(plan.steps["split"], "outer/composite_2/split_2");
    let restored = replacement(&expanded, &["composite_2".into()], "native", &c)
        .graph
        .unwrap();
    let plan = compile(&restored, &c).unwrap();
    assert_eq!(plan.steps["native"], "outer/native");
    assert_eq!(plan.steps["tts"], "outer/tts");

    let mut crossing = templates(&c)["composite"].clone();
    crossing.confirmed = true;
    let selected = crossing.groups[0].members.clone();
    crossing.groups[0].members = vec!["scope".into(), "transcribe".into()];
    compile(&crossing, &c).unwrap();
    let rejected = replacement(&crossing, &selected, "native", &c);
    assert!(rejected.graph.is_none());
    assert_eq!(rejected.diagnostics[0].code, "crossing_group");
}

#[test]
fn p5_04_replacement_reports_tool_capability_intersection_for_media() {
    let mut c = config();
    let mut g = templates(&c)["composite"].clone();
    g.confirmed = true;
    let analyze = |g: &GraphDefinition, c: &DeploymentConfig| {
        replacement(g, &["composite".into()], "native", c)
            .impacts
            .into_iter()
            .find(|i| i.item == "工具结果")
            .unwrap()
    };
    // Text-only tool declarations do not authorize a raw media tool round.
    assert_eq!(analyze(&g, &c).status, "loss");
    c.profiles
        .get_mut("chat")
        .unwrap()
        .combinations
        .extend(["multimodal_tools".into(), "tool_images".into()]);
    let tools = analyze(&g, &c);
    assert_eq!(tools.status, "preserve");
    assert!(tools.detail.contains("文字和图片"));
    node(&mut g, "scope").scope.clear();
    let empty = analyze(&g, &c);
    assert!(empty.detail.contains("范围为无"));
    assert!(!empty.detail.contains("可申请工具"));
}

#[test]
fn p5_07_only_the_explicit_text_branch_is_pinned() {
    let mut c = config();
    let mut graph = templates(&c)["native"].clone();
    let model = node(&mut graph, "native");
    assert!(model.auto && model.profile.is_none());
    model.text_only = Some(TextBranch {
        profile: Some("chat".into()),
        preferred: None,
        candidates: vec![],
    });
    let before = compile(&graph, &c).unwrap();
    assert!(!before.bindings["native"].fixed);
    assert_eq!(before.bindings["native"].candidates, ["chat"]);
    assert_eq!(references(&graph, "chat"), ["native/纯文字"]);
    c.autoflow.enabled = vec!["chat".into(), "other".into()];
    c.autoflow.preferred = Some("other".into());
    let mut plan = compile(&graph, &c).unwrap();
    assert_eq!(plan.bindings["native"].candidates, ["chat", "other"]);
    assert_eq!(plan.bindings["native"].preferred.as_deref(), Some("other"));
    assert_eq!(plan.bindings["native_text"], before.bindings["native_text"]);
    assert_eq!(plan.steps["native_text"], plan.steps["native"]);
    assert_ne!(plan.digest, before.digest);
    c.autoflow.disabled.push("text".into());
    c.profiles.get_mut("text").unwrap().model = "saved-only".into();
    assert_eq!(compile(&graph, &c).unwrap(), plan);
    let model = node(&mut graph, "native");
    model.candidates = vec!["chat".into()];
    model.preferred = Some("chat".into());
    assert!(references(&graph, "other").is_empty());
    plan = compile(&graph, &c).unwrap();
    assert_eq!(plan.bindings["native"].candidates, ["chat"]);
    assert_eq!(plan.bindings["native"].preferred.as_deref(), Some("chat"));
    node(&mut graph, "native").profile = Some("chat".into());
    rejected(&graph, &c, "binding_conflict");
    let mut legacy = templates(&c)["native"].clone();
    node(&mut legacy, "native").auto = false;
    let old = compile(&legacy, &c).unwrap();
    assert_eq!(old.bindings["native"].candidates, ["chat"]);
    assert!(old.bindings["native"].fixed);
    node(&mut legacy, "native").profile = Some("text".into());
    rejected(&legacy, &c, "chat_profile");
}

#[test]
fn p5_08_journal_blocks_transcript_loss_but_keeps_answer_reversible() {
    let c = config();
    let mut graph = templates(&c)["composite"].clone();
    graph.confirmed = true;
    node(&mut graph, "transcribe").profile = Some("chat".into());
    graph.nodes.push(Node {
        id: "diary".into(),
        kind: "journal".into(),
        profile: None,
        auto: false,
        candidates: vec![],
        preferred: None,
        text_only: None,
        scope: vec![],
    });
    graph.edges.push(Edge {
        id: "diary.audio".into(),
        from: "transcribe".into(),
        out: "derived".into(),
        to: "diary".into(),
        input: "transcript".into(),
    });
    let original = graph.clone();
    let selected = ["composite".into()];
    let refused = replacement(&graph, &selected, "native", &c);
    assert!(refused.graph.is_none());
    assert_eq!(refused.diagnostics[0].code, "required_transcript");
    let preview = replacement(&graph, &selected, "answer", &c);
    assert_eq!(graph, original);
    assert!(preview.diagnostics.is_empty(), "{:?}", preview.diagnostics);
    assert_eq!(preview.mapping.len(), 7);
    assert!(preview.mapping.contains(graph.edges.last().unwrap()));
    let mut next = preview.graph.unwrap();
    assert_eq!(
        node(&mut next, "transcribe"),
        node(&mut graph, "transcribe")
    );
    assert!(next.edges.contains(graph.edges.last().unwrap()));
    let plan = compile(&next, &c).unwrap();
    assert_eq!(plan.mode, "native");
    assert!(plan.bindings["transcribe"].fixed);
    assert!(!plan.bindings["native"].fixed);
    assert_eq!(plan.steps["journal"], "diary");
    assert_eq!(plan.steps["transcribe"], "composite/transcribe");
    next.edges.retain(|e| e.to != "diary");
    rejected(&next, &c, "required_transcript");
    node(&mut graph, "transcribe").profile = None;
    assert!(!compile(&graph, &c).unwrap().bindings["transcribe"].fixed);
}

#[test]
fn p5_08_simplification_requires_a_single_mixed_target_and_enumerates_egress() {
    let mut c = config();
    c.autoflow.enabled = vec!["chat".into(), "other".into()];
    c.autoflow.policies.entry("chat".into()).or_default().inputs = vec!["audio".into()];
    c.autoflow
        .policies
        .entry("other".into())
        .or_default()
        .inputs = vec!["image".into(), "video_audio".into()];
    let mut graph = templates(&c)["composite"].clone();
    graph.confirmed = true;
    let plan = compile(&graph, &c).unwrap();
    assert!(!can_simplify(&plan, &c));
    let preview = replacement(&graph, &["composite".into()], "native", &c);
    let row = |name: &str| preview.impacts.iter().find(|v| v.item == name).unwrap();
    assert_eq!(row("图文与原声混排").status, "loss");
    let egress = &row("外发对象").detail;
    assert!(egress.contains("语音转写 → chat") && egress.contains("视频描述 → other"));
    assert!(egress.contains("原件回答 → chat（local）、other（local）"));
    let policy = c.autoflow.policies.get_mut("other").unwrap();
    policy.inputs.push("audio".into());
    assert!(!can_simplify(&plan, &c));
    c.autoflow
        .policies
        .get_mut("other")
        .unwrap()
        .inputs
        .push("mixed".into());
    assert!(can_simplify(&plan, &c));
    node(&mut graph, "summarize").profile = Some("chat".into());
    assert!(!can_simplify(&compile(&graph, &c).unwrap(), &c));
}

#[cfg(feature = "llm-gemini")]
#[test]
fn p5_07_publication_requires_fresh_node_evidence_but_expired_graphs_remain_openable() {
    use crate::deployment::evidence::{Source, State, record};
    let mut c = config();
    let policy = c.autoflow.policies.entry("chat".into()).or_default();
    policy.require_evidence = true;
    policy.inputs = ["audio", "image", "video_audio"].map(String::from).into();
    let mut graph = templates(&c)["composite"].clone();
    graph.confirmed = true;
    let plan = compile(&graph, &c).unwrap();
    let native = compile(&templates(&c)["native"], &c).unwrap();
    let deadline = chrono::Utc::now().timestamp() + 3600;
    assert!(check_required(&c, &native).is_err());
    for combination in ["text", "image", "audio"] {
        c.evidence.push(
            record(
                &c,
                "chat",
                combination,
                Source::TrustedAdapter,
                State::Confirmed,
                deadline,
            )
            .unwrap(),
        );
    }
    check_required(&c, &native).unwrap();
    assert_eq!(
        required_gap(&c, &plan).unwrap().path,
        "composite/describe_video"
    );
    c.evidence.push(
        record(
            &c,
            "chat",
            "video_audio",
            Source::TrustedAdapter,
            State::Confirmed,
            deadline,
        )
        .unwrap(),
    );
    check_required(&c, &plan).unwrap();
    assert!(!can_simplify(&plan, &c));
    c.evidence.last_mut().unwrap().expires_at = 1;
    assert_eq!(compile(&graph, &c).unwrap(), plan);
    assert!(check_required(&c, &plan).is_err());
    check_required(&c, &native).unwrap();
    c.autoflow.enabled = vec!["chat".into(), "other".into()];
    let auto = compile(&graph, &c).unwrap();
    check_required(&c, &auto).unwrap();
    node(&mut graph, "describe_video").profile = Some("chat".into());
    let fixed = compile(&graph, &c).unwrap();
    assert!(check_required(&c, &fixed).is_err());
    assert_eq!(required_gap(&c, &fixed).unwrap().expected, "video_audio");
    c.autoflow
        .policies
        .get_mut("chat")
        .unwrap()
        .gateway_revision = "new".into();
    assert!(check_required(&c, &native).is_err());
}
