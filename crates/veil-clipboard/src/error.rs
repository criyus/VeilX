use thiserror::Error;

/// Errors emitted by the `veil-clipboard` SQLite store and Win32 listener.
#[derive(Debug, Error)]
pub enum ClipboardError {
    #[error("failed to create clipboard database directory: {0}")]
    Io(#[from] std::io::Error),

    #[error("SQLite clipboard store error: {0}")]
    Sqlite(#[from] rusqlite::Error),

    #[error("Win32 clipboard API failed ({context}): {source}")]
    WindowsApi {
        context: &'static str,
        #[source]
        source: windows::core::Error,
    },

    #[error("failed to spawn clipboard listener thread: {0}")]
    ThreadSpawn(#[source] std::io::Error),

    #[error("clipboard listener thread exited before initialization completed")]
    InitAborted,

    #[error("ClipboardService::start must be invoked inside an active Tokio runtime")]
    NoTokioRuntime,

    #[error("invalid clipboard DIB image data: {0}")]
    InvalidImage(String),

    #[error("clipboard PNG codec error: {0}")]
    ImageCodec(String),
}
