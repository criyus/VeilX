//! On-device, offline, CPU-only (`--no-gpu`, 0 VRAM) Whisper STT backed by `whisper-server.exe`.
//!
//! Architecture & invariants:
//! - `#![forbid(unsafe_code)]` — zero `unsafe`, zero C/C++/CMake build dependencies.
//! - Never spawns `whisper-server.exe` at app startup (0% boot/idle CPU and RAM).
//! - Launches lazily on first transcription (or explicit health check) bound strictly to
//!   `127.0.0.1:<ephemeral_port>` with `--no-gpu`, `CREATE_NO_WINDOW`, and an injected
//!   OS-level `JobGuard` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) so no orphan process can survive.
//! - Automatically shuts down after `idle_timeout` of inactivity so RAM and CPU return to 0.

use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::multipart::{Form, Part};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use crate::pack::verify_sha256_hex;
use crate::stt::cloud::{
    filter_whisper_hallucination, strip_leading_wake_phrase, DEFAULT_STT_LANGUAGE,
};
use crate::stt::SttProvider;
use crate::wav::encode_pcm16_wav;
use crate::VoiceError;

/// Domain-tuned Turkish prompt sent to local `whisper-server.exe /inference`.
const LOCAL_WHISPER_TR_PROMPT: &str =
    "VeilX Türkçe sesli komutlar: Spotify, Discord, Chrome, Edge, YouTube, WhatsApp, Not Defteri, sesi aç, sesi kıs, saati söyle.";

/// Classic Turkish Whisper silence / YouTube subtitle hallucinations matched verbatim after
/// Turkish-safe case folding and punctuation stripping.
const LOCAL_WHISPER_TR_HALLUCINATIONS: [&str; 7] = [
    "teşekkür ederim",
    "teşekkürler",
    "izlediğiniz için teşekkürler",
    "izlediğiniz için teşekkür ederim",
    "abone olmayı unutmayın",
    "altyazı m.k.",
    "beğenmeyi unutmayın",
];

/// Official `ggml-org/whisper.cpp` Windows x64 CPU-only release archive (`b5907`).
pub const WHISPER_SERVER_ZIP_URL: &str =
    "https://github.com/ggml-org/whisper.cpp/releases/download/b5907/whisper-bin-x64.zip";

/// Verified SHA-256 digest (lowercase hex) of `whisper-bin-x64.zip` (`b5907`).
pub const WHISPER_SERVER_ZIP_SHA256: &str =
    "ecca07b277d943e9b9f4712856a144b857271a6b333104e511e1988e80db582b";

/// Exact byte size of `whisper-bin-x64.zip` (`b5907`).
pub const WHISPER_SERVER_ZIP_BYTES: u64 = 9_168_428;

/// Executable filename extracted into `%LOCALAPPDATA%\VeilX\models\stt\`.
pub const WHISPER_SERVER_EXE_NAME: &str = "whisper-server.exe";

/// Core runtime DLLs required alongside `whisper-server.exe` (in addition to `ggml-cpu-*.dll`).
pub const WHISPER_CORE_DLLS: [&str; 3] = ["whisper.dll", "ggml.dll", "ggml-base.dll"];

/// Maximum time to wait for `whisper-server.exe` to become ready on localhost (8 seconds).
const SERVER_STARTUP_TIMEOUT: Duration = Duration::from_secs(8);

/// Interval between localhost readiness probes during startup.
const SERVER_STARTUP_POLL_INTERVAL: Duration = Duration::from_millis(100);

/// HTTP timeout for local `/inference` transcription requests.
const LOCAL_INFERENCE_TIMEOUT: Duration = Duration::from_secs(45);

/// Minimum file size accepted for a valid quantized GGML Whisper model (10 MB).
const MIN_VALID_MODEL_BYTES: u64 = 10_000_000;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Optional OS-level child process guard binder (e.g., `veil_win32::JobGuard::for_child`)
/// injected by the composition root so `veil-voice` stays `#![forbid(unsafe_code)]` and
/// independent of `veil-win32`.
pub type ChildJobBinder =
    Arc<dyn Fn(&Child) -> Result<Box<dyn Send + Sync>, String> + Send + Sync>;

/// Specification for a downloadable quantized GGML Whisper model file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalWhisperModelSpec {
    pub file_name: String,
    pub download_url: String,
    pub sha256: String,
    pub expected_bytes: u64,
}

impl LocalWhisperModelSpec {
    /// Default fast & accurate model: `ggml-small-q5_1.bin` (~190 MB).
    #[must_use]
    pub fn small_q5() -> Self {
        Self {
            file_name: "ggml-small-q5_1.bin".to_owned(),
            download_url:
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin"
                    .to_owned(),
            sha256: "ae85e4a935d7a567bd102fe55afc16bb595bdb618e11b2fc7591bc08120411bb".to_owned(),
            expected_bytes: 190_085_487,
        }
    }

    /// Optional higher-accuracy model: `ggml-large-v3-turbo-q5_0.bin` (~574 MB).
    #[must_use]
    pub fn large_v3_turbo_q5() -> Self {
        Self {
            file_name: "ggml-large-v3-turbo-q5_0.bin".to_owned(),
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin"
                .to_owned(),
            sha256: "394221709cd5ad1f40c46e6031ca61bce88931e6e088c188294c6d5a55ffa7e2".to_owned(),
            expected_bytes: 574_041_195,
        }
    }
}

/// Live progress snapshot reported during local Whisper download & installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalWhisperDownloadProgress {
    /// Plain Turkish status label describing the active step.
    pub stage: String,
    /// Total bytes downloaded so far across all needed assets.
    pub downloaded_bytes: u64,
    /// Total expected bytes across all needed assets.
    pub total_bytes: u64,
    /// Clamped percentage `0..=100`.
    pub percent: u8,
}

/// Resolves the standard local STT storage directory (`%LOCALAPPDATA%\VeilX\models\stt\`).
#[must_use]
pub fn default_stt_models_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("VEILX_STT_MODELS_DIR") {
        let trimmed = override_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(local_app_data) = std::env::var("LOCALAPPDATA") {
        let trimmed = local_app_data.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed)
                .join("VeilX")
                .join("models")
                .join("stt");
        }
    }
    PathBuf::from("models").join("stt")
}

/// Checks whether `whisper-server.exe` and its required CPU runtime DLLs exist in `stt_dir`.
#[must_use]
pub fn is_whisper_server_installed(stt_dir: &Path) -> bool {
    let exe_ok = fs::metadata(stt_dir.join(WHISPER_SERVER_EXE_NAME))
        .is_ok_and(|m| m.is_file() && m.len() > 0);
    if !exe_ok {
        return false;
    }
    for dll in WHISPER_CORE_DLLS {
        let ok = fs::metadata(stt_dir.join(dll)).is_ok_and(|m| m.is_file() && m.len() > 0);
        if !ok {
            return false;
        }
    }
    // Verify at least one CPU backend DLL (`ggml-cpu-*.dll`) is present.
    let has_cpu_dll = fs::read_dir(stt_dir).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            let name = entry.file_name();
            let lower = name.to_string_lossy().to_ascii_lowercase();
            lower.starts_with("ggml-cpu-")
                && lower.ends_with(".dll")
                && entry.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
        })
    });
    has_cpu_dll
}

/// Checks whether both `whisper-server.exe` (+ DLLs) and `model_file` are installed and valid.
#[must_use]
pub fn is_local_whisper_ready(stt_dir: &Path, model_file: &str) -> bool {
    if model_file.trim().is_empty() || !is_whisper_server_installed(stt_dir) {
        return false;
    }
    let model_path = stt_dir.join(model_file);
    fs::metadata(model_path).is_ok_and(|m| m.is_file() && m.len() >= MIN_VALID_MODEL_BYTES)
}

/// Returns `true` if `entry_name` inside `whisper-bin-x64.zip` is one of the runtime binaries
/// needed by `whisper-server.exe`, returning its safe flat filename without directory prefixes.
fn safe_extract_file_name(entry_name: &str) -> Option<String> {
    if entry_name.contains("..") || entry_name.ends_with('/') || entry_name.ends_with('\\') {
        return None;
    }
    let file_name = entry_name.rsplit(['/', '\\']).next()?.trim();
    if file_name.is_empty() || file_name.contains(':') {
        return None;
    }
    let lower = file_name.to_ascii_lowercase();
    let wanted = lower == WHISPER_SERVER_EXE_NAME
        || WHISPER_CORE_DLLS.iter().any(|dll| lower == *dll)
        || (lower.starts_with("ggml-cpu-") && lower.ends_with(".dll"));
    wanted.then(|| file_name.to_owned())
}

/// Removes downloaded `.bin` model files, `.part` leftovers, and `whisper-server.exe`/DLLs
/// inside `stt_dir`. Call [`LocalWhisperManager::shutdown`] first if a server may be running.
pub fn remove_local_whisper_files(stt_dir: &Path) -> Result<(), VoiceError> {
    if !stt_dir.exists() {
        return Ok(());
    }
    let entries = fs::read_dir(stt_dir).map_err(|e| {
        VoiceError::ProfileIo(format!(
            "failed to read STT directory '{}': {e}",
            stt_dir.display()
        ))
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let removable = lower.ends_with(".bin")
            || lower.ends_with(".part")
            || lower.ends_with(".zip")
            || lower == WHISPER_SERVER_EXE_NAME
            || lower == "whisper.dll"
            || lower == "ggml.dll"
            || lower == "ggml-base.dll"
            || (lower.starts_with("ggml-cpu-") && lower.ends_with(".dll"));
        if removable {
            fs::remove_file(&path).map_err(|e| {
                VoiceError::ProfileIo(format!("failed to remove '{}': {e}", path.display()))
            })?;
        }
    }
    Ok(())
}

/// Downloads and verifies `whisper-server.exe` (+ CPU DLLs) and the selected GGML model file
/// atomically (`.part` -> rename) into `stt_dir`, reporting live progress and honoring `cancel`.
pub async fn download_local_whisper_assets<F>(
    stt_dir: &Path,
    model_spec: &LocalWhisperModelSpec,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<(), VoiceError>
where
    F: FnMut(LocalWhisperDownloadProgress),
{
    if cancel.load(Ordering::Relaxed) {
        return Err(VoiceError::DownloadCancelled);
    }

    fs::create_dir_all(stt_dir).map_err(|e| {
        VoiceError::ProfileIo(format!(
            "failed to create STT directory '{}': {e}",
            stt_dir.display()
        ))
    })?;

    let need_server = !is_whisper_server_installed(stt_dir);
    let model_dest = stt_dir.join(&model_spec.file_name);
    let need_model = !fs::metadata(&model_dest)
        .is_ok_and(|m| m.is_file() && m.len() >= MIN_VALID_MODEL_BYTES);

    if !need_server && !need_model {
        on_progress(LocalWhisperDownloadProgress {
            stage: "Hazır".to_owned(),
            downloaded_bytes: model_spec.expected_bytes,
            total_bytes: model_spec.expected_bytes,
            percent: 100,
        });
        return Ok(());
    }

    let total_bytes = (if need_server {
        WHISPER_SERVER_ZIP_BYTES
    } else {
        0
    })
    .saturating_add(if need_model {
        model_spec.expected_bytes
    } else {
        0
    });

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(900))
        .user_agent("VeilX-LocalWhisper/0.5")
        .build()
        .map_err(|e| VoiceError::Http(e.to_string()))?;

    let mut base_downloaded: u64 = 0;

    if need_server {
        let zip_part = stt_dir.join("whisper-bin-x64.zip.part");
        let zip_dest = stt_dir.join("whisper-bin-x64.zip");

        let dl_res = stream_download_verified(
            &client,
            WHISPER_SERVER_ZIP_URL,
            &zip_part,
            &zip_dest,
            WHISPER_SERVER_ZIP_SHA256,
            Some(WHISPER_SERVER_ZIP_BYTES),
            "Ses motoru indiriliyor...",
            base_downloaded,
            total_bytes,
            &cancel,
            &mut on_progress,
        )
        .await;

        if dl_res.is_err() {
            let _ = fs::remove_file(&zip_part);
            let _ = fs::remove_file(&zip_dest);
            return dl_res;
        }

        base_downloaded = base_downloaded.saturating_add(WHISPER_SERVER_ZIP_BYTES);

        on_progress(LocalWhisperDownloadProgress {
            stage: "Ses motoru çıkarılıyor...".to_owned(),
            downloaded_bytes: base_downloaded.min(total_bytes),
            total_bytes,
            percent: compute_percent(base_downloaded, total_bytes),
        });

        let zip_for_extract = zip_dest.clone();
        let dir_for_extract = stt_dir.to_path_buf();
        let extract_res = tokio::task::spawn_blocking(move || {
            extract_whisper_server_zip(&zip_for_extract, &dir_for_extract)
        })
        .await
        .map_err(|e| VoiceError::ProfileIo(format!("zip extraction task failed: {e}")))?;

        let _ = fs::remove_file(&zip_dest);
        extract_res?;

        if !is_whisper_server_installed(stt_dir) {
            return Err(VoiceError::ProfileIo(
                "whisper-server.exe veya gerekli DLL dosyaları arşivden çıkarılamadı".to_owned(),
            ));
        }
    }

    if need_model {
        let model_part = stt_dir.join(format!("{}.part", model_spec.file_name));
        let dl_res = stream_download_verified(
            &client,
            &model_spec.download_url,
            &model_part,
            &model_dest,
            &model_spec.sha256,
            Some(model_spec.expected_bytes),
            "Ses modeli indiriliyor...",
            base_downloaded,
            total_bytes,
            &cancel,
            &mut on_progress,
        )
        .await;

        if dl_res.is_err() {
            let _ = fs::remove_file(&model_part);
            return dl_res;
        }
    }

    on_progress(LocalWhisperDownloadProgress {
        stage: "Hazır".to_owned(),
        downloaded_bytes: total_bytes,
        total_bytes,
        percent: 100,
    });

    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn stream_download_verified<F>(
    client: &reqwest::Client,
    url: &str,
    part_path: &Path,
    dest_path: &Path,
    expected_sha256: &str,
    expected_bytes: Option<u64>,
    stage_label: &str,
    base_downloaded: u64,
    total_bytes: u64,
    cancel: &AtomicBool,
    on_progress: &mut F,
) -> Result<(), VoiceError>
where
    F: FnMut(LocalWhisperDownloadProgress),
{
    if cancel.load(Ordering::Relaxed) {
        return Err(VoiceError::DownloadCancelled);
    }

    on_progress(LocalWhisperDownloadProgress {
        stage: stage_label.to_owned(),
        downloaded_bytes: base_downloaded.min(total_bytes),
        total_bytes,
        percent: compute_percent(base_downloaded, total_bytes),
    });

    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| VoiceError::Http(format!("indirme başlatılamadı: {e}")))?;

    let status = response.status();
    if !status.is_success() {
        return Err(VoiceError::ApiError {
            status: status.as_u16(),
            message: format!("indirme sunucusu HTTP {} döndü", status.as_u16()),
        });
    }

    let mut file = fs::File::create(part_path).map_err(|e| {
        VoiceError::ProfileIo(format!(
            "geçici dosya oluşturulamadı '{}': {e}",
            part_path.display()
        ))
    })?;

    let mut hasher = Sha256::new();
    let mut file_downloaded: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| VoiceError::Http(format!("indirme akışı kesildi: {e}")))?
    {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = fs::remove_file(part_path);
            return Err(VoiceError::DownloadCancelled);
        }

        file.write_all(&chunk)
            .map_err(|e| VoiceError::ProfileIo(format!("disk yazma hatası: {e}")))?;
        hasher.update(&chunk);
        file_downloaded = file_downloaded.saturating_add(chunk.len() as u64);

        if last_emit.elapsed() >= Duration::from_millis(120) {
            let combined = base_downloaded.saturating_add(file_downloaded);
            let effective_total = total_bytes.max(combined);
            on_progress(LocalWhisperDownloadProgress {
                stage: stage_label.to_owned(),
                downloaded_bytes: combined,
                total_bytes: effective_total,
                percent: compute_percent(combined, effective_total),
            });
            last_emit = Instant::now();
        }
    }

    file.flush()
        .map_err(|e| VoiceError::ProfileIo(format!("disk flush hatası: {e}")))?;
    drop(file);

    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(part_path);
        return Err(VoiceError::DownloadCancelled);
    }

    if file_downloaded == 0 {
        let _ = fs::remove_file(part_path);
        return Err(VoiceError::ProfileIo("indirilen dosya boş".to_owned()));
    }

    if let Some(expected_len) = expected_bytes {
        if file_downloaded != expected_len {
            let _ = fs::remove_file(part_path);
            return Err(VoiceError::ProfileIo(format!(
                "dosya boyutu uyuşmuyor (beklenen {expected_len}, indirilen {file_downloaded})"
            )));
        }
    }

    let digest = hasher.finalize();
    if !verify_sha256_hex(digest.as_slice(), expected_sha256) {
        let _ = fs::remove_file(part_path);
        return Err(VoiceError::ProfileIo(
            "dosya bütünlük (SHA-256) doğrulaması başarısız".to_owned(),
        ));
    }

    atomic_replace_file(part_path, dest_path)?;
    Ok(())
}

fn extract_whisper_server_zip(zip_path: &Path, stt_dir: &Path) -> Result<(), VoiceError> {
    let zip_file = fs::File::open(zip_path)
        .map_err(|e| VoiceError::ProfileIo(format!("arşiv açılamadı: {e}")))?;
    let mut archive = zip::ZipArchive::new(zip_file)
        .map_err(|e| VoiceError::ProfileIo(format!("geçersiz ZIP arşivi: {e}")))?;

    let mut extracted_count: usize = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| VoiceError::ProfileIo(format!("arşiv girişi okunamadı: {e}")))?;
        let Ok(raw_name) = entry.name() else {
            continue;
        };
        let Some(target_name) = safe_extract_file_name(raw_name.as_ref()) else {
            continue;
        };

        let part_path = stt_dir.join(format!("{target_name}.part"));
        let dest_path = stt_dir.join(&target_name);
        let copy_res = (|| -> io::Result<()> {
            let mut out = fs::File::create(&part_path)?;
            let mut buf = [0u8; 64 * 1024];
            loop {
                let n = entry.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                out.write_all(&buf[..n])?;
            }
            out.flush()?;
            Ok(())
        })();

        if let Err(err) = copy_res {
            let _ = fs::remove_file(&part_path);
            return Err(VoiceError::ProfileIo(format!(
                "'{target_name}' çıkarılamadı: {err}"
            )));
        }

        atomic_replace_file(&part_path, &dest_path)?;
        extracted_count = extracted_count.saturating_add(1);
    }

    if extracted_count == 0 {
        return Err(VoiceError::ProfileIo(
            "ZIP arşivinde whisper-server.exe bulunamadı".to_owned(),
        ));
    }
    Ok(())
}

fn atomic_replace_file(part_path: &Path, dest_path: &Path) -> Result<(), VoiceError> {
    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    fs::rename(part_path, dest_path).map_err(|e| {
        let _ = fs::remove_file(part_path);
        VoiceError::ProfileIo(format!(
            "atomik taşıma başarısız '{}': {e}",
            dest_path.display()
        ))
    })
}

fn compute_percent(downloaded: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    let pct = downloaded.saturating_mul(100) / total;
    u8::try_from(pct.min(100)).unwrap_or(100)
}

/// Computes a responsive yet non-intrusive CPU thread count for `whisper-server.exe -t`.
#[must_use]
pub fn recommended_whisper_threads() -> usize {
    let cores = std::thread::available_parallelism()
        .map(std::num::NonZeroUsize::get)
        .unwrap_or(4);
    (cores / 2).clamp(2, 6)
}

/// Configuration for [`LocalWhisperManager`].
#[derive(Clone)]
pub struct LocalWhisperManagerConfig {
    /// Directory holding `whisper-server.exe`, runtime DLLs, and `.bin` model files.
    pub stt_dir: PathBuf,
    /// Selected GGML model filename (e.g. `ggml-small-q5_1.bin`).
    pub model_file: String,
    /// ISO-639-1 language code passed to `-l` (default `"tr"`).
    pub language: String,
    /// Inactivity duration after which `whisper-server.exe` is shut down (default `300s`).
    pub idle_timeout: Duration,
    /// CPU thread count passed to `-t`.
    pub threads: usize,
    /// Optional OS Job Object binder (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
    pub job_binder: Option<ChildJobBinder>,
    /// Optional multi-threaded Tokio runtime handle on which the zero-CPU idle shutdown
    /// watchdog runs (falls back to `Handle::try_current()` if `None`).
    pub watchdog_runtime: Option<tokio::runtime::Handle>,
}

impl fmt::Debug for LocalWhisperManagerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalWhisperManagerConfig")
            .field("stt_dir", &self.stt_dir)
            .field("model_file", &self.model_file)
            .field("language", &self.language)
            .field("idle_timeout", &self.idle_timeout)
            .field("threads", &self.threads)
            .field("has_job_binder", &self.job_binder.is_some())
            .field("has_watchdog_runtime", &self.watchdog_runtime.is_some())
            .finish()
    }
}

impl Default for LocalWhisperManagerConfig {
    fn default() -> Self {
        Self {
            stt_dir: default_stt_models_dir(),
            model_file: LocalWhisperModelSpec::small_q5().file_name,
            language: DEFAULT_STT_LANGUAGE.to_owned(),
            idle_timeout: Duration::from_secs(300),
            threads: recommended_whisper_threads(),
            job_binder: None,
            watchdog_runtime: None,
        }
    }
}

struct RunningWhisperServer {
    port: u16,
    child: Child,
    _job_guard: Option<Box<dyn Send + Sync>>,
    last_used: Instant,
}

impl RunningWhisperServer {
    fn terminate(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        drop(self._job_guard);
    }
}

struct LocalWhisperState {
    config: LocalWhisperManagerConfig,
    running: Mutex<Option<RunningWhisperServer>>,
    startup_lock: tokio::sync::Mutex<()>,
    activity_notify: Notify,
    watchdog_active: AtomicBool,
}

impl LocalWhisperState {
    fn lock_running(&self) -> std::sync::MutexGuard<'_, Option<RunningWhisperServer>> {
        match self.running.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn shutdown_now(&self) {
        let existing = self.lock_running().take();
        if let Some(srv) = existing {
            tracing::info!(port = srv.port, "shutting down local whisper-server.exe");
            srv.terminate();
        }
        self.activity_notify.notify_waiters();
    }
}

/// Manages the on-demand lifecycle of `whisper-server.exe` on `127.0.0.1`.
///
/// Strictly lazy: [`LocalWhisperManager::new`] never spawns a child process.
/// When dropped, any running server is terminated immediately.
pub struct LocalWhisperManager {
    state: Arc<LocalWhisperState>,
    probe_client: reqwest::Client,
}

impl fmt::Debug for LocalWhisperManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalWhisperManager")
            .field("config", &self.state.config)
            .field("is_running", &self.is_running())
            .finish()
    }
}

impl LocalWhisperManager {
    /// Creates a stopped [`LocalWhisperManager`]. Does NOT spawn `whisper-server.exe`.
    #[must_use]
    pub fn new(config: LocalWhisperManagerConfig) -> Self {
        let probe_client = reqwest::Client::builder()
            .timeout(Duration::from_millis(500))
            .http1_only()
            .pool_max_idle_per_host(0)
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            state: Arc::new(LocalWhisperState {
                config,
                running: Mutex::new(None),
                startup_lock: tokio::sync::Mutex::new(()),
                activity_notify: Notify::new(),
                watchdog_active: AtomicBool::new(false),
            }),
            probe_client,
        }
    }

    /// Returns the manager's configuration.
    #[must_use]
    pub fn config(&self) -> &LocalWhisperManagerConfig {
        &self.state.config
    }

    /// Returns `true` if `whisper-server.exe` is currently alive.
    #[must_use]
    pub fn is_running(&self) -> bool {
        let mut guard = self.state.lock_running();
        if let Some(srv) = guard.as_mut() {
            match srv.child.try_wait() {
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => {
                    *guard = None;
                }
            }
        }
        false
    }

    /// Refreshes the inactivity timestamp so the idle watchdog extends its deadline.
    pub fn mark_used(&self) {
        let mut guard = self.state.lock_running();
        if let Some(srv) = guard.as_mut() {
            srv.last_used = Instant::now();
            drop(guard);
            self.state.activity_notify.notify_waiters();
        }
    }

    /// Immediately stops `whisper-server.exe` (if running) so RAM and CPU drop to 0.
    pub fn shutdown(&self) {
        self.state.shutdown_now();
    }

    /// Cleanly terminates any existing `whisper-server.exe` process and starts a fresh instance.
    pub async fn restart(&self) -> Result<u16, VoiceError> {
        self.shutdown();
        self.ensure_running().await
    }

    /// Ensures `whisper-server.exe` is running on a free `127.0.0.1` port and returns the port.
    ///
    /// Checks `Child::try_wait()` on every call so an exited/crashed server is cleanly restarted.
    /// Waits up to 8 seconds for `/health` readiness. Returns [`VoiceError::LocalWhisperNotInstalled`]
    /// if the binary or model file is missing.
    pub async fn ensure_running(&self) -> Result<u16, VoiceError> {
        // Fast path: reuse already running server after verifying the child is still alive.
        {
            let mut guard = self.state.lock_running();
            if let Some(srv) = guard.as_mut() {
                match srv.child.try_wait() {
                    Ok(None) => {
                        srv.last_used = Instant::now();
                        let port = srv.port;
                        drop(guard);
                        self.state.activity_notify.notify_waiters();
                        return Ok(port);
                    }
                    Ok(Some(status)) => {
                        tracing::warn!(
                            port = srv.port,
                            exit_status = %status,
                            "local whisper-server.exe exited unexpectedly; restarting"
                        );
                        if let Some(dead) = guard.take() {
                            dead.terminate();
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            port = srv.port,
                            error = %err,
                            "failed to poll local whisper-server.exe child; restarting"
                        );
                        if let Some(dead) = guard.take() {
                            dead.terminate();
                        }
                    }
                }
            }
        }

        let _startup_guard = self.state.startup_lock.lock().await;

        // Re-check after acquiring startup lock in case a concurrent caller just launched it.
        {
            let mut guard = self.state.lock_running();
            if let Some(srv) = guard.as_mut() {
                if matches!(srv.child.try_wait(), Ok(None)) {
                    srv.last_used = Instant::now();
                    let port = srv.port;
                    drop(guard);
                    self.state.activity_notify.notify_waiters();
                    return Ok(port);
                }
                if let Some(dead) = guard.take() {
                    dead.terminate();
                }
            }
        }

        let cfg = &self.state.config;
        if !is_local_whisper_ready(&cfg.stt_dir, &cfg.model_file) {
            return Err(VoiceError::LocalWhisperNotInstalled);
        }

        let port = pick_free_localhost_port()?;
        let exe_path = cfg.stt_dir.join(WHISPER_SERVER_EXE_NAME);
        let model_path = cfg.stt_dir.join(&cfg.model_file);
        let language = if cfg.language.trim().is_empty() {
            DEFAULT_STT_LANGUAGE
        } else {
            cfg.language.trim()
        };
        let threads = cfg.threads.clamp(1, 16);

        let mut cmd = Command::new(&exe_path);
        cmd.current_dir(&cfg.stt_dir)
            .args([
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "-m",
            ])
            .arg(&model_path)
            .args([
                "-l",
                language,
                "--no-gpu",
                "-t",
                &threads.to_string(),
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        tracing::info!(
            port,
            model = %cfg.model_file,
            threads,
            language,
            "starting on-demand CPU-only whisper-server.exe on 127.0.0.1"
        );

        let mut child = cmd.spawn().map_err(|e| {
            VoiceError::LocalWhisperServer(format!("whisper-server.exe başlatılamadı: {e}"))
        })?;

        let job_guard = match cfg.job_binder.as_ref() {
            Some(binder) => match binder(&child) {
                Ok(guard) => Some(guard),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(VoiceError::LocalWhisperServer(format!(
                        "JobGuard bağlanamadı: {err}"
                    )));
                }
            },
            None => None,
        };

        let ready = wait_until_server_ready(&self.probe_client, &mut child, port).await;
        if let Err(err) = ready {
            let _ = child.kill();
            let _ = child.wait();
            drop(job_guard);
            return Err(err);
        }

        let now = Instant::now();
        {
            let mut guard = self.state.lock_running();
            *guard = Some(RunningWhisperServer {
                port,
                child,
                _job_guard: job_guard,
                last_used: now,
            });
        }

        spawn_idle_watchdog(Arc::clone(&self.state));
        Ok(port)
    }
}

impl Drop for LocalWhisperManager {
    fn drop(&mut self) {
        self.state.shutdown_now();
    }
}

fn pick_free_localhost_port() -> Result<u16, VoiceError> {
    let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|e| {
        VoiceError::LocalWhisperServer(format!("boş yerel port seçilemedi: {e}"))
    })?;
    let port = listener
        .local_addr()
        .map_err(|e| VoiceError::LocalWhisperServer(format!("yerel port okunamadı: {e}")))?
        .port();
    drop(listener);
    Ok(port)
}

async fn wait_until_server_ready(
    client: &reqwest::Client,
    child: &mut Child,
    port: u16,
) -> Result<(), VoiceError> {
    let deadline = Instant::now() + SERVER_STARTUP_TIMEOUT;
    let health_url = format!("http://127.0.0.1:{port}/health");

    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(VoiceError::LocalWhisperServer(format!(
                "whisper-server.exe başlangıçta kapandı (kod: {status})"
            )));
        }

        match client.get(&health_url).send().await {
            Ok(resp) if resp.status().is_success() => {
                tracing::info!(port, "local whisper-server.exe is ready (/health OK)");
                return Ok(());
            }
            Ok(resp) if resp.status().as_u16() == 404 => {
                // Older whisper-server builds without `/health` still confirm HTTP readiness.
                tracing::info!(port, "local whisper-server.exe is listening on 127.0.0.1");
                return Ok(());
            }
            Ok(_) | Err(_) => {}
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(SERVER_STARTUP_POLL_INTERVAL.min(remaining)).await;
    }

    Err(VoiceError::LocalWhisperServer(
        "whisper-server.exe 8 saniye içinde hazır olamadı".to_owned(),
    ))
}

fn spawn_idle_watchdog(state: Arc<LocalWhisperState>) {
    let idle_timeout = state.config.idle_timeout;
    if idle_timeout.is_zero() {
        return;
    }
    let rt = state
        .config
        .watchdog_runtime
        .clone()
        .or_else(|| tokio::runtime::Handle::try_current().ok());
    let Some(rt) = rt else {
        return;
    };
    if state.watchdog_active.swap(true, Ordering::AcqRel) {
        state.activity_notify.notify_waiters();
        return;
    }
    rt.spawn(async move {
        loop {
            let next_deadline = {
                let guard = state.lock_running();
                match guard.as_ref() {
                    Some(srv) => srv.last_used + idle_timeout,
                    None => {
                        state.watchdog_active.store(false, Ordering::Release);
                        return;
                    }
                }
            };

            let now = Instant::now();
            if now >= next_deadline {
                let mut guard = state.lock_running();
                let should_kill = guard.as_ref().is_some_and(|srv| {
                    Instant::now().duration_since(srv.last_used) >= idle_timeout
                });
                if should_kill {
                    if let Some(srv) = guard.take() {
                        tracing::info!(
                            port = srv.port,
                            idle_secs = idle_timeout.as_secs(),
                            "local whisper-server.exe idle timeout reached; shutting down for 0% RAM/CPU"
                        );
                        drop(guard);
                        srv.terminate();
                    }
                    state.watchdog_active.store(false, Ordering::Release);
                    return;
                }
                continue;
            }

            let sleep_for = next_deadline.saturating_duration_since(now);
            tokio::select! {
                () = tokio::time::sleep(sleep_for) => {}
                () = state.activity_notify.notified() => {}
            }
        }
    });
}

#[derive(Debug, Deserialize)]
struct LocalInferenceResponse {
    text: String,
}

/// Normalizes text for exact Turkish-safe hallucination comparison (handles `'İ' -> 'i'`,
/// strips combining dot accents and punctuation, and collapses whitespace).
fn normalize_turkish_hallucination_key(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;

    for ch in text.chars() {
        if ch == 'İ' {
            out.push('i');
            prev_space = false;
            continue;
        }
        for lc in ch.to_lowercase() {
            if lc == '\u{0307}' {
                continue;
            }
            if lc.is_alphanumeric() {
                out.push(lc);
                prev_space = false;
            } else if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        }
    }

    out.trim_end().to_owned()
}

/// Cleans `whisper-server.exe` transcripts by removing `[BLANK_AUDIO]`, bracketed/parenthesized
/// non-speech artifacts (e.g. `[SILENCE]`, `(müzik)`, `( )`), wake-phrase prefixes, and known
/// Turkish/English Whisper silence hallucinations.
#[must_use]
pub fn clean_local_whisper_transcript(raw: &str) -> String {
    let stripped = strip_bracketed_noise(raw);
    let collapsed = collapse_whitespace(&stripped);
    if collapsed.is_empty() {
        return String::new();
    }
    let without_wake = strip_leading_wake_phrase(&collapsed);
    let filtered = filter_whisper_hallucination(&without_wake);
    if filtered.is_empty() {
        return String::new();
    }
    let normalized = normalize_turkish_hallucination_key(&filtered);
    if normalized.is_empty() {
        return String::new();
    }
    for phrase in LOCAL_WHISPER_TR_HALLUCINATIONS {
        if normalized == normalize_turkish_hallucination_key(phrase) {
            tracing::debug!(
                raw = %raw.trim(),
                matched = phrase,
                "filtered local Whisper Turkish silence hallucination"
            );
            return String::new();
        }
    }
    filtered
}

fn strip_bracketed_noise(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut square_depth: usize = 0;
    let mut paren_depth: usize = 0;

    for ch in input.chars() {
        match ch {
            '[' => {
                square_depth = square_depth.saturating_add(1);
            }
            ']' => {
                if square_depth > 0 {
                    square_depth -= 1;
                    out.push(' ');
                }
            }
            '(' => {
                paren_depth = paren_depth.saturating_add(1);
            }
            ')' => {
                if paren_depth > 0 {
                    paren_depth -= 1;
                    out.push(' ');
                }
            }
            _ if square_depth == 0 && paren_depth == 0 => {
                out.push(ch);
            }
            _ => {}
        }
    }
    out
}

fn collapse_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for word in input.split_whitespace() {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Local offline [`SttProvider`] communicating with `whisper-server.exe` over `127.0.0.1`.
#[derive(Clone, Debug)]
pub struct LocalWhisperStt {
    manager: Arc<LocalWhisperManager>,
    client: reqwest::Client,
}

impl LocalWhisperStt {
    /// Creates a new [`LocalWhisperStt`] bound to an on-demand [`LocalWhisperManager`].
    ///
    /// Forces HTTP/1.1 with idle connection pooling disabled (`pool_max_idle_per_host(0)`) so
    /// stale keep-alive sockets on `whisper-server`'s `cpp-httplib` never cause connection drops.
    #[must_use]
    pub fn new(manager: Arc<LocalWhisperManager>) -> Self {
        let client = reqwest::Client::builder()
            .timeout(LOCAL_INFERENCE_TIMEOUT)
            .http1_only()
            .pool_max_idle_per_host(0)
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { manager, client }
    }

    fn build_inference_form(wav_bytes: Vec<u8>, language: &str) -> Result<Form, VoiceError> {
        let file_part = Part::bytes(wav_bytes)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|e| VoiceError::Http(e.to_string()))?;

        Ok(Form::new()
            .part("file", file_part)
            .text("temperature", "0.0")
            .text("temperature_inc", "0.0")
            .text("response_format", "json")
            .text("language", language.to_owned())
            .text("prompt", LOCAL_WHISPER_TR_PROMPT.to_owned()))
    }

    async fn send_inference_request(
        &self,
        port: u16,
        form: Form,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let url = format!("http://127.0.0.1:{port}/inference");
        self.client
            .post(&url)
            .header(reqwest::header::CONNECTION, "close")
            .multipart(form)
            .send()
            .await
    }
}

impl SttProvider for LocalWhisperStt {
    async fn transcribe(&self, pcm_16k: &[f32]) -> Result<String, VoiceError> {
        if pcm_16k.is_empty() {
            return Err(VoiceError::EmptyAudio);
        }

        let wav_bytes = encode_pcm16_wav(pcm_16k)?;
        let language = {
            let l = self.manager.config().language.trim();
            if l.is_empty() {
                DEFAULT_STT_LANGUAGE.to_owned()
            } else {
                l.to_owned()
            }
        };

        let port = self.manager.ensure_running().await?;
        let first_form = Self::build_inference_form(wav_bytes.clone(), &language)?;

        let response = match self.send_inference_request(port, first_form).await {
            Ok(resp) => resp,
            Err(first_err) => {
                tracing::warn!(
                    port,
                    error = %first_err,
                    "local whisper /inference connection failed; restarting server for single retry"
                );
                let retry_port = self.manager.restart().await?;
                let retry_form = Self::build_inference_form(wav_bytes, &language)?;
                self.send_inference_request(retry_port, retry_form)
                    .await
                    .map_err(|retry_err| {
                        VoiceError::Http(format!("yerel Whisper isteği başarısız: {retry_err}"))
                    })?
            }
        };

        self.manager.mark_used();

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| VoiceError::Http(e.to_string()))?;

        if !status.is_success() {
            let trimmed = body.trim();
            let message = if trimmed.is_empty() {
                status
                    .canonical_reason()
                    .unwrap_or("unknown error")
                    .to_owned()
            } else {
                trimmed.to_owned()
            };
            return Err(VoiceError::ApiError {
                status: status.as_u16(),
                message,
            });
        }

        let raw_text = serde_json::from_str::<LocalInferenceResponse>(&body)
            .map(|r| r.text)
            .unwrap_or(body);

        let cleaned = clean_local_whisper_transcript(&raw_text);
        tracing::debug!(
            raw = %raw_text.trim(),
            cleaned = %cleaned,
            "local whisper transcript"
        );

        Ok(cleaned)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_local_whisper_strips_blank_audio_brackets_wake_phrase_and_hallucinations() {
        assert_eq!(clean_local_whisper_transcript("[BLANK_AUDIO]"), "");
        assert_eq!(clean_local_whisper_transcript("  [BLANK_AUDIO]  ( ) "), "");
        assert_eq!(
            clean_local_whisper_transcript("[müzik] Hey Veil, ekran parlaklığını yüzde elli yap (sessizlik)"),
            "ekran parlaklığını yüzde elli yap"
        );
        for hallucination in [
            "Teşekkür ederim.",
            "TEŞEKKÜRLER!",
            "İzlediğiniz için teşekkürler.",
            "İzlediğiniz için teşekkür ederim!",
            "Abone olmayı unutmayın.",
            "Altyazı M.K.",
            "Beğenmeyi unutmayın!",
        ] {
            assert_eq!(
                clean_local_whisper_transcript(hallucination),
                "",
                "expected Turkish hallucination '{hallucination}' to be filtered"
            );
        }
        assert_eq!(
            clean_local_whisper_transcript("Teşekkür ederim, sesi kıs"),
            "Teşekkür ederim, sesi kıs"
        );
        assert_eq!(
            clean_local_whisper_transcript("Saat kaç?"),
            "Saat kaç?"
        );
    }

    #[test]
    fn safe_extract_filter_allows_only_whisper_server_and_runtime_dlls() {
        assert_eq!(
            safe_extract_file_name("Release/whisper-server.exe").as_deref(),
            Some("whisper-server.exe")
        );
        assert_eq!(
            safe_extract_file_name("Release/ggml-cpu-haswell.dll").as_deref(),
            Some("ggml-cpu-haswell.dll")
        );
        assert_eq!(
            safe_extract_file_name("Release/whisper.dll").as_deref(),
            Some("whisper.dll")
        );
        assert_eq!(safe_extract_file_name("Release/test-vad-full.exe"), None);
        assert_eq!(safe_extract_file_name("Release/SDL2.dll"), None);
        assert_eq!(safe_extract_file_name("../whisper-server.exe"), None);
        assert_eq!(safe_extract_file_name("Release/"), None);
    }

    #[tokio::test]
    async fn manager_is_strictly_lazy_and_reports_not_installed_when_missing() {
        let unique = std::env::temp_dir().join(format!(
            "veilx_local_whisper_missing_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique);

        let manager = LocalWhisperManager::new(LocalWhisperManagerConfig {
            stt_dir: unique.clone(),
            ..LocalWhisperManagerConfig::default()
        });
        assert!(!manager.is_running());
        assert!(!is_local_whisper_ready(&unique, "ggml-small-q5_1.bin"));

        let err = manager.ensure_running().await;
        assert!(matches!(err, Err(VoiceError::LocalWhisperNotInstalled)));
        assert!(!manager.is_running());
    }
}
