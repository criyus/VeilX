use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use veil_core::{IslandEvent, IslandState};
use tokio::sync::{mpsc, watch, Notify};
use tracing::{debug, error, info, trace, warn};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FillRect, InvalidateRect, RoundRect, ScreenToClient,
    SelectObject, UpdateWindow, HGDIOBJ, PAINTSTRUCT, PS_SOLID, SRCCOPY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetWindowLongPtrW, LoadCursorW, PostMessageW, PostQuitMessage, RegisterClassExW,
    SetLayeredWindowAttributes, SetWindowLongPtrW, SetWindowPos, ShowWindow, TranslateMessage,
    CREATESTRUCTW, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HTCLIENT, HTTRANSPARENT, HWND_TOPMOST,
    IDC_ARROW, LWA_ALPHA, LWA_COLORKEY, MA_NOACTIVATE, MSG, SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE,
    SW_SHOWNOACTIVATE, WM_APP, WM_DESTROY, WM_DPICHANGED, WM_ERASEBKGND, WM_MOUSEACTIVATE,
    WM_NCCREATE, WM_NCDESTROY, WM_NCHITTEST, WM_PAINT, WNDCLASSEXW, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::dpi::{enable_per_monitor_v2, window_dpi, window_monitor_work_area};
use crate::error::Win32Error;
use crate::fullscreen::spawn_fullscreen_monitor;
use crate::geometry::{
    compute_top_center_rect, corner_radius_px, is_interactive_hit, scale_logical, DEFAULT_DPI,
    DEFAULT_TOP_MARGIN_LOGICAL,
};
use crate::hover::spawn_hover_poller;

const WINDOW_CLASS_NAME: PCWSTR = w!("VeilXOverlayWindowClass");
const WINDOW_TITLE: PCWSTR = w!("VeilX Overlay");

/// Custom Win32 message posted whenever `watch::Receiver<IslandState>` updates.
const WM_ISLAND_STATE_UPDATED: u32 = WM_APP + 1;
/// Custom Win32 message posted to request clean destruction of the overlay HWND.
const WM_ISLAND_SHUTDOWN: u32 = WM_APP + 2;

/// Magenta chroma key (`RGB(255, 0, 255)`) made completely transparent via `LWA_COLORKEY`.
const TRANSPARENT_KEY_COLOR: COLORREF = COLORREF(0x00FF_00FF);
/// Deep obsidian dark surface (`RGB(14, 14, 18)` in Win32 `0x00BBGGRR` layout).
const SURFACE_DARK_COLOR: COLORREF = COLORREF(0x0012_0E0E);
/// Subtle graphite border (`RGB(56, 56, 66)` in Win32 `0x00BBGGRR` layout).
const BORDER_SUBTLE_COLOR: COLORREF = COLORREF(0x0042_3838);
/// Overall layered alpha (0..=255) applied to non-keyed pixels.
const OVERLAY_ALPHA: u8 = 242;

/// Configuration options for [`OverlayWindow`].
#[derive(Debug, Clone, Copy)]
pub struct OverlayConfig {
    /// Vertical gap in logical pixels from the top of the primary monitor work area.
    pub top_margin_logical: u32,
}

impl Default for OverlayConfig {
    fn default() -> Self {
        Self {
            top_margin_logical: DEFAULT_TOP_MARGIN_LOGICAL,
        }
    }
}

/// Thread-safe handle for requesting graceful shutdown of a running [`OverlayWindow`].
#[derive(Clone)]
pub struct OverlayHandle {
    hwnd_raw: Arc<AtomicIsize>,
    shutdown: Arc<AtomicBool>,
    watcher_notify: Arc<Notify>,
}

impl OverlayHandle {
    /// Requests the overlay message loop and background sensor threads to exit cleanly.
    pub fn request_shutdown(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        self.watcher_notify.notify_waiters();

        let raw = self.hwnd_raw.load(Ordering::Acquire);
        if raw != 0 {
            let hwnd = HWND(raw as *mut c_void);
            // SAFETY: `PostMessageW` is thread-safe and delivers `WM_ISLAND_SHUTDOWN`
            // asynchronously to the window thread; if the window is already destroyed,
            // Windows returns an error which we safely ignore.
            if let Err(err) = unsafe { PostMessageW(Some(hwnd), WM_ISLAND_SHUTDOWN, WPARAM(0), LPARAM(0)) }
            {
                trace!(error = %err, "PostMessageW(WM_ISLAND_SHUTDOWN) failed (window likely already closed)");
            }
        }
    }
}

/// Pure Win32 non-activating, top-center frameless overlay window runner.
pub struct OverlayWindow {
    config: OverlayConfig,
    handle: OverlayHandle,
}

impl OverlayWindow {
    /// Creates a new [`OverlayWindow`] with the given configuration.
    pub fn new(config: OverlayConfig) -> Self {
        let handle = OverlayHandle {
            hwnd_raw: Arc::new(AtomicIsize::new(0)),
            shutdown: Arc::new(AtomicBool::new(false)),
            watcher_notify: Arc::new(Notify::new()),
        };
        Self { config, handle }
    }

    /// Returns a cloneable [`OverlayHandle`] that can shut down the window from another thread.
    pub fn handle(&self) -> OverlayHandle {
        self.handle.clone()
    }

    /// Initializes DPI awareness, creates the overlay HWND, spawns the 60 Hz hover poller,
    /// fullscreen detector, and state watcher, then runs the Win32 message loop on the
    /// current thread until shutdown.
    pub fn run(
        self,
        event_tx: mpsc::Sender<IslandEvent>,
        state_rx: watch::Receiver<IslandState>,
    ) -> Result<(), Win32Error> {
        enable_per_monitor_v2();

        // SAFETY: `GetModuleHandleW(None)` retrieves the current executable's module handle
        // without incrementing reference counts.
        let hmodule = unsafe { GetModuleHandleW(None) }.map_err(|source| Win32Error::WindowsApi {
            context: "GetModuleHandleW",
            source,
        })?;
        let hinstance: HINSTANCE = hmodule.into();

        register_window_class(hinstance)?;

        let initial_state = state_rx.borrow().clone();
        let shared_dpi = Arc::new(AtomicU32::new(DEFAULT_DPI));

        let context = Box::new(WindowContext {
            event_tx: event_tx.clone(),
            state_rx: state_rx.clone(),
            current_state: initial_state.clone(),
            dpi: DEFAULT_DPI,
            shared_dpi: Arc::clone(&shared_dpi),
            top_margin_logical: self.config.top_margin_logical,
        });
        let context_ptr = Box::into_raw(context);

        let ex_style = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED;
        let style = WS_POPUP;

        // SAFETY: `CreateWindowExW` synchronously invokes `WM_NCCREATE`, which stores
        // `context_ptr` in `GWLP_USERDATA`. If `CreateWindowExW` fails before `WM_NCDESTROY`,
        // we verify whether ownership was taken and reclaim the Box if necessary.
        let create_result = unsafe {
            CreateWindowExW(
                ex_style,
                WINDOW_CLASS_NAME,
                WINDOW_TITLE,
                style,
                0,
                0,
                160,
                32,
                None,
                None,
                Some(hinstance),
                Some(context_ptr.cast::<c_void>()),
            )
        };

        let hwnd = match create_result {
            Ok(hwnd) => hwnd,
            Err(source) => {
                // SAFETY: `CreateWindowExW` failed and `WM_NCCREATE` either never ran or
                // failed; because we only drop inside `WM_NCDESTROY` when non-null, we do
                // not double-free since the HWND does not exist when `WM_NCCREATE` never ran.
                // However, if `WM_NCDESTROY` ran during a partial failure, `context_ptr` would
                // already be freed. Since our `WM_NCCREATE` returns DefWindowProcW unconditionally
                // and does not fail creation, reaching Err here occurs prior to `WM_NCDESTROY`.
                unsafe {
                    drop(Box::from_raw(context_ptr));
                }
                return Err(Win32Error::WindowsApi {
                    context: "CreateWindowExW",
                    source,
                });
            }
        };

        let hwnd_raw = hwnd.0 as isize;
        self.handle.hwnd_raw.store(hwnd_raw, Ordering::Release);

        // SAFETY: `hwnd` is a valid `WS_EX_LAYERED` window owned by this thread.
        unsafe {
            SetLayeredWindowAttributes(
                hwnd,
                TRANSPARENT_KEY_COLOR,
                OVERLAY_ALPHA,
                LWA_COLORKEY | LWA_ALPHA,
            )
        }
        .map_err(|source| Win32Error::WindowsApi {
            context: "SetLayeredWindowAttributes",
            source,
        })?;

        let initial_dpi = window_dpi(hwnd);
        shared_dpi.store(initial_dpi, Ordering::Relaxed);
        if let Some(ctx) = get_window_context_mut(hwnd) {
            ctx.dpi = initial_dpi;
        }
        if let Err(err) = event_tx.try_send(IslandEvent::DpiChanged(initial_dpi)) {
            warn!(error = %err, "failed to emit initial DpiChanged event");
        }

        apply_state_layout(hwnd, &initial_state, initial_dpi, self.config.top_margin_logical);

        // SAFETY: `UpdateWindow` triggers an immediate paint on the valid `hwnd`.
        let _ = unsafe { UpdateWindow(hwnd) };

        info!(
            dpi = initial_dpi,
            state = ?initial_state,
            "overlay window initialized at primary monitor top-center"
        );

        let watcher_thread = spawn_state_watcher(
            hwnd_raw,
            state_rx.clone(),
            Arc::clone(&self.handle.shutdown),
            Arc::clone(&self.handle.watcher_notify),
        )?;
        let hover_thread = spawn_hover_poller(
            event_tx.clone(),
            state_rx,
            Arc::clone(&shared_dpi),
            self.config.top_margin_logical,
            Arc::clone(&self.handle.shutdown),
        )?;
        let fullscreen_thread = spawn_fullscreen_monitor(
            hwnd_raw,
            event_tx,
            Arc::clone(&self.handle.shutdown),
        )?;

        run_message_loop();

        // Tear down background threads cleanly after message loop exit.
        self.handle.shutdown.store(true, Ordering::SeqCst);
        self.handle.hwnd_raw.store(0, Ordering::Release);
        self.handle.watcher_notify.notify_waiters();

        join_thread("island-state-watcher", watcher_thread);
        join_thread("island-hover-60hz", hover_thread);
        join_thread("island-fullscreen-monitor", fullscreen_thread);

        info!("overlay window exited cleanly");
        Ok(())
    }
}

struct WindowContext {
    event_tx: mpsc::Sender<IslandEvent>,
    state_rx: watch::Receiver<IslandState>,
    current_state: IslandState,
    dpi: u32,
    shared_dpi: Arc<AtomicU32>,
    top_margin_logical: u32,
}

fn register_window_class(hinstance: HINSTANCE) -> Result<(), Win32Error> {
    // SAFETY: `LoadCursorW` with `IDC_ARROW` loads a predefined system cursor.
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.map_err(|source| Win32Error::WindowsApi {
        context: "LoadCursorW",
        source,
    })?;

    let wc = WNDCLASSEXW {
        cbSize: u32::try_from(size_of::<WNDCLASSEXW>()).unwrap_or(80),
        style: CS_HREDRAW | CS_VREDRAW,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        hCursor: cursor,
        lpszClassName: WINDOW_CLASS_NAME,
        ..Default::default()
    };

    // SAFETY: `wc` is fully initialized with a valid static class name and `wnd_proc`.
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        return Err(Win32Error::RegisterClassFailed);
    }

    Ok(())
}

fn spawn_state_watcher(
    hwnd_raw: isize,
    mut state_rx: watch::Receiver<IslandState>,
    shutdown: Arc<AtomicBool>,
    watcher_notify: Arc<Notify>,
) -> Result<JoinHandle<()>, Win32Error> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .map_err(Win32Error::RuntimeInit)?;

    thread::Builder::new()
        .name("island-state-watcher".to_owned())
        .spawn(move || {
            runtime.block_on(async move {
                let hwnd = HWND(hwnd_raw as *mut c_void);
                debug!("state watcher task started");

                while !shutdown.load(Ordering::Relaxed) {
                    tokio::select! {
                        changed = state_rx.changed() => {
                            match changed {
                                Ok(()) => {
                                    // SAFETY: `PostMessageW` is thread-safe and wakes the Win32
                                    // UI thread to pull the latest state snapshot.
                                    if let Err(err) = unsafe {
                                        PostMessageW(
                                            Some(hwnd),
                                            WM_ISLAND_STATE_UPDATED,
                                            WPARAM(0),
                                            LPARAM(0),
                                        )
                                    } {
                                        trace!(error = %err, "PostMessageW(WM_ISLAND_STATE_UPDATED) failed");
                                        break;
                                    }
                                }
                                Err(_) => {
                                    debug!("state watch sender dropped; stopping watcher");
                                    break;
                                }
                            }
                        }
                        () = watcher_notify.notified() => {
                            break;
                        }
                    }
                }

                debug!("state watcher task stopped");
            });
        })
        .map_err(|source| Win32Error::ThreadSpawn {
            name: "island-state-watcher",
            source,
        })
}

fn run_message_loop() {
    let mut msg = MSG::default();
    loop {
        // SAFETY: `msg` is a valid mutable `MSG` struct; `GetMessageW` blocks until a
        // message arrives and returns 0 on `WM_QUIT` or -1 on error.
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 == 0 {
            break;
        }
        if status.0 == -1 {
            error!("GetMessageW returned -1; exiting message loop");
            break;
        }

        // SAFETY: `msg` was populated by a successful `GetMessageW` call.
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

fn join_thread(name: &'static str, handle: JoinHandle<()>) {
    if let Err(err) = handle.join() {
        warn!(thread = name, ?err, "background thread exited with error");
    }
}

fn get_window_context_mut<'a>(hwnd: HWND) -> Option<&'a mut WindowContext> {
    // SAFETY: `GWLP_USERDATA` holds either `0` or the `Box<WindowContext>` pointer installed
    // during `WM_NCCREATE` and cleared during `WM_NCDESTROY`, always accessed on the UI thread.
    let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowContext;
    if ptr.is_null() {
        None
    } else {
        // SAFETY: Non-null pointer is guaranteed valid and exclusively accessed on the UI thread.
        Some(unsafe { &mut *ptr })
    }
}

fn apply_state_layout(hwnd: HWND, state: &IslandState, dpi: u32, top_margin_logical: u32) {
    if state.is_hidden() {
        // SAFETY: `ShowWindow` with `SW_HIDE` hides the overlay without changing focus.
        let _ = unsafe { ShowWindow(hwnd, SW_HIDE) };
        return;
    }

    let work_area = match window_monitor_work_area(hwnd) {
        Ok(area) => area,
        Err(err) => {
            warn!(error = %err, "failed to resolve monitor work area during layout");
            return;
        }
    };

    let rect = compute_top_center_rect(work_area, state.logical_size(), dpi, top_margin_logical);

    // SAFETY: `SetWindowPos` repositions and resizes `hwnd` as topmost with `SWP_NOACTIVATE`
    // so foreground applications never lose input focus.
    if let Err(err) = unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            SWP_NOACTIVATE,
        )
    } {
        warn!(error = %err, "SetWindowPos failed during overlay layout update");
    }

    // SAFETY: `ShowWindow` with `SW_SHOWNOACTIVATE` displays the overlay without stealing focus.
    let _ = unsafe { ShowWindow(hwnd, SW_SHOWNOACTIVATE) };

    // SAFETY: `InvalidateRect` schedules a repaint of the entire client area.
    let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
}

fn paint_overlay(hwnd: HWND, state: &IslandState, dpi: u32) {
    let mut ps = PAINTSTRUCT::default();
    // SAFETY: `BeginPaint` pairs with `EndPaint` below for the duration of `WM_PAINT`.
    let hdc = unsafe { BeginPaint(hwnd, &mut ps) };
    if hdc.0.is_null() {
        return;
    }

    let mut client = RECT::default();
    // SAFETY: `client` is a valid mutable `RECT` for `GetClientRect`.
    let has_rect = unsafe { GetClientRect(hwnd, &mut client) }.is_ok();
    let width = client.right - client.left;
    let height = client.bottom - client.top;

    if has_rect && width > 0 && height > 0 && !state.is_hidden() {
        // SAFETY: Double-buffered GDI painting using compatible memory DC and bitmap;
        // every created GDI object is restored and deleted before returning.
        unsafe {
            let mem_dc = CreateCompatibleDC(Some(hdc));
            let mem_bmp = CreateCompatibleBitmap(hdc, width, height);

            if !mem_dc.0.is_null() && !mem_bmp.0.is_null() {
                let old_bmp = SelectObject(mem_dc, HGDIOBJ(mem_bmp.0));

                let key_brush = CreateSolidBrush(TRANSPARENT_KEY_COLOR);
                if !key_brush.0.is_null() {
                    let _ = FillRect(mem_dc, &client, key_brush);
                    let _ = DeleteObject(HGDIOBJ(key_brush.0));
                }

                let surface_brush = CreateSolidBrush(SURFACE_DARK_COLOR);
                let border_width = scale_logical(1, dpi).max(1);
                let border_pen = CreatePen(PS_SOLID, border_width, BORDER_SUBTLE_COLOR);

                let old_brush = SelectObject(mem_dc, HGDIOBJ(surface_brush.0));
                let old_pen = SelectObject(mem_dc, HGDIOBJ(border_pen.0));

                let radius = corner_radius_px(state, width, height, dpi);
                let ellipse = radius.saturating_mul(2);
                let _ = RoundRect(mem_dc, 0, 0, width, height, ellipse, ellipse);

                let _ = SelectObject(mem_dc, old_pen);
                let _ = SelectObject(mem_dc, old_brush);

                if !border_pen.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(border_pen.0));
                }
                if !surface_brush.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(surface_brush.0));
                }

                let _ = BitBlt(hdc, 0, 0, width, height, Some(mem_dc), 0, 0, SRCCOPY);

                let _ = SelectObject(mem_dc, old_bmp);
                let _ = DeleteObject(HGDIOBJ(mem_bmp.0));
                let _ = DeleteDC(mem_dc);
            } else {
                if !mem_bmp.0.is_null() {
                    let _ = DeleteObject(HGDIOBJ(mem_bmp.0));
                }
                if !mem_dc.0.is_null() {
                    let _ = DeleteDC(mem_dc);
                }
            }
        }
    }

    // SAFETY: Matches the `BeginPaint` call above on `hwnd`.
    let _ = unsafe { EndPaint(hwnd, &ps) };
}

// SAFETY: Win32 window procedure invoked by Windows on the UI thread that owns `hwnd`.
// All inner FFI operations and pointer dereferences are explicitly scoped and validated.
unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let create_struct = lparam.0 as *const CREATESTRUCTW;
            if !create_struct.is_null() {
                // SAFETY: Windows passes a valid `CREATESTRUCTW` pointer in `lparam` for
                // `WM_NCCREATE`, whose `lpCreateParams` holds our `Box<WindowContext>` pointer.
                let user_ptr = unsafe { (*create_struct).lpCreateParams as isize };
                // SAFETY: Storing the context pointer in `GWLP_USERDATA` for subsequent messages.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, user_ptr);
                }
            }
            // SAFETY: Delegate standard non-client creation to `DefWindowProcW`.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        WM_MOUSEACTIVATE => {
            // Never allow mouse clicks to activate this overlay or steal focus.
            LRESULT(MA_NOACTIVATE as isize)
        }

        WM_NCHITTEST => {
            let Some(ctx) = get_window_context_mut(hwnd) else {
                return LRESULT(HTTRANSPARENT as isize);
            };

            // Signed 16-bit extraction handles negative multi-monitor coordinates properly.
            let screen_x = i32::from((lparam.0 & 0xFFFF) as i16);
            let screen_y = i32::from(((lparam.0 >> 16) & 0xFFFF) as i16);
            let mut pt = POINT {
                x: screen_x,
                y: screen_y,
            };

            // SAFETY: `ScreenToClient` converts `pt` in place using `hwnd`'s client origin.
            if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
                return LRESULT(HTTRANSPARENT as isize);
            }

            let mut client = RECT::default();
            // SAFETY: `client` is a valid mutable `RECT` for `GetClientRect`.
            if unsafe { GetClientRect(hwnd, &mut client) }.is_err() {
                return LRESULT(HTTRANSPARENT as isize);
            }

            let width = client.right - client.left;
            let height = client.bottom - client.top;

            if is_interactive_hit(&ctx.current_state, pt.x, pt.y, width, height, ctx.dpi) {
                LRESULT(HTCLIENT as isize)
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }

        WM_DPICHANGED => {
            let new_dpi = u32::from((wparam.0 & 0xFFFF) as u16);
            if new_dpi > 0 {
                if let Some(ctx) = get_window_context_mut(hwnd) {
                    ctx.dpi = new_dpi;
                    ctx.shared_dpi.store(new_dpi, Ordering::Relaxed);
                    debug!(dpi = new_dpi, "WM_DPICHANGED received");

                    if let Err(err) = ctx.event_tx.try_send(IslandEvent::DpiChanged(new_dpi)) {
                        warn!(error = %err, "failed to send DpiChanged event");
                    }

                    if !ctx.current_state.is_hidden() {
                        if let Ok(work_area) = window_monitor_work_area(hwnd) {
                            let rect = compute_top_center_rect(
                                work_area,
                                ctx.current_state.logical_size(),
                                new_dpi,
                                ctx.top_margin_logical,
                            );
                            // SAFETY: Resizes and repositions `hwnd` for the new DPI without
                            // altering activation or Z-order.
                            if let Err(err) = unsafe {
                                SetWindowPos(
                                    hwnd,
                                    None,
                                    rect.left,
                                    rect.top,
                                    rect.width(),
                                    rect.height(),
                                    SWP_NOACTIVATE | SWP_NOZORDER,
                                )
                            } {
                                warn!(error = %err, "SetWindowPos failed in WM_DPICHANGED");
                            }
                            // SAFETY: Schedules repaint at the newly scaled dimensions.
                            let _ = unsafe { InvalidateRect(Some(hwnd), None, true) };
                        }
                    }
                }
            }
            LRESULT(0)
        }

        WM_ISLAND_STATE_UPDATED => {
            if let Some(ctx) = get_window_context_mut(hwnd) {
                let next_state = ctx.state_rx.borrow_and_update().clone();
                if next_state != ctx.current_state {
                    let dpi = ctx.dpi;
                    let top_margin = ctx.top_margin_logical;
                    ctx.current_state = next_state.clone();
                    apply_state_layout(hwnd, &next_state, dpi, top_margin);
                }
            }
            LRESULT(0)
        }

        WM_ISLAND_SHUTDOWN => {
            // SAFETY: Destroying our own HWND triggers `WM_DESTROY` and exits the message loop.
            if let Err(err) = unsafe { DestroyWindow(hwnd) } {
                warn!(error = %err, "DestroyWindow failed on WM_ISLAND_SHUTDOWN");
            }
            LRESULT(0)
        }

        WM_ERASEBKGND => LRESULT(1),

        WM_PAINT => {
            if let Some(ctx) = get_window_context_mut(hwnd) {
                let state = ctx.current_state.clone();
                let dpi = ctx.dpi;
                paint_overlay(hwnd, &state, dpi);
            } else {
                paint_overlay(hwnd, &IslandState::Hidden, DEFAULT_DPI);
            }
            LRESULT(0)
        }

        WM_DESTROY => {
            // SAFETY: Signals the Win32 message loop on this thread to exit cleanly.
            unsafe { PostQuitMessage(0) };
            LRESULT(0)
        }

        WM_NCDESTROY => {
            // SAFETY: Reclaims the `Box<WindowContext>` allocated in `OverlayWindow::run`
            // exactly once during final window teardown and clears `GWLP_USERDATA`.
            let ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut WindowContext;
            if !ptr.is_null() {
                // SAFETY: Clears pointer before dropping so no subsequent handler can dereference it.
                unsafe {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                    drop(Box::from_raw(ptr));
                }
            }
            // SAFETY: Delegate final non-client teardown to `DefWindowProcW`.
            unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
        }

        // SAFETY: All unhandled window messages are forwarded to `DefWindowProcW`.
        _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}
