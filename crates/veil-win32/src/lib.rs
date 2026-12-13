//! Win32 overlay windowing, DPI scaling, 60 Hz cursor hover polling, and
//! fullscreen detection for Dynamic Island for Windows.
//!
//! All `unsafe` Win32 FFI calls are encapsulated inside this crate with explicit
//! `// SAFETY:` invariants. Global input hooks (`WH_MOUSE_LL`, `WH_KEYBOARD_LL`)
//! are strictly prohibited.

pub mod autostart;
pub mod clipboard;
pub mod dpi;
pub mod error;
pub mod external;
pub mod fps;
pub mod fullscreen;
pub mod geometry;
pub mod gpu_reset;
pub mod hotkey;
pub mod hover;
pub mod input;
pub mod launcher;
pub mod liquid_backdrop;
pub mod monitor;
pub mod notify;
pub mod power;
pub mod single_instance;
pub mod sys_stats;
pub mod window_drag;

pub use autostart::{is_autostart_enabled, set_autostart};
pub use clipboard::{read_clipboard_files, set_clipboard_dib_bgra, set_clipboard_files};
pub use error::Win32Error;
pub use external::{
    apply_external_overlay_state, apply_external_overlay_target_monitor, attach_overlay_to_hwnd,
    attach_overlay_to_hwnd_with_controller, external_overlay_logical_size,
    external_overlay_logical_size_with_collapsed, set_external_overlay_click_through,
    ActiveHitRect, AttachedOverlayGuard, ExternalOverlayController, ExternalOverlayOptions,
    FullscreenWatcher, HoverWatcher, EXTERNAL_CANVAS_LOGICAL_SIZE,
};
pub use fps::{FpsCounter, FpsWatcher};
pub use fullscreen::classify_fullscreen_process;
pub use geometry::{
    clamp_top_margin_px, collapsed_logical_width, compute_monitor_canvas_rect, monitor_info_bounds,
    ScreenRect, COLLAPSED_WIDTH_STANDARD_LOGICAL, COLLAPSED_WIDTH_WIDE_LOGICAL, DEFAULT_DPI,
    DEFAULT_TOP_MARGIN_LOGICAL, ISLAND_TOP_OFFSET_LOGICAL,
};
pub use gpu_reset::{
    enforce_frameless_transparent_style, refresh_dwm_transparent_frame, GpuResetWatcher,
};
pub use hotkey::HotkeyWatcher;
pub use hover::HoverPollerConfig;
pub use input::Win32InputInjector;
pub use launcher::{
    capture_fullscreen_bgra, extract_file_icon_rgba, launch_snipping_tool, launch_target_path,
    pick_application_dialog, pick_image_file_dialog, trigger_screen_recording,
};
pub use liquid_backdrop::{LiquidBackdropWindow, LiquidShellGeometry};
pub use monitor::{enumerate_monitors, format_monitor_label, monitor_device_for_window};
pub use notify::{play_timer_alarm_wav, stop_timer_alarm};
pub use power::{read_system_power_status, SystemPowerInfo};
pub use single_instance::SingleInstanceGuard;
pub use sys_stats::{SystemStatsReader, SystemStatsSnapshot};
pub use window_drag::{
    apply_rounded_window_corners, attach_frameless_drag_subclass, center_window_on_monitor,
    compute_floating_popover_origin, configure_floating_popover, set_window_keyboard_focusable,
};
