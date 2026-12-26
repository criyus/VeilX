//! Win32 overlay windowing, DPI scaling, 60 Hz cursor hover polling, and
//! fullscreen detection for Dynamic Island for Windows.
//!
//! All `unsafe` Win32 FFI calls are encapsulated inside this crate with explicit
//! `// SAFETY:` invariants. Global input hooks (`WH_MOUSE_LL`, `WH_KEYBOARD_LL`)
//! are strictly prohibited.

pub mod assistant_actions;
pub mod autostart;
pub mod clipboard;
pub mod controls;
pub mod copilot_key;
pub mod credentials;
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
pub mod process_job;
pub mod resolvers;
pub mod single_instance;
pub mod sys_stats;
pub mod window_drag;

pub use assistant_actions::{
    adjust_system_master_volume_percent, send_media_transport_key, set_system_master_mute,
    set_system_master_volume_percent, toggle_system_master_mute,
};
pub use autostart::{is_autostart_enabled, set_autostart};
pub use clipboard::{read_clipboard_files, set_clipboard_dib_bgra, set_clipboard_files};
pub use controls::{
    apply_brightness_delta, clamp_brightness, open_focus_settings, parse_night_light_blob,
    power_mode_classic_guid, power_mode_from_guid, power_mode_from_overlay_guid,
    power_mode_overlay_guid, read_brightness, read_brightness_lcd, read_controls_snapshot,
    read_fast_controls_snapshot, read_focus_mode_enabled, read_night_light_enabled,
    read_power_mode, read_radio_states, read_wifi_signal_quality, set_bluetooth_enabled,
    set_brightness,
    set_brightness_detailed, set_night_light_enabled, set_power_mode, set_wifi_enabled,
    toggle_night_light_blob, wnf_quiet_hours_profile_to_focus, ControlsSnapshot,
    FastControlsSnapshot,
};
pub use copilot_key::{
    classify_copilot_hook_event, VoiceTriggerConfig, VoiceTriggerWatcher,
    HOTKEY_ID_VOICE_ALT_SHIFT_V, HOTKEY_ID_VOICE_COPILOT, VK_F23_CODE, VK_V_CODE,
};
pub use credentials::{
    delete_assistant_api_key, delete_provider_api_key, delete_voice_stt_api_key,
    has_assistant_api_key, has_provider_api_key, has_voice_stt_api_key, load_assistant_api_key,
    load_provider_api_key, load_voice_stt_api_key, provider_credential_target,
    store_assistant_api_key, store_provider_api_key, store_voice_stt_api_key,
    VOICE_STT_CREDENTIAL_TARGET,
};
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
    available_disk_space_bytes, capture_fullscreen_bgra, extract_file_icon_rgba,
    launch_snipping_tool, launch_target_path, open_external_url, open_windows_camera,
    pick_application_dialog, pick_gguf_file_dialog, pick_image_file_dialog,
    trigger_screen_recording,
};
pub use liquid_backdrop::{LiquidBackdropWindow, LiquidShellGeometry};
pub use monitor::{enumerate_monitors, format_monitor_label, monitor_device_for_window};
pub use notify::{play_timer_alarm_wav, stop_timer_alarm};
pub use power::{read_system_power_status, SystemPowerInfo};
pub use process_job::{trim_process_working_set, JobGuard};
pub use resolvers::{resolve_app_shortcut, resolve_user_path};
pub use single_instance::SingleInstanceGuard;
pub use sys_stats::{SystemStatsReader, SystemStatsSnapshot};
pub use window_drag::{
    apply_rounded_window_corners, attach_frameless_drag_subclass, center_window_on_monitor,
    compute_floating_popover_origin, configure_floating_popover, set_window_keyboard_focusable,
};
