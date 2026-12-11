use thiserror::Error;

/// Errors produced by COM/WinRT initialization, SMTC subscriptions, and media queries.
#[derive(Debug, Error)]
pub enum SmtcError {
    /// Failed to initialize COM in Multi-Threaded Apartment (MTA) mode.
    #[error("COM MTA initialization failed: {0}")]
    ComInit(#[source] windows::core::Error),

    /// Current thread already initialized COM in an incompatible apartment mode.
    #[error("COM apartment mismatch (RPC_E_CHANGED_MODE) on SMTC worker thread")]
    ComApartmentMismatch,

    /// A WinRT SMTC or stream API call failed.
    #[error("WinRT SMTC call failed in {context}: {source}")]
    WinRt {
        context: &'static str,
        #[source]
        source: windows::core::Error,
    },

    /// Dedicated SMTC worker thread failed to spawn.
    #[error("failed to spawn SMTC worker thread: {0}")]
    ThreadSpawn(#[source] std::io::Error),

    /// Single-thread Tokio runtime for the SMTC worker failed to start.
    #[error("failed to create SMTC worker Tokio runtime: {0}")]
    RuntimeInit(#[source] std::io::Error),
}
