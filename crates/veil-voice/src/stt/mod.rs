//! Speech-to-Text (STT) provider abstraction and cloud OpenAI/Groq implementation.

pub mod cloud;

use std::future::Future;

use crate::VoiceError;

pub use cloud::{
    CloudSttConfig, CloudSttProvider, DEFAULT_GROQ_BASE_URL, DEFAULT_STT_LANGUAGE,
    DEFAULT_STT_MODEL, DEFAULT_VEILX_PROMPT,
};

/// Asynchronous speech-to-text transcription backend.
pub trait SttProvider: Send + Sync {
    /// Transcribes a 16 kHz mono `f32` PCM buffer into UTF-8 text.
    fn transcribe(
        &self,
        pcm_16k: &[f32],
    ) -> impl Future<Output = Result<String, VoiceError>> + Send;
}
