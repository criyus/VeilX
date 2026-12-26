//! Thin UI bridge owning the optional [`VoiceEngine`], Voice Pack status checks, and
//! 4-step speaker voiceprint enrollment recording inside `apps/veil-ui`.
//!
//! Strict zero-idle-load contract:
//! - When `config.voice.enabled == false`, `VoiceEngine` is NEVER started.
//! - Calling [`VoiceController::stop`] or disabling voice immediately drops `VoiceEngine`
//!   (and its underlying `cpal::Stream`), bringing CPU usage to 0% and closing the mic.

use std::fmt;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use tokio::sync::mpsc;
use tracing::{info, warn};
use veil_core::{AppConfig, AssistantProviderKind, LocalWhisperModel, SttMode};
use veil_voice::capture::{AudioCapture, TARGET_SAMPLE_RATE};
use veil_voice::pack::{
    check_voice_pack_status, default_voice_models_dir, enroll_voiceprint_from_recordings,
    voiceprint_path, VoicePackStatus, ENROLLMENT_PROMPTS_TR,
};
use veil_voice::speaker::{VoiceProfile, CAMPLUS_EMBEDDING_DIM, DEFAULT_CAMPLUS_MODEL_ID};
use veil_voice::state::VoiceFsmConfig;
use veil_voice::stt::{
    default_stt_models_dir, is_local_whisper_ready, recommended_whisper_threads,
    remove_local_whisper_files, ChildJobBinder, CloudSttConfig, LocalWhisperDownloadProgress,
    LocalWhisperManager, LocalWhisperManagerConfig, LocalWhisperModelSpec,
};
use veil_voice::wakeword::WakeWordConfig;
use veil_voice::{VoiceConfig, VoiceEngine, VoiceEvent};
use veil_win32::{
    has_provider_api_key, has_voice_stt_api_key, load_provider_api_key, load_voice_stt_api_key,
    JobGuard,
};

use crate::tray::TrayUiMessage;

/// Resolved runtime STT credentials and endpoint derived from `SttMode` + active Assistant config.
#[derive(Debug, Clone)]
pub struct ResolvedSttConfig {
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    /// `true` when the active Cloud Assistant is OpenAI or Groq and has a saved API key.
    pub auto_share_available: bool,
    /// `true` when STT is actively reusing the Assistant's saved OpenAI/Groq key.
    pub using_shared_assistant_key: bool,
    pub shared_provider_label: Option<&'static str>,
}

/// Resolves the effective cloud STT endpoint, model, and API key for voice commands:
/// - When `SttMode::AutoFromAssistant` and the active Cloud Assistant is OpenAI or Groq with a
///   saved Credential Manager key, automatically reuses that key without asking for a second one.
/// - Otherwise uses the dedicated voice STT key (`VeilX_Voice_SttApiKey`) + configured provider.
#[must_use]
pub fn resolve_effective_stt_config(config: &AppConfig) -> ResolvedSttConfig {
    let active_shared = config
        .assistant
        .active_profile()
        .filter(|p| p.provider_kind == AssistantProviderKind::Cloud)
        .and_then(|p| {
            let (url, model) = p.provider_preset.shared_stt_endpoint()?;
            if has_provider_api_key(p.provider_preset) {
                Some((p.provider_preset, url, model))
            } else {
                None
            }
        });

    let auto_share_available = active_shared.is_some();
    let shared_provider_label = active_shared.map(|(preset, _, _)| preset.label());

    if config.voice.stt_mode == SttMode::AutoFromAssistant {
        if let Some((preset, shared_url, shared_model)) = active_shared {
            if let Ok(Some(shared_key)) = load_provider_api_key(preset) {
                let trimmed = shared_key.trim();
                if !trimmed.is_empty() {
                    return ResolvedSttConfig {
                        base_url: shared_url.to_owned(),
                        model: shared_model.to_owned(),
                        api_key: trimmed.to_owned(),
                        auto_share_available: true,
                        using_shared_assistant_key: true,
                        shared_provider_label: Some(preset.label()),
                    };
                }
            }
        }
    }

    let dedicated_key = if config.voice.stt_mode == SttMode::LocalWhisper {
        String::new()
    } else {
        load_voice_stt_api_key()
            .ok()
            .flatten()
            .map(|k| k.trim().to_owned())
            .unwrap_or_default()
    };

    let base_url = if config.voice.stt_base_url.trim().is_empty() {
        config.voice.stt_provider.default_base_url().to_owned()
    } else {
        config.voice.stt_base_url.trim().to_owned()
    };
    let model = if config.voice.stt_model.trim().is_empty() {
        config.voice.stt_provider.default_model().to_owned()
    } else {
        config.voice.stt_model.trim().to_owned()
    };

    ResolvedSttConfig {
        base_url,
        model,
        api_key: dedicated_key,
        auto_share_available,
        using_shared_assistant_key: false,
        shared_provider_label,
    }
}

/// Maps a `veil_core::LocalWhisperModel` choice to its `veil_voice` download specification.
#[must_use]
pub fn model_spec_for(model: LocalWhisperModel) -> LocalWhisperModelSpec {
    match model {
        LocalWhisperModel::SmallQ5 => LocalWhisperModelSpec::small_q5(),
        LocalWhisperModel::LargeV3TurboQ5 => LocalWhisperModelSpec::large_v3_turbo_q5(),
    }
}

/// Total number of recorded sentences required for speaker voiceprint enrollment.
pub const VOICE_ENROLL_STEPS: usize = ENROLLMENT_PROMPTS_TR.len();

/// Selects which Settings status field receives feedback from a background [`VoiceEngine`] sync.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoiceSyncStatusTarget {
    Pack,
    Stt,
    LocalStt,
    Silent,
}

/// Optional background pre-sync action executed off the UI thread (e.g. Credential Manager write
/// or file deletion) strictly before rebuilding the [`VoiceEngine`].
pub type VoicePreSyncAction = Box<dyn FnOnce() -> Result<Option<String>, String> + Send>;

/// Background-initialized [`VoiceEngine`] ready for sub-millisecond swap onto the STA UI thread.
pub struct PreparedVoiceEngine {
    engine: VoiceEngine,
    local_whisper: Option<Arc<LocalWhisperManager>>,
    voice_rx: mpsc::UnboundedReceiver<VoiceEvent>,
}

/// Clone-safe one-shot wrapper carrying a [`PreparedVoiceEngine`] across `TrayUiMessage`.
#[derive(Clone)]
pub struct VoiceSyncPayload {
    inner: Arc<Mutex<Option<PreparedVoiceEngine>>>,
}

impl fmt::Debug for VoiceSyncPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VoiceSyncPayload").finish_non_exhaustive()
    }
}

impl VoiceSyncPayload {
    fn new(prepared: PreparedVoiceEngine) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(prepared))),
        }
    }

    pub fn take(&self) -> Option<PreparedVoiceEngine> {
        match self.inner.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        }
    }
}

/// Owns the optional runtime [`VoiceEngine`], on-demand [`LocalWhisperManager`], and transient
/// enrollment/download state.
pub struct VoiceController {
    engine: Option<VoiceEngine>,
    local_whisper: Option<Arc<LocalWhisperManager>>,
    forward_task: Option<tokio::task::JoinHandle<()>>,
    sync_generation: u64,
    syncing: bool,
    models_dir: PathBuf,
    stt_dir: PathBuf,
    enroll_active: bool,
    enroll_step: usize,
    enroll_recording: bool,
    enroll_recordings: Vec<Vec<f32>>,
    enroll_stop_flag: Option<Arc<AtomicBool>>,
    enroll_handle: Option<JoinHandle<Result<Vec<f32>, String>>>,
    local_stt_cancel: Option<Arc<AtomicBool>>,
    pub pack_downloading: bool,
    pub pack_download_file: String,
    pub pack_download_progress: f32,
    pub pack_message: String,
    pub enroll_status: String,
    pub stt_status: String,
    pub local_stt_downloading: bool,
    pub local_stt_stage: String,
    pub local_stt_percent: u8,
    pub local_stt_downloaded_mb: u32,
    pub local_stt_total_mb: u32,
    pub local_stt_status: String,
}

impl VoiceController {
    /// Creates a stopped [`VoiceController`] targeting `%LOCALAPPDATA%\VeilX\models\{voice,stt}\`.
    #[must_use]
    pub fn new() -> Self {
        Self {
            engine: None,
            local_whisper: None,
            forward_task: None,
            sync_generation: 0,
            syncing: false,
            models_dir: default_voice_models_dir(),
            stt_dir: default_stt_models_dir(),
            enroll_active: false,
            enroll_step: 0,
            enroll_recording: false,
            enroll_recordings: Vec::with_capacity(VOICE_ENROLL_STEPS),
            enroll_stop_flag: None,
            enroll_handle: None,
            local_stt_cancel: None,
            pack_downloading: false,
            pack_download_file: String::new(),
            pack_download_progress: 0.0,
            pack_message: String::new(),
            enroll_status: String::new(),
            stt_status: String::new(),
            local_stt_downloading: false,
            local_stt_stage: String::new(),
            local_stt_percent: 0,
            local_stt_downloaded_mb: 0,
            local_stt_total_mb: 0,
            local_stt_status: String::new(),
        }
    }

    #[must_use]
    pub fn models_dir(&self) -> &PathBuf {
        &self.models_dir
    }

    #[must_use]
    pub fn stt_dir(&self) -> &PathBuf {
        &self.stt_dir
    }

    #[must_use]
    pub fn is_local_whisper_ready(&self, model: LocalWhisperModel) -> bool {
        is_local_whisper_ready(&self.stt_dir, model.file_name())
    }

    /// Starts tracking a local Whisper asset download and returns its cancellation flag.
    pub fn begin_local_whisper_download(&mut self, model: LocalWhisperModel) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.local_stt_cancel = Some(Arc::clone(&cancel));
        self.local_stt_downloading = true;
        self.local_stt_stage = "Hazırlanıyor...".to_owned();
        self.local_stt_percent = 0;
        self.local_stt_downloaded_mb = 0;
        self.local_stt_total_mb = model.approx_size_mb();
        self.local_stt_status.clear();
        cancel
    }

    /// Updates live local Whisper download progress metrics.
    pub fn update_local_whisper_progress(&mut self, progress: LocalWhisperDownloadProgress) {
        self.local_stt_stage = progress.stage;
        self.local_stt_percent = progress.percent.min(100);
        self.local_stt_downloaded_mb =
            u32::try_from(progress.downloaded_bytes / (1024 * 1024)).unwrap_or(u32::MAX);
        self.local_stt_total_mb =
            u32::try_from(progress.total_bytes / (1024 * 1024)).unwrap_or(u32::MAX);
    }

    /// Signals cancellation for an in-flight local Whisper download.
    pub fn cancel_local_whisper_download(&mut self) {
        if let Some(flag) = self.local_stt_cancel.as_ref() {
            flag.store(true, Ordering::Relaxed);
            self.local_stt_status = "İndirme iptal ediliyor...".to_owned();
        }
    }

    /// Marks the active local Whisper download as finished.
    pub fn complete_local_whisper_download(&mut self, result: Result<(), String>) {
        self.local_stt_downloading = false;
        self.local_stt_cancel = None;
        self.local_stt_stage.clear();
        match result {
            Ok(()) => {
                self.local_stt_percent = 100;
                self.local_stt_status = "Yerel ses modeli kuruldu ve kullanıma hazır.".to_owned();
            }
            Err(err) => {
                self.local_stt_percent = 0;
                self.local_stt_status = err;
            }
        }
    }

    /// Shuts down any running `whisper-server.exe` and removes all downloaded local STT files.
    pub fn remove_local_whisper(&mut self) -> Result<(), String> {
        self.shutdown_local_whisper();
        remove_local_whisper_files(&self.stt_dir).map_err(|e| e.to_string())?;
        self.local_stt_status = "Yerel ses modeli kaldırıldı.".to_owned();
        Ok(())
    }

    /// Immediately terminates any running `whisper-server.exe` child process.
    pub fn shutdown_local_whisper(&mut self) {
        if let Some(mgr) = self.local_whisper.take() {
            mgr.shutdown();
        }
    }

    #[must_use]
    pub fn is_running(&self) -> bool {
        self.engine.is_some()
    }

    #[must_use]
    pub fn is_syncing(&self) -> bool {
        self.syncing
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

    /// Requests a fully non-blocking background synchronization of [`VoiceEngine`] with
    /// `app_config` (and optional off-thread `pre_action` such as Credential Manager writes or
    /// file cleanup).
    ///
    /// Returns in <1 ms on the STA UI thread: stopping the previous engine, loading ONNX models,
    /// reading Credential Manager keys, and opening the WASAPI stream all execute on
    /// `rt_handle.spawn_blocking`. Stale completions are discarded via `sync_generation`.
    pub fn request_sync(
        &mut self,
        app_config: &AppConfig,
        rt_handle: &tokio::runtime::Handle,
        ui_tx: mpsc::UnboundedSender<TrayUiMessage>,
        status_target: VoiceSyncStatusTarget,
        pre_action: Option<VoicePreSyncAction>,
    ) {
        self.sync_generation = self.sync_generation.wrapping_add(1);
        let generation = self.sync_generation;

        if let Some(task) = self.forward_task.take() {
            task.abort();
        }
        let old_engine = self.engine.take();
        let old_whisper = self.local_whisper.take();

        let should_run = app_config.voice.enabled && !self.enroll_active;
        self.syncing = should_run;

        if !should_run && old_engine.is_none() && old_whisper.is_none() && pre_action.is_none() {
            return;
        }

        let cfg_clone = app_config.clone();
        let models_dir = self.models_dir.clone();
        let stt_dir = self.stt_dir.clone();
        let rt_for_watchdog = rt_handle.clone();

        rt_handle.spawn_blocking(move || {
            // 1. Always stop & drop previous engine/whisper FIRST off the UI thread so WASAPI
            //    releases the mic cleanly and all 5 ONNX sessions are dropped before any new
            //    stream opens (0% idle CPU when disabled).
            let had_engine = old_engine.is_some();
            if let Some(mut engine) = old_engine {
                engine.stop();
                drop(engine);
                info!("VeilX VoiceEngine stopped (0% CPU, ONNX sessions dropped)");
            }
            if let Some(mgr) = old_whisper {
                mgr.shutdown();
            }
            if !should_run && had_engine {
                veil_win32::trim_process_working_set();
            }

            // 2. Execute any requested off-thread pre-sync I/O (Credential Manager / file delete).
            let pre_message = match pre_action {
                Some(action) => match action() {
                    Ok(msg) => msg,
                    Err(err) => Some(err),
                },
                None => None,
            };

            if !should_run {
                if pre_message.is_some() || status_target != VoiceSyncStatusTarget::Silent {
                    let _ = ui_tx.send(TrayUiMessage::VoiceEngineSynced {
                        generation,
                        status_target,
                        pre_message,
                        result: Ok(None),
                    });
                }
                return;
            }

            // 3. Build and start the new VoiceEngine completely off the STA UI thread.
            let built = build_voice_engine_blocking(
                &cfg_clone,
                &models_dir,
                &stt_dir,
                &rt_for_watchdog,
            )
            .map(|prepared| Some(VoiceSyncPayload::new(prepared)));

            let _ = ui_tx.send(TrayUiMessage::VoiceEngineSynced {
                generation,
                status_target,
                pre_message,
                result: built,
            });
        });
    }

    /// Installs a background-built [`VoiceEngine`] onto the STA UI thread in <1 ms, or discards
    /// it safely on `spawn_blocking` if superseded by a newer sync generation.
    pub fn apply_synced_engine(
        &mut self,
        generation: u64,
        status_target: VoiceSyncStatusTarget,
        pre_message: Option<String>,
        result: Result<Option<VoiceSyncPayload>, String>,
        rt_handle: &tokio::runtime::Handle,
        ui_tx: mpsc::UnboundedSender<TrayUiMessage>,
    ) {
        if generation != self.sync_generation {
            if let Ok(Some(payload)) = result {
                if let Some(stale) = payload.take() {
                    rt_handle.spawn_blocking(move || {
                        let mut eng = stale.engine;
                        eng.stop();
                        drop(eng);
                        if let Some(mgr) = stale.local_whisper {
                            mgr.shutdown();
                        }
                    });
                }
            }
            return;
        }

        self.syncing = false;

        if let Some(msg) = pre_message {
            match status_target {
                VoiceSyncStatusTarget::Pack => self.pack_message = msg,
                VoiceSyncStatusTarget::Stt => self.stt_status = msg,
                VoiceSyncStatusTarget::LocalStt => self.local_stt_status = msg,
                VoiceSyncStatusTarget::Silent => {}
            }
        }

        match result {
            Ok(Some(payload)) => {
                if let Some(mut prepared) = payload.take() {
                    let forward_task = rt_handle.spawn(async move {
                        while let Some(ev) = prepared.voice_rx.recv().await {
                            if ui_tx.send(TrayUiMessage::VoiceEventReceived(ev)).is_err() {
                                break;
                            }
                        }
                    });
                    self.engine = Some(prepared.engine);
                    self.local_whisper = prepared.local_whisper;
                    self.forward_task = Some(forward_task);
                    info!("VeilX VoiceEngine started");
                    if status_target == VoiceSyncStatusTarget::Pack && self.pack_message.is_empty()
                    {
                        self.pack_message = "Sesli asistan aktif.".to_owned();
                    }
                }
            }
            Ok(None) => {}
            Err(err) => match status_target {
                VoiceSyncStatusTarget::Pack => self.pack_message = err,
                VoiceSyncStatusTarget::Stt => self.stt_status = err,
                VoiceSyncStatusTarget::LocalStt => self.local_stt_status = err,
                VoiceSyncStatusTarget::Silent => {
                    warn!(error = %err, "background VoiceEngine sync failed");
                }
            },
        }
    }

    /// Deterministically stops and drops the running [`VoiceEngine`] and any active
    /// `whisper-server.exe` child process (0% CPU, mic closed, 0 RAM).
    pub fn stop_engine(&mut self) {
        self.sync_generation = self.sync_generation.wrapping_add(1);
        self.syncing = false;
        if let Some(task) = self.forward_task.take() {
            task.abort();
        }
        if let Some(mut engine) = self.engine.take() {
            engine.stop();
            drop(engine);
            info!("VeilX VoiceEngine stopped (0% CPU)");
        }
        self.shutdown_local_whisper();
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
        self.cancel_local_whisper_download();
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

/// Constructs and starts a live [`VoiceEngine`] strictly on a background blocking thread so ONNX
/// Runtime session initialization, Credential Manager reads, and WASAPI capture startup never
/// block the Slint STA event loop.
fn build_voice_engine_blocking(
    app_config: &AppConfig,
    models_dir: &std::path::Path,
    stt_dir: &std::path::Path,
    rt_handle: &tokio::runtime::Handle,
) -> Result<PreparedVoiceEngine, String> {
    let cfg = &app_config.voice;

    if let VoicePackStatus::Missing(missing) = check_voice_pack_status(models_dir) {
        return Err(format!("Eksik modeller: {}", missing.join(", ")));
    }

    let vp_path = voiceprint_path(models_dir);
    let (speaker_model_path, voice_profile) = if cfg.speaker_lock_enabled && vp_path.is_file() {
        match VoiceProfile::load(&vp_path, DEFAULT_CAMPLUS_MODEL_ID, CAMPLUS_EMBEDDING_DIM) {
            Ok(mut profile) => {
                profile.threshold = cfg.speaker_threshold.clamp(0.10, 0.95);
                (Some(models_dir.join("camplus.onnx")), Some(profile))
            }
            Err(err) => {
                warn!(error = %err, "failed to load voiceprint.json; continuing without speaker lock");
                (None, None)
            }
        }
    } else {
        (None, None)
    };

    let resolved_stt = resolve_effective_stt_config(app_config);

    let local_whisper_mgr = if cfg.stt_mode == SttMode::LocalWhisper {
        let binder: ChildJobBinder = Arc::new(|child| {
            JobGuard::for_child(child)
                .map(|g| Box::new(g) as Box<dyn Send + Sync>)
                .map_err(|e| e.to_string())
        });
        Some(Arc::new(LocalWhisperManager::new(
            LocalWhisperManagerConfig {
                stt_dir: stt_dir.to_path_buf(),
                model_file: cfg.local_whisper.model.file_name().to_owned(),
                language: cfg.local_whisper.language.clone(),
                idle_timeout: Duration::from_secs(cfg.local_whisper.idle_timeout_secs),
                threads: recommended_whisper_threads(),
                job_binder: Some(binder),
                watchdog_runtime: Some(rt_handle.clone()),
            },
        )))
    } else {
        None
    };

    let voice_cfg = VoiceConfig {
        vad_model_path: models_dir.join("silero_vad.onnx"),
        wakeword: Some(WakeWordConfig {
            mel_model_path: models_dir.join("melspectrogram.onnx"),
            embedding_model_path: models_dir.join("embedding_model.onnx"),
            wakeword_model_path: models_dir.join("hey_veil.onnx"),
        }),
        speaker_model_path,
        voice_profile,
        fsm: VoiceFsmConfig {
            wakeword_threshold: cfg.wakeword_threshold.clamp(0.05, 0.99),
            ..VoiceFsmConfig::default()
        },
        stt: CloudSttConfig {
            base_url: resolved_stt.base_url,
            api_key: resolved_stt.api_key,
            model: resolved_stt.model,
            ..CloudSttConfig::default()
        },
        local_whisper: local_whisper_mgr.clone(),
        ..VoiceConfig::default()
    };

    let (voice_tx, voice_rx) = mpsc::unbounded_channel::<VoiceEvent>();
    let mut engine = VoiceEngine::new(voice_cfg);
    engine.start(voice_tx).map_err(|e| e.to_string())?;

    Ok(PreparedVoiceEngine {
        engine,
        local_whisper: local_whisper_mgr,
        voice_rx,
    })
}
