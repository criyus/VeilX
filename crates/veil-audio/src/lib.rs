//! Event-driven Windows Core Audio (`IAudioEndpointVolume` + `IMMNotificationClient`)
//! listener and master volume controller for Dynamic Island for Windows.
//!
//! Zero polling: external volume/mute updates and default output device switches are
//! delivered directly via COM callbacks and forwarded into `veil-core`.

mod com;
pub mod devices;
mod endpoint;
pub mod error;
pub mod loopback;
pub mod service;

pub use devices::{
    find_audio_device_by_name, list_audio_devices, read_default_mic_peak,
    set_default_audio_device, AudioDeviceInfo, MicPeakMeter,
};
pub use error::AudioError;
pub use loopback::MicLoopbackSession;
pub use service::{AudioHandle, AudioService, AudioStateFilter, MicStateFilter};
