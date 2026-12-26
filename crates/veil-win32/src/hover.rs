use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use veil_core::{IslandEvent, IslandState, LogicalSize, MonitorInfo, PillKind};
use tokio::sync::{mpsc, watch};
use tracing::{debug, trace, warn};
use windows::Win32::Foundation::POINT;
use windows::Win32::System::Threading::{
    GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

use crate::dpi::primary_monitor_bounds;
use crate::error::Win32Error;
use crate::external::{ActiveHitRect, EXTERNAL_CANVAS_LOGICAL_SIZE};
use crate::geometry::{
    compute_hover_trigger_rect_with_sizer, compute_top_center_rect, monitor_info_bounds,
    scale_logical, ScreenRect, COLLAPSED_WIDTH_WIDE_LOGICAL, DEFAULT_TOP_MARGIN_LOGICAL,
    ISLAND_TOP_OFFSET_LOGICAL,
};

/// 60 Hz polling cadence (~16.67 ms per tick). No `WH_MOUSE_LL` hook is ever installed.
const HOVER_POLL_INTERVAL: Duration = Duration::from_micros(16_667);

/// Extra logical-pixel safety margin around [`ActiveHitRect`] when toggling cross-process
/// cursor hit-testing so fast pointer entry never misses the first click.
const HITTEST_SAFETY_MARGIN_LOGICAL: u32 = 4;

/// Extra logical-pixel approach margin around the top-center trigger band when the left
/// mouse button is held down (OLE file drag-in) so `IDropTarget::DragEnter` fires seamlessly.
const DRAG_APPROACH_MARGIN_LOGICAL: u32 = 16;

/// Configuration options for the 60 Hz cursor hover poller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HoverPollerConfig {
    /// Logical vertical offset below the top edge of the monitor/work-area.
    pub top_margin_logical: u32,
    /// Anchor trigger region relative to `rcMonitor` (`true`) or `rcWork` (`false`).
    pub use_full_monitor_top: bool,
    /// Continuous dwell time (in milliseconds) before `HoverEnter` fires.
    pub hover_delay_ms: u64,
}

impl Default for HoverPollerConfig {
    fn default() -> Self {
        Self {
            top_margin_logical: DEFAULT_TOP_MARGIN_LOGICAL,
            use_full_monitor_top: true,
            hover_delay_ms: 80,
        }
    }
}

/// Evaluates whether the fixed `460x230` transparent overlay should currently accept
/// pointer/OLE hit-testing (`true`) or pass all clicks through cross-process (`false`).
pub fn should_enable_cursor_hittest(
    cursor: (i32, i32),
    canvas_rect: ScreenRect,
    hit_rect: ActiveHitRect,
    state: &IslandState,
    dpi: u32,
    drag_approach: Option<ScreenRect>,
) -> bool {
    if state.is_hidden() || matches!(state, IslandState::GameStrip) {
        return false;
    }

    if matches!(state, IslandState::DropZone) {
        return true;
    }

    let client_x = cursor.0 - canvas_rect.left;
    let client_y = cursor.1 - canvas_rect.top;
    let margin_px = scale_logical(HITTEST_SAFETY_MARGIN_LOGICAL, dpi);
    if hit_rect.contains_client_point_with_margin(client_x, client_y, margin_px) {
        return true;
    }

    drag_approach.is_some_and(|band| band.contains(cursor.0, cursor.1))
}

fn inflate_drag_approach_band(trigger: ScreenRect, monitor_top: i32, dpi: u32) -> ScreenRect {
    let pad = scale_logical(DRAG_APPROACH_MARGIN_LOGICAL, dpi);
    ScreenRect::new(
        trigger.left.saturating_sub(pad),
        monitor_top,
        trigger.right.saturating_add(pad),
        trigger.bottom.saturating_add(pad),
    )
}

fn is_left_mouse_button_down() -> bool {
    // SAFETY: `GetAsyncKeyState` is a thread-safe read-only query of the current button state
    // for `VK_LBUTTON`; high bit (`< 0` in signed `i16`) indicates the button is currently down.
    unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0 }
}

/// Spawns a dedicated low-priority thread that polls `GetCursorPos` at 60 Hz to detect
/// cursor entry and exit for the top-center island trigger region.
pub fn spawn_hover_poller(
    event_tx: mpsc::Sender<IslandEvent>,
    state_rx: watch::Receiver<IslandState>,
    shared_dpi: Arc<AtomicU32>,
    top_margin_logical: u32,
    shutdown: Arc<AtomicBool>,
) -> Result<JoinHandle<()>, Win32Error> {
    spawn_hover_poller_with_config(
        event_tx,
        state_rx,
        shared_dpi,
        HoverPollerConfig {
            top_margin_logical,
            use_full_monitor_top: false,
            hover_delay_ms: 0,
        },
        shutdown,
        IslandState::logical_size,
    )
}

/// Spawns the 60 Hz hover poller using a custom logical-dimension mapper per [`IslandState`].
pub fn spawn_hover_poller_with_sizer(
    event_tx: mpsc::Sender<IslandEvent>,
    state_rx: watch::Receiver<IslandState>,
    shared_dpi: Arc<AtomicU32>,
    top_margin_logical: u32,
    shutdown: Arc<AtomicBool>,
    size_for_state: fn(&IslandState) -> LogicalSize,
) -> Result<JoinHandle<()>, Win32Error> {
    spawn_hover_poller_with_config(
        event_tx,
        state_rx,
        shared_dpi,
        HoverPollerConfig {
            top_margin_logical,
            ..HoverPollerConfig::default()
        },
        shutdown,
        size_for_state,
    )
}

/// Spawns the 60 Hz hover poller with explicit [`HoverPollerConfig`] and sizer function.
pub fn spawn_hover_poller_with_config(
    event_tx: mpsc::Sender<IslandEvent>,
    state_rx: watch::Receiver<IslandState>,
    shared_dpi: Arc<AtomicU32>,
    config: HoverPollerConfig,
    shutdown: Arc<AtomicBool>,
    size_for_state: fn(&IslandState) -> LogicalSize,
) -> Result<JoinHandle<()>, Win32Error> {
    spawn_poller_internal(
        HoverPollerParams {
            event_tx,
            state_rx,
            shared_dpi,
            shared_target_monitor: None,
            shared_top_margin_px: None,
            shared_collapsed_wide: None,
            config,
            shutdown,
            size_for_state,
        },
        None,
    )
}

/// Spawns the 60 Hz hover poller together with cross-process hit-test transition tracking
/// against `shared_hit_rect` and OLE drag-in detection via `GetAsyncKeyState(VK_LBUTTON)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn_hover_poller_with_hittest<F>(
    event_tx: mpsc::Sender<IslandEvent>,
    state_rx: watch::Receiver<IslandState>,
    shared_dpi: Arc<AtomicU32>,
    shared_hit_rect: Arc<Mutex<ActiveHitRect>>,
    shared_target_monitor: Arc<Mutex<Option<MonitorInfo>>>,
    shared_top_margin_px: Arc<AtomicU32>,
    shared_collapsed_wide: Arc<AtomicBool>,
    config: HoverPollerConfig,
    shutdown: Arc<AtomicBool>,
    size_for_state: fn(&IslandState) -> LogicalSize,
    on_hittest_changed: F,
) -> Result<JoinHandle<()>, Win32Error>
where
    F: Fn(bool) + Send + 'static,
{
    spawn_poller_internal(
        HoverPollerParams {
            event_tx,
            state_rx,
            shared_dpi,
            shared_target_monitor: Some(shared_target_monitor),
            shared_top_margin_px: Some(shared_top_margin_px),
            shared_collapsed_wide: Some(shared_collapsed_wide),
            config,
            shutdown,
            size_for_state,
        },
        Some(HitTestTracker {
            shared_hit_rect,
            on_hittest_changed: Box::new(on_hittest_changed),
            last_enabled: false,
            was_hidden: false,
        }),
    )
}

struct HoverPollerParams {
    event_tx: mpsc::Sender<IslandEvent>,
    state_rx: watch::Receiver<IslandState>,
    shared_dpi: Arc<AtomicU32>,
    shared_target_monitor: Option<Arc<Mutex<Option<MonitorInfo>>>>,
    shared_top_margin_px: Option<Arc<AtomicU32>>,
    shared_collapsed_wide: Option<Arc<AtomicBool>>,
    config: HoverPollerConfig,
    shutdown: Arc<AtomicBool>,
    size_for_state: fn(&IslandState) -> LogicalSize,
}

struct HitTestTracker {
    shared_hit_rect: Arc<Mutex<ActiveHitRect>>,
    on_hittest_changed: Box<dyn Fn(bool) + Send + 'static>,
    last_enabled: bool,
    was_hidden: bool,
}

impl HitTestTracker {
    fn snapshot_hit_rect(&self) -> ActiveHitRect {
        match self.shared_hit_rect.lock() {
            Ok(guard) => *guard,
            Err(poisoned) => *poisoned.into_inner(),
        }
    }

    fn sync(&mut self, desired: bool) {
        if self.was_hidden || desired != self.last_enabled {
            self.was_hidden = false;
            self.last_enabled = desired;
            trace!(hittest_enabled = desired, "cursor hit-test transition");
            (self.on_hittest_changed)(desired);
        }
    }
}

fn spawn_poller_internal(
    params: HoverPollerParams,
    mut hittest: Option<HitTestTracker>,
) -> Result<JoinHandle<()>, Win32Error> {
    let HoverPollerParams {
        event_tx,
        state_rx,
        shared_dpi,
        shared_target_monitor,
        shared_top_margin_px,
        shared_collapsed_wide,
        config,
        shutdown,
        size_for_state,
    } = params;

    thread::Builder::new()
        .name("island-hover-60hz".to_owned())
        .spawn(move || {
            // SAFETY: `GetCurrentThread` returns a valid pseudo-handle for the current thread.
            if let Err(err) =
                unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) }
            {
                warn!(error = %err, "failed to lower 60 Hz hover thread priority");
            }

            let mut was_hovered = false;
            let mut hover_entered_at: Option<Instant> = None;
            let enter_delay = Duration::from_millis(config.hover_delay_ms);
            debug!(
                use_full_monitor_top = config.use_full_monitor_top,
                hover_delay_ms = config.hover_delay_ms,
                hittest_tracking = hittest.is_some(),
                "60 Hz hover polling thread started"
            );

            while !shutdown.load(Ordering::Relaxed) {
                let current_state = state_rx.borrow().clone();
                if current_state.is_hidden() {
                    was_hovered = false;
                    hover_entered_at = None;
                    if let Some(tracker) = hittest.as_mut() {
                        tracker.was_hidden = true;
                    }
                    thread::sleep(HOVER_POLL_INTERVAL);
                    continue;
                }

                if matches!(current_state, IslandState::GameStrip) {
                    was_hovered = false;
                    hover_entered_at = None;
                    if let Some(tracker) = hittest.as_mut() {
                        tracker.sync(false);
                    }
                    thread::sleep(HOVER_POLL_INTERVAL);
                    continue;
                }

                if matches!(current_state, IslandState::DropZone) {
                    if let Some(tracker) = hittest.as_mut() {
                        tracker.sync(true);
                    }
                    thread::sleep(HOVER_POLL_INTERVAL);
                    continue;
                }

                let mut cursor = POINT::default();
                // SAFETY: `cursor` is a valid mutable `POINT` for the synchronous `GetCursorPos` call.
                let cursor_ok = unsafe { GetCursorPos(&mut cursor) }.is_ok();
                if cursor_ok {
                    let resolved_monitor = shared_target_monitor.as_ref().and_then(|lock| {
                        match lock.lock() {
                            Ok(guard) => guard.clone(),
                            Err(poisoned) => poisoned.into_inner().clone(),
                        }
                    });
                    let bounds_and_dpi = match resolved_monitor {
                        Some(target) => Ok((monitor_info_bounds(&target), target.effective_dpi())),
                        None => primary_monitor_bounds(config.use_full_monitor_top)
                            .map(|b| (b, shared_dpi.load(Ordering::Relaxed))),
                    };

                    match bounds_and_dpi {
                        Ok((monitor_bounds, dpi)) => {
                            let shell_top_offset = shared_top_margin_px
                                .as_ref()
                                .map_or(ISLAND_TOP_OFFSET_LOGICAL, |atomic| {
                                    atomic.load(Ordering::Acquire)
                                });
                            let collapsed_wide = shared_collapsed_wide
                                .as_ref()
                                .is_some_and(|flag| flag.load(Ordering::Acquire));
                            let trigger = compute_hover_trigger_rect_with_sizer(
                                monitor_bounds,
                                &current_state,
                                dpi,
                                config.top_margin_logical.saturating_add(shell_top_offset),
                                |state| {
                                    if collapsed_wide && matches!(state, IslandState::Collapsed) {
                                        LogicalSize::new(COLLAPSED_WIDTH_WIDE_LOGICAL, 32)
                                    } else {
                                        size_for_state(state)
                                    }
                                },
                            );

                            if let Some(tracker) = hittest.as_mut() {
                                let canvas_rect = compute_top_center_rect(
                                    monitor_bounds,
                                    EXTERNAL_CANVAS_LOGICAL_SIZE,
                                    dpi,
                                    config.top_margin_logical,
                                );
                                let hit_rect = tracker.snapshot_hit_rect();
                                let drag_approach =
                                    if !current_state.is_expanded() && is_left_mouse_button_down() {
                                        Some(inflate_drag_approach_band(
                                            trigger,
                                            monitor_bounds.top,
                                            dpi,
                                        ))
                                    } else {
                                        None
                                    };
                                let desired = should_enable_cursor_hittest(
                                    (cursor.x, cursor.y),
                                    canvas_rect,
                                    hit_rect,
                                    &current_state,
                                    dpi,
                                    drag_approach,
                                );
                                tracker.sync(desired);
                            }

                            // While showing the active Voice Pill or medium split Assistant Answer
                            // card, keep cursor hit-testing synchronized so Slint receives
                            // `has-hover` (pausing auto-close) and left/right click-to-cancel,
                            // without forcibly expanding into the full 440x195 tab view on hover.
                            if matches!(
                                current_state,
                                IslandState::Pill(PillKind::Voice | PillKind::AssistantAnswer)
                            ) {
                                was_hovered = false;
                                hover_entered_at = None;
                                thread::sleep(HOVER_POLL_INTERVAL);
                                continue;
                            }

                            let is_inside = trigger.contains(cursor.x, cursor.y);

                            if is_inside {
                                if !was_hovered {
                                    if current_state.is_expanded() {
                                        was_hovered = true;
                                        hover_entered_at = None;
                                    } else {
                                        let now = Instant::now();
                                        let entered_at = *hover_entered_at.get_or_insert(now);
                                        if now.duration_since(entered_at) >= enter_delay {
                                            was_hovered = true;
                                            trace!(
                                                x = cursor.x,
                                                y = cursor.y,
                                                "hover enter threshold reached"
                                            );
                                            if let Err(err) =
                                                event_tx.try_send(IslandEvent::HoverEnter)
                                            {
                                                warn!(error = %err, "failed to send HoverEnter event");
                                            }
                                        }
                                    }
                                }
                            } else {
                                hover_entered_at = None;
                                if was_hovered {
                                    was_hovered = false;
                                    trace!(x = cursor.x, y = cursor.y, "hover leave");
                                    if let Err(err) = event_tx.try_send(IslandEvent::HoverLeave) {
                                        warn!(error = %err, "failed to send HoverLeave event");
                                    }
                                }
                            }
                        }
                        Err(err) => {
                            trace!(error = %err, "unable to query primary monitor bounds");
                        }
                    }
                }

                thread::sleep(HOVER_POLL_INTERVAL);
            }

            debug!("60 Hz hover polling thread stopped");
        })
        .map_err(|source| Win32Error::ThreadSpawn {
            name: "island-hover-60hz",
            source,
        })
}

#[cfg(test)]
mod tests {
    use veil_core::ActiveTab;

    use super::*;
    use crate::external::external_overlay_logical_size;

    #[test]
    fn cursor_hittest_passes_through_empty_canvas_and_enables_for_active_rect_and_drag_in() {
        let monitor = ScreenRect::new(0, 0, 1920, 1080);
        let dpi = 96;
        let canvas = compute_top_center_rect(
            monitor,
            EXTERNAL_CANVAS_LOGICAL_SIZE,
            dpi,
            DEFAULT_TOP_MARGIN_LOGICAL,
        );
        // Canvas is x = 710..1210, y = 0..230.
        // Standard Collapsed pill (126x32) at 3px visual top offset inside canvas is client x = 187..313, y = 3..35
        // -> screen x = 897..1023, y = 3..35.
        let collapsed_hit = ActiveHitRect::for_state(&IslandState::Collapsed, dpi);
        let collapsed_trigger = compute_hover_trigger_rect_with_sizer(
            monitor,
            &IslandState::Collapsed,
            dpi,
            DEFAULT_TOP_MARGIN_LOGICAL.saturating_add(ISLAND_TOP_OFFSET_LOGICAL),
            external_overlay_logical_size,
        );
        let approach = inflate_drag_approach_band(collapsed_trigger, monitor.top, dpi);

        // Empty transparent space in the 500x230 canvas MUST pass clicks through (false).
        assert!(!should_enable_cursor_hittest(
            (760, 120),
            canvas,
            collapsed_hit,
            &IslandState::Collapsed,
            dpi,
            None,
        ));

        // Inside the collapsed pill (and within 4px safety margin) enables hit-testing.
        assert!(should_enable_cursor_hittest(
            (960, 20),
            canvas,
            collapsed_hit,
            &IslandState::Collapsed,
            dpi,
            None,
        ));
        assert!(should_enable_cursor_hittest(
            (895, 20),
            canvas,
            collapsed_hit,
            &IslandState::Collapsed,
            dpi,
            None,
        ));

        // Just outside the 4px margin: click-through when mouse button is up, but enabled during OLE drag-in.
        assert!(!should_enable_cursor_hittest(
            (882, 20),
            canvas,
            collapsed_hit,
            &IslandState::Collapsed,
            dpi,
            None,
        ));
        assert!(should_enable_cursor_hittest(
            (882, 20),
            canvas,
            collapsed_hit,
            &IslandState::Collapsed,
            dpi,
            Some(approach),
        ));

        // Wide Collapsed pill (164x32 for ClockAndWeather) extends screen bounds to x = 878..1042.
        let wide_collapsed_hit = ActiveHitRect::for_state_with_options(
            &IslandState::Collapsed,
            dpi,
            3,
            true,
        );
        assert!(should_enable_cursor_hittest(
            (882, 20),
            canvas,
            wide_collapsed_hit,
            &IslandState::Collapsed,
            dpi,
            None,
        ));

        // DropZone always keeps hit-testing enabled so OLE DragOver/Drop never disconnects.
        assert!(should_enable_cursor_hittest(
            (760, 120),
            canvas,
            ActiveHitRect::for_state(&IslandState::DropZone, dpi),
            &IslandState::DropZone,
            dpi,
            None,
        ));

        // Expanded card (440x210): active inside, click-through in outer bottom transparent band.
        let expanded_state = IslandState::Expanded(ActiveTab::Media);
        let expanded_hit = ActiveHitRect::for_state(&expanded_state, dpi);
        assert!(should_enable_cursor_hittest(
            (960, 120),
            canvas,
            expanded_hit,
            &expanded_state,
            dpi,
            None,
        ));
        assert!(!should_enable_cursor_hittest(
            (960, 232),
            canvas,
            expanded_hit,
            &expanded_state,
            dpi,
            None,
        ));

        // GameStrip ALWAYS stays click-through so fullscreen games never lose top-edge clicks.
        assert!(!should_enable_cursor_hittest(
            (960, 20),
            canvas,
            ActiveHitRect::for_state(&IslandState::GameStrip, dpi),
            &IslandState::GameStrip,
            dpi,
            Some(approach),
        ));

        // Hidden never enables hit-testing.
        assert!(!should_enable_cursor_hittest(
            (960, 20),
            canvas,
            ActiveHitRect::for_state(&IslandState::Hidden, dpi),
            &IslandState::Hidden,
            dpi,
            Some(approach),
        ));
    }
}
