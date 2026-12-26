use std::ptr;

use veil_core::{clamp_scalar_volume, AudioState, MicState};
use tokio::sync::mpsc;
use tracing::{debug, trace, warn};
use windows::core::{implement, GUID, PCWSTR};
use windows::Win32::Foundation::PROPERTYKEY;
use windows::Win32::Media::Audio::Endpoints::{
    IAudioEndpointVolume, IAudioEndpointVolumeCallback, IAudioEndpointVolumeCallback_Impl,
};
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eRender, EDataFlow, ERole, IMMDevice, IMMDeviceEnumerator,
    IMMNotificationClient, IMMNotificationClient_Impl, MMDeviceEnumerator,
    AUDIO_VOLUME_NOTIFICATION_DATA, DEVICE_STATE,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL, STGM_READ};
use windows::Win32::System::Variant::VT_LPWSTR;

use crate::com::{CoTaskMemStrGuard, PropVariantGuard};
use crate::error::AudioError;

/// `PKEY_Device_FriendlyName` (`{a45c254e-df1c-4efd-8020-67d146a850e0}`, pid 14).
const PKEY_DEVICE_FRIENDLY_NAME: PROPERTYKEY = PROPERTYKEY {
    fmtid: GUID::from_u128(0xa45c254e_df1c_4efd_8020_67d146a850e0),
    pid: 14,
};

const FALLBACK_RENDER_NAME: &str = "Default Audio Device";
const FALLBACK_CAPTURE_NAME: &str = "Default Microphone";

/// Internal signals delivered from Windows Core Audio COM callbacks onto the worker loop.
#[derive(Debug, Clone, Copy)]
pub(crate) enum AudioSignal {
    RenderVolume {
        generation: u64,
        volume: f32,
        muted: bool,
    },
    CaptureMute {
        generation: u64,
        muted: bool,
    },
    DefaultRenderDevice,
    DefaultCaptureDevice,
}

#[implement(IAudioEndpointVolumeCallback)]
struct RenderVolumeCallback {
    generation: u64,
    signal_tx: mpsc::UnboundedSender<AudioSignal>,
}

impl IAudioEndpointVolumeCallback_Impl for RenderVolumeCallback_Impl {
    fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows_core::Result<()> {
        if pnotify.is_null() {
            return Ok(());
        }

        // SAFETY: Windows Core Audio passes a valid `AUDIO_VOLUME_NOTIFICATION_DATA` pointer
        // for the synchronous duration of `OnNotify`.
        let (volume, muted) = unsafe {
            let data = &*pnotify;
            (clamp_scalar_volume(data.fMasterVolume), data.bMuted.as_bool())
        };

        let _ = self.signal_tx.send(AudioSignal::RenderVolume {
            generation: self.generation,
            volume,
            muted,
        });
        Ok(())
    }
}

#[implement(IAudioEndpointVolumeCallback)]
struct CaptureVolumeCallback {
    generation: u64,
    signal_tx: mpsc::UnboundedSender<AudioSignal>,
}

impl IAudioEndpointVolumeCallback_Impl for CaptureVolumeCallback_Impl {
    fn OnNotify(&self, pnotify: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> windows_core::Result<()> {
        if pnotify.is_null() {
            return Ok(());
        }

        // SAFETY: Windows Core Audio passes a valid `AUDIO_VOLUME_NOTIFICATION_DATA` pointer
        // for the synchronous duration of `OnNotify`.
        let muted = unsafe { (*pnotify).bMuted.as_bool() };

        let _ = self.signal_tx.send(AudioSignal::CaptureMute {
            generation: self.generation,
            muted,
        });
        Ok(())
    }
}

#[implement(IMMNotificationClient)]
struct DeviceNotificationClient {
    signal_tx: mpsc::UnboundedSender<AudioSignal>,
}

impl IMMNotificationClient_Impl for DeviceNotificationClient_Impl {
    fn OnDeviceStateChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _dwnewstate: DEVICE_STATE,
    ) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnDeviceAdded(&self, _pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnDeviceRemoved(&self, _pwstrdeviceid: &PCWSTR) -> windows_core::Result<()> {
        Ok(())
    }

    fn OnDefaultDeviceChanged(
        &self,
        flow: EDataFlow,
        role: ERole,
        _pwstrdefaultdeviceid: &PCWSTR,
    ) -> windows_core::Result<()> {
        if role == eConsole {
            if flow == eRender {
                let _ = self.signal_tx.send(AudioSignal::DefaultRenderDevice);
            } else if flow == eCapture {
                let _ = self.signal_tx.send(AudioSignal::DefaultCaptureDevice);
            }
        }
        Ok(())
    }

    fn OnPropertyValueChanged(
        &self,
        _pwstrdeviceid: &PCWSTR,
        _key: &PROPERTYKEY,
    ) -> windows_core::Result<()> {
        Ok(())
    }
}

/// RAII subscription owning `IMMDeviceEnumerator` and its registered `IMMNotificationClient`.
///
/// Automatically unregisters the notification callback via `UnregisterEndpointNotificationCallback`
/// on drop.
pub(crate) struct EnumeratorSubscription {
    enumerator: IMMDeviceEnumerator,
    client: IMMNotificationClient,
}

impl EnumeratorSubscription {
    pub(crate) fn attach(signal_tx: mpsc::UnboundedSender<AudioSignal>) -> Result<Self, AudioError> {
        // SAFETY: COM MTA is initialized on this worker thread; `MMDeviceEnumerator` is a
        // standard Windows system COM class implementing `IMMDeviceEnumerator`.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.map_err(
                |source| AudioError::ComApi {
                    context: "CoCreateInstance(MMDeviceEnumerator)",
                    source,
                },
            )?;

        let client: IMMNotificationClient = DeviceNotificationClient { signal_tx }.into();

        // SAFETY: `enumerator` and `client` are valid COM interfaces; `Drop` guarantees
        // `UnregisterEndpointNotificationCallback` is invoked before `enumerator` releases.
        unsafe { enumerator.RegisterEndpointNotificationCallback(&client) }.map_err(|source| {
            AudioError::ComApi {
                context: "IMMDeviceEnumerator::RegisterEndpointNotificationCallback",
                source,
            }
        })?;

        debug!("registered Core Audio IMMNotificationClient");
        Ok(Self { enumerator, client })
    }

    pub(crate) fn enumerator(&self) -> &IMMDeviceEnumerator {
        &self.enumerator
    }
}

impl Drop for EnumeratorSubscription {
    fn drop(&mut self) {
        // SAFETY: Matches the successful `RegisterEndpointNotificationCallback` call above.
        if let Err(err) = unsafe { self.enumerator.UnregisterEndpointNotificationCallback(&self.client) }
        {
            trace!(error = %err, "UnregisterEndpointNotificationCallback returned error on drop");
        } else {
            debug!("unregistered Core Audio IMMNotificationClient");
        }
    }
}

/// RAII binding to the active default `eRender`/`eConsole` `IAudioEndpointVolume` interface
/// and its registered `IAudioEndpointVolumeCallback`.
pub(crate) struct ActiveEndpoint {
    endpoint: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
    device_name: String,
}

impl ActiveEndpoint {
    /// Attaches to the current default console render endpoint (`eRender`, `eConsole`).
    pub(crate) fn attach_default(
        enumerator: &IMMDeviceEnumerator,
        generation: u64,
        signal_tx: mpsc::UnboundedSender<AudioSignal>,
    ) -> Result<Self, AudioError> {
        // SAFETY: Queries the default playback console device from a valid `IMMDeviceEnumerator`.
        let device: IMMDevice = unsafe { enumerator.GetDefaultAudioEndpoint(eRender, eConsole) }
            .map_err(|source| AudioError::ComApi {
                context: "IMMDeviceEnumerator::GetDefaultAudioEndpoint(eRender)",
                source,
            })?;

        let device_name = read_device_friendly_name(&device, FALLBACK_RENDER_NAME);

        // SAFETY: Activates `IAudioEndpointVolume` on the valid `IMMDevice` with `CLSCTX_ALL`
        // and no custom activation params (`None`).
        let endpoint: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(
            |source| AudioError::ComApi {
                context: "IMMDevice::Activate(IAudioEndpointVolume render)",
                source,
            },
        )?;

        let callback: IAudioEndpointVolumeCallback = RenderVolumeCallback {
            generation,
            signal_tx,
        }
        .into();

        // SAFETY: Registers our COM callback on `endpoint`; `Drop` pairs it with
        // `UnregisterControlChangeNotify` before `endpoint` is released.
        unsafe { endpoint.RegisterControlChangeNotify(&callback) }.map_err(|source| {
            AudioError::ComApi {
                context: "IAudioEndpointVolume::RegisterControlChangeNotify(render)",
                source,
            }
        })?;

        debug!(device = %device_name, generation, "attached Core Audio render endpoint callback");
        Ok(Self {
            endpoint,
            callback,
            device_name,
        })
    }

    pub(crate) fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Reads the current master scalar volume and mute status from the render endpoint.
    pub(crate) fn read_state(&self) -> Result<AudioState, AudioError> {
        // SAFETY: `self.endpoint` is a live `IAudioEndpointVolume` interface on this MTA thread.
        let volume = unsafe { self.endpoint.GetMasterVolumeLevelScalar() }.map_err(|source| {
            AudioError::ComApi {
                context: "IAudioEndpointVolume::GetMasterVolumeLevelScalar",
                source,
            }
        })?;

        // SAFETY: `self.endpoint` is a live `IAudioEndpointVolume` interface on this MTA thread.
        let muted = unsafe { self.endpoint.GetMute() }
            .map_err(|source| AudioError::ComApi {
                context: "IAudioEndpointVolume::GetMute(render)",
                source,
            })?
            .as_bool();

        Ok(AudioState::normalized(
            volume,
            muted,
            self.device_name.clone(),
        ))
    }

    /// Sets the master scalar volume clamped strictly to `[0.0, 1.0]`.
    pub(crate) fn set_volume(&self, level: f32) -> Result<(), AudioError> {
        let clamped = clamp_scalar_volume(level);
        // SAFETY: `clamped` is strictly in `[0.0, 1.0]` and null event context GUID is permitted
        // by Core Audio when no custom context GUID is needed.
        unsafe { self.endpoint.SetMasterVolumeLevelScalar(clamped, ptr::null()) }.map_err(
            |source| AudioError::ComApi {
                context: "IAudioEndpointVolume::SetMasterVolumeLevelScalar",
                source,
            },
        )
    }

    /// Toggles the mute flag on the active render audio endpoint.
    pub(crate) fn toggle_mute(&self) -> Result<(), AudioError> {
        // SAFETY: Reads current mute boolean from the valid `IAudioEndpointVolume`.
        let currently_muted = unsafe { self.endpoint.GetMute() }
            .map_err(|source| AudioError::ComApi {
                context: "IAudioEndpointVolume::GetMute(render)",
                source,
            })?
            .as_bool();

        // SAFETY: Updates mute flag on the valid `IAudioEndpointVolume` with null context GUID.
        unsafe { self.endpoint.SetMute(!currently_muted, ptr::null()) }.map_err(|source| {
            AudioError::ComApi {
                context: "IAudioEndpointVolume::SetMute(render)",
                source,
            }
        })
    }
}

impl Drop for ActiveEndpoint {
    fn drop(&mut self) {
        // SAFETY: Matches the successful `RegisterControlChangeNotify` call above.
        if let Err(err) = unsafe { self.endpoint.UnregisterControlChangeNotify(&self.callback) } {
            trace!(error = %err, "UnregisterControlChangeNotify(render) returned error on drop");
        } else {
            debug!(device = %self.device_name, "unregistered Core Audio render endpoint callback");
        }
    }
}

/// RAII binding to the active default `eCapture`/`eConsole` microphone `IAudioEndpointVolume`
/// interface and its registered `IAudioEndpointVolumeCallback`.
pub(crate) struct ActiveCaptureEndpoint {
    endpoint: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
    device_id: String,
    device_name: String,
}

impl ActiveCaptureEndpoint {
    /// Attaches to the current default console microphone (`eCapture`, `eConsole`).
    pub(crate) fn attach_default(
        enumerator: &IMMDeviceEnumerator,
        generation: u64,
        signal_tx: mpsc::UnboundedSender<AudioSignal>,
    ) -> Result<Self, AudioError> {
        // SAFETY: Queries the default capture console device from a valid `IMMDeviceEnumerator`.
        let device: IMMDevice = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eConsole) }
            .map_err(|source| AudioError::ComApi {
                context: "IMMDeviceEnumerator::GetDefaultAudioEndpoint(eCapture)",
                source,
            })?;

        let device_id = read_device_id(&device);
        let device_name = read_device_friendly_name(&device, FALLBACK_CAPTURE_NAME);

        // SAFETY: Activates `IAudioEndpointVolume` on the valid capture `IMMDevice`.
        let endpoint: IAudioEndpointVolume = unsafe { device.Activate(CLSCTX_ALL, None) }.map_err(
            |source| AudioError::ComApi {
                context: "IMMDevice::Activate(IAudioEndpointVolume capture)",
                source,
            },
        )?;

        let callback: IAudioEndpointVolumeCallback = CaptureVolumeCallback {
            generation,
            signal_tx,
        }
        .into();

        // SAFETY: Registers our COM callback on `endpoint`; `Drop` pairs it with
        // `UnregisterControlChangeNotify` before `endpoint` is released.
        unsafe { endpoint.RegisterControlChangeNotify(&callback) }.map_err(|source| {
            AudioError::ComApi {
                context: "IAudioEndpointVolume::RegisterControlChangeNotify(capture)",
                source,
            }
        })?;

        debug!(device = %device_name, generation, "attached Core Audio capture endpoint callback");
        Ok(Self {
            endpoint,
            callback,
            device_id,
            device_name,
        })
    }

    pub(crate) fn device_name(&self) -> &str {
        &self.device_name
    }

    /// Reads the current mute status of the default microphone.
    pub(crate) fn read_state(&self) -> Result<MicState, AudioError> {
        // SAFETY: `self.endpoint` is a live `IAudioEndpointVolume` interface on this MTA thread.
        let muted = unsafe { self.endpoint.GetMute() }
            .map_err(|source| AudioError::ComApi {
                context: "IAudioEndpointVolume::GetMute(capture)",
                source,
            })?
            .as_bool();

        Ok(MicState {
            available: true,
            muted,
            device_name: self.device_name.clone(),
        })
    }

    /// Toggles mute on `eCapture`/`eConsole` and synchronizes `eCapture`/`eCommunications`
    /// to the exact same mute value if it resolves to a different device ID.
    pub(crate) fn toggle_mute_with_comms_sync(
        &self,
        enumerator: &IMMDeviceEnumerator,
    ) -> Result<bool, AudioError> {
        // SAFETY: Reads current mute boolean from the valid console capture endpoint.
        let currently_muted = unsafe { self.endpoint.GetMute() }
            .map_err(|source| AudioError::ComApi {
                context: "IAudioEndpointVolume::GetMute(capture)",
                source,
            })?
            .as_bool();
        let next_muted = !currently_muted;

        // SAFETY: Updates mute flag on the valid console capture endpoint.
        unsafe { self.endpoint.SetMute(next_muted, ptr::null()) }.map_err(|source| {
            AudioError::ComApi {
                context: "IAudioEndpointVolume::SetMute(capture)",
                source,
            }
        })?;

        // If the communications microphone is a distinct device, mirror `next_muted` onto it.
        // SAFETY: Read-only lookup of the default `eCapture`/`eCommunications` endpoint.
        if let Ok(comms_dev) = unsafe { enumerator.GetDefaultAudioEndpoint(eCapture, eCommunications) }
        {
            let comms_id = read_device_id(&comms_dev);
            if !comms_id.is_empty() && comms_id != self.device_id {
                // SAFETY: Activates `IAudioEndpointVolume` on the valid communications capture device.
                match unsafe { comms_dev.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) } {
                    Ok(comms_ep) => {
                        // SAFETY: Synchronizes mute state on the communications microphone.
                        if let Err(err) = unsafe { comms_ep.SetMute(next_muted, ptr::null()) } {
                            warn!(error = %err, "failed to sync mute to eCommunications capture device");
                        } else {
                            debug!(
                                muted = next_muted,
                                "synchronized mute state to distinct eCommunications microphone"
                            );
                        }
                    }
                    Err(err) => {
                        trace!(error = %err, "unable to activate IAudioEndpointVolume on eCommunications capture device");
                    }
                }
            }
        }

        Ok(next_muted)
    }
}

impl Drop for ActiveCaptureEndpoint {
    fn drop(&mut self) {
        // SAFETY: Matches the successful `RegisterControlChangeNotify` call above.
        if let Err(err) = unsafe { self.endpoint.UnregisterControlChangeNotify(&self.callback) } {
            trace!(error = %err, "UnregisterControlChangeNotify(capture) returned error on drop");
        } else {
            debug!(device = %self.device_name, "unregistered Core Audio capture endpoint callback");
        }
    }
}

pub(crate) fn read_device_id(device: &IMMDevice) -> String {
    // SAFETY: `IMMDevice::GetId` returns a COM task-allocated UTF-16 string; wrapping in
    // `CoTaskMemStrGuard` guarantees `CoTaskMemFree` runs before leaving scope.
    let Ok(raw_id) = (unsafe { device.GetId() }) else {
        return String::new();
    };
    let id_guard = CoTaskMemStrGuard(raw_id);
    if id_guard.0.is_null() {
        return String::new();
    }
    // SAFETY: `id_guard.0` is a non-null null-terminated UTF-16 string valid until `id_guard` drops.
    unsafe { id_guard.0.to_string() }.unwrap_or_default()
}

pub(crate) fn read_device_friendly_name(device: &IMMDevice, fallback: &str) -> String {
    // SAFETY: `OpenPropertyStore(STGM_READ)` opens a read-only COM property store on `device`.
    let Ok(store) = (unsafe { device.OpenPropertyStore(STGM_READ) }) else {
        return fallback.to_owned();
    };

    // SAFETY: `PKEY_DEVICE_FRIENDLY_NAME` is a valid static `PROPERTYKEY` and the returned
    // `PROPVARIANT` is immediately wrapped in `PropVariantGuard` for guaranteed `PropVariantClear`.
    let Ok(raw_pv) = (unsafe { store.GetValue(&PKEY_DEVICE_FRIENDLY_NAME) }) else {
        return fallback.to_owned();
    };
    let pv_guard = PropVariantGuard(raw_pv);

    // SAFETY: Inspects the tagged union variant `vt` before reading `pwszVal`; `pwszVal` is a
    // null-terminated UTF-16 string valid until `pv_guard` runs `PropVariantClear` on drop.
    let extracted = unsafe {
        if pv_guard.0.Anonymous.Anonymous.vt == VT_LPWSTR {
            let pwstr = pv_guard.0.Anonymous.Anonymous.Anonymous.pwszVal;
            if pwstr.is_null() {
                None
            } else {
                pwstr.to_string().ok()
            }
        } else {
            None
        }
    };

    match extracted {
        Some(name) if !name.trim().is_empty() => name,
        _ => {
            trace!("Core Audio endpoint provided no friendly name; using fallback");
            fallback.to_owned()
        }
    }
}
