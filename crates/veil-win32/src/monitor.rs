use std::mem::size_of;
use std::ptr;

use veil_core::MonitorInfo;
use tracing::trace;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, MonitorFromWindow, HDC, HMONITOR, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

use crate::geometry::DEFAULT_DPI;

/// Enumerates all currently attached physical display monitors with their virtual-desktop
/// rectangles and per-monitor effective DPI scale factors.
///
/// Primary display is sorted first, followed by secondary displays ordered by device name.
pub fn enumerate_monitors() -> Vec<MonitorInfo> {
    let mut monitors: Vec<MonitorInfo> = Vec::new();
    let lparam = LPARAM(ptr::from_mut(&mut monitors) as isize);

    // SAFETY: `enum_monitor_proc` executes synchronously during `EnumDisplayMonitors`,
    // and `monitors` stays exclusively borrowed on this stack frame until the call returns.
    let ok = unsafe { EnumDisplayMonitors(None, None, Some(enum_monitor_proc), lparam) };
    if !ok.as_bool() {
        trace!("EnumDisplayMonitors returned FALSE");
    }

    monitors.sort_by(|a, b| {
        b.is_primary
            .cmp(&a.is_primary)
            .then_with(|| a.device_name.cmp(&b.device_name))
    });
    monitors
}

/// Resolves the display device name (e.g. `\\.\DISPLAY1`) of the monitor hosting `hwnd`.
pub fn monitor_device_for_window(hwnd: HWND) -> Option<String> {
    if hwnd.0.is_null() {
        return None;
    }

    // SAFETY: `MonitorFromWindow` validates `hwnd` and returns the nearest display handle.
    let hmonitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    if hmonitor.0.is_null() {
        return None;
    }

    query_monitor_info_ex(hmonitor).map(|info| decode_wide_null_terminated(&info.szDevice))
}

/// Formats a human-readable display label such as `DISPLAY1 (1920×1080)`.
pub fn format_monitor_label(device_name: &str, width: i32, height: i32) -> String {
    let short = device_name
        .strip_prefix(r"\\.\")
        .unwrap_or(device_name)
        .trim();
    let prefix = if short.is_empty() { "DISPLAY" } else { short };
    format!("{prefix} ({width}×{height})")
}

fn decode_wide_null_terminated(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

fn query_monitor_info_ex(hmonitor: HMONITOR) -> Option<MONITORINFOEXW> {
    let mut info = MONITORINFOEXW {
        monitorInfo: MONITORINFO {
            cbSize: u32::try_from(size_of::<MONITORINFOEXW>()).unwrap_or(104),
            ..Default::default()
        },
        szDevice: [0u16; 32],
    };

    // SAFETY: `MONITORINFOEXW` begins with `MONITORINFO` and has its exact byte size
    // written into `monitorInfo.cbSize`, matching Win32's documented `GetMonitorInfoW` ABI.
    let ok = unsafe {
        GetMonitorInfoW(
            hmonitor,
            ptr::from_mut(&mut info).cast::<MONITORINFO>(),
        )
    };
    if ok.as_bool() {
        Some(info)
    } else {
        None
    }
}

fn query_monitor_dpi_scale(hmonitor: HMONITOR) -> f32 {
    let mut dpi_x: u32 = DEFAULT_DPI;
    let mut dpi_y: u32 = DEFAULT_DPI;

    // SAFETY: `hmonitor` is a valid monitor handle from `EnumDisplayMonitors`, and both
    // output pointers reference initialized stack variables for the synchronous call.
    match unsafe { GetDpiForMonitor(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) } {
        Ok(()) if dpi_x > 0 => dpi_x as f32 / DEFAULT_DPI as f32,
        Ok(()) => 1.0,
        Err(err) => {
            trace!(error = %err, "GetDpiForMonitor failed; falling back to 96 DPI (1.0x)");
            1.0
        }
    }
}

// SAFETY: Synchronous Win32 `MONITORENUMPROC` callback invoked by `EnumDisplayMonitors`
// with `lparam` pointing to our caller-owned `Vec<MonitorInfo>`.
unsafe extern "system" fn enum_monitor_proc(
    hmonitor: HMONITOR,
    _hdc: HDC,
    _clip_rect: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    let out_ptr = lparam.0 as *mut Vec<MonitorInfo>;
    if out_ptr.is_null() {
        return BOOL::from(false);
    }

    if let Some(info) = query_monitor_info_ex(hmonitor) {
        let device_name = decode_wide_null_terminated(&info.szDevice);
        let rc = info.monitorInfo.rcMonitor;
        let width = (rc.right - rc.left).max(0);
        let height = (rc.bottom - rc.top).max(0);
        let is_primary = (info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
        let dpi_scale = query_monitor_dpi_scale(hmonitor);
        let label = format_monitor_label(&device_name, width, height);

        // SAFETY: `out_ptr` is a live mutable pointer to the caller's stack `Vec<MonitorInfo>`
        // for the synchronous duration of `EnumDisplayMonitors`.
        unsafe {
            (*out_ptr).push(MonitorInfo {
                device_name,
                label,
                x: rc.left,
                y: rc.top,
                width,
                height,
                dpi_scale,
                is_primary,
            });
        }
    }

    BOOL::from(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_monitor_label_stripping_win32_device_prefix() {
        assert_eq!(
            format_monitor_label(r"\\.\DISPLAY1", 1920, 1080),
            "DISPLAY1 (1920×1080)"
        );
        assert_eq!(
            format_monitor_label("DISPLAY2", 2560, 1440),
            "DISPLAY2 (2560×1440)"
        );
        assert_eq!(format_monitor_label("", 1280, 720), "DISPLAY (1280×720)");
    }

    #[test]
    fn decodes_null_terminated_utf16_device_name() {
        let mut buf = [0u16; 32];
        for (slot, unit) in buf.iter_mut().zip(r"\\.\DISPLAY2".encode_utf16()) {
            *slot = unit;
        }
        assert_eq!(decode_wide_null_terminated(&buf), r"\\.\DISPLAY2");
    }
}
