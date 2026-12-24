//! Device input is an ephemeral ordered part. Only its sample map survives
//! the turn. The detector's words are not a model prompt by default.
use std::sync::Arc;

use anyhow::{Context, Result, ensure};
use base64::Engine;
use uuid::Uuid;

use super::{turn::VoiceTurn, voice_input::RecognizedVoiceInput};
use crate::{
    agent_runner::ModelTurnResponse,
    channels::adapter::ChannelAdapter,
    deployment::DeploymentSnapshot,
    media::NativePart,
    modules::delivery::audio::{
        AudioBudgetOwner, EncodedAudio, ResponseAudioBudget, validate_native_wav,
    },
};

#[derive(Debug, Copy, Clone, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SpeechOutput {
    Text,
    Synthesize,
    Native,
    NativeWithCaption,
}

impl SpeechOutput {
    pub(crate) fn native(self) -> bool {
        matches!(self, Self::Native | Self::NativeWithCaption)
    }
}

pub(super) struct SpeechPlan {
    pub(super) input_facts: Option<serde_json::Value>,
    pub(super) output: SpeechOutput,
}

#[derive(Clone)]
pub(crate) struct NativeReply {
    pub(crate) id: Uuid,
    pub(crate) audio: EncodedAudio,
    pub(crate) frames: usize,
}

impl std::fmt::Debug for NativeReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("NativeReply")
            .field("id", &self.id)
            .field("frames", &self.frames)
            .finish()
    }
}

pub(super) struct Admission {
    pub plan: Arc<SpeechPlan>,
    pub parts: Arc<[NativePart]>,
    pub text: String,
}

pub(super) async fn admit(
    input: &RecognizedVoiceInput,
    deployment: &DeploymentSnapshot,
    converters: &super::admission::Converters,
    channel: &dyn ChannelAdapter,
    tts_enabled: bool,
) -> Result<Admission> {
    if let Some(live) = &input.live {
        let binding = deployment
            .live
            .as_ref()
            .context("Live deployment unavailable")?;
        let producer = &input
            .output
            .as_ref()
            .context("Live input lost its output")?
            .producer;
        ensure!(
            binding.generation == live.generation()
                && deployment.version == binding.version
                && producer.output().is_alive()
                && producer.dialogue_notice.is_none()
                && producer.dialogue_lookup.is_none()
                && input.audio.is_none()
                && input.transcript.is_empty()
                && channel.capabilities().voice_output
                && !input.cancel.is_cancelled(),
            "Live input is not bound to an active native output"
        );
        binding.check_active()?;
        // A manual Begin reserves the source identity before any semantic
        // input reaches the provider. Count actual samples only after sending.
        return Ok(Admission {
            plan: Arc::new(SpeechPlan {
                input_facts: Some(serde_json::json!({
                    "boundary":"manual","source_id":input.session_id,
                    "device_boot_id":input.device_boot_id,
                    "generation_epoch":input.generation_epoch,
                    "purpose":"current_turn", "detector_calls":0,
                    "transcript_included":false,"transcript_source":"none",
                })),
                output: SpeechOutput::Native,
            }),
            parts: Arc::from([]),
            text: String::new(),
        });
    }
    let model = if deployment
        .graph
        .as_ref()
        .is_some_and(|g| g.mode == "composite")
        && input.audio.is_some()
    {
        &converters
            .get("transcribe")
            .context("missing audio conversion binding")?
            .conversation
    } else {
        &deployment.conversation
    };
    let has = |name: &str| model.combinations.iter().any(|mode| mode == name);
    let caps = channel.capabilities();
    ensure!(
        deployment.requested_voice().is_none()
            || (caps.voice_output && tts_enabled && deployment.synthesis_requested(true)),
        "required voice output unavailable"
    );
    let output = if caps.voice_output && deployment.synthesis_requested(tts_enabled) {
        ensure!(tts_enabled, "selected synthesis service unavailable");
        SpeechOutput::Synthesize
    } else {
        SpeechOutput::Text
    };
    #[cfg(test)]
    let output = model.test_speech_output().unwrap_or(output);
    let mut parts = Vec::new();
    let mut text = input.transcript.clone();
    let mut facts = None;
    if let Some(clip) = &input.audio {
        let original = input
            .output
            .as_ref()
            .context("audio requires its original connection")?;
        clip.validate(input)?;
        ensure!(
            original.producer.output().is_alive(),
            "voice output expired"
        );
        model.check_active()?;
        let protocol = model.protocol == "gemini/v1beta/generateContent"
            && !model.endpoint.is_empty()
            && !model.model.is_empty();
        #[cfg(test)]
        let protocol = protocol || model.test_speech_output().is_some();
        ensure!(
            protocol && has("multimodal"),
            "device WAV input not authorized for this deployment"
        );
        if matches!(
            model.default_tool_choice().await?,
            Some(
                crate::agent_runner::ToolChoice::Required
                    | crate::agent_runner::ToolChoice::Specific(_)
            )
        ) {
            ensure!(
                has("multimodal_tools"),
                "device input cannot satisfy required tools"
            );
        }
        ensure!(
            match output {
                SpeechOutput::Text => caps.text,
                SpeechOutput::Synthesize | SpeechOutput::Native => caps.voice_output,
                SpeechOutput::NativeWithCaption => caps.voice_output && caps.text,
            },
            "requested speech output unavailable on this channel"
        );
        let include = has("device_audio_transcript");
        if include {
            ensure!(
                !text.trim().is_empty() && !text.contains('\0') && text.chars().count() <= 16000,
                "missing or invalid authorized transcript"
            );
        } else {
            text.clear();
        }
        let wav = clip.wav()?;
        ensure!(
            wav.len() <= crate::media::MAX_RAW_BYTES,
            "device audio exceeds input budget"
        );
        let frames = validate_native_wav(&wav)?;
        let mut map = clip.facts();
        ensure!(
            map["sample_frames"] == frames,
            "capture and WAV frame counts differ"
        );
        map["purpose"] = "current_turn".into();
        map["transcript_included"] = include.into();
        map["transcript_source"] = if input.transcript.is_empty() {
            "none"
        } else if map["detector_calls"] == 0 {
            "direct"
        } else {
            "detector"
        }
        .into();
        facts = Some(map);
        parts.push(NativePart::Audio {
            mime_type: "audio/wav".into(),
            data: base64::engine::general_purpose::STANDARD.encode(wav),
            start_ms: None,
            end_ms: None,
        });
        if include {
            parts.push(NativePart::Text { text: text.clone() });
        }
    }
    Ok(Admission {
        plan: Arc::new(SpeechPlan {
            input_facts: facts,
            output,
        }),
        parts: parts.into(),
        text,
    })
}

pub(super) async fn live_response(reply: crate::realtime::LiveReply) -> Result<ModelTurnResponse> {
    ensure!(
        reply.calls.is_empty() != reply.pcm.is_empty(),
        "ambiguous Live terminal"
    );
    let audio = if reply.calls.is_empty() {
        ensure!(reply.pcm.len().is_multiple_of(2), "partial Live PCM sample");
        let id = Uuid::new_v4();
        let budget = ResponseAudioBudget::for_standalone_request(id)?;
        let reservation = budget.reserve(44 + reply.pcm.len()).await?;
        let mut wav = super::voice_input::wav_envelope(reply.pcm.len());
        wav.extend_from_slice(&reply.pcm);
        Some(NativeReply {
            id,
            frames: reply.pcm.len() / 2,
            audio: reservation.seal(wav)?,
        })
    } else {
        None
    };
    Ok(ModelTurnResponse {
        text: String::new(),
        audio,
        tool_calls: reply.calls,
        // A Live proposal stays on the existing socket. No Rig message,
        // native signature or fabricated transcript enters runner history.
        continuity: None,
    })
}

/// The host calls this only after reauthorizing an entire model step.
/// Proposals never acquire a Response identity, even with a valid audio prefix.
pub(super) fn accept_reply(turn: &VoiceTurn, response: &mut ModelTurnResponse) -> Result<()> {
    let mode = turn
        .speech
        .as_ref()
        .map(|plan| plan.output)
        .unwrap_or(SpeechOutput::Text);
    let audio = response.audio.take();
    if !mode.native() {
        ensure!(audio.is_none(), "unexpected audio for text protocol");
        return Ok(());
    }
    ensure!(!turn.token.is_cancelled(), "closed speech turn");
    ensure!(
        turn.native_reply.get().is_none(),
        "speech turn already terminated"
    );
    if !response.tool_calls.is_empty() {
        ensure!(
            turn.live.is_some() || response.continuity.is_some(),
            "missing tool protocol state"
        );
        return Ok(());
    }
    let reply = audio.context("missing terminal audio")?;
    ensure!(
        !reply.id.is_nil()
            && reply.audio.owner() == AudioBudgetOwner::StandaloneRequest(reply.id)
            && validate_native_wav(&reply.audio)? == reply.frames
            && reply.frames > 0,
        "invalid native reply"
    );
    ensure!(
        match mode {
            SpeechOutput::Native => response.text.is_empty(),
            SpeechOutput::NativeWithCaption => !response.text.trim().is_empty(),
            _ => false,
        },
        "unexpected or missing speech caption"
    );
    ensure!(
        turn.native_reply.set(reply).is_ok(),
        "duplicate speech terminal"
    );
    Ok(())
}
