use super::{Edge, GraphDefinition, Group, Node, NodeSpec, PortSpec};
use crate::config::DeploymentConfig;
use std::collections::BTreeMap;

const PARTS: &str = "按轮，按原序保留重复部件。文字需要 text 能力。图片 PNG/JPEG/WebP、含同步音轨的 MP4、语音或环境声 WAV/MP3、PDF 需 multimodal。DOCX 和 ODT 另需 office_documents。工具回填与流式须分别核验。";
const ADMIT: &str = "按轮。仅宿主准入的同一轮事件可唤醒一次。接入数据不触发推理。";
const SCOPE: &str = "只申请范围。与可见目录、协议组合、当轮策略和授权取交集。空集不申请，审批和有界续轮均由宿主管理。";
const FINAL: &str = "按轮。模型只输出最终文字，工具提议和草稿不得送达。";
const AUDIO: &str = "仅进入交付门控。保留暂停、撤权、停止与播放回执。";
const SCOPES: [&str; 3] = ["tools", "skills", "memory"];

fn port(direction: &str, id: &str, data_type: &str, limits: &str) -> PortSpec {
    PortSpec {
        id: id.into(),
        direction: direction.into(),
        kind: match data_type {
            "Admission" | "Commit" | "Present" | "Join" => "event",
            "Scope" => "capability",
            _ => "data",
        }
        .into(),
        data_type: data_type.into(),
        required: true,
        many: false,
        limits: limits.into(),
    }
}

fn input(id: &str, ty: &str, limits: &str) -> PortSpec {
    port("in", id, ty, limits)
}

fn output(id: &str, ty: &str, limits: &str) -> PortSpec {
    port("out", id, ty, limits)
}

fn spec(kind: &str, label: &str, ports: Vec<PortSpec>) -> NodeSpec {
    NodeSpec {
        kind: kind.into(),
        label: label.into(),
        accepts_profile: false,
        scope_options: vec![],
        ports,
    }
}

fn model(kind: &str, label: &str, ports: Vec<PortSpec>) -> NodeSpec {
    NodeSpec {
        accepts_profile: true,
        ..spec(kind, label, ports)
    }
}

pub(super) const CONVERSIONS: [(&str, &str, &str, &str, &str); 3] = [
    (
        "image",
        "describe_image",
        "图片描述",
        "Image",
        "按轮，原图逐件描述。归纳仅接收带来源的描述。",
    ),
    (
        "video",
        "describe_video",
        "视频描述",
        "Video",
        "按轮，逐件描述完整 MP4 和同步音轨，不得抽帧。",
    ),
    (
        "audio",
        "transcribe",
        "语音转写",
        "Audio",
        "按轮，逐件转写语音。文字会丢失音色和环境声。",
    ),
];

const SESSION: [(&str, &str, &str); 5] = [
    (
        "audio",
        "Microphone",
        "Live 麦克风 PCM。独立授权，与摄像头共用采集时钟。",
    ),
    (
        "frame",
        "CameraFrame",
        "Live 摄像头 JPEG 帧。独立授权，不接受文件视频。",
    ),
    (
        "image",
        "LiveImage",
        "Live 独立 JPEG。仅在协议允许时加入，不是摄像头帧。",
    ),
    ("text", "LiveText", "Live 文字。仅在协议允许时加入。"),
    (
        "commit",
        "Commit",
        "Live 仅宿主手动提交一次。可插话，不推断同时听说、语音翻译或响应流能力。",
    ),
];

/// Single source of truth for the inspector, port checking and node parameters.
/// Cardinality refers to edges, not the number of parts on the wire.
pub fn catalog() -> Vec<NodeSpec> {
    let mut split = vec![
        input(
            "parts",
            "Parts",
            "按轮，文字原样保留。只分派图片、带音轨视频和语音，不接文档。",
        ),
        input("admit", "Admission", ADMIT),
        output("order", "Order", "保留每个部件的位置和原始文字。"),
        output("join", "Join", "仅等待本轮实际出现的部件。"),
    ];
    let mut merge = vec![
        input(
            "order",
            "Order",
            "以来源序号合并，不按到达时间或画布位置排序。",
        ),
        input("join", "Join", "只接受同一轮完整的转换结果。"),
        output("parts", "Derived", "按轮，保留文字、原始序号与派生来源。"),
        output("admit", "Admission", ADMIT),
    ];
    let mut conversions = Vec::new();
    for (name, kind, label, ty, limits) in CONVERSIONS {
        let event = format!("when_{name}");
        let derived = format!("Derived{ty}");
        let trigger = "仅该类部件出现时逐件执行，按事件和部件身份去重。";
        split.extend([output(name, ty, limits), output(&event, "Present", trigger)]);
        conversions.push(model(
            kind,
            label,
            vec![
                input(name, ty, limits),
                input("run", "Present", trigger),
                PortSpec {
                    many: kind == "transcribe",
                    ..output("derived", &derived, limits)
                },
            ],
        ));
        merge.push(input(name, &derived, limits));
    }
    let mut live: Vec<_> = SESSION
        .iter()
        .map(|(id, ty, limits)| input(id, ty, limits))
        .collect();
    live.extend([
        input("scope", "Scope", SCOPE),
        output(
            "audio",
            "Playback",
            "Live 模型原生音频，交付门控前不得播放，不接 TTS。",
        ),
    ]);
    let mut nodes = vec![
        spec(
            "turn",
            "按轮输入",
            vec![
                output("parts", "Parts", PARTS),
                output("admit", "Admission", ADMIT),
                PortSpec {
                    required: false,
                    ..output("audio", "Audio", "只供显式接线的日记分支读取本轮录音。")
                },
                PortSpec {
                    required: false,
                    ..output("when_audio", "Present", "仅本轮有录音时触发日记转写。")
                },
            ],
        ),
        NodeSpec {
            scope_options: SCOPES.map(String::from).into(),
            ..spec("scope", "能力申请", vec![output("scope", "Scope", SCOPE)])
        },
        model(
            "native",
            "原生多模态",
            vec![
                input("parts", "Parts", PARTS),
                input("admit", "Admission", ADMIT),
                input("scope", "Scope", SCOPE),
                output("text", "FinalText", FINAL),
            ],
        ),
        spec("split", "按部件分派", split),
    ];
    nodes.extend(conversions);
    nodes.extend([
        spec(
            "journal",
            "日记草稿",
            vec![input(
                "transcript",
                "DerivedAudio",
                "按来源序号接收转写，仅保留在本轮内存，不写入历史或外部服务。",
            )],
        ),
        spec("merge", "按来源合并", merge),
        model(
            "summarize",
            "文字归纳",
            vec![
                input(
                    "parts",
                    "Derived",
                    "按轮，只接收合并的有序文字与来源，不接原件。",
                ),
                input("admit", "Admission", ADMIT),
                input("scope", "Scope", SCOPE),
                output("text", "FinalText", FINAL),
            ],
        ),
        spec(
            "tts",
            "语音合成",
            vec![
                input("text", "FinalText", FINAL),
                output(
                    "audio",
                    "Playback",
                    "按轮，合规最终文字只合成一次。需要已配置的 TTS。",
                ),
            ],
        ),
        spec(
            "session",
            "实时会话",
            SESSION
                .iter()
                .map(|(id, ty, limits)| output(id, ty, limits))
                .collect(),
        ),
        model("live", "Live 视听模型", live),
        spec(
            "delivery",
            "交付门控",
            vec![
                PortSpec {
                    required: false,
                    ..input("text", "FinalText", "与音频二选一，按轮交付最终文字。")
                },
                PortSpec {
                    required: false,
                    ..input("audio", "Playback", AUDIO)
                },
            ],
        ),
    ]);
    nodes
}

fn template(mode: &str, _config: &DeploymentConfig) -> GraphDefinition {
    let live = mode == "live";
    let composite = mode == "composite";
    let spoken = mode == "spoken";
    let entry = if live { "session" } else { "turn" };
    let result = "delivery";
    let first = if composite { "split" } else { "native" };
    let last = match mode {
        "live" => "live",
        "composite" => "summarize",
        _ => "native",
    };
    let mut region = vec![last];
    let mut edges = Vec::new();
    let mut wire = |from: &str, out: &str, to: &str, input: &str| {
        edges.push(Edge {
            id: format!("{from}.{out}"),
            from: from.into(),
            out: out.into(),
            to: to.into(),
            input: input.into(),
        });
    };
    if live {
        for (id, _, _) in SESSION {
            wire(entry, id, last, id);
        }
    } else {
        wire(entry, "parts", first, "parts");
        wire(entry, "admit", first, "admit");
    }
    if composite {
        region = vec![first];
        for (name, kind, _, _, _) in CONVERSIONS {
            region.push(kind);
            wire(first, name, kind, name);
            wire(first, &format!("when_{name}"), kind, "run");
            wire(kind, "derived", "merge", name);
        }
        region.extend(["merge", last]);
        wire(first, "order", "merge", "order");
        wire(first, "join", "merge", "join");
        wire("merge", "parts", last, "parts");
        wire("merge", "admit", last, "admit");
    }
    wire("scope", "scope", last, "scope");
    if spoken {
        wire(last, "text", "tts", "text");
        wire("tts", "audio", result, "audio");
    } else if live {
        wire(last, "audio", result, "audio");
    } else {
        wire(last, "text", result, "text");
    }
    let mut kinds = vec![entry, "scope"];
    kinds.extend(&region);
    if spoken {
        kinds.push("tts");
    }
    kinds.push(result);
    let specs = catalog();
    let nodes = kinds
        .into_iter()
        .map(|kind| Node {
            id: kind.into(),
            kind: kind.into(),
            profile: None,
            auto: specs.iter().any(|s| s.kind == kind && s.accepts_profile),
            preferred: None,
            candidates: vec![],
            text_only: None,
            scope: if kind == "scope" {
                SCOPES.map(String::from).into()
            } else {
                vec![]
            },
        })
        .collect();
    GraphDefinition {
        nodes,
        edges,
        entry: entry.into(),
        result: result.into(),
        groups: if composite {
            vec![Group {
                id: mode.into(),
                members: region.into_iter().map(String::from).collect(),
            }]
        } else {
            vec![]
        },
        budget: super::compiler::MAX_REQUESTS,
        confirmed: false,
    }
}

pub fn templates(config: &DeploymentConfig) -> BTreeMap<String, GraphDefinition> {
    ["native", "composite", "spoken", "live"]
        .into_iter()
        .map(|mode| (mode.into(), template(mode, config)))
        .collect()
}

pub fn default_graph(config: &DeploymentConfig) -> GraphDefinition {
    template(
        if config.tts.is_some() {
            "spoken"
        } else {
            "native"
        },
        config,
    )
}

pub fn default_live(config: &DeploymentConfig) -> Option<GraphDefinition> {
    config.live.as_ref().map(|_| template("live", config))
}
