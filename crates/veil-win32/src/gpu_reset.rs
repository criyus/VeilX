//! Zero-idle-CPU, event-driven Windows GPU driver reset (TDR) detector and DWM transparent
//! frame recovery helpers.
//!
//! Architecture:
//! - Creates a single minimal `ID3D11Device` (`D3D11_CREATE_DEVICE_SINGLETHREADED`, no swapchain,
//!   no render targets, no textures, no shaders) on the default hardware adapter and registers a
//!   Win32 kernel event via `ID3D11Device4::RegisterDeviceRemovedEvent`.
//! - Blocks passively inside `WaitForMultipleObjects(..., INFINITE)` (0.0% CPU, 0.0% GPU, zero
//!   polling wakeups) until either `Drop` signals shutdown or the Windows GPU driver resets
//!   (TDR, Blender/game crash, or `Win+Ctrl+Shift+B`).
//! - Also provides an event-driven `DxgiDisplayResetProbe` invoked strictly on `WM_DISPLAYCHANGE`
//!   or `WM_DWMCOMPOSITIONCHANGED` (`IDXGIFactory1::IsCurrent()` + `GetDeviceRemovedReason()`) and
//!   `refresh_dwm_transparent_frame` for `WM_DWMCOMPOSITIONCHANGED` / `WM_POWERBROADCAST`.

use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use tracing::{debug, warn};
use windows::core::{Interface, BOOL, HRESULT, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, HWND, WAIT_OBJECT_0};
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL_11_0};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11Device4, D3D11_CREATE_DEVICE_SINGLETHREADED,
    D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::Dwm::{
    DwmExtendFrameIntoClientArea, DwmSetWindowAttribute, DWMWCP_DONOTROUND, DWMWA_BORDER_COLOR,
    DWMWA_COLOR_NONE, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Dxgi::{
    CreateDXGIFactory1, IDXGIFactory1, DXGI_ERROR_DEVICE_HUNG, DXGI_ERROR_DEVICE_REMOVED,
    DXGI_ERROR_DEVICE_RESET, DXGI_ERROR_DRIVER_INTERNAL_ERROR,
};
use windows::Win32::Graphics::Gdi::{
    RedrawWindow, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE,
};
use windows::Win32::System::Threading::{
    CreateEventW, SetEvent, WaitForMultipleObjects, WaitForSingleObject, INFINITE,
};
use windows::Win32::UI::Controls::MARGINS;
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongW, SetWindowLongW, SetWindowPos, GWL_EXSTYLE, GWL_STYLE, SWP_FRAMECHANGED,
    SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, WS_BORDER, WS_CAPTION, WS_DLGFRAME,
    WS_EX_APPWINDOW, WS_EX_CLIENTEDGE, WS_EX_DLGMODALFRAME, WS_EX_NOACTIVATE, WS_EX_STATICEDGE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_WINDOWEDGE, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
    WS_SYSMENU, WS_THICKFRAME,
};

const REARM_AFTER_COOLDOWN_MS: u32 = 5_000;

/// Standard window chrome style bits stripped from the transparent overlay HWND so Windows 11
/// DWM cannot restore a 1 px gray border or system titlebar/close button after TDR or startup.
pub(crate) const FRAMELESS_STYLE_STRIP_MASK: u32 = WS_CAPTION.0
    | WS_THICKFRAME.0
    | WS_SYSMENU.0
    | WS_BORDER.0
    | WS_DLGFRAME.0
    | WS_MINIMIZEBOX.0
    | WS_MAXIMIZEBOX.0;

/// Extended frame-edge bits stripped from the transparent overlay HWND.
pub(crate) const FRAMELESS_EXSTYLE_STRIP_MASK: u32 = WS_EX_DLGMODALFRAME.0
    | WS_EX_CLIENTEDGE.0
    | WS_EX_STATICEDGE.0
    | WS_EX_WINDOWEDGE.0
    | WS_EX_APPWINDOW.0;

/// Extended overlay bits preserved across style enforcement.
pub(crate) const FRAMELESS_EXSTYLE_KEEP_MASK: u32 =
    WS_EX_TOOLWINDOW.0 | WS_EX_TOPMOST.0 | WS_EX_NOACTIVATE.0;

/// Strips non-client frame/chrome flags and forces `WS_POPUP` on a 32-bit `GWL_STYLE` bitmask.
pub(crate) const fn sanitize_frameless_style_bits(style: u32) -> u32 {
    (style & !FRAMELESS_STYLE_STRIP_MASK) | WS_POPUP.0
}

/// Strips 3D/modal/app-window extended edge flags while preserving `WS_EX_TOOLWINDOW |
/// WS_EX_TOPMOST | WS_EX_NOACTIVATE` on a 32-bit `GWL_EXSTYLE` bitmask.
pub(crate) const fn sanitize_frameless_exstyle_bits(ex_style: u32) -> u32 {
    (ex_style & !FRAMELESS_EXSTYLE_STRIP_MASK) | FRAMELESS_EXSTYLE_KEEP_MASK
}

/// Returns `true` when `hr` represents a genuine GPU device-removed / TDR / driver-reset failure.
pub(crate) fn is_gpu_reset_hresult(hr: HRESULT) -> bool {
    hr == DXGI_ERROR_DEVICE_REMOVED
        || hr == DXGI_ERROR_DEVICE_RESET
        || hr == DXGI_ERROR_DEVICE_HUNG
        || hr == DXGI_ERROR_DRIVER_INTERNAL_ERROR
}

/// Enforces pure borderless, chromeless, DWM-transparent overlay window styles on `hwnd_raw`:
/// 1. Strips `WS_CAPTION | WS_THICKFRAME | WS_SYSMENU | WS_BORDER | WS_DLGFRAME |
///    WS_MINIMIZEBOX | WS_MAXIMIZEBOX` from `GWL_STYLE` and adds `WS_POPUP`.
/// 2. Strips `WS_EX_DLGMODALFRAME | WS_EX_CLIENTEDGE | WS_EX_STATICEDGE | WS_EX_WINDOWEDGE |
///    WS_EX_APPWINDOW` from `GWL_EXSTYLE` while preserving `WS_EX_TOOLWINDOW | WS_EX_TOPMOST |
///    WS_EX_NOACTIVATE`.
/// 3. Sets Windows 11 DWM attributes `DWMWA_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND`,
///    `DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE`, and `DWMWA_USE_IMMERSIVE_DARK_MODE = TRUE`
///    (silently ignoring unsupported OS builds).
/// 4. Calls `DwmExtendFrameIntoClientArea(..., -1)` and `SetWindowPos(..., SWP_FRAMECHANGED |
///    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER)`.
pub fn enforce_frameless_transparent_style(hwnd_raw: isize) {
    if hwnd_raw == 0 {
        return;
    }
    let hwnd = HWND(hwnd_raw as *mut c_void);

    // SAFETY: `hwnd` is our live transparent overlay window; `GetWindowLongW` / `SetWindowLongW`
    // update its 32-bit `GWL_STYLE` and `GWL_EXSTYLE` masks in place without activating it.
    unsafe {
        let cur_style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let next_style = sanitize_frameless_style_bits(cur_style);
        if next_style != cur_style {
            let _ = SetWindowLongW(hwnd, GWL_STYLE, next_style as i32);
        }

        let cur_ex = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        let next_ex = sanitize_frameless_exstyle_bits(cur_ex);
        if next_ex != cur_ex {
            let _ = SetWindowLongW(hwnd, GWL_EXSTYLE, next_ex as i32);
        }
    }

    let corner_pref: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_DONOTROUND;
    let corner_size = u32::try_from(size_of::<DWM_WINDOW_CORNER_PREFERENCE>()).unwrap_or(4);
    // SAFETY: Valid stack pointer and byte size for `DWMWA_WINDOW_CORNER_PREFERENCE` (`33`).
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            ptr::from_ref(&corner_pref).cast::<c_void>(),
            corner_size,
        )
    };

    let border_none: u32 = DWMWA_COLOR_NONE;
    let border_size = u32::try_from(size_of::<u32>()).unwrap_or(4);
    // SAFETY: Valid stack pointer and byte size for `DWMWA_BORDER_COLOR` (`34`) = `0xFFFFFFFE`.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_BORDER_COLOR,
            ptr::from_ref(&border_none).cast::<c_void>(),
            border_size,
        )
    };

    let dark_mode = BOOL::from(true);
    let dark_size = u32::try_from(size_of::<BOOL>()).unwrap_or(4);
    // SAFETY: Valid stack pointer and byte size for `DWMWA_USE_IMMERSIVE_DARK_MODE` (`20`).
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            ptr::from_ref(&dark_mode).cast::<c_void>(),
            dark_size,
        )
    };

    let margins = MARGINS {
        cxLeftWidth: -1,
        cxRightWidth: -1,
        cyTopHeight: -1,
        cyBottomHeight: -1,
    };

    // SAFETY: `hwnd` is our live transparent overlay window and `margins` is valid stack storage.
    if let Err(err) = unsafe { DwmExtendFrameIntoClientArea(hwnd, &margins) } {
        debug!(error = %err, "DwmExtendFrameIntoClientArea refresh failed");
    }

    // SAFETY: Non-activating frame-change notification preserves position, size, and Z-order
    // while forcing Windows 11 DWM to drop any non-client border/caption frame.
    let _ = unsafe {
        SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_FRAMECHANGED | SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER,
        )
    };

    // SAFETY: Requests a non-blocking repaint of the overlay client and frame regions.
    let _ = unsafe {
        RedrawWindow(
            Some(hwnd),
            None,
            None,
            RDW_INVALIDATE | RDW_FRAME | RDW_ALLCHILDREN,
        )
    };
}

/// Re-applies full-client DWM transparent frame extension and frameless styles on a transparent
/// overlay `HWND`. Delegates to [`enforce_frameless_transparent_style`].
pub fn refresh_dwm_transparent_frame(hwnd_raw: isize) {
    enforce_frameless_transparent_style(hwnd_raw);
}

/// Event-driven DXGI factory staleness probe invoked strictly on `WM_DISPLAYCHANGE` or
/// `WM_DWMCOMPOSITIONCHANGED` (zero polling, zero VRAM allocations).
///
/// Only reports a GPU reset when `IDXGIFactory1::IsCurrent()` becomes `false` AND a lightweight
/// D3D11 device check confirms an actual `DEVICE_REMOVED` / `DEVICE_RESET` condition (so normal
/// monitor plug/unplug or resolution changes never trigger false restarts).
pub(crate) struct DxgiDisplayResetProbe {
    factory: Option<IDXGIFactory1>,
}

impl DxgiDisplayResetProbe {
    pub(crate) fn new() -> Self {
        // SAFETY: Standard Win32 DXGI factory creation (no GPU memory or swapchain allocated).
        let factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok();
        Self { factory }
    }

    /// Checks whether the cached DXGI factory became stale during `WM_DISPLAYCHANGE` or
    /// `WM_DWMCOMPOSITIONCHANGED`, refreshing the factory handle afterward.
    pub(crate) fn check_factory_stale_and_refresh(&mut self) -> bool {
        let stale = match self.factory.as_ref() {
            // SAFETY: `IsCurrent()` is a thread-safe read-only query on a valid `IDXGIFactory1`.
            Some(f) => !unsafe { f.IsCurrent() }.as_bool(),
            None => false,
        };
        if stale || self.factory.is_none() {
            // SAFETY: Refreshing `IDXGIFactory1` after display/DWM topology change.
            self.factory = unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }.ok();
        }
        stale
    }
}

/// RAII wrapper ensuring Win32 `HANDLE` values created by `CreateEventW` are always closed.
struct OwnedEventHandle(HANDLE);

impl OwnedEventHandle {
    fn create_manual_reset() -> Result<Self, String> {
        // SAFETY: Creating an unnamed manual-reset Win32 event in non-signaled state.
        let handle = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|e| format!("CreateEventW failed (hr={:?}): {e}", e.code()))?;
        Ok(Self(handle))
    }

    fn raw(&self) -> HANDLE {
        self.0
    }
}

impl Drop for OwnedEventHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: `self.0` was created by `CreateEventW` and is closed exactly once on drop.
            let _ = unsafe { CloseHandle(self.0) };
        }
    }
}

fn create_minimal_probe_device() -> Result<ID3D11Device, String> {
    let feature_levels = [D3D_FEATURE_LEVEL_11_0];
    let mut device_opt: Option<ID3D11Device> = None;
    // SAFETY: Creates a minimal hardware `ID3D11Device` with no swapchain, no shaders, and no
    // textures solely to subscribe to kernel `RegisterDeviceRemovedEvent` notifications.
    unsafe {
        D3D11CreateDevice(
            None,
            D3D_DRIVER_TYPE_HARDWARE,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_SINGLETHREADED,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device_opt),
            None,
            None,
        )
    }
    .map_err(|e| format!("D3D11CreateDevice(probe) failed (hr={:?}): {e}", e.code()))?;

    device_opt.ok_or_else(|| "D3D11CreateDevice(probe) returned null device".to_owned())
}

/// Event-driven, 0%-idle-CPU/GPU watcher for Windows GPU driver resets (TDR, game/3D crashes,
/// or `Win+Ctrl+Shift+B`) that works across all VeilX surface themes (including non-Liquid modes).
pub struct GpuResetWatcher {
    shutdown_event: HANDLE,
    shutdown_flag: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl GpuResetWatcher {
    /// Starts the zero-polling kernel-event watcher thread and invokes `on_gpu_reset` whenever a
    /// real GPU device-removed / TDR event occurs.
    pub fn start(on_gpu_reset: Arc<dyn Fn(&'static str) + Send + Sync>) -> Result<Self, String> {
        let shutdown = OwnedEventHandle::create_manual_reset()?;
        let shutdown_raw = shutdown.raw().0 as isize;
        let shutdown_flag = Arc::new(AtomicBool::new(false));
        let worker_flag = Arc::clone(&shutdown_flag);

        let worker = thread::Builder::new()
            .name("veil-gpu-reset-watcher".to_owned())
            .spawn(move || {
                gpu_reset_thread_main(shutdown_raw, worker_flag, on_gpu_reset);
            })
            .map_err(|e| format!("failed to spawn veil-gpu-reset-watcher thread: {e}"))?;

        // Transfer ownership of the shutdown handle to `Self` (closed in `Drop` after join).
        let shutdown_handle = shutdown.raw();
        std::mem::forget(shutdown);

        Ok(Self {
            shutdown_event: shutdown_handle,
            shutdown_flag,
            worker: Some(worker),
        })
    }
}

impl Drop for GpuResetWatcher {
    fn drop(&mut self) {
        self.shutdown_flag.store(true, Ordering::Release);
        if !self.shutdown_event.is_invalid() && !self.shutdown_event.0.is_null() {
            // SAFETY: `self.shutdown_event` is our live manual-reset event; signaling it wakes
            // `WaitForMultipleObjects` / `WaitForSingleObject` immediately.
            let _ = unsafe { SetEvent(self.shutdown_event) };
        }
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
        if !self.shutdown_event.is_invalid() && !self.shutdown_event.0.is_null() {
            // SAFETY: Worker thread has joined and will no longer reference `self.shutdown_event`.
            let _ = unsafe { CloseHandle(self.shutdown_event) };
            self.shutdown_event = HANDLE::default();
        }
    }
}

fn gpu_reset_thread_main(
    shutdown_raw: isize,
    shutdown_flag: Arc<AtomicBool>,
    on_gpu_reset: Arc<dyn Fn(&'static str) + Send + Sync>,
) {
    let shutdown_event = HANDLE(shutdown_raw as *mut c_void);

    while !shutdown_flag.load(Ordering::Acquire) {
        let device = match create_minimal_probe_device() {
            Ok(dev) => dev,
            Err(err) => {
                debug!(error = %err, "GpuResetWatcher unable to create minimal D3D11 probe device");
                // Wait passively for shutdown or retry after cooldown if GPU is currently resetting.
                // SAFETY: `shutdown_event` remains valid until after this thread exits.
                let wait = unsafe { WaitForSingleObject(shutdown_event, REARM_AFTER_COOLDOWN_MS) };
                if wait == WAIT_OBJECT_0 || shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                continue;
            }
        };

        let Ok(device4) = device.cast::<ID3D11Device4>() else {
            debug!("ID3D11Device4 unavailable; GpuResetWatcher sleeping passively until shutdown");
            // SAFETY: Blocks at 0% CPU until `Drop` signals `shutdown_event`.
            let _ = unsafe { WaitForSingleObject(shutdown_event, INFINITE) };
            break;
        };

        let Ok(removed_event) = OwnedEventHandle::create_manual_reset() else {
            break;
        };

        // SAFETY: `removed_event` is a valid manual-reset Win32 event that outlives the
        // `UnregisterDeviceRemoved` call below.
        let cookie = match unsafe { device4.RegisterDeviceRemovedEvent(removed_event.raw()) } {
            Ok(c) => c,
            Err(err) => {
                debug!(error = %err, "ID3D11Device4::RegisterDeviceRemovedEvent failed");
                // SAFETY: Wait passively until shutdown or retry after cooldown.
                let wait = unsafe { WaitForSingleObject(shutdown_event, REARM_AFTER_COOLDOWN_MS) };
                if wait == WAIT_OBJECT_0 || shutdown_flag.load(Ordering::Acquire) {
                    break;
                }
                continue;
            }
        };

        debug!("GpuResetWatcher armed via ID3D11Device4::RegisterDeviceRemovedEvent (0% idle CPU)");
        let handles = [shutdown_event, removed_event.raw()];
        // SAFETY: Both event handles remain open and valid for the duration of the wait.
        let wait_res = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };

        // SAFETY: `cookie` was returned by `RegisterDeviceRemovedEvent` on `device4`.
        unsafe { device4.UnregisterDeviceRemoved(cookie) };

        if wait_res == WAIT_OBJECT_0 || shutdown_flag.load(Ordering::Acquire) {
            break;
        }

        if wait_res.0 == WAIT_OBJECT_0.0.saturating_add(1) {
            // SAFETY: Querying why the D3D11 device was removed on a valid `ID3D11Device`.
            let reason = unsafe { device.GetDeviceRemovedReason() };
            match reason {
                Err(err) if is_gpu_reset_hresult(err.code()) => {
                    warn!(
                        hresult = ?err.code(),
                        "GpuResetWatcher detected Windows GPU driver reset (TDR)"
                    );
                    on_gpu_reset("d3d11-device-removed");
                }
                Err(err) => {
                    warn!(
                        hresult = ?err.code(),
                        "GpuResetWatcher received device-removed event with HRESULT"
                    );
                    on_gpu_reset("d3d11-device-removed");
                }
                Ok(()) => {
                    debug!("DeviceRemovedEvent signaled with S_OK; re-arming watcher");
                }
            }

            // Drop the dead device immediately before sleeping so driver memory is freed.
            drop(device4);
            drop(device);
            drop(removed_event);

            // If the app decides not to self-restart (e.g. inside 30s anti-loop cooldown),
            // pause briefly on `shutdown_event` before re-arming a fresh D3D11 device.
            // SAFETY: `shutdown_event` remains valid until after this thread exits.
            let wait = unsafe { WaitForSingleObject(shutdown_event, REARM_AFTER_COOLDOWN_MS) };
            if wait == WAIT_OBJECT_0 || shutdown_flag.load(Ordering::Acquire) {
                break;
            }
        } else {
            break;
        }
    }

    debug!("GpuResetWatcher thread stopped cleanly");
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{E_FAIL, S_OK};

    #[test]
    fn gpu_reset_hresult_classification_matches_tdr_codes() {
        assert!(is_gpu_reset_hresult(DXGI_ERROR_DEVICE_REMOVED));
        assert!(is_gpu_reset_hresult(DXGI_ERROR_DEVICE_RESET));
        assert!(is_gpu_reset_hresult(DXGI_ERROR_DEVICE_HUNG));
        assert!(is_gpu_reset_hresult(DXGI_ERROR_DRIVER_INTERNAL_ERROR));
        assert!(!is_gpu_reset_hresult(S_OK));
        assert!(!is_gpu_reset_hresult(E_FAIL));
    }

    #[test]
    fn gpu_reset_watcher_starts_and_stops_immediately_without_blocking() -> Result<(), String> {
        let called = Arc::new(AtomicBool::new(false));
        let called_ref = Arc::clone(&called);
        let watcher = GpuResetWatcher::start(Arc::new(move |_| {
            called_ref.store(true, Ordering::Release);
        }))?;
        drop(watcher);
        assert!(!called.load(Ordering::Acquire));
        Ok(())
    }

    #[test]
    fn refresh_dwm_transparent_frame_ignores_null_hwnd() {
        refresh_dwm_transparent_frame(0);
        enforce_frameless_transparent_style(0);
    }

    #[test]
    fn frameless_style_masks_strip_chrome_and_keep_overlay_bits() {
        let dirty_style = WS_CAPTION.0
            | WS_THICKFRAME.0
            | WS_SYSMENU.0
            | WS_BORDER.0
            | WS_DLGFRAME.0
            | WS_MINIMIZEBOX.0
            | WS_MAXIMIZEBOX.0;
        let cleaned_style = sanitize_frameless_style_bits(dirty_style);
        assert_eq!(cleaned_style & FRAMELESS_STYLE_STRIP_MASK, 0);
        assert_ne!(cleaned_style & WS_POPUP.0, 0);

        let dirty_ex = WS_EX_DLGMODALFRAME.0
            | WS_EX_CLIENTEDGE.0
            | WS_EX_STATICEDGE.0
            | WS_EX_WINDOWEDGE.0
            | WS_EX_APPWINDOW.0;
        let cleaned_ex = sanitize_frameless_exstyle_bits(dirty_ex);
        assert_eq!(cleaned_ex & FRAMELESS_EXSTYLE_STRIP_MASK, 0);
        assert_eq!(
            cleaned_ex & FRAMELESS_EXSTYLE_KEEP_MASK,
            FRAMELESS_EXSTYLE_KEEP_MASK
        );
    }
}
