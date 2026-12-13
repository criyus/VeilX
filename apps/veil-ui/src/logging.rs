use std::path::{Path, PathBuf};

use directories::BaseDirs;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_appender::rolling::{RollingFileAppender, Rotation};
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::EnvFilter;

/// Resolved Windows user directories for VeilX configuration, clipboard DB, and daily log files.
#[derive(Debug, Clone)]
pub struct AppPaths {
    /// Roaming config folder (`%APPDATA%\VeilX`).
    pub config_dir: PathBuf,
    /// Config file path (`%APPDATA%\VeilX\config.toml`).
    pub config_path: PathBuf,
    /// Daily rolling log directory (`%LOCALAPPDATA%\VeilX\logs`).
    pub logs_dir: PathBuf,
    /// Local SQLite clipboard history database (`%LOCALAPPDATA%\VeilX\clipboard.db`).
    pub clipboard_db_path: PathBuf,
    /// Timestamp marker guarding against back-to-back TDR self-restart loops (`%LOCALAPPDATA%\VeilX\tdr_restart.stamp`).
    pub tdr_stamp_path: PathBuf,
    /// Lightweight local To-Do widget persistence file (`%LOCALAPPDATA%\VeilX\todos.toml`).
    pub todos_path: PathBuf,
}

impl AppPaths {
    /// Resolves `%APPDATA%\VeilX` and `%LOCALAPPDATA%\VeilX`, falling back to
    /// a subfolder inside the system temporary directory if Known Folders are unavailable.
    pub fn resolve() -> Self {
        let (config_dir, local_base) = match BaseDirs::new() {
            Some(base) => (
                base.config_dir().join("VeilX"),
                base.data_local_dir().join("VeilX"),
            ),
            None => {
                let fallback = std::env::temp_dir().join("VeilX");
                (fallback.clone(), fallback)
            }
        };

        let config_path = config_dir.join("config.toml");
        let logs_dir = local_base.join("logs");
        let clipboard_db_path = local_base.join("clipboard.db");
        let tdr_stamp_path = local_base.join("tdr_restart.stamp");
        let todos_path = local_base.join("todos.toml");

        Self {
            config_dir,
            config_path,
            logs_dir,
            clipboard_db_path,
            tdr_stamp_path,
            todos_path,
        }
    }
}

/// Initializes structured tracing with a non-blocking daily rolling file appender under
/// `logs_dir`, plus terminal output in debug builds.
///
/// The returned [`WorkerGuard`] must stay alive until application shutdown so buffered log
/// lines are flushed to disk.
pub fn init_tracing(logs_dir: &Path) -> Option<WorkerGuard> {
    let _ = std::fs::create_dir_all(logs_dir);

    #[cfg(debug_assertions)]
    let default_level = "info";
    #[cfg(not(debug_assertions))]
    let default_level = "warn";

    let env_filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new(default_level));

    let file_appender = RollingFileAppender::builder()
        .rotation(Rotation::DAILY)
        .filename_prefix("veilx")
        .filename_suffix("log")
        .max_log_files(14)
        .build(logs_dir);

    match file_appender {
        Ok(appender) => {
            let (non_blocking, guard) = tracing_appender::non_blocking(appender);
            let file_layer = tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_target(true)
                .with_writer(non_blocking);

            #[cfg(debug_assertions)]
            {
                let console_layer = tracing_subscriber::fmt::layer().with_target(true);
                let _ = tracing_subscriber::registry()
                    .with(env_filter)
                    .with(file_layer)
                    .with(console_layer)
                    .try_init();
            }

            #[cfg(not(debug_assertions))]
            {
                let _ = tracing_subscriber::registry()
                    .with(env_filter)
                    .with(file_layer)
                    .try_init();
            }

            Some(guard)
        }
        Err(_) => {
            #[cfg(debug_assertions)]
            {
                let _ = tracing_subscriber::fmt()
                    .with_env_filter(env_filter)
                    .try_init();
            }
            None
        }
    }
}
