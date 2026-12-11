use std::mem::size_of;

use tracing::{debug, warn};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, HMONITOR, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};

use crate::error::Win32Error;
use crate::geometry::{ScreenRect, DEFAULT_DPI};

/// Enables `PerMonitorV2` DPI awareness for the current process.
///
/// Must be called before creating any Win32 windows. Failure (for example if DPI
/// awareness was already configured via application manifest) is logged and ignored.
pub fn enable_per_monitor_v2() {
    // SAFETY: `SetProcessDpiAwarenessContext` accepts the predefined pseudo-handle
    // `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2` and requires no pointer lifetimes.
    let result = unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
    match result {
        Ok(()) => debug!("enabled PerMonitorV2 DPI awareness"),
        Err(err) => warn!(error = %err, "SetProcessDpiAwarenessContext(PerMonitorV2) failed or already set"),
    }
}

/// Queries the primary monitor's work area (`rcWork`) in physical screen pixels.
pub fn primary_monitor_work_area() -> Result<ScreenRect, Win32Error> {
    primary_monitor_bounds(false)
}

/// Queries the primary monitor's full monitor rect (`rcMonitor` when
/// `use_full_monitor_top` is `true`) or work area (`rcWork` when `false`).
pub fn primary_monitor_bounds(use_full_monitor_top: bool) -> Result<ScreenRect, Win32Error> {
    // SAFETY: `MonitorFromPoint` with `MONITOR_DEFAULTTOPRIMARY` is a read-only
    // Win32 query that always returns a valid primary monitor handle when a display exists.
    let monitor = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    monitor_bounds(monitor, use_full_monitor_top)
}

/// Queries the work area (`rcWork`) of the monitor containing `hwnd` (or primary fallback).
pub fn window_monitor_work_area(hwnd: HWND) -> Result<ScreenRect, Win32Error> {
    window_monitor_bounds(hwnd, false)
}

/// Queries `rcMonitor` (when `use_full_monitor_top` is `true`) or `rcWork` (when `false`)
/// of the monitor containing `hwnd`.
pub fn window_monitor_bounds(
    hwnd: HWND,
    use_full_monitor_top: bool,
) -> Result<ScreenRect, Win32Error> {
    // SAFETY: `MonitorFromWindow` validates `hwnd` internally and falls back to the
    // primary monitor when `MONITOR_DEFAULTTOPRIMARY` is specified.
    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTOPRIMARY) };
    monitor_bounds(monitor, use_full_monitor_top)
}

/// Returns the current DPI for `hwnd`, defaulting to 96 DPI if unavailable.
pub fn window_dpi(hwnd: HWND) -> u32 {
    // SAFETY: `GetDpiForWindow` safely handles any `HWND` and returns 0 on error.
    let dpi = unsafe { GetDpiForWindow(hwnd) };
    if dpi == 0 {
        DEFAULT_DPI
    } else {
        dpi
    }
}

fn monitor_bounds(monitor: HMONITOR, use_full_monitor_top: bool) -> Result<ScreenRect, Win32Error> {
    let mut info = MONITORINFO {
        cbSize: u32::try_from(size_of::<MONITORINFO>()).unwrap_or(40),
        ..Default::default()
    };

    // SAFETY: `info` is properly initialized with its exact byte size in `cbSize`
    // and remains valid for the duration of the synchronous `GetMonitorInfoW` call.
    let ok = unsafe { GetMonitorInfoW(monitor, &mut info) };
    if !ok.as_bool() {
        return Err(Win32Error::MonitorInfoUnavailable);
    }

    let rc = if use_full_monitor_top {
        info.rcMonitor
    } else {
        info.rcWork
    };
    Ok(ScreenRect::new(rc.left, rc.top, rc.right, rc.bottom))
}
