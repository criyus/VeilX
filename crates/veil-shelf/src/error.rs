use thiserror::Error;

/// Errors produced by OLE STA initialization, drop-target registration, and drag-out operations.
#[derive(Debug, Error)]
pub enum ShelfError {
    /// `OleInitialize` failed on the current thread.
    #[error("OLE STA initialization failed: {0}")]
    OleInit(#[source] windows_core::Error),

    /// Current thread already initialized COM as MTA (`RPC_E_CHANGED_MODE`), which is
    /// incompatible with OLE Drag & Drop (`RegisterDragDrop` / `DoDragDrop` require STA).
    #[error("OLE STA apartment mismatch (RPC_E_CHANGED_MODE): thread is already initialized as MTA")]
    ApartmentMismatch,

    /// A Win32 or OLE API call returned an error.
    #[error("Win32/OLE API call failed in {context}: {source}")]
    WindowsApi {
        context: &'static str,
        #[source]
        source: windows_core::Error,
    },

    /// Provided `HWND` raw handle was null (`0`).
    #[error("cannot register OLE drop target on a null HWND")]
    InvalidHwnd,

    /// Caller attempted to start a drag-out operation with no file paths.
    #[error("cannot start drag-out operation with an empty file path list")]
    EmptyDragPaths,

    /// `GlobalLock` returned a null pointer for a freshly allocated `HGLOBAL`.
    #[error("GlobalLock returned a null pointer for CF_HDROP buffer")]
    GlobalLockFailed,

    /// Encoded `DROPFILES` byte length overflowed `usize`.
    #[error("encoded DROPFILES buffer size overflowed")]
    BufferOverflow,
}
