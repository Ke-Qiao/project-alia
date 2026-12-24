//! TTS adapters for text-to-speech synthesis.
//!
//! Available implementations:
//! - `GptSovitsTts`: GPT-SoVITS server for high-quality voice synthesis

#[cfg(feature = "tts-sovits")]
pub mod gpt_sovits;

#[cfg(feature = "tts-sovits")]
mod http_body;

#[cfg(feature = "tts-sovits")]
pub use gpt_sovits::GptSovitsTts;

use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle};
use crate::providers::adapter::TtsAdapter;
use async_trait::async_trait;

pub struct DisabledTts;

#[async_trait]
impl ModuleLifecycle for DisabledTts {
    fn name(&self) -> &'static str {
        "disabled_tts"
    }
    async fn health_check(&self) -> ModuleHealth {
        ModuleHealth::Degraded("deployment.tts disabled".into())
    }
}

use crate::modules::delivery::audio::{EncodedAudio, ResponseAudioBudget};
use crate::providers::adapter::{TtsAudioStream, TtsRequest};

#[async_trait]
impl TtsAdapter for DisabledTts {
    fn enabled(&self) -> bool {
        false
    }
    async fn synthesize_request(
        &self,
        _: &TtsRequest,
        _: ResponseAudioBudget,
    ) -> anyhow::Result<EncodedAudio> {
        anyhow::bail!("deployment.tts disabled")
    }
    async fn synthesize_stream_request(
        &self,
        _: &TtsRequest,
        _: ResponseAudioBudget,
    ) -> anyhow::Result<TtsAudioStream> {
        anyhow::bail!("deployment.tts disabled")
    }
}
