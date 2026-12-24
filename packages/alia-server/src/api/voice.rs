use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::auth::AuthUser;
use crate::error::{AppError, Result};
use crate::modules::interaction::turn_detector::DetectionError;
use crate::providers::adapter::{
    AudioEncoding, SttCapabilities, TranscriptionAlternative, TranscriptionResult,
    TranscriptionSegment, TtsCapabilities,
};
use crate::state::AppState;
use alia_core::voice::{DetectionId, MAX_WINDOW_BYTES, PcmWindow, TurnObservation};

// ========== Request / Response types ==========

#[derive(Deserialize)]
pub struct TranscribeRequest {
    /// Audio encoding of the uploaded body.
    #[serde(default = "default_encoding")]
    pub encoding: AudioEncoding,
}

fn default_encoding() -> AudioEncoding {
    AudioEncoding::Pcm16kMono
}

#[derive(Serialize)]
pub struct TranscribeResponse {
    pub text: String,
    pub provider: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confidence: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub segments: Vec<TranscriptionSegment>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub alternatives: Vec<TranscriptionAlternative>,
}

impl From<TranscriptionResult> for TranscribeResponse {
    fn from(result: TranscriptionResult) -> Self {
        Self {
            text: result.text,
            provider: result.provider,
            confidence: result.confidence,
            language: result.language,
            segments: result.segments,
            alternatives: result.alternatives,
        }
    }
}

#[derive(Deserialize)]
pub struct SynthesizeRequest {
    pub text: String,
}

#[derive(Serialize)]
pub struct VoiceCapabilitiesResponse {
    pub stt: SttCapabilities,
    pub tts: TtsCapabilities,
}

// ========== Handlers ==========

#[derive(Deserialize, utoipa::ToSchema)]
pub struct TurnDetectionRequest {
    pub request_id: uuid::Uuid,
    pub generation_epoch: u64,
    pub audio_base64: String,
    pub sample_rate_hz: u32,
    pub channels: u32,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TurnDetectionResponse {
    pub request_id: uuid::Uuid,
    pub generation_epoch: u64,
    pub transcript: String,
    pub state: TurnDetectionState,
    pub model: TurnDetectionModel,
    pub inference_ms: f64,
}

#[derive(Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum TurnDetectionState {
    Complete,
    Incomplete,
    Backchannel,
    Wait,
}

#[derive(Serialize, utoipa::ToSchema)]
pub struct TurnDetectionModel {
    pub source: String,
    pub revision: String,
    pub device: String,
}

impl From<TurnObservation> for TurnDetectionResponse {
    fn from(value: TurnObservation) -> Self {
        Self {
            request_id: value.id.request_id,
            generation_epoch: value.id.generation_epoch,
            transcript: value.transcript,
            state: match value.state {
                alia_core::voice::TurnState::Complete => TurnDetectionState::Complete,
                alia_core::voice::TurnState::Incomplete => TurnDetectionState::Incomplete,
                alia_core::voice::TurnState::Backchannel => TurnDetectionState::Backchannel,
                alia_core::voice::TurnState::Wait => TurnDetectionState::Wait,
            },
            model: TurnDetectionModel {
                source: value.model.source,
                revision: value.model.revision,
                device: value.model.device,
            },
            inference_ms: value.inference_ms,
        }
    }
}

/// Diagnostic model endpoint. Observations alone never authorize tools or device output.
#[utoipa::path(post, path = "/api/v1/voice/turn-detection", tag = "voice", security(("bearer" = [])),
    request_body = TurnDetectionRequest,
    responses((status = 200, description = "Model evidence for the supplied audio window", body = TurnDetectionResponse),
        (status = 400, description = "Invalid audio"), (status = 401, description = "Authentication required"),
        (status = 429, description = "Model capacity reached"), (status = 503, description = "Model unavailable")))]
pub async fn detect_turn(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(request): Json<TurnDetectionRequest>,
) -> Result<Json<TurnDetectionResponse>> {
    let detector = state
        .turn_detector
        .as_ref()
        .ok_or_else(|| AppError::AiService("turn detection is not configured".into()))?;
    if request.audio_base64.len() > MAX_WINDOW_BYTES.div_ceil(3) * 4 {
        return Err(AppError::Validation(
            "turn detection audio exceeds the 30 second limit".into(),
        ));
    }
    let audio = PcmWindow::new(
        base64_decode(&request.audio_base64)?,
        request.sample_rate_hz,
        request.channels,
    )
    .map_err(|error| AppError::Validation(error.to_string()))?;
    if audio.duration_ms() < 100 {
        return Err(AppError::Validation(
            "Easy-Turn requires at least 100 ms of audio".into(),
        ));
    }
    let observation = detector
        .detect(
            DetectionId {
                request_id: request.request_id,
                generation_epoch: request.generation_epoch,
            },
            &audio,
            &state.cancel_token,
        )
        .await
        .map_err(|error| match error {
            DetectionError::Busy => AppError::RateLimited,
            other => AppError::AiService(other.to_string()),
        })?;
    Ok(Json(observation.into()))
}

/// STT endpoint: raw audio body → text transcription.
///
/// Standalone transcribe — useful for channels that capture audio locally
/// and only need the text back.
async fn transcribe(
    State(state): State<AppState>,
    _auth: AuthUser,
    axum::extract::Query(params): axum::extract::Query<TranscribeRequest>,
    body: axum::body::Bytes,
) -> Result<Json<TranscribeResponse>> {
    if body.is_empty() {
        return Err(AppError::Validation("empty audio body".into()));
    }

    if !state.modules.stt.enabled() {
        return Err(AppError::AiService("speech recognition is disabled".into()));
    }
    let transcription = state
        .modules
        .stt
        .transcribe_result(&body, params.encoding)
        .await
        .map_err(|e| AppError::AiService(format!("STT failed: {e}")))?;

    Ok(Json(transcription.into()))
}

/// TTS endpoint: text → synthesized audio bytes.
async fn synthesize(
    State(state): State<AppState>,
    _auth: AuthUser,
    Json(req): Json<SynthesizeRequest>,
) -> Result<axum::body::Bytes> {
    if req.text.trim().is_empty() {
        return Err(AppError::Validation("text is required".into()));
    }

    if !state.modules.tts.enabled() {
        return Err(AppError::AiService("speech synthesis is disabled".into()));
    }
    let audio = state
        .modules
        .tts
        .synthesize(
            &req.text,
            crate::modules::delivery::audio::ResponseAudioBudget::for_standalone_request(
                uuid::Uuid::new_v4(),
            )
            .map_err(|e| AppError::AiService(e.to_string()))?,
        )
        .await
        .map_err(|e| AppError::AiService(format!("TTS failed: {e}")))?;

    Ok(audio.into_bytes())
}

/// Provider-neutral STT/TTS ability declaration.
async fn capabilities(
    State(state): State<AppState>,
    _auth: AuthUser,
) -> Result<Json<VoiceCapabilitiesResponse>> {
    let stt = state.modules.stt.stt_capabilities().await;
    let tts = state.modules.tts.tts_capabilities().await;
    Ok(Json(VoiceCapabilitiesResponse { stt, tts }))
}

// ========== Routes ==========

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/voice/capabilities", get(capabilities))
        .route("/voice/transcribe", post(transcribe))
        .route("/voice/turn-detection", post(detect_turn))
        .route("/voice/synthesize", post(synthesize))
}

fn base64_decode(input: &str) -> Result<Vec<u8>> {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD
        .decode(input)
        .map_err(|e| AppError::Validation(format!("invalid base64 audio: {e}")))
}
