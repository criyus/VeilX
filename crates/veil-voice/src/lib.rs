//! Isolated voice capture, Silero VAD v5, openWakeWord, 3D-Speaker CAM++, WAV encoding,
//! cloud STT, and full voice FSM crate for VeilX.
//!
//! Design invariants:
//! - `#![forbid(unsafe_code)]` across the entire crate.
//! - Real-time audio callback thread performs zero allocations, zero locks, zero I/O, zero logging.
//! - `VoiceEngine::stop()` (and `Drop`) deterministically drops `cpal::Stream` (0% idle CPU).
//! - All ONNX Runtime sessions are locked to `intra_threads = 1` and `inter_threads = 1`.

#![forbid(unsafe_code)]

pub mod capture;
pub mod pack;
pub mod speaker;
pub mod state;
pub mod stt;
pub mod vad;
pub mod wakeword;
pub mod wav;

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc as std_mpsc, Arc};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use thiserror::Error;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::watch;

use crate::capture::{AudioCapture, CaptureInfo, TARGET_SAMPLE_RATE};
use crate::speaker::{SpeakerVerifier, VoiceProfile};
use crate::state::{
    VoiceFsm, VoiceFsmConfig, VoiceState, FSM_DEFAULT_FOLLOW_UP_TIMEOUT_MS,
    FSM_DEFAULT_MANUAL_TIMEOUT_MS,
};
use crate::stt::{
    CloudSttConfig, CloudSttProvider, LocalWhisperManager, LocalWhisperStt, SttProvider,
};
use crate::vad::{SileroVad, VAD_WINDOW_SAMPLES};
use crate::wakeword::{WakeWordConfig, WakeWordEngine};

/// Default Silero VAD speech probability threshold (`0.5`).
pub const DEFAULT_VAD_THRESHOLD: f32 = 0.5;

/// Default trailing silence duration before closing an utterance (600 ms).
pub const DEFAULT_SPEECH_END_SILENCE_MS: u32 = 600;

/// Default hard cap on a single continuous utterance (30 seconds).
pub const DEFAULT_MAX_UTTERANCE_MS: u32 = 30_000;

/// Pre-roll audio kept before VAD speech onset so the first syllable is preserved (~320 ms).
const PRE_ROLL_FRAMES: usize = 10;

/// Duration represented by one 512-sample frame at 16 kHz (32 ms).
const FRAME_DURATION_MS: u32 = 32;

/// Maximum number of retries when reopening the default input device after a device change.
const STREAM_RECOVERY_MAX_ATTEMPTS: usize = 3;

/// Delay between capture stream recovery attempts (500 ms).
const STREAM_RECOVERY_DELAY: Duration = Duration::from_millis(500);

/// Errors produced by the `veil-voice` pipeline.
#[derive(Debug, Error)]
pub enum VoiceError {
    #[error("no default audio input device found")]
    NoInputDevice,

    #[error("audio stream error: {0}")]
    AudioStream(String),

    #[error("resampler error: {0}")]
    Resampler(String),

    #[error("ONNX model file not found: {0}")]
    ModelNotFound(PathBuf),

    #[error("invalid Silero VAD model: {0}")]
    InvalidVadModel(String),

    #[error("VAD inference error: {0}")]
    VadInference(String),

    #[error("invalid openWakeWord model: {0}")]
    InvalidWakeWordModel(String),

    #[error("openWakeWord inference error: {0}")]
    WakeWordInference(String),

    #[error("invalid 3D-Speaker CAM++ model: {0}")]
    InvalidSpeakerModel(String),

    #[error("speaker verification error: {0}")]
    SpeakerVerification(String),

    #[error("voice profile mismatch: {0}")]
    ProfileMismatch(String),

    #[error("voice profile I/O error: {0}")]
    ProfileIo(String),

    #[error("audio too short: got {got_samples} samples, need at least {min_samples} samples")]
    AudioTooShort {
        got_samples: usize,
        min_samples: usize,
    },

    #[error("WAV encoding error: {0}")]
    WavEncoding(String),

    #[error("STT API key is missing")]
    MissingApiKey,

    #[error("local Whisper model or server binary is not installed")]
    LocalWhisperNotInstalled,

    #[error("download cancelled by user")]
    DownloadCancelled,

    #[error("local Whisper server error: {0}")]
    LocalWhisperServer(String),

    #[error("invalid voice configuration: {0}")]
    InvalidConfig(String),

    #[error("audio buffer is empty")]
    EmptyAudio,

    #[error("HTTP request error: {0}")]
    Http(String),

    #[error("STT API returned HTTP {status}: {message}")]
    ApiError { status: u16, message: String },

    #[error("voice engine is already running")]
    AlreadyRunning,
}

/// Configuration for [`VoiceEngine`].
#[derive(Debug, Clone)]
pub struct VoiceConfig {
    /// Filesystem path to the external `silero_vad.onnx` (v5) model file.
    pub vad_model_path: PathBuf,
    /// Probability threshold in `0.0..=1.0` above which audio is classified as speech.
    pub vad_threshold: f32,
    /// Trailing silence duration (ms) required to finalize a spoken utterance (VAD-only mode).
    pub speech_end_silence_ms: u32,
    /// Maximum length (ms) of a single spoken utterance before auto-finalizing (VAD-only mode).
    pub max_utterance_ms: u32,
    /// Optional 3-stage openWakeWord configuration. When set, runs the full Phase 2 [`VoiceFsm`].
    pub wakeword: Option<WakeWordConfig>,
    /// Optional 3D-Speaker CAM++ ONNX model path (used together with `voice_profile`).
    pub speaker_model_path: Option<PathBuf>,
    /// Optional enrolled [`VoiceProfile`] to enforce speaker verification before STT.
    pub voice_profile: Option<VoiceProfile>,
    /// FSM tuning parameters used when `wakeword` mode is active.
    pub fsm: VoiceFsmConfig,
    /// Cloud STT backend configuration (API key is redacted in `Debug`).
    pub stt: CloudSttConfig,
    /// Optional on-device CPU-only Whisper server manager. When `Some`, local Whisper STT is used
    /// instead of [`Self::stt`] and no cloud API key is required.
    pub local_whisper: Option<Arc<LocalWhisperManager>>,
}

impl Default for VoiceConfig {
    fn default() -> Self {
        Self {
            vad_model_path: PathBuf::new(),
            vad_threshold: DEFAULT_VAD_THRESHOLD,
            speech_end_silence_ms: DEFAULT_SPEECH_END_SILENCE_MS,
            max_utterance_ms: DEFAULT_MAX_UTTERANCE_MS,
            wakeword: None,
            speaker_model_path: None,
            voice_profile: None,
            fsm: VoiceFsmConfig::default(),
            stt: CloudSttConfig::default(),
            local_whisper: None,
        }
    }
}

/// Lifecycle and transcription events emitted by [`VoiceEngine`] and [`VoiceFsm`].
#[derive(Debug, Clone, PartialEq)]
pub enum VoiceEvent {
    /// Human speech onset detected.
    SpeechStarted,
    /// Speech segment ended; verification or transcription is starting.
    SpeechEnded,
    /// Wake word fired, but no command speech started within `initial_speech_timeout_ms`.
    CommandTimeout,
    /// openWakeWord trigger exceeded the configured threshold.
    WakeWordDetected { score: f32 },
    /// Enrolled speaker voiceprint accepted the command audio.
    SpeakerAccepted {
        score: f32,
        threshold: f32,
        verify_ms: u64,
        raw_secs: f32,
        trimmed_secs: f32,
    },
    /// Enrolled speaker voiceprint rejected the command audio; STT was skipped.
    SpeakerRejected {
        score: f32,
        threshold: f32,
        verify_ms: u64,
        raw_secs: f32,
        trimmed_secs: f32,
    },
    /// Cloud STT returned a transcript for the completed utterance.
    TranscriptReady(String),
    /// FSM transitioned to a new [`VoiceState`].
    StateChanged(VoiceState),
    /// Non-fatal runtime error encountered by the voice pipeline.
    Error(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum VoiceEngineCommand {
    TriggerFollowUpListen { initial_timeout_ms: u32 },
    TriggerManualListen { initial_timeout_ms: u32 },
    CancelActiveSession,
}

struct ActiveWorker {
    capture_info: CaptureInfo,
    stop_flag: Arc<AtomicBool>,
    cmd_tx: Option<std_mpsc::Sender<VoiceEngineCommand>>,
    cancel_tx: Option<watch::Sender<u64>>,
    handle: JoinHandle<()>,
}

/// High-level voice capture + Silero VAD v5 (+ optional openWakeWord & CAM++) + cloud STT engine.
///
/// Microphone capture is strictly inactive until [`VoiceEngine::start`] is called,
/// and calling [`VoiceEngine::stop`] (or dropping the engine) completely drops the
/// underlying `cpal::Stream` for 0% idle CPU usage.
pub struct VoiceEngine {
    config: VoiceConfig,
    worker: Option<ActiveWorker>,
}

impl VoiceEngine {
    /// Creates a new stopped [`VoiceEngine`]. Does not open the microphone or load ONNX yet.
    #[must_use]
    pub fn new(config: VoiceConfig) -> Self {
        Self {
            config,
            worker: None,
        }
    }

    /// Returns `true` if microphone capture and voice processing are currently active.
    #[must_use]
    pub fn is_running(&self) -> bool {
        self.worker.is_some()
    }

    /// Returns the active configuration.
    #[must_use]
    pub fn config(&self) -> &VoiceConfig {
        &self.config
    }

    /// Returns metadata for the active microphone capture device, if the engine is running.
    #[must_use]
    pub fn capture_info(&self) -> Option<&CaptureInfo> {
        self.worker.as_ref().map(|w| &w.capture_info)
    }

    /// Starts microphone capture and voice processing.
    ///
    /// - If `config.wakeword` is `Some(_)`, runs the full Phase 2 [`VoiceFsm`] (VAD-gated
    ///   wakeword -> command recording -> optional CAM++ speaker verification -> STT -> cooldown).
    /// - Otherwise, runs Phase 1 continuous VAD-segmented transcription.
    pub fn start(&mut self, event_tx: UnboundedSender<VoiceEvent>) -> Result<(), VoiceError> {
        if self.worker.is_some() {
            return Err(VoiceError::AlreadyRunning);
        }

        // Validate models and audio input synchronously before spawning.
        let vad = SileroVad::new(&self.config.vad_model_path)?;

        if let Some(ww_cfg) = self.config.wakeword.as_ref() {
            let stt = if let Some(local_mgr) = self.config.local_whisper.as_ref() {
                EngineStt::Local(LocalWhisperStt::new(Arc::clone(local_mgr)))
            } else if self.config.stt.api_key.trim().is_empty() {
                EngineStt::Cloud(None)
            } else {
                EngineStt::Cloud(Some(CloudSttProvider::new(self.config.stt.clone())?))
            };
            let wakeword = WakeWordEngine::new(ww_cfg)?;
            let speaker = match (
                self.config.speaker_model_path.as_ref(),
                self.config.voice_profile.as_ref(),
            ) {
                (Some(model_path), Some(profile)) => {
                    let verifier = SpeakerVerifier::new(model_path)?;
                    profile.validate(verifier.model_id(), speaker::CAMPLUS_EMBEDDING_DIM)?;
                    Some((verifier, profile.clone()))
                }
                (None, None) => None,
                _ => {
                    return Err(VoiceError::InvalidConfig(
                        "speaker_model_path and voice_profile must either both be set or both be None"
                            .to_owned(),
                    ));
                }
            };

            let capture = AudioCapture::start_default()?;
            let capture_info = capture.info().clone();
            let fsm_cfg = self.config.fsm;
            let stop_flag = Arc::new(AtomicBool::new(false));
            let stop_clone = Arc::clone(&stop_flag);
            let (cmd_tx, cmd_rx) = std_mpsc::channel::<VoiceEngineCommand>();
            let (cancel_tx, cancel_rx) = watch::channel(0u64);

            let handle = thread::Builder::new()
                .name("veil-voice-fsm".to_owned())
                .spawn(move || {
                    run_fsm_worker(
                        capture,
                        vad,
                        wakeword,
                        speaker,
                        stt,
                        fsm_cfg,
                        event_tx,
                        stop_clone,
                        cmd_rx,
                        cancel_rx,
                    );
                })
                .map_err(|e| {
                    VoiceError::AudioStream(format!("failed to spawn voice FSM worker: {e}"))
                })?;

            self.worker = Some(ActiveWorker {
                capture_info,
                stop_flag,
                cmd_tx: Some(cmd_tx),
                cancel_tx: Some(cancel_tx),
                handle,
            });
            return Ok(());
        }

        let stt = CloudSttProvider::new(self.config.stt.clone())?;

        let threshold = if self.config.vad_threshold.is_finite() {
            self.config.vad_threshold.clamp(0.05, 0.99)
        } else {
            DEFAULT_VAD_THRESHOLD
        };
        let end_silence_frames = self
            .config
            .speech_end_silence_ms
            .max(FRAME_DURATION_MS)
            .div_ceil(FRAME_DURATION_MS) as usize;
        let max_utterance_samples = (u64::from(self.config.max_utterance_ms.max(1000))
            * u64::from(TARGET_SAMPLE_RATE)
            / 1000) as usize;

        let capture = AudioCapture::start_default()?;
        let capture_info = capture.info().clone();
        let rt_handle = tokio::runtime::Handle::try_current().ok();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);

        let handle = thread::Builder::new()
            .name("veil-voice-worker".to_owned())
            .spawn(move || {
                run_vad_only_worker(
                    capture,
                    vad,
                    stt,
                    event_tx,
                    stop_clone,
                    rt_handle,
                    threshold,
                    end_silence_frames,
                    max_utterance_samples,
                );
            })
            .map_err(|e| VoiceError::AudioStream(format!("failed to spawn voice worker: {e}")))?;

        self.worker = Some(ActiveWorker {
            capture_info,
            stop_flag,
            cmd_tx: None,
            cancel_tx: None,
            handle,
        });
        Ok(())
    }

    /// One-shot command that skips wake-word detection and starts direct follow-up command
    /// capture (VAD + optional CAM++ + STT) with a 7-second speech-onset timeout.
    #[must_use]
    pub fn trigger_follow_up_listen(&self) -> bool {
        self.trigger_follow_up_listen_with_timeout(FSM_DEFAULT_FOLLOW_UP_TIMEOUT_MS)
    }

    /// One-shot command that skips wake-word detection and starts direct follow-up command
    /// capture with a custom `initial_timeout_ms` speech-onset timeout.
    #[must_use]
    pub fn trigger_follow_up_listen_with_timeout(&self, initial_timeout_ms: u32) -> bool {
        let Some(worker) = self.worker.as_ref() else {
            return false;
        };
        let Some(cmd_tx) = worker.cmd_tx.as_ref() else {
            return false;
        };
        cmd_tx
            .send(VoiceEngineCommand::TriggerFollowUpListen { initial_timeout_ms })
            .is_ok()
    }

    /// One-shot command that skips wake-word detection AND bypasses CAM++ speaker verification
    /// for a single turn triggered explicitly by a physical shortcut (`Alt+Shift+V` / Copilot key).
    #[must_use]
    pub fn trigger_manual_listen(&self) -> bool {
        let Some(worker) = self.worker.as_ref() else {
            return false;
        };
        let Some(cmd_tx) = worker.cmd_tx.as_ref() else {
            return false;
        };
        cmd_tx
            .send(VoiceEngineCommand::TriggerManualListen {
                initial_timeout_ms: FSM_DEFAULT_MANUAL_TIMEOUT_MS,
            })
            .is_ok()
    }

    /// Immediately aborts any in-flight command recording, follow-up listen, or STT call
    /// and returns the voice FSM cleanly to passive wake-word listening.
    #[must_use]
    pub fn cancel_active_session(&self) -> bool {
        let Some(worker) = self.worker.as_ref() else {
            return false;
        };
        let mut sent = false;
        if let Some(cmd_tx) = worker.cmd_tx.as_ref() {
            sent = cmd_tx
                .send(VoiceEngineCommand::CancelActiveSession)
                .is_ok();
        }
        if let Some(cancel_tx) = worker.cancel_tx.as_ref() {
            let next = cancel_tx.borrow().wrapping_add(1);
            let _ = cancel_tx.send(next);
            sent = true;
        }
        sent
    }

    /// Stops microphone capture and joins the worker thread, ensuring `cpal::Stream` is
    /// completely dropped (0% idle CPU).
    pub fn stop(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.stop_flag.store(true, Ordering::SeqCst);
            if let Some(cancel_tx) = worker.cancel_tx.as_ref() {
                let next = cancel_tx.borrow().wrapping_add(1);
                let _ = cancel_tx.send(next);
            }
            let _ = worker.handle.join();
        }
    }
}

impl Drop for VoiceEngine {
    fn drop(&mut self) {
        self.stop();
    }
}

enum EngineStt {
    Cloud(Option<CloudSttProvider>),
    Local(LocalWhisperStt),
}

impl SttProvider for EngineStt {
    async fn transcribe(&self, pcm_16k: &[f32]) -> Result<String, VoiceError> {
        match self {
            Self::Cloud(Some(provider)) => provider.transcribe(pcm_16k).await,
            Self::Cloud(None) => Err(VoiceError::MissingApiKey),
            Self::Local(provider) => provider.transcribe(pcm_16k).await,
        }
    }
}

/// Attempts to reopen the default input device after a recoverable stream invalidation
/// (e.g. Bluetooth headset connect/disconnect). Returns `Ok(())` when recovered or stopped
/// early, or `Err(message)` if all retry attempts fail.
fn try_recover_capture(
    capture: &mut AudioCapture,
    stop_flag: &AtomicBool,
    reason: &str,
) -> Result<(), String> {
    capture.stop();
    let mut last_err = String::new();

    for attempt in 1..=STREAM_RECOVERY_MAX_ATTEMPTS {
        tracing::warn!(
            "audio stream invalidated ({reason}); attempting recovery {attempt}/{STREAM_RECOVERY_MAX_ATTEMPTS} in {} ms",
            STREAM_RECOVERY_DELAY.as_millis()
        );

        let mut waited = Duration::ZERO;
        while waited < STREAM_RECOVERY_DELAY {
            if stop_flag.load(Ordering::Relaxed) {
                return Ok(());
            }
            let step = Duration::from_millis(50).min(STREAM_RECOVERY_DELAY - waited);
            thread::sleep(step);
            waited += step;
        }

        if stop_flag.load(Ordering::Relaxed) {
            return Ok(());
        }

        match AudioCapture::start_default() {
            Ok(new_capture) => {
                let info = new_capture.info();
                tracing::info!(
                    "audio stream recovered on '{}' ({} Hz, {} ch) at attempt {attempt}/{STREAM_RECOVERY_MAX_ATTEMPTS}",
                    info.device_name,
                    info.native_sample_rate,
                    info.native_channels
                );
                *capture = new_capture;
                return Ok(());
            }
            Err(err) => {
                last_err = err.to_string();
                tracing::warn!(
                    "audio stream recovery attempt {attempt}/{STREAM_RECOVERY_MAX_ATTEMPTS} failed: {last_err}"
                );
            }
        }
    }

    Err(format!(
        "audio input stream recovery failed after {STREAM_RECOVERY_MAX_ATTEMPTS} attempts ({reason}): {last_err}"
    ))
}

#[allow(clippy::too_many_arguments)]
fn run_fsm_worker(
    mut capture: AudioCapture,
    vad: SileroVad,
    wakeword: WakeWordEngine,
    speaker: Option<(SpeakerVerifier, VoiceProfile)>,
    stt: EngineStt,
    fsm_cfg: VoiceFsmConfig,
    event_tx: UnboundedSender<VoiceEvent>,
    stop_flag: Arc<AtomicBool>,
    cmd_rx: std_mpsc::Receiver<VoiceEngineCommand>,
    mut cancel_rx: watch::Receiver<u64>,
) {
    let rt = match tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(err) => {
            let _ = event_tx.send(VoiceEvent::Error(format!(
                "failed to build voice FSM runtime: {err}"
            )));
            capture.stop();
            return;
        }
    };

    let mut fsm = VoiceFsm::new(fsm_cfg, vad, wakeword, speaker, stt);
    for ev in fsm.enable() {
        let _ = event_tx.send(ev);
    }

    let mut pcm_scratch: Vec<f32> = Vec::with_capacity(VAD_WINDOW_SAMPLES * 8);

    while !stop_flag.load(Ordering::Relaxed) {
        // Mark any prior cancel generation as observed before processing control commands.
        let _ = cancel_rx.borrow_and_update();
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                VoiceEngineCommand::TriggerFollowUpListen { initial_timeout_ms } => {
                    let _ = fsm.trigger_follow_up_listen(initial_timeout_ms, |ev| {
                        let _ = event_tx.send(ev);
                    });
                }
                VoiceEngineCommand::TriggerManualListen { initial_timeout_ms } => {
                    let _ = fsm.trigger_manual_listen(initial_timeout_ms, |ev| {
                        let _ = event_tx.send(ev);
                    });
                }
                VoiceEngineCommand::CancelActiveSession => {
                    fsm.cancel_to_listening(|ev| {
                        let _ = event_tx.send(ev);
                    });
                }
            }
        }

        let mut fatal_stream_err = false;
        let mut recoverable_reason: Option<String> = None;
        while let Some(err) = capture.pop_stream_error() {
            if AudioCapture::is_recoverable_stream_error(&err) {
                recoverable_reason = Some(format!("[{:?}]: {err}", err.kind()));
            } else if AudioCapture::is_fatal_stream_error(&err) {
                let detail = format!("audio input stream error [{:?}]: {err} ({err:?})", err.kind());
                tracing::error!("{detail}");
                let _ = event_tx.send(VoiceEvent::Error(detail));
                fatal_stream_err = true;
            } else {
                tracing::debug!(
                    "non-fatal audio stream notice [{:?}]: {err} ({err:?})",
                    err.kind()
                );
            }
        }
        if fatal_stream_err {
            break;
        }
        if let Some(reason) = recoverable_reason {
            match try_recover_capture(&mut capture, &stop_flag, &reason) {
                Ok(()) => {
                    pcm_scratch.clear();
                    continue;
                }
                Err(msg) => {
                    tracing::error!("{msg}");
                    let _ = event_tx.send(VoiceEvent::Error(msg));
                    break;
                }
            }
        }

        pcm_scratch.clear();
        if let Err(err) = capture.drain_16k(&mut pcm_scratch) {
            let _ = event_tx.send(VoiceEvent::Error(err.to_string()));
            break;
        }

        if !pcm_scratch.is_empty() {
            let cancelled = rt.block_on(async {
                tokio::select! {
                    biased;
                    changed = cancel_rx.changed() => changed.is_ok(),
                    () = fsm.feed_audio_into(&pcm_scratch, |ev| {
                        let _ = event_tx.send(ev);
                    }) => false,
                }
            });
            if cancelled {
                fsm.cancel_to_listening(|ev| {
                    let _ = event_tx.send(ev);
                });
                pcm_scratch.clear();
            }
        }

        thread::sleep(Duration::from_millis(10));
    }

    for ev in fsm.disable() {
        let _ = event_tx.send(ev);
    }

    // Explicitly close and drop cpal::Stream before exiting.
    capture.stop();
    drop(capture);
}

#[allow(clippy::too_many_arguments)]
fn run_vad_only_worker(
    mut capture: AudioCapture,
    mut vad: SileroVad,
    stt: CloudSttProvider,
    event_tx: UnboundedSender<VoiceEvent>,
    stop_flag: Arc<AtomicBool>,
    rt_handle: Option<tokio::runtime::Handle>,
    threshold: f32,
    end_silence_frames: usize,
    max_utterance_samples: usize,
) {
    let mut pcm_16k_queue: Vec<f32> = Vec::with_capacity(VAD_WINDOW_SAMPLES * 8);
    let mut pre_roll: VecDeque<[f32; VAD_WINDOW_SAMPLES]> =
        VecDeque::with_capacity(PRE_ROLL_FRAMES + 1);
    let mut utterance: Vec<f32> = Vec::new();
    let mut in_speech = false;
    let mut silence_frames = 0usize;

    let fallback_rt = if rt_handle.is_none() {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
    } else {
        None
    };

    while !stop_flag.load(Ordering::Relaxed) {
        let mut fatal_stream_err = false;
        let mut recoverable_reason: Option<String> = None;
        while let Some(err) = capture.pop_stream_error() {
            if AudioCapture::is_recoverable_stream_error(&err) {
                recoverable_reason = Some(format!("[{:?}]: {err}", err.kind()));
            } else if AudioCapture::is_fatal_stream_error(&err) {
                let detail = format!("audio input stream error [{:?}]: {err} ({err:?})", err.kind());
                tracing::error!("{detail}");
                let _ = event_tx.send(VoiceEvent::Error(detail));
                fatal_stream_err = true;
            } else {
                tracing::debug!(
                    "non-fatal audio stream notice [{:?}]: {err} ({err:?})",
                    err.kind()
                );
            }
        }
        if fatal_stream_err {
            break;
        }
        if let Some(reason) = recoverable_reason {
            match try_recover_capture(&mut capture, &stop_flag, &reason) {
                Ok(()) => {
                    pcm_16k_queue.clear();
                    continue;
                }
                Err(msg) => {
                    tracing::error!("{msg}");
                    let _ = event_tx.send(VoiceEvent::Error(msg));
                    break;
                }
            }
        }

        if let Err(err) = capture.drain_16k(&mut pcm_16k_queue) {
            let _ = event_tx.send(VoiceEvent::Error(err.to_string()));
            break;
        }

        let mut offset = 0usize;
        while pcm_16k_queue.len().saturating_sub(offset) >= VAD_WINDOW_SAMPLES {
            let frame_slice = &pcm_16k_queue[offset..offset + VAD_WINDOW_SAMPLES];
            offset += VAD_WINDOW_SAMPLES;

            let prob = match vad.process_chunk(frame_slice) {
                Ok(p) => p,
                Err(err) => {
                    let _ = event_tx.send(VoiceEvent::Error(err.to_string()));
                    continue;
                }
            };

            if !in_speech {
                if prob >= threshold {
                    in_speech = true;
                    silence_frames = 0;
                    utterance.clear();
                    for prev in pre_roll.drain(..) {
                        utterance.extend_from_slice(&prev);
                    }
                    utterance.extend_from_slice(frame_slice);
                    let _ = event_tx.send(VoiceEvent::SpeechStarted);
                } else {
                    let mut frame_arr = [0.0f32; VAD_WINDOW_SAMPLES];
                    frame_arr.copy_from_slice(frame_slice);
                    if pre_roll.len() >= PRE_ROLL_FRAMES {
                        pre_roll.pop_front();
                    }
                    pre_roll.push_back(frame_arr);
                }
            } else {
                utterance.extend_from_slice(frame_slice);
                if prob >= threshold {
                    silence_frames = 0;
                } else {
                    silence_frames += 1;
                }

                let reached_silence = silence_frames >= end_silence_frames;
                let reached_cap = utterance.len() >= max_utterance_samples;

                if reached_silence || reached_cap {
                    in_speech = false;
                    silence_frames = 0;
                    vad.reset();
                    let _ = event_tx.send(VoiceEvent::SpeechEnded);

                    let completed = std::mem::take(&mut utterance);
                    dispatch_transcription(&stt, completed, &event_tx, &rt_handle, &fallback_rt);
                }
            }
        }

        if offset > 0 {
            pcm_16k_queue.drain(..offset);
        }

        thread::sleep(Duration::from_millis(10));
    }

    // Explicitly close and drop cpal::Stream before the worker exits.
    capture.stop();
    drop(capture);
}

fn dispatch_transcription(
    stt: &CloudSttProvider,
    pcm_16k: Vec<f32>,
    event_tx: &UnboundedSender<VoiceEvent>,
    rt_handle: &Option<tokio::runtime::Handle>,
    fallback_rt: &Option<tokio::runtime::Runtime>,
) {
    if pcm_16k.is_empty() {
        return;
    }

    if let Some(handle) = rt_handle {
        let provider = stt.clone();
        let tx = event_tx.clone();
        handle.spawn(async move {
            match provider.transcribe(&pcm_16k).await {
                Ok(text) => {
                    let _ = tx.send(VoiceEvent::TranscriptReady(text));
                }
                Err(err) => {
                    let _ = tx.send(VoiceEvent::Error(err.to_string()));
                }
            }
        });
    } else if let Some(rt) = fallback_rt {
        match rt.block_on(stt.transcribe(&pcm_16k)) {
            Ok(text) => {
                let _ = event_tx.send(VoiceEvent::TranscriptReady(text));
            }
            Err(err) => {
                let _ = event_tx.send(VoiceEvent::Error(err.to_string()));
            }
        }
    } else {
        let _ = event_tx.send(VoiceEvent::Error(
            "failed to initialize async runtime for STT transcription".to_owned(),
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_wakeword_threshold_is_0_70() {
        let cfg = VoiceConfig::default();
        assert!((cfg.fsm.wakeword_threshold - 0.70).abs() < 1e-6);
    }
}
