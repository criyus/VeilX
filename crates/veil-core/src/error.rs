use thiserror::Error;

/// Errors returned by `veil-core` state machine operations.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum CoreError {
    /// A received DPI value was invalid (e.g., zero).
    #[error("invalid DPI value: {0}")]
    InvalidDpi(u32),

    /// Command channel has been closed before a command could be delivered.
    #[error("island command channel closed")]
    CommandChannelClosed,

    /// Event channel has been closed before an event could be delivered.
    #[error("island event channel closed")]
    EventChannelClosed,

    /// Host input injection failed while processing a Deck input event.
    #[error("input injection failed: {0}")]
    InputInjectionFailed(String),

    /// Persisting or reading configuration on disk failed.
    #[error("config I/O error: {0}")]
    ConfigIo(String),

    /// Serializing or deserializing TOML configuration failed.
    #[error("config format error: {0}")]
    ConfigFormat(String),
}
