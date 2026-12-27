#![forbid(unsafe_code)]

//! On-device, offline VeilX Bilge-9B Vulkan LLM runner (`llama-server.exe` + GGUF) with
//! atomic verified downloader, disk-space pre-check, zero-idle startup, Vulkan->CPU fallback,
//! idle VRAM reclamation, and instant game-mode VRAM unloading.
//!
//! Architecture & invariants:
//! - `#![forbid(unsafe_code)]` — zero `unsafe`, zero C/C++/CMake build dependencies.
//! - Strictly lazy: [`LocalLlmManager::new`] NEVER spawns `llama-server.exe` at app startup.
//! - Always binds strictly to `127.0.0.1:<ephemeral_port>` with `--no-webui`, `CREATE_NO_WINDOW`,
//!   and an injected OS `JobGuard` (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
//! - Uses HTTP/1.1 with `pool_max_idle_per_host(0)`, `no_proxy()`, `Connection: close`,
//!   `try_wait()` dead-child detection, and single-retry automatic server restart.

use std::fmt;
use std::fs;
use std::io::{self, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::Notify;
use veil_core::parse_assistant_response;

use crate::assistant::{
    build_builtin_chat_request_body, extract_openai_message_content, AssistantCallSuccess,
    AssistantTestResult,
};

/// Verified default Bilge-9B v4.1 GGUF filename stored under `%LOCALAPPDATA%\VeilX\models\llm\`.
pub const DEFAULT_GGUF_FILE_NAME: &str = "VeilX-Assistant-9B-v4.1-Q4_K_M.gguf";

/// Verified Hugging Face direct download URL for `VeilX-Assistant-9B-v4.1-Q4_K_M.gguf`.
pub const DEFAULT_GGUF_URL: &str =
    "https://huggingface.co/criyus/VeilX-Assistant-9B/resolve/main/VeilX-Assistant-9B-v4.1-Q4_K_M.gguf";

/// Exact byte size of `VeilX-Assistant-9B-v4.1-Q4_K_M.gguf` (~5.5 GB).
pub const DEFAULT_GGUF_BYTES: u64 = 5_531_046_688;

/// Verified SHA-256 digest (lowercase hex) of `VeilX-Assistant-9B-v4.1-Q4_K_M.gguf`.
pub const DEFAULT_GGUF_SHA256: &str =
    "9c35c90240f85df9016f6eeab3282e9c1d381b161320b3ad6166e5af690999eb";

/// Official `ggml-org/llama.cpp` Windows x64 Vulkan release archive (`b13722`).
pub const LLAMA_SERVER_ZIP_URL: &str =
    "https://github.com/ggml-org/llama.cpp/releases/download/b13722/llama-b13722-bin-win-vulkan-x64.zip";

/// Exact byte size of `llama-b13722-bin-win-vulkan-x64.zip` (~31.2 MB).
pub const LLAMA_SERVER_ZIP_BYTES: u64 = 31_191_856;

/// Verified SHA-256 digest (lowercase hex) of `llama-b13722-bin-win-vulkan-x64.zip`.
pub const LLAMA_SERVER_ZIP_SHA256: &str =
    "03eadf1a6bc1f74342bed0d1d02b91332917dd6b9ce863d899d167d8ce8aa264";

/// Executable filename extracted into `%LOCALAPPDATA%\VeilX\models\llm\`.
pub const LLAMA_SERVER_EXE_NAME: &str = "llama-server.exe";

/// Core runtime DLLs required by `llama-server.exe` Vulkan (`b13722`) alongside `ggml-cpu-*.dll`.
pub const LLAMA_REQUIRED_DLLS: [&str; 9] = [
    "llama-server-impl.dll",
    "llama-common.dll",
    "llama.dll",
    "ggml.dll",
    "ggml-base.dll",
    "ggml-vulkan.dll",
    "ggml-rpc.dll",
    "mtmd.dll",
    "libomp.dll",
];

/// Minimum required free disk space (6.5 GB) before starting a full Bilge-9B GGUF download.
pub const MIN_FREE_DISK_BYTES_FULL_INSTALL: u64 = 6_500_000_000;

/// Minimum required free disk space (200 MB) when only downloading `llama-server.exe` Vulkan
/// runtime for a user-supplied custom `.gguf` file.
pub const MIN_FREE_DISK_BYTES_RUNTIME_ONLY: u64 = 200_000_000;

/// Minimum plausible size for a valid local GGUF model file (50 MB).
const MIN_VALID_GGUF_BYTES: u64 = 50_000_000;

/// Maximum time to wait for `llama-server.exe /health` to finish loading the 9B model (20s).
const SERVER_STARTUP_TIMEOUT: Duration = Duration::from_secs(20);

/// Poll interval while waiting for `/health` (`503 Loading model` -> `200 OK`).
const SERVER_STARTUP_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// Sentinel error message returned when built-in binaries or GGUF model are missing.
pub const LOCAL_LLM_NOT_INSTALLED_ERR: &str =
    "Dahili asistan modeli kurulu değil. Ayarlar > Asistan'dan indirin.";

/// Sentinel error message returned when the user cancels an in-flight download.
pub const LOCAL_LLM_DOWNLOAD_CANCELLED_ERR: &str = "İndirme iptal edildi.";

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// Optional OS-level child process guard binder (e.g., `veil_win32::JobGuard::for_child`)
/// injected by the composition root so `veil-stats` stays `#![forbid(unsafe_code)]` and
/// independent of `veil-win32`.
pub type LlmChildJobBinder =
    Arc<dyn Fn(&Child) -> Result<Box<dyn Send + Sync>, String> + Send + Sync>;

/// Live progress snapshot emitted during built-in LLM download & installation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalLlmDownloadProgress {
    /// Plain Turkish status label for the active step.
    pub stage: String,
    /// Combined downloaded bytes so far across required assets.
    pub downloaded_bytes: u64,
    /// Combined expected bytes across required assets.
    pub total_bytes: u64,
    /// Clamped progress percentage `0..=100`.
    pub percent: u8,
}

/// Resolves the standard built-in LLM directory (`%LOCALAPPDATA%\VeilX\models\llm\`).
#[must_use]
pub fn default_llm_models_dir() -> PathBuf {
    if let Ok(override_dir) = std::env::var("VEILX_LLM_MODELS_DIR") {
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
                .join("llm");
        }
    }
    PathBuf::from("models").join("llm")
}

/// Resolves the active `.gguf` file path (custom user path if configured, else default Bilge-9B).
#[must_use]
pub fn resolve_active_gguf_path(llm_dir: &Path, custom_gguf_path: Option<&str>) -> PathBuf {
    if let Some(custom) = custom_gguf_path.map(str::trim).filter(|s| !s.is_empty()) {
        return PathBuf::from(custom);
    }
    llm_dir.join(DEFAULT_GGUF_FILE_NAME)
}

/// Returns `true` if `llama-server.exe` and all required Vulkan + CPU DLLs exist in `llm_dir`.
#[must_use]
pub fn is_llama_server_installed(llm_dir: &Path) -> bool {
    let exe_ok = fs::metadata(llm_dir.join(LLAMA_SERVER_EXE_NAME))
        .is_ok_and(|m| m.is_file() && m.len() > 0);
    if !exe_ok {
        return false;
    }
    for dll in LLAMA_REQUIRED_DLLS {
        let ok = fs::metadata(llm_dir.join(dll)).is_ok_and(|m| m.is_file() && m.len() > 0);
        if !ok {
            return false;
        }
    }
    fs::read_dir(llm_dir).ok().is_some_and(|entries| {
        entries.flatten().any(|entry| {
            let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
            lower.starts_with("ggml-cpu-")
                && lower.ends_with(".dll")
                && entry.metadata().is_ok_and(|m| m.is_file() && m.len() > 0)
        })
    })
}

/// Returns `true` if both `llama-server.exe` (+ Vulkan/CPU DLLs) and the active `.gguf` model
/// file exist and are large enough to be valid.
#[must_use]
pub fn is_local_llm_ready(llm_dir: &Path, custom_gguf_path: Option<&str>) -> bool {
    if !is_llama_server_installed(llm_dir) {
        return false;
    }
    let gguf_path = resolve_active_gguf_path(llm_dir, custom_gguf_path);
    fs::metadata(gguf_path).is_ok_and(|m| m.is_file() && m.len() >= MIN_VALID_GGUF_BYTES)
}

/// Validates that `available_bytes` meets the required threshold before starting a download.
pub fn check_required_disk_space(
    available_bytes: Option<u64>,
    need_default_gguf: bool,
) -> Result<(), String> {
    let required = if need_default_gguf {
        MIN_FREE_DISK_BYTES_FULL_INSTALL
    } else {
        MIN_FREE_DISK_BYTES_RUNTIME_ONLY
    };
    if let Some(avail) = available_bytes {
        if avail < required {
            if need_default_gguf {
                let avail_gb = (avail as f64) / 1_000_000_000.0;
                return Err(format!(
                    "Yetersiz disk alanı: En az 6,5 GB boş alan gerekli (mevcut: {avail_gb:.1} GB)."
                ));
            }
            let avail_mb = avail / (1024 * 1024);
            return Err(format!(
                "Yetersiz disk alanı: Çalışma motoru için en az 200 MB boş alan gerekli (mevcut: {avail_mb} MB)."
            ));
        }
    }
    Ok(())
}

/// Filters entries inside `llama-*-bin-win-vulkan-x64.zip` to extract only `llama-server.exe`
/// and its required runtime DLLs flat into `llm_dir` (strictly blocking Zip Slip paths).
fn safe_extract_llama_file_name(entry_name: &str) -> Option<String> {
    if entry_name.contains("..") || entry_name.ends_with('/') || entry_name.ends_with('\\') {
        return None;
    }
    let file_name = entry_name.rsplit(['/', '\\']).next()?.trim();
    if file_name.is_empty() || file_name.contains(':') {
        return None;
    }
    let lower = file_name.to_ascii_lowercase();
    let wanted = lower == LLAMA_SERVER_EXE_NAME
        || LLAMA_REQUIRED_DLLS.iter().any(|dll| lower == *dll)
        || (lower.starts_with("ggml-cpu-") && lower.ends_with(".dll"));
    wanted.then(|| file_name.to_owned())
}

/// Removes VeilX-managed LLM binaries, DLLs, `.part`/`.zip` files, and the default downloaded
/// `.gguf` inside `llm_dir`. Never deletes external user-selected `.gguf` files outside `llm_dir`.
pub fn remove_local_llm_files(llm_dir: &Path) -> Result<(), String> {
    if !llm_dir.exists() {
        return Ok(());
    }
    let entries = fs::read_dir(llm_dir)
        .map_err(|e| format!("LLM klasörü okunamadı '{}': {e}", llm_dir.display()))?;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let lower = entry.file_name().to_string_lossy().to_ascii_lowercase();
        let removable = lower.ends_with(".gguf")
            || lower.ends_with(".part")
            || lower.ends_with(".zip")
            || lower == LLAMA_SERVER_EXE_NAME
            || LLAMA_REQUIRED_DLLS.iter().any(|dll| lower == *dll)
            || (lower.starts_with("ggml-cpu-") && lower.ends_with(".dll"));
        if removable {
            fs::remove_file(&path)
                .map_err(|e| format!("Dosya silinemedi '{}': {e}", path.display()))?;
        }
    }
    Ok(())
}

/// Downloads and verifies `llama-server.exe` (Vulkan x64) and—unless `custom_gguf_path` points to
/// an existing valid `.gguf` file—the default `VeilX-Assistant-9B-v4.1-Q4_K_M.gguf` model atomically
/// (`.part` -> rename), with upfront disk-space verification, SHA-256 verification, live progress,
/// and instant cancellation support.
pub async fn download_local_llm_assets<F>(
    llm_dir: &Path,
    custom_gguf_path: Option<&str>,
    available_disk_bytes: Option<u64>,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<(), String>
where
    F: FnMut(LocalLlmDownloadProgress),
{
    if cancel.load(Ordering::Relaxed) {
        return Err(LOCAL_LLM_DOWNLOAD_CANCELLED_ERR.to_owned());
    }

    let custom_clean = custom_gguf_path
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(custom) = custom_clean {
        let ok = fs::metadata(custom).is_ok_and(|m| m.is_file() && m.len() >= MIN_VALID_GGUF_BYTES);
        if !ok {
            return Err("Seçilen .gguf dosyası bulunamadı veya geçersiz.".to_owned());
        }
    }

    let need_server = !is_llama_server_installed(llm_dir);
    let default_gguf_dest = llm_dir.join(DEFAULT_GGUF_FILE_NAME);
    let need_default_gguf = custom_clean.is_none()
        && !fs::metadata(&default_gguf_dest)
            .is_ok_and(|m| m.is_file() && m.len() == DEFAULT_GGUF_BYTES);

    if !need_server && !need_default_gguf {
        let done_bytes = if custom_clean.is_some() {
            LLAMA_SERVER_ZIP_BYTES
        } else {
            DEFAULT_GGUF_BYTES
        };
        on_progress(LocalLlmDownloadProgress {
            stage: "Hazır".to_owned(),
            downloaded_bytes: done_bytes,
            total_bytes: done_bytes,
            percent: 100,
        });
        return Ok(());
    }

    // Fail fast BEFORE creating files or hitting the network if free space is insufficient.
    check_required_disk_space(available_disk_bytes, need_default_gguf)?;

    fs::create_dir_all(llm_dir)
        .map_err(|e| format!("LLM klasörü oluşturulamadı '{}': {e}", llm_dir.display()))?;

    let total_bytes = (if need_server {
        LLAMA_SERVER_ZIP_BYTES
    } else {
        0
    })
    .saturating_add(if need_default_gguf {
        DEFAULT_GGUF_BYTES
    } else {
        0
    });

    let client = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(20))
        .timeout(Duration::from_secs(7_200))
        .user_agent("VeilX-LocalLlm/0.5")
        .build()
        .map_err(|e| format!("HTTP istemcisi başlatılamadı: {e}"))?;

    let mut base_downloaded: u64 = 0;

    if need_server {
        let zip_part = llm_dir.join("llama-vulkan-x64.zip.part");
        let zip_dest = llm_dir.join("llama-vulkan-x64.zip");

        let dl_res = stream_download_verified(
            &client,
            LLAMA_SERVER_ZIP_URL,
            &zip_part,
            &zip_dest,
            LLAMA_SERVER_ZIP_SHA256,
            LLAMA_SERVER_ZIP_BYTES,
            "Vulkan motoru indiriliyor...",
            base_downloaded,
            total_bytes,
            &cancel,
            &mut on_progress,
        )
        .await;

        if let Err(err) = dl_res {
            let _ = fs::remove_file(&zip_part);
            let _ = fs::remove_file(&zip_dest);
            return Err(err);
        }

        base_downloaded = base_downloaded.saturating_add(LLAMA_SERVER_ZIP_BYTES);

        on_progress(LocalLlmDownloadProgress {
            stage: "Vulkan motoru çıkarılıyor...".to_owned(),
            downloaded_bytes: base_downloaded.min(total_bytes),
            total_bytes,
            percent: compute_percent(base_downloaded, total_bytes),
        });

        let zip_for_extract = zip_dest.clone();
        let dir_for_extract = llm_dir.to_path_buf();
        let extract_res = tokio::task::spawn_blocking(move || {
            extract_llama_server_zip(&zip_for_extract, &dir_for_extract)
        })
        .await
        .map_err(|e| format!("Arşiv çıkarma görevi başarısız: {e}"))?;

        let _ = fs::remove_file(&zip_dest);
        extract_res?;

        if !is_llama_server_installed(llm_dir) {
            return Err(
                "llama-server.exe veya Vulkan DLL dosyaları arşivden çıkarılamadı.".to_owned(),
            );
        }
    }

    if need_default_gguf {
        let gguf_part = llm_dir.join(format!("{DEFAULT_GGUF_FILE_NAME}.part"));
        let dl_res = stream_download_verified(
            &client,
            DEFAULT_GGUF_URL,
            &gguf_part,
            &default_gguf_dest,
            DEFAULT_GGUF_SHA256,
            DEFAULT_GGUF_BYTES,
            "VeilX Bilge-9B modeli indiriliyor...",
            base_downloaded,
            total_bytes,
            &cancel,
            &mut on_progress,
        )
        .await;

        if let Err(err) = dl_res {
            let _ = fs::remove_file(&gguf_part);
            return Err(err);
        }
    }

    on_progress(LocalLlmDownloadProgress {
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
    expected_bytes: u64,
    stage_label: &str,
    base_downloaded: u64,
    total_bytes: u64,
    cancel: &AtomicBool,
    on_progress: &mut F,
) -> Result<(), String>
where
    F: FnMut(LocalLlmDownloadProgress),
{
    if cancel.load(Ordering::Relaxed) {
        return Err(LOCAL_LLM_DOWNLOAD_CANCELLED_ERR.to_owned());
    }

    on_progress(LocalLlmDownloadProgress {
        stage: stage_label.to_owned(),
        downloaded_bytes: base_downloaded.min(total_bytes),
        total_bytes,
        percent: compute_percent(base_downloaded, total_bytes),
    });

    let mut response = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("İndirme başlatılamadı: {e}"))?;

    let status = response.status();
    if !status.is_success() {
        return Err(format!("İndirme sunucusu HTTP {} döndü.", status.as_u16()));
    }

    let mut file = fs::File::create(part_path)
        .map_err(|e| format!("Geçici dosya oluşturulamadı '{}': {e}", part_path.display()))?;

    let mut hasher = Sha256::new();
    let mut file_downloaded: u64 = 0;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|e| format!("İndirme bağlantısı kesildi: {e}"))?
    {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = fs::remove_file(part_path);
            return Err(LOCAL_LLM_DOWNLOAD_CANCELLED_ERR.to_owned());
        }

        file.write_all(&chunk)
            .map_err(|e| format!("Disk yazma hatası: {e}"))?;
        hasher.update(&chunk);
        file_downloaded = file_downloaded.saturating_add(chunk.len() as u64);

        if last_emit.elapsed() >= Duration::from_millis(150) {
            let combined = base_downloaded.saturating_add(file_downloaded);
            let effective_total = total_bytes.max(combined);
            on_progress(LocalLlmDownloadProgress {
                stage: stage_label.to_owned(),
                downloaded_bytes: combined,
                total_bytes: effective_total,
                percent: compute_percent(combined, effective_total),
            });
            last_emit = Instant::now();
        }
    }

    file.flush()
        .map_err(|e| format!("Disk yazma tamamlanamadı: {e}"))?;
    drop(file);

    if cancel.load(Ordering::Relaxed) {
        let _ = fs::remove_file(part_path);
        return Err(LOCAL_LLM_DOWNLOAD_CANCELLED_ERR.to_owned());
    }

    if file_downloaded != expected_bytes {
        let _ = fs::remove_file(part_path);
        return Err(format!(
            "Dosya boyutu uyuşmuyor (beklenen {expected_bytes}, indirilen {file_downloaded})."
        ));
    }

    on_progress(LocalLlmDownloadProgress {
        stage: "Doğrulanıyor...".to_owned(),
        downloaded_bytes: base_downloaded.saturating_add(file_downloaded).min(total_bytes),
        total_bytes,
        percent: compute_percent(
            base_downloaded.saturating_add(file_downloaded),
            total_bytes,
        ),
    });

    let digest = hasher.finalize();
    if !verify_sha256_hex(digest.as_slice(), expected_sha256) {
        let _ = fs::remove_file(part_path);
        return Err("Dosya bütünlük (SHA-256) doğrulaması başarısız.".to_owned());
    }

    atomic_replace_file(part_path, dest_path)?;
    Ok(())
}

fn verify_sha256_hex(actual_digest: &[u8], expected_hex: &str) -> bool {
    let expected = expected_hex.trim();
    if expected.len() != actual_digest.len().saturating_mul(2) {
        return false;
    }
    let actual_hex = hex::encode(actual_digest);
    actual_hex
        .as_bytes()
        .iter()
        .zip(expected.as_bytes().iter())
        .fold(0u8, |diff, (&a, &b)| {
            diff | (a.to_ascii_lowercase() ^ b.to_ascii_lowercase())
        })
        == 0
}

fn extract_llama_server_zip(zip_path: &Path, llm_dir: &Path) -> Result<(), String> {
    let zip_file = fs::File::open(zip_path).map_err(|e| format!("Arşiv açılamadı: {e}"))?;
    let mut archive =
        zip::ZipArchive::new(zip_file).map_err(|e| format!("Geçersiz ZIP arşivi: {e}"))?;

    let mut extracted_count: usize = 0;
    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Arşiv girişi okunamadı: {e}"))?;
        let Ok(raw_name) = entry.name() else {
            continue;
        };
        let Some(target_name) = safe_extract_llama_file_name(raw_name.as_ref()) else {
            continue;
        };

        let part_path = llm_dir.join(format!("{target_name}.part"));
        let dest_path = llm_dir.join(&target_name);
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
            return Err(format!("'{target_name}' çıkarılamadı: {err}"));
        }

        atomic_replace_file(&part_path, &dest_path)?;
        extracted_count = extracted_count.saturating_add(1);
    }

    if extracted_count == 0 {
        return Err("ZIP arşivinde llama-server.exe bulunamadı.".to_owned());
    }
    Ok(())
}

fn atomic_replace_file(part_path: &Path, dest_path: &Path) -> Result<(), String> {
    if dest_path.exists() {
        let _ = fs::remove_file(dest_path);
    }
    fs::rename(part_path, dest_path).map_err(|e| {
        let _ = fs::remove_file(part_path);
        format!("Atomik taşıma başarısız '{}': {e}", dest_path.display())
    })
}

fn compute_percent(downloaded: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    let pct = downloaded.saturating_mul(100) / total;
    u8::try_from(pct.min(100)).unwrap_or(100)
}

/// Runtime configuration for [`LocalLlmManager`].
#[derive(Clone)]
pub struct LocalLlmManagerConfig {
    /// Directory containing `llama-server.exe`, Vulkan DLLs, and default `.gguf`.
    pub llm_dir: PathBuf,
    /// Optional user-selected external `.gguf` file path.
    pub custom_gguf_path: Option<String>,
    /// Seconds of inactivity before terminating `llama-server.exe` to free 100% VRAM/RAM.
    pub idle_timeout: Duration,
    /// Desired GPU layer offload count (`99` = all layers via Vulkan; auto-falls back to `0` CPU).
    pub gpu_layers: i32,
    /// Optional OS Job Object binder (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).
    pub job_binder: Option<LlmChildJobBinder>,
    /// Multi-threaded Tokio runtime handle used for the zero-CPU idle shutdown watchdog.
    pub watchdog_runtime: Option<tokio::runtime::Handle>,
}

impl fmt::Debug for LocalLlmManagerConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalLlmManagerConfig")
            .field("llm_dir", &self.llm_dir)
            .field("custom_gguf_path", &self.custom_gguf_path)
            .field("idle_timeout", &self.idle_timeout)
            .field("gpu_layers", &self.gpu_layers)
            .field("has_job_binder", &self.job_binder.is_some())
            .field("has_watchdog_runtime", &self.watchdog_runtime.is_some())
            .finish()
    }
}

impl Default for LocalLlmManagerConfig {
    fn default() -> Self {
        Self {
            llm_dir: default_llm_models_dir(),
            custom_gguf_path: None,
            idle_timeout: Duration::from_secs(300),
            gpu_layers: 99,
            job_binder: None,
            watchdog_runtime: None,
        }
    }
}

struct RunningLlamaServer {
    port: u16,
    child: Child,
    _job_guard: Option<Box<dyn Send + Sync>>,
    last_used: Instant,
    using_gpu: bool,
}

impl RunningLlamaServer {
    fn terminate(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        drop(self._job_guard);
    }
}

struct LocalLlmState {
    config: Mutex<LocalLlmManagerConfig>,
    running: Mutex<Option<RunningLlamaServer>>,
    startup_lock: tokio::sync::Mutex<()>,
    activity_notify: Notify,
    watchdog_active: AtomicBool,
}

impl LocalLlmState {
    fn lock_config(&self) -> std::sync::MutexGuard<'_, LocalLlmManagerConfig> {
        match self.config.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn lock_running(&self) -> std::sync::MutexGuard<'_, Option<RunningLlamaServer>> {
        match self.running.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn shutdown_now(&self, reason: &str) {
        let existing = self.lock_running().take();
        if let Some(srv) = existing {
            tracing::info!(
                port = srv.port,
                reason,
                "shutting down built-in llama-server.exe (VRAM & RAM reclaimed)"
            );
            srv.terminate();
        }
        self.activity_notify.notify_waiters();
    }
}

/// Manages the on-demand lifecycle and VRAM budget of `llama-server.exe` on `127.0.0.1`.
///
/// Strictly lazy: never launches on startup (0% boot CPU, 0 VRAM). Automatically unloads
/// after `idle_timeout` or when a fullscreen game triggers `unload_for_game()`, and seamlessly
/// restarts on the next manual assistant command.
pub struct LocalLlmManager {
    state: Arc<LocalLlmState>,
    probe_client: reqwest::Client,
    chat_client: reqwest::Client,
}

impl fmt::Debug for LocalLlmManager {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LocalLlmManager")
            .field("is_running", &self.is_running())
            .finish()
    }
}

impl LocalLlmManager {
    /// Creates a stopped [`LocalLlmManager`]. Does NOT spawn `llama-server.exe`.
    #[must_use]
    pub fn new(config: LocalLlmManagerConfig) -> Self {
        let probe_client = reqwest::Client::builder()
            .timeout(Duration::from_millis(750))
            .http1_only()
            .pool_max_idle_per_host(0)
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let chat_client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .http1_only()
            .pool_max_idle_per_host(0)
            .no_proxy()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            state: Arc::new(LocalLlmState {
                config: Mutex::new(config),
                running: Mutex::new(None),
                startup_lock: tokio::sync::Mutex::new(()),
                activity_notify: Notify::new(),
                watchdog_active: AtomicBool::new(false),
            }),
            probe_client,
            chat_client,
        }
    }

    /// Updates runtime configuration (custom GGUF path, idle timeout, GPU layers). If the model
    /// path or GPU offload changes while a server is running, shuts down the old process cleanly.
    pub fn update_config(&self, next: LocalLlmManagerConfig) {
        let needs_restart = {
            let mut cfg = self.state.lock_config();
            let changed = cfg.llm_dir != next.llm_dir
                || cfg.custom_gguf_path != next.custom_gguf_path
                || cfg.gpu_layers != next.gpu_layers;
            *cfg = next;
            changed
        };
        if needs_restart {
            self.state.shutdown_now("config_changed");
        } else {
            self.state.activity_notify.notify_waiters();
        }
    }

    /// Returns a snapshot of the current manager configuration.
    #[must_use]
    pub fn config_snapshot(&self) -> LocalLlmManagerConfig {
        self.state.lock_config().clone()
    }

    /// Returns `true` if `llama-server.exe` is currently loaded and alive in memory.
    #[must_use]
    pub fn is_running(&self) -> bool {
        let mut guard = self.state.lock_running();
        if let Some(srv) = guard.as_mut() {
            match srv.child.try_wait() {
                Ok(None) => return true,
                Ok(Some(_)) | Err(_) => {
                    if let Some(dead) = guard.take() {
                        dead.terminate();
                    }
                }
            }
        }
        false
    }

    /// Returns `true` if the active server is running with GPU offloading (`-ngl > 0`).
    #[must_use]
    pub fn is_using_gpu(&self) -> bool {
        self.state
            .lock_running()
            .as_ref()
            .is_some_and(|srv| srv.using_gpu)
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

    /// Immediately terminates `llama-server.exe` so 100% of VRAM and RAM are reclaimed.
    pub fn shutdown(&self) {
        self.state.shutdown_now("explicit_shutdown");
    }

    /// Immediately unloads `llama-server.exe` when a fullscreen game (`GameStrip`) activates.
    pub fn unload_for_game(&self) {
        self.state.shutdown_now("game_strip_vram_unload");
    }

    /// Restarts `llama-server.exe` cleanly (terminating any dead/stale process first).
    pub async fn restart(&self) -> Result<(u16, bool), String> {
        self.state.shutdown_now("restart");
        self.ensure_running().await
    }

    /// Ensures `llama-server.exe` is running on a free `127.0.0.1` port and returns `(port, using_gpu)`.
    ///
    /// - Checks `try_wait()` on every call so an exited/crashed server is restarted cleanly.
    /// - If Vulkan startup fails with `gpu_layers > 0`, automatically falls back to `-ngl 0` (CPU).
    pub async fn ensure_running(&self) -> Result<(u16, bool), String> {
        // Fast path: reuse alive server.
        {
            let mut guard = self.state.lock_running();
            if let Some(srv) = guard.as_mut() {
                match srv.child.try_wait() {
                    Ok(None) => {
                        srv.last_used = Instant::now();
                        let res = (srv.port, srv.using_gpu);
                        drop(guard);
                        self.state.activity_notify.notify_waiters();
                        return Ok(res);
                    }
                    Ok(Some(status)) => {
                        tracing::warn!(
                            port = srv.port,
                            exit_status = %status,
                            "built-in llama-server.exe exited unexpectedly; restarting"
                        );
                        if let Some(dead) = guard.take() {
                            dead.terminate();
                        }
                    }
                    Err(err) => {
                        tracing::warn!(
                            port = srv.port,
                            error = %err,
                            "failed to poll built-in llama-server.exe; restarting"
                        );
                        if let Some(dead) = guard.take() {
                            dead.terminate();
                        }
                    }
                }
            }
        }

        let _startup_guard = self.state.startup_lock.lock().await;

        // Re-check after acquiring startup lock.
        {
            let mut guard = self.state.lock_running();
            if let Some(srv) = guard.as_mut() {
                if matches!(srv.child.try_wait(), Ok(None)) {
                    srv.last_used = Instant::now();
                    let res = (srv.port, srv.using_gpu);
                    drop(guard);
                    self.state.activity_notify.notify_waiters();
                    return Ok(res);
                }
                if let Some(dead) = guard.take() {
                    dead.terminate();
                }
            }
        }

        let cfg = self.config_snapshot();
        if !is_local_llm_ready(&cfg.llm_dir, cfg.custom_gguf_path.as_deref()) {
            return Err(LOCAL_LLM_NOT_INSTALLED_ERR.to_owned());
        }

        let desired_ngl = cfg.gpu_layers.clamp(0, 999);
        let launched = match self.spawn_and_wait(&cfg, desired_ngl).await {
            Ok(srv) => srv,
            Err(first_err) if desired_ngl > 0 => {
                tracing::warn!(
                    error = %first_err,
                    desired_ngl,
                    "built-in llama-server.exe Vulkan GPU offload failed; automatically falling back to CPU mode (-ngl 0)"
                );
                self.spawn_and_wait(&cfg, 0).await.map_err(|cpu_err| {
                    format!("Dahili model başlatılamadı (Vulkan: {first_err}; CPU: {cpu_err})")
                })?
            }
            Err(err) => return Err(err),
        };

        let result = (launched.port, launched.using_gpu);
        {
            let mut guard = self.state.lock_running();
            *guard = Some(launched);
        }
        spawn_idle_watchdog(Arc::clone(&self.state));
        Ok(result)
    }

    async fn spawn_and_wait(
        &self,
        cfg: &LocalLlmManagerConfig,
        ngl: i32,
    ) -> Result<RunningLlamaServer, String> {
        let port = pick_free_localhost_port()?;
        let exe_path = cfg.llm_dir.join(LLAMA_SERVER_EXE_NAME);
        let gguf_path = resolve_active_gguf_path(&cfg.llm_dir, cfg.custom_gguf_path.as_deref());

        let mut cmd = Command::new(&exe_path);
        cmd.current_dir(&cfg.llm_dir)
            .args([
                "--host",
                "127.0.0.1",
                "--port",
                &port.to_string(),
                "-m",
            ])
            .arg(&gguf_path)
            .args([
                "-c",
                "2048",
                "-np",
                "1",
                "-ngl",
                &ngl.to_string(),
                "--no-webui",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let backend_mode = if ngl > 0 { "vulkan-gpu" } else { "cpu-only" };
        tracing::info!(
            port,
            ngl,
            backend = backend_mode,
            model = %gguf_path.display(),
            "starting on-demand built-in llama-server.exe on 127.0.0.1"
        );

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("llama-server.exe başlatılamadı: {e}"))?;

        let job_guard = match cfg.job_binder.as_ref() {
            Some(binder) => match binder(&child) {
                Ok(guard) => Some(guard),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("JobGuard bağlanamadı: {err}"));
                }
            },
            None => None,
        };

        if let Err(err) = wait_until_llama_ready(&self.probe_client, &mut child, port).await {
            let _ = child.kill();
            let _ = child.wait();
            drop(job_guard);
            return Err(err);
        }

        if ngl > 0 {
            tracing::info!(
                port,
                ngl,
                backend = "vulkan-gpu",
                model = %gguf_path.display(),
                "built-in llama-server.exe active with Vulkan GPU layer offload"
            );
        } else {
            tracing::warn!(
                port,
                ngl = 0,
                backend = "cpu-only",
                model = %gguf_path.display(),
                "built-in llama-server.exe running in CPU-only mode (-ngl 0)"
            );
        }

        Ok(RunningLlamaServer {
            port,
            child,
            _job_guard: job_guard,
            last_used: Instant::now(),
            using_gpu: ngl > 0,
        })
    }

    /// Sends a single VeilX assistant prompt to the built-in `llama-server.exe` using HTTP/1.1
    /// `Connection: close` with strict JSON `response_format`, `max_tokens: 256` cap, and
    /// single-retry automatic server restart on connection failure.
    pub async fn send_prompt(
        &self,
        user_prompt: &str,
        timeout_secs: u64,
    ) -> Result<AssistantCallSuccess, String> {
        let prompt = user_prompt.trim();
        if prompt.is_empty() {
            return Err("Boş komut gönderilemez.".to_owned());
        }

        let started = Instant::now();
        let (port, _using_gpu) = self.ensure_running().await?;
        let req_timeout = Duration::from_secs(timeout_secs.clamp(10, 120));

        let body = build_builtin_chat_request_body("veilx-builtin", prompt, 256)?;

        let response = match self.post_chat(port, &body, req_timeout).await {
            Ok(resp) => resp,
            Err(first_err) => {
                tracing::warn!(
                    port,
                    error = %first_err,
                    "built-in llama-server /v1/chat/completions connection failed; restarting for single retry"
                );
                let (retry_port, _) = self.restart().await?;
                self.post_chat(retry_port, &body, req_timeout)
                    .await
                    .map_err(|retry_err| {
                        format!("Dahili model isteği başarısız: {retry_err}")
                    })?
            }
        };

        self.mark_used();

        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| format!("Dahili model yanıtı okunamadı: {e}"))?;

        if !status.is_success() {
            return Err(format!("Dahili model HTTP {} döndü.", status.as_u16()));
        }

        let content = extract_openai_message_content(&text)
            .ok_or_else(|| "Dahili model yanıtı çözümlenemedi.".to_owned())?;
        let command = parse_assistant_response(&content);
        let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);

        Ok(AssistantCallSuccess {
            command,
            used_profile_name: "VeilX Dahili".to_owned(),
            used_fallback: false,
            latency_ms,
        })
    }

    /// One-shot Settings connection test: lazily starts `llama-server.exe`, verifies `/health`,
    /// and reports plain Turkish status without requiring any cloud API key.
    pub async fn test_connection(&self) -> AssistantTestResult {
        let started = Instant::now();
        match self.ensure_running().await {
            Ok((_port, using_gpu)) => {
                let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                let mode = if using_gpu { "Vulkan GPU" } else { "CPU" };
                AssistantTestResult {
                    ok: true,
                    latency_ms,
                    message: format!("Dahili model hazır ({mode} · {latency_ms} ms)"),
                }
            }
            Err(err) => {
                let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(0);
                AssistantTestResult {
                    ok: false,
                    latency_ms,
                    message: err,
                }
            }
        }
    }

    async fn post_chat(
        &self,
        port: u16,
        body: &str,
        timeout: Duration,
    ) -> Result<reqwest::Response, reqwest::Error> {
        let url = format!("http://127.0.0.1:{port}/v1/chat/completions");
        self.chat_client
            .post(&url)
            .timeout(timeout)
            .header(reqwest::header::CONNECTION, "close")
            .header(reqwest::header::CONTENT_TYPE, "application/json")
            .body(body.to_owned())
            .send()
            .await
    }
}

impl Drop for LocalLlmManager {
    fn drop(&mut self) {
        self.state.shutdown_now("drop");
    }
}

fn pick_free_localhost_port() -> Result<u16, String> {
    let listener = TcpListener::bind(("127.0.0.1", 0))
        .map_err(|e| format!("Boş yerel port seçilemedi: {e}"))?;
    let port = listener
        .local_addr()
        .map_err(|e| format!("Yerel port okunamadı: {e}"))?
        .port();
    drop(listener);
    Ok(port)
}

async fn wait_until_llama_ready(
    client: &reqwest::Client,
    child: &mut Child,
    port: u16,
) -> Result<(), String> {
    let deadline = Instant::now() + SERVER_STARTUP_TIMEOUT;
    let health_url = format!("http://127.0.0.1:{port}/health");

    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "llama-server.exe başlangıçta kapandı (kod: {status})"
            ));
        }

        match client
            .get(&health_url)
            .header(reqwest::header::CONNECTION, "close")
            .send()
            .await
        {
            Ok(resp) if resp.status().is_success() => {
                tracing::info!(port, "built-in llama-server.exe is ready (/health OK)");
                return Ok(());
            }
            Ok(resp) if resp.status().as_u16() == 503 => {
                // `503 Loading model` is expected while the 9B GGUF weights load into VRAM.
            }
            Ok(_) | Err(_) => {}
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        tokio::time::sleep(SERVER_STARTUP_POLL_INTERVAL.min(remaining)).await;
    }

    Err("Dahili model 20 saniye içinde hazır olamadı.".to_owned())
}

fn spawn_idle_watchdog(state: Arc<LocalLlmState>) {
    let rt = state
        .lock_config()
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
            let idle_timeout = state.lock_config().idle_timeout;
            if idle_timeout.is_zero() {
                state.watchdog_active.store(false, Ordering::Release);
                return;
            }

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
                            "built-in llama-server.exe idle timeout reached; reclaiming VRAM/RAM"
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_verified_bilge9b_and_llama_vulkan_releases() {
        assert_eq!(DEFAULT_GGUF_FILE_NAME, "VeilX-Assistant-9B-v4.1-Q4_K_M.gguf");
        assert_eq!(
            DEFAULT_GGUF_URL,
            "https://huggingface.co/criyus/VeilX-Assistant-9B/resolve/main/VeilX-Assistant-9B-v4.1-Q4_K_M.gguf"
        );
        assert_eq!(DEFAULT_GGUF_BYTES, 5_531_046_688);
        assert_eq!(
            DEFAULT_GGUF_SHA256,
            "9c35c90240f85df9016f6eeab3282e9c1d381b161320b3ad6166e5af690999eb"
        );
        assert_eq!(LLAMA_SERVER_ZIP_BYTES, 31_191_856);
        assert_eq!(LLAMA_SERVER_ZIP_SHA256.len(), 64);
    }

    #[test]
    fn disk_space_check_rejects_under_6_5_gb_for_full_install_and_allows_sufficient_space() {
        let low = check_required_disk_space(Some(5_900_000_000), true);
        assert!(low.is_err());
        assert!(low.err().is_some_and(|m| m.contains("6,5 GB")));

        let ok_full = check_required_disk_space(Some(7_000_000_000), true);
        assert!(ok_full.is_ok());

        let low_rt = check_required_disk_space(Some(50_000_000), false);
        assert!(low_rt.is_err());

        let ok_rt = check_required_disk_space(Some(500_000_000), false);
        assert!(ok_rt.is_ok());
    }

    #[test]
    fn zip_extract_filter_allows_only_llama_server_and_required_vulkan_cpu_dlls() {
        assert_eq!(
            safe_extract_llama_file_name("llama-server.exe").as_deref(),
            Some("llama-server.exe")
        );
        assert_eq!(
            safe_extract_llama_file_name("llama-server-impl.dll").as_deref(),
            Some("llama-server-impl.dll")
        );
        assert_eq!(
            safe_extract_llama_file_name("ggml-vulkan.dll").as_deref(),
            Some("ggml-vulkan.dll")
        );
        assert_eq!(
            safe_extract_llama_file_name("ggml-cpu-zen4.dll").as_deref(),
            Some("ggml-cpu-zen4.dll")
        );
        assert_eq!(safe_extract_llama_file_name("llama-bench.exe"), None);
        assert_eq!(safe_extract_llama_file_name("../llama-server.exe"), None);
        assert_eq!(safe_extract_llama_file_name("dir/"), None);
    }

    #[tokio::test]
    async fn manager_is_strictly_lazy_and_reports_not_installed_when_missing() {
        let unique = std::env::temp_dir().join(format!(
            "veilx_local_llm_missing_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&unique);

        let manager = LocalLlmManager::new(LocalLlmManagerConfig {
            llm_dir: unique.clone(),
            ..LocalLlmManagerConfig::default()
        });
        assert!(!manager.is_running());
        assert!(!is_local_llm_ready(&unique, None));

        let err = manager.ensure_running().await;
        assert_eq!(err, Err(LOCAL_LLM_NOT_INSTALLED_ERR.to_owned()));
        assert!(!manager.is_running());
    }

    #[test]
    fn builtin_chat_request_body_enforces_compact_prompt_temp_zero_and_json_lock() {
        let raw = build_builtin_chat_request_body("veilx-builtin", "sesi %50 yap", 256);
        assert!(raw.is_ok());
        if let Ok(json_str) = raw {
            let parsed: Result<serde_json::Value, _> = serde_json::from_str(&json_str);
            assert!(parsed.is_ok());
            if let Ok(val) = parsed {
                assert_eq!(val["model"], "veilx-builtin");
                assert_eq!(val["temperature"], 0.0);
                assert_eq!(val["max_tokens"], 256);
                assert_eq!(val["response_format"]["type"], "json_object");
                assert_eq!(
                    val["messages"][0]["content"],
                    veil_core::ASSISTANT_COMPACT_SYSTEM_PROMPT
                );
                assert!(!json_str.contains(":null"));
            }
        }
    }
}
