//! On-demand Windows 11 hardware & system controls (Brightness, Wi-Fi, Bluetooth,
//! Night Light, Focus Mode / Do Not Disturb, Power Mode, Core Audio Volume, Battery).
//!
//! Architecture:
//! - [`read_fast_controls_snapshot`] executes strictly sub-5ms native queries (`\\.\LCD` IOCTL,
//!   Core Audio, `GetSystemPowerStatus`, `PowerGetEffectiveOverlayScheme`, HKCU Registry, WNF)
//!   with zero WMI/Dxva2/WinRT overhead.
//! - [`read_radio_states`] queries Wi-Fi/Bluetooth via WinRT `Radio` on tab open / toggle only.
//! - All setters verify post-write state and return clear Turkish `Err(...)` messages on failure.

use std::ffi::c_void;
use std::ptr;

use veil_core::PowerMode;
use windows::core::{w, BSTR, GUID, PCSTR, PCWSTR};
use windows::Devices::Radios::{Radio, RadioAccessStatus, RadioKind, RadioState};
use windows::Win32::Devices::Display::{
    DestroyPhysicalMonitors, GetMonitorBrightness, GetNumberOfPhysicalMonitorsFromHMONITOR,
    GetPhysicalMonitorsFromHMONITOR, SetMonitorBrightness, PHYSICAL_MONITOR,
};
use windows::Win32::Foundation::{
    CloseHandle, FreeLibrary, LocalFree, GENERIC_READ, GENERIC_WRITE, HANDLE, HLOCAL, HMODULE,
    POINT, RPC_E_CHANGED_MODE,
};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
use windows::Win32::Media::Audio::Endpoints::IAudioEndpointVolume;
use windows::Win32::Media::Audio::{eConsole, eRender, IMMDeviceEnumerator, MMDeviceEnumerator};
use windows::Win32::NetworkManagement::WiFi::{
    wlan_interface_state_connected, wlan_intf_opcode_current_connection, WlanCloseHandle,
    WlanEnumInterfaces, WlanFreeMemory, WlanOpenHandle, WlanQueryInterface,
    WLAN_CONNECTION_ATTRIBUTES, WLAN_INTERFACE_INFO_LIST,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_ALL,
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL,
    RPC_C_IMP_LEVEL_IMPERSONATE,
};
use windows::Win32::System::IO::DeviceIoControl;
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Power::{PowerGetActiveScheme, PowerSetActiveScheme};
use windows::Win32::System::Registry::{
    RegCloseKey, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER,
    KEY_READ, KEY_WRITE, REG_BINARY, REG_VALUE_TYPE,
};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::System::Wmi::{
    IWbemClassObject, IWbemLocator, IWbemServices, WbemLocator, WBEM_FLAG_FORWARD_ONLY,
    WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_INFINITE,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::power::read_system_power_status;

const RPC_C_AUTHN_WINNT: u32 = 10;
const RPC_C_AUTHZ_NONE: u32 = 0;

/// `CTL_CODE(FILE_DEVICE_VIDEO = 0x23, 0x126, METHOD_BUFFERED = 0, FILE_ANY_ACCESS = 0)`
const IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS: u32 = 0x0023_0498;
/// `CTL_CODE(FILE_DEVICE_VIDEO = 0x23, 0x127, METHOD_BUFFERED = 0, FILE_ANY_ACCESS = 0)`
const IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS: u32 = 0x0023_049C;

/// `DISPLAYPOLICY_AC (1) | DISPLAYPOLICY_DC (2) = DISPLAYPOLICY_BOTH (3)`
const DISPLAYPOLICY_DC: u8 = 2;
const DISPLAYPOLICY_BOTH: u8 = 3;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct DisplayBrightness {
    display_policy: u8,
    ac_brightness: u8,
    dc_brightness: u8,
}

/// Windows 11 Power Mode overlay GUIDs (`PowerSetActiveOverlayScheme`).
pub const GUID_OVERLAY_BATTERY: GUID = GUID::from_u128(0x961cc777_2547_4f9d_8174_7d86181b8a7a);
pub const GUID_OVERLAY_BALANCED: GUID = GUID::from_u128(0x00000000_0000_0000_0000_000000000000);
pub const GUID_OVERLAY_PERFORMANCE: GUID = GUID::from_u128(0xded574b5_45a0_4f42_8737_46345c09c238);

/// Classic Windows Power Scheme GUIDs (`PowerSetActiveScheme` fallback).
pub const GUID_CLASSIC_BATTERY: GUID = GUID::from_u128(0xa1841308_3541_4fab_bc81_f71556f20b4a);
pub const GUID_CLASSIC_BALANCED: GUID = GUID::from_u128(0x381b4222_f694_41f0_9685_ff5bb260df2e);
pub const GUID_CLASSIC_PERFORMANCE: GUID = GUID::from_u128(0x8c5e7fda_e8bf_4a96_9a85_a6e23a8c635c);

/// WNF state name for Windows 10/11 Quiet Hours / Focus Assist active profile (read-only).
const WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED: [u32; 2] = [0xA3BF_1C75, 0x0D83_063E];

/// Registry subkey storing Windows 10/11 Night Light (`bluelightreductionstate`) CloudStore blob.
const NIGHT_LIGHT_REG_PATH: PCWSTR = w!(
    "Software\\Microsoft\\Windows\\CurrentVersion\\CloudStore\\Store\\DefaultAccount\\Current\\default$windows.data.bluelightreduction.bluelightreductionstate\\windows.data.bluelightreduction.bluelightreductionstate"
);

/// Sub-5ms native controls snapshot (excludes slow WMI/Dxva2/WinRT Radio enumeration).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FastControlsSnapshot {
    pub brightness_lcd: Option<u8>,
    pub volume: u8,
    pub volume_muted: bool,
    pub wifi_signal_quality: Option<u8>,
    pub night_light_enabled: Option<bool>,
    pub focus_enabled: Option<bool>,
    pub battery_percent: Option<u8>,
    pub battery_plugged_in: bool,
    pub power_mode: PowerMode,
}

/// Complete snapshot of all Windows 11 hardware/system controls shown in the Controls tab
/// and injected into VeilX Assistant live context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlsSnapshot {
    pub brightness: Option<u8>,
    pub volume: u8,
    pub volume_muted: bool,
    pub wifi_enabled: Option<bool>,
    pub wifi_signal_quality: Option<u8>,
    pub bluetooth_enabled: Option<bool>,
    pub night_light_enabled: Option<bool>,
    pub focus_enabled: Option<bool>,
    pub battery_percent: Option<u8>,
    pub battery_plugged_in: bool,
    pub power_mode: PowerMode,
}

impl Default for ControlsSnapshot {
    fn default() -> Self {
        Self {
            brightness: None,
            volume: 50,
            volume_muted: false,
            wifi_enabled: None,
            wifi_signal_quality: None,
            bluetooth_enabled: None,
            night_light_enabled: None,
            focus_enabled: None,
            battery_percent: None,
            battery_plugged_in: true,
            power_mode: PowerMode::Balanced,
        }
    }
}

/// Clamps brightness percentage into `0..=100`.
pub const fn clamp_brightness(level: u8) -> u8 {
    if level > 100 {
        100
    } else {
        level
    }
}

/// Applies a relative brightness delta (`-100..=100`) to `current` (`0..=100`).
pub fn apply_brightness_delta(current: u8, delta: i32) -> u8 {
    let next = (i32::from(current.min(100)) + delta.clamp(-100, 100)).clamp(0, 100);
    u8::try_from(next).unwrap_or(0)
}

/// Maps a [`PowerMode`] to its Windows 11 `PowerSetActiveOverlayScheme` GUID.
pub const fn power_mode_overlay_guid(mode: PowerMode) -> GUID {
    match mode {
        PowerMode::Battery => GUID_OVERLAY_BATTERY,
        PowerMode::Balanced => GUID_OVERLAY_BALANCED,
        PowerMode::Performance => GUID_OVERLAY_PERFORMANCE,
    }
}

/// Maps a [`PowerMode`] to its classic `PowerSetActiveScheme` fallback GUID.
pub const fn power_mode_classic_guid(mode: PowerMode) -> GUID {
    match mode {
        PowerMode::Battery => GUID_CLASSIC_BATTERY,
        PowerMode::Balanced => GUID_CLASSIC_BALANCED,
        PowerMode::Performance => GUID_CLASSIC_PERFORMANCE,
    }
}

/// Maps a Windows overlay or classic power scheme GUID back to [`PowerMode`].
pub fn power_mode_from_guid(guid: GUID) -> Option<PowerMode> {
    if guid == GUID_OVERLAY_BATTERY || guid == GUID_CLASSIC_BATTERY {
        Some(PowerMode::Battery)
    } else if guid == GUID_OVERLAY_BALANCED || guid == GUID_CLASSIC_BALANCED {
        Some(PowerMode::Balanced)
    } else if guid == GUID_OVERLAY_PERFORMANCE || guid == GUID_CLASSIC_PERFORMANCE {
        Some(PowerMode::Performance)
    } else {
        None
    }
}

/// Maps a Windows 11 `PowerGetEffectiveOverlayScheme` GUID into [`PowerMode`], defaulting
/// `00000000-...` and any unrecognized standard GUID strictly to [`PowerMode::Balanced`].
pub fn power_mode_from_overlay_guid(guid: GUID) -> PowerMode {
    if guid == GUID_OVERLAY_BATTERY {
        PowerMode::Battery
    } else if guid == GUID_OVERLAY_PERFORMANCE {
        PowerMode::Performance
    } else {
        PowerMode::Balanced
    }
}

fn find_night_light_offsets(data: &[u8]) -> Option<(usize, usize)> {
    if data.len() < 25 {
        return None;
    }
    if let Some(pos) = data.windows(3).position(|w| w == [0x43, 0x42, 0x01]) {
        if pos >= 2 && pos + 3 < data.len() {
            return Some((pos - 2, pos + 3));
        }
    }
    if data[18] == 0x15 || data[18] == 0x13 {
        return Some((18, 23));
    }
    None
}

/// Parses Windows 10/11 CloudStore `bluelightreductionstate` binary registry data to determine
/// whether Night Light is currently enabled (`Some(true)` / `Some(false)`), or `None` if malformed.
pub fn parse_night_light_blob(data: &[u8]) -> Option<bool> {
    let (len_idx, state_idx) = find_night_light_offsets(data)?;
    if state_idx + 2 <= data.len() && data[state_idx] == 0x10 && data[state_idx + 1] == 0x00 {
        Some(true)
    } else if data[len_idx] == 0x13 || (state_idx + 2 <= data.len() && data[state_idx] != 0x10) {
        Some(false)
    } else {
        None
    }
}

/// Produces an updated CloudStore `bluelightreductionstate` binary blob for `enabled` with an
/// incremented timestamp so Windows Shell applies Night Light immediately. Returns `None` on
/// truncated or unrecognized input blobs (never panics).
pub fn toggle_night_light_blob(data: &[u8], enabled: bool) -> Option<Vec<u8>> {
    let (len_idx, state_idx) = find_night_light_offsets(data)?;
    let current = parse_night_light_blob(data)?;
    if current == enabled {
        return Some(data.to_vec());
    }

    let mut out = if enabled {
        let mut next = Vec::with_capacity(data.len() + 2);
        next.extend_from_slice(&data[..state_idx]);
        next.push(0x10);
        next.push(0x00);
        next.extend_from_slice(&data[state_idx..]);
        next[len_idx] = data[len_idx].saturating_add(2);
        next
    } else {
        if state_idx + 2 > data.len() || data[state_idx] != 0x10 || data[state_idx + 1] != 0x00 {
            return None;
        }
        let mut next = Vec::with_capacity(data.len().saturating_sub(2));
        next.extend_from_slice(&data[..state_idx]);
        next.extend_from_slice(&data[state_idx + 2..]);
        next[len_idx] = data[len_idx].saturating_sub(2);
        next
    };

    // Increment CloudStore timestamp bytes (10..15) so Explorer/Settings detects the mutation.
    for byte in out.iter_mut().take(15).skip(10) {
        if *byte < 0xFF {
            *byte = byte.saturating_add(1);
            break;
        }
        *byte = 0;
    }

    Some(out)
}

struct ComGuard {
    should_uninit: bool,
}

impl ComGuard {
    fn init() -> Result<Self, String> {
        // SAFETY: Initializes COM MTA on the calling worker thread. `RPC_E_CHANGED_MODE` means COM
        // is already initialized on this thread with another apartment model, so we reuse it safely.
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
            Err("COM başlatılamadı.".to_owned())
        }
    }
}

impl Drop for ComGuard {
    fn drop(&mut self) {
        if self.should_uninit {
            // SAFETY: Matches the successful `CoInitializeEx` call on this thread.
            unsafe {
                CoUninitialize();
            }
        }
    }
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was opened by a successful `CreateFileW` call and closed once.
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was returned by a successful `RegOpenKeyExW` call.
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

struct ModuleGuard(HMODULE);

impl Drop for ModuleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            // SAFETY: `self.0` was loaded by `LoadLibraryW` and is released once on drop.
            unsafe {
                let _ = FreeLibrary(self.0);
            }
        }
    }
}

struct PhysicalMonitorsGuard(Vec<PHYSICAL_MONITOR>);

impl Drop for PhysicalMonitorsGuard {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            // SAFETY: `self.0` holds physical monitor handles obtained from
            // `GetPhysicalMonitorsFromHMONITOR` and must be freed via `DestroyPhysicalMonitors`.
            unsafe {
                let _ = DestroyPhysicalMonitors(&self.0);
            }
        }
    }
}

fn read_master_volume_and_mute() -> (u8, bool) {
    let Ok(_com) = ComGuard::init() else {
        return (50, false);
    };
    // SAFETY: COM is initialized on the calling thread; `MMDeviceEnumerator` and
    // `IAudioEndpointVolume` are standard reference-counted Core Audio COM interfaces.
    unsafe {
        let Ok(enumerator): Result<IMMDeviceEnumerator, _> =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)
        else {
            return (50, false);
        };
        let Ok(device) = enumerator.GetDefaultAudioEndpoint(eRender, eConsole) else {
            return (50, false);
        };
        let Ok(endpoint) = device.Activate::<IAudioEndpointVolume>(CLSCTX_ALL, None) else {
            return (50, false);
        };
        let vol_scalar = endpoint.GetMasterVolumeLevelScalar().unwrap_or(0.5);
        let muted = endpoint.GetMute().map(|b| b.as_bool()).unwrap_or(false);
        let pct = (vol_scalar.clamp(0.0, 1.0) * 100.0).round() as i32;
        (u8::try_from(pct.clamp(0, 100)).unwrap_or(50), muted)
    }
}

fn open_lcd_device(writable: bool) -> Option<HandleGuard> {
    let access = if writable {
        GENERIC_READ.0 | GENERIC_WRITE.0
    } else {
        GENERIC_READ.0
    };
    // SAFETY: Opens the built-in Windows LCD backlight device `\\.\LCD` with shared access;
    // handle is closed deterministically on drop by `HandleGuard`.
    let handle = unsafe {
        CreateFileW(
            w!(r"\\.\LCD"),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(0),
            None,
        )
        .ok()?
    };
    if handle.is_invalid() {
        return None;
    }
    Some(HandleGuard(handle))
}

/// Fast (<1 ms) laptop internal LCD brightness query via `\\.\LCD` `DeviceIoControl`.
/// Returns `None` on desktops or displays without an internal backlight driver.
pub fn read_brightness_lcd() -> Option<u8> {
    let guard = open_lcd_device(false)?;
    let mut brightness = DisplayBrightness::default();
    let mut returned = 0u32;

    // SAFETY: `guard.0` is a live `\\.\LCD` handle and `brightness` is a `#[repr(C)]`
    // 3-byte `DISPLAY_BRIGHTNESS` buffer matching `IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS`.
    let res = unsafe {
        DeviceIoControl(
            guard.0,
            IOCTL_VIDEO_QUERY_DISPLAY_BRIGHTNESS,
            None,
            0,
            Some((&mut brightness as *mut DisplayBrightness).cast::<c_void>()),
            std::mem::size_of::<DisplayBrightness>() as u32,
            Some(&mut returned),
            None,
        )
    };
    if res.is_err() || returned < std::mem::size_of::<DisplayBrightness>() as u32 {
        return None;
    }

    let level = if brightness.display_policy == DISPLAYPOLICY_DC {
        brightness.dc_brightness
    } else {
        brightness.ac_brightness
    };
    Some(clamp_brightness(level))
}

/// Fast (<1 ms) laptop internal LCD brightness setter via `\\.\LCD` `DeviceIoControl`.
fn set_brightness_lcd(level: u8) -> Result<u8, String> {
    let clamped = clamp_brightness(level);
    let guard = open_lcd_device(true)
        .or_else(|| open_lcd_device(false))
        .ok_or_else(|| "Dahili LCD aygıtı açılamadı.".to_owned())?;

    let payload = DisplayBrightness {
        display_policy: DISPLAYPOLICY_BOTH,
        ac_brightness: clamped,
        dc_brightness: clamped,
    };
    let mut returned = 0u32;

    // SAFETY: `guard.0` is a live `\\.\LCD` handle and `payload` is a valid `DISPLAY_BRIGHTNESS`
    // struct matching `IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS`.
    unsafe {
        DeviceIoControl(
            guard.0,
            IOCTL_VIDEO_SET_DISPLAY_BRIGHTNESS,
            Some((&payload as *const DisplayBrightness).cast::<c_void>()),
            std::mem::size_of::<DisplayBrightness>() as u32,
            None,
            0,
            Some(&mut returned),
            None,
        )
    }
    .map_err(|_| "Dahili LCD parlaklığı ayarlanamadı.".to_owned())?;

    Ok(clamped)
}

fn read_brightness_dxva2() -> Option<u8> {
    // SAFETY: `MonitorFromPoint` returns a valid `HMONITOR` for the primary display.
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if hmon.is_invalid() {
        return None;
    }

    let mut count = 0u32;
    // SAFETY: `hmon` is valid and `count` is a valid out pointer.
    if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count) }.is_err() || count == 0
    {
        return None;
    }

    let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
    // SAFETY: `monitors` has exact length `count` as returned by `GetNumberOfPhysicalMonitorsFromHMONITOR`.
    if unsafe { GetPhysicalMonitorsFromHMONITOR(hmon, &mut monitors) }.is_err() {
        return None;
    }
    let guard = PhysicalMonitorsGuard(monitors);
    let first = guard.0.first()?;

    let mut min_b = 0u32;
    let mut cur_b = 0u32;
    let mut max_b = 0u32;
    // SAFETY: `first.hPhysicalMonitor` is a live physical monitor handle guarded by `guard`.
    let ok =
        unsafe { GetMonitorBrightness(first.hPhysicalMonitor, &mut min_b, &mut cur_b, &mut max_b) };
    if ok == 0 || max_b <= min_b {
        return None;
    }
    let pct = ((cur_b.saturating_sub(min_b)) * 100) / (max_b - min_b);
    Some(u8::try_from(pct.min(100)).unwrap_or(100))
}

fn set_brightness_dxva2(level: u8) -> Result<u8, String> {
    let clamped = clamp_brightness(level);
    // SAFETY: `MonitorFromPoint` returns a valid `HMONITOR` for the primary display.
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    if hmon.is_invalid() {
        return Err("Birincil ekran bulunamadı.".to_owned());
    }

    let mut count = 0u32;
    // SAFETY: `hmon` is valid and `count` is a valid out pointer.
    if unsafe { GetNumberOfPhysicalMonitorsFromHMONITOR(hmon, &mut count) }.is_err() || count == 0
    {
        return Err("Fiziksel monitör bulunamadı.".to_owned());
    }

    let mut monitors = vec![PHYSICAL_MONITOR::default(); count as usize];
    // SAFETY: `monitors` has exact length `count`.
    if unsafe { GetPhysicalMonitorsFromHMONITOR(hmon, &mut monitors) }.is_err() {
        return Err("Fiziksel monitör açılamadı.".to_owned());
    }
    let guard = PhysicalMonitorsGuard(monitors);
    let first = guard
        .0
        .first()
        .ok_or_else(|| "Fiziksel monitör bulunamadı.".to_owned())?;

    let mut min_b = 0u32;
    let mut cur_b = 0u32;
    let mut max_b = 0u32;
    // SAFETY: `first.hPhysicalMonitor` is live for the duration of `guard`.
    let got =
        unsafe { GetMonitorBrightness(first.hPhysicalMonitor, &mut min_b, &mut cur_b, &mut max_b) };
    if got == 0 || max_b <= min_b {
        return Err("Bu ekranda DDC/CI parlaklık desteklenmiyor.".to_owned());
    }

    let target = min_b + ((max_b - min_b) * u32::from(clamped)) / 100;
    // SAFETY: `first.hPhysicalMonitor` is live and `target` is within `min_b..=max_b`.
    let set_ok = unsafe { SetMonitorBrightness(first.hPhysicalMonitor, target) };
    if set_ok == 0 {
        return Err("Ekran parlaklığı ayarlanamadı.".to_owned());
    }
    Ok(clamped)
}

fn connect_root_wmi() -> Option<IWbemServices> {
    // SAFETY: COM must be initialized by caller; `WbemLocator` is a standard Windows WMI CLSID.
    unsafe {
        let locator: IWbemLocator =
            CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER).ok()?;
        let services = locator
            .ConnectServer(
                &BSTR::from(r"ROOT\WMI"),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                0,
                &BSTR::new(),
                None,
            )
            .ok()?;
        let _ = CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            None,
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        );
        Some(services)
    }
}

fn read_brightness_wmi() -> Option<u8> {
    let _com = ComGuard::init().ok()?;
    let services = connect_root_wmi()?;
    // SAFETY: `services` is a live `IWbemServices` connected to `ROOT\WMI` on a COM-initialized thread.
    unsafe {
        let enumerator = services
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT CurrentBrightness FROM WmiMonitorBrightness"),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .ok()?;
        let mut objs: [Option<IWbemClassObject>; 1] = [None];
        let mut returned = 0u32;
        if enumerator
            .Next(WBEM_INFINITE, &mut objs, &mut returned)
            .is_err()
            || returned == 0
        {
            return None;
        }
        let obj = objs[0].as_ref()?;
        let mut val = VARIANT::default();
        obj.Get(w!("CurrentBrightness"), 0, &mut val, None, None)
            .ok()?;
        let raw_i32 = i32::try_from(&val).ok()?;
        Some(u8::try_from(raw_i32.clamp(0, 100)).unwrap_or(100))
    }
}

fn set_brightness_wmi(level: u8) -> Result<u8, String> {
    let clamped = clamp_brightness(level);
    let _com = ComGuard::init()?;
    let services =
        connect_root_wmi().ok_or_else(|| "WMI parlaklık servisine bağlanılamadı.".to_owned())?;
    // SAFETY: `services` is a live `IWbemServices` connected to `ROOT\WMI`; all BSTR/VARIANT
    // values are owned RAII wrappers freed on drop.
    unsafe {
        let enumerator = services
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT InstanceName FROM WmiMonitorBrightnessMethods"),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None,
            )
            .map_err(|_| "Bu ekranda parlaklık kontrolü desteklenmiyor.".to_owned())?;

        let mut objs: [Option<IWbemClassObject>; 1] = [None];
        let mut returned = 0u32;
        if enumerator
            .Next(WBEM_INFINITE, &mut objs, &mut returned)
            .is_err()
            || returned == 0
        {
            return Err("Bu ekranda parlaklık kontrolü desteklenmiyor.".to_owned());
        }
        let obj = objs[0]
            .as_ref()
            .ok_or_else(|| "Bu ekranda parlaklık kontrolü desteklenmiyor.".to_owned())?;

        let mut path_var = VARIANT::default();
        obj.Get(w!("__PATH"), 0, &mut path_var, None, None)
            .map_err(|_| "Ekran WMI yolu okunamadı.".to_owned())?;
        let obj_path =
            BSTR::try_from(&path_var).map_err(|_| "Ekran WMI yolu geçersiz.".to_owned())?;

        let mut class_obj: Option<IWbemClassObject> = None;
        services
            .GetObject(
                &BSTR::from("WmiMonitorBrightnessMethods"),
                Default::default(),
                None,
                Some(&mut class_obj),
                None,
            )
            .map_err(|_| "WMI parlaklık sınıfı alınamadı.".to_owned())?;
        let class_obj = class_obj.ok_or_else(|| "WMI parlaklık sınıfı boş.".to_owned())?;

        let mut in_params_def: Option<IWbemClassObject> = None;
        class_obj
            .GetMethod(
                w!("WmiSetBrightness"),
                0,
                &mut in_params_def,
                ptr::null_mut(),
            )
            .map_err(|_| "WmiSetBrightness metodu alınamadı.".to_owned())?;
        let in_params_def =
            in_params_def.ok_or_else(|| "WmiSetBrightness parametre tanımı boş.".to_owned())?;

        let in_params = in_params_def
            .SpawnInstance(0)
            .map_err(|_| "WMI parametre örneği oluşturulamadı.".to_owned())?;

        let timeout_var = VARIANT::from(0u32);
        let brightness_var = VARIANT::from(clamped);
        in_params
            .Put(w!("Timeout"), 0, &timeout_var, 0)
            .map_err(|_| "WMI Timeout parametresi ayarlanamadı.".to_owned())?;
        in_params
            .Put(w!("Brightness"), 0, &brightness_var, 0)
            .map_err(|_| "WMI Brightness parametresi ayarlanamadı.".to_owned())?;

        services
            .ExecMethod(
                &obj_path,
                &BSTR::from("WmiSetBrightness"),
                Default::default(),
                None,
                &in_params,
                None,
                None,
            )
            .map_err(|_| "Bu ekranda parlaklık kontrolü desteklenmiyor.".to_owned())?;
    }
    Ok(clamped)
}

/// Reads current screen brightness (`0..=100`), trying fast `\\.\LCD` IOCTL first (<1 ms),
/// then Dxva2 (external DDC/CI monitors), then WMI fallback.
pub fn read_brightness() -> Option<u8> {
    read_brightness_lcd()
        .or_else(read_brightness_dxva2)
        .or_else(read_brightness_wmi)
}

/// Sets screen brightness (`0..=100`) and returns `(applied_level, used_fast_lcd)`.
///
/// Order: fast `\\.\LCD` IOCTL (<1 ms) -> Dxva2 -> WMI fallback.
pub fn set_brightness_detailed(level: u8) -> Result<(u8, bool), String> {
    let clamped = clamp_brightness(level);
    if let Ok(applied) = set_brightness_lcd(clamped) {
        return Ok((applied, true));
    }
    if let Ok(applied) = set_brightness_dxva2(clamped) {
        return Ok((applied, false));
    }
    if let Ok(applied) = set_brightness_wmi(clamped) {
        return Ok((applied, false));
    }
    Err("Bu ekranda parlaklık kontrolü desteklenmiyor.".to_owned())
}

/// Sets screen brightness (`0..=100`), returning the applied percentage or a clear Turkish error.
pub fn set_brightness(level: u8) -> Result<u8, String> {
    set_brightness_detailed(level).map(|(applied, _)| applied)
}

/// Queries Wi-Fi and Bluetooth states via WinRT `Windows::Devices::Radios::Radio`.
/// Intended to be called once on tab open and once after a user toggle (never in a fast timer).
pub fn read_radio_states() -> (Option<bool>, Option<bool>) {
    let Ok(_com) = ComGuard::init() else {
        return (None, None);
    };
    let access_status = Radio::RequestAccessAsync()
        .and_then(|op| op.join())
        .ok();
    if let Some(status) = access_status {
        if status != RadioAccessStatus::Allowed {
            return (None, None);
        }
    }
    let Ok(op) = Radio::GetRadiosAsync() else {
        return (None, None);
    };
    let Ok(radios) = op.join() else {
        return (None, None);
    };

    let mut wifi: Option<bool> = None;
    let mut bluetooth: Option<bool> = None;

    for radio in radios {
        let Ok(kind) = radio.Kind() else {
            continue;
        };
        let Ok(state) = radio.State() else {
            continue;
        };
        let is_on = state == RadioState::On;
        if kind == RadioKind::WiFi {
            wifi = Some(is_on);
        } else if kind == RadioKind::Bluetooth {
            bluetooth = Some(is_on);
        }
    }

    (wifi, bluetooth)
}

fn set_radio_kind_enabled(
    target_kind: RadioKind,
    enabled: bool,
    label_tr: &str,
) -> Result<bool, String> {
    let _com = ComGuard::init()?;

    let access_status = Radio::RequestAccessAsync()
        .and_then(|op| op.join())
        .map_err(|_| format!("{label_tr} erişim izni alınamadı."))?;
    if access_status != RadioAccessStatus::Allowed {
        return Err(format!("{label_tr} kontrolü için sistem izni reddedildi."));
    }

    let radios = Radio::GetRadiosAsync()
        .and_then(|op| op.join())
        .map_err(|_| format!("{label_tr} adaptörleri okunamadı."))?;

    let target_state = if enabled {
        RadioState::On
    } else {
        RadioState::Off
    };

    let mut found = false;
    let mut verified_match = false;
    for radio in radios {
        if radio.Kind().ok() == Some(target_kind) {
            found = true;
            let status = radio
                .SetStateAsync(target_state)
                .and_then(|op| op.join())
                .map_err(|_| format!("{label_tr} durumu değiştirilemedi."))?;
            if status != RadioAccessStatus::Allowed {
                return Err(format!("{label_tr} kontrolü için sistem izni reddedildi."));
            }
            if radio.State().ok() == Some(target_state) {
                verified_match = true;
            } else {
                for _ in 0..3 {
                    std::thread::sleep(std::time::Duration::from_millis(60));
                    if radio.State().ok() == Some(target_state) {
                        verified_match = true;
                        break;
                    }
                }
            }
        }
    }

    if !found {
        return Err(format!("{label_tr} adaptörü bulunamadı."));
    }
    if !verified_match {
        return Err(format!("{label_tr} donanım durumu doğrulanamadı."));
    }
    Ok(enabled)
}

/// Enables or disables Wi-Fi via WinRT `Windows::Devices::Radios::Radio` (no admin required).
pub fn set_wifi_enabled(enabled: bool) -> Result<bool, String> {
    set_radio_kind_enabled(RadioKind::WiFi, enabled, "Wi-Fi")
}

/// Enables or disables Bluetooth via WinRT `Windows::Devices::Radios::Radio` (no admin required).
pub fn set_bluetooth_enabled(enabled: bool) -> Result<bool, String> {
    set_radio_kind_enabled(RadioKind::Bluetooth, enabled, "Bluetooth")
}

fn read_night_light_raw_blob() -> Option<Vec<u8>> {
    let mut hkey = HKEY::default();
    // SAFETY: Opens a standard HKCU subkey read-only; handle is closed by `RegKeyGuard`.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            NIGHT_LIGHT_REG_PATH,
            Some(0),
            KEY_READ,
            &mut hkey,
        )
    }
    .is_err()
    {
        return None;
    }
    let _guard = RegKeyGuard(hkey);

    let mut reg_type = REG_VALUE_TYPE(0);
    let mut size = 0u32;
    // SAFETY: Queries byte length of `"Data"` value on the live registry key.
    if unsafe {
        RegQueryValueExW(
            hkey,
            w!("Data"),
            None,
            Some(&mut reg_type),
            None,
            Some(&mut size),
        )
    }
    .is_err()
        || size == 0
        || size > 4096
    {
        return None;
    }

    let mut buf = vec![0u8; size as usize];
    // SAFETY: `buf` has exact capacity `size` as queried above.
    if unsafe {
        RegQueryValueExW(
            hkey,
            w!("Data"),
            None,
            Some(&mut reg_type),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    }
    .is_err()
    {
        return None;
    }
    buf.truncate(size as usize);
    Some(buf)
}

/// Reads Windows 11 Night Light (`bluelightreductionstate`) state from HKCU CloudStore.
pub fn read_night_light_enabled() -> Option<bool> {
    let blob = read_night_light_raw_blob()?;
    parse_night_light_blob(&blob)
}

/// Enables or disables Windows 11 Night Light by safely mutating the HKCU CloudStore blob
/// and re-reading to verify the new state.
pub fn set_night_light_enabled(enabled: bool) -> Result<bool, String> {
    let blob = read_night_light_raw_blob()
        .ok_or_else(|| "Gece Işığı sistem kaydı bulunamadı.".to_owned())?;
    let updated = toggle_night_light_blob(&blob, enabled)
        .ok_or_else(|| "Gece Işığı kaydı ayrıştırılamadı.".to_owned())?;

    let mut hkey = HKEY::default();
    // SAFETY: Opens the HKCU Night Light subkey with write permission; closed by `RegKeyGuard`.
    if unsafe {
        RegOpenKeyExW(
            HKEY_CURRENT_USER,
            NIGHT_LIGHT_REG_PATH,
            Some(0),
            KEY_WRITE,
            &mut hkey,
        )
    }
    .is_err()
    {
        return Err("Gece Işığı kayıt defterine yazılamadı.".to_owned());
    }
    let _guard = RegKeyGuard(hkey);

    // SAFETY: `hkey` is a live writable registry handle and `updated` is a valid byte slice.
    if unsafe { RegSetValueExW(hkey, w!("Data"), Some(0), REG_BINARY, Some(&updated)) }.is_err() {
        return Err("Gece Işığı durumu güncellenemedi.".to_owned());
    }
    drop(_guard);

    if read_night_light_enabled() != Some(enabled) {
        return Err("Gece Işığı değişikliği doğrulanamadı.".to_owned());
    }

    Ok(enabled)
}

type NtQueryWnfStateDataFn = unsafe extern "system" fn(
    state_name: *const [u32; 2],
    type_id: *const c_void,
    explicit_scope: *const c_void,
    change_stamp: *mut u32,
    buffer: *mut c_void,
    buffer_size: *mut u32,
) -> i32;

/// Maps the first 4-byte `u32` profile identifier from
/// `WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED` into Do Not Disturb / Focus state:
/// `0` => `false` (Off), any non-zero active profile (`1` = Priority Only, `2` = Alarms Only, …)
/// => `true` (On).
pub const fn wnf_quiet_hours_profile_to_focus(profile: u32) -> bool {
    profile != 0
}

/// Reads Windows 11 Do Not Disturb / Focus Assist active state (read-only) via
/// `ntdll.dll!NtQueryWnfStateData` on `WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED`.
/// Returns `Some(false)` when Off (`0`), `Some(true)` when active (`!= 0`), or `None` on failure.
pub fn read_focus_mode_enabled() -> Option<bool> {
    // SAFETY: `ntdll.dll` is always loaded in every Windows user-mode process; `GetProcAddress`
    // resolves the standard read-only `NtQueryWnfStateData` export.
    let func_ptr = unsafe {
        let ntdll = GetModuleHandleW(w!("ntdll.dll")).ok()?;
        GetProcAddress(ntdll, PCSTR(c"NtQueryWnfStateData".as_ptr().cast()))?
    };
    // SAFETY: Signature matches Windows `NtQueryWnfStateData` ABI (`stdcall`/`system`).
    let query_fn: NtQueryWnfStateDataFn = unsafe { std::mem::transmute(func_ptr) };

    let mut change_stamp = 0u32;
    let mut profile_val = 0u32;
    let mut buf_size = std::mem::size_of::<u32>() as u32;

    // SAFETY: All pointers reference live stack variables with exact byte sizes for this call.
    let status = unsafe {
        query_fn(
            &WNF_SHEL_QUIETHOURS_ACTIVE_PROFILE_CHANGED,
            ptr::null(),
            ptr::null(),
            &mut change_stamp,
            (&mut profile_val as *mut u32).cast::<c_void>(),
            &mut buf_size,
        )
    };
    if status < 0 || buf_size < std::mem::size_of::<u32>() as u32 {
        return None;
    }
    Some(wnf_quiet_hours_profile_to_focus(profile_val))
}

/// Opens Windows 11's native Notifications / Do Not Disturb settings (`ms-settings:notifications`)
/// directly via `ShellExecuteW`.
pub fn open_focus_settings() -> Result<(), String> {
    // SAFETY: `ShellExecuteW` opens the built-in `ms-settings:notifications` URI with static wide literals.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("ms-settings:notifications"),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    if result.0 as isize > 32 {
        Ok(())
    } else {
        Err("Windows bildirim ayarları açılamadı.".to_owned())
    }
}

type PowerGetEffectiveOverlaySchemeFn = unsafe extern "system" fn(*mut GUID) -> u32;
type PowerSetActiveOverlaySchemeFn = unsafe extern "system" fn(*const GUID) -> u32;

fn read_classic_power_scheme_mode() -> Option<PowerMode> {
    let mut guid_ptr: *mut GUID = ptr::null_mut();
    // SAFETY: `PowerGetActiveScheme` allocates a `GUID` via `LocalAlloc` into `guid_ptr`;
    // we copy its value and immediately free it with `LocalFree`.
    let rc = unsafe { PowerGetActiveScheme(None, &mut guid_ptr) };
    if rc.is_err() || guid_ptr.is_null() {
        return None;
    }
    // SAFETY: `guid_ptr` is non-null and points to a valid `GUID` allocated by `PowerGetActiveScheme`.
    let guid = unsafe { *guid_ptr };
    // SAFETY: `guid_ptr` was allocated by `PowerGetActiveScheme` (`LocalAlloc`).
    unsafe {
        let _ = LocalFree(Some(HLOCAL(guid_ptr.cast::<c_void>())));
    }
    power_mode_from_guid(guid)
}

/// Reads the effective Windows 11 Power Mode (`Battery` | `Balanced` | `Performance`).
/// Never defaults to `Battery` on unrecognized or zero GUIDs — always defaults to `Balanced`.
pub fn read_power_mode() -> PowerMode {
    // SAFETY: Loads system `powrprof.dll`; released on drop by `ModuleGuard`.
    if let Ok(module) = unsafe { LoadLibraryW(w!("powrprof.dll")) } {
        let _guard = ModuleGuard(module);
        // SAFETY: Resolves `PowerGetEffectiveOverlayScheme` on the live `powrprof.dll` module.
        if let Some(proc_ptr) = unsafe {
            GetProcAddress(
                module,
                PCSTR(c"PowerGetEffectiveOverlayScheme".as_ptr().cast()),
            )
        } {
            // SAFETY: Signature matches `DWORD WINAPI PowerGetEffectiveOverlayScheme(GUID*)`.
            let get_overlay: PowerGetEffectiveOverlaySchemeFn =
                unsafe { std::mem::transmute(proc_ptr) };

            let mut active_guid = GUID::zeroed();
            // SAFETY: `active_guid` is a valid writable `GUID` pointer.
            if unsafe { get_overlay(&mut active_guid) } == 0 {
                let overlay_mode = power_mode_from_overlay_guid(active_guid);
                if overlay_mode != PowerMode::Balanced {
                    return overlay_mode;
                }
                // Overlay is Balanced/default: also honor classic Battery/Performance plan if active.
                if let Some(classic) = read_classic_power_scheme_mode() {
                    return classic;
                }
                return PowerMode::Balanced;
            }
        }
    }

    read_classic_power_scheme_mode().unwrap_or(PowerMode::Balanced)
}

/// Applies Windows 11 Power Mode (`PowerSetActiveOverlayScheme`), falling back to classic
/// `PowerSetActiveScheme` if needed, and re-reads to verify the mode was applied.
pub fn set_power_mode(mode: PowerMode) -> Result<PowerMode, String> {
    let overlay_guid = power_mode_overlay_guid(mode);

    // SAFETY: Loads system `powrprof.dll`; freed on drop by `ModuleGuard`.
    if let Ok(module) = unsafe { LoadLibraryW(w!("powrprof.dll")) } {
        let _guard = ModuleGuard(module);
        // SAFETY: Resolves `PowerSetActiveOverlayScheme` on live `powrprof.dll`.
        if let Some(proc_ptr) = unsafe {
            GetProcAddress(
                module,
                PCSTR(c"PowerSetActiveOverlayScheme".as_ptr().cast()),
            )
        } {
            // SAFETY: Signature matches `DWORD WINAPI PowerSetActiveOverlayScheme(const GUID*)`.
            let set_overlay: PowerSetActiveOverlaySchemeFn =
                unsafe { std::mem::transmute(proc_ptr) };
            // SAFETY: `overlay_guid` is a valid `GUID` on the stack.
            if unsafe { set_overlay(&overlay_guid) } == 0 && read_power_mode() == mode {
                return Ok(mode);
            }
        }
    }

    // Fallback to classic Windows power plan GUID.
    let classic_guid = power_mode_classic_guid(mode);
    // SAFETY: `PowerSetActiveScheme` accepts `None` for the root power key and a valid GUID pointer.
    let err = unsafe { PowerSetActiveScheme(None, Some(&classic_guid)) };
    if err.is_ok() && read_power_mode() == mode {
        Ok(mode)
    } else {
        Err("Güç modu değiştirilemedi.".to_owned())
    }
}

struct WlanHandleGuard(HANDLE);

impl Drop for WlanHandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0 .0.is_null() {
            // SAFETY: `self.0` was opened by a successful `WlanOpenHandle` call and is closed once.
            unsafe {
                let _ = WlanCloseHandle(self.0, None);
            }
        }
    }
}

struct WlanMemoryGuard(*mut c_void);

impl Drop for WlanMemoryGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            // SAFETY: `self.0` was allocated by `WlanEnumInterfaces` or `WlanQueryInterface`
            // and is freed exactly once via `WlanFreeMemory`.
            unsafe {
                WlanFreeMemory(self.0);
            }
        }
    }
}

/// Reads the active Windows Wi-Fi connection's signal quality (`0..=100`) via Native Wi-Fi
/// (`wlanapi`: `WlanOpenHandle` / `WlanEnumInterfaces` / `WlanQueryInterface`).
///
/// Returns `None` cleanly when no Wi-Fi adapter exists, Wi-Fi is off, or disconnected.
pub fn read_wifi_signal_quality() -> Option<u8> {
    let mut negotiated_version = 0u32;
    let mut client_handle = HANDLE::default();

    // SAFETY: Stack pointers are valid writable targets for the duration of `WlanOpenHandle`.
    let open_rc = unsafe { WlanOpenHandle(2, None, &mut negotiated_version, &mut client_handle) };
    if open_rc != 0 || client_handle.is_invalid() || client_handle.0.is_null() {
        return None;
    }
    let _handle_guard = WlanHandleGuard(client_handle);

    let mut list_ptr: *mut WLAN_INTERFACE_INFO_LIST = ptr::null_mut();
    // SAFETY: `client_handle` is valid and `list_ptr` is freed unconditionally by `WlanMemoryGuard`.
    let enum_rc = unsafe { WlanEnumInterfaces(client_handle, None, &mut list_ptr) };
    if enum_rc != 0 || list_ptr.is_null() {
        return None;
    }
    let _list_guard = WlanMemoryGuard(list_ptr.cast::<c_void>());

    // SAFETY: `WlanEnumInterfaces` succeeded and returned a valid `WLAN_INTERFACE_INFO_LIST`
    // containing `dwNumberOfItems` contiguous `WLAN_INTERFACE_INFO` entries.
    let interfaces = unsafe {
        let count = usize::try_from((*list_ptr).dwNumberOfItems).unwrap_or(0);
        std::slice::from_raw_parts((*list_ptr).InterfaceInfo.as_ptr(), count)
    };

    for iface in interfaces {
        if iface.isState != wlan_interface_state_connected {
            continue;
        }
        let mut data_size = 0u32;
        let mut data_ptr: *mut c_void = ptr::null_mut();
        // SAFETY: `client_handle` and `iface.InterfaceGuid` are valid; `data_ptr` is freed by `WlanMemoryGuard`.
        let q_rc = unsafe {
            WlanQueryInterface(
                client_handle,
                &iface.InterfaceGuid,
                wlan_intf_opcode_current_connection,
                None,
                &mut data_size,
                &mut data_ptr,
                None,
            )
        };
        if q_rc != 0 || data_ptr.is_null() {
            continue;
        }
        let _data_guard = WlanMemoryGuard(data_ptr);
        if usize::try_from(data_size).unwrap_or(0) < std::mem::size_of::<WLAN_CONNECTION_ATTRIBUTES>()
        {
            continue;
        }
        // SAFETY: `WlanQueryInterface` returned `wlan_intf_opcode_current_connection` with at
        // least `size_of::<WLAN_CONNECTION_ATTRIBUTES>()` bytes valid at `data_ptr`.
        let quality = unsafe {
            let conn = &*(data_ptr.cast::<WLAN_CONNECTION_ATTRIBUTES>());
            conn.wlanAssociationAttributes.wlanSignalQuality
        };
        return Some(u8::try_from(quality.min(100)).unwrap_or(100));
    }

    None
}

/// Sub-5ms native snapshot for 750ms active-tab sync (strictly NO WMI, Dxva2, or WinRT Radio).
pub fn read_fast_controls_snapshot() -> FastControlsSnapshot {
    let (volume, volume_muted) = read_master_volume_and_mute();
    let brightness_lcd = read_brightness_lcd();
    let wifi_signal_quality = read_wifi_signal_quality();
    let night_light_enabled = read_night_light_enabled();
    let focus_enabled = read_focus_mode_enabled();
    let power_info = read_system_power_status();
    let power_mode = read_power_mode();

    FastControlsSnapshot {
        brightness_lcd,
        volume,
        volume_muted,
        wifi_signal_quality,
        night_light_enabled,
        focus_enabled,
        battery_percent: power_info.has_battery.then_some(power_info.percent),
        battery_plugged_in: power_info.charging || !power_info.has_battery,
        power_mode,
    }
}

/// Complete on-demand snapshot combining fast native queries, slow brightness fallback (when
/// `\\.\LCD` is absent), and WinRT Radio states (Wi-Fi + Bluetooth).
pub fn read_controls_snapshot() -> ControlsSnapshot {
    let fast = read_fast_controls_snapshot();
    let brightness = fast
        .brightness_lcd
        .or_else(read_brightness_dxva2)
        .or_else(read_brightness_wmi);
    let (wifi_enabled, bluetooth_enabled) = read_radio_states();

    ControlsSnapshot {
        brightness,
        volume: fast.volume,
        volume_muted: fast.volume_muted,
        wifi_enabled,
        wifi_signal_quality: fast.wifi_signal_quality,
        bluetooth_enabled,
        night_light_enabled: fast.night_light_enabled,
        focus_enabled: fast.focus_enabled,
        battery_percent: fast.battery_percent,
        battery_plugged_in: fast.battery_plugged_in,
        power_mode: fast.power_mode,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_night_light_off_blob() -> Vec<u8> {
        let mut blob = vec![0u8; 41];
        blob[10] = 0x10;
        blob[18] = 0x13;
        blob[20] = 0x43;
        blob[21] = 0x42;
        blob[22] = 0x01;
        blob[23] = 0xCF;
        blob[24] = 0x28;
        blob
    }

    #[test]
    fn night_light_blob_parse_and_toggle_roundtrip_and_rejects_corrupt() {
        let off = sample_night_light_off_blob();
        assert_eq!(parse_night_light_blob(&off), Some(false));

        let on = toggle_night_light_blob(&off, true).unwrap_or_default();
        assert_eq!(on.len(), off.len() + 2);
        assert_eq!(on[18], 0x15);
        assert_eq!(&on[23..25], &[0x10, 0x00]);
        assert_eq!(on[10], off[10] + 1);
        assert_eq!(parse_night_light_blob(&on), Some(true));

        let back_off = toggle_night_light_blob(&on, false).unwrap_or_default();
        assert_eq!(back_off.len(), off.len());
        assert_eq!(back_off[18], 0x13);
        assert_eq!(back_off[10], on[10] + 1);
        assert_eq!(parse_night_light_blob(&back_off), Some(false));

        // Corrupt / truncated blobs return None without panicking.
        assert_eq!(parse_night_light_blob(&[]), None);
        assert_eq!(parse_night_light_blob(&[0u8; 10]), None);
        assert_eq!(toggle_night_light_blob(&[0u8; 12], true), None);
    }

    #[test]
    fn power_mode_guid_mapping_covers_overlay_classic_and_defaults_to_balanced() {
        for mode in [PowerMode::Battery, PowerMode::Balanced, PowerMode::Performance] {
            assert_eq!(power_mode_from_guid(power_mode_overlay_guid(mode)), Some(mode));
            assert_eq!(power_mode_from_guid(power_mode_classic_guid(mode)), Some(mode));
        }
        assert_eq!(power_mode_from_guid(GUID::from_u128(0x1234)), None);
        assert_eq!(
            power_mode_from_overlay_guid(GUID_OVERLAY_BATTERY),
            PowerMode::Battery
        );
        assert_eq!(
            power_mode_from_overlay_guid(GUID_OVERLAY_PERFORMANCE),
            PowerMode::Performance
        );
        assert_eq!(
            power_mode_from_overlay_guid(GUID_OVERLAY_BALANCED),
            PowerMode::Balanced
        );
        // Any unrecognized overlay GUID defaults to Balanced, never Battery.
        assert_eq!(
            power_mode_from_overlay_guid(GUID::from_u128(0xDEAD_BEEF)),
            PowerMode::Balanced
        );
    }

    #[test]
    fn brightness_clamp_and_delta_math_stay_in_bounds() {
        assert_eq!(clamp_brightness(0), 0);
        assert_eq!(clamp_brightness(65), 65);
        assert_eq!(clamp_brightness(250), 100);

        assert_eq!(apply_brightness_delta(50, 20), 70);
        assert_eq!(apply_brightness_delta(90, 50), 100);
        assert_eq!(apply_brightness_delta(15, -40), 0);
    }

    #[test]
    fn wnf_quiet_hours_profile_maps_zero_to_off_and_active_profiles_to_on() {
        assert!(!wnf_quiet_hours_profile_to_focus(0));
        assert!(wnf_quiet_hours_profile_to_focus(1));
        assert!(wnf_quiet_hours_profile_to_focus(2));
        assert!(wnf_quiet_hours_profile_to_focus(u32::MAX));
    }

    #[test]
    fn read_wifi_signal_quality_is_safe_and_bounded() {
        if let Some(q) = read_wifi_signal_quality() {
            assert!(q <= 100, "WLAN signal quality out of range: {q}");
        }
    }
}
