#![forbid(unsafe_code)]

//! On-demand GitHub Releases update checker and verified Windows installer downloader.
//!
//! Zero background polling: functions in this module are invoked strictly when the user
//! explicitly clicks "Güncellemeleri Denetle" or "İndir ve Kur" in Settings.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::Deserialize;
use sha2::{Digest, Sha256};
use veil_core::{
    is_allowed_release_download_url, is_allowed_release_page_url, is_newer_version,
    parse_sha256_for_asset, ReleaseInfo, SemVer, UpdateCheckOutcome, GITHUB_RELEASES_API_URL,
    GITHUB_RELEASES_PAGE_URL,
};

const API_TIMEOUT: Duration = Duration::from_secs(10);
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_INSTALLER_BYTES: u64 = 256 * 1024 * 1024;
const MAX_CHECKSUM_BYTES: u64 = 256 * 1024;

#[derive(Debug, Deserialize)]
struct GitHubReleaseDto {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GitHubAssetDto>,
}

#[derive(Debug, Deserialize)]
struct GitHubAssetDto {
    #[serde(default)]
    name: String,
    #[serde(default)]
    browser_download_url: String,
}

fn build_user_agent(current_version: &str) -> String {
    let trimmed = current_version.trim();
    if trimmed.is_empty() {
        concat!("VeilX/", env!("CARGO_PKG_VERSION")).to_owned()
    } else {
        format!("VeilX/{trimmed}")
    }
}

/// Parses a GitHub Releases `/latest` JSON payload into a validated `ReleaseInfo`.
pub fn parse_github_release_json(json_str: &str) -> Option<ReleaseInfo> {
    let dto: GitHubReleaseDto = serde_json::from_str(json_str).ok()?;
    let tag_name = dto.tag_name.trim().to_owned();
    let parsed_ver = SemVer::parse(&tag_name)?;

    let html_url = if is_allowed_release_page_url(&dto.html_url) {
        dto.html_url.trim().to_owned()
    } else {
        GITHUB_RELEASES_PAGE_URL.to_owned()
    };

    let mut installer_name: Option<String> = None;
    let mut installer_url: Option<String> = None;
    let mut checksum_url: Option<String> = None;

    for asset in &dto.assets {
        let name = asset.name.trim();
        let lower = name.to_ascii_lowercase();
        let url = asset.browser_download_url.trim();

        if installer_url.is_none()
            && lower.starts_with("veilx-setup-")
            && lower.ends_with(".exe")
            && is_allowed_release_download_url(url)
        {
            installer_name = Some(name.to_owned());
            installer_url = Some(url.to_owned());
        } else if checksum_url.is_none()
            && (lower.ends_with(".sha256")
                || lower == "sha256sums.txt"
                || lower == "sha256sums")
            && is_allowed_release_download_url(url)
        {
            checksum_url = Some(url.to_owned());
        }
    }

    let body = dto
        .body
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();

    Some(ReleaseInfo {
        tag_name,
        version: parsed_ver.to_string(),
        body,
        html_url,
        installer_name,
        installer_url,
        checksum_url,
    })
}

/// Performs a single synchronous HTTPS check against GitHub Releases `/latest`.
///
/// Designed to run on a dedicated blocking task/thread only when requested by the user.
pub fn check_latest_release(current_version: &str) -> UpdateCheckOutcome {
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(API_TIMEOUT)
        .timeout_read(API_TIMEOUT)
        .timeout_write(API_TIMEOUT)
        .build();

    let response = match agent
        .get(GITHUB_RELEASES_API_URL)
        .set("User-Agent", &build_user_agent(current_version))
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(resp) => resp,
        Err(_) => {
            return UpdateCheckOutcome::Failed(
                "Güncelleme kontrol edilemedi (bağlantı veya gizli depo)".to_owned(),
            );
        }
    };

    let body_text = match response.into_string() {
        Ok(text) => text,
        Err(_) => {
            return UpdateCheckOutcome::Failed(
                "Güncelleme kontrol edilemedi (bağlantı veya gizli depo)".to_owned(),
            );
        }
    };

    let Some(release) = parse_github_release_json(&body_text) else {
        return UpdateCheckOutcome::Failed(
            "Güncelleme yanıtı ayrıştırılamadı.".to_owned(),
        );
    };

    if is_newer_version(current_version, &release.tag_name) {
        UpdateCheckOutcome::UpdateAvailable(release)
    } else {
        UpdateCheckOutcome::UpToDate {
            latest: Some(release),
        }
    }
}

fn sanitize_temp_installer_name(raw_name: &str) -> String {
    let cleaned: String = raw_name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
        .collect();
    if cleaned.to_ascii_lowercase().ends_with(".exe") && cleaned.len() >= 5 {
        cleaned
    } else {
        "VeilX-Setup-Update.exe".to_owned()
    }
}

/// Downloads the release `.exe` installer into `%TEMP%` from an allowlisted GitHub URL,
/// verifies its SHA-256 checksum when a checksum manifest is published, and returns the
/// verified local file path.
pub fn download_and_verify_installer(
    release: &ReleaseInfo,
    current_version: &str,
) -> Result<PathBuf, String> {
    let Some(installer_url) = release.installer_url.as_deref() else {
        return Err("Bu sürümde Windows kurulum dosyası bulunamadı.".to_owned());
    };
    let installer_name = release
        .installer_name
        .as_deref()
        .unwrap_or("VeilX-Setup-Update.exe");

    if !is_allowed_release_download_url(installer_url) {
        return Err("İndirme adresi güvenilir GitHub kaynağı değil.".to_owned());
    }

    let user_agent = build_user_agent(current_version);
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(API_TIMEOUT)
        .timeout_read(DOWNLOAD_TIMEOUT)
        .timeout_write(API_TIMEOUT)
        .build();

    let response = agent
        .get(installer_url)
        .set("User-Agent", &user_agent)
        .call()
        .map_err(|_| "Kurulum dosyası indirilemedi (bağlantı hatası).".to_owned())?;

    if !is_allowed_release_download_url(response.get_url()) {
        return Err("Yönlendirilen indirme adresi güvenilir değil.".to_owned());
    }

    let dest_path = std::env::temp_dir().join(sanitize_temp_installer_name(installer_name));
    let mut file = File::create(&dest_path)
        .map_err(|_| "Geçici kurulum dosyası oluşturulamadı.".to_owned())?;

    let mut reader = response.into_reader();
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 16 * 1024];
    let mut total_bytes: u64 = 0;

    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(_) => {
                drop(file);
                let _ = std::fs::remove_file(&dest_path);
                return Err("İndirme sırasında bağlantı kesildi.".to_owned());
            }
        };
        total_bytes = total_bytes.saturating_add(u64::try_from(n).unwrap_or(0));
        if total_bytes > MAX_INSTALLER_BYTES {
            drop(file);
            let _ = std::fs::remove_file(&dest_path);
            return Err("Kurulum dosyası beklenen boyut sınırını aşıyor.".to_owned());
        }
        if file.write_all(&buf[..n]).is_err() {
            drop(file);
            let _ = std::fs::remove_file(&dest_path);
            return Err("Kurulum dosyası diske yazılamadı.".to_owned());
        }
        hasher.update(&buf[..n]);
    }

    if file.flush().is_err() || total_bytes == 0 {
        drop(file);
        let _ = std::fs::remove_file(&dest_path);
        return Err("İndirilen kurulum dosyası boş veya bozuk.".to_owned());
    }
    drop(file);

    let actual_hex = hex::encode(hasher.finalize());

    let Some(checksum_url) = release.checksum_url.as_deref() else {
        let _ = std::fs::remove_file(&dest_path);
        return Err(
            "SHA-256 doğrulama dosyası (SHA256SUMS.txt) bulunamadı; kurulum güvenlik nedeniyle iptal edildi."
                .to_owned(),
        );
    };

    if !is_allowed_release_download_url(checksum_url) {
        let _ = std::fs::remove_file(&dest_path);
        return Err("SHA-256 doğrulama adresi güvenilir değil.".to_owned());
    }

    let sum_resp = match agent
        .get(checksum_url)
        .set("User-Agent", &user_agent)
        .call()
    {
        Ok(resp) => resp,
        Err(_) => {
            let _ = std::fs::remove_file(&dest_path);
            return Err("SHA-256 özet dosyası indirilemedi.".to_owned());
        }
    };

    if !is_allowed_release_download_url(sum_resp.get_url()) {
        let _ = std::fs::remove_file(&dest_path);
        return Err("SHA-256 yönlendirme adresi güvenilir değil.".to_owned());
    }

    let mut sum_bytes = Vec::new();
    let read_ok = sum_resp
        .into_reader()
        .take(MAX_CHECKSUM_BYTES)
        .read_to_end(&mut sum_bytes)
        .is_ok();
    let sum_text = if read_ok {
        String::from_utf8_lossy(&sum_bytes).into_owned()
    } else {
        let _ = std::fs::remove_file(&dest_path);
        return Err("SHA-256 özet dosyası okunamadı.".to_owned());
    };

    match parse_sha256_for_asset(&sum_text, installer_name) {
        Some(expected_hex) if expected_hex == actual_hex => {}
        _ => {
            let _ = std::fs::remove_file(&dest_path);
            return Err(
                "İndirilen dosyanın SHA-256 bütünlük doğrulaması başarısız oldu.".to_owned(),
            );
        }
    }

    Ok(dest_path)
}

/// Canonical Inno Setup CLI flags ensuring silent update, graceful app close, and automatic relaunch.
#[must_use]
pub const fn build_installer_args() -> [&'static str; 4] {
    [
        "/SILENT",
        "/CLOSEAPPLICATIONS",
        "/RESTARTAPPLICATIONS",
        "/RELAUNCH=1",
    ]
}

/// Coordinates the deterministic update handoff sequence:
/// 1. Shut down local child servers (`whisper-server.exe`, `llama-server.exe`).
/// 2. Release the single-instance mutex so Inno Setup's `AppMutex` check never triggers.
/// 3. Spawn the verified installer detached (never inside a `JobGuard`).
/// 4. If spawning fails, immediately re-acquire the single-instance mutex and return `Err`
///    so VeilX stays alive and displays the error to the user.
pub fn execute_installer_handoff<FShutdown, FRelease, FReacquire, FSpawn>(
    shutdown_children: FShutdown,
    release_mutex: FRelease,
    reacquire_mutex: FReacquire,
    spawn_installer: FSpawn,
) -> Result<(), String>
where
    FShutdown: FnOnce(),
    FRelease: FnOnce(),
    FReacquire: FnOnce(),
    FSpawn: FnOnce() -> Result<(), String>,
{
    shutdown_children();
    release_mutex();
    match spawn_installer() {
        Ok(()) => Ok(()),
        Err(err) => {
            reacquire_mutex();
            Err(err)
        }
    }
}

/// Launches the SHA-256-verified Inno Setup installer as a detached process (never bound to a
/// `JobGuard`) so it survives VeilX's exit, completes installation, and restarts VeilX cleanly.
pub fn launch_silent_installer(installer_path: &Path) -> Result<(), String> {
    if !installer_path.is_file() {
        return Err("Doğrulanmış kurulum dosyası bulunamadı.".to_owned());
    }

    let mut cmd = Command::new(installer_path);
    cmd.args(build_installer_args());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // `CREATE_NEW_PROCESS_GROUP` (0x0000_0200): cleanly detaches installer from VeilX's
        // process group without binding to any JobGuard so it survives VeilX shutdown.
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(CREATE_NEW_PROCESS_GROUP);
    }

    cmd.spawn()
        .map(|_| ())
        .map_err(|_| "Kurulum programı başlatılamadı.".to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_github_release_json_with_setup_and_sha256_assets() {
        let json = r###"{
            "tag_name": "v0.3.1",
            "body": "## Yenilikler\n- Hızlı düzeltme",
            "html_url": "https://github.com/criyus/VeilX/releases/tag/v0.3.1",
            "assets": [
                {
                    "name": "VeilX-Setup-0.3.1.exe",
                    "browser_download_url": "https://github.com/criyus/VeilX/releases/download/v0.3.1/VeilX-Setup-0.3.1.exe"
                },
                {
                    "name": "SHA256SUMS.txt",
                    "browser_download_url": "https://github.com/criyus/VeilX/releases/download/v0.3.1/SHA256SUMS.txt"
                }
            ]
        }"###;

        let info = match parse_github_release_json(json) {
            Some(v) => v,
            None => panic!("expected valid release json"),
        };
        assert_eq!(info.tag_name, "v0.3.1");
        assert_eq!(info.version, "0.3.1");
        assert_eq!(info.installer_name.as_deref(), Some("VeilX-Setup-0.3.1.exe"));
        assert!(info.installer_url.is_some());
        assert!(info.checksum_url.is_some());
        assert!(info.body.contains("Yenilikler"));
    }

    #[test]
    fn rejects_untrusted_asset_urls_in_release_json() {
        let json = r#"{
            "tag_name": "v0.3.1",
            "body": "Notes",
            "html_url": "https://evil.example/release",
            "assets": [
                {
                    "name": "VeilX-Setup-0.3.1.exe",
                    "browser_download_url": "https://evil.example/VeilX-Setup-0.3.1.exe"
                }
            ]
        }"#;

        let info = match parse_github_release_json(json) {
            Some(v) => v,
            None => panic!("expected parsed release with sanitized urls"),
        };
        assert_eq!(info.html_url, GITHUB_RELEASES_PAGE_URL);
        assert_eq!(info.installer_url, None);
    }

    #[test]
    fn installer_args_include_close_and_restart_applications() {
        let args = build_installer_args();
        assert!(args.contains(&"/SILENT"));
        assert!(args.contains(&"/CLOSEAPPLICATIONS"));
        assert!(args.contains(&"/RESTARTAPPLICATIONS"));
        assert!(args.contains(&"/RELAUNCH=1"));
    }

    #[test]
    fn installer_handoff_orders_shutdown_then_mutex_release_and_recovers_on_spawn_failure() {
        use std::cell::RefCell;

        let events = RefCell::new(Vec::new());
        let ok_res = execute_installer_handoff(
            || events.borrow_mut().push("shutdown"),
            || events.borrow_mut().push("release_mutex"),
            || events.borrow_mut().push("reacquire_mutex"),
            || {
                events.borrow_mut().push("spawn");
                Ok(())
            },
        );
        assert!(ok_res.is_ok());
        assert_eq!(
            events.into_inner(),
            vec!["shutdown", "release_mutex", "spawn"]
        );

        let fail_events = RefCell::new(Vec::new());
        let err_res = execute_installer_handoff(
            || fail_events.borrow_mut().push("shutdown"),
            || fail_events.borrow_mut().push("release_mutex"),
            || fail_events.borrow_mut().push("reacquire_mutex"),
            || {
                fail_events.borrow_mut().push("spawn_fail");
                Err("spawn error".to_owned())
            },
        );
        assert_eq!(err_res, Err("spawn error".to_owned()));
        assert_eq!(
            fail_events.into_inner(),
            vec!["shutdown", "release_mutex", "spawn_fail", "reacquire_mutex"]
        );

        let missing = launch_silent_installer(Path::new("nonexistent_veilx_setup_0.5.0.exe"));
        assert!(missing.is_err());
    }
}
