//! STT adapters for speech-to-text transcription.
//!
//! Available implementations:
//! - `WhisperCppStt`: whisper.cpp server for local transcription

#[cfg(feature = "stt-whisper")]
pub mod whisper;

#[cfg(feature = "stt-whisper")]
pub use whisper::WhisperCppStt;

use crate::modules::platform::lifecycle::{ModuleHealth, ModuleLifecycle};
use crate::providers::adapter::SttAdapter;
use async_trait::async_trait;

pub struct DisabledStt;

#[async_trait]
impl ModuleLifecycle for DisabledStt {
    fn name(&self) -> &'static str {
        "disabled_stt"
    }
    async fn health_check(&self) -> ModuleHealth {
        ModuleHealth::Degraded("deployment.stt disabled".into())
    }
}

use crate::providers::adapter::{AudioEncoding, TranscribeChunk, TranscriptionResult};
use futures::Stream;
use std::pin::Pin;

#[async_trait]
impl SttAdapter for DisabledStt {
    fn enabled(&self) -> bool {
        false
    }
    async fn transcribe_result(
        &self,
        _: &[u8],
        _: AudioEncoding,
    ) -> anyhow::Result<TranscriptionResult> {
        anyhow::bail!("deployment.stt disabled")
    }

    async fn transcribe_stream(
        &self,
        _: Pin<Box<dyn Stream<Item = Vec<u8>> + Send>>,
        _: AudioEncoding,
    ) -> anyhow::Result<Pin<Box<dyn Stream<Item = anyhow::Result<TranscribeChunk>> + Send>>> {
        anyhow::bail!("deployment.stt disabled")
    }
}
