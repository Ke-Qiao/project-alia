//! Gemini 4 Live, default thinking, synchronous tools, client VAD.
//! https://aistudio.google.com/api-reference/live
//! https://aistudio.google.com/docs/live-api/capabilities
//! https://aistudio.google.com/docs/live-api/tools

use std::collections::{HashMap, HashSet, VecDeque};

use anyhow::{Result, bail, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio_tungstenite::tungstenite::Message;

use super::{LiveEvent, LiveInput, PACKET_LIMIT, ToolCall, ToolDefinition, ToolResult};
use crate::modules::execution::types::{MAX_ARGUMENT_BYTES, MAX_RECEIPT_BYTES};
use crate::providers::ToolContentPart;

const TEXT_LIMIT: usize = 16 * 1024;
const CALL_LIMIT: usize = 32;
const SESSION_CALL_LIMIT: usize = 1024;

fn packet(value: Value) -> Result<Message> {
    let text = serde_json::to_string(&value)?;
    ensure!(text.len() <= PACKET_LIMIT, "Live packet too large");
    Ok(Message::Text(text.into()))
}

pub(super) fn setup(model: &str, system: &str, tools: &[ToolDefinition]) -> Result<Message> {
    ensure!(
        system.len() <= 64 * 1024 && tools.len() <= 128,
        "Live setup too large"
    );
    let mut config = json!({
        "model":format!("models/{model}"),
        "generationConfig":{"responseModalities":["AUDIO"]},
        "realtimeInputConfig":{
            "automaticActivityDetection":{"disabled":true},
            "activityHandling":"START_OF_ACTIVITY_INTERRUPTS",
            "turnCoverage":"TURN_INCLUDES_AUDIO_ACTIVITY_AND_ALL_VIDEO"
        }
    });
    if !system.is_empty() {
        config["systemInstruction"] = json!({"parts":[{"text":system}]});
    }
    if !tools.is_empty() {
        let mut declarations = Vec::with_capacity(tools.len());
        let mut names = HashSet::new();
        let mut bytes = 0;
        for tool in tools {
            crate::tools::entry::validate_tool_name(&tool.name)?;
            bytes += serde_json::to_vec(&tool.function)?.len();
            ensure!(
                names.insert(&tool.name) && tool.parameters.is_object() && bytes <= PACKET_LIMIT,
                "invalid Live tool catalog"
            );
            declarations.push(json!({"name":tool.name,"description":tool.description,
                "parametersJsonSchema":tool.parameters,"behavior":"BLOCKING"}));
        }
        config["tools"] = json!([{"functionDeclarations":declarations}]);
    }
    packet(json!({"setup":config}))
}

pub(super) enum Intent {
    Start,
    Media,
    Camera,
    End,
    Results(HashMap<String, String>),
}

fn response(result: ToolResult) -> Result<Value> {
    let mut values = Vec::new();
    for part in result.model_presentation().into_parts() {
        values.push(match part {
            ToolContentPart::Json { value } => value,
            ToolContentPart::Text { text } => Value::String(text),
            ToolContentPart::ImageBase64 { .. } => bail!("Live tool image results are unsupported"),
        });
    }
    let value = match values.len() {
        1 => values.remove(0),
        _ => Value::Array(values),
    };
    ensure!(
        serde_json::to_vec(&value)?.len() <= MAX_RECEIPT_BYTES,
        "Live tool result too large"
    );
    Ok(if result.success {
        json!({"output":value})
    } else {
        json!({"error":value})
    })
}

pub(super) fn encode(input: LiveInput) -> Result<(Intent, Message)> {
    let (intent, payload) = match input {
        LiveInput::Start => (Intent::Start, json!({"activityStart":{}})),
        LiveInput::End => (Intent::End, json!({"activityEnd":{}})),
        LiveInput::Audio(data) => {
            ensure!(
                (2..=32_000).contains(&data.len()) && data.len().is_multiple_of(2),
                "invalid Live PCM input"
            );
            (
                Intent::Media,
                json!({"audio":{"mimeType":"audio/pcm;rate=16000","data":STANDARD.encode(data)}}),
            )
        }
        // The Live API uses the same video blob for camera and one-shot JPEGs.
        // Capture authorization, resolution and cadence are checked by the caller.
        LiveInput::Image(ref data) | LiveInput::Video(ref data) => {
            ensure!(
                (4..=512 * 1024).contains(&data.len())
                    && data.starts_with(&[0xff, 0xd8])
                    && data.ends_with(&[0xff, 0xd9]),
                "invalid Live JPEG input"
            );
            let intent = if matches!(input, LiveInput::Image(_)) {
                Intent::Media
            } else {
                Intent::Camera
            };
            (
                intent,
                json!({"video":{"mimeType":"image/jpeg","data":STANDARD.encode(data)}}),
            )
        }
        LiveInput::Text(text) => {
            ensure!(
                !text.trim().is_empty() && text.len() <= TEXT_LIMIT,
                "invalid Live text input"
            );
            (Intent::Media, json!({"text":text}))
        }
        LiveInput::Results(batch) => {
            ensure!(
                (1..=CALL_LIMIT).contains(&batch.len()),
                "invalid Live tool batch size"
            );
            let mut responses = Vec::with_capacity(batch.len());
            let mut ids = HashMap::new();
            for (name, result) in batch {
                let id = result.call_id.clone();
                ensure!(
                    ids.insert(id.clone(), name.clone()).is_none(),
                    "duplicate Live tool result"
                );
                responses.push(json!({"id":id,"name":name,"response":response(result)?}));
            }
            return Ok((
                Intent::Results(ids),
                packet(json!({"toolResponse":{"functionResponses":responses}}))?,
            ));
        }
    };
    Ok((intent, packet(json!({"realtimeInput":payload}))?))
}

// Only complete WebSocket messages reach this decoder. BidiGenerateContent
// represents a batch in one toolCall. Reject partialArgs/willContinue and
// never expose native continuity metadata or thought parts to the host.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Envelope {
    setup_complete: Option<serde_json::Map<String, Value>>,
    server_content: Option<Content>,
    tool_call: Option<Batch>,
    tool_call_cancellation: Option<Cancellation>,
    go_away: Option<Value>,
    session_resumption_update: Option<Value>,
    voice_activity: Option<Value>,
    usage_metadata: Option<Value>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Batch {
    function_calls: Vec<Call>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Call {
    id: String,
    name: String,
    args: Value,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cancellation {
    ids: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
struct Content {
    model_turn: Option<Turn>,
    input_transcription: Option<Transcript>,
    output_transcription: Option<Transcript>,
    interrupted: bool,
    turn_complete: bool,
    interaction_status: Option<String>,
}

#[derive(Deserialize)]
struct Transcript {
    text: String,
}

#[derive(Deserialize)]
struct Turn {
    parts: Vec<Part>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Part {
    text: Option<String>,
    inline_data: Option<Blob>,
    #[serde(default)]
    thought: bool,
    #[serde(rename = "thoughtSignature")]
    _signature: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Blob {
    mime_type: String,
    data: String,
}

fn parse(bytes: &[u8]) -> Result<Envelope> {
    let frame: Envelope = serde_json::from_slice(bytes)
        .map_err(|_| anyhow::anyhow!("malformed Live server message"))?;
    ensure!(frame.go_away.is_none(), "Live connection expiring");
    let fields = [
        frame.setup_complete.is_some(),
        frame.server_content.is_some(),
        frame.tool_call.is_some(),
        frame.tool_call_cancellation.is_some(),
        frame.session_resumption_update.is_some(),
        frame.voice_activity.is_some(),
    ];
    let count = fields.iter().filter(|&&x| x).count();
    ensure!(
        count == 1 || (count == 0 && frame.usage_metadata.is_some()),
        "ambiguous Live server message"
    );
    Ok(frame)
}

pub(super) fn accept_setup(bytes: &[u8]) -> Result<()> {
    ensure!(
        parse(bytes)?.setup_complete.is_some(),
        "missing Live setupComplete"
    );
    Ok(())
}

pub(super) struct Protocol {
    collecting: bool,
    has_input: bool,
    responding: bool,
    interrupted: bool,
    declared: HashSet<String>,
    seen: HashSet<String>,
    pending: HashMap<String, String>,
}

impl Protocol {
    pub(super) fn new(tools: &[ToolDefinition]) -> Self {
        Self {
            collecting: false,
            has_input: false,
            responding: false,
            interrupted: false,
            declared: tools.iter().map(|tool| tool.name.clone()).collect(),
            seen: HashSet::new(),
            pending: HashMap::new(),
        }
    }

    pub(super) fn sending(&mut self, intent: Intent) -> Result<()> {
        match intent {
            Intent::Start if !self.collecting => {
                self.collecting = true;
                self.has_input = false;
                self.pending.clear();
            }
            Intent::Media if self.collecting => self.has_input = true,
            Intent::Camera if self.collecting => {}
            // A second activity can interrupt a reply. Its End must wait for
            // the previous turnComplete fence because this protocol lacks IDs.
            Intent::End if self.collecting && self.has_input && !self.responding => {
                self.collecting = false;
                self.responding = true;
                self.interrupted = false;
            }
            Intent::Results(ids) if !ids.is_empty() && ids == self.pending => self.pending.clear(),
            _ => bail!("out-of-order Live input or mismatched tool results"),
        }
        Ok(())
    }

    fn calls(&mut self, batch: Batch) -> Result<LiveEvent> {
        let n = batch.function_calls.len();
        ensure!(
            self.responding
                && !self.interrupted
                && !self.collecting
                && self.pending.is_empty()
                && (1..=CALL_LIMIT).contains(&n)
                && self.seen.len() + n <= SESSION_CALL_LIMIT,
            "unexpected Live tool batch"
        );
        let mut calls = Vec::with_capacity(n);
        let mut ids = HashMap::new();
        for Call { id, name, args } in batch.function_calls {
            ensure!(
                !id.trim().is_empty()
                    && id.len() <= 256
                    && !id.chars().any(char::is_control)
                    && !self.seen.contains(&id)
                    && self.declared.contains(&name)
                    && args.is_object()
                    && serde_json::to_vec(&args)?.len() <= MAX_ARGUMENT_BYTES
                    && ids.insert(id.clone(), name.clone()).is_none(),
                "invalid Live function call"
            );
            calls.push(ToolCall {
                call_id: id,
                tool_name: name,
                arguments: args,
            });
        }
        self.seen.extend(ids.keys().cloned());
        self.pending = ids;
        Ok(LiveEvent::Calls(calls))
    }

    pub(super) fn incoming(&mut self, bytes: &[u8]) -> Result<VecDeque<LiveEvent>> {
        let frame = parse(bytes)?;
        ensure!(
            frame.setup_complete.is_none(),
            "duplicate Live setupComplete"
        );
        let mut events = VecDeque::new();
        if let Some(batch) = frame.tool_call {
            events.push_back(self.calls(batch)?);
        } else if let Some(Cancellation { ids }) = frame.tool_call_cancellation {
            ensure!(
                (1..=CALL_LIMIT).contains(&ids.len())
                    && ids.iter().all(|id| self.seen.contains(id)),
                "unknown Live cancellation"
            );
            for id in &ids {
                self.pending.remove(id);
            }
            events.push_back(LiveEvent::Cancelled(ids));
        } else if let Some(content) = frame.server_content {
            self.content(content, &mut events)?;
        }
        // Metadata, voiceActivity and resumption handles cannot start a turn
        // or enable reconnection. This profile never attempts replay.
        Ok(events)
    }

    fn content(&mut self, msg: Content, events: &mut VecDeque<LiveEvent>) -> Result<()> {
        if let Some(t) = msg.input_transcription {
            ensure!(
                t.text.len() <= TEXT_LIMIT,
                "Live input transcript too large"
            );
            events.push_back(LiveEvent::InputTranscript(t.text));
        }
        if msg.interrupted {
            ensure!(self.responding, "unexpected Live interruption");
            self.interrupted = true;
            self.pending.clear();
            events.push_back(LiveEvent::Interrupted);
        }
        if let Some(turn) = msg.model_turn {
            ensure!(
                self.responding && turn.parts.len() <= 32,
                "unexpected Live generation"
            );
            if !self.interrupted && !self.collecting {
                decode_parts(turn.parts, events)?;
            }
        }
        if let Some(t) = msg.output_transcription {
            ensure!(
                self.responding && t.text.len() <= TEXT_LIMIT,
                "invalid Live output transcript"
            );
            if !self.interrupted && !self.collecting {
                events.push_back(LiveEvent::OutputTranscript(t.text));
            }
        }
        // generationComplete alone does not close a turn. IN_PROGRESS
        // explicitly allows additional output after turnComplete.
        if msg.turn_complete && msg.interaction_status.as_deref() != Some("IN_PROGRESS") {
            // A duplicate empty terminal between responses cannot commit a
            // second turn. Unexpected model data has already failed above.
            if !self.responding
                && events.is_empty()
                && matches!(msg.interaction_status.as_deref(), None | Some("IDLE"))
            {
                return Ok(());
            }
            ensure!(
                matches!(msg.interaction_status.as_deref(), None | Some("IDLE"))
                    && self.responding
                    && self.pending.is_empty(),
                "invalid Live turn completion"
            );
            self.responding = false;
            events.push_back(LiveEvent::Complete);
        }
        Ok(())
    }
}

fn decode_parts(parts: Vec<Part>, events: &mut VecDeque<LiveEvent>) -> Result<()> {
    let mut pcm_bytes = 0;
    let mut text_bytes = 0;
    for part in parts {
        if part.thought {
            continue;
        }
        match (part.text, part.inline_data) {
            (Some(text), None) => {
                text_bytes += text.len();
                ensure!(text_bytes <= TEXT_LIMIT, "Live model text too large");
                events.push_back(LiveEvent::Text(text));
            }
            (None, Some(blob)) => {
                ensure!(
                    blob.mime_type == "audio/pcm;rate=24000" && blob.data.len() <= 64_000,
                    "unexpected Live audio format"
                );
                let data = STANDARD
                    .decode(blob.data)
                    .map_err(|_| anyhow::anyhow!("invalid Live audio encoding"))?;
                pcm_bytes += data.len();
                ensure!(
                    !data.is_empty() && data.len().is_multiple_of(2) && pcm_bytes <= 48_000,
                    "invalid Live PCM output"
                );
                events.push_back(LiveEvent::Audio(data));
            }
            _ => bail!("unsupported Live model part"),
        }
    }
    Ok(())
}
