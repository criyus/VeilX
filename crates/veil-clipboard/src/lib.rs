//! Event-driven Windows clipboard history listener and local SQLite WAL store.
//!
//! Uses an invisible `HWND_MESSAGE` window + `AddClipboardFormatListener` (`WM_CLIPBOARDUPDATE`)
//! blocking on `GetMessageW` for 0% idle CPU, honors password-manager exclusion formats, and
//! persists history in SQLite WAL mode with zero polling.

pub mod dib;
pub mod error;
pub mod service;
pub mod store;
pub mod win32_clip;

pub use error::ClipboardError;
pub use service::{ClipboardHandle, ClipboardService};
pub use store::{
    ClipboardStore, MAX_CLIPBOARD_BYTES, MAX_UNPINNED_IMAGE_ITEMS, MAX_UNPINNED_ITEMS,
};
pub use win32_clip::copy_text_to_clipboard;
