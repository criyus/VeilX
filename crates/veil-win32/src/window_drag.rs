use std::ffi::c_void;
use std::mem::size_of;

use veil_core::MonitorInfo;
use tracing::{debug, warn};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWCP_ROUND, DWMWA_BORDER_COLOR, DWMWA_COLOR_NONE,
    DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWM_WINDOW_CORNER_PREFERENCE,
};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::Input::KeyboardAndMouse::SetFocus;
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClientRect, GetWindowLongPtrW, GetWindowRect, SetForegroundWindow, SetWindowLongPtrW,
    SetWindowPos, GWL_EXSTYLE, HTCAPTION, HWND_TOPMOST, PBT_APMRESUMEAUTOMATIC,
    PBT_APMRESUMESUSPEND, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER,
    WM_DWMCOMPOSITIONCHANGED, WM_NCDESTROY, WM_NCHITTEST, WM_POWERBROADCAST, WS_EX_APPWINDOW,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
};

use crate::dpi::window_dpi;
use crate::geometry::{ScreenRect, DEFAULT_DPI};

const FRAMELESS_DRAG_SUBCLASS_ID: usize = 0x5658_4452; // "VXDR"

/// Packs `(titlebar_height_logical, close_btn_width_logical)` at 0.1px precision into `usize`
/// for `SetWindowSubclass` `dwRefData` (zero heap allocations, idempotent across re-attachments).
fn pack_frameless_drag_ref_data(
    titlebar_height_logical: f32,
    close_btn_width_logical: f32,
) -> usize {
    let titlebar_tenths = (titlebar_height_logical.clamp(0.0, 6553.5) * 10.0).round() as u16;
    let close_tenths = (close_btn_width_logical.clamp(0.0, 6553.5) * 10.0).round() as u16;
    ((titlebar_tenths as usize) << 16) | (close_tenths as usize)
}

/// Unpacks `(titlebar_height_logical, close_btn_width_logical)` from `dwRefData`.
fn unpack_frameless_drag_ref_data(ref_data: usize) -> (f32, f32) {
    let titlebar_tenths = ((ref_data >> 16) & 0xFFFF) as u16;
    let close_tenths = (ref_data & 0xFFFF) as u16;
    (
        f32::from(titlebar_tenths) / 10.0,
        f32::from(close_tenths) / 10.0,
    )
}

/// Decodes signed 16-bit physical screen coordinates packed inside a `WM_NCHITTEST` `LPARAM`.
fn extract_screen_coords_from_lparam(lparam: isize) -> (i32, i32) {
    let x = i32::from((lparam & 0xFFFF) as i16);
    let y = i32::from(((lparam >> 16) & 0xFFFF) as i16);
    (x, y)
}

/// Pure hit-test predicate determining whether a client-space physical cursor coordinate falls
/// inside the frameless titlebar drag zone (excluding the top-right close button).
pub(crate) fn is_in_frameless_caption_zone(
    client_x: i32,
    client_y: i32,
    client_width: i32,
    dpi_scale: f32,
    titlebar_height_logical: f32,
    close_btn_width_logical: f32,
) -> bool {
    if client_width <= 0 || !dpi_scale.is_finite() || dpi_scale <= 0.0 {
        return false;
    }
    let titlebar_px = (titlebar_height_logical.max(0.0) * dpi_scale).round() as i32;
    let close_px = (close_btn_width_logical.max(0.0) * dpi_scale).round() as i32;
    let max_caption_x = client_width.saturating_sub(close_px);
    client_x >= 0 && client_x < max_caption_x && client_y >= 0 && client_y < titlebar_px
}

/// Subclasses a frameless Win32 window (`hwnd`) so `WM_NCHITTEST` returns `HTCAPTION` natively
/// within the top titlebar strip (excluding the top-right close button), avoiding `ReleaseCapture`
/// drag-lock bugs and cleaning up automatically on `WM_NCDESTROY`.
pub fn attach_frameless_drag_subclass(
    hwnd: isize,
    titlebar_height_logical: f32,
    close_btn_width_logical: f32,
) {
    if hwnd == 0 {
        return;
    }
    let hwnd_win = HWND(hwnd as *mut c_void);
    let ref_data = pack_frameless_drag_ref_data(titlebar_height_logical, close_btn_width_logical);

    // SAFETY: `hwnd_win` is a non-null window handle owned by our UI thread, `frameless_drag_subclass_proc`
    // has the exact `SUBCLASSPROC` ABI, and `ref_data` encodes value-only dimensions with no heap pointer.
    let ok = unsafe {
        SetWindowSubclass(
            hwnd_win,
            Some(frameless_drag_subclass_proc),
            FRAMELESS_DRAG_SUBCLASS_ID,
            ref_data,
        )
    };
    if !ok.as_bool() {
        warn!(
            hwnd,
            "SetWindowSubclass failed for frameless drag WM_NCHITTEST"
        );
    } else {
        debug!(
            hwnd,
            titlebar_height_logical,
            close_btn_width_logical,
            "attached native WM_NCHITTEST frameless drag subclass"
        );
    }
}

// SAFETY: Standard Win32 `SUBCLASSPROC` callback invoked by `ComCtl32` on the owning UI thread
// with the valid subclassed `hwnd` and value-packed `dw_ref_data` set by `attach_frameless_drag_subclass`.
unsafe extern "system" fn frameless_drag_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    dw_ref_data: usize,
) -> LRESULT {
    if msg == WM_NCHITTEST {
        let (screen_x, screen_y) = extract_screen_coords_from_lparam(lparam.0);
        let mut pt = POINT {
            x: screen_x,
            y: screen_y,
        };
        let mut client_rect = RECT::default();

        // SAFETY: `hwnd` is the valid subclassed window handle dispatched by Windows; `pt` and
        // `client_rect` are valid stack-allocated out-parameters for `ScreenToClient` and `GetClientRect`.
        let translated = unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool();
        // SAFETY: `hwnd` is valid and `client_rect` is a valid stack-allocated `RECT`.
        let got_rect = unsafe { GetClientRect(hwnd, &mut client_rect) }.is_ok();

        if translated && got_rect {
            let client_width = client_rect.right.saturating_sub(client_rect.left);
            let dpi_scale = (window_dpi(hwnd) as f32) / (DEFAULT_DPI as f32);
            let (titlebar_logical, close_logical) = unpack_frameless_drag_ref_data(dw_ref_data);

            if is_in_frameless_caption_zone(
                pt.x,
                pt.y,
                client_width,
                dpi_scale,
                titlebar_logical,
                close_logical,
            ) {
                return LRESULT(HTCAPTION as isize);
            }
        }
    } else if msg == WM_DWMCOMPOSITIONCHANGED {
        // SAFETY: Forwards DWM composition notification first, then re-applies rounded corners
        // and `DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE` so the gray Win11 border stays disabled.
        let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        apply_rounded_window_corners(hwnd.0 as isize);
        return result;
    } else if msg == WM_POWERBROADCAST
        && (wparam.0 == PBT_APMRESUMEAUTOMATIC as usize
            || wparam.0 == PBT_APMRESUMESUSPEND as usize)
    {
        // SAFETY: Forwards power resume first, then re-applies borderless rounded DWM attributes.
        let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
        apply_rounded_window_corners(hwnd.0 as isize);
        return result;
    } else if msg == WM_NCDESTROY {
        // SAFETY: Unregisters this exact subclass callback & ID during window teardown before
        // forwarding `WM_NCDESTROY` down the subclass chain.
        let _ = unsafe {
            RemoveWindowSubclass(hwnd, Some(frameless_drag_subclass_proc), uid_subclass)
        };
    }

    // SAFETY: Forwards all non-caption messages to the next subclass procedure / original WndProc.
    unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
}

/// Computes the top-left physical screen coordinates that center a window of size
/// `(win_width, win_height)` inside `monitor`, clamping so the window's top bar remains reachable.
pub fn compute_centered_origin(
    monitor: &MonitorInfo,
    win_width: i32,
    win_height: i32,
) -> (i32, i32) {
    let w = win_width.max(0);
    let h = win_height.max(0);
    let max_x = monitor.x.saturating_add(monitor.width.saturating_sub(w).max(0));
    let max_y = monitor.y.saturating_add(monitor.height.saturating_sub(h).max(0));

    let raw_x = monitor.x.saturating_add((monitor.width - w) / 2);
    let raw_y = monitor.y.saturating_add((monitor.height - h) / 2);

    (raw_x.clamp(monitor.x, max_x), raw_y.clamp(monitor.y, max_y))
}

/// Centers a window (`hwnd`) inside the physical bounds of `monitor` without resizing it.
pub fn center_window_on_monitor(hwnd: isize, monitor: &MonitorInfo) {
    if hwnd == 0 || monitor.width <= 0 || monitor.height <= 0 {
        return;
    }
    let hwnd_win = HWND(hwnd as *mut c_void);

    let mut rect = RECT::default();
    // SAFETY: `GetWindowRect` writes the outer physical screen rectangle of valid `hwnd_win`
    // into the stack-allocated `RECT`.
    if unsafe { GetWindowRect(hwnd_win, &mut rect) }.is_err() {
        return;
    }

    let win_w = rect.right.saturating_sub(rect.left);
    let win_h = rect.bottom.saturating_sub(rect.top);
    if win_w <= 0 || win_h <= 0 {
        return;
    }

    let (x, y) = compute_centered_origin(monitor, win_w, win_h);

    // SAFETY: `SetWindowPos` repositions our valid `hwnd_win` to `(x, y)` while preserving its
    // existing size and Z-order (`SWP_NOSIZE | SWP_NOZORDER`).
    let _ = unsafe {
        SetWindowPos(
            hwnd_win,
            None,
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOZORDER,
        )
    };

    debug!(
        monitor = %monitor.device_name,
        x,
        y,
        width = win_w,
        height = win_h,
        "centered external window on target monitor"
    );
}

/// Applies native Windows 11 rounded corners (`DWMWCP_ROUND`), dark titlebar immersion, and
/// removes Windows 11's default bright-gray outer border (`DWMWA_BORDER_COLOR = DWMWA_COLOR_NONE`)
/// on an external window (`hwnd`).
///
/// Silently ignored on Windows 10 or older builds where these DWM attributes are unsupported.
pub fn apply_rounded_window_corners(hwnd: isize) {
    if hwnd == 0 {
        return;
    }
    let hwnd_win = HWND(hwnd as *mut c_void);

    let dark_mode = BOOL::from(true);
    let dark_size = u32::try_from(size_of::<BOOL>()).unwrap_or(4);
    // SAFETY: `hwnd_win` is a non-null HWND owned by our application and `dark_mode` is valid stack storage.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd_win,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            (&raw const dark_mode).cast::<c_void>(),
            dark_size,
        )
    };

    let preference: DWM_WINDOW_CORNER_PREFERENCE = DWMWCP_ROUND;
    let pref_size = u32::try_from(size_of::<DWM_WINDOW_CORNER_PREFERENCE>()).unwrap_or(4);
    // SAFETY: `hwnd_win` is a non-null HWND owned by our application, `preference` is a valid
    // stack-allocated `DWM_WINDOW_CORNER_PREFERENCE`, and its exact byte size is passed to
    // `DwmSetWindowAttribute`. Any error (such as `E_INVALIDARG` on Windows 10) is discarded.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd_win,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            (&raw const preference).cast::<c_void>(),
            pref_size,
        )
    };

    let border_none: u32 = DWMWA_COLOR_NONE;
    let border_size = u32::try_from(size_of::<u32>()).unwrap_or(4);
    // SAFETY: `hwnd_win` is our valid HWND and `border_none` (`0xFFFFFFFE`) disables the default
    // Windows 11 light-gray outer window border. Unsupported OS builds are silently ignored.
    let _ = unsafe {
        DwmSetWindowAttribute(
            hwnd_win,
            DWMWA_BORDER_COLOR,
            (&raw const border_none).cast::<c_void>(),
            border_size,
        )
    };
}

/// Computes the physical top-left `(x, y)` coordinates for a floating popover window anchored
/// `gap_logical_px` (e.g., `10px`) to the right of `island_rect` at the same top `y` alignment.
///
/// Automatically flips to `gap_logical_px` to the left of `island_rect` when placing on the right
/// would overflow the right boundary of `monitor`'s work area, and clamps within monitor bounds.
pub fn compute_floating_popover_origin(
    monitor: &MonitorInfo,
    island_rect: ScreenRect,
    popover_width: i32,
    popover_height: i32,
    gap_logical_px: u32,
) -> (i32, i32) {
    let dpi_scale = if monitor.dpi_scale.is_finite() && monitor.dpi_scale > 0.0 {
        monitor.dpi_scale.clamp(0.5, 4.0)
    } else {
        1.0
    };
    let gap_px = (gap_logical_px as f32 * dpi_scale).round() as i32;
    let w = popover_width.max(0);
    let h = popover_height.max(0);

    let monitor_right = monitor.x.saturating_add(monitor.width);
    let max_x = monitor.x.saturating_add(monitor.width.saturating_sub(w).max(0));
    let max_y = monitor.y.saturating_add(monitor.height.saturating_sub(h).max(0));

    let right_candidate = island_rect.right.saturating_add(gap_px);
    let raw_x = if right_candidate.saturating_add(w) <= monitor_right {
        right_candidate
    } else {
        island_rect.left.saturating_sub(gap_px).saturating_sub(w)
    };
    let raw_y = island_rect.top;

    (raw_x.clamp(monitor.x, max_x), raw_y.clamp(monitor.y, max_y))
}

/// Configures an external popover window (`hwnd`) as a topmost, taskbar-hidden floating tool
/// window (`WS_EX_TOPMOST | WS_EX_TOOLWINDOW`), applies Windows 11 rounded corners, and places
/// it at physical screen coordinates `(x, y)` without resizing or stealing focus.
pub fn configure_floating_popover(hwnd: isize, x: i32, y: i32) {
    if hwnd == 0 {
        return;
    }
    let hwnd_win = HWND(hwnd as *mut c_void);

    // SAFETY: `hwnd_win` is a non-null HWND owned by our UI thread; reading `GWL_EXSTYLE`
    // does not mutate memory or outlive the window.
    let current_ex = unsafe { GetWindowLongPtrW(hwnd_win, GWL_EXSTYLE) };
    let desired_bits = (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as isize;
    let forbidden_bits = WS_EX_APPWINDOW.0 as isize;
    let updated_ex = (current_ex & !forbidden_bits) | desired_bits;

    // SAFETY: `hwnd_win` is our valid popover window handle; updating `GWL_EXSTYLE` removes the
    // taskbar entry (`WS_EX_TOOLWINDOW`, clearing `WS_EX_APPWINDOW`) and marks it topmost.
    let _ = unsafe { SetWindowLongPtrW(hwnd_win, GWL_EXSTYLE, updated_ex) };

    apply_rounded_window_corners(hwnd);

    // SAFETY: `SetWindowPos` moves our valid `hwnd_win` to `(x, y)` in the `HWND_TOPMOST` band
    // while keeping its size unchanged (`SWP_NOSIZE`), not activating it (`SWP_NOACTIVATE`), and
    // flushing the updated extended window frame styles (`SWP_FRAMECHANGED`).
    let _ = unsafe {
        SetWindowPos(
            hwnd_win,
            Some(HWND_TOPMOST),
            x,
            y,
            0,
            0,
            SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        )
    };

    debug!(hwnd, x, y, "configured floating popover window");
}

/// Temporarily enables or disables OS keyboard focus/activation on the overlay window (`hwnd`)
/// by toggling `WS_EX_NOACTIVATE`, allowing inline `TextInput` fields to receive keystrokes during
/// Timer duration editing without permanently breaking the overlay's non-activating behavior.
pub fn set_window_keyboard_focusable(hwnd: isize, focusable: bool) {
    if hwnd == 0 {
        return;
    }
    let hwnd_win = HWND(hwnd as *mut c_void);

    // SAFETY: `hwnd_win` is a non-null HWND owned by our UI thread; reading `GWL_EXSTYLE` does
    // not mutate memory or extend any reference lifetimes.
    let current_ex = unsafe { GetWindowLongPtrW(hwnd_win, GWL_EXSTYLE) };
    let noactivate_bit = WS_EX_NOACTIVATE.0 as isize;
    let updated_ex = if focusable {
        current_ex & !noactivate_bit
    } else {
        current_ex | noactivate_bit
    };

    // SAFETY: `hwnd_win` is our valid application HWND; updating `GWL_EXSTYLE` toggles
    // `WS_EX_NOACTIVATE` cleanly.
    let _ = unsafe { SetWindowLongPtrW(hwnd_win, GWL_EXSTYLE, updated_ex) };

    let swp_flags = if focusable {
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED
    } else {
        SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_FRAMECHANGED | SWP_NOACTIVATE
    };
    // SAFETY: `SetWindowPos` flushes the updated extended style frame (`SWP_FRAMECHANGED`)
    // without moving, resizing, or reordering `hwnd_win`.
    let _ = unsafe { SetWindowPos(hwnd_win, None, 0, 0, 0, 0, swp_flags) };

    if focusable {
        // SAFETY: `hwnd_win` is now activatable on the UI thread; calling `SetForegroundWindow`
        // and `SetFocus` grants keyboard focus to the Slint `TextInput` inside it.
        let _ = unsafe { SetForegroundWindow(hwnd_win) };
        // SAFETY: Same valid `hwnd_win` owned by our current thread.
        let _ = unsafe { SetFocus(Some(hwnd_win)) };
    }

    debug!(hwnd, focusable, "updated overlay keyboard focusability");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn centers_window_on_primary_and_negative_secondary_monitors() {
        let primary = MonitorInfo {
            device_name: r"\\.\DISPLAY1".to_owned(),
            label: "DISPLAY1 (1920×1080)".to_owned(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            dpi_scale: 1.0,
            is_primary: true,
        };
        assert_eq!(compute_centered_origin(&primary, 680, 460), (620, 310));

        let left_hidpi = MonitorInfo {
            device_name: r"\\.\DISPLAY2".to_owned(),
            label: "DISPLAY2 (2560×1440)".to_owned(),
            x: -2560,
            y: -120,
            width: 2560,
            height: 1440,
            dpi_scale: 1.5,
            is_primary: false,
        };
        // At 150% DPI: 680x460 logical -> 1020x690 physical
        // x = -2560 + (2560 - 1020)/2 = -1790, y = -120 + (1440 - 690)/2 = 255
        assert_eq!(compute_centered_origin(&left_hidpi, 1020, 690), (-1790, 255));

        // Window larger than monitor clamps cleanly to monitor top-left so titlebar stays reachable.
        let tiny = MonitorInfo {
            device_name: r"\\.\DISPLAY3".to_owned(),
            label: "DISPLAY3 (640×400)".to_owned(),
            x: 100,
            y: 50,
            width: 640,
            height: 400,
            dpi_scale: 1.0,
            is_primary: false,
        };
        assert_eq!(compute_centered_origin(&tiny, 800, 500), (100, 50));
    }

    #[test]
    fn frameless_drag_ref_data_roundtrips_and_caption_hittest_respects_dpi_and_close_btn() {
        let packed = pack_frameless_drag_ref_data(38.0, 44.0);
        assert_eq!(unpack_frameless_drag_ref_data(packed), (38.0, 44.0));

        // Negative screen coordinates from secondary monitors on the left/top decode accurately.
        let neg_x = (-1200i16) as u16 as isize;
        let neg_y = (-40i16) as u16 as isize;
        let lparam = (neg_y << 16) | neg_x;
        assert_eq!(extract_screen_coords_from_lparam(lparam), (-1200, -40));

        // At 100% DPI (680px wide): caption zone is x in [0, 636), y in [0, 38).
        assert!(is_in_frameless_caption_zone(100, 15, 680, 1.0, 38.0, 44.0));
        assert!(is_in_frameless_caption_zone(635, 37, 680, 1.0, 38.0, 44.0));
        assert!(!is_in_frameless_caption_zone(636, 15, 680, 1.0, 38.0, 44.0));
        assert!(!is_in_frameless_caption_zone(100, 38, 680, 1.0, 38.0, 44.0));
        assert!(!is_in_frameless_caption_zone(-1, 10, 680, 1.0, 38.0, 44.0));

        // At 150% DPI (1020px wide): titlebar = 57px, close = 66px -> max_caption_x = 954.
        assert!(is_in_frameless_caption_zone(953, 56, 1020, 1.5, 38.0, 44.0));
        assert!(!is_in_frameless_caption_zone(954, 20, 1020, 1.5, 38.0, 44.0));
        assert!(!is_in_frameless_caption_zone(200, 57, 1020, 1.5, 38.0, 44.0));
    }

    #[test]
    fn floating_popover_anchors_right_and_flips_left_on_overflow() {
        let primary = MonitorInfo {
            device_name: r"\\.\DISPLAY1".to_owned(),
            label: "DISPLAY1 (1920×1080)".to_owned(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            dpi_scale: 1.0,
            is_primary: true,
        };
        // Centered 440px island at top margin 3px -> [740..1180), top=3
        let island = ScreenRect::new(740, 3, 1180, 198);
        assert_eq!(
            compute_floating_popover_origin(&primary, island, 248, 356, 10),
            (1190, 3)
        );

        // When island sits near the right edge of a narrow monitor, popover flips to the left.
        let narrow = MonitorInfo {
            device_name: r"\\.\DISPLAY2".to_owned(),
            label: "DISPLAY2 (800×600)".to_owned(),
            x: -800,
            y: 0,
            width: 800,
            height: 600,
            dpi_scale: 1.5,
            is_primary: false,
        };
        // Right edge is 0; island right is -200, gap at 150% DPI is 15px, popover width 372px
        // Right candidate = -185, -185 + 372 = 187 > 0 -> flips to island.left (-420) - 15 - 372 = -807 -> clamped to -800.
        let near_right = ScreenRect::new(-420, 0, -200, 290);
        assert_eq!(
            compute_floating_popover_origin(&narrow, near_right, 372, 534, 10),
            (-800, 0)
        );

        // Exact left-side flip with room on the left (100% DPI):
        let flip_mon = MonitorInfo {
            device_name: r"\\.\DISPLAY3".to_owned(),
            label: "DISPLAY3 (1000×800)".to_owned(),
            x: 0,
            y: 0,
            width: 1000,
            height: 800,
            dpi_scale: 1.0,
            is_primary: false,
        };
        let right_island = ScreenRect::new(400, 6, 840, 201);
        // Right candidate = 850, 850 + 248 = 1098 > 1000 -> left = 400 - 10 - 248 = 142
        assert_eq!(
            compute_floating_popover_origin(&flip_mon, right_island, 248, 356, 10),
            (142, 6)
        );
    }
}
