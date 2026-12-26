//! On-demand Windows Core Audio endpoint enumeration, default device switching
//! (`IPolicyConfig`), and lightweight microphone peak metering (`IAudioMeterInformation`).
//!
//! Zero background polling: every function is called strictly on user interaction or
//! while the Audio Center tab is actively visible.

use std::ffi::c_void;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use windows::core::{GUID, HRESULT, Interface, PCWSTR};
use windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation;
use windows::Win32::Media::Audio::{
    eCapture, eCommunications, eConsole, eMultimedia, eRender, ERole, IMMDevice,
    IMMDeviceCollection, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};

use crate::com::ComMtaGuard;
use crate::endpoint::{read_device_friendly_name, read_device_id};

/// Undocumented-but-standard Windows Vista–11 `CPolicyConfigClient` CLSID.
const CLSID_POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);
/// `IPolicyConfig` interface IID (`SetDefaultEndpoint` at vtable slot 13).
const IID_IPOLICY_CONFIG: GUID = GUID::from_u128(0xf8679f50_850a_41cf_9c72_430f290290c8);

/// Summary of an active Windows Core Audio render or capture endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[repr(C)]
struct IPolicyConfigVtbl {
    query_interface: usize,
    add_ref: usize,
    release: unsafe extern "system" fn(this: *mut c_void) -> u32,
    get_mix_format: usize,
    get_device_format: usize,
    reset_device_format: usize,
    set_device_format: usize,
    get_processing_period: usize,
    set_processing_period: usize,
    get_share_mode: usize,
    set_share_mode: usize,
    get_property_value: usize,
    set_property_value: usize,
    set_default_endpoint:
        unsafe extern "system" fn(this: *mut c_void, device_id: PCWSTR, role: ERole) -> HRESULT,
    set_endpoint_visibility: usize,
}

#[repr(C)]
struct IPolicyConfigRaw {
    vtbl: *const IPolicyConfigVtbl,
}

struct PolicyConfigGuard(*mut c_void);

impl PolicyConfigGuard {
    fn create() -> Result<Self, String> {
        // SAFETY: Instantiates Windows' `CPolicyConfigClient` COM object as `IUnknown`
        // under an initialized COM apartment (`ComMtaGuard`).
        let unknown: windows_core::IUnknown =
            unsafe { CoCreateInstance(&CLSID_POLICY_CONFIG_CLIENT, None, CLSCTX_ALL) }
                .map_err(|err| format!("IPolicyConfig CoCreateInstance failed: {err}"))?;

        let mut iface_ptr: *mut c_void = ptr::null_mut();
        // SAFETY: Queries `IID_IPOLICY_CONFIG` on the valid `IUnknown`; on `S_OK`,
        // `iface_ptr` owns one COM reference released in `Drop`.
        let hr = unsafe { unknown.query(&IID_IPOLICY_CONFIG, &mut iface_ptr) };
        if hr.is_err() || iface_ptr.is_null() {
            return Err(format!("IPolicyConfig QueryInterface failed: {hr:?}"));
        }
        Ok(Self(iface_ptr))
    }

    fn set_default_endpoint(&self, device_id_wide: &[u16], role: ERole) -> Result<(), String> {
        // SAFETY: `self.0` is a valid non-null `IPolicyConfig` COM pointer returned by
        // `QueryInterface(IID_IPOLICY_CONFIG)`, so its vtable follows the 15-slot layout
        // where slot 13 is `SetDefaultEndpoint(LPCWSTR, ERole)`. `device_id_wide` is a
        // live NUL-terminated UTF-16 slice for the duration of the synchronous call.
        let hr = unsafe {
            let raw = &*(self.0.cast::<IPolicyConfigRaw>());
            ((*raw.vtbl).set_default_endpoint)(
                self.0,
                PCWSTR(device_id_wide.as_ptr()),
                role,
            )
        };
        if hr.is_err() {
            return Err(format!(
                "IPolicyConfig::SetDefaultEndpoint failed: {hr:?}"
            ));
        }
        Ok(())
    }
}

impl Drop for PolicyConfigGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: Releases the single COM reference obtained from `QueryInterface`.
            unsafe {
                let raw = &*(self.0.cast::<IPolicyConfigRaw>());
                ((*raw.vtbl).release)(self.0);
            }
            self.0 = ptr::null_mut();
        }
    }
}

/// Enumerates all active Windows playback (`is_capture = false`) or recording
/// (`is_capture = true`) endpoints along with their default flag.
pub fn list_audio_devices(is_capture: bool) -> Vec<AudioDeviceInfo> {
    let Ok(_com) = ComMtaGuard::init() else {
        return Vec::new();
    };

    // SAFETY: Creates the system `MMDeviceEnumerator` COM object in an initialized apartment.
    let Ok(enumerator): windows_core::Result<IMMDeviceEnumerator> =
        (unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) })
    else {
        return Vec::new();
    };

    let flow = if is_capture { eCapture } else { eRender };
    let fallback = if is_capture {
        "Mikrofon"
    } else {
        "Hoparlör"
    };

    // SAFETY: Queries the current default device ID (if any) from the valid enumerator.
    let default_id = unsafe { enumerator.GetDefaultAudioEndpoint(flow, eConsole) }
        .ok()
        .map(|dev| read_device_id(&dev))
        .unwrap_or_default();

    // SAFETY: Enumerates active endpoints for `flow` from the valid enumerator.
    let Ok(collection): windows_core::Result<IMMDeviceCollection> =
        (unsafe { enumerator.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) })
    else {
        return Vec::new();
    };

    // SAFETY: Reads the number of items in the valid `IMMDeviceCollection`.
    let Ok(count) = (unsafe { collection.GetCount() }) else {
        return Vec::new();
    };

    let mut out = Vec::with_capacity(count as usize);
    for idx in 0..count {
        // SAFETY: `idx` is strictly `< count` obtained from `GetCount()`.
        let Ok(device): windows_core::Result<IMMDevice> = (unsafe { collection.Item(idx) }) else {
            continue;
        };
        let id = read_device_id(&device);
        if id.is_empty() {
            continue;
        }
        let name = read_device_friendly_name(&device, fallback);
        let is_default = !default_id.is_empty() && id == default_id;
        out.push(AudioDeviceInfo {
            id,
            name,
            is_default,
        });
    }

    // Place the default device first, then sort remaining alphabetically for predictable UI order.
    out.sort_by(|a, b| {
        b.is_default
            .cmp(&a.is_default)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    out
}

/// Switches the system default endpoint for `eConsole`, `eMultimedia`, and `eCommunications`.
pub fn set_default_audio_device(device_id: &str) -> Result<(), String> {
    let trimmed = device_id.trim();
    if trimmed.is_empty() {
        return Err("Boş ses cihazı kimliği.".to_owned());
    }

    let _com = ComMtaGuard::init().map_err(|err| format!("COM başlatılamadı: {err}"))?;
    let policy = PolicyConfigGuard::create()?;

    let mut wide: Vec<u16> = std::ffi::OsStr::new(trimmed).encode_wide().collect();
    wide.push(0);

    policy.set_default_endpoint(&wide, eConsole)?;
    policy.set_default_endpoint(&wide, eMultimedia)?;
    let _ = policy.set_default_endpoint(&wide, eCommunications);
    Ok(())
}

/// Finds an active audio endpoint matching `query` (case-insensitive substring match).
pub fn find_audio_device_by_name(is_capture: bool, query: &str) -> Option<AudioDeviceInfo> {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return None;
    }
    let devices = list_audio_devices(is_capture);
    devices
        .iter()
        .find(|d| d.name.to_lowercase() == q)
        .or_else(|| devices.iter().find(|d| d.name.to_lowercase().contains(&q)))
        .cloned()
}

/// Thread-affine persistent microphone peak meter reusing a single COM MTA apartment
/// and activated `IAudioMeterInformation` interface for the lifetime of an open Audio tab.
///
/// Drop this handle when leaving `ActiveTab::Audio` so zero COM resources remain active.
pub struct MicPeakMeter {
    meter: IAudioMeterInformation,
    // Declared last so COM interface `meter` is released BEFORE `CoUninitialize`.
    _com: ComMtaGuard,
}

impl MicPeakMeter {
    /// Initializes COM MTA on the calling thread and activates `IAudioMeterInformation`
    /// on the current default recording device once.
    pub fn open_default() -> Option<Self> {
        let com = ComMtaGuard::init().ok()?;

        // SAFETY: Creates the system `MMDeviceEnumerator` COM object in an initialized apartment.
        let enumerator: IMMDeviceEnumerator =
            unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }.ok()?;

        // SAFETY: Queries the default capture device (prefer `eCommunications`, fallback `eConsole`).
        let device: IMMDevice = unsafe {
            enumerator
                .GetDefaultAudioEndpoint(eCapture, eCommunications)
                .or_else(|_| enumerator.GetDefaultAudioEndpoint(eCapture, eConsole))
        }
        .ok()?;

        // SAFETY: Activates `IAudioMeterInformation` on the valid default capture `IMMDevice`.
        let meter: IAudioMeterInformation =
            unsafe { device.Activate(CLSCTX_ALL, None) }.ok()?;

        Some(Self { meter, _com: com })
    }

    /// Reads the instantaneous peak input level (`0.0..=1.0`) without re-initializing COM
    /// or re-enumerating audio devices.
    pub fn peak(&self) -> Option<f32> {
        // SAFETY: Calls `GetPeakValue` on the valid activated `IAudioMeterInformation` interface.
        let peak = unsafe { self.meter.GetPeakValue() }.ok()?;
        if peak.is_finite() {
            Some(peak.clamp(0.0, 1.0))
        } else {
            Some(0.0)
        }
    }
}

/// Reads the instantaneous peak input level (`0.0..=1.0`) of the default recording device
/// using `IAudioMeterInformation::GetPeakValue()`.
///
/// Prefer [`MicPeakMeter`] for repeated reads while `ActiveTab::Audio` is open so COM is
/// initialized and activated only once.
pub fn read_default_mic_peak() -> f32 {
    MicPeakMeter::open_default()
        .and_then(|meter| meter.peak())
        .unwrap_or(0.0)
}
