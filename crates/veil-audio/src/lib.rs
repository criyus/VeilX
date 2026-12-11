//! Event-driven Windows Core Audio (`IAudioEndpointVolume` + `IMMNotificationClient`)
//! listener and master volume controller for Dynamic Island for Windows.
//!
//! Zero polling: external volume/mute updates and default output device switches are
//! delivered directly via COM callbacks and forwarded into `veil-core`.

mod com;
mod endpoint;
pub mod error;
pub mod service;

pub use error::AudioError;
pub use service::{AudioHandle, AudioService, AudioStateFilter, MicStateFilter};
