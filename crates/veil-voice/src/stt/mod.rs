//! Speech-to-Text (STT) provider abstraction, cloud OpenAI/Groq client, and offline
//! CPU-only local `whisper-server.exe` manager & client.

pub mod cloud;
pub mod local_whisper;

use std::future::Future;

use crate::VoiceError;

pub use cloud::{
    CloudSttConfig, CloudSttProvider, DEFAULT_GROQ_BASE_URL, DEFAULT_STT_LANGUAGE,
    DEFAULT_STT_MODEL, DEFAULT_VEILX_PROMPT,
};
pub use local_whisper::{
    clean_local_whisper_transcript, default_stt_models_dir, download_local_whisper_assets,
    is_local_whisper_ready, is_whisper_server_installed, recommended_whisper_threads,
    remove_local_whisper_files, ChildJobBinder, LocalWhisperDownloadProgress, LocalWhisperManager,
    LocalWhisperManagerConfig, LocalWhisperModelSpec, LocalWhisperStt, WHISPER_CORE_DLLS,
    WHISPER_SERVER_EXE_NAME, WHISPER_SERVER_ZIP_BYTES, WHISPER_SERVER_ZIP_SHA256,
    WHISPER_SERVER_ZIP_URL,
};

/// Asynchronous speech-to-text transcription backend.
pub trait SttProvider: Send + Sync {
    /// Transcribes a 16 kHz mono `f32` PCM buffer into UTF-8 text.
    fn transcribe(
        &self,
        pcm_16k: &[f32],
    ) -> impl Future<Output = Result<String, VoiceError>> + Send;
}
