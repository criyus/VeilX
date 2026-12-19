//! Win32 media transport and Core Audio master volume executors for Assistant actions.

use std::ptr;

use veil_core::{AssistantMediaCommand, DeckInputEvent, InputInjector, MediaKeyKind};
use windows::Win32::Foundation::RPC_E_CHANGED_MODE;
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};

use crate::{Win32Error, Win32InputInjector};

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, Win32Error> {
        // SAFETY: Initializing COM on the calling worker thread with `COINIT_MULTITHREADED`.
        // `RPC_E_CHANGED_MODE` indicates COM is already initialized on this thread with another
        // apartment model, in which case we reuse it and skip `CoUninitialize`.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr.is_ok() {
            Ok(Self {
                should_uninit: true,
            })
        } else if hr == RPC_E_CHANGED_MODE {
            Ok(Self {
                should_uninit: false,
            })
        } else {
            Err(Win32Error::WindowsApi {
                context: "CoInitializeEx(assistant_audio)",
                source: windows::core::Error::from(hr),
            })
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Matches the successful `CoInitializeEx` call performed on this exact thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

fn open_default_render_endpoint_volume() -> Result<IAudioEndpointVolume, Win32Error> {
    // SAFETY: COM is initialized on the calling thread by `ComGuard`. `MMDeviceEnumerator` is a
    // standard Windows Core Audio CLSID; all returned COM interface pointers are reference-counted.
    unsafe {
        let enumerator: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).map_err(|source| {
                Win32Error::WindowsApi {
                    context: "CoCreateInstance(MMDeviceEnumerator)",
                    source,
                }
            })?;
        let device = enumerator
            .GetDefaultAudioEndpoint(eRender, eConsole)
            .map_err(|source| Win32Error::WindowsApi {
                context: "GetDefaultAudioEndpoint(eRender)",
                source,
            })?;
        device
            .Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None)
            .map_err(|source| Win32Error::WindowsApi {
                context: "IMMDevice::Activate(IAudioEndpointVolume)",
                source,
            })
    }
}

/// Sets the default Windows playback master volume (`0..=100`) via Core Audio
/// (`IMMDeviceEnumerator` -> `IAudioEndpointVolume`) and returns the applied percentage.
pub fn set_system_master_volume_percent(level: u8) -> Result<u8, Win32Error> {
    let clamped = level.min(100);
    let _com = ComGuard::init()?;
    let endpoint = open_default_render_endpoint_volume()?;
    let scalar = f32::from(clamped) / 100.0;

    // SAFETY: `endpoint` is a live `IAudioEndpointVolume` COM object on a COM-initialized thread;
    // `scalar` is clamped to `0.0..=1.0` and `ptr::null()` is a valid optional event-context GUID.
    unsafe {
        endpoint
            .SetMasterVolumeLevelScalar(scalar, ptr::null())
            .map_err(|source| Win32Error::WindowsApi {
                context: "IAudioEndpointVolume::SetMasterVolumeLevelScalar",
                source,
            })?;
        if clamped > 0 {
            let _ = endpoint.SetMute(false, ptr::null());
        }
    }

    Ok(clamped)
}

/// Adjusts the default Windows playback master volume by `delta` percentage points (`-100..=100`)
/// via Core Audio and returns the resulting volume percentage (`0..=100`).
pub fn adjust_system_master_volume_percent(delta: i32) -> Result<u8, Win32Error> {
    let _com = ComGuard::init()?;
    let endpoint = open_default_render_endpoint_volume()?;

    // SAFETY: `endpoint` is a live `IAudioEndpointVolume` COM object on a COM-initialized thread.
    let current_scalar = unsafe {
        endpoint
            .GetMasterVolumeLevelScalar()
            .map_err(|source| Win32Error::WindowsApi {
                context: "IAudioEndpointVolume::GetMasterVolumeLevelScalar",
                source,
            })?
    };

    let current_pct = (current_scalar.clamp(0.0, 1.0) * 100.0).round() as i32;
    let next_pct = (current_pct + delta).clamp(0, 100);
    let next_u8 = u8::try_from(next_pct).unwrap_or(0);
    let next_scalar = f32::from(next_u8) / 100.0;

    // SAFETY: `endpoint` is live and `next_scalar` is within `0.0..=1.0`.
    unsafe {
        endpoint
            .SetMasterVolumeLevelScalar(next_scalar, ptr::null())
            .map_err(|source| Win32Error::WindowsApi {
                context: "IAudioEndpointVolume::SetMasterVolumeLevelScalar(adjust)",
                source,
            })?;
        if delta > 0 && next_u8 > 0 {
            let _ = endpoint.SetMute(false, ptr::null());
        }
    }

    Ok(next_u8)
}

/// Explicitly mutes or unmutes the default Windows playback endpoint via Core Audio
/// (`IAudioEndpointVolume::SetMute`) and returns the resulting mute state.
pub fn set_system_master_mute(muted: bool) -> Result<bool, Win32Error> {
    let _com = ComGuard::init()?;
    let endpoint = open_default_render_endpoint_volume()?;

    // SAFETY: `endpoint` is a live `IAudioEndpointVolume` COM object on a COM-initialized thread;
    // `ptr::null()` is a valid optional event-context GUID pointer.
    unsafe {
        endpoint
            .SetMute(muted, ptr::null())
            .map_err(|source| Win32Error::WindowsApi {
                context: "IAudioEndpointVolume::SetMute",
                source,
            })?;
    }

    Ok(muted)
}

/// Toggles the mute state of the default Windows playback endpoint via Core Audio
/// (`IAudioEndpointVolume::GetMute` -> `SetMute`) and returns the new mute state.
pub fn toggle_system_master_mute() -> Result<bool, Win32Error> {
    let _com = ComGuard::init()?;
    let endpoint = open_default_render_endpoint_volume()?;

    // SAFETY: `endpoint` is a live `IAudioEndpointVolume` COM object on a COM-initialized thread.
    let currently_muted = unsafe {
        endpoint
            .GetMute()
            .map_err(|source| Win32Error::WindowsApi {
                context: "IAudioEndpointVolume::GetMute",
                source,
            })?
            .as_bool()
    };
    let next_muted = !currently_muted;

    // SAFETY: `endpoint` is live and `ptr::null()` is a valid optional event-context GUID pointer.
    unsafe {
        endpoint
            .SetMute(next_muted, ptr::null())
            .map_err(|source| Win32Error::WindowsApi {
                context: "IAudioEndpointVolume::SetMute(toggle)",
                source,
            })?;
    }

    Ok(next_muted)
}

/// Sends a Win32 hardware media transport key (`VK_MEDIA_PLAY_PAUSE`, `VK_MEDIA_NEXT_TRACK`,
/// `VK_MEDIA_PREV_TRACK`) via `SendInput`.
pub fn send_media_transport_key(cmd: AssistantMediaCommand) -> Result<(), Win32Error> {
    let key = match cmd {
        AssistantMediaCommand::Play | AssistantMediaCommand::Pause => MediaKeyKind::PlayPause,
        AssistantMediaCommand::Next => MediaKeyKind::Next,
        AssistantMediaCommand::Previous => MediaKeyKind::Previous,
    };
    Win32InputInjector::new()
        .inject(DeckInputEvent::MediaKey(key))
        .map_err(|_| Win32Error::WindowsApi {
            context: "SendInput(media_transport_key)",
            source: windows::core::Error::empty(),
        })
}
