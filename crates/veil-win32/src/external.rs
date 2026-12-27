use std::ffi::c_void;
use std::marker::PhantomData;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicPtr, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::thread::JoinHandle;

use veil_core::{IslandEvent, IslandState, LogicalSize, MonitorInfo, PillKind, DEFAULT_TOP_MARGIN_PX};
use tokio::sync::{mpsc, watch};
use tracing::{debug, trace, warn};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    RedrawWindow, ScreenToClient, RDW_ALLCHILDREN, RDW_FRAME, RDW_INVALIDATE, RDW_UPDATENOW,
};
use windows::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowLongPtrW, GetWindowRect, KillTimer, PostMessageW, SetTimer, SetWindowLongPtrW,
    SetWindowPos, ShowWindow, GWL_EXSTYLE, GWL_STYLE, HTTRANSPARENT, HWND_TOPMOST, MA_NOACTIVATE,
    PBT_APMPOWERSTATUSCHANGE, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, STYLESTRUCT,
    SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER, SW_HIDE,
    SW_SHOWNOACTIVATE, WINDOWPOS, WM_APP, WM_DISPLAYCHANGE, WM_DPICHANGED,
    WM_DWMCOMPOSITIONCHANGED, WM_MOUSEACTIVATE, WM_NCACTIVATE, WM_NCCALCSIZE, WM_NCDESTROY,
    WM_NCHITTEST, WM_POWERBROADCAST, WM_STYLECHANGING, WM_TIMER, WM_WINDOWPOSCHANGING,
    WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
    WS_EX_TRANSPARENT,
};

use crate::dpi::{
    enable_per_monitor_v2, primary_monitor_bounds, window_dpi, window_monitor_bounds,
};
use crate::error::Win32Error;
use crate::fullscreen::{post_quit_to_monitor_thread, spawn_fullscreen_monitor_with_tid};
use crate::gpu_reset::{
    enforce_frameless_transparent_style, sanitize_frameless_exstyle_bits,
    sanitize_frameless_style_bits, DxgiDisplayResetProbe,
};
use crate::geometry::{
    clamp_top_margin_px, collapsed_logical_width, compute_monitor_canvas_rect,
    compute_top_center_rect, corner_radius_px, is_point_in_rounded_rect, scale_logical,
    DEFAULT_DPI, DEFAULT_TOP_MARGIN_LOGICAL,
};
use crate::hover::{
    spawn_hover_poller_with_config, spawn_hover_poller_with_hittest, HoverPollerConfig,
};
use crate::liquid_backdrop::LiquidShellGeometry;
use crate::monitor::enumerate_monitors;

const EXTERNAL_SUBCLASS_ID: usize = 0x4F4E_4F54; // "ONOT"
const WM_APP_REAPPLY_MONITOR: u32 = WM_APP + 10;
const TIMER_ID_DWM_REENFORCE: usize = 0x5658_0001;
const TIMER_ID_STARTUP_REENFORCE: usize = 0x5658_0002;
const DWM_REENFORCE_DELAY_MS: u32 = 350;
const STARTUP_REENFORCE_DELAY_MS: u32 = 1_500;

/// Fixed logical canvas size (500x230 px at 96 DPI) used by the Slint overlay HWND so
/// expand/collapse and `GameStrip` (`480x26`) animations run at 60 FPS inside Slint without
/// `SetWindowPos` resize flicker.
pub const EXTERNAL_CANVAS_LOGICAL_SIZE: LogicalSize = LogicalSize::new(500, 230);

/// Returns the UI logical pixel dimensions (at 96 DPI) for each [`IslandState`] using the
/// standard `126px` collapsed width.
pub const fn external_overlay_logical_size(state: &IslandState) -> LogicalSize {
    external_overlay_logical_size_with_collapsed(state, false)
}

/// Returns the UI logical pixel dimensions (at 96 DPI) for each [`IslandState`], switching
/// `Collapsed` between `126px` (standard) and `164px` (`ClockAndWeather` wide mode).
pub const fn external_overlay_logical_size_with_collapsed(
    state: &IslandState,
    collapsed_wide: bool,
) -> LogicalSize {
    match state {
        IslandState::Hidden => LogicalSize::new(0, 0),
        IslandState::Collapsed => LogicalSize::new(collapsed_logical_width(collapsed_wide), 32),
        IslandState::Pill(PillKind::AssistantAnswer) => LogicalSize::new(376, 88),
        IslandState::Pill(_) => LogicalSize::new(196, 36),
        IslandState::DropZone => LogicalSize::new(340, 110),
        IslandState::Expanded(_) => LogicalSize::new(440, 195),
        IslandState::GameStrip => LogicalSize::new(480, 26),
    }
}

/// Configuration for anchoring the fixed external overlay canvas on the primary monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExternalOverlayOptions {
    /// When `true`, anchor relative to `rcMonitor`; otherwise anchor to `rcWork`.
    pub use_full_monitor_top: bool,
    /// Top offset in logical pixels for the outer fixed canvas HWND from the selected monitor top edge.
    pub top_margin_logical: u32,
    /// Visual top margin in logical pixels (`0..=16`) of the island shell inside the transparent canvas.
    pub island_top_margin_px: u8,
    /// When `true`, `Collapsed` uses the wide `164px` layout (`ClockAndWeather`); otherwise `126px`.
    pub collapsed_wide: bool,
}

impl Default for ExternalOverlayOptions {
    fn default() -> Self {
        Self {
            use_full_monitor_top: true,
            top_margin_logical: DEFAULT_TOP_MARGIN_LOGICAL,
            island_top_margin_px: DEFAULT_TOP_MARGIN_PX,
            collapsed_wide: false,
        }
    }
}

/// Active interactive rectangle in client physical pixels within the fixed `500x230`
/// transparent canvas HWND.
///
/// Cursor points outside this rounded rectangle receive `HTTRANSPARENT` in `WM_NCHITTEST`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActiveHitRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
    pub corner_radius: i32,
    pub visible: bool,
}

impl Default for ActiveHitRect {
    fn default() -> Self {
        Self::for_state(&IslandState::Collapsed, DEFAULT_DPI)
    }
}

impl ActiveHitRect {
    /// Computes the centered physical-pixel hit-test rectangle for `state` inside the
    /// fixed `500x230` transparent canvas at `dpi` using the default `3px` visual top margin
    /// and standard `126px` collapsed width.
    pub fn for_state(state: &IslandState, dpi: u32) -> Self {
        Self::for_state_with_options(state, dpi, DEFAULT_TOP_MARGIN_PX, false)
    }

    /// Computes the centered physical-pixel hit-test rectangle for `state` inside the
    /// fixed `500x230` transparent canvas at `dpi` using a live logical `top_margin_px` (`0..=16`).
    pub fn for_state_with_top_margin(state: &IslandState, dpi: u32, top_margin_px: u8) -> Self {
        Self::for_state_with_options(state, dpi, top_margin_px, false)
    }

    /// Computes the centered physical-pixel hit-test rectangle for `state` at `dpi`, honoring
    /// both live `top_margin_px` (`0..=16`) and dynamic `Collapsed` width (`126px` vs `164px`).
    pub fn for_state_with_options(
        state: &IslandState,
        dpi: u32,
        top_margin_px: u8,
        collapsed_wide: bool,
    ) -> Self {
        if state.is_hidden() {
            return Self {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
                corner_radius: 0,
                visible: false,
            };
        }

        let canvas_w = scale_logical(EXTERNAL_CANVAS_LOGICAL_SIZE.width, dpi);
        let active_logical = external_overlay_logical_size_with_collapsed(state, collapsed_wide);
        let active_w = scale_logical(active_logical.width, dpi);
        let active_h = scale_logical(active_logical.height, dpi);
        let left = (canvas_w - active_w) / 2;
        let top = scale_logical(u32::from(clamp_top_margin_px(top_margin_px)), dpi);
        let radius = corner_radius_px(state, active_w, active_h, dpi);

        Self {
            left,
            top,
            right: left + active_w,
            bottom: top + active_h,
            corner_radius: radius,
            visible: true,
        }
    }

    /// Returns `true` when client-space `(client_x, client_y)` hits inside this active
    /// rounded island region.
    pub fn contains_client_point(&self, client_x: i32, client_y: i32) -> bool {
        if !self.visible {
            return false;
        }
        let width = self.right - self.left;
        let height = self.bottom - self.top;
        is_point_in_rounded_rect(
            client_x - self.left,
            client_y - self.top,
            width,
            height,
            self.corner_radius,
        )
    }

    /// Returns `true` when client-space `(client_x, client_y)` lies inside this active
    /// rectangle expanded by `margin_px` physical pixels on all sides (for smooth
    /// cross-process hit-test toggling without edge flicker).
    pub fn contains_client_point_with_margin(
        &self,
        client_x: i32,
        client_y: i32,
        margin_px: i32,
    ) -> bool {
        if !self.visible {
            return false;
        }
        let m = margin_px.max(0);
        client_x >= self.left.saturating_sub(m)
            && client_x < self.right.saturating_add(m)
            && client_y >= self.top.saturating_sub(m)
            && client_y < self.bottom.saturating_add(m)
    }
}

/// Pure client-space hit-test predicate used by `WM_NCHITTEST` on the fixed `500x230` overlay:
/// returns `true` ONLY when `(client_x, client_y)` lies inside the currently visible active
/// pill/panel rounded rectangle (and never in `Hidden` or `GameStrip` modes). Any point returning
/// `false` receives `HTTRANSPARENT` so clicks pass straight through to underlying windows.
#[must_use]
pub fn is_client_point_interactive(
    state: &IslandState,
    hit_rect: ActiveHitRect,
    client_x: i32,
    client_y: i32,
) -> bool {
    if state.is_hidden() || matches!(state, IslandState::GameStrip) || !hit_rect.visible {
        return false;
    }
    hit_rect.contains_client_point(client_x, client_y)
}

fn lock_unpoisoned<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    match mutex.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

type PowerStatusCallback = Arc<dyn Fn() + Send + Sync>;

/// Shared zero-flicker overlay state controller synchronized between the Slint UI thread
/// and the Win32 `WM_NCHITTEST` / `WM_DPICHANGED` subclass callback.
#[derive(Clone)]
pub struct ExternalOverlayController {
    hwnd_raw: Arc<AtomicIsize>,
    shared_dpi: Arc<AtomicU32>,
    top_margin_px: Arc<AtomicU32>,
    collapsed_wide: Arc<AtomicBool>,
    is_notch: Arc<AtomicBool>,
    active_hit_rect: Arc<Mutex<ActiveHitRect>>,
    current_state: Arc<Mutex<IslandState>>,
    target_monitor: Arc<Mutex<Option<MonitorInfo>>>,
    is_hidden: Arc<AtomicBool>,
    reapply_pending: Arc<AtomicBool>,
    on_power_status_changed: Arc<Mutex<Option<PowerStatusCallback>>>,
    options: ExternalOverlayOptions,
}

impl ExternalOverlayController {
    /// Creates a new controller configured with `options` (initially in [`IslandState::Collapsed`]).
    pub fn new(options: ExternalOverlayOptions) -> Self {
        let initial_margin = clamp_top_margin_px(options.island_top_margin_px);
        let initial_wide = options.collapsed_wide;
        Self {
            hwnd_raw: Arc::new(AtomicIsize::new(0)),
            shared_dpi: Arc::new(AtomicU32::new(DEFAULT_DPI)),
            top_margin_px: Arc::new(AtomicU32::new(u32::from(initial_margin))),
            collapsed_wide: Arc::new(AtomicBool::new(initial_wide)),
            is_notch: Arc::new(AtomicBool::new(false)),
            active_hit_rect: Arc::new(Mutex::new(ActiveHitRect::for_state_with_options(
                &IslandState::Collapsed,
                DEFAULT_DPI,
                initial_margin,
                initial_wide,
            ))),
            current_state: Arc::new(Mutex::new(IslandState::Collapsed)),
            target_monitor: Arc::new(Mutex::new(None)),
            is_hidden: Arc::new(AtomicBool::new(false)),
            reapply_pending: Arc::new(AtomicBool::new(false)),
            on_power_status_changed: Arc::new(Mutex::new(None)),
            options,
        }
    }

    /// Registers a zero-polling callback invoked when Windows sends `WM_POWERBROADCAST` with
    /// `PBT_APMPOWERSTATUSCHANGE` (AC plug/unplug or battery level/charging change).
    pub fn set_power_status_callback(&self, callback: PowerStatusCallback) {
        *lock_unpoisoned(&self.on_power_status_changed) = Some(callback);
    }

    /// Returns the most recently observed DPI for the attached window.
    pub fn current_dpi(&self) -> u32 {
        self.shared_dpi.load(Ordering::Relaxed)
    }

    /// Returns a clone of the shared DPI atomic updated on attach and `WM_DPICHANGED`.
    pub fn shared_dpi(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.shared_dpi)
    }

    /// Returns the current live logical top margin (`0..=16`) of the island shell inside the canvas.
    pub fn current_top_margin_px(&self) -> u8 {
        let raw = u8::try_from(self.top_margin_px.load(Ordering::Acquire)).unwrap_or(16);
        clamp_top_margin_px(raw)
    }

    /// Returns `true` when `Collapsed` currently uses the wider `164px` layout (`ClockAndWeather`).
    pub fn is_collapsed_wide(&self) -> bool {
        self.collapsed_wide.load(Ordering::Acquire)
    }

    /// Updates whether the active corner style is `Notch` (`Çentik`, `true`) or `Rounded` (`Ada`, `false`).
    pub fn set_notch_style(&self, is_notch: bool) {
        self.is_notch.store(is_notch, Ordering::Release);
    }

    /// Returns `true` when `CornerStyle::Notch` (`Çentik`) is active.
    pub fn is_notch(&self) -> bool {
        self.is_notch.load(Ordering::Acquire)
    }

    /// Updates the live logical top margin (`0..=16`) and immediately recomputes [`ActiveHitRect`]
    /// so Win32 `WM_NCHITTEST` and 60 Hz hover polling stay pixel-aligned without restarting.
    pub fn set_top_margin_px(&self, margin_px: u8) {
        let clamped = clamp_top_margin_px(margin_px);
        self.top_margin_px
            .store(u32::from(clamped), Ordering::Release);
        let dpi = self.current_dpi();
        let wide = self.is_collapsed_wide();
        let state = lock_unpoisoned(&self.current_state).clone();
        *lock_unpoisoned(&self.active_hit_rect) =
            ActiveHitRect::for_state_with_options(&state, dpi, clamped, wide);
    }

    /// Toggles the `Collapsed` logical width between `126px` (`false`) and `164px` (`true`, for
    /// `ClockAndWeather`) and immediately recomputes [`ActiveHitRect`] so hover and hit-test stay
    /// pixel-aligned.
    pub fn set_collapsed_wide(&self, wide: bool) {
        self.collapsed_wide.store(wide, Ordering::Release);
        let dpi = self.current_dpi();
        let top_margin = self.current_top_margin_px();
        let state = lock_unpoisoned(&self.current_state).clone();
        *lock_unpoisoned(&self.active_hit_rect) =
            ActiveHitRect::for_state_with_options(&state, dpi, top_margin, wide);
    }

    /// Returns a snapshot of the active client-space hit-test rectangle.
    pub fn current_hit_rect(&self) -> ActiveHitRect {
        *lock_unpoisoned(&self.active_hit_rect)
    }

    /// Returns the physical desktop shell geometry (`x`, `y`, `width`, `height`, `corner_radius`,
    /// `is_notch`, `ear_radius`) currently covered by the visible island shell (excluding
    /// transparent canvas padding), or `None` when hidden, unattached, or in `GameStrip` mode
    /// (so fullscreen games never pay DXGI Desktop Duplication / MPO overhead).
    pub fn active_screen_rect_with_radius(&self) -> Option<LiquidShellGeometry> {
        if self.is_hidden() {
            return None;
        }
        let state = lock_unpoisoned(&self.current_state).clone();
        if matches!(state, IslandState::Hidden | IslandState::GameStrip) {
            return None;
        }
        let hwnd_raw = self.hwnd_raw.load(Ordering::Acquire);
        if hwnd_raw == 0 {
            return None;
        }
        let hit = self.current_hit_rect();
        if !hit.visible {
            return None;
        }
        let w = hit.right.saturating_sub(hit.left);
        let h = hit.bottom.saturating_sub(hit.top);
        if w <= 0 || h <= 0 {
            return None;
        }
        let mut rect = RECT::default();
        // SAFETY: `hwnd_raw` is the live overlay HWND owned by this process and `rect` is valid stack storage.
        unsafe { GetWindowRect(HWND(hwnd_raw as *mut c_void), &mut rect) }.ok()?;

        let dpi = self.current_dpi();
        let is_notch = self.is_notch();
        let logical_radius: u32 = match state {
            IslandState::Collapsed => {
                if is_notch {
                    18
                } else {
                    16
                }
            }
            IslandState::Pill(PillKind::AssistantAnswer) => 22,
            IslandState::Pill(_) => 18,
            IslandState::DropZone | IslandState::Expanded(_) => {
                if is_notch {
                    22
                } else {
                    24
                }
            }
            IslandState::GameStrip | IslandState::Hidden => 0,
        };
        let corner_radius = scale_logical(logical_radius, dpi) as f32;
        let ear_radius = if is_notch {
            scale_logical(12, dpi) as f32
        } else {
            0.0
        };

        let canvas_w = rect.right.saturating_sub(rect.left).max(1);
        let canvas_h = rect.bottom.saturating_sub(rect.top).max(1);

        Some(LiquidShellGeometry {
            x: rect.left.saturating_add(hit.left),
            y: rect.top.saturating_add(hit.top),
            width: w,
            height: h,
            corner_radius,
            is_notch,
            ear_radius,
            canvas_x: rect.left,
            canvas_y: rect.top,
            canvas_w,
            canvas_h,
        })
    }

    /// Returns `true` when the overlay HWND is currently hidden (`SW_HIDE`).
    pub fn is_hidden(&self) -> bool {
        self.is_hidden.load(Ordering::Acquire)
    }

    /// Returns the shared active hit-test rectangle lock for read-only consumers (e.g. 60 Hz hover).
    pub(crate) fn hit_rect_arc(&self) -> Arc<Mutex<ActiveHitRect>> {
        Arc::clone(&self.active_hit_rect)
    }

    /// Returns the shared live logical top margin atomic for 60 Hz hover polling.
    pub(crate) fn top_margin_px_arc(&self) -> Arc<AtomicU32> {
        Arc::clone(&self.top_margin_px)
    }

    /// Returns the shared live `collapsed_wide` atomic for 60 Hz hover polling.
    pub(crate) fn collapsed_wide_arc(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.collapsed_wide)
    }

    /// Returns the shared active target monitor lock so 60 Hz hover polling tracks the same display.
    pub(crate) fn target_monitor_arc(&self) -> Arc<Mutex<Option<MonitorInfo>>> {
        Arc::clone(&self.target_monitor)
    }

    /// Moves and rescales the fixed overlay HWND onto `target` at its top-center using
    /// `target.dpi_scale` without stealing foreground focus (`SWP_NOACTIVATE`), and updates
    /// the shared DPI, monitor bounds, and [`ActiveHitRect`] for `state`.
    pub fn apply_target_monitor(
        &self,
        target: &MonitorInfo,
        state: &IslandState,
    ) -> Result<(), Win32Error> {
        let hwnd_raw = self.hwnd_raw.load(Ordering::Acquire);
        let current_hwnd_dpi = if hwnd_raw != 0 {
            window_dpi(HWND(hwnd_raw as *mut c_void))
        } else {
            self.current_dpi()
        };

        let dpi = target.effective_dpi();
        let top_margin = self.current_top_margin_px();
        let wide = self.is_collapsed_wide();
        self.shared_dpi.store(dpi, Ordering::Relaxed);
        *lock_unpoisoned(&self.target_monitor) = Some(target.clone());
        *lock_unpoisoned(&self.current_state) = state.clone();
        *lock_unpoisoned(&self.active_hit_rect) =
            ActiveHitRect::for_state_with_options(state, dpi, top_margin, wide);

        if hwnd_raw == 0 {
            return Ok(());
        }

        let hwnd_win = HWND(hwnd_raw as *mut c_void);
        let rect = compute_monitor_canvas_rect(
            target,
            EXTERNAL_CANVAS_LOGICAL_SIZE,
            self.options.top_margin_logical,
        );

        if current_hwnd_dpi != dpi {
            // SAFETY: Crosses monitors onto `target` at the current physical size (`SWP_NOSIZE`)
            // without stealing focus so Windows emits `WM_DPICHANGED` with uncorrupted old
            // dimensions, then queues a coalesced `WM_APP_REAPPLY_MONITOR` snap afterwards.
            unsafe {
                SetWindowPos(
                    hwnd_win,
                    Some(HWND_TOPMOST),
                    rect.left,
                    rect.top,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOSIZE,
                )
            }
            .map_err(|source| Win32Error::WindowsApi {
                context: "SetWindowPos(cross-DPI target monitor move)",
                source,
            })?;
            schedule_reapply_monitor(hwnd_win, dpi, &self.reapply_pending);
        } else {
            // SAFETY: Repositions and scales our valid topmost overlay HWND onto `target`
            // without stealing focus (`SWP_NOACTIVATE`).
            unsafe {
                SetWindowPos(
                    hwnd_win,
                    Some(HWND_TOPMOST),
                    rect.left,
                    rect.top,
                    rect.width(),
                    rect.height(),
                    SWP_NOACTIVATE,
                )
            }
            .map_err(|source| Win32Error::WindowsApi {
                context: "SetWindowPos(target monitor)",
                source,
            })?;
        }

        if state.is_hidden() {
            if !self.is_hidden.swap(true, Ordering::AcqRel) {
                // SAFETY: `SW_HIDE` hides our valid overlay HWND without altering foreground focus.
                let _ = unsafe { ShowWindow(hwnd_win, SW_HIDE) };
            }
        } else if self.is_hidden.swap(false, Ordering::AcqRel) {
            // SAFETY: `SW_SHOWNOACTIVATE` restores visibility and `SetWindowPos` reinforces
            // `HWND_TOPMOST` Z-order without stealing foreground focus.
            unsafe {
                let _ = ShowWindow(hwnd_win, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd_win,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }

        debug!(
            monitor = %target.device_name,
            dpi,
            prev_hwnd_dpi = current_hwnd_dpi,
            left = rect.left,
            top = rect.top,
            width = rect.width(),
            height = rect.height(),
            "repositioned external overlay onto target monitor"
        );
        Ok(())
    }

    /// Updates the shared active hit-test rectangle and visibility (`SW_HIDE` / `SW_SHOWNOACTIVATE`)
    /// without invoking `SetWindowPos` to resize the fixed `500x230` HWND.
    pub fn apply_state(&self, state: &IslandState) {
        let dpi = self.current_dpi();
        let top_margin = self.current_top_margin_px();
        let wide = self.is_collapsed_wide();
        {
            let mut state_guard = lock_unpoisoned(&self.current_state);
            *state_guard = state.clone();
        }
        {
            let mut hit_guard = lock_unpoisoned(&self.active_hit_rect);
            *hit_guard = ActiveHitRect::for_state_with_options(state, dpi, top_margin, wide);
        }

        let hwnd_raw = self.hwnd_raw.load(Ordering::Acquire);
        if hwnd_raw == 0 {
            return;
        }
        let hwnd_win = HWND(hwnd_raw as *mut c_void);

        if state.is_hidden() {
            if !self.is_hidden.swap(true, Ordering::AcqRel) {
                // SAFETY: `SW_HIDE` hides our valid overlay HWND without altering foreground focus.
                let _ = unsafe { ShowWindow(hwnd_win, SW_HIDE) };
            }
        } else if self.is_hidden.swap(false, Ordering::AcqRel) {
            // SAFETY: `SW_SHOWNOACTIVATE` restores visibility and `SetWindowPos` reinforces
            // `HWND_TOPMOST` Z-order without stealing foreground focus.
            unsafe {
                let _ = ShowWindow(hwnd_win, SW_SHOWNOACTIVATE);
                let _ = SetWindowPos(
                    hwnd_win,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    /// Positions the fixed `460x230` canvas at the primary monitor's top-center edge.
    ///
    /// Invoked once on attach and on monitor `WM_DPICHANGED`, never on normal hover/expand
    /// state transitions.
    pub fn reposition_canvas(&self) -> Result<(), Win32Error> {
        let hwnd_raw = self.hwnd_raw.load(Ordering::Acquire);
        if hwnd_raw == 0 {
            return Err(Win32Error::InvalidHwnd);
        }
        let hwnd_win = HWND(hwnd_raw as *mut c_void);
        let dpi = self.current_dpi();
        position_fixed_canvas_hwnd(hwnd_win, dpi, self.options, false)
    }
}

struct SubclassContext {
    event_tx: mpsc::Sender<IslandEvent>,
    controller: ExternalOverlayController,
    owner_slot: Arc<AtomicPtr<SubclassContext>>,
    dxgi_probe: Mutex<DxgiDisplayResetProbe>,
}

/// Thread-affine RAII guard attaching non-activating fixed-canvas overlay styles,
/// `WM_NCHITTEST` pass-through, `WM_MOUSEACTIVATE`, and `WM_DPICHANGED` subclassing to
/// an external GUI toolkit `HWND` (such as Slint/winit).
pub struct AttachedOverlayGuard {
    hwnd: HWND,
    controller: ExternalOverlayController,
    ctx_slot: Arc<AtomicPtr<SubclassContext>>,
    _not_send_sync: PhantomData<*const ()>,
}

impl AttachedOverlayGuard {
    /// Returns the most recently observed DPI for the attached window.
    pub fn current_dpi(&self) -> u32 {
        self.controller.current_dpi()
    }

    /// Returns a clone of the shared DPI atomic updated on `WM_DPICHANGED`.
    pub fn shared_dpi(&self) -> Arc<AtomicU32> {
        self.controller.shared_dpi()
    }

    /// Returns a cloneable reference to the underlying overlay controller.
    pub fn controller(&self) -> ExternalOverlayController {
        self.controller.clone()
    }

    /// Updates active hit-test bounds and visibility for `state` without resizing the HWND.
    pub fn apply_state(&self, state: &IslandState) {
        self.controller.apply_state(state);
    }

    /// Removes the installed window subclass and releases its context safely.
    pub fn detach(&mut self) {
        let ptr = self.ctx_slot.swap(ptr::null_mut(), Ordering::AcqRel);
        if !ptr.is_null() {
            // SAFETY: Cancels any pending one-shot DWM/startup reinforcement timers on `self.hwnd`.
            unsafe {
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_DWM_REENFORCE);
                let _ = KillTimer(Some(self.hwnd), TIMER_ID_STARTUP_REENFORCE);
            }
            // SAFETY: Matches the successful `SetWindowSubclass` on `self.hwnd` on this UI
            // thread. Removing before freeing guarantees `external_subclass_proc` will never
            // dereference `ptr` after drop.
            let _ = unsafe {
                RemoveWindowSubclass(
                    self.hwnd,
                    Some(external_subclass_proc),
                    EXTERNAL_SUBCLASS_ID,
                )
            };
            // SAFETY: `ptr` was allocated via `Box::into_raw` and atomically claimed exactly once.
            unsafe {
                drop(Box::from_raw(ptr));
            }
            debug!("detached external overlay subclass from HWND");
        }
    }
}

impl Drop for AttachedOverlayGuard {
    fn drop(&mut self) {
        self.detach();
    }
}

/// Convenience wrapper attaching default [`ExternalOverlayOptions`] to `hwnd`.
pub fn attach_overlay_to_hwnd(
    hwnd: isize,
    event_tx: mpsc::Sender<IslandEvent>,
) -> Result<AttachedOverlayGuard, Win32Error> {
    let controller = ExternalOverlayController::new(ExternalOverlayOptions::default());
    attach_overlay_to_hwnd_with_controller(hwnd, event_tx, controller)
}

/// Converts an existing external fixed-canvas window (`hwnd`, e.g. Slint/winit) into a
/// non-activating, topmost, transparent overlay with shared `WM_NCHITTEST` hit-testing
/// and zero resize flicker.
pub fn attach_overlay_to_hwnd_with_controller(
    hwnd: isize,
    event_tx: mpsc::Sender<IslandEvent>,
    controller: ExternalOverlayController,
) -> Result<AttachedOverlayGuard, Win32Error> {
    if hwnd == 0 {
        return Err(Win32Error::InvalidHwnd);
    }

    enable_per_monitor_v2();
    let hwnd_win = HWND(hwnd as *mut c_void);

    enforce_frameless_transparent_style(hwnd);

    let initial_dpi = window_dpi(hwnd_win);
    let top_margin = controller.current_top_margin_px();
    let wide = controller.is_collapsed_wide();
    controller.hwnd_raw.store(hwnd, Ordering::Release);
    controller.shared_dpi.store(initial_dpi, Ordering::Relaxed);
    {
        let initial_state = lock_unpoisoned(&controller.current_state).clone();
        *lock_unpoisoned(&controller.active_hit_rect) =
            ActiveHitRect::for_state_with_options(&initial_state, initial_dpi, top_margin, wide);
        controller
            .is_hidden
            .store(initial_state.is_hidden(), Ordering::Release);
    }

    // Position and size the fixed 460x230 transparent canvas ONCE at primary monitor top-center.
    position_fixed_canvas_hwnd(hwnd_win, initial_dpi, controller.options, true)?;

    if let Err(err) = event_tx.try_send(IslandEvent::DpiChanged(initial_dpi)) {
        trace!(error = %err, "failed to emit initial DpiChanged event on attach");
    }

    let ctx_slot = Arc::new(AtomicPtr::new(ptr::null_mut()));
    let ctx = Box::new(SubclassContext {
        event_tx,
        controller: controller.clone(),
        owner_slot: Arc::clone(&ctx_slot),
        dxgi_probe: Mutex::new(DxgiDisplayResetProbe::new()),
    });
    let ctx_ptr = Box::into_raw(ctx);
    ctx_slot.store(ctx_ptr, Ordering::Release);

    // SAFETY: `hwnd_win` is a valid HWND owned by this thread, `external_subclass_proc` has
    // static lifetime, and `ctx_ptr` remains valid until reclaimed in `WM_NCDESTROY` or `detach`.
    let installed = unsafe {
        SetWindowSubclass(
            hwnd_win,
            Some(external_subclass_proc),
            EXTERNAL_SUBCLASS_ID,
            ctx_ptr as usize,
        )
    };

    if !installed.as_bool() {
        let claimed = ctx_slot.swap(ptr::null_mut(), Ordering::AcqRel);
        if !claimed.is_null() {
            // SAFETY: Subclass installation failed, so no callback holds `claimed`.
            unsafe {
                drop(Box::from_raw(claimed));
            }
        }
        return Err(Win32Error::SubclassFailed);
    }

    // One-shot startup reinforcement (1500 ms, killed immediately in `WM_TIMER`) to defeat
    // Windows 11 PC-boot / autostart DWM initialization races with 0% ongoing CPU usage.
    // SAFETY: `hwnd_win` is our valid subclassed HWND; `TIMER_ID_STARTUP_REENFORCE` is killed
    // on its first firing in `WM_TIMER` and on `WM_NCDESTROY` / `detach`.
    let _ = unsafe {
        SetTimer(
            Some(hwnd_win),
            TIMER_ID_STARTUP_REENFORCE,
            STARTUP_REENFORCE_DELAY_MS,
            None,
        )
    };

    debug!(
        hwnd,
        dpi = initial_dpi,
        use_full_monitor_top = controller.options.use_full_monitor_top,
        "attached fixed-canvas Win32 overlay behavior to external HWND"
    );

    Ok(AttachedOverlayGuard {
        hwnd: hwnd_win,
        controller,
        ctx_slot,
        _not_send_sync: PhantomData,
    })
}

/// Repositions and rescales an external overlay `hwnd` onto the top-center of `target`
/// using `target.dpi_scale` without stealing foreground focus (`SWP_NOACTIVATE`).
pub fn apply_external_overlay_target_monitor(
    hwnd: isize,
    target: &MonitorInfo,
    state: &IslandState,
) -> Result<(), Win32Error> {
    if hwnd == 0 {
        return Err(Win32Error::InvalidHwnd);
    }

    let hwnd_win = HWND(hwnd as *mut c_void);
    if state.is_hidden() {
        // SAFETY: `SW_HIDE` hides `hwnd_win` without changing foreground focus.
        let _ = unsafe { ShowWindow(hwnd_win, SW_HIDE) };
        return Ok(());
    }

    let rect = compute_monitor_canvas_rect(
        target,
        EXTERNAL_CANVAS_LOGICAL_SIZE,
        DEFAULT_TOP_MARGIN_LOGICAL,
    );

    // SAFETY: Repositions and scales `hwnd_win` onto `target` without stealing focus.
    unsafe {
        SetWindowPos(
            hwnd_win,
            Some(HWND_TOPMOST),
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            SWP_NOACTIVATE,
        )
    }
    .map_err(|source| Win32Error::WindowsApi {
        context: "SetWindowPos(external overlay target monitor)",
        source,
    })?;

    // SAFETY: `SW_SHOWNOACTIVATE` reveals `hwnd_win` without stealing foreground focus.
    let _ = unsafe { ShowWindow(hwnd_win, SW_SHOWNOACTIVATE) };
    Ok(())
}

/// Applies the fixed `460x230` top-center overlay placement for standalone external callers.
pub fn apply_external_overlay_state(
    hwnd: isize,
    state: &IslandState,
    dpi: u32,
    top_margin_logical: u32,
) -> Result<LogicalSize, Win32Error> {
    if hwnd == 0 {
        return Err(Win32Error::InvalidHwnd);
    }

    let hwnd_win = HWND(hwnd as *mut c_void);
    if state.is_hidden() {
        // SAFETY: `SW_HIDE` hides `hwnd_win` without changing foreground focus.
        let _ = unsafe { ShowWindow(hwnd_win, SW_HIDE) };
        return Ok(LogicalSize::new(0, 0));
    }

    position_fixed_canvas_hwnd(
        hwnd_win,
        dpi,
        ExternalOverlayOptions {
            use_full_monitor_top: true,
            top_margin_logical,
            island_top_margin_px: DEFAULT_TOP_MARGIN_PX,
            collapsed_wide: false,
        },
        false,
    )?;

    // SAFETY: `SW_SHOWNOACTIVATE` reveals the overlay when transitioning out of `Hidden`
    // without stealing focus.
    let _ = unsafe { ShowWindow(hwnd_win, SW_SHOWNOACTIVATE) };

    Ok(EXTERNAL_CANVAS_LOGICAL_SIZE)
}

/// Toggles Win32 cross-process click-through (`WS_EX_TRANSPARENT | WS_EX_LAYERED`) on an
/// external overlay `hwnd` while preserving `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`.
pub fn set_external_overlay_click_through(
    hwnd: isize,
    click_through: bool,
) -> Result<(), Win32Error> {
    if hwnd == 0 {
        return Err(Win32Error::InvalidHwnd);
    }

    let hwnd_win = HWND(hwnd as *mut c_void);
    let passthrough_bits = (WS_EX_TRANSPARENT.0 | WS_EX_LAYERED.0) as isize;
    let keep_bits = (WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0 | WS_EX_NOACTIVATE.0) as isize;
    let strip_bits = WS_EX_APPWINDOW.0 as isize;

    // SAFETY: Reads and updates extended window style bits of valid `hwnd_win` on its
    // owning thread without activating or changing window geometry.
    unsafe {
        let current_ex = GetWindowLongPtrW(hwnd_win, GWL_EXSTYLE);
        let base_ex = (current_ex | keep_bits) & !strip_bits;
        let next_ex = if click_through {
            base_ex | passthrough_bits
        } else {
            base_ex & !passthrough_bits
        };
        if next_ex != current_ex {
            SetWindowLongPtrW(hwnd_win, GWL_EXSTYLE, next_ex);
        }
    }

    // SAFETY: Applies updated extended style flags and reinforces `HWND_TOPMOST` Z-order
    // without moving, resizing, or activating.
    unsafe {
        SetWindowPos(
            hwnd_win,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        )
    }
    .map_err(|source| Win32Error::WindowsApi {
        context: "SetWindowPos(click-through style update)",
        source,
    })
}

fn position_fixed_canvas_hwnd(
    hwnd: HWND,
    dpi: u32,
    options: ExternalOverlayOptions,
    apply_frame_changed: bool,
) -> Result<(), Win32Error> {
    let bounds = primary_monitor_bounds(options.use_full_monitor_top)?;
    let rect = compute_top_center_rect(
        bounds,
        EXTERNAL_CANVAS_LOGICAL_SIZE,
        dpi,
        options.top_margin_logical,
    );

    let flags = if apply_frame_changed {
        SWP_NOACTIVATE | SWP_FRAMECHANGED
    } else {
        SWP_NOACTIVATE
    };

    // SAFETY: Repositions/sizes `hwnd` to the fixed 500x230 canvas with explicit `HWND_TOPMOST`
    // without stealing focus.
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            rect.left,
            rect.top,
            rect.width(),
            rect.height(),
            flags,
        )
    }
    .map_err(|source| Win32Error::WindowsApi {
        context: "SetWindowPos(fixed external canvas)",
        source,
    })
}

fn schedule_reapply_monitor(hwnd: HWND, dpi: u32, pending: &AtomicBool) {
    if !pending.swap(true, Ordering::AcqRel) {
        // SAFETY: `hwnd` is a valid overlay window handle; posting private `WM_APP_REAPPLY_MONITOR`
        // defers exact re-anchoring until after `winit`/Slint processes `WM_DPICHANGED`.
        if unsafe {
            PostMessageW(
                Some(hwnd),
                WM_APP_REAPPLY_MONITOR,
                WPARAM(dpi as usize),
                LPARAM(0),
            )
        }
        .is_err()
        {
            pending.store(false, Ordering::Release);
        }
    }
}

// SAFETY: Comctl32 subclass callback invoked synchronously on the HWND's UI thread.
unsafe extern "system" fn external_subclass_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    uid_subclass: usize,
    ref_data: usize,
) -> LRESULT {
    match msg {
        WM_NCCALCSIZE => {
            if wparam.0 != 0 {
                // Return 0 directly so Windows 11 DWM never reserves a 1 px border or caption/close
                // non-client area even after `Win+Ctrl+Shift+B` or display/DWM resets.
                return LRESULT(0);
            }
            // SAFETY: Forward `wparam == 0` query to next procedure in subclass chain.
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_NCACTIVATE => {
            // Prevent default Windows non-client frame painting on activation/deactivation.
            LRESULT(1)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_WINDOWPOSCHANGING => {
            if ref_data != 0 && lparam.0 != 0 {
                let ctx_ptr = ref_data as *const SubclassContext;
                let wp_ptr = lparam.0 as *mut WINDOWPOS;
                // SAFETY: `ref_data` points to our live `SubclassContext` installed via
                // `SetWindowSubclass`, and `lparam` points to a mutable Win32 `WINDOWPOS`
                // struct valid for the duration of `WM_WINDOWPOSCHANGING`.
                unsafe {
                    let is_hidden =
                        lock_unpoisoned(&(*ctx_ptr).controller.current_state).is_hidden();
                    if !is_hidden {
                        let no_zorder = ((*wp_ptr).flags.0 & SWP_NOZORDER.0) != 0;
                        if !no_zorder && (*wp_ptr).hwndInsertAfter != HWND_TOPMOST {
                            (*wp_ptr).hwndInsertAfter = HWND_TOPMOST;
                        }
                        (*wp_ptr).flags |= SWP_NOACTIVATE;
                    }
                }
            }
            // SAFETY: Forward `WM_WINDOWPOSCHANGING` to the next procedure in the subclass chain.
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_STYLECHANGING => {
            let style_ptr = lparam.0 as *mut STYLESTRUCT;
            if !style_ptr.is_null() {
                if wparam.0 as i32 == GWL_STYLE.0 {
                    // SAFETY: Windows passes a valid mutable `STYLESTRUCT` in `lparam` for
                    // `WM_STYLECHANGING`. Stripping caption/border/sysmenu bits and preserving
                    // `WS_POPUP` prevents `winit` or DWM from restoring window chrome.
                    unsafe {
                        (*style_ptr).styleNew =
                            sanitize_frameless_style_bits((*style_ptr).styleNew);
                    }
                } else if wparam.0 as i32 == GWL_EXSTYLE.0 {
                    // SAFETY: Windows passes a valid mutable `STYLESTRUCT` in `lparam` for
                    // `WM_STYLECHANGING`. Stripping 3D/modal/app-window edges while preserving
                    // `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE` keeps click-through
                    // toggles from restoring taskbar chrome or window edges.
                    unsafe {
                        (*style_ptr).styleNew =
                            sanitize_frameless_exstyle_bits((*style_ptr).styleNew);
                    }
                }
            }
            // SAFETY: Forward `WM_STYLECHANGING` to the next procedure in the subclass chain.
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_NCHITTEST => {
            if ref_data == 0 {
                return LRESULT(HTTRANSPARENT as isize);
            }
            let ctx_ptr = ref_data as *const SubclassContext;
            // SAFETY: `ref_data` points to our live `SubclassContext` installed via
            // `SetWindowSubclass` and freed only after `RemoveWindowSubclass`.
            let (state, hit_rect) = unsafe {
                let controller = &(*ctx_ptr).controller;
                let state = lock_unpoisoned(&controller.current_state).clone();
                (state, controller.current_hit_rect())
            };
            if state.is_hidden() || matches!(state, IslandState::GameStrip) || !hit_rect.visible {
                return LRESULT(HTTRANSPARENT as isize);
            }

            // Signed 16-bit extraction handles negative multi-monitor coordinates properly.
            let screen_x = i32::from((lparam.0 & 0xFFFF) as i16);
            let screen_y = i32::from(((lparam.0 >> 16) & 0xFFFF) as i16);
            let mut pt = POINT {
                x: screen_x,
                y: screen_y,
            };

            // SAFETY: `ScreenToClient` converts `pt` in place relative to `hwnd`'s client origin.
            if !unsafe { ScreenToClient(hwnd, &mut pt) }.as_bool() {
                return LRESULT(HTTRANSPARENT as isize);
            }

            if is_client_point_interactive(&state, hit_rect, pt.x, pt.y) {
                // SAFETY: Cursor is inside the active island region; delegate to Slint/winit.
                unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
            } else {
                LRESULT(HTTRANSPARENT as isize)
            }
        }
        WM_DISPLAYCHANGE => {
            let mut factory_stale = false;
            if ref_data != 0 {
                let ctx_ptr = ref_data as *const SubclassContext;
                // SAFETY: `ref_data` points to our live `SubclassContext` installed via
                // `SetWindowSubclass` and only freed after `RemoveWindowSubclass`.
                let ctx = unsafe { &*ctx_ptr };
                factory_stale = lock_unpoisoned(&ctx.dxgi_probe).check_factory_stale_and_refresh();
                let monitors = enumerate_monitors();
                debug!(
                    monitor_count = monitors.len(),
                    dxgi_factory_stale = factory_stale,
                    "external overlay received WM_DISPLAYCHANGE; re-enumerated monitors"
                );
                if let Err(err) = ctx.event_tx.try_send(IslandEvent::MonitorsChanged(monitors)) {
                    trace!(error = %err, "failed to forward MonitorsChanged from WM_DISPLAYCHANGE");
                }
            }
            // SAFETY: Forward `WM_DISPLAYCHANGE` to next procedure in subclass chain.
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            enforce_frameless_transparent_style(hwnd.0 as isize);
            // SAFETY: Coalesced one-shot 350 ms timer (killed on first fire in `WM_TIMER`)
            // re-enforces frameless transparency after DWM finishes display reconfiguration.
            let _ = unsafe {
                SetTimer(
                    Some(hwnd),
                    TIMER_ID_DWM_REENFORCE,
                    DWM_REENFORCE_DELAY_MS,
                    None,
                )
            };
            let _ = factory_stale;
            result
        }
        WM_DWMCOMPOSITIONCHANGED => {
            if ref_data != 0 {
                let ctx_ptr = ref_data as *const SubclassContext;
                // SAFETY: `ref_data` points to our live `SubclassContext` installed via
                // `SetWindowSubclass` and only freed after `RemoveWindowSubclass`.
                let ctx = unsafe { &*ctx_ptr };
                let factory_stale =
                    lock_unpoisoned(&ctx.dxgi_probe).check_factory_stale_and_refresh();
                debug!(
                    dxgi_factory_stale = factory_stale,
                    "external overlay received WM_DWMCOMPOSITIONCHANGED; enforcing frameless DWM transparency"
                );
            }
            // SAFETY: Forward `WM_DWMCOMPOSITIONCHANGED` to next procedure in subclass chain first.
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            enforce_frameless_transparent_style(hwnd.0 as isize);
            // SAFETY: Coalesced one-shot 350 ms timer (killed on first fire in `WM_TIMER`)
            // catches delayed Windows 11 DWM frame restoration after `Win+Ctrl+Shift+B`.
            let _ = unsafe {
                SetTimer(
                    Some(hwnd),
                    TIMER_ID_DWM_REENFORCE,
                    DWM_REENFORCE_DELAY_MS,
                    None,
                )
            };
            result
        }
        WM_POWERBROADCAST => {
            let is_resume = wparam.0 == PBT_APMRESUMEAUTOMATIC as usize
                || wparam.0 == PBT_APMRESUMESUSPEND as usize;
            let is_power_status = wparam.0 == PBT_APMPOWERSTATUSCHANGE as usize;
            // SAFETY: Forward `WM_POWERBROADCAST` to next procedure in subclass chain first.
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };
            if is_resume {
                debug!(
                    event = wparam.0,
                    "external overlay received WM_POWERBROADCAST resume; enforcing frameless DWM transparency"
                );
                enforce_frameless_transparent_style(hwnd.0 as isize);
                // SAFETY: One-shot 350 ms timer (killed on first fire in `WM_TIMER`) covers
                // post-sleep DWM composition re-initialization.
                let _ = unsafe {
                    SetTimer(
                        Some(hwnd),
                        TIMER_ID_DWM_REENFORCE,
                        DWM_REENFORCE_DELAY_MS,
                        None,
                    )
                };
            }
            if (is_power_status || is_resume) && ref_data != 0 {
                let ctx_ptr = ref_data as *const SubclassContext;
                // SAFETY: `ref_data` points to our live `SubclassContext` installed via
                // `SetWindowSubclass` and freed only after `RemoveWindowSubclass`.
                let cb = unsafe {
                    lock_unpoisoned(&(*ctx_ptr).controller.on_power_status_changed).clone()
                };
                if let Some(callback) = cb {
                    callback();
                }
            }
            result
        }
        WM_TIMER => {
            if wparam.0 == TIMER_ID_DWM_REENFORCE || wparam.0 == TIMER_ID_STARTUP_REENFORCE {
                // SAFETY: Immediately cancels the one-shot timer on its owning thread so it never
                // repeats (0% idle CPU).
                let _ = unsafe { KillTimer(Some(hwnd), wparam.0) };
                enforce_frameless_transparent_style(hwnd.0 as isize);
                return LRESULT(0);
            }
            // SAFETY: Forward unrelated timers to the next procedure in the subclass chain.
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        WM_DPICHANGED => {
            let new_dpi = u32::from((wparam.0 & 0xFFFF) as u16);
            if new_dpi > 0 && ref_data != 0 {
                let ctx_ptr = ref_data as *const SubclassContext;
                // SAFETY: `ref_data` is our live `SubclassContext` installed via `SetWindowSubclass`
                // and only freed after `RemoveWindowSubclass`.
                let ctx = unsafe { &*ctx_ptr };
                ctx.controller.shared_dpi.store(new_dpi, Ordering::Relaxed);

                let state = lock_unpoisoned(&ctx.controller.current_state).clone();
                let top_margin = ctx.controller.current_top_margin_px();
                let wide = ctx.controller.is_collapsed_wide();
                *lock_unpoisoned(&ctx.controller.active_hit_rect) =
                    ActiveHitRect::for_state_with_options(&state, new_dpi, top_margin, wide);

                debug!(dpi = new_dpi, "external overlay received WM_DPICHANGED");
                if let Err(err) = ctx.event_tx.try_send(IslandEvent::DpiChanged(new_dpi)) {
                    trace!(error = %err, "failed to forward DpiChanged from subclass");
                }
                let monitors = enumerate_monitors();
                if let Err(err) = ctx.event_tx.try_send(IslandEvent::MonitorsChanged(monitors)) {
                    trace!(error = %err, "failed to forward MonitorsChanged from WM_DPICHANGED");
                }
            }

            // SAFETY: Forward `WM_DPICHANGED` to winit/Slint FIRST so FemtoVG updates its internal
            // scale_factor before our deferred `WM_APP_REAPPLY_MONITOR` snaps final geometry.
            let result = unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) };

            if ref_data != 0 {
                let ctx_ptr = ref_data as *const SubclassContext;
                // SAFETY: `ref_data` remains live until `WM_NCDESTROY` / `detach`.
                let ctx = unsafe { &*ctx_ptr };
                let effective_dpi = if new_dpi > 0 {
                    new_dpi
                } else {
                    window_dpi(hwnd)
                };
                schedule_reapply_monitor(hwnd, effective_dpi, &ctx.controller.reapply_pending);
            }

            result
        }
        WM_APP_REAPPLY_MONITOR => {
            if ref_data == 0 {
                return LRESULT(0);
            }
            let ctx_ptr = ref_data as *const SubclassContext;
            // SAFETY: `ref_data` is our live `SubclassContext` installed via `SetWindowSubclass`
            // and only freed after `RemoveWindowSubclass`.
            let ctx = unsafe { &*ctx_ptr };
            ctx.controller.reapply_pending.store(false, Ordering::Release);

            let wparam_dpi = u32::try_from(wparam.0).unwrap_or(0);
            let state = lock_unpoisoned(&ctx.controller.current_state).clone();
            let stored_target = lock_unpoisoned(&ctx.controller.target_monitor).clone();

            let (rect, effective_dpi) = if let Some(stored) = stored_target {
                let refreshed = enumerate_monitors()
                    .into_iter()
                    .find(|mon| mon.device_name.eq_ignore_ascii_case(&stored.device_name));
                let resolved = if let Some(fresh) = refreshed {
                    *lock_unpoisoned(&ctx.controller.target_monitor) = Some(fresh.clone());
                    fresh
                } else {
                    stored
                };
                let dpi = resolved.effective_dpi();
                let rect = compute_monitor_canvas_rect(
                    &resolved,
                    EXTERNAL_CANVAS_LOGICAL_SIZE,
                    ctx.controller.options.top_margin_logical,
                );
                (rect, dpi)
            } else {
                let dpi = if wparam_dpi > 0 {
                    wparam_dpi
                } else {
                    window_dpi(hwnd)
                };
                let Ok(bounds) =
                    window_monitor_bounds(hwnd, ctx.controller.options.use_full_monitor_top)
                else {
                    return LRESULT(0);
                };
                let rect = compute_top_center_rect(
                    bounds,
                    EXTERNAL_CANVAS_LOGICAL_SIZE,
                    dpi,
                    ctx.controller.options.top_margin_logical,
                );
                (rect, dpi)
            };

            ctx.controller
                .shared_dpi
                .store(effective_dpi, Ordering::Relaxed);
            let top_margin = ctx.controller.current_top_margin_px();
            let wide = ctx.controller.is_collapsed_wide();
            *lock_unpoisoned(&ctx.controller.active_hit_rect) =
                ActiveHitRect::for_state_with_options(&state, effective_dpi, top_margin, wide);

            let mut current_rc = RECT::default();
            // SAFETY: `GetWindowRect` queries the current outer screen rectangle of valid `hwnd`.
            let rect_differs = unsafe { GetWindowRect(hwnd, &mut current_rc) }.is_err()
                || (current_rc.left, current_rc.top, current_rc.right, current_rc.bottom)
                    != (rect.left, rect.top, rect.right, rect.bottom);

            if rect_differs {
                // SAFETY: Re-anchors the fixed 500x230 canvas to the target monitor's exact DPI
                // and coordinates with explicit `HWND_TOPMOST` after `winit` has processed
                // `WM_DPICHANGED`, without stealing focus.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        rect.left,
                        rect.top,
                        rect.width(),
                        rect.height(),
                        SWP_NOACTIVATE,
                    )
                };
            } else if !state.is_hidden() {
                // SAFETY: Reinforces `HWND_TOPMOST` Z-order even when geometry matches, without
                // moving, resizing, or stealing focus.
                let _ = unsafe {
                    SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                    )
                };
            }

            // SAFETY: Triggers immediate repaint of valid `hwnd` after DPI/geometry alignment.
            let _ = unsafe {
                RedrawWindow(
                    Some(hwnd),
                    None,
                    None,
                    RDW_INVALIDATE | RDW_UPDATENOW | RDW_ALLCHILDREN | RDW_FRAME,
                )
            };

            debug!(
                dpi = effective_dpi,
                left = rect.left,
                top = rect.top,
                width = rect.width(),
                height = rect.height(),
                rect_differs,
                "re-applied target monitor bounds via WM_APP_REAPPLY_MONITOR"
            );
            LRESULT(0)
        }
        WM_NCDESTROY => {
            // SAFETY: Cancels any pending one-shot DWM/startup reinforcement timers during teardown.
            unsafe {
                let _ = KillTimer(Some(hwnd), TIMER_ID_DWM_REENFORCE);
                let _ = KillTimer(Some(hwnd), TIMER_ID_STARTUP_REENFORCE);
            }
            if ref_data != 0 {
                let ctx_ptr = ref_data as *mut SubclassContext;
                // SAFETY: `ref_data` points to `SubclassContext`; atomically claim ownership via
                // `owner_slot` so neither `WM_NCDESTROY` nor `AttachedOverlayGuard::drop` double-frees.
                let owner_slot = unsafe { Arc::clone(&(*ctx_ptr).owner_slot) };
                let claimed = owner_slot.swap(ptr::null_mut(), Ordering::AcqRel);
                // SAFETY: Detaches subclass during final non-client destruction.
                let _ = unsafe {
                    RemoveWindowSubclass(hwnd, Some(external_subclass_proc), uid_subclass)
                };
                if !claimed.is_null() {
                    // SAFETY: `claimed` was allocated via `Box::into_raw` and uniquely claimed.
                    unsafe {
                        drop(Box::from_raw(claimed));
                    }
                }
            }
            // SAFETY: Forward final destruction to next procedure in subclass chain.
            unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) }
        }
        // SAFETY: Forward all other messages to next procedure in subclass chain.
        _ => unsafe { DefSubclassProc(hwnd, msg, wparam, lparam) },
    }
}

/// RAII wrapper around the 60 Hz `GetCursorPos` hover polling thread sized for the UI overlay.
pub struct HoverWatcher {
    shutdown: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl HoverWatcher {
    /// Starts the 60 Hz hover watcher using the default [`HoverPollerConfig`] and UI dimensions.
    pub fn start(
        event_tx: mpsc::Sender<IslandEvent>,
        state_rx: watch::Receiver<IslandState>,
        shared_dpi: Arc<AtomicU32>,
    ) -> Result<Self, Win32Error> {
        Self::start_with_config(
            event_tx,
            state_rx,
            shared_dpi,
            HoverPollerConfig::default(),
        )
    }

    /// Starts the 60 Hz hover watcher with explicit `config` (`use_full_monitor_top`,
    /// `hover_delay_ms`, `top_margin_logical`).
    pub fn start_with_config(
        event_tx: mpsc::Sender<IslandEvent>,
        state_rx: watch::Receiver<IslandState>,
        shared_dpi: Arc<AtomicU32>,
        config: HoverPollerConfig,
    ) -> Result<Self, Win32Error> {
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = spawn_hover_poller_with_config(
            event_tx,
            state_rx,
            shared_dpi,
            config,
            Arc::clone(&shutdown),
            external_overlay_logical_size,
        )?;
        Ok(Self {
            shutdown,
            handle: Some(handle),
        })
    }

    /// Starts the 60 Hz hover watcher with cross-process hit-test transition notifications
    /// driven by `controller`'s shared [`ActiveHitRect`] and OLE drag-in detection.
    ///
    /// `on_hittest_changed` is invoked ONLY when `hittest_enabled` transitions (`false <-> true`),
    /// never on every 60 Hz poll tick.
    pub fn start_with_hittest<F>(
        event_tx: mpsc::Sender<IslandEvent>,
        state_rx: watch::Receiver<IslandState>,
        controller: ExternalOverlayController,
        config: HoverPollerConfig,
        on_hittest_changed: F,
    ) -> Result<Self, Win32Error>
    where
        F: Fn(bool) + Send + 'static,
    {
        let shutdown = Arc::new(AtomicBool::new(false));
        let handle = spawn_hover_poller_with_hittest(
            event_tx,
            state_rx,
            controller.shared_dpi(),
            controller.hit_rect_arc(),
            controller.target_monitor_arc(),
            controller.top_margin_px_arc(),
            controller.collapsed_wide_arc(),
            config,
            Arc::clone(&shutdown),
            external_overlay_logical_size,
            on_hittest_changed,
        )?;
        Ok(Self {
            shutdown,
            handle: Some(handle),
        })
    }

    /// Signals shutdown and joins the background hover thread.
    pub fn stop(mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            if let Err(err) = handle.join() {
                warn!(?err, "hover watcher thread panicked during shutdown");
            }
        }
    }
}

impl Drop for HoverWatcher {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

/// RAII wrapper around the Win32 exclusive/borderless fullscreen & zero-polling active-monitor thread.
pub struct FullscreenWatcher {
    shutdown: Arc<AtomicBool>,
    thread_id: Arc<AtomicU32>,
    custom_games: Arc<RwLock<Vec<String>>>,
    handle: Option<JoinHandle<()>>,
}

impl FullscreenWatcher {
    /// Starts monitoring fullscreen applications while ignoring `overlay_hwnd` and
    /// classifying games using built-in heuristics plus `custom_games`.
    pub fn start(
        overlay_hwnd: isize,
        event_tx: mpsc::Sender<IslandEvent>,
        custom_games: Vec<String>,
    ) -> Result<Self, Win32Error> {
        let shutdown = Arc::new(AtomicBool::new(false));
        let thread_id = Arc::new(AtomicU32::new(0));
        let shared_games = Arc::new(RwLock::new(custom_games));
        let handle = spawn_fullscreen_monitor_with_tid(
            overlay_hwnd,
            event_tx,
            Arc::clone(&shared_games),
            Arc::clone(&shutdown),
            Arc::clone(&thread_id),
        )?;
        Ok(Self {
            shutdown,
            thread_id,
            custom_games: shared_games,
            handle: Some(handle),
        })
    }

    /// Replaces the custom game executable list live without restarting the watcher.
    pub fn update_game_processes(&self, games: Vec<String>) {
        match self.custom_games.write() {
            Ok(mut guard) => *guard = games,
            Err(poisoned) => *poisoned.into_inner() = games,
        }
        debug!("updated FullscreenWatcher custom game_processes live");
    }

    /// Signals shutdown, posts `WM_QUIT` to wake the message loop immediately, and joins the thread.
    pub fn stop(mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        post_quit_to_monitor_thread(self.thread_id.load(Ordering::Acquire));
        if let Some(handle) = self.handle.take() {
            if let Err(err) = handle.join() {
                warn!(?err, "fullscreen watcher thread panicked during shutdown");
            }
        }
    }
}

impl Drop for FullscreenWatcher {
    fn drop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        post_quit_to_monitor_thread(self.thread_id.load(Ordering::Acquire));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use veil_core::{ActiveTab, PillKind};

    use super::*;

    #[test]
    fn external_overlay_sizes_match_phase4b_spec() {
        assert_eq!(
            external_overlay_logical_size(&IslandState::Hidden),
            LogicalSize::new(0, 0)
        );
        assert_eq!(
            external_overlay_logical_size(&IslandState::Collapsed),
            LogicalSize::new(126, 32)
        );
        assert_eq!(
            external_overlay_logical_size_with_collapsed(&IslandState::Collapsed, true),
            LogicalSize::new(164, 32)
        );
        assert_eq!(
            external_overlay_logical_size(&IslandState::Pill(PillKind::Media)),
            LogicalSize::new(196, 36)
        );
        assert_eq!(
            external_overlay_logical_size(&IslandState::DropZone),
            LogicalSize::new(340, 110)
        );
        assert_eq!(
            external_overlay_logical_size(&IslandState::Expanded(ActiveTab::Media)),
            LogicalSize::new(440, 195)
        );
        assert_eq!(
            external_overlay_logical_size(&IslandState::GameStrip),
            LogicalSize::new(480, 26)
        );
    }

    #[test]
    fn active_hit_rect_centers_inside_500x230_canvas_and_excludes_margins() {
        let collapsed = ActiveHitRect::for_state(&IslandState::Collapsed, 96);
        assert!(collapsed.visible);
        // (500 - 126) / 2 = 187 .. 313, top 3 .. 35 (3px visual shell offset)
        assert_eq!(collapsed.left, 187);
        assert_eq!(collapsed.right, 313);
        assert_eq!(collapsed.top, 3);
        assert_eq!(collapsed.bottom, 35);
        assert!(collapsed.contains_client_point(250, 19));
        assert!(!collapsed.contains_client_point(250, 1));
        assert!(!collapsed.contains_client_point(10, 19));
        assert!(!collapsed.contains_client_point(440, 19));
        assert!(!collapsed.contains_client_point(250, 80));

        let expanded = ActiveHitRect::for_state(&IslandState::Expanded(ActiveTab::Media), 96);
        assert!(expanded.visible);
        // (500 - 440) / 2 = 30 .. 470, top 3 .. 198
        assert_eq!(expanded.left, 30);
        assert_eq!(expanded.right, 470);
        assert_eq!(expanded.top, 3);
        assert_eq!(expanded.bottom, 198);
        assert!(expanded.contains_client_point(250, 100));
        // Transparent margin outside horizontal edge and outside rounded corner arc:
        assert!(!expanded.contains_client_point(5, 100));
        assert!(!expanded.contains_client_point(30, 3));
        assert!(!expanded.contains_client_point(250, 205));

        let pill = ActiveHitRect::for_state(&IslandState::Pill(PillKind::Media), 96);
        // (500 - 196) / 2 = 152 .. 348, top 3 .. 39
        assert_eq!((pill.left, pill.right, pill.top, pill.bottom), (152, 348, 3, 39));
        assert!(pill.contains_client_point(250, 20));
        assert!(!pill.contains_client_point(100, 20));

        let drop_zone = ActiveHitRect::for_state(&IslandState::DropZone, 96);
        assert_eq!(
            (drop_zone.left, drop_zone.right, drop_zone.top, drop_zone.bottom),
            (80, 420, 3, 113)
        );
        assert!(drop_zone.contains_client_point(250, 55));

        let strip = ActiveHitRect::for_state(&IslandState::GameStrip, 96);
        assert_eq!((strip.left, strip.right, strip.top, strip.bottom), (10, 490, 3, 29));
        assert_eq!(strip.corner_radius, 10);
        assert!(strip.contains_client_point(250, 16));

        let hidden = ActiveHitRect::for_state(&IslandState::Hidden, 96);
        assert!(!hidden.visible);
        assert!(!hidden.contains_client_point(250, 16));
    }

    #[test]
    fn active_hit_rect_scales_at_150_percent_dpi() {
        let expanded_150 = ActiveHitRect::for_state(&IslandState::Expanded(ActiveTab::Shelf), 144);
        // At 144 DPI: 500 -> 750, 440 -> 660, 195 -> 293, offset 3 -> 5; left = (750 - 660)/2 = 45
        assert_eq!(expanded_150.left, 45);
        assert_eq!(expanded_150.right, 705);
        assert_eq!(expanded_150.top, 5);
        assert_eq!(expanded_150.bottom, 298);
        assert!(expanded_150.contains_client_point(375, 150));
        assert!(!expanded_150.contains_client_point(5, 150));
    }

    #[test]
    fn controller_set_top_margin_px_updates_hit_rect_live_and_clamps() {
        let controller = ExternalOverlayController::new(ExternalOverlayOptions::default());
        controller.apply_state(&IslandState::Expanded(ActiveTab::Media));
        assert_eq!(controller.current_top_margin_px(), 3);
        let initial = controller.current_hit_rect();
        assert_eq!((initial.top, initial.bottom), (3, 198));

        controller.set_top_margin_px(12);
        assert_eq!(controller.current_top_margin_px(), 12);
        let shifted = controller.current_hit_rect();
        assert_eq!((shifted.top, shifted.bottom), (12, 207));

        controller.set_top_margin_px(0);
        assert_eq!(controller.current_top_margin_px(), 0);
        let flush = controller.current_hit_rect();
        assert_eq!((flush.top, flush.bottom), (0, 195));

        // Values above 16px clamp cleanly to 16px.
        controller.set_top_margin_px(99);
        assert_eq!(controller.current_top_margin_px(), 16);
        let clamped = controller.current_hit_rect();
        assert_eq!((clamped.top, clamped.bottom), (16, 211));
    }

    #[test]
    fn controller_set_collapsed_wide_toggles_126_and_164_px_hit_rect() {
        let controller = ExternalOverlayController::new(ExternalOverlayOptions::default());
        controller.apply_state(&IslandState::Collapsed);
        assert!(!controller.is_collapsed_wide());
        let narrow = controller.current_hit_rect();
        // (500 - 126) / 2 = 187 .. 313
        assert_eq!((narrow.left, narrow.right), (187, 313));

        controller.set_collapsed_wide(true);
        assert!(controller.is_collapsed_wide());
        let wide = controller.current_hit_rect();
        // (500 - 164) / 2 = 168 .. 332
        assert_eq!((wide.left, wide.right), (168, 332));

        controller.set_collapsed_wide(false);
        assert!(!controller.is_collapsed_wide());
        let restored = controller.current_hit_rect();
        assert_eq!((restored.left, restored.right), (187, 313));
    }

    #[test]
    fn client_point_hit_test_passes_through_transparent_canvas_in_collapsed_and_expanded() {
        let collapsed = IslandState::Collapsed;
        let collapsed_rect = ActiveHitRect::for_state_with_options(&collapsed, DEFAULT_DPI, 3, true);
        // Wide collapsed pill: client x in 168..332, y in 3..35 inside 500x230 fixed canvas.
        assert!(is_client_point_interactive(&collapsed, collapsed_rect, 250, 18));
        // Transparent areas left, right, and below the collapsed pill MUST return false (HTTRANSPARENT).
        assert!(!is_client_point_interactive(&collapsed, collapsed_rect, 40, 18));
        assert!(!is_client_point_interactive(&collapsed, collapsed_rect, 460, 18));
        assert!(!is_client_point_interactive(&collapsed, collapsed_rect, 250, 120));
        assert!(!is_client_point_interactive(&collapsed, collapsed_rect, 250, 210));

        let expanded = IslandState::Expanded(ActiveTab::Media);
        let expanded_rect = ActiveHitRect::for_state_with_options(&expanded, DEFAULT_DPI, 3, true);
        // Expanded panel (440x195): client x in 30..470, y in 3..198.
        assert!(is_client_point_interactive(&expanded, expanded_rect, 250, 100));
        // Transparent outer bands around the expanded panel MUST return false (HTTRANSPARENT).
        assert!(!is_client_point_interactive(&expanded, expanded_rect, 10, 100));
        assert!(!is_client_point_interactive(&expanded, expanded_rect, 490, 100));
        assert!(!is_client_point_interactive(&expanded, expanded_rect, 250, 215));

        // GameStrip and Hidden MUST always pass clicks through regardless of coordinates.
        assert!(!is_client_point_interactive(
            &IslandState::GameStrip,
            ActiveHitRect::for_state(&IslandState::GameStrip, DEFAULT_DPI),
            250,
            14,
        ));
        assert!(!is_client_point_interactive(
            &IslandState::Hidden,
            ActiveHitRect::for_state(&IslandState::Hidden, DEFAULT_DPI),
            250,
            14,
        ));
    }
}
