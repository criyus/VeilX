use thiserror::Error;

/// Errors produced by Windows Core Audio COM initialization, device enumeration, or volume control.
#[derive(Debug, Error)]
pub enum AudioError {
    /// Initializing COM MTA on the audio worker thread failed.
    #[error("COM MTA initialization failed: {0}")]
    ComInit(#[source] windows::core::Error),

    /// A Windows Core Audio COM call returned an error HRESULT.
    #[error("Core Audio COM call failed in {context}: {source}")]
    ComApi {
        context: &'static str,
        #[source]
        source: windows::core::Error,
    },

    /// Failed to spawn the dedicated Core Audio worker thread.
    #[error("failed to spawn audio worker thread: {0}")]
    ThreadSpawn(#[source] std::io::Error),

    /// Failed to build the worker thread's single-thread Tokio runtime.
    #[error("failed to initialize audio worker runtime: {0}")]
    RuntimeInit(#[source] std::io::Error),
}
