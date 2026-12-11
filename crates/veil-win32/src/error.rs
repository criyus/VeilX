use thiserror::Error;

/// Errors produced by Win32 windowing, monitor queries, and sensor threads.
#[derive(Debug, Error)]
pub enum Win32Error {
    /// A Win32 API call returned an OS error code.
    #[error("Win32 API call failed in {context}: {source}")]
    WindowsApi {
        context: &'static str,
        #[source]
        source: windows::core::Error,
    },

    /// `RegisterClassExW` returned atom `0`.
    #[error("failed to register Win32 overlay window class")]
    RegisterClassFailed,

    /// Primary monitor geometry could not be queried.
    #[error("unable to query monitor work area via GetMonitorInfoW")]
    MonitorInfoUnavailable,

    /// Background sensor or notifier thread failed to spawn.
    #[error("failed to spawn thread `{name}`: {source}")]
    ThreadSpawn {
        name: &'static str,
        #[source]
        source: std::io::Error,
    },

    /// Embedded single-thread Tokio runtime for state change notifications failed to start.
    #[error("failed to create state watcher runtime: {0}")]
    RuntimeInit(#[source] std::io::Error),

    /// Provided external HWND handle was null (`0`).
    #[error("cannot attach overlay behavior to a null HWND")]
    InvalidHwnd,

    /// Installing the Win32 window subclass failed.
    #[error("SetWindowSubclass failed for overlay HWND")]
    SubclassFailed,

    /// A Windows Registry operation failed with a Win32 error code.
    #[error("Win32 Registry call failed in {context}: WIN32_ERROR({code})")]
    RegistryError { context: &'static str, code: u32 },

    /// Failed to resolve the current executable path for autostart registration.
    #[error("unable to resolve current executable path: {0}")]
    CurrentExeUnavailable(#[source] std::io::Error),

    /// Another VeilX instance already holds the single-instance Win32 mutex.
    #[error("another VeilX instance is already running")]
    AlreadyRunning,
}
