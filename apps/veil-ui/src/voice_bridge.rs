//! Thin UI bridge owning the optional [`VoiceEngine`], Voice Pack status checks, and
//! 4-step speaker voiceprint enrollment recording inside `apps/veil-ui`.
//!
//! Strict zero-idle-load contract:
//! - When `config.voice.enabled == false`, `VoiceEngine` is NEVER started.
//! - Calling [`VoiceController::stop`] or disabling voice immediately drops `VoiceEngine`
//!   (and its underlying `cpal::Stream`), bringing CPU usage to 0% and closing the mic.

use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::mpsc;
use tracing::{info, warn};
use veil_core::VoiceSettingsConfig;
use veil_voice::capture::{AudioCapture, TARGET_SAMPLE_RATE};
use veil_voice::pack::{
    check_voice_pack_status, default_voice_models_dir, enroll_voiceprint_from_recordings,
    voiceprint_path, VoicePackStatus, ENROLLMENT_PROMPTS_TR,
};
use veil_voice::speaker::{VoiceProfile, CAMPLUS_EMBEDDING_DIM, DEFAULT_CAMPLUS_MODEL_ID};
use veil_voice::state::VoiceFsmConfig;
use veil_voice::stt::CloudSttConfig;
use veil_voice::wakeword::WakeWordConfig;
use veil_voice::{VoiceConfig, VoiceEngine, VoiceEvent};
use veil_win32::{has_voice_stt_api_key, load_voice_stt_api_key};

use crate::tray::TrayUiMessage;

/// Total number of recorded sentences required for speaker voiceprint enrollment.
pub const VOICE_ENROLL_STEPS: usize = ENROLLMENT_PROMPTS_TR.len();

/// Owns the optional runtime [`VoiceEngine`] and transient enrollment recorder.
pub struct VoiceController {
    engine: Option<VoiceEngine>,
    forward_task: Option<tokio::task::JoinHandle<()>>,
    models_dir: PathBuf,
    enroll_active: bool,
    enroll_step: usize,
    enroll_recording: bool,
    enroll_recordings: Vec<Vec<f32>>,
    enroll_stop_flag: Option<Arc<AtomicBool>>,
    enroll_handle: Option<JoinHandle<Result<Vec<f32>, String>>>,
    pub pack_downloading: bool,
    pub pack_download_file: String,
    pub pack_download_progress: f32,
    pub pack_message: String,
    pub enroll_status: String,
    pub stt_status: String,
}

impl VoiceController {
    /// Creates a stopped [`VoiceController`] targeting `%LOCALAPPDATA%\VeilX\models\voice\`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            engine: None,
            forward_task: None,
            models_dir: default_voice_models_dir(),
            enroll_active: false,
            enroll_step: 0,
            enroll_recording: false,
            enroll_recordings: Vec::with_capacity(VOICE_ENROLL_STEPS),
            enroll_stop_flag: None,
            enroll_handle: None,
            pack_downloading: false,
            pack_download_file: String::new(),
            pack_download_progress: 0.0,
            pack_message: String::new(),
            enroll_status: String::new(),
            stt_status: String::new(),
        }
    }

    #[must_use]
    pub fn models_dir(&self) -> &PathBuf {
        &self.models_dir
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.engine.is_some()
    }

    /// Triggers a one-shot follow-up listen (skips wake-word detection; waits up to 7 s).
    #[must_use]
    pub fn trigger_follow_up_listen(&self) -> bool {
        self.engine
            .as_ref()
            .is_some_and(VoiceEngine::trigger_follow_up_listen)
    }

    /// Triggers a one-shot manual listen from a physical key (`Alt+Shift+V` / Copilot key),
    /// skipping wake-word detection and bypassing CAM++ speaker lock for that single turn.
    #[must_use]
    pub fn trigger_manual_listen(&self) -> bool {
        self.engine
            .as_ref()
            .is_some_and(VoiceEngine::trigger_manual_listen)
    }

    /// Immediately cancels any active voice recording / follow-up / STT request and returns
    /// cleanly to passive wake-word listening.
    #[must_use]
    pub fn cancel_active_session(&self) -> bool {
        self.engine
            .as_ref()
            .is_some_and(VoiceEngine::cancel_active_session)
    }

    #[must_use]
    pub fn is_enroll_active(&self) -> bool {
        self.enroll_active
    }

    #[must_use]
    pub fn enroll_step(&self) -> usize {
        self.enroll_step
    }

    #[must_use]
    pub fn is_enroll_recording(&self) -> bool {
        self.enroll_recording
    }

    #[must_use]
    pub fn current_enroll_prompt(&self) -> &'static str {
        ENROLLMENT_PROMPTS_TR
            .get(self.enroll_step)
            .copied()
            .unwrap_or(ENROLLMENT_PROMPTS_TR[0])
    }

    #[must_use]
    pub fn pack_status(&self) -> VoicePackStatus {
        check_voice_pack_status(&self.models_dir)
    }

    #[must_use]
    pub fn has_voiceprint(&self) -> bool {
        let path = voiceprint_path(&self.models_dir);
        fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
    }

    #[must_use]
    pub fn has_stt_api_key(&self) -> bool {
        has_voice_stt_api_key()
    }

    /// Synchronizes the live [`VoiceEngine`] with `cfg`.
    ///
    /// Always stops and drops any previous engine first. If `cfg.enabled` is `false` or the
    /// Voice Pack is missing models, leaves the microphone completely closed (0% idle CPU).
    pub fn sync(
        &mut self,
        cfg: &VoiceSettingsConfig,
        rt_handle: &tokio::runtime::Handle,
        ui_tx: mpsc::UnboundedSender<TrayUiMessage>,
    ) -> Result<bool, String> {
        self.stop_engine();

        if !cfg.enabled || self.enroll_active {
            return Ok(false);
        }

        if let VoicePackStatus::Missing(missing) = self.pack_status() {
            return Err(format!("Eksik modeller: {}", missing.join(", ")));
        }

        let vp_path = voiceprint_path(&self.models_dir);
        let (speaker_model_path, voice_profile) = if cfg.speaker_lock_enabled && vp_path.is_file() {
            match VoiceProfile::load(&vp_path, DEFAULT_CAMPLUS_MODEL_ID, CAMPLUS_EMBEDDING_DIM) {
                Ok(mut profile) => {
                    profile.threshold = cfg.speaker_threshold.clamp(0.10, 0.95);
                    (Some(self.models_dir.join("camplus.onnx")), Some(profile))
                }
                Err(err) => {
                    warn!(error = %err, "failed to load voiceprint.json; continuing without speaker lock");
                    (None, None)
                }
            }
        } else {
            (None, None)
        };

        let api_key = load_voice_stt_api_key()
            .ok()
            .flatten()
            .unwrap_or_default();

        let voice_cfg = VoiceConfig {
            vad_model_path: self.models_dir.join("silero_vad.onnx"),
            wakeword: Some(WakeWordConfig {
                mel_model_path: self.models_dir.join("melspectrogram.onnx"),
                embedding_model_path: self.models_dir.join("embedding_model.onnx"),
                wakeword_model_path: self.models_dir.join("hey_veil.onnx"),
            }),
            speaker_model_path,
            voice_profile,
            fsm: VoiceFsmConfig {
                wakeword_threshold: cfg.wakeword_threshold.clamp(0.05, 0.99),
                ..VoiceFsmConfig::default()
            },
            stt: CloudSttConfig {
                base_url: cfg.stt_base_url.clone(),
                api_key,
                model: cfg.stt_model.clone(),
                ..CloudSttConfig::default()
            },
            ..VoiceConfig::default()
        };

        let (voice_tx, mut voice_rx) = mpsc::unbounded_channel::<VoiceEvent>();
        let mut engine = VoiceEngine::new(voice_cfg);
        engine.start(voice_tx).map_err(|e| e.to_string())?;

        let forward_task = rt_handle.spawn(async move {
            while let Some(ev) = voice_rx.recv().await {
                if ui_tx.send(TrayUiMessage::VoiceEventReceived(ev)).is_err() {
                    break;
                }
            }
        });

        self.engine = Some(engine);
        self.forward_task = Some(forward_task);
        info!("VeilX VoiceEngine started");
        Ok(true)
    }

    /// Deterministically stops and drops the running [`VoiceEngine`] (0% CPU, mic closed).
    pub fn stop_engine(&mut self) {
        if let Some(task) = self.forward_task.take() {
            task.abort();
        }
        if let Some(mut engine) = self.engine.take() {
            engine.stop();
            drop(engine);
            info!("VeilX VoiceEngine stopped (0% CPU)");
        }
    }

    /// Enters the 4-step voiceprint enrollment wizard (pauses live wake-word engine).
    pub fn start_enrollment(&mut self) -> Result<(), String> {
        if !matches!(self.pack_status(), VoicePackStatus::Ready) {
            return Err("Önce Voice Pack modellerini indirin.".to_owned());
        }
        self.stop_engine();
        self.cancel_active_recording();
        self.enroll_recordings.clear();
        self.enroll_step = 0;
        self.enroll_active = true;
        self.enroll_recording = false;
        self.enroll_status = "1/4: Kaydet'e basıp cümleyi okuyun.".to_owned();
        Ok(())
    }

    /// Starts recording audio for the current enrollment step on a dedicated thread.
    pub fn begin_step_recording(&mut self) -> Result<(), String> {
        if !self.enroll_active || self.enroll_recording {
            return Ok(());
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let flag_clone = Arc::clone(&stop_flag);
        let handle = thread::Builder::new()
            .name("veil-voice-enroll".to_owned())
            .spawn(move || -> Result<Vec<f32>, String> {
                let mut capture = AudioCapture::start_default().map_err(|e| e.to_string())?;
                let mut pcm_16k = Vec::with_capacity(TARGET_SAMPLE_RATE as usize * 5);
                while !flag_clone.load(Ordering::Relaxed) {
                    capture.drain_16k(&mut pcm_16k).map_err(|e| e.to_string())?;
                    thread::sleep(Duration::from_millis(12));
                }
                capture
                    .stop_and_flush(&mut pcm_16k)
                    .map_err(|e| e.to_string())?;
                Ok(pcm_16k)
            })
            .map_err(|e| format!("Kayıt thread'i başlatılamadı: {e}"))?;

        self.enroll_stop_flag = Some(stop_flag);
        self.enroll_handle = Some(handle);
        self.enroll_recording = true;
        self.enroll_status = format!("{}/{}: Kayıt sürüyor... Bitirmek için tekrar basın.", self.enroll_step + 1, VOICE_ENROLL_STEPS);
        Ok(())
    }

    /// Stops recording for the current step and collects the 16 kHz mono buffer.
    /// Returns `Ok(Some(all_4_recordings))` when step 4 completes and enrollment can run.
    pub fn finish_step_recording(&mut self) -> Result<Option<Vec<Vec<f32>>>, String> {
        if !self.enroll_recording {
            return Ok(None);
        }
        self.enroll_recording = false;
        if let Some(flag) = self.enroll_stop_flag.take() {
            flag.store(true, Ordering::SeqCst);
        }
        let pcm = match self.enroll_handle.take() {
            Some(handle) => handle
                .join()
                .map_err(|_| "Kayıt thread'i beklenmedik şekilde sonlandı.".to_owned())??,
            None => return Err("Aktif kayıt bulunamadı.".to_owned()),
        };

        if pcm.len() < TARGET_SAMPLE_RATE as usize {
            self.enroll_status = "Kayıt çok kısa (en az 1 sn). Bu adımı tekrar kaydedin.".to_owned();
            return Ok(None);
        }

        self.enroll_recordings.push(pcm);
        if self.enroll_step + 1 < VOICE_ENROLL_STEPS {
            self.enroll_step += 1;
            self.enroll_status = format!(
                "{}/{}: Kaydedildi. Sıradaki cümleyi okuyun.",
                self.enroll_step + 1,
                VOICE_ENROLL_STEPS
            );
            Ok(None)
        } else {
            let collected = std::mem::take(&mut self.enroll_recordings);
            self.enroll_status = "Ses izi hesaplanıyor...".to_owned();
            Ok(Some(collected))
        }
    }

    /// Completes or resets enrollment after background CAM++ profile generation finishes.
    pub fn complete_enrollment(&mut self, result: Result<(), String>) {
        self.cancel_active_recording();
        self.enroll_recordings.clear();
        self.enroll_active = false;
        self.enroll_recording = false;
        self.enroll_step = 0;
        self.enroll_status = match result {
            Ok(()) => "Ses profili kaydedildi.".to_owned(),
            Err(err) => format!("Kayıt başarısız: {err}"),
        };
    }

    /// Cancels enrollment without touching any existing `voiceprint.json`.
    pub fn cancel_enrollment(&mut self) {
        self.cancel_active_recording();
        self.enroll_recordings.clear();
        self.enroll_active = false;
        self.enroll_recording = false;
        self.enroll_step = 0;
        self.enroll_status = String::new();
    }

    /// Deletes the saved `voiceprint.json` if present.
    pub fn delete_voiceprint(&mut self) -> Result<(), String> {
        let path = voiceprint_path(&self.models_dir);
        if path.exists() {
            fs::remove_file(&path).map_err(|e| format!("Ses profili silinemedi: {e}"))?;
        }
        self.enroll_status = "Ses profili silindi.".to_owned();
        Ok(())
    }

    /// Stops everything deterministically on application shutdown.
    pub fn shutdown(&mut self) {
        self.cancel_enrollment();
        self.stop_engine();
    }

    fn cancel_active_recording(&mut self) {
        if let Some(flag) = self.enroll_stop_flag.take() {
            flag.store(true, Ordering::SeqCst);
        }
        if let Some(handle) = self.enroll_handle.take() {
            let _ = handle.join();
        }
    }
}

impl Default for VoiceController {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for VoiceController {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Runs blocking VAD-trimmed CAM++ voiceprint enrollment on a worker thread.
pub fn run_enrollment_job(
    models_dir: PathBuf,
    recordings: Vec<Vec<f32>>,
    threshold: f32,
) -> Result<(), String> {
    enroll_voiceprint_from_recordings(&models_dir, &recordings, threshold)
        .map(|_| ())
        .map_err(|e| e.to_string())
}
