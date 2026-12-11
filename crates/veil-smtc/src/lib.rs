//! Event-driven Windows System Media Transport Controls (SMTC) listener and
//! playback controller for Dynamic Island for Windows.
//!
//! Communicates exclusively with `veil-core` via [`veil_core::IslandEvent`]
//! and [`veil_core::IslandCommand`] channels without any direct dependency on
//! `veil-win32`.

pub mod com;
pub mod error;
pub mod service;
pub mod session;
pub mod thumbnail;

pub use error::SmtcError;
pub use service::{MetadataFilter, SmtcHandle, SmtcService};
pub use thumbnail::{sha256_hex, ThumbnailCache};
