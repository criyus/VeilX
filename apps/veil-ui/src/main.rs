#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
#![deny(unsafe_code)]

//! Thin Slint UI shell and composition root for Dynamic Island for Windows.
//!
//! Wires `veil-core`, `veil-win32`, `veil-smtc`, `veil-shelf`, and `veil-deck`
//! together with zero raw Win32/COM/WinRT calls in UI code.

#[forbid(unsafe_code)]
mod clipboard_thumb;
#[forbid(unsafe_code)]
mod logging;
#[forbid(unsafe_code)]
mod media_image;
#[forbid(unsafe_code)]
mod shelf_thumb;
#[forbid(unsafe_code)]
mod tray;
#[forbid(unsafe_code)]
mod voice_bridge;

#[allow(unsafe_code, clippy::all, clippy::unwrap_used, clippy::expect_used)]
mod generated_ui {
    slint::include_modules!();
}

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use chrono::{Datelike, Local, Timelike, Utc};
use generated_ui::{
    AudioDeviceOptionData, ClipboardItemData, IslandWindow, LauncherSlotData, MonitorOptionData,
    NotificationItemData, PhoneShareWindow, QuickLinkItemData, ReleaseNoteLine, SettingsWindow,
    ShelfItemData, TodoItemData, WeatherLocationData, WidgetSlotState,
};
use i_slint_backend_winit::{winit, WinitWindowAccessor};
use veil_audio::{
    find_audio_device_by_name, list_audio_devices, set_default_audio_device, AudioDeviceInfo,
    AudioError, AudioService, MicLoopbackSession, MicPeakMeter,
};
use veil_clipboard::{copy_text_to_clipboard, ClipboardError, ClipboardService};
use veil_core::{
    build_timer_chime_wav, clamp_widget_timer_secs, classify_item, classify_shelf_item,
    default_accent_for_domain, detect_weather_query_city, extract_link_domain,
    find_world_clock_preset, fold_turkish_lower,
    format_hex_rgb, format_mm_ss, format_notification_age, format_relative_age,
    format_user_message_with_context, format_world_clock_hhmm, format_world_clock_offset,
    hsv_to_rgb, is_allowed_release_page_url, launcher_app_name_from_path,
    middle_truncate_filename, normalize_hex_color, parse_hex_rgb, parse_release_notes,
    parse_surface_theme_name, quick_link_short_domain, resolve_target_monitor, rgb_to_hsv,
    try_fast_path_command, turkish_weekday_short, wifi_signal_icon_level, AccentMode, ActiveTab,
    AppConfig, AssistantAction, AssistantCaptureMode, AssistantCommand, AssistantLiveContext,
    AssistantMediaCommand, AssistantProfile, AssistantProviderKind, AssistantProviderPreset,
    AssistantStatusMetric, AssistantTabTarget, AssistantTimerCommand, AssistantWidgetTarget,
    AudioDeviceKind, ClipboardCardKind, ClipboardItem, ClipboardKind, CornerStyle,
    DedicatedSttProvider, EyeMood, EyeStyle, FastPathMatch, FullscreenKind, HardwareStats, HotkeySpec, IdleDisplayMode, IdleFontStyle,
    InputInjector, IslandCommand, IslandEvent, IslandState,
    LauncherApp, LocalWhisperModel, LogicalSize, MediaPlaybackStatus, MediaTimeline, MonitorInfo,
    MonitorPreference,
    NotificationCategory, NotificationStore, PillKind, PowerMode, QuickLink, ReleaseInfo,
    ShelfFileKind, ShelfItem, StateMachine, SttMode, SurfaceTheme, TimerPhase, TimerState,
    TodoList,
    UpdateCheckOutcome, WeatherKind, WeatherLocationCandidate, WeatherSnapshot, WidgetKind,
    WidgetSlotConfig, WidgetTimerRuntime, DEFAULT_ACCENT_ALPHA, DEFAULT_CUSTOM_ACCENT_HEX,
    DEFAULT_LIQUID_TRANSPARENCY, GITHUB_RELEASES_PAGE_URL, LAUNCHER_SLOT_COUNT, MAX_ACCENT_ALPHA,
    MAX_ASSISTANT_ACTIONS_PER_TURN, MAX_LIQUID_TRANSPARENCY, MAX_TIMER_SECS, MAX_TOP_MARGIN_PX,
    MIN_ACCENT_ALPHA, WIDGET_SLOT_COUNT, WORLD_CLOCK_PRESETS,
};
use veil_deck::DeckController;
use veil_shelf::{
    register_drop_target_with_flag, start_drag_out_with_flag, DropTargetRegistration,
    LanShareServer, OleStaGuard, ShelfError,
};
use veil_smtc::{SmtcError, SmtcService};
use veil_stats::{
    check_latest_release, default_llm_models_dir, download_and_verify_installer,
    download_local_llm_assets, execute_installer_handoff, fetch_weather_once,
    is_llama_server_installed, is_local_llm_ready, launch_silent_installer, list_provider_models,
    remove_local_llm_files, resolve_assistant_weather_live, search_locations,
    send_assistant_prompt, test_assistant_profile, AssistantCallSuccess, AssistantRequestTarget,
    AssistantWeatherResolution, LlmChildJobBinder,
    LocalLlmDownloadProgress, LocalLlmManager, LocalLlmManagerConfig, StatsError, StatsService,
    WeatherWatcher, DEFAULT_GGUF_BYTES, LLAMA_SERVER_ZIP_BYTES, LOCAL_LLM_NOT_INSTALLED_ERR,
};
use veil_win32::{
    adjust_system_master_volume_percent, apply_brightness_delta, apply_rounded_window_corners,
    attach_frameless_drag_subclass, attach_overlay_to_hwnd_with_controller,
    available_disk_space_bytes, capture_fullscreen_bgra, center_window_on_monitor,
    compute_floating_popover_origin, compute_monitor_canvas_rect, configure_floating_popover,
    delete_provider_api_key, delete_voice_stt_api_key, dpi::enable_per_monitor_v2,
    enumerate_monitors, extract_file_icon_rgba, has_provider_api_key, is_autostart_enabled,
    launch_snipping_tool, launch_target_path, load_provider_api_key, open_external_url,
    open_focus_settings, open_windows_camera, pick_application_dialog, pick_gguf_file_dialog,
    pick_image_file_dialog, play_timer_alarm_wav, read_brightness, read_controls_snapshot,
    read_fast_controls_snapshot, read_radio_states, read_system_power_status,
    refresh_dwm_transparent_frame, resolve_app_shortcut, resolve_user_path,
    send_media_transport_key, set_autostart, set_bluetooth_enabled, set_brightness,
    set_brightness_detailed, set_clipboard_dib_bgra, set_clipboard_files, set_night_light_enabled,
    set_power_mode, set_system_master_mute, set_system_master_volume_percent, set_wifi_enabled,
    set_window_keyboard_focusable, stop_timer_alarm, store_provider_api_key,
    store_voice_stt_api_key, toggle_system_master_mute, trigger_screen_recording,
    trim_process_working_set, AttachedOverlayGuard, ControlsSnapshot, ExternalOverlayController,
    ExternalOverlayOptions,
    FastControlsSnapshot, FpsWatcher, FullscreenWatcher, GpuResetWatcher, HotkeyWatcher,
    HoverPollerConfig, HoverWatcher, JobGuard, LiquidBackdropWindow, SingleInstanceGuard,
    SystemPowerInfo, SystemStatsReader, SystemStatsSnapshot, VoiceTriggerConfig,
    VoiceTriggerWatcher, Win32Error, Win32InputInjector, DEFAULT_TOP_MARGIN_LOGICAL,
    EXTERNAL_CANVAS_LOGICAL_SIZE,
};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use slint::{ComponentHandle, ModelRc, SharedString, Timer, TimerMode, VecModel, Weak};
use thiserror::Error;
use tokio::sync::{mpsc, watch};
use tracing::{error, info, warn};
use tray_icon::menu::MenuEvent;

use crate::clipboard_thumb::{decode_clipboard_thumbnail_rgba, ClipboardThumbCache};
use crate::logging::{init_tracing, AppPaths};
use crate::media_image::{
    accent_rgba_to_slint_color, decode_thumbnail_rgba, extract_accent_rgb, format_byte_size,
    format_elapsed_ms, format_remaining_ms, generate_ambient_backdrop,
    generate_sample_preview_media_art, render_qr_rgba, DEFAULT_ACCENT_RGB,
};
use crate::shelf_thumb::{
    decode_shelf_thumbnail_rgba, decode_widget_photo_rgba, load_widget_photo_image, ShelfThumbCache,
};
use crate::tray::{
    GameStripMetricKind, NamedRgbaEntries, PreExecutedOsAction, SystemTray, TrayError,
    TrayUiMessage, ID_AUTOSTART, ID_OPEN_CONFIG, ID_OPEN_SETTINGS, ID_QUIT, ID_TOGGLE_DECK,
    ID_TOGGLE_GAME_STRIP, ID_TOGGLE_MIC, ID_TOGGLE_VISIBILITY,
};
use crate::voice_bridge::{
    model_spec_for, resolve_effective_stt_config, run_enrollment_job, VoiceController,
    VoiceSyncStatusTarget,
};
use veil_voice::pack::{download_missing_voice_models, VoicePackStatus};
use veil_voice::stt::download_local_whisper_assets;
use veil_voice::{state::VoiceState, VoiceError, VoiceEvent};

const MISSING_STT_KEY_USER_MESSAGE: &str =
    "Sesli komut için Ayarlar > Asistan'dan ses servisini ayarlayın.";
const MISSING_LOCAL_WHISPER_USER_MESSAGE: &str =
    "Yerel ses modeli kurulu değil. Ayarlar > Asistan'dan indirin.";

const EQ_TICK_INTERVAL: Duration = Duration::from_millis(125);
const TIMELINE_TICK_INTERVAL: Duration = Duration::from_millis(250);
// 30 FPS cap during active eye animations (Listening / Thinking / Error); 0 FPS when Idle.
const EYE_ANIM_TICK_INTERVAL: Duration = Duration::from_millis(33);
const EYE_ERROR_ORBIT_DURATION_MS: f32 = 620.0;
const EYE_BLINK_CLOSE_HOLD: Duration = Duration::from_millis(80);
const EYE_BLINK_INTERVALS_MS: [u64; 4] = [6_600, 7_700, 6_900, 7_900];
const EYE_SUCCESS_HOLD_DURATION: Duration = Duration::from_millis(2_000);
const EYE_ERROR_HOLD_DURATION: Duration = Duration::from_millis(980);
const ASSISTANT_ANSWER_AUTO_CLOSE_DURATION: Duration = Duration::from_millis(5_500);
const ASSISTANT_ANSWER_HOVER_GRACE_DURATION: Duration = Duration::from_millis(1_400);
const FOLLOW_UP_SAFETY_TIMEOUT: Duration = Duration::from_millis(9_000);
const MAX_CONSECUTIVE_FOLLOW_UPS: u8 = 2;
const MIC_TOAST_DURATION: Duration = Duration::from_secs(2);

/// Ephemeral 1-turn conversation memory kept strictly while awaiting a follow-up voice reply.
#[derive(Debug, Clone, PartialEq, Eq)]
struct FollowUpContext {
    prev_user_prompt: String,
    prev_assistant_reply: String,
}

/// Returns `true` when an assistant reply asks a clarifying question with zero executable actions
/// and has not exceeded the consecutive follow-up cap (`< 2`).
fn should_trigger_follow_up(
    actions: &[AssistantAction],
    reply: &str,
    follow_up_depth: u8,
) -> bool {
    if follow_up_depth >= MAX_CONSECUTIVE_FOLLOW_UPS {
        return false;
    }
    let has_executable_action = actions
        .iter()
        .any(|action| !matches!(action, AssistantAction::Chat));
    if has_executable_action {
        return false;
    }
    reply.trim_end().ends_with('?')
}

/// Enriches a spoken follow-up answer with the 1-turn prior question/answer context.
fn format_follow_up_prompt(ctx: &FollowUpContext, follow_up_reply: &str) -> String {
    format!(
        "[Önceki Konuşma]\nKullanıcı: {}\nAsistan: {}\n[Kullanıcının Takip Yanıtı]\n{}",
        ctx.prev_user_prompt.trim(),
        ctx.prev_assistant_reply.trim(),
        follow_up_reply.trim(),
    )
}
const RECOVERED_TDR_ARG: &str = "--recovered-tdr";
const TDR_RESTART_COOLDOWN_SECS: u64 = 30;
const TDR_MUTEX_RETRY_ATTEMPTS: u32 = 10;
const TDR_MUTEX_RETRY_INTERVAL: Duration = Duration::from_millis(50);
const CLIPBOARD_COPY_FEEDBACK_DURATION: Duration = Duration::from_millis(1100);
const DECK_COPY_FEEDBACK_DURATION: Duration = Duration::from_millis(1500);
const MONITOR_OPT_PRIMARY: &str = "";
const MONITOR_OPT_ACTIVE: &str = "__active__";
const LIQUID_TRANSPARENCY_SAVE_DEBOUNCE: Duration = Duration::from_millis(250);

static TIMER_CHIME_WAV: OnceLock<Vec<u8>> = OnceLock::new();

fn play_synthesized_timer_alarm() {
    play_timer_alarm_wav(TIMER_CHIME_WAV.get_or_init(build_timer_chime_wav).as_slice());
}

const fn corner_style_to_index(style: CornerStyle) -> i32 {
    match style {
        CornerStyle::Rounded => 0,
        CornerStyle::Notch => 1,
    }
}

const fn corner_style_from_index(idx: i32) -> CornerStyle {
    match idx {
        0 => CornerStyle::Rounded,
        _ => CornerStyle::Notch,
    }
}

const fn surface_theme_to_index(surface: SurfaceTheme) -> i32 {
    match surface {
        SurfaceTheme::Black => 0,
        SurfaceTheme::Graphite => 1,
        SurfaceTheme::Rose => 2,
        SurfaceTheme::Lavender => 3,
        SurfaceTheme::Peach => 4,
        SurfaceTheme::Sakura => 5,
        SurfaceTheme::Liquid => 6,
    }
}

const fn surface_theme_from_index(idx: i32) -> SurfaceTheme {
    match idx {
        1 => SurfaceTheme::Graphite,
        2 => SurfaceTheme::Rose,
        3 => SurfaceTheme::Lavender,
        4 => SurfaceTheme::Peach,
        5 => SurfaceTheme::Sakura,
        6 => SurfaceTheme::Liquid,
        _ => SurfaceTheme::Black,
    }
}

fn rgba_u8_to_slint_color(rgba: [u8; 4]) -> slint::Color {
    slint::Color::from_argb_u8(rgba[3], rgba[0], rgba[1], rgba[2])
}

const fn accent_mode_to_index(mode: &AccentMode) -> i32 {
    match mode {
        AccentMode::Monochrome => 0,
        AccentMode::AlbumArt => 1,
        AccentMode::Custom { .. } => 2,
    }
}

const fn idle_display_to_index(mode: IdleDisplayMode) -> i32 {
    match mode {
        IdleDisplayMode::Minimal => 0,
        IdleDisplayMode::Clock => 1,
        IdleDisplayMode::Weather => 2,
        IdleDisplayMode::ClockAndWeather => 3,
        IdleDisplayMode::Eyes => 4,
    }
}

const fn idle_display_from_index(idx: i32) -> IdleDisplayMode {
    match idx {
        1 => IdleDisplayMode::Clock,
        2 => IdleDisplayMode::Weather,
        3 => IdleDisplayMode::ClockAndWeather,
        4 => IdleDisplayMode::Eyes,
        _ => IdleDisplayMode::Minimal,
    }
}

const fn eye_style_to_index(style: EyeStyle) -> i32 {
    style.to_index()
}

const fn eye_style_from_index(idx: i32) -> EyeStyle {
    EyeStyle::from_index(idx)
}

const fn idle_font_to_index(style: IdleFontStyle) -> i32 {
    match style {
        IdleFontStyle::Modern => 0,
        IdleFontStyle::Mono => 1,
        IdleFontStyle::Geometric => 2,
    }
}

const fn idle_font_from_index(idx: i32) -> IdleFontStyle {
    match idx {
        1 => IdleFontStyle::Mono,
        2 => IdleFontStyle::Geometric,
        _ => IdleFontStyle::Modern,
    }
}

const fn weather_kind_to_index(kind: WeatherKind) -> i32 {
    match kind {
        WeatherKind::Clear => 0,
        WeatherKind::PartlyCloudy => 1,
        WeatherKind::Cloudy => 2,
        WeatherKind::Rain => 3,
        WeatherKind::Snow => 4,
        WeatherKind::Storm => 5,
        WeatherKind::ClearNight => 6,
        WeatherKind::Drizzle => 7,
        WeatherKind::Fog => 8,
        WeatherKind::Wind => 9,
    }
}

/// Formats the current local wall-clock time as `HH:MM`.
fn format_local_hhmm() -> String {
    Local::now().format("%H:%M").to_string()
}

/// Computes the exact sleep duration until the next minute boundary (`:00`) plus a small `50ms`
/// cushion so the idle clock wakes at most once per minute (0% idle CPU).
fn duration_until_next_minute(second: u32, nanosecond: u32) -> Duration {
    let clamped_sec = second.min(59);
    let subsec_ms = (nanosecond / 1_000_000).min(999);
    let remaining_ms = u64::from(60 - clamped_sec)
        .saturating_mul(1_000)
        .saturating_sub(u64::from(subsec_ms))
        .saturating_add(50);
    Duration::from_millis(remaining_ms.max(50))
}

/// Resolves the live `([R, G, B], alpha)` accent color according to `config.appearance.effective_accent_mode()`.
fn resolve_accent_rgba(config: &AppConfig, album_rgb: [u8; 3]) -> ([u8; 3], f32) {
    match config.appearance.effective_accent_mode() {
        AccentMode::Monochrome => (config.appearance.surface.palette().accent_rgb, 1.0),
        AccentMode::AlbumArt => (album_rgb, 1.0),
        AccentMode::Custom { hex, alpha } => {
            let rgb = parse_hex_rgb(&hex).unwrap_or([255, 255, 255]);
            let clamped = if alpha.is_finite() {
                alpha.clamp(MIN_ACCENT_ALPHA, MAX_ACCENT_ALPHA)
            } else {
                DEFAULT_ACCENT_ALPHA
            };
            (rgb, clamped)
        }
    }
}

/// Formats the active weather location label (`"City, Country"` or `"City"`).
fn format_weather_location_label(config: &AppConfig) -> String {
    let city = config.appearance.weather_city.trim();
    let country = config.appearance.weather_country.trim();
    if country.is_empty() {
        city.to_owned()
    } else {
        format!("{city}, {country}")
    }
}

/// Maps a `MonitorOptionData.id` string back to a [`MonitorPreference`].
fn monitor_preference_from_option_id(id: &str) -> MonitorPreference {
    match id {
        MONITOR_OPT_PRIMARY => MonitorPreference::Primary,
        MONITOR_OPT_ACTIVE => MonitorPreference::ActiveWindow,
        device => MonitorPreference::Fixed {
            device_name: device.to_owned(),
        },
    }
}

/// Builds the list of selectable monitor targets (`Birincil`, `Aktif`, `Ekran 1`, `Ekran 2`, ...)
/// with concise pill labels and resolution details for `SettingsWindow`.
fn build_monitor_options(
    pref: &MonitorPreference,
    monitors: &[MonitorInfo],
) -> Vec<MonitorOptionData> {
    let primary_res = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
        .map(|m| format!("{}×{}", m.width, m.height))
        .unwrap_or_default();

    let mut options = Vec::with_capacity(monitors.len().saturating_add(3));
    options.push(MonitorOptionData {
        id: SharedString::from(MONITOR_OPT_PRIMARY),
        label: SharedString::from("Birincil"),
        short_label: SharedString::from("Birincil"),
        detail: SharedString::from(primary_res),
        selected: matches!(pref, MonitorPreference::Primary),
    });
    options.push(MonitorOptionData {
        id: SharedString::from(MONITOR_OPT_ACTIVE),
        label: SharedString::from("Aktif Pencere"),
        short_label: SharedString::from("Aktif"),
        detail: SharedString::from("Aktif pencere takibi"),
        selected: matches!(pref, MonitorPreference::ActiveWindow),
    });

    let mut matched_fixed = false;
    for (idx, mon) in monitors.iter().enumerate() {
        let is_selected = matches!(
            pref,
            MonitorPreference::Fixed { device_name }
                if device_name.eq_ignore_ascii_case(&mon.device_name)
        );
        if is_selected {
            matched_fixed = true;
        }
        options.push(MonitorOptionData {
            id: SharedString::from(mon.device_name.as_str()),
            label: SharedString::from(mon.label.as_str()),
            short_label: SharedString::from(format!("Ekran {}", idx + 1)),
            detail: SharedString::from(format!("{}×{}", mon.width, mon.height)),
            selected: is_selected,
        });
    }

    if let MonitorPreference::Fixed { device_name } = pref {
        if !matched_fixed && !device_name.trim().is_empty() {
            let short = device_name
                .strip_prefix(r"\\.\")
                .unwrap_or(device_name.as_str());
            options.push(MonitorOptionData {
                id: SharedString::from(device_name.as_str()),
                label: SharedString::from(format!("{short} (Bağlı değil)")),
                short_label: SharedString::from(short),
                detail: SharedString::from("Bağlı değil"),
                selected: true,
            });
        }
    }

    options
}

/// Sanitizes a user-entered game executable name (trims quotes/whitespace and strips directory paths).
fn normalize_game_process_input(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        return None;
    }
    let candidate = Path::new(trimmed)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or(trimmed)
        .trim();
    if candidate.is_empty() {
        None
    } else {
        Some(candidate.to_owned())
    }
}

fn monitor_canvas_physical_size(target: &MonitorInfo) -> slint::PhysicalSize {
    let rect = compute_monitor_canvas_rect(
        target,
        EXTERNAL_CANVAS_LOGICAL_SIZE,
        DEFAULT_TOP_MARGIN_LOGICAL,
    );
    slint::PhysicalSize::new(
        u32::try_from(rect.width()).unwrap_or(EXTERNAL_CANVAS_LOGICAL_SIZE.width),
        u32::try_from(rect.height()).unwrap_or(EXTERNAL_CANVAS_LOGICAL_SIZE.height),
    )
}

fn dpi_scale_changed(previous: Option<f32>, next: f32) -> bool {
    previous.is_some_and(|prev| (prev - next).abs() > 0.001)
}

fn sync_slint_surface_for_monitor(ui: &IslandWindow, target: &MonitorInfo, dpi_changed: bool) {
    let expected_phys = monitor_canvas_physical_size(target);
    if dpi_changed || ui.window().size() != expected_phys {
        ui.window().set_size(expected_phys);
        ui.window().request_redraw();

        // Schedule a deferred size/redraw pass so Skia/winit resizes its surface cleanly after
        // `WM_DPICHANGED` and draining `ScaleFactorChanged`.
        let weak = ui.as_weak();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(win) = weak.upgrade() {
                win.window().set_size(expected_phys);
                win.window().request_redraw();
            }
        });
    }
}

#[derive(Debug, Error)]
enum UiError {
    #[error("failed to initialize Tokio runtime: {0}")]
    RuntimeInit(#[source] std::io::Error),

    #[error("Slint platform/UI error: {0}")]
    Slint(#[from] slint::PlatformError),

    #[error("Slint platform registration failed: {0}")]
    SetPlatform(#[from] slint::platform::SetPlatformError),

    #[error("failed to spawn Slint UI async task: {0}")]
    EventLoop(#[from] slint::EventLoopError),

    #[error("unable to obtain Win32 HWND from Slint winit window")]
    MissingWin32Handle,

    #[error("Win32 overlay setup failed: {0}")]
    Win32(#[from] Win32Error),

    #[error("SMTC service initialization failed: {0}")]
    Smtc(#[from] SmtcError),

    #[error("Core Audio service initialization failed: {0}")]
    Audio(#[from] AudioError),

    #[error("Hardware stats service initialization failed: {0}")]
    Stats(#[from] StatsError),

    #[error("Clipboard history service initialization failed: {0}")]
    Clipboard(#[from] ClipboardError),

    #[error("OLE shelf initialization failed: {0}")]
    Shelf(#[from] ShelfError),

    #[error("system tray initialization failed: {0}")]
    Tray(#[from] TrayError),
}

/// Shared snapshot governing zero-idle-CPU Slint animations (Pill equalizer, Media timeline,
/// active VeilX Eye moods, and optional single-shot idle eye blink).
#[derive(Debug, Clone, Default)]
struct UiAnimState {
    timeline: MediaTimeline,
    media_playing: bool,
    is_pill: bool,
    is_collapsed: bool,
    is_expanded_media: bool,
    is_hidden: bool,
    idle_eyes_enabled: bool,
    eye_mood: EyeMood,
}

impl UiAnimState {
    fn set_island_state(&mut self, state: &IslandState) {
        self.is_hidden = state.is_hidden();
        self.is_collapsed = matches!(state, IslandState::Collapsed);
        self.is_pill = matches!(state, IslandState::Pill(PillKind::Media));
        self.is_expanded_media = matches!(state, IslandState::Expanded(ActiveTab::Media));
    }

    const fn should_animate_eq(&self) -> bool {
        self.is_pill && self.media_playing && !self.is_hidden
    }

    const fn should_tick_timeline(&self) -> bool {
        self.is_expanded_media
            && self.media_playing
            && !self.is_hidden
            && self.timeline.duration_ms > 0
    }

    /// Continuous eye motion runs STRICTLY while an assistant/voice mood is active (0 FPS when Idle).
    const fn should_animate_eyes(&self) -> bool {
        self.eye_mood.is_active() && !self.is_hidden
    }

    /// Optional one-shot idle blink runs ONLY when Collapsed + `IdleDisplayMode::Eyes` + `Idle`.
    const fn should_idle_blink(&self) -> bool {
        self.is_collapsed
            && self.idle_eyes_enabled
            && !self.eye_mood.is_active()
            && !self.is_hidden
    }

    fn effective_position_ms(&self, now_unix_ms: u64) -> u64 {
        let base = self.timeline.position_ms;
        let dur = self.timeline.duration_ms;
        if !self.media_playing || dur == 0 || self.timeline.last_updated_unix_ms == 0 {
            return base.min(dur);
        }
        let elapsed = now_unix_ms.saturating_sub(self.timeline.last_updated_unix_ms);
        base.saturating_add(elapsed).min(dur)
    }
}

fn lock_anim(state: &Mutex<UiAnimState>) -> std::sync::MutexGuard<'_, UiAnimState> {
    match state.lock() {
        Ok(guard) => guard,
        Err(poisoned) => poisoned.into_inner(),
    }
}

fn current_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|dur| u64::try_from(dur.as_millis()).ok())
        .unwrap_or(0)
}

/// STA-owned controlled timers that run strictly while animating (0% idle CPU otherwise).
struct UiTimers {
    eq_timer: Timer,
    timeline_timer: Timer,
    eye_anim_timer: Timer,
    eye_blink_timer: Timer,
    eq_step: Rc<RefCell<u32>>,
    eye_phase: Rc<RefCell<f32>>,
    eye_error_started_at: Rc<RefCell<Option<Instant>>>,
    /// `0` = stopped, `1` = continuous active mood, `2` = one-shot 620 ms Error orbital arc.
    eye_anim_mode: std::cell::Cell<u8>,
    eye_blink_phase: std::cell::Cell<u8>,
    eye_blink_step: std::cell::Cell<u32>,
}

impl UiTimers {
    fn new() -> Self {
        Self {
            eq_timer: Timer::default(),
            timeline_timer: Timer::default(),
            eye_anim_timer: Timer::default(),
            eye_blink_timer: Timer::default(),
            eq_step: Rc::new(RefCell::new(0)),
            eye_phase: Rc::new(RefCell::new(0.0)),
            eye_error_started_at: Rc::new(RefCell::new(None)),
            eye_anim_mode: std::cell::Cell::new(0),
            eye_blink_phase: std::cell::Cell::new(0),
            eye_blink_step: std::cell::Cell::new(0),
        }
    }

    fn stop_all(&self) {
        self.eq_timer.stop();
        self.timeline_timer.stop();
        self.eye_anim_timer.stop();
        self.eye_blink_timer.stop();
        self.eye_anim_mode.set(0);
        *self.eye_error_started_at.borrow_mut() = None;
        self.eye_blink_phase.set(0);
    }

    fn sync(
        &self,
        app_weak: &Weak<IslandWindow>,
        anim_state: &Arc<Mutex<UiAnimState>>,
        msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
    ) {
        let snap = lock_anim(anim_state).clone();

        if snap.should_animate_eq() {
            if !self.eq_timer.running() {
                let weak = app_weak.clone();
                let step_cell = Rc::clone(&self.eq_step);
                self.eq_timer
                    .start(TimerMode::Repeated, EQ_TICK_INTERVAL, move || {
                        let Some(ui) = weak.upgrade() else {
                            return;
                        };
                        let mut step = step_cell.borrow_mut();
                        *step = step.wrapping_add(1);
                        let t = f32::from((*step % 64) as u16) * 0.42;
                        let b0 = 0.28 + 0.64 * (0.5 + 0.5 * (t * 1.15).sin());
                        let b1 = 0.30 + 0.68 * (0.5 + 0.5 * (t * 1.55 + 1.4).sin());
                        let b2 = 0.28 + 0.66 * (0.5 + 0.5 * (t * 1.35 + 2.8).sin());
                        let b3 = 0.24 + 0.60 * (0.5 + 0.5 * (t * 1.75 + 4.1).sin());
                        ui.set_eq_bar_0(b0);
                        ui.set_eq_bar_1(b1);
                        ui.set_eq_bar_2(b2);
                        ui.set_eq_bar_3(b3);
                    });
            }
        } else if self.eq_timer.running() {
            self.eq_timer.stop();
            if let Some(ui) = app_weak.upgrade() {
                ui.set_eq_bar_0(0.30);
                ui.set_eq_bar_1(0.45);
                ui.set_eq_bar_2(0.38);
                ui.set_eq_bar_3(0.28);
            }
        }

        if let Some(ui) = app_weak.upgrade() {
            apply_timeline_snapshot(&ui, &snap);
        }

        if snap.should_tick_timeline() {
            if !self.timeline_timer.running() {
                let weak = app_weak.clone();
                let state_ref = Arc::clone(anim_state);
                self.timeline_timer
                    .start(TimerMode::Repeated, TIMELINE_TICK_INTERVAL, move || {
                        let Some(ui) = weak.upgrade() else {
                            return;
                        };
                        let current = lock_anim(&state_ref).clone();
                        if current.should_tick_timeline() {
                            apply_timeline_snapshot(&ui, &current);
                        }
                    });
            }
        } else if self.timeline_timer.running() {
            self.timeline_timer.stop();
        }

        // Active assistant/voice eye animation (strictly while mood != Idle; 0 FPS when Idle).
        // Error mood runs a one-shot 620 ms orbital arc (`0.0 -> 1.0`), then stops the timer (0% CPU).
        if snap.should_animate_eyes() {
            if snap.eye_mood == EyeMood::Error {
                if self.eye_anim_mode.get() != 2 {
                    self.eye_anim_timer.stop();
                    self.eye_anim_mode.set(2);
                    *self.eye_error_started_at.borrow_mut() = Some(Instant::now());
                    if let Some(ui) = app_weak.upgrade() {
                        ui.set_eye_anim_phase(0.0);
                    }
                    let weak = app_weak.clone();
                    let started_cell = Rc::clone(&self.eye_error_started_at);
                    let tx = msg_tx.clone();
                    self.eye_anim_timer.start(
                        TimerMode::Repeated,
                        EYE_ANIM_TICK_INTERVAL,
                        move || {
                            let Some(ui) = weak.upgrade() else {
                                return;
                            };
                            let Some(started) = *started_cell.borrow() else {
                                return;
                            };
                            let elapsed_ms = started.elapsed().as_secs_f32() * 1000.0;
                            let progress =
                                (elapsed_ms / EYE_ERROR_ORBIT_DURATION_MS).clamp(0.0, 1.0);
                            ui.set_eye_anim_phase(progress);
                            if progress >= 1.0 {
                                *started_cell.borrow_mut() = None;
                                let _ = tx.send(TrayUiMessage::EyeErrorAnimFinished);
                            }
                        },
                    );
                }
            } else if self.eye_anim_mode.get() != 1 {
                self.eye_anim_timer.stop();
                self.eye_anim_mode.set(1);
                *self.eye_error_started_at.borrow_mut() = None;
                let weak = app_weak.clone();
                let phase_cell = Rc::clone(&self.eye_phase);
                self.eye_anim_timer
                    .start(TimerMode::Repeated, EYE_ANIM_TICK_INTERVAL, move || {
                        let Some(ui) = weak.upgrade() else {
                            return;
                        };
                        let mut phase = phase_cell.borrow_mut();
                        *phase += 0.14;
                        if *phase > std::f32::consts::TAU * 4.0 {
                            *phase -= std::f32::consts::TAU * 4.0;
                        }
                        ui.set_eye_anim_phase(*phase);
                    });
            }
        } else if self.eye_anim_timer.running() || self.eye_anim_mode.get() != 0 {
            self.eye_anim_timer.stop();
            self.eye_anim_mode.set(0);
            *self.eye_error_started_at.borrow_mut() = None;
            *self.eye_phase.borrow_mut() = 0.0;
            if let Some(ui) = app_weak.upgrade() {
                ui.set_eye_anim_phase(0.0);
            }
        }

        // Single-shot idle blink every 6.6–7.9 s strictly when Collapsed + Eyes + Idle.
        if snap.should_idle_blink() {
            if self.eye_blink_phase.get() == 0 {
                self.eye_blink_phase.set(1);
                let step = self.eye_blink_step.get();
                let wait_ms =
                    EYE_BLINK_INTERVALS_MS[(step as usize) % EYE_BLINK_INTERVALS_MS.len()];
                let tx = msg_tx.clone();
                self.eye_blink_timer.start(
                    TimerMode::SingleShot,
                    Duration::from_millis(wait_ms),
                    move || {
                        let _ = tx.send(TrayUiMessage::EyeIdleBlinkTick);
                    },
                );
            }
        } else if self.eye_blink_phase.get() != 0 {
            self.eye_blink_timer.stop();
            self.eye_blink_phase.set(0);
            if let Some(ui) = app_weak.upgrade() {
                ui.set_eye_blink_progress(0.0);
            }
        }
    }

    fn handle_idle_blink_tick(
        &self,
        app_weak: &Weak<IslandWindow>,
        anim_state: &Arc<Mutex<UiAnimState>>,
        msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
    ) {
        let snap = lock_anim(anim_state).clone();
        if !snap.should_idle_blink() {
            self.eye_blink_timer.stop();
            self.eye_blink_phase.set(0);
            if let Some(ui) = app_weak.upgrade() {
                ui.set_eye_blink_progress(0.0);
            }
            return;
        }

        match self.eye_blink_phase.get() {
            1 => {
                if let Some(ui) = app_weak.upgrade() {
                    ui.set_eye_blink_progress(1.0);
                }
                self.eye_blink_phase.set(2);
                let tx = msg_tx.clone();
                self.eye_blink_timer.start(
                    TimerMode::SingleShot,
                    EYE_BLINK_CLOSE_HOLD,
                    move || {
                        let _ = tx.send(TrayUiMessage::EyeIdleBlinkTick);
                    },
                );
            }
            2 => {
                if let Some(ui) = app_weak.upgrade() {
                    ui.set_eye_blink_progress(0.0);
                }
                self.eye_blink_phase.set(1);
                let next_step = self.eye_blink_step.get().wrapping_add(1);
                self.eye_blink_step.set(next_step);
                let wait_ms =
                    EYE_BLINK_INTERVALS_MS[(next_step as usize) % EYE_BLINK_INTERVALS_MS.len()];
                let tx = msg_tx.clone();
                self.eye_blink_timer.start(
                    TimerMode::SingleShot,
                    Duration::from_millis(wait_ms),
                    move || {
                        let _ = tx.send(TrayUiMessage::EyeIdleBlinkTick);
                    },
                );
            }
            _ => {}
        }
    }
}

fn apply_timeline_snapshot(ui: &IslandWindow, snap: &UiAnimState) {
    let dur = snap.timeline.duration_ms;
    let pos = snap.effective_position_ms(current_unix_ms());
    let progress = if dur > 0 {
        (pos as f32 / dur as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    ui.set_media_duration_ms(i32::try_from(dur).unwrap_or(i32::MAX));
    ui.set_media_progress(progress);
    ui.set_media_elapsed_text(SharedString::from(format_elapsed_ms(pos)));
    ui.set_media_remaining_text(SharedString::from(format_remaining_ms(pos, dur)));
}

/// Thread-affine native OS handles owned strictly by the main STA UI thread.
///
/// Field teardown order is deliberate: timers stop, system tray detaches first, watchers stop
/// next, OLE drop target is revoked, Win32 subclass is detached, and finally `OleStaGuard`
/// uninitializes OLE STA.
struct NativeWindowGuards {
    timers: UiTimers,
    system_tray: Option<SystemTray>,
    hotkey_watcher: Option<HotkeyWatcher>,
    voice_trigger_watcher: Option<VoiceTriggerWatcher>,
    hover_watcher: Option<HoverWatcher>,
    fullscreen_watcher: Option<FullscreenWatcher>,
    drop_target: Option<DropTargetRegistration>,
    overlay: Option<AttachedOverlayGuard>,
    _ole_guard: OleStaGuard,
}

impl NativeWindowGuards {
    fn teardown(&mut self) {
        self.timers.stop_all();
        self.system_tray.take();
        if let Some(watcher) = self.hotkey_watcher.take() {
            watcher.stop();
        }
        if let Some(watcher) = self.voice_trigger_watcher.take() {
            watcher.stop();
        }
        if let Some(watcher) = self.hover_watcher.take() {
            watcher.stop();
        }
        if let Some(watcher) = self.fullscreen_watcher.take() {
            watcher.stop();
        }
        if let Some(mut drop_target) = self.drop_target.take() {
            drop_target.revoke();
        }
        if let Some(mut overlay) = self.overlay.take() {
            overlay.detach();
        }
    }
}

struct AttachContext {
    event_tx: mpsc::Sender<IslandEvent>,
    state_rx_hover: watch::Receiver<IslandState>,
    state_rx_attach: watch::Receiver<IslandState>,
    overlay_controller: ExternalOverlayController,
    config: AppConfig,
    initial_monitors: Vec<MonitorInfo>,
    is_dragging_out: Arc<AtomicBool>,
    anim_state: Arc<Mutex<UiAnimState>>,
    hotkey_watcher: HotkeyWatcher,
    voice_trigger_watcher: VoiceTriggerWatcher,
    island_hwnd: Arc<AtomicIsize>,
}

fn build_voice_trigger_config(voice: &veil_core::VoiceSettingsConfig) -> VoiceTriggerConfig {
    VoiceTriggerConfig {
        voice_hotkey_enabled: voice.enabled && voice.voice_hotkey_enabled,
        copilot_key_enabled: voice.enabled && voice.copilot_key_enabled,
        copilot_key_suppress_hook: voice.enabled && voice.copilot_key_suppress_hook,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum AppExitAction {
    Normal,
    RestartAfterTdr,
    LaunchInstaller(PathBuf),
}

fn current_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Guard preventing infinite TDR self-restart loops: forbids another self-restart if one already
/// occurred within the last 30 seconds or if this instance itself was spawned via `--recovered-tdr`
/// less than 30 seconds ago.
fn is_tdr_restart_allowed(
    now_unix_secs: u64,
    last_restart_unix_secs: Option<u64>,
    launched_with_flag: bool,
    process_uptime_secs: u64,
) -> bool {
    if launched_with_flag && process_uptime_secs < TDR_RESTART_COOLDOWN_SECS {
        return false;
    }
    if let Some(prev) = last_restart_unix_secs {
        if now_unix_secs.saturating_sub(prev) < TDR_RESTART_COOLDOWN_SECS {
            return false;
        }
    }
    true
}

fn read_tdr_restart_stamp(path: &Path) -> Option<u64> {
    let raw = std::fs::read_to_string(path).ok()?;
    raw.trim().parse::<u64>().ok()
}

fn write_tdr_restart_stamp(path: &Path, unix_secs: u64) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let _ = std::fs::write(path, unix_secs.to_string());
}

fn acquire_single_instance(recovered_tdr: bool) -> Result<SingleInstanceGuard, Win32Error> {
    let attempts = if recovered_tdr {
        TDR_MUTEX_RETRY_ATTEMPTS
    } else {
        1
    };
    for attempt in 0..attempts {
        match SingleInstanceGuard::acquire() {
            Ok(guard) => return Ok(guard),
            Err(Win32Error::AlreadyRunning) if attempt + 1 < attempts => {
                std::thread::sleep(TDR_MUTEX_RETRY_INTERVAL);
            }
            Err(err) => return Err(err),
        }
    }
    Err(Win32Error::AlreadyRunning)
}

fn main() {
    // Enable PerMonitorV2 before any Win32/mutex/winit/Slint call.
    enable_per_monitor_v2();

    let recovered_tdr = std::env::args().any(|arg| arg == RECOVERED_TDR_ARG);
    let instance_guard = match acquire_single_instance(recovered_tdr) {
        Ok(guard) => guard,
        Err(Win32Error::AlreadyRunning) => return,
        Err(err) => {
            let paths = AppPaths::resolve();
            let _log_guard = init_tracing(&paths.logs_dir);
            error!(error = %err, "failed to acquire VeilX single-instance mutex");
            return;
        }
    };

    let mut instance_guard = Some(instance_guard);
    let paths = AppPaths::resolve();
    let log_guard = init_tracing(&paths.logs_dir);

    match run_app(paths, recovered_tdr) {
        Ok(AppExitAction::Normal) => {}
        Ok(AppExitAction::RestartAfterTdr) => {
            // Release singleton mutex and flush logs before spawning the fresh replacement process.
            drop(instance_guard.take());
            drop(log_guard);
            if let Ok(exe_path) = std::env::current_exe() {
                let _ = std::process::Command::new(exe_path)
                    .arg(RECOVERED_TDR_ARG)
                    .spawn();
            }
            std::process::exit(0);
        }
        Ok(AppExitAction::LaunchInstaller(installer_path)) => {
            // All VeilX windows, tray icons, child servers, hooks, and tokio tasks are already
            // torn down. Release the single-instance mutex BEFORE spawning Inno Setup so its
            // `AppMutex` check never flags VeilX as running, then exit immediately.
            let handoff_res = execute_installer_handoff(
                || {},
                || {
                    if let Some(guard) = instance_guard.take() {
                        guard.release();
                    }
                },
                || {},
                || launch_silent_installer(&installer_path),
            );
            match handoff_res {
                Ok(()) => {
                    info!(
                        path = %installer_path.display(),
                        "launched verified detached installer after full VeilX teardown and mutex release"
                    );
                    drop(log_guard);
                    std::process::exit(0);
                }
                Err(err) => {
                    error!(
                        path = %installer_path.display(),
                        error = %err,
                        "failed to launch verified detached installer"
                    );
                }
            }
        }
        Err(err) => {
            error!(error = %err, "VeilX UI exited with error");
        }
    }
}

/// Builds a LowPower (iGPU-preferred) WGPU 30 configuration for Slint Skia that preserves DX12
/// `DxgiFromVisual` transparency while stripping `MAPPABLE_PRIMARY_BUFFERS` (preventing dGPU
/// warnings and excessive GPU/VRAM usage on hybrid laptops). Falls back safely to
/// `WGPUConfiguration::Automatic` with `PowerPreference::LowPower` if manual setup fails.
fn build_low_power_wgpu_configuration(
    runtime: &tokio::runtime::Runtime,
) -> slint::wgpu_30::WGPUConfiguration {
    use slint::wgpu_30::{wgpu, WGPUConfiguration, WGPUSettings};

    let mut backend_options = wgpu::BackendOptions::from_env_or_default();
    if wgpu::Dx12SwapchainKind::from_env().is_none() {
        backend_options.dx12.presentation_system = wgpu::Dx12SwapchainKind::DxgiFromVisual;
    }

    let backends = wgpu::Backends::from_env()
        .unwrap_or(wgpu::Backends::DX12 | wgpu::Backends::VULKAN);
    let instance_flags = wgpu::InstanceFlags::from_build_config().with_env();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends,
        flags: instance_flags,
        backend_options: backend_options.clone(),
        memory_budget_thresholds: wgpu::MemoryBudgetThresholds::default(),
        display: None,
    });

    let manual_result: Option<(wgpu::Adapter, wgpu::Device, wgpu::Queue)> =
        runtime.block_on(async {
            let adapter = instance
                .request_adapter(&wgpu::RequestAdapterOptions {
                    power_preference: wgpu::PowerPreference::LowPower,
                    force_fallback_adapter: false,
                    compatible_surface: None,
                    apply_limit_buckets: false,
                })
                .await
                .ok()?;

            let info = adapter.get_info();
            if info.device_type == wgpu::DeviceType::Cpu {
                return None;
            }

            // Strip experimental features AND `MAPPABLE_PRIMARY_BUFFERS` (unused by Slint Skia,
            // causes WGPU warnings and extra staging allocations on hybrid/dGPU drivers).
            let safe_features = (adapter.features() - wgpu::Features::all_experimental_mask())
                - wgpu::Features::MAPPABLE_PRIMARY_BUFFERS;

            let (device, queue) = adapter
                .request_device(&wgpu::DeviceDescriptor {
                    label: Some("VeilX-LowPower-WGPU"),
                    required_features: safe_features,
                    required_limits: adapter.limits(),
                    experimental_features: wgpu::ExperimentalFeatures::disabled(),
                    memory_hints: wgpu::MemoryHints::MemoryUsage,
                    trace: wgpu::Trace::default(),
                })
                .await
                .ok()?;

            info!(
                adapter = %info.name,
                device_type = ?info.device_type,
                backend = ?info.backend,
                "initialized LowPower WGPU device for Slint UI (MAPPABLE_PRIMARY_BUFFERS disabled)"
            );
            Some((adapter, device, queue))
        });

    if let Some((adapter, device, queue)) = manual_result {
        WGPUConfiguration::Manual {
            instance,
            adapter,
            device,
            queue,
        }
    } else {
        let mut settings = WGPUSettings::default();
        settings.backends = backends;
        settings.backend_options = backend_options;
        settings.power_preference = wgpu::PowerPreference::LowPower;
        WGPUConfiguration::Automatic(settings)
    }
}

/// Formats today's local date in natural Turkish (e.g. `"26 Aralık 2026, Cumartesi"`).
fn format_local_date_turkish() -> String {
    let now = Local::now();
    let month = match now.month() {
        1 => "Ocak",
        2 => "Şubat",
        3 => "Mart",
        4 => "Nisan",
        5 => "Mayıs",
        6 => "Haziran",
        7 => "Temmuz",
        8 => "Ağustos",
        9 => "Eylül",
        10 => "Ekim",
        11 => "Kasım",
        _ => "Aralık",
    };
    let weekday = match now.weekday() {
        chrono::Weekday::Mon => "Pazartesi",
        chrono::Weekday::Tue => "Salı",
        chrono::Weekday::Wed => "Çarşamba",
        chrono::Weekday::Thu => "Perşembe",
        chrono::Weekday::Fri => "Cuma",
        chrono::Weekday::Sat => "Cumartesi",
        chrono::Weekday::Sun => "Pazar",
    };
    format!("{} {} {}, {}", now.day(), month, now.year(), weekday)
}

/// Returns `true` when executing `action` touches blocking OS / COM / WMI / WinRT / disk APIs
/// that must run on `spawn_blocking` rather than the STA Slint UI thread (16 ms frame budget).
fn action_requires_blocking_os_exec(action: &AssistantAction, has_media: bool) -> bool {
    match action {
        AssistantAction::VolumeSet { .. }
        | AssistantAction::VolumeAdjust { .. }
        | AssistantAction::VolumeMute { .. }
        | AssistantAction::LauncherAdd { .. }
        | AssistantAction::LauncherOpen { .. }
        | AssistantAction::ShelfAdd { .. }
        | AssistantAction::BrightnessSet { .. }
        | AssistantAction::WifiSet { .. }
        | AssistantAction::BluetoothSet { .. }
        | AssistantAction::NightLightSet { .. }
        | AssistantAction::PowerModeSet { .. } => true,
        AssistantAction::MediaControl { .. } => !has_media,
        _ => false,
    }
}

/// Executes all blocking OS actions for an `AssistantCompleted` turn strictly off the UI thread.
fn execute_blocking_os_actions(
    actions: &[AssistantAction],
    has_media: bool,
    mut ctrl_snap: ControlsSnapshot,
    launcher_slots: &[Option<LauncherApp>],
    existing_shelf_paths: &[PathBuf],
    mut next_shelf_id: u64,
) -> Vec<PreExecutedOsAction> {
    let mut results = Vec::new();
    for (idx, action) in actions.iter().take(MAX_ASSISTANT_ACTIONS_PER_TURN).enumerate() {
        if !action_requires_blocking_os_exec(action, has_media) {
            continue;
        }
        let mut entry = PreExecutedOsAction {
            action_index: idx,
            outcome: Ok(String::new()),
            applied_volume_percent: None,
            updated_brightness: None,
            updated_wifi: None,
            updated_bluetooth: None,
            updated_night_light: None,
            updated_power_mode: None,
            resolved_launcher_add_path: None,
            resolved_shelf_add_item: None,
        };
        match action {
            AssistantAction::VolumeSet { level } => {
                match set_system_master_volume_percent(*level) {
                    Ok(applied) => {
                        entry.applied_volume_percent = Some(applied);
                        entry.outcome = Ok(format!("Ses %{applied}"));
                    }
                    Err(err) => {
                        warn!(error = %err, "assistant volume_set failed");
                        entry.outcome = Err(format!("Ses ayarlanamadı: {err}"));
                    }
                }
            }
            AssistantAction::VolumeAdjust { delta } => {
                match adjust_system_master_volume_percent(*delta) {
                    Ok(applied) => {
                        entry.applied_volume_percent = Some(applied);
                        entry.outcome = Ok(format!("Ses %{applied}"));
                    }
                    Err(err) => {
                        warn!(error = %err, "assistant volume_adjust failed");
                        entry.outcome = Err(format!("Ses değiştirilemedi: {err}"));
                    }
                }
            }
            AssistantAction::VolumeMute { muted } => {
                let res = match muted {
                    Some(target) => set_system_master_mute(*target),
                    None => toggle_system_master_mute(),
                };
                entry.outcome = match res {
                    Ok(is_muted) => Ok(if is_muted {
                        "Ses Kapalı".to_owned()
                    } else {
                        "Ses Açık".to_owned()
                    }),
                    Err(err) => {
                        warn!(error = %err, "assistant volume_mute failed");
                        Err(format!("Ses susturma değiştirilemedi: {err}"))
                    }
                };
            }
            AssistantAction::MediaControl { command } => {
                let (ok_label, err_label) = match command {
                    AssistantMediaCommand::Play => (
                        "Medya · Oynat",
                        "Medya oynatma komutu gönderilemedi.",
                    ),
                    AssistantMediaCommand::Pause => (
                        "Medya · Duraklat",
                        "Medya duraklatma komutu gönderilemedi.",
                    ),
                    AssistantMediaCommand::Next => (
                        "Medya · Sonraki",
                        "Sonraki parça komutu gönderilemedi.",
                    ),
                    AssistantMediaCommand::Previous => (
                        "Medya · Önceki",
                        "Önceki parça komutu gönderilemedi.",
                    ),
                };
                entry.outcome = send_media_transport_key(*command)
                    .map(|()| ok_label.to_owned())
                    .map_err(|_| err_label.to_owned());
            }
            AssistantAction::LauncherAdd { query } => match resolve_app_shortcut(query) {
                None => {
                    entry.outcome = Err(format!("'{query}' uygulaması bilgisayarda bulunamadı."));
                }
                Some(path) => {
                    entry.resolved_launcher_add_path = Some(path);
                }
            },
            AssistantAction::LauncherOpen { query } => {
                let needle = fold_turkish_lower(query);
                let pinned = launcher_slots
                    .iter()
                    .flatten()
                    .find(|app| {
                        let nf = fold_turkish_lower(&app.name);
                        nf == needle || nf.contains(&needle)
                    })
                    .map(|app| (app.name.clone(), PathBuf::from(&app.path)));
                let resolved = pinned.or_else(|| {
                    resolve_app_shortcut(query).map(|p| {
                        let p_str = p.to_string_lossy().into_owned();
                        (launcher_app_name_from_path(&p_str), p)
                    })
                });
                entry.outcome = match resolved {
                    None => Err(format!("'{query}' uygulaması bulunamadı.")),
                    Some((label, target_path)) => match launch_target_path(&target_path) {
                        Ok(()) => Ok(format!("Açıldı · {label}")),
                        Err(err) => {
                            warn!(
                                path = %target_path.display(),
                                error = %err,
                                "assistant launcher_open failed"
                            );
                            Err(format!("'{label}' başlatılamadı: {err}"))
                        }
                    },
                };
            }
            AssistantAction::ShelfAdd { path } => match resolve_user_path(path) {
                None => {
                    entry.outcome = Err(format!("'{path}' yolu veya dosyası bulunamadı."));
                }
                Some(resolved) => {
                    let file_name = resolved
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| resolved.to_string_lossy().into_owned());
                    if existing_shelf_paths.iter().any(|p| p == &resolved) {
                        entry.outcome = Ok(format!("Raf · {file_name} (Ekli)"));
                    } else {
                        let meta = std::fs::metadata(&resolved);
                        let is_dir = meta
                            .as_ref()
                            .map(|m| m.is_dir())
                            .unwrap_or_else(|_| resolved.is_dir());
                        let size_bytes = if is_dir {
                            0
                        } else {
                            meta.map(|m| m.len()).unwrap_or(0)
                        };
                        let item = ShelfItem {
                            id: next_shelf_id,
                            path: resolved,
                            file_name: file_name.clone(),
                            size_bytes,
                            is_dir,
                        };
                        next_shelf_id = next_shelf_id.saturating_add(1);
                        entry.resolved_shelf_add_item = Some(item);
                        entry.outcome = Ok(format!("Raf · +{file_name}"));
                    }
                }
            },
            AssistantAction::BrightnessSet { level, delta } => {
                let target = if let Some(abs) = level {
                    *abs
                } else if let Some(d) = delta {
                    let cur = ctrl_snap.brightness.unwrap_or(50);
                    apply_brightness_delta(cur, *d)
                } else {
                    50
                };
                match set_brightness(target) {
                    Ok(applied) => {
                        ctrl_snap.brightness = Some(applied);
                        entry.updated_brightness = Some(applied);
                        entry.outcome = Ok(format!("Parlaklık %{applied}"));
                    }
                    Err(err) => entry.outcome = Err(err),
                }
            }
            AssistantAction::WifiSet { enabled } => {
                let target = enabled.unwrap_or(!ctrl_snap.wifi_enabled.unwrap_or(false));
                match set_wifi_enabled(target) {
                    Ok(next) => {
                        ctrl_snap.wifi_enabled = Some(next);
                        entry.updated_wifi = Some(next);
                        entry.outcome = Ok(if next {
                            "Wi-Fi Açık".to_owned()
                        } else {
                            "Wi-Fi Kapalı".to_owned()
                        });
                    }
                    Err(err) => entry.outcome = Err(err),
                }
            }
            AssistantAction::BluetoothSet { enabled } => {
                let target = enabled.unwrap_or(!ctrl_snap.bluetooth_enabled.unwrap_or(false));
                match set_bluetooth_enabled(target) {
                    Ok(next) => {
                        ctrl_snap.bluetooth_enabled = Some(next);
                        entry.updated_bluetooth = Some(next);
                        entry.outcome = Ok(if next {
                            "Bluetooth Açık".to_owned()
                        } else {
                            "Bluetooth Kapalı".to_owned()
                        });
                    }
                    Err(err) => entry.outcome = Err(err),
                }
            }
            AssistantAction::NightLightSet { enabled } => {
                let target = enabled.unwrap_or(!ctrl_snap.night_light_enabled.unwrap_or(false));
                match set_night_light_enabled(target) {
                    Ok(next) => {
                        ctrl_snap.night_light_enabled = Some(next);
                        entry.updated_night_light = Some(next);
                        entry.outcome = Ok(if next {
                            "Gece Işığı Açık".to_owned()
                        } else {
                            "Gece Işığı Kapalı".to_owned()
                        });
                    }
                    Err(err) => entry.outcome = Err(err),
                }
            }
            AssistantAction::PowerModeSet { mode } => match set_power_mode(*mode) {
                Ok(applied) => {
                    ctrl_snap.power_mode = applied;
                    entry.updated_power_mode = Some(applied);
                    entry.outcome = Ok(format!("Güç · {}", applied.label_tr()));
                }
                Err(err) => entry.outcome = Err(err),
            },
            _ => {}
        }
        results.push(entry);
    }
    results
}

fn run_app(
    paths: AppPaths,
    recovered_tdr: bool,
) -> Result<AppExitAction, UiError> {
    let process_started_at = Instant::now();
    info!(
        config_path = %paths.config_path.display(),
        logs_dir = %paths.logs_dir.display(),
        recovered_tdr,
        "starting VeilX Desktop Overlay"
    );

    let mut config = AppConfig::load_or_default(&paths.config_path);
    sync_autostart_with_config(config.autostart);

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(UiError::RuntimeInit)?;

    // Configure Slint's winit backend: the main overlay is frameless, transparent, topmost, and
    // non-activating, whereas the lazily created external `SettingsWindow` is opaque, normal,
    // and focusable so keyboard inputs (`LineEdit`) work reliably.
    // Force WGPU `PowerPreference::LowPower` (prefer integrated iGPU) and strip unnecessary
    // `MAPPABLE_PRIMARY_BUFFERS` to eliminate dGPU warnings and GPU spikes on hybrid systems.
    let wgpu_cfg = build_low_power_wgpu_configuration(&runtime);
    let creating_overlay_window = Arc::new(AtomicBool::new(true));
    let overlay_flag_for_hook = Arc::clone(&creating_overlay_window);
    let backend = i_slint_backend_winit::Backend::builder()
        .request_graphics_api(i_slint_core::graphics::RequestedGraphicsAPI::WGPU30(
            wgpu_cfg,
        ))
        .with_window_attributes_hook(move |attrs| {
            if overlay_flag_for_hook.load(Ordering::Acquire) {
                attrs
                    .with_transparent(true)
                    .with_decorations(false)
                    .with_resizable(false)
                    .with_window_level(winit::window::WindowLevel::AlwaysOnTop)
                    .with_active(false)
            } else {
                attrs
                    .with_transparent(false)
                    .with_decorations(false)
                    .with_resizable(false)
                    .with_window_level(winit::window::WindowLevel::Normal)
                    .with_active(true)
            }
        })
        .build()?;
    slint::platform::set_platform(Box::new(backend))?;

    // Build central FSM from config and initialize channel topology.
    let state_machine = StateMachine::with_config(&config);
    let state_rx_hover = state_machine.subscribe_state();
    let state_rx_attach = state_machine.subscribe_state();
    let state_rx_stats = state_machine.subscribe_state();
    let state_rx_fps = state_machine.subscribe_state();
    let state_rx_monitor = state_machine.subscribe_state();
    let game_pid_rx_fps = state_machine.subscribe_game_pid();
    let mut state_rx_ui = state_machine.subscribe_state();
    let mut stats_rx_ui = state_machine.subscribe_stats();
    let mut clipboard_rx_ui = state_machine.subscribe_clipboard();
    let clipboard_rx_copy = state_machine.subscribe_clipboard();
    let mut timer_rx_ui = state_machine.subscribe_timer();
    let mut weather_rx_ui = state_machine.subscribe_weather();
    let weather_rx_widgets = state_machine.subscribe_weather();
    let config_rx_weather = state_machine.subscribe_config();
    let mut config_rx_clock = state_machine.subscribe_config();
    let mut state_rx_clock = state_machine.subscribe_state();
    let mut target_monitor_rx_ui = state_machine.subscribe_target_monitor();
    let target_monitor_rx_settings = state_machine.subscribe_target_monitor();
    let mut monitors_rx_ui = state_machine.subscribe_monitors();
    let monitors_rx_settings = state_machine.subscribe_monitors();
    let mut event_rx_ui = state_machine.subscribe_events();
    let mut shelf_rx_ui = state_machine.subscribe_shelf();
    let shelf_rx_drag = state_machine.subscribe_shelf();
    let shelf_rx_deck = state_machine.subscribe_shelf();
    let cmd_rx_smtc = state_machine.subscribe_commands();
    let cmd_rx_audio = state_machine.subscribe_commands();
    let cmd_rx_stats = state_machine.subscribe_commands();
    let cmd_rx_weather = state_machine.subscribe_commands();
    let cmd_rx_clipboard = state_machine.subscribe_commands();
    let cmd_rx_deck = state_machine.subscribe_commands();
    let cmd_tx = state_machine.command_sender();
    let (event_tx, event_rx_in) = mpsc::channel::<IslandEvent>(128);

    // Enumerate attached displays once at startup and seed the FSM.
    let initial_monitors = enumerate_monitors();
    info!(
        monitor_count = initial_monitors.len(),
        "enumerated physical display monitors"
    );
    if let Err(err) = event_tx.try_send(IslandEvent::MonitorsChanged(initial_monitors.clone())) {
        warn!(error = %err, "failed to enqueue initial MonitorsChanged event");
    }

    // Start OS/network services (PC Deck stays closed by default until DeckStart; ETW FPS stays idle until GameStrip+PID;
    // WeatherWatcher stays completely silent until Weather/ClockAndWeather is enabled).
    let smtc_handle = SmtcService::start(event_tx.clone(), cmd_rx_smtc)?;
    let audio_handle = AudioService::start(event_tx.clone(), cmd_rx_audio)?;
    let (stats_handle, weather_watcher, fps_watcher, clipboard_handle) = {
        let _rt_guard = runtime.enter();
        let stats = StatsService::start(state_rx_stats, event_tx.clone(), cmd_rx_stats)?;
        let weather = WeatherWatcher::start(config_rx_weather, event_tx.clone(), cmd_rx_weather)?;
        let fps = FpsWatcher::start(state_rx_fps, game_pid_rx_fps, event_tx.clone())?;
        let clipboard = ClipboardService::start(
            paths.clipboard_db_path.clone(),
            event_tx.clone(),
            cmd_rx_clipboard,
        )?;
        (stats, weather, fps, clipboard)
    };
    let hotkey_watcher = HotkeyWatcher::start(cmd_tx.clone(), &config.mic_mute_hotkey)?;
    let initial_mic_hotkey = hotkey_watcher.active_hotkey_label().map(str::to_owned);
    let (voice_trigger_tx, mut voice_trigger_rx) = mpsc::channel::<()>(16);
    let voice_trigger_watcher =
        VoiceTriggerWatcher::start(voice_trigger_tx, build_voice_trigger_config(&config.voice))?;

    let input_injector: Arc<dyn InputInjector> = Arc::new(Win32InputInjector::new());
    let deck_task = runtime.spawn(DeckController::run(
        input_injector,
        event_tx.clone(),
        cmd_tx.clone(),
        cmd_rx_deck,
        shelf_rx_deck,
    ));
    let fsm_task = runtime.spawn(state_machine.run(event_rx_in));

    // Create and schedule display of the fixed-canvas 500x230 Slint window on the STA UI thread.
    // `SettingsWindow` is NOT created at startup; it is instantiated lazily on demand.
    let app = IslandWindow::new()?;
    creating_overlay_window.store(false, Ordering::Release);
    app.set_active_tab(tab_to_index(config.default_tab));
    apply_config_to_island(&app, &config, DEFAULT_ACCENT_RGB);
    // Zero disk/shell I/O before `app.show()`: launcher icons and widget photos warm up off-thread.
    let _ = update_launcher_slots_model(&app, &config.launcher_slots);
    let initial_todos = TodoList::load_or_default(&paths.todos_path);
    apply_todo_list_to_island(&app, &initial_todos);
    apply_clock_snapshot_to_island(&app);
    let initial_widget_timers: [WidgetTimerRuntime; WIDGET_SLOT_COUNT] =
        std::array::from_fn(|i| WidgetTimerRuntime::new(config.widget_slots[i].timer_default_seconds));
    let initial_widget_photos: [Option<slint::Image>; WIDGET_SLOT_COUNT] =
        std::array::from_fn(|_| None);
    apply_widget_slots_to_island(&app, &config, &initial_widget_timers, &initial_widget_photos);
    sync_assistant_to_island(&app, &config);
    app.show()?;

    let overlay_controller = ExternalOverlayController::new(ExternalOverlayOptions {
        use_full_monitor_top: config.use_full_monitor_top,
        top_margin_logical: DEFAULT_TOP_MARGIN_LOGICAL,
        island_top_margin_px: config.appearance.effective_top_margin_px(),
        collapsed_wide: config.appearance.idle_display.uses_wide_collapsed(),
    });
    overlay_controller.set_notch_style(matches!(
        config.appearance.corner_style,
        CornerStyle::Notch
    ));
    let mut last_dpi_scale =
        resolve_target_monitor(&initial_monitors, &config.monitor_preference, None)
            .map(|m| m.dpi_scale);
    let is_dragging_out = Arc::new(AtomicBool::new(false));
    let island_hwnd = Arc::new(AtomicIsize::new(0));
    let anim_state = Arc::new(Mutex::new(UiAnimState {
        idle_eyes_enabled: config.appearance.idle_display.shows_eyes(),
        ..UiAnimState::default()
    }));
    let native_guards: Rc<RefCell<Option<NativeWindowGuards>>> = Rc::new(RefCell::new(None));
    let settings_window: Rc<RefCell<Option<SettingsWindow>>> = Rc::new(RefCell::new(None));
    let phone_share_state: Rc<RefCell<Option<PhoneShareState>>> = Rc::new(RefCell::new(None));
    let liquid_backdrop: Rc<RefCell<Option<LiquidBackdropWindow>>> = Rc::new(RefCell::new(None));
    let voice_controller: Rc<RefCell<VoiceController>> = Rc::new(RefCell::new(VoiceController::new()));
    let restart_after_tdr: Rc<RefCell<bool>> = Rc::new(RefCell::new(false));
    let pending_update_installer: Rc<RefCell<Option<PathBuf>>> = Rc::new(RefCell::new(None));

    // Forward tray menu clicks, Settings actions, & animation sync signals safely into the STA event loop.
    let (tray_msg_tx, mut tray_msg_rx) = mpsc::unbounded_channel::<TrayUiMessage>();
    {
        let power_tx = tray_msg_tx.clone();
        overlay_controller.set_power_status_callback(Arc::new(move || {
            let _ = power_tx.send(TrayUiMessage::PowerStatusChanged);
        }));
    }
    let gpu_reset_callback: Arc<dyn Fn(&'static str) + Send + Sync> = {
        let reset_tx = tray_msg_tx.clone();
        Arc::new(move |reason| {
            let _ = reset_tx.send(TrayUiMessage::GpuDeviceReset(reason));
        })
    };
    let mut gpu_reset_watcher = match GpuResetWatcher::start(Arc::clone(&gpu_reset_callback)) {
        Ok(watcher) => Some(watcher),
        Err(err) => {
            warn!(error = %err, "failed to start event-driven GpuResetWatcher; continuing with DWM refresh only");
            None
        }
    };
    {
        let menu_tx = tray_msg_tx.clone();
        MenuEvent::set_event_handler(Some(move |event: MenuEvent| {
            let _ = menu_tx.send(TrayUiMessage::MenuClicked(event.id().as_ref().to_owned()));
        }));
    }

    // Wire UI callbacks to veil-core commands and STA drag-out.
    wire_ui_callbacks(
        &app,
        cmd_tx.clone(),
        shelf_rx_drag,
        clipboard_rx_copy,
        Arc::clone(&is_dragging_out),
        Arc::clone(&island_hwnd),
        Arc::clone(&anim_state),
        tray_msg_tx.clone(),
        runtime.handle().clone(),
    );

    // Attach Win32 fixed-canvas overlay, OLE drop target, 60 Hz hover poller, fullscreen watcher,
    // and system tray icon once the winit window is realized on the STA thread, then drive UI loop.
    let audio_mic_muted_shared = Arc::new(AtomicBool::new(false));
    let audio_mic_muted_events = Arc::clone(&audio_mic_muted_shared);
    {
        let app_weak = app.as_weak();
        let guards_cell = Rc::clone(&native_guards);
        let settings_cell = Rc::clone(&settings_window);
        let phone_share_cell = Rc::clone(&phone_share_state);
        let liquid_backdrop_cell = Rc::clone(&liquid_backdrop);
        let voice_cell = Rc::clone(&voice_controller);
        let voice_reject_timer = Timer::default();
        let eye_mood_reset_timer = Timer::default();
        let answer_auto_close_timer = Timer::default();
        let follow_up_safety_timer = Timer::default();
        let assistant_turn_id = Arc::new(AtomicU64::new(1));
        let mut answer_hovered = false;
        let mut answer_shown_at: Option<Instant> = None;
        let mut answer_close_pending = false;
        let mut active_assistant_from_voice = false;
        let mut follow_up_context: Option<FollowUpContext> = None;
        let mut follow_up_depth: u8 = 0;
        let mut last_user_prompt = String::new();
        let mut active_voice_session_open = false;
        let mut awaiting_follow_up_voice = false;
        let mut fullscreen_hook_active = false;
        let mut gamestrip_hook_active = false;
        let restart_after_tdr_loop = Rc::clone(&restart_after_tdr);
        let pending_update_installer_loop = Rc::clone(&pending_update_installer);
        let gpu_reset_cb_loop = Arc::clone(&gpu_reset_callback);
        let hwnd_for_loop = Arc::clone(&island_hwnd);
        let anim_for_loop = Arc::clone(&anim_state);
        let controller_for_settings = overlay_controller.clone();
        let attach_ctx = AttachContext {
            event_tx: event_tx.clone(),
            state_rx_hover,
            state_rx_attach,
            overlay_controller: overlay_controller.clone(),
            config: config.clone(),
            initial_monitors: initial_monitors.clone(),
            is_dragging_out: Arc::clone(&is_dragging_out),
            anim_state: Arc::clone(&anim_state),
            hotkey_watcher,
            voice_trigger_watcher,
            island_hwnd: Arc::clone(&island_hwnd),
        };
        let fallback_monitors = initial_monitors;
        let mut active_mic_hotkey = initial_mic_hotkey;
        let mut settings_generation: u64 = 0;
        let mut phone_share_generation: u64 = 0;
        let mut cached_shelf_items: Vec<ShelfItem> = Vec::new();
        let mut last_album_accent_rgb = DEFAULT_ACCENT_RGB;
        let (mut last_custom_accent_hex, mut last_custom_accent_alpha) =
            match &config.appearance.accent_mode {
                AccentMode::Custom { hex, alpha } => (hex.clone(), *alpha),
                _ => ("#38BDF8".to_owned(), DEFAULT_ACCENT_ALPHA),
            };
        let mut cached_clipboard_items: Vec<ClipboardItem> = Vec::new();
        let mut active_clipboard_filter: i32 = 0;
        let mut cached_weather_results: Vec<WeatherLocationCandidate> = Vec::new();
        let mut weather_search_generation: u64 = 0;
        let mut todo_list = initial_todos;
        let mut widget_timers = initial_widget_timers;
        let widget_timer_tick = Timer::default();
        let mut widget_timer_tick_running = false;
        let sys_stats_reader = Arc::new(Mutex::new(SystemStatsReader::new()));
        let widget_stats_inflight = Arc::new(AtomicBool::new(false));
        let mut last_sys_stats = SystemStatsSnapshot::default();
        let mut last_power_info = SystemPowerInfo::default();
        let mut island_widgets_active = false;
        let mut settings_widgets_active = false;
        let widget_stats_timer = Timer::default();
        let mut widget_stats_timer_running = false;
        let mut cached_widget_photos = initial_widget_photos;
        let mut update_ui_state = UpdateUiState::default();
        let initial_assistant_profile = config
            .assistant
            .active_profile()
            .cloned()
            .unwrap_or_else(AssistantProfile::default_neutral);
        let mut assistant_draft_kind = initial_assistant_profile.provider_kind;
        let mut assistant_draft_preset = initial_assistant_profile.provider_preset;
        let mut active_assistant_request_id: u64 = 0;
        let mut assistant_scan_id: u64 = 0;
        let mut assistant_scanning = false;
        let mut assistant_discovered_models: Vec<String> = Vec::new();
        let mut assistant_scan_message = String::new();
        let mut assistant_test_id: u64 = 0;
        let mut assistant_test_status: i32 = 0;
        let mut assistant_test_message = String::new();
        let mut last_controls_snapshot = ControlsSnapshot::default();
        let mut controls_tab_active = false;
        let controls_sync_timer = Timer::default();
        let controls_sync_inflight = Arc::new(AtomicBool::new(false));
        let controls_error_timer = Timer::default();
        let brightness_pending = Arc::new(AtomicI32::new(-1));
        let brightness_worker_active = Arc::new(AtomicBool::new(false));
        let volume_pending = Arc::new(AtomicI32::new(-1));
        let volume_worker_active = Arc::new(AtomicBool::new(false));
        let mut last_brightness_interact: Option<Instant> = None;
        let mut last_volume_interact: Option<Instant> = None;
        enum ControlsWorkerCmd {
            RefreshFast,
            RefreshRadios { need_brightness_fallback: bool },
            ToggleWifi { target: bool, prev: bool },
            ToggleBluetooth { target: bool, prev: bool },
            ToggleNightLight { target: bool, prev: bool },
            OpenFocusSettings,
            SetPowerMode { target: PowerMode, prev: PowerMode },
        }
        let (controls_worker_tx, mut controls_worker_rx) =
            mpsc::unbounded_channel::<ControlsWorkerCmd>();
        {
            let tx_out = tray_msg_tx.clone();
            let sync_inflight = Arc::clone(&controls_sync_inflight);
            runtime.handle().spawn_blocking(move || {
                while let Some(cmd) = controls_worker_rx.blocking_recv() {
                    match cmd {
                        ControlsWorkerCmd::RefreshFast => {
                            let fast = read_fast_controls_snapshot();
                            sync_inflight.store(false, Ordering::Release);
                            let _ = tx_out.send(TrayUiMessage::ControlsFastSnapshotLoaded(fast));
                        }
                        ControlsWorkerCmd::RefreshRadios {
                            need_brightness_fallback,
                        } => {
                            let (wifi, bluetooth) = read_radio_states();
                            let brightness_fallback = if need_brightness_fallback {
                                read_brightness()
                            } else {
                                None
                            };
                            let _ = tx_out.send(TrayUiMessage::ControlsRadiosLoaded {
                                wifi,
                                bluetooth,
                                brightness_fallback,
                            });
                        }
                        ControlsWorkerCmd::ToggleWifi { target, prev } => {
                            let msg = match set_wifi_enabled(target) {
                                Ok(applied) => {
                                    let (wifi, bluetooth) = read_radio_states();
                                    TrayUiMessage::ControlsActionResult {
                                        error: None,
                                        wifi: Some(wifi.unwrap_or(applied)),
                                        bluetooth,
                                        night_light: None,
                                        focus: None,
                                        power_mode: None,
                                    }
                                }
                                Err(err) => {
                                    warn!(error = %err, "controls toggle wifi failed");
                                    TrayUiMessage::ControlsActionResult {
                                        error: Some(err),
                                        wifi: Some(prev),
                                        bluetooth: None,
                                        night_light: None,
                                        focus: None,
                                        power_mode: None,
                                    }
                                }
                            };
                            let _ = tx_out.send(msg);
                        }
                        ControlsWorkerCmd::ToggleBluetooth { target, prev } => {
                            let msg = match set_bluetooth_enabled(target) {
                                Ok(applied) => {
                                    let (wifi, bluetooth) = read_radio_states();
                                    TrayUiMessage::ControlsActionResult {
                                        error: None,
                                        wifi,
                                        bluetooth: Some(bluetooth.unwrap_or(applied)),
                                        night_light: None,
                                        focus: None,
                                        power_mode: None,
                                    }
                                }
                                Err(err) => {
                                    warn!(error = %err, "controls toggle bluetooth failed");
                                    TrayUiMessage::ControlsActionResult {
                                        error: Some(err),
                                        wifi: None,
                                        bluetooth: Some(prev),
                                        night_light: None,
                                        focus: None,
                                        power_mode: None,
                                    }
                                }
                            };
                            let _ = tx_out.send(msg);
                        }
                        ControlsWorkerCmd::ToggleNightLight { target, prev } => {
                            let msg = match set_night_light_enabled(target) {
                                Ok(applied) => TrayUiMessage::ControlsActionResult {
                                    error: None,
                                    wifi: None,
                                    bluetooth: None,
                                    night_light: Some(applied),
                                    focus: None,
                                    power_mode: None,
                                },
                                Err(err) => {
                                    warn!(error = %err, "controls toggle night light failed");
                                    TrayUiMessage::ControlsActionResult {
                                        error: Some(err),
                                        wifi: None,
                                        bluetooth: None,
                                        night_light: Some(prev),
                                        focus: None,
                                        power_mode: None,
                                    }
                                }
                            };
                            let _ = tx_out.send(msg);
                        }
                        ControlsWorkerCmd::OpenFocusSettings => {
                            if let Err(err) = open_focus_settings() {
                                warn!(error = %err, "failed to open Windows notifications/focus settings");
                                let _ = tx_out.send(TrayUiMessage::ControlsActionResult {
                                    error: Some(err),
                                    wifi: None,
                                    bluetooth: None,
                                    night_light: None,
                                    focus: None,
                                    power_mode: None,
                                });
                            }
                        }
                        ControlsWorkerCmd::SetPowerMode { target, prev } => {
                            let msg = match set_power_mode(target) {
                                Ok(applied) => TrayUiMessage::ControlsActionResult {
                                    error: None,
                                    wifi: None,
                                    bluetooth: None,
                                    night_light: None,
                                    focus: None,
                                    power_mode: Some(applied),
                                },
                                Err(err) => {
                                    warn!(error = %err, "controls set power mode failed");
                                    TrayUiMessage::ControlsActionResult {
                                        error: Some(err),
                                        wifi: None,
                                        bluetooth: None,
                                        night_light: None,
                                        focus: None,
                                        power_mode: Some(prev),
                                    }
                                }
                            };
                            let _ = tx_out.send(msg);
                        }
                    }
                }
            });
        }
        let mut notification_store = NotificationStore::new();
        let mut audio_tab_active = false;
        let mut audio_speakers: Vec<AudioDeviceInfo> = Vec::new();
        let mut audio_mics: Vec<AudioDeviceInfo> = Vec::new();
        let audio_meter_stop = Arc::new(AtomicBool::new(true));
        let audio_meter_gen = Arc::new(AtomicU64::new(0));
        let audio_mic_muted_flag = Arc::clone(&audio_mic_muted_shared);
        let audio_loopback_session: Arc<Mutex<Option<MicLoopbackSession>>> =
            Arc::new(Mutex::new(None));
        let audio_loopback_running_flag = Arc::new(AtomicBool::new(false));
        let mut audio_loopback_active = false;
        let audio_feedback_timer = Timer::default();
        let cached_sample_media: Rc<RefCell<Option<CachedSampleMedia>>> =
            Rc::new(RefCell::new(None));
        let mut last_lazy_weather_fetch: Option<Instant> = None;
        let mut last_weather_cache_at: Option<Instant> = None;
        let weather_rx_loop = weather_rx_widgets;
        let event_tx_for_widgets = event_tx.clone();
        let transparency_save_timer = Timer::default();
        let mut transparency_save_pending = false;
        let tray_cmd_tx = cmd_tx.clone();
        let tray_paths = paths.clone();
        let loop_msg_tx = tray_msg_tx.clone();
        let rt_handle_for_loop = runtime.handle().clone();
        let local_llm_dir = default_llm_models_dir();
        let local_llm_manager = Arc::new(LocalLlmManager::new(build_local_llm_manager_config(
            &local_llm_dir,
            &config.assistant.local_llm,
            &rt_handle_for_loop,
        )));
        let mut local_llm_ui = LocalLlmUiState::default();

        slint::spawn_local(async move {
            let Some(ui) = app_weak.upgrade() else {
                return;
            };
            match attach_native_window(&ui, attach_ctx).await {
                Ok(guards) => {
                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                    *guards_cell.borrow_mut() = Some(guards);
                    sync_liquid_backdrop(
                        &liquid_backdrop_cell,
                        &config,
                        hwnd_for_loop.load(Ordering::Relaxed),
                        &controller_for_settings,
                        &gpu_reset_cb_loop,
                    );
                    if config.voice.enabled {
                        voice_cell.borrow_mut().request_sync(
                            &config,
                            &rt_handle_for_loop,
                            loop_msg_tx.clone(),
                            VoiceSyncStatusTarget::Silent,
                            None,
                        );
                    }
                    if let Some(ui_init) = app_weak.upgrade() {
                        sync_quick_links_to_island(&ui_init, &config.quick_links);
                        sync_notifications_to_island(&ui_init, &notification_store);
                    }
                    info!("VeilX fixed-canvas overlay & system tray initialized");

                    // One-shot cold-start warmup strictly off the UI thread so the first hover
                    // after Windows boot never pays cold COM / Radio / LCD / icon / photo I/O cost.
                    {
                        let warm_tx = loop_msg_tx.clone();
                        let warm_stats_reader = Arc::clone(&sys_stats_reader);
                        let warm_launcher_paths: Vec<String> = config
                            .launcher_slots
                            .iter()
                            .flatten()
                            .map(|entry| entry.path.clone())
                            .collect();
                        let warm_photo_slots: Vec<(usize, String)> = config
                            .widget_slots
                            .iter()
                            .enumerate()
                            .filter(|(_, slot)| slot.kind == WidgetKind::Photo)
                            .filter_map(|(idx, slot)| {
                                slot.photo_path.as_ref().map(|p| (idx, p.clone()))
                            })
                            .collect();
                        rt_handle_for_loop.spawn_blocking(move || {
                            let controls = read_controls_snapshot();
                            let power = read_system_power_status();
                            let sys_stats = match warm_stats_reader.lock() {
                                Ok(mut guard) => guard.sample(),
                                Err(poisoned) => poisoned.into_inner().sample(),
                            };
                            let launcher_icons = warm_launcher_paths
                                .into_iter()
                                .map(|path| {
                                    let icon = extract_file_icon_rgba(Path::new(&path));
                                    (path, icon)
                                })
                                .collect();
                            let widget_photos = warm_photo_slots
                                .into_iter()
                                .filter_map(|(slot, path)| {
                                    decode_widget_photo_rgba(Path::new(&path))
                                        .map(|(w, h, rgba)| (slot, w, h, rgba))
                                })
                                .collect();
                            let _ = warm_tx.send(TrayUiMessage::ColdStartWarmed {
                                controls,
                                power,
                                sys_stats,
                                launcher_icons,
                                widget_photos,
                            });
                        });
                    }
                }
                Err(err) => {
                    error!(error = %err, "failed to attach native Win32/OLE/tray guards");
                    let _ = slint::quit_event_loop();
                    return;
                }
            }

            let snapshot_monitors = || -> Vec<MonitorInfo> {
                let live = monitors_rx_settings.borrow().clone();
                if live.is_empty() {
                    fallback_monitors.clone()
                } else {
                    live
                }
            };

            let sync_all_views = |cfg: &AppConfig,
                                  hotkey: Option<&str>,
                                  monitors: &[MonitorInfo],
                                  album_rgb: [u8; 3],
                                  custom_hex: &str,
                                  overwrite_hex_input: bool| {
                let ui_opt = app_weak.upgrade();
                if let Some(ui) = ui_opt.as_ref() {
                    apply_config_to_island(ui, cfg, album_rgb);
                }
                if let Some(settings_win) = settings_cell.borrow().as_ref() {
                    let preview_rgb = resolve_preview_album_rgb(
                        ui_opt.as_ref(),
                        album_rgb,
                        cached_sample_media.borrow().as_ref(),
                    );
                    sync_config_to_settings_window(
                        settings_win,
                        cfg,
                        hotkey,
                        monitors,
                        preview_rgb,
                        custom_hex,
                        overwrite_hex_input,
                    );
                }
                if let Some(share_state) = phone_share_cell.borrow().as_ref() {
                    sync_surface_to_phone_share_window(&share_state.window, cfg);
                }
            };

            while let Some(msg) = tray_msg_rx.recv().await {
                let msg_started = Instant::now();
                let msg_kind = msg.kind_name();
                match msg {
                    TrayUiMessage::DeckRunningChanged(running) => {
                        if let Some(guards) = guards_cell.borrow_mut().as_mut() {
                            if let Some(tray) = guards.system_tray.as_mut() {
                                tray.set_deck_running(running);
                            }
                        }
                    }
                    TrayUiMessage::SyncAnimations => {
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                        }
                    }
                    TrayUiMessage::EyeIdleBlinkTick => {
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            guards.timers.handle_idle_blink_tick(
                                &app_weak,
                                &anim_for_loop,
                                &loop_msg_tx,
                            );
                        }
                    }
                    TrayUiMessage::EyeMoodResetToIdle => {
                        let should_reset = {
                            let anim = lock_anim(&anim_for_loop);
                            matches!(anim.eye_mood, EyeMood::Success | EyeMood::Error)
                        };
                        if should_reset {
                            lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_eye_mood(EyeMood::Idle.to_index());
                                ui.set_eye_anim_phase(0.0);
                            }
                            if let Some(guards) = guards_cell.borrow().as_ref() {
                                guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                            }
                        }
                    }
                    TrayUiMessage::EyeErrorAnimFinished => {
                        let is_error = lock_anim(&anim_for_loop).eye_mood == EyeMood::Error;
                        if is_error {
                            eye_mood_reset_timer.stop();
                            lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_eye_mood(EyeMood::Idle.to_index());
                                ui.set_eye_anim_phase(0.0);
                            }
                            if let Some(guards) = guards_cell.borrow().as_ref() {
                                guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                            }
                        }
                    }
                    TrayUiMessage::AssistantAnswerHoverChanged(hovered) => {
                        answer_hovered = hovered;
                        if awaiting_follow_up_voice {
                            continue;
                        }
                        if hovered {
                            answer_auto_close_timer.stop();
                        } else if let Some(shown_at) = answer_shown_at {
                            let elapsed = shown_at.elapsed();
                            let delay = if answer_close_pending
                                || elapsed >= ASSISTANT_ANSWER_AUTO_CLOSE_DURATION
                            {
                                ASSISTANT_ANSWER_HOVER_GRACE_DURATION
                            } else {
                                ASSISTANT_ANSWER_AUTO_CLOSE_DURATION
                                    .saturating_sub(elapsed)
                                    .max(ASSISTANT_ANSWER_HOVER_GRACE_DURATION)
                            };
                            let close_tx = loop_msg_tx.clone();
                            answer_auto_close_timer.start(
                                TimerMode::SingleShot,
                                delay,
                                move || {
                                    let _ = close_tx.send(TrayUiMessage::AssistantAnswerAutoClose);
                                },
                            );
                        }
                    }
                    TrayUiMessage::AssistantAnswerAutoClose => {
                        if awaiting_follow_up_voice {
                            continue;
                        }
                        if answer_hovered {
                            answer_close_pending = true;
                        } else {
                            answer_shown_at = None;
                            answer_close_pending = false;
                            let _ =
                                tray_cmd_tx.try_send(IslandCommand::SetAssistantAnswerPill(false));
                        }
                    }
                    TrayUiMessage::AssistantAnswerDismiss
                    | TrayUiMessage::AssistantCancelRequested => {
                        // Bump turn & request IDs FIRST so any in-flight STT/LLM reply is
                        // strictly ignored and zero stale actions can ever execute.
                        assistant_turn_id.fetch_add(1, Ordering::AcqRel);
                        active_assistant_request_id = active_assistant_request_id.wrapping_add(1);
                        let _ = voice_cell.borrow().cancel_active_session();
                        voice_reject_timer.stop();
                        eye_mood_reset_timer.stop();
                        answer_auto_close_timer.stop();
                        follow_up_safety_timer.stop();
                        answer_shown_at = None;
                        answer_hovered = false;
                        answer_close_pending = false;
                        active_assistant_from_voice = false;
                        follow_up_context = None;
                        follow_up_depth = 0;
                        active_voice_session_open = false;
                        awaiting_follow_up_voice = false;
                        let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                        let _ = tray_cmd_tx.try_send(IslandCommand::SetAssistantAnswerPill(false));
                        lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_assistant_loading(false);
                            ui.set_voice_ui_state(0);
                            ui.set_voice_status_text(SharedString::from(""));
                            ui.set_eye_mood(EyeMood::Idle.to_index());
                            ui.set_eye_anim_phase(0.0);
                        }
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                        }
                    }
                    TrayUiMessage::FollowUpListenTimedOut => {
                        if !awaiting_follow_up_voice {
                            continue;
                        }
                        let _ = voice_cell.borrow().cancel_active_session();
                        follow_up_context = None;
                        follow_up_depth = 0;
                        active_voice_session_open = false;
                        awaiting_follow_up_voice = false;
                        answer_shown_at = None;
                        answer_close_pending = false;
                        let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                        let _ = tray_cmd_tx.try_send(IslandCommand::SetAssistantAnswerPill(false));
                        lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_voice_ui_state(0);
                            ui.set_voice_status_text(SharedString::from(""));
                            ui.set_eye_mood(EyeMood::Idle.to_index());
                            ui.set_eye_anim_phase(0.0);
                        }
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                        }
                    }
                    TrayUiMessage::SyncLiquidBackdrop => {
                        sync_liquid_backdrop(
                            &liquid_backdrop_cell,
                            &config,
                            hwnd_for_loop.load(Ordering::Relaxed),
                            &controller_for_settings,
                            &gpu_reset_cb_loop,
                        );
                    }
                    TrayUiMessage::GpuDeviceReset(reason) => {
                        if *restart_after_tdr_loop.borrow() {
                            continue;
                        }
                        let hwnd = hwnd_for_loop.load(Ordering::Acquire);
                        refresh_dwm_transparent_frame(hwnd);
                        if let Some(ui) = app_weak.upgrade() {
                            ui.window().request_redraw();
                        }

                        let now_secs = current_unix_secs();
                        let last_stamp = read_tdr_restart_stamp(&tray_paths.tdr_stamp_path);
                        let uptime_secs = process_started_at.elapsed().as_secs();
                        if is_tdr_restart_allowed(now_secs, last_stamp, recovered_tdr, uptime_secs)
                        {
                            write_tdr_restart_stamp(&tray_paths.tdr_stamp_path, now_secs);
                            warn!(
                                reason,
                                "GPU driver reset (TDR) detected; scheduling clean VeilX self-restart"
                            );
                            *restart_after_tdr_loop.borrow_mut() = true;
                            let _ = slint::quit_event_loop();
                        } else {
                            warn!(
                                reason,
                                uptime_secs,
                                "GPU driver reset (TDR) detected within 30s restart cooldown; skipping self-restart and relying on DWM refresh"
                            );
                        }
                    }
                    TrayUiMessage::SyncMonitors => {
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::AlbumAccentChanged(rgb) => {
                        last_album_accent_rgb = rgb;
                        let monitors = snapshot_monitors();
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            let mut sample_slot = cached_sample_media.borrow_mut();
                            apply_media_preview_to_settings(
                                settings_win,
                                app_weak.upgrade().as_ref(),
                                &mut sample_slot,
                            );
                        }
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::OpenSettings => {
                        let monitors = snapshot_monitors();
                        let target_monitor = target_monitor_rx_settings
                            .borrow()
                            .clone()
                            .or_else(|| {
                                resolve_target_monitor(
                                    &monitors,
                                    &config.monitor_preference,
                                    None,
                                )
                                .cloned()
                            });
                        settings_generation = settings_generation.wrapping_add(1);
                        let ui_snap = app_weak.upgrade();
                        let preview_rgb = {
                            let has_live_cover = ui_snap
                                .as_ref()
                                .is_some_and(|u| u.get_has_media() && u.get_has_media_cover());
                            if has_live_cover {
                                last_album_accent_rgb
                            } else {
                                let mut sample_slot = cached_sample_media.borrow_mut();
                                sample_slot
                                    .get_or_insert_with(CachedSampleMedia::generate)
                                    .accent_rgb
                            }
                        };
                        open_or_focus_settings_window(
                            &settings_cell,
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            preview_rgb,
                            &last_custom_accent_hex,
                            target_monitor,
                            loop_msg_tx.clone(),
                        );
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            let weather_snap = weather_rx_loop.borrow().clone();
                            sync_live_preview_to_settings_window(
                                settings_win,
                                &config,
                                &todo_list,
                                weather_snap.as_ref(),
                                last_power_info,
                                &widget_timers,
                                last_sys_stats,
                                &cached_widget_photos,
                            );
                            spawn_power_refresh(&rt_handle_for_loop, &loop_msg_tx);
                            let mut sample_slot = cached_sample_media.borrow_mut();
                            apply_media_preview_to_settings(
                                settings_win,
                                ui_snap.as_ref(),
                                &mut sample_slot,
                            );
                            apply_update_state_to_settings(settings_win, &update_ui_state);
                            if let Some(active) = config.assistant.active_profile() {
                                assistant_draft_kind = active.provider_kind;
                                assistant_draft_preset = active.provider_preset;
                            }
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                Some((
                                    config
                                        .assistant
                                        .active_profile()
                                        .map(|p| p.base_url.as_str())
                                        .unwrap_or(""),
                                    config
                                        .assistant
                                        .active_profile()
                                        .map(|p| p.model.as_str())
                                        .unwrap_or(""),
                                )),
                            );
                            sync_voice_to_settings(
                                settings_win,
                                &config,
                                &voice_cell.borrow(),
                            );
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                            settings_widgets_active = settings_win.get_active_category() == 3;
                        } else {
                            settings_widgets_active = false;
                        }
                        sync_widget_stats_gating(
                            &config,
                            island_widgets_active,
                            settings_widgets_active,
                            &sys_stats_reader,
                            &widget_stats_inflight,
                            &last_sys_stats,
                            &widget_stats_timer,
                            &mut widget_stats_timer_running,
                            &app_weak,
                            &settings_cell,
                            &loop_msg_tx,
                            &rt_handle_for_loop,
                        );
                    }
                    TrayUiMessage::CloseSettings => {
                        settings_widgets_active = false;
                        sync_widget_stats_gating(
                            &config,
                            island_widgets_active,
                            settings_widgets_active,
                            &sys_stats_reader,
                            &widget_stats_inflight,
                            &last_sys_stats,
                            &widget_stats_timer,
                            &mut widget_stats_timer_running,
                            &app_weak,
                            &settings_cell,
                            &loop_msg_tx,
                            &rt_handle_for_loop,
                        );
                        if transparency_save_pending {
                            transparency_save_timer.stop();
                            transparency_save_pending = false;
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        }
                        close_and_schedule_drop_settings_window(
                            &settings_cell,
                            settings_generation,
                            loop_msg_tx.clone(),
                        );
                    }
                    TrayUiMessage::DropSettings(gen) => {
                        if gen == settings_generation {
                            settings_widgets_active = false;
                            *cached_sample_media.borrow_mut() = None;
                            cached_weather_results.clear();
                            cached_weather_results.shrink_to_fit();
                            assistant_discovered_models.clear();
                            assistant_discovered_models.shrink_to_fit();
                            sync_widget_stats_gating(
                                &config,
                                island_widgets_active,
                                settings_widgets_active,
                                &sys_stats_reader,
                                &widget_stats_inflight,
                                &last_sys_stats,
                                &widget_stats_timer,
                                &mut widget_stats_timer_running,
                                &app_weak,
                                &settings_cell,
                                &loop_msg_tx,
                                &rt_handle_for_loop,
                            );
                            let dropped = settings_cell.borrow_mut().take();
                            drop(dropped);
                            trim_process_working_set();
                        }
                    }
                    TrayUiMessage::ShelfItemsUpdated(items) => {
                        let missing_thumbs = if let Some(ui) = app_weak.upgrade() {
                            update_shelf_model(&ui, &items)
                        } else {
                            Vec::new()
                        };
                        if !missing_thumbs.is_empty() {
                            let tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || {
                                let decoded = missing_thumbs
                                    .into_iter()
                                    .map(|path| {
                                        let key = path.to_string_lossy().into_owned();
                                        let rgba = decode_shelf_thumbnail_rgba(&path);
                                        (key, rgba)
                                    })
                                    .collect();
                                let _ = tx.send(TrayUiMessage::ShelfThumbsDecoded(decoded));
                            });
                        }
                        let added_count = items.len().saturating_sub(cached_shelf_items.len());
                        let newest_name = items.first().map(|it| it.file_name.clone());
                        cached_shelf_items = items;
                        if added_count > 0 {
                            let body = match newest_name {
                                Some(name) if added_count == 1 => {
                                    format!("{name} rafa eklendi")
                                }
                                _ => format!("{added_count} dosya rafa eklendi"),
                            };
                            push_and_sync_notification(
                                &app_weak,
                                &mut notification_store,
                                "Raf güncellendi",
                                &body,
                                NotificationCategory::Shelf,
                            );
                        }

                        let is_open = phone_share_cell.borrow().is_some();
                        if is_open {
                            if cached_shelf_items.is_empty() {
                                close_and_schedule_drop_phone_share(
                                    &phone_share_cell,
                                    &app_weak,
                                    phone_share_generation,
                                    loop_msg_tx.clone(),
                                );
                            } else if let Some(state) = phone_share_cell.borrow().as_ref() {
                                if let Some(server) = state.server.as_ref() {
                                    let paths = cached_shelf_items
                                        .iter()
                                        .map(|item| item.path.clone())
                                        .collect();
                                    server.update_files(paths);
                                }
                                sync_files_to_phone_share_window(
                                    &state.window,
                                    &cached_shelf_items,
                                );
                            }
                        }
                    }
                    TrayUiMessage::ShelfThumbsDecoded(decoded) => {
                        SHELF_THUMB_CACHE.with(|cache_cell| {
                            let mut cache = cache_cell.borrow_mut();
                            for (key, rgba) in decoded {
                                cache.insert_rgba(key, rgba);
                            }
                        });
                        if let Some(ui) = app_weak.upgrade() {
                            let _ = update_shelf_model(&ui, &cached_shelf_items);
                        }
                    }
                    TrayUiMessage::TogglePhoneShare => {
                        if phone_share_cell.borrow().is_some() {
                            close_and_schedule_drop_phone_share(
                                &phone_share_cell,
                                &app_weak,
                                phone_share_generation,
                                loop_msg_tx.clone(),
                            );
                        } else if !cached_shelf_items.is_empty() {
                            let monitors = snapshot_monitors();
                            let target_monitor = target_monitor_rx_settings
                                .borrow()
                                .clone()
                                .or_else(|| {
                                    resolve_target_monitor(
                                        &monitors,
                                        &config.monitor_preference,
                                        None,
                                    )
                                    .cloned()
                                });
                            phone_share_generation = phone_share_generation.wrapping_add(1);
                            open_phone_share_window(
                                &phone_share_cell,
                                &app_weak,
                                &config,
                                &cached_shelf_items,
                                target_monitor,
                                phone_share_generation,
                                loop_msg_tx.clone(),
                            );
                        }
                    }
                    TrayUiMessage::ClosePhoneShare => {
                        close_and_schedule_drop_phone_share(
                            &phone_share_cell,
                            &app_weak,
                            phone_share_generation,
                            loop_msg_tx.clone(),
                        );
                    }
                    TrayUiMessage::DropPhoneShare(gen) => {
                        let should_drop = phone_share_cell
                            .borrow()
                            .as_ref()
                            .is_some_and(|st| st.generation == gen);
                        if should_drop {
                            let dropped = phone_share_cell.borrow_mut().take();
                            drop(dropped);
                        }
                    }
                    TrayUiMessage::MenuClicked(id) => {
                        let monitors = snapshot_monitors();
                        if handle_tray_menu_click(
                            &id,
                            &guards_cell,
                            &app_weak,
                            &settings_cell,
                            &tray_cmd_tx,
                            &loop_msg_tx,
                            &mut config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            &tray_paths,
                        ) {
                            break;
                        }
                    }
                    TrayUiMessage::SettingsToggleAutostart => {
                        let next_autostart = !config.autostart;
                        match set_autostart(next_autostart) {
                            Ok(()) => {
                                config.autostart = next_autostart;
                                save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                                if let Some(guards) = guards_cell.borrow_mut().as_mut() {
                                    if let Some(tray) = guards.system_tray.as_mut() {
                                        tray.set_autostart_checked(next_autostart);
                                    }
                                }
                            }
                            Err(err) => {
                                warn!(error = %err, "failed to update Windows autostart registry entry");
                            }
                        }
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsToggleHideFullscreen => {
                        config.hide_in_fullscreen = !config.hide_in_fullscreen;
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsToggleGameStrip => {
                        config.game_strip_in_fullscreen = !config.game_strip_in_fullscreen;
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsSelectMonitor(option_id) => {
                        let monitors = snapshot_monitors();
                        config.monitor_preference = monitor_preference_from_option_id(&option_id);
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsSelectMicHotkey(next_hotkey) => {
                        let canonical = HotkeySpec::parse(&next_hotkey)
                            .map(|spec| spec.label())
                            .unwrap_or(next_hotkey);
                        if let Some(guards) = guards_cell.borrow_mut().as_mut() {
                            if let Some(old_watcher) = guards.hotkey_watcher.take() {
                                old_watcher.stop();
                            }
                            match HotkeyWatcher::start(tray_cmd_tx.clone(), &canonical) {
                                Ok(new_watcher) => {
                                    active_mic_hotkey =
                                        new_watcher.active_hotkey_label().map(str::to_owned);
                                    guards.hotkey_watcher = Some(new_watcher);
                                }
                                Err(err) => {
                                    warn!(error = %err, hotkey = %canonical, "failed to start HotkeyWatcher for selected preset");
                                    active_mic_hotkey = None;
                                }
                            }
                            if let Some(tray) = guards.system_tray.as_mut() {
                                tray.set_mic_hotkey_label(active_mic_hotkey.as_deref());
                            }
                        }
                        config.mic_mute_hotkey = canonical;
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::ClipboardItemsUpdated(items) => {
                        cached_clipboard_items = items;
                        let (missing_images, missing_file_images) =
                            if let Some(ui) = app_weak.upgrade() {
                                update_clipboard_model(
                                    &ui,
                                    &cached_clipboard_items,
                                    active_clipboard_filter,
                                )
                            } else {
                                (Vec::new(), Vec::new())
                            };
                        if !missing_images.is_empty() || !missing_file_images.is_empty() {
                            let tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || {
                                let images = missing_images
                                    .into_iter()
                                    .map(|path| {
                                        let rgba = decode_clipboard_thumbnail_rgba(Path::new(&path));
                                        (path, rgba)
                                    })
                                    .collect();
                                let file_images = missing_file_images
                                    .into_iter()
                                    .map(|path| {
                                        let key = path.to_string_lossy().into_owned();
                                        let rgba = decode_shelf_thumbnail_rgba(&path);
                                        (key, rgba)
                                    })
                                    .collect();
                                let _ = tx.send(TrayUiMessage::ClipboardThumbsDecoded {
                                    images,
                                    file_images,
                                });
                            });
                        }
                    }
                    TrayUiMessage::ClipboardThumbsDecoded {
                        images,
                        file_images,
                    } => {
                        CLIPBOARD_THUMB_CACHE.with(|cell| {
                            let mut cache = cell.borrow_mut();
                            for (path, rgba) in images {
                                cache.insert_rgba(path, rgba);
                            }
                        });
                        CLIPBOARD_FILE_THUMB_CACHE.with(|cell| {
                            let mut cache = cell.borrow_mut();
                            for (key, rgba) in file_images {
                                cache.insert_rgba(key, rgba);
                            }
                        });
                        if let Some(ui) = app_weak.upgrade() {
                            let _ = update_clipboard_model(
                                &ui,
                                &cached_clipboard_items,
                                active_clipboard_filter,
                            );
                        }
                    }
                    TrayUiMessage::ClipboardSetFilter(filter) => {
                        active_clipboard_filter = filter.clamp(0, 3);
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_clipboard_filter(active_clipboard_filter);
                            let _ = update_clipboard_model(
                                &ui,
                                &cached_clipboard_items,
                                active_clipboard_filter,
                            );
                        }
                    }
                    TrayUiMessage::SettingsSetTopMarginPx(margin) => {
                        let clamped = u8::try_from(margin.clamp(0, i32::from(MAX_TOP_MARGIN_PX)))
                            .unwrap_or(MAX_TOP_MARGIN_PX);
                        if clamped == config.appearance.top_margin_px {
                            continue;
                        }
                        config.appearance.top_margin_px = clamped;
                        config.sanitize();
                        controller_for_settings
                            .set_top_margin_px(config.appearance.effective_top_margin_px());
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                        sync_liquid_backdrop(
                            &liquid_backdrop_cell,
                            &config,
                            hwnd_for_loop.load(Ordering::Relaxed),
                            &controller_for_settings,
                            &gpu_reset_cb_loop,
                        );
                    }
                    TrayUiMessage::SettingsSetCornerStyle(idx) => {
                        let next_style = corner_style_from_index(idx);
                        if next_style == config.appearance.corner_style {
                            continue;
                        }
                        config.appearance.corner_style = next_style;
                        controller_for_settings.set_notch_style(matches!(
                            config.appearance.corner_style,
                            CornerStyle::Notch
                        ));
                        controller_for_settings
                            .set_top_margin_px(config.appearance.effective_top_margin_px());
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                        sync_liquid_backdrop(
                            &liquid_backdrop_cell,
                            &config,
                            hwnd_for_loop.load(Ordering::Relaxed),
                            &controller_for_settings,
                            &gpu_reset_cb_loop,
                        );
                    }
                    TrayUiMessage::SettingsSetSurface(idx) => {
                        let next_surface = surface_theme_from_index(idx);
                        if next_surface == config.appearance.surface {
                            continue;
                        }
                        config.appearance.surface = next_surface;
                        if transparency_save_pending {
                            transparency_save_timer.stop();
                            transparency_save_pending = false;
                        }
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                        sync_liquid_backdrop(
                            &liquid_backdrop_cell,
                            &config,
                            hwnd_for_loop.load(Ordering::Relaxed),
                            &controller_for_settings,
                            &gpu_reset_cb_loop,
                        );
                    }
                    TrayUiMessage::SettingsSetLiquidTransparency(pct) => {
                        let clamped = u8::try_from(
                            pct.clamp(0, i32::from(MAX_LIQUID_TRANSPARENCY)),
                        )
                        .unwrap_or(DEFAULT_LIQUID_TRANSPARENCY);
                        if clamped == config.appearance.liquid_transparency {
                            continue;
                        }
                        config.appearance.liquid_transparency = clamped;
                        config.sanitize();
                        if config.appearance.surface.is_liquid() {
                            if let Some(backdrop) = liquid_backdrop_cell.borrow_mut().as_mut() {
                                backdrop.set_transparency(config.appearance.liquid_transparency);
                            } else {
                                sync_liquid_backdrop(
                                    &liquid_backdrop_cell,
                                    &config,
                                    hwnd_for_loop.load(Ordering::Relaxed),
                                    &controller_for_settings,
                                    &gpu_reset_cb_loop,
                                );
                            }
                        }
                        transparency_save_pending = true;
                        let flush_tx = loop_msg_tx.clone();
                        transparency_save_timer.start(
                            TimerMode::SingleShot,
                            LIQUID_TRANSPARENCY_SAVE_DEBOUNCE,
                            move || {
                                let _ = flush_tx.send(TrayUiMessage::FlushLiquidTransparencyConfig);
                            },
                        );
                    }
                    TrayUiMessage::FlushLiquidTransparencyConfig => {
                        if transparency_save_pending {
                            transparency_save_pending = false;
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        }
                    }
                    TrayUiMessage::SettingsSetAccentMode(idx) => {
                        if config.appearance.surface.is_liquid() {
                            let monitors = snapshot_monitors();
                            sync_all_views(
                                &config,
                                active_mic_hotkey.as_deref(),
                                &monitors,
                                last_album_accent_rgb,
                                &last_custom_accent_hex,
                                false,
                            );
                            continue;
                        }
                        config.appearance.accent_mode = match idx {
                            0 => AccentMode::Monochrome,
                            2 => AccentMode::Custom {
                                hex: normalize_hex_color(&last_custom_accent_hex)
                                    .unwrap_or_else(|| DEFAULT_CUSTOM_ACCENT_HEX.to_owned()),
                                alpha: last_custom_accent_alpha,
                            },
                            _ => AccentMode::AlbumArt,
                        };
                        config.sanitize();
                        if let AccentMode::Custom { hex, alpha } = &config.appearance.accent_mode {
                            last_custom_accent_hex = hex.clone();
                            last_custom_accent_alpha = *alpha;
                        }
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            true,
                        );
                    }
                    TrayUiMessage::SettingsSetCustomAccentHsv { h, s, v, alpha_pct } => {
                        if config.appearance.surface.is_liquid() {
                            continue;
                        }
                        let rgb = hsv_to_rgb(
                            h.clamp(0, 360) as f32,
                            (s.clamp(0, 100) as f32) / 100.0,
                            (v.clamp(15, 100) as f32) / 100.0,
                        );
                        let hex = format_hex_rgb(rgb);
                        let alpha = (alpha_pct.clamp(35, 100) as f32) / 100.0;
                        last_custom_accent_hex = hex.clone();
                        last_custom_accent_alpha = alpha;
                        config.appearance.accent_mode = AccentMode::Custom { hex, alpha };
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsSetIdleDisplay(idx) => {
                        let next_idle = idle_display_from_index(idx);
                        if next_idle == config.appearance.idle_display {
                            continue;
                        }
                        config.appearance.idle_display = next_idle;
                        config.sanitize();
                        lock_anim(&anim_for_loop).idle_eyes_enabled =
                            config.appearance.idle_display.shows_eyes();
                        controller_for_settings
                            .set_collapsed_wide(config.appearance.idle_display.uses_wide_collapsed());
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if config.appearance.idle_display.shows_clock() {
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_idle_clock_text(SharedString::from(format_local_hhmm()));
                            }
                        }
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                        }
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                        sync_liquid_backdrop(
                            &liquid_backdrop_cell,
                            &config,
                            hwnd_for_loop.load(Ordering::Relaxed),
                            &controller_for_settings,
                            &gpu_reset_cb_loop,
                        );
                    }
                    TrayUiMessage::SettingsSetEyeStyle(idx) => {
                        let next_style = eye_style_from_index(idx);
                        if next_style == config.appearance.eye_style {
                            continue;
                        }
                        config.appearance.eye_style = next_style;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsSetIdleFont(idx) => {
                        config.appearance.idle_font = idle_font_from_index(idx);
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsSearchWeatherLocations(query) => {
                        let trimmed = query.trim().to_owned();
                        weather_search_generation = weather_search_generation.wrapping_add(1);
                        let generation = weather_search_generation;
                        if trimmed.chars().count() < 2 {
                            cached_weather_results.clear();
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                settings_win.set_weather_searching(false);
                                settings_win.set_weather_search_empty(false);
                                settings_win.set_weather_search_results(ModelRc::from(Rc::new(
                                    VecModel::<WeatherLocationData>::default(),
                                )));
                            }
                        } else {
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                settings_win.set_weather_searching(true);
                                settings_win.set_weather_search_empty(false);
                            }
                            let tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || {
                                let results = search_locations(&trimmed);
                                let _ = tx.send(TrayUiMessage::WeatherLocationsFound {
                                    generation,
                                    results,
                                });
                            });
                        }
                    }
                    TrayUiMessage::WeatherLocationsFound {
                        generation,
                        results,
                    } => {
                        if generation == weather_search_generation {
                            cached_weather_results = results;
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                let mapped: Vec<WeatherLocationData> = cached_weather_results
                                    .iter()
                                    .map(|loc| WeatherLocationData {
                                        label: SharedString::from(loc.compact_label()),
                                        name: SharedString::from(loc.name.as_str()),
                                        country: SharedString::from(loc.country_code.as_str()),
                                        lat: loc.lat as f32,
                                        lon: loc.lon as f32,
                                    })
                                    .collect();
                                settings_win.set_weather_searching(false);
                                settings_win
                                    .set_weather_search_empty(cached_weather_results.is_empty());
                                settings_win
                                    .set_weather_search_results(ModelRc::from(Rc::new(VecModel::from(
                                        mapped,
                                    ))));
                            }
                        }
                    }
                    TrayUiMessage::SettingsSelectWeatherLocation(idx) => {
                        let maybe_loc = usize::try_from(idx)
                            .ok()
                            .and_then(|i| cached_weather_results.get(i).cloned());
                        if let Some(loc) = maybe_loc {
                            config.appearance.weather_city = loc.name;
                            config.appearance.weather_country = if loc.country_code.is_empty() {
                                loc.country
                            } else {
                                loc.country_code
                            };
                            config.appearance.weather_lat = Some(loc.lat);
                            config.appearance.weather_lon = Some(loc.lon);
                            config.sanitize();
                            cached_weather_results.clear();
                            last_weather_cache_at = None;
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                settings_win.set_weather_searching(false);
                                settings_win.set_weather_search_empty(false);
                                settings_win.set_weather_search_query(SharedString::default());
                                settings_win.set_weather_search_results(ModelRc::from(Rc::new(
                                    VecModel::<WeatherLocationData>::default(),
                                )));
                            }
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            let monitors = snapshot_monitors();
                            sync_all_views(
                                &config,
                                active_mic_hotkey.as_deref(),
                                &monitors,
                                last_album_accent_rgb,
                                &last_custom_accent_hex,
                                true,
                            );
                        }
                    }
                    TrayUiMessage::SettingsToggleMetric(metric) => {
                        match metric {
                            GameStripMetricKind::Fps => {
                                config.game_strip_metrics.show_fps =
                                    !config.game_strip_metrics.show_fps;
                            }
                            GameStripMetricKind::Cpu => {
                                config.game_strip_metrics.show_cpu =
                                    !config.game_strip_metrics.show_cpu;
                            }
                            GameStripMetricKind::Gpu => {
                                config.game_strip_metrics.show_gpu =
                                    !config.game_strip_metrics.show_gpu;
                            }
                            GameStripMetricKind::Ram => {
                                config.game_strip_metrics.show_ram =
                                    !config.game_strip_metrics.show_ram;
                            }
                            GameStripMetricKind::Network => {
                                config.game_strip_metrics.show_network =
                                    !config.game_strip_metrics.show_network;
                            }
                            GameStripMetricKind::Clock => {
                                config.game_strip_metrics.show_clock =
                                    !config.game_strip_metrics.show_clock;
                            }
                        }
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsAddGameProcess(raw) => {
                        if let Some(exe) = normalize_game_process_input(&raw) {
                            let exists = config
                                .game_processes
                                .iter()
                                .any(|item| item.eq_ignore_ascii_case(&exe));
                            if !exists {
                                config.game_processes.push(exe);
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    if let Some(fs_watcher) = guards.fullscreen_watcher.as_ref() {
                                        fs_watcher
                                            .update_game_processes(config.game_processes.clone());
                                    }
                                }
                                save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            }
                        }
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsRemoveGameProcess(exe) => {
                        let prev_len = config.game_processes.len();
                        config
                            .game_processes
                            .retain(|entry| !entry.eq_ignore_ascii_case(&exe));
                        if config.game_processes.len() != prev_len {
                            if let Some(guards) = guards_cell.borrow().as_ref() {
                                if let Some(fs_watcher) = guards.fullscreen_watcher.as_ref() {
                                    fs_watcher.update_game_processes(config.game_processes.clone());
                                }
                            }
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        }
                        let monitors = snapshot_monitors();
                        sync_all_views(
                            &config,
                            active_mic_hotkey.as_deref(),
                            &monitors,
                            last_album_accent_rgb,
                            &last_custom_accent_hex,
                            false,
                        );
                    }
                    TrayUiMessage::SettingsOpenConfig => {
                        if !tray_paths.config_path.exists() {
                            let _ = config.save(&tray_paths.config_path);
                        }
                        if let Err(err) = std::process::Command::new("explorer")
                            .arg(&tray_paths.config_path)
                            .spawn()
                        {
                            warn!(
                                error = %err,
                                path = %tray_paths.config_path.display(),
                                "failed to open config.toml in default editor"
                            );
                        }
                    }
                    TrayUiMessage::LauncherScreenshot => {
                        let _ = tray_cmd_tx.try_send(IslandCommand::Collapse);
                        rt_handle_for_loop.spawn(async move {
                            tokio::time::sleep(Duration::from_millis(180)).await;
                            let _ = tokio::task::spawn_blocking(capture_and_save_screenshot).await;
                        });
                    }
                    TrayUiMessage::LauncherSnip => {
                        let _ = tray_cmd_tx.try_send(IslandCommand::Collapse);
                        rt_handle_for_loop.spawn(async move {
                            tokio::time::sleep(Duration::from_millis(180)).await;
                            let _ = tokio::task::spawn_blocking(|| {
                                if let Err(err) = launch_snipping_tool() {
                                    warn!(error = %err, "failed to launch Windows Snipping Tool");
                                }
                            })
                            .await;
                        });
                    }
                    TrayUiMessage::LauncherRecord => {
                        let _ = tray_cmd_tx.try_send(IslandCommand::Collapse);
                        rt_handle_for_loop.spawn(async move {
                            tokio::time::sleep(Duration::from_millis(180)).await;
                            let _ = tokio::task::spawn_blocking(|| {
                                if let Err(err) = trigger_screen_recording() {
                                    warn!(error = %err, "failed to trigger screen recording shortcut");
                                }
                            })
                            .await;
                        });
                    }
                    TrayUiMessage::ColdStartWarmed {
                        controls,
                        power,
                        sys_stats,
                        launcher_icons,
                        widget_photos,
                    } => {
                        last_power_info = power;
                        last_sys_stats = sys_stats;
                        let now = Instant::now();
                        let allow_brightness = last_brightness_interact
                            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(400));
                        let allow_volume = last_volume_interact
                            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(400));
                        let prev_br = last_controls_snapshot.brightness;
                        let prev_vol = last_controls_snapshot.volume;
                        let prev_muted = last_controls_snapshot.volume_muted;
                        last_controls_snapshot = controls;
                        if !allow_brightness {
                            last_controls_snapshot.brightness = prev_br;
                        }
                        if !allow_volume {
                            last_controls_snapshot.volume = prev_vol;
                            last_controls_snapshot.volume_muted = prev_muted;
                        }
                        if !launcher_icons.is_empty() {
                            insert_launcher_icons_rgba(launcher_icons);
                        }
                        for (slot, w, h, rgba) in widget_photos {
                            if slot < WIDGET_SLOT_COUNT
                                && config.widget_slots[slot].kind == WidgetKind::Photo
                            {
                                let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, w, h);
                                cached_widget_photos[slot] = Some(slint::Image::from_rgba8(buf));
                            }
                        }
                        if let Some(ui) = app_weak.upgrade() {
                            apply_controls_snapshot_to_island(&ui, &last_controls_snapshot);
                            if allow_volume {
                                ui.set_audio_volume(
                                    f32::from(last_controls_snapshot.volume) / 100.0,
                                );
                                ui.set_audio_muted(last_controls_snapshot.volume_muted);
                            }
                            apply_power_to_island(&ui, last_power_info);
                            apply_sys_stats_to_island(&ui, last_sys_stats);
                            let _ = update_launcher_slots_model(&ui, &config.launcher_slots);
                            apply_widget_slots_to_island(
                                &ui,
                                &config,
                                &widget_timers,
                                &cached_widget_photos,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            apply_power_to_settings(settings_win, last_power_info);
                            apply_sys_stats_to_settings(settings_win, last_sys_stats);
                            apply_widget_slots_to_settings(
                                settings_win,
                                &config,
                                &widget_timers,
                                &cached_widget_photos,
                            );
                        }
                    }
                    TrayUiMessage::WidgetsTabVisibilityChanged(active) => {
                        let became_visible = active && !island_widgets_active;
                        island_widgets_active = active;
                        if became_visible {
                            if let Some(ui) = app_weak.upgrade() {
                                apply_clock_snapshot_to_island(&ui);
                                apply_widget_slots_to_island(
                                    &ui,
                                    &config,
                                    &widget_timers,
                                    &cached_widget_photos,
                                );
                                // Paint cached power state in 0ms; refresh Win32 power off-thread.
                                apply_power_to_island(&ui, last_power_info);
                            }
                            spawn_power_refresh(&rt_handle_for_loop, &loop_msg_tx);
                            maybe_trigger_lazy_weather(
                                &config,
                                &weather_rx_loop,
                                &mut last_lazy_weather_fetch,
                                &event_tx_for_widgets,
                                &rt_handle_for_loop,
                            );
                        }
                        sync_widget_stats_gating(
                            &config,
                            island_widgets_active,
                            settings_widgets_active,
                            &sys_stats_reader,
                            &widget_stats_inflight,
                            &last_sys_stats,
                            &widget_stats_timer,
                            &mut widget_stats_timer_running,
                            &app_weak,
                            &settings_cell,
                            &loop_msg_tx,
                            &rt_handle_for_loop,
                        );
                    }
                    TrayUiMessage::SettingsCategoryChanged(category) => {
                        let is_widgets = category == 3 && settings_cell.borrow().is_some();
                        let entered_widgets = is_widgets && !settings_widgets_active;
                        settings_widgets_active = is_widgets;
                        if category == 1 {
                            let ui_snap = app_weak.upgrade();
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                apply_clock_snapshot_to_settings(settings_win);
                                let weather_snap = weather_rx_loop.borrow().clone();
                                apply_weather_to_settings(
                                    settings_win,
                                    weather_snap.as_ref(),
                                    &config,
                                );
                                let mut sample_slot = cached_sample_media.borrow_mut();
                                apply_media_preview_to_settings(
                                    settings_win,
                                    ui_snap.as_ref(),
                                    &mut sample_slot,
                                );
                            }
                        } else if category == 2 {
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                apply_clock_snapshot_to_settings(settings_win);
                            }
                        } else if entered_widgets {
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                apply_clock_snapshot_to_settings(settings_win);
                                apply_widget_slots_to_settings(
                                    settings_win,
                                    &config,
                                    &widget_timers,
                                    &cached_widget_photos,
                                );
                                apply_power_to_settings(settings_win, last_power_info);
                                let weather_snap = weather_rx_loop.borrow().clone();
                                apply_weather_to_settings(
                                    settings_win,
                                    weather_snap.as_ref(),
                                    &config,
                                );
                            }
                            spawn_power_refresh(&rt_handle_for_loop, &loop_msg_tx);
                            maybe_trigger_lazy_weather(
                                &config,
                                &weather_rx_loop,
                                &mut last_lazy_weather_fetch,
                                &event_tx_for_widgets,
                                &rt_handle_for_loop,
                            );
                        } else if category == 5
                            && should_auto_scan_assistant(&config, assistant_draft_preset)
                            && assistant_discovered_models.is_empty()
                            && !assistant_scanning
                        {
                            let scan_url = settings_cell
                                .borrow()
                                .as_ref()
                                .map(|w| w.get_assistant_edit_base_url().to_string())
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| {
                                    assistant_draft_preset.default_base_url().to_owned()
                                });
                            let _ = loop_msg_tx.send(TrayUiMessage::AssistantScanModels {
                                base_url: scan_url,
                                api_key: String::new(),
                            });
                        }
                        sync_widget_stats_gating(
                            &config,
                            island_widgets_active,
                            settings_widgets_active,
                            &sys_stats_reader,
                            &widget_stats_inflight,
                            &last_sys_stats,
                            &widget_stats_timer,
                            &mut widget_stats_timer_running,
                            &app_weak,
                            &settings_cell,
                            &loop_msg_tx,
                            &rt_handle_for_loop,
                        );
                    }
                    TrayUiMessage::PowerStatusChanged => {
                        if island_widgets_active || settings_widgets_active {
                            spawn_power_refresh(&rt_handle_for_loop, &loop_msg_tx);
                        }
                    }
                    TrayUiMessage::PowerInfoLoaded(power) => {
                        last_power_info = power;
                        if let Some(ui) = app_weak.upgrade() {
                            apply_power_to_island(&ui, power);
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            apply_power_to_settings(settings_win, power);
                        }
                    }
                    TrayUiMessage::WidgetTodoAdd(text) => {
                        if todo_list.add(&text).is_some() {
                            if let Err(err) = todo_list.save(&tray_paths.todos_path) {
                                warn!(error = %err, "failed to save local To-Do list");
                            }
                            if let Some(ui) = app_weak.upgrade() {
                                apply_todo_list_to_island(&ui, &todo_list);
                            }
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                apply_todo_list_to_settings(settings_win, &todo_list);
                            }
                        }
                    }
                    TrayUiMessage::WidgetTodoToggle(id) => {
                        if todo_list.toggle(id) {
                            if let Err(err) = todo_list.save(&tray_paths.todos_path) {
                                warn!(error = %err, "failed to save local To-Do list");
                            }
                            if let Some(ui) = app_weak.upgrade() {
                                apply_todo_list_to_island(&ui, &todo_list);
                            }
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                apply_todo_list_to_settings(settings_win, &todo_list);
                            }
                        }
                    }
                    TrayUiMessage::WidgetTodoDelete(id) => {
                        if todo_list.remove(id) {
                            if let Err(err) = todo_list.save(&tray_paths.todos_path) {
                                warn!(error = %err, "failed to save local To-Do list");
                            }
                            if let Some(ui) = app_weak.upgrade() {
                                apply_todo_list_to_island(&ui, &todo_list);
                            }
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                apply_todo_list_to_settings(settings_win, &todo_list);
                            }
                        }
                    }
                    TrayUiMessage::WidgetTimerToggle(slot) => {
                        if let Some(timer) = widget_timers.get_mut(slot) {
                            timer.toggle_start_pause(Instant::now());
                            sync_widget_timers_runtime(
                                &config,
                                &widget_timers,
                                &cached_widget_photos,
                                &widget_timer_tick,
                                &mut widget_timer_tick_running,
                                &app_weak,
                                &settings_cell,
                                &loop_msg_tx,
                            );
                        }
                    }
                    TrayUiMessage::WidgetTimerReset(slot) => {
                        if let Some(timer) = widget_timers.get_mut(slot) {
                            timer.reset();
                            sync_widget_timers_runtime(
                                &config,
                                &widget_timers,
                                &cached_widget_photos,
                                &widget_timer_tick,
                                &mut widget_timer_tick_running,
                                &app_weak,
                                &settings_cell,
                                &loop_msg_tx,
                            );
                        }
                    }
                    TrayUiMessage::WidgetTimerAddSecs { slot, secs } => {
                        if let Some(timer) = widget_timers.get_mut(slot) {
                            timer.add_seconds(secs, Instant::now());
                            sync_widget_timers_runtime(
                                &config,
                                &widget_timers,
                                &cached_widget_photos,
                                &widget_timer_tick,
                                &mut widget_timer_tick_running,
                                &app_weak,
                                &settings_cell,
                                &loop_msg_tx,
                            );
                        }
                    }
                    TrayUiMessage::WidgetTimerTick => {
                        let now = Instant::now();
                        let mut any_finished = false;
                        for timer in &mut widget_timers {
                            if timer.tick(now) {
                                any_finished = true;
                            }
                        }
                        if any_finished {
                            play_synthesized_timer_alarm();
                        }
                        sync_widget_timers_runtime(
                            &config,
                            &widget_timers,
                            &cached_widget_photos,
                            &widget_timer_tick,
                            &mut widget_timer_tick_running,
                            &app_weak,
                            &settings_cell,
                            &loop_msg_tx,
                        );
                    }
                    TrayUiMessage::WidgetStatsTick => {
                        if config.has_system_stats_widget()
                            && (island_widgets_active || settings_widgets_active)
                        {
                            spawn_widget_stats_sample(
                                &sys_stats_reader,
                                &widget_stats_inflight,
                                &rt_handle_for_loop,
                                &loop_msg_tx,
                            );
                        } else {
                            sync_widget_stats_gating(
                                &config,
                                island_widgets_active,
                                settings_widgets_active,
                                &sys_stats_reader,
                                &widget_stats_inflight,
                                &last_sys_stats,
                                &widget_stats_timer,
                                &mut widget_stats_timer_running,
                                &app_weak,
                                &settings_cell,
                                &loop_msg_tx,
                                &rt_handle_for_loop,
                            );
                        }
                    }
                    TrayUiMessage::WidgetStatsLoaded(stats) => {
                        if stats == last_sys_stats {
                            continue;
                        }
                        last_sys_stats = stats;
                        if let Some(ui) = app_weak.upgrade() {
                            apply_sys_stats_to_island(&ui, last_sys_stats);
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            apply_sys_stats_to_settings(settings_win, last_sys_stats);
                        }
                    }
                    TrayUiMessage::PickWidgetPhoto(slot) => {
                        if slot < WIDGET_SLOT_COUNT {
                            let tx_pick = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || {
                                if let Some(selected) = pick_image_file_dialog(0) {
                                    let _ = tx_pick.send(TrayUiMessage::WidgetPhotoPicked {
                                        slot,
                                        path: selected,
                                    });
                                }
                            });
                        }
                    }
                    TrayUiMessage::WidgetPhotoPicked { slot, path } => {
                        if slot < WIDGET_SLOT_COUNT {
                            if let Some(img) = load_widget_photo_image(&path) {
                                let path_str = path.to_string_lossy().into_owned();
                                config.widget_slots[slot].photo_path = Some(path_str);
                                config.sanitize();
                                save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                                cached_widget_photos[slot] = Some(img);
                                sync_widget_slots_to_all(
                                    &app_weak,
                                    &settings_cell,
                                    &config,
                                    &widget_timers,
                                    &cached_widget_photos,
                                );
                            } else {
                                warn!(path = %path.display(), "selected widget photo could not be decoded");
                            }
                        }
                    }
                    TrayUiMessage::ClearWidgetPhoto(slot) => {
                        if slot < WIDGET_SLOT_COUNT
                            && (config.widget_slots[slot].photo_path.is_some()
                                || cached_widget_photos[slot].is_some())
                        {
                            config.widget_slots[slot].photo_path = None;
                            cached_widget_photos[slot] = None;
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            sync_widget_slots_to_all(
                                &app_weak,
                                &settings_cell,
                                &config,
                                &widget_timers,
                                &cached_widget_photos,
                            );
                        }
                    }
                    TrayUiMessage::SyncSettingsPreviewClock => {
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            apply_clock_snapshot_to_settings(settings_win);
                        }
                        sync_widget_slots_to_all(
                            &app_weak,
                            &settings_cell,
                            &config,
                            &widget_timers,
                            &cached_widget_photos,
                        );
                    }
                    TrayUiMessage::SyncSettingsPreviewWeather => {
                        let weather_snap = weather_rx_loop.borrow().clone();
                        last_weather_cache_at = weather_snap.as_ref().map(|_| Instant::now());
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            apply_weather_to_settings(
                                settings_win,
                                weather_snap.as_ref(),
                                &config,
                            );
                        }
                    }
                    TrayUiMessage::SettingsSetWidgetSlot { slot, kind_idx } => {
                        if slot < WIDGET_SLOT_COUNT {
                            let next_kind = WidgetKind::from_index(kind_idx);
                            if config.widget_slots[slot].kind != next_kind {
                                config.widget_slots[slot].kind = next_kind;
                                // Evict decoded photo buffer immediately when leaving `Photo` so
                                // RAM is returned without waiting for app restart.
                                if next_kind != WidgetKind::Photo {
                                    cached_widget_photos[slot] = None;
                                } else if cached_widget_photos[slot].is_none() {
                                    cached_widget_photos[slot] = config.widget_slots[slot]
                                        .photo_path
                                        .as_deref()
                                        .and_then(|p| load_widget_photo_image(Path::new(p)));
                                }
                                save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                                sync_widget_slots_to_all(
                                    &app_weak,
                                    &settings_cell,
                                    &config,
                                    &widget_timers,
                                    &cached_widget_photos,
                                );
                                if next_kind == WidgetKind::Weather
                                    && (island_widgets_active || settings_widgets_active)
                                {
                                    maybe_trigger_lazy_weather(
                                        &config,
                                        &weather_rx_loop,
                                        &mut last_lazy_weather_fetch,
                                        &event_tx_for_widgets,
                                        &rt_handle_for_loop,
                                    );
                                }
                                sync_widget_stats_gating(
                                    &config,
                                    island_widgets_active,
                                    settings_widgets_active,
                                    &sys_stats_reader,
                                    &widget_stats_inflight,
                                    &last_sys_stats,
                                    &widget_stats_timer,
                                    &mut widget_stats_timer_running,
                                    &app_weak,
                                    &settings_cell,
                                    &loop_msg_tx,
                                    &rt_handle_for_loop,
                                );
                            }
                        }
                    }
                    TrayUiMessage::SettingsSetWorldClockPreset { slot, preset_idx } => {
                        if slot < WIDGET_SLOT_COUNT {
                            if let Some(preset) = WORLD_CLOCK_PRESETS.get(preset_idx) {
                                let slot_cfg = &mut config.widget_slots[slot];
                                if slot_cfg.world_clock_label != preset.label
                                    || slot_cfg.world_clock_offset_minutes != preset.offset_minutes
                                {
                                    slot_cfg.world_clock_label = preset.label.to_owned();
                                    slot_cfg.world_clock_offset_minutes = preset.offset_minutes;
                                    config.sanitize();
                                    save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                                    sync_widget_slots_to_all(
                                        &app_weak,
                                        &settings_cell,
                                        &config,
                                        &widget_timers,
                                        &cached_widget_photos,
                                    );
                                }
                            }
                        }
                    }
                    TrayUiMessage::SettingsSetWidgetTimerDefault { slot, secs } => {
                        if slot < WIDGET_SLOT_COUNT {
                            let clamped = clamp_widget_timer_secs(secs);
                            if config.widget_slots[slot].timer_default_seconds != clamped {
                                config.widget_slots[slot].timer_default_seconds = clamped;
                                save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                                widget_timers[slot].set_default_secs(clamped);
                                sync_widget_timers_runtime(
                                    &config,
                                    &widget_timers,
                                    &cached_widget_photos,
                                    &widget_timer_tick,
                                    &mut widget_timer_tick_running,
                                    &app_weak,
                                    &settings_cell,
                                    &loop_msg_tx,
                                );
                            }
                        }
                    }
                    TrayUiMessage::CheckForUpdates => {
                        if !update_ui_state.is_busy() {
                            update_ui_state.status = 1;
                            update_ui_state.status_text = "Denetleniyor...".to_owned();
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                apply_update_state_to_settings(settings_win, &update_ui_state);
                            }
                            let tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || {
                                let outcome = check_latest_release(env!("CARGO_PKG_VERSION"));
                                let _ = tx.send(TrayUiMessage::UpdateCheckCompleted(outcome));
                            });
                        }
                    }
                    TrayUiMessage::UpdateCheckCompleted(outcome) => {
                        match outcome {
                            UpdateCheckOutcome::UpToDate { latest } => {
                                update_ui_state.status = 2;
                                update_ui_state.status_text = "Güncelsiniz".to_owned();
                                if let Some(rel) = latest {
                                    update_ui_state.latest_tag = rel.tag_name.clone();
                                    update_ui_state.notes_title =
                                        format!("Sürüm Notları · {}", rel.tag_name);
                                    update_ui_state.release_notes = if rel.body.trim().is_empty() {
                                        current_version_summary().to_owned()
                                    } else {
                                        rel.body.clone()
                                    };
                                    update_ui_state.release = Some(rel);
                                } else {
                                    update_ui_state.release = None;
                                }
                            }
                            UpdateCheckOutcome::UpdateAvailable(rel) => {
                                update_ui_state.status = 3;
                                update_ui_state.status_text =
                                    format!("Yeni sürüm mevcut: {}", rel.tag_name);
                                update_ui_state.latest_tag = rel.tag_name.clone();
                                update_ui_state.notes_title =
                                    format!("Sürüm Notları · {}", rel.tag_name);
                                update_ui_state.release_notes = if rel.body.trim().is_empty() {
                                    "Bu sürüm için sürüm notu eklenmemiş.".to_owned()
                                } else {
                                    rel.body.clone()
                                };
                                update_ui_state.release = Some(rel);
                            }
                            UpdateCheckOutcome::Failed(err_msg) => {
                                update_ui_state.status = 5;
                                update_ui_state.status_text = err_msg;
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            apply_update_state_to_settings(settings_win, &update_ui_state);
                        }
                    }
                    TrayUiMessage::InstallLatestUpdate => {
                        if !update_ui_state.is_busy() {
                            if let Some(rel) = update_ui_state.release.clone() {
                                if rel.installer_url.is_some() {
                                    update_ui_state.status = 4;
                                    update_ui_state.status_text =
                                        "İndiriliyor ve doğrulanıyor...".to_owned();
                                    if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                        apply_update_state_to_settings(
                                            settings_win,
                                            &update_ui_state,
                                        );
                                    }
                                    let tx = loop_msg_tx.clone();
                                    rt_handle_for_loop.spawn_blocking(move || {
                                        match download_and_verify_installer(
                                            &rel,
                                            env!("CARGO_PKG_VERSION"),
                                        ) {
                                            Ok(path) => {
                                                let _ = tx.send(
                                                    TrayUiMessage::UpdateInstallerReady(path),
                                                );
                                            }
                                            Err(err) => {
                                                let _ = tx.send(
                                                    TrayUiMessage::UpdateInstallFailed(err),
                                                );
                                            }
                                        }
                                    });
                                }
                            }
                        }
                    }
                    TrayUiMessage::UpdateInstallerReady(installer_path) => {
                        if !installer_path.is_file() {
                            update_ui_state.status = 5;
                            update_ui_state.status_text =
                                "Doğrulanmış kurulum dosyası bulunamadı.".to_owned();
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                apply_update_state_to_settings(settings_win, &update_ui_state);
                            }
                        } else {
                            // Shut down local child servers (`whisper-server.exe` &
                            // `llama-server.exe`) immediately, then quit the Slint event loop so
                            // `run_app()` completes full teardown before releasing `AppMutex` and
                            // spawning the detached installer in `main()`.
                            voice_cell.borrow_mut().shutdown();
                            local_llm_manager.shutdown();
                            *pending_update_installer_loop.borrow_mut() = Some(installer_path);
                            info!("verified installer ready; tearing down VeilX cleanly before launch");
                            let _ = slint::quit_event_loop();
                        }
                    }
                    TrayUiMessage::UpdateInstallFailed(err) => {
                        update_ui_state.status = 5;
                        update_ui_state.status_text = err;
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            apply_update_state_to_settings(settings_win, &update_ui_state);
                        }
                    }
                    TrayUiMessage::OpenReleasePage => {
                        let url = update_ui_state
                            .release
                            .as_ref()
                            .map(|r| r.html_url.as_str())
                            .filter(|u| is_allowed_release_page_url(u))
                            .unwrap_or(GITHUB_RELEASES_PAGE_URL)
                            .to_owned();
                        rt_handle_for_loop.spawn_blocking(move || {
                            if let Err(err) = launch_target_path(Path::new(&url)) {
                                warn!(url = %url, error = %err, "failed to open GitHub releases page");
                            }
                        });
                    }
                    TrayUiMessage::LauncherSlotClicked(slot) => {
                        let assigned = config
                            .launcher_slots
                            .get(slot)
                            .and_then(Option::as_ref)
                            .map(|app| app.path.clone());
                        if let Some(target_path) = assigned {
                            let _ = tray_cmd_tx.try_send(IslandCommand::Collapse);
                            rt_handle_for_loop.spawn_blocking(move || {
                                if let Err(err) = launch_target_path(Path::new(&target_path)) {
                                    warn!(path = %target_path, error = %err, "failed to launch pinned Launcher app");
                                }
                            });
                        } else {
                            let tx_pick = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || {
                                if let Some(selected) = pick_application_dialog(0) {
                                    let _ = tx_pick.send(TrayUiMessage::LauncherSlotPicked {
                                        slot,
                                        path: selected,
                                    });
                                }
                            });
                        }
                    }
                    TrayUiMessage::LauncherSlotPicked { slot, path } => {
                        let path_str = path.to_string_lossy().into_owned();
                        if config.set_launcher_slot(slot, path_str) {
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            if let Some(ui) = app_weak.upgrade() {
                                let missing =
                                    update_launcher_slots_model(&ui, &config.launcher_slots);
                                spawn_launcher_icon_loads(
                                    missing,
                                    &rt_handle_for_loop,
                                    &loop_msg_tx,
                                );
                            }
                        }
                    }
                    TrayUiMessage::LauncherIconsLoaded(icons) => {
                        insert_launcher_icons_rgba(icons);
                        if let Some(ui) = app_weak.upgrade() {
                            let _ = update_launcher_slots_model(&ui, &config.launcher_slots);
                        }
                    }
                    TrayUiMessage::LauncherSlotRemove(slot) => {
                        if config.clear_launcher_slot(slot) {
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            if let Some(ui) = app_weak.upgrade() {
                                let _ = update_launcher_slots_model(&ui, &config.launcher_slots);
                            }
                        }
                    }
                    TrayUiMessage::AssistantSubmit(raw_prompt)
                    | TrayUiMessage::AssistantSubmitFromVoice(raw_prompt) => {
                        let from_voice = matches!(msg_kind, "AssistantSubmitFromVoice");
                        if !config.assistant.enabled {
                            if from_voice {
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_eye_mood(EyeMood::Idle.to_index());
                                    ui.set_eye_anim_phase(0.0);
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                            }
                            continue;
                        }
                        let prompt = raw_prompt.trim().to_owned();
                        if prompt.is_empty() {
                            if from_voice {
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_eye_mood(EyeMood::Idle.to_index());
                                    ui.set_eye_anim_phase(0.0);
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                            }
                            continue;
                        }

                        // 0-VRAM Deterministic Fast-Path Router: resolves unambiguous short commands
                        // (time/date, volume, media, known app launch, current/city weather) BEFORE
                        // ever checking or waking `llama-server.exe` or a cloud LLM.
                        let fast_match = if follow_up_context.is_none() {
                            try_fast_path_command(&prompt)
                        } else {
                            None
                        };
                        if let Some(matched) = fast_match {
                            active_assistant_request_id =
                                active_assistant_request_id.wrapping_add(1);
                            active_assistant_from_voice = from_voice;
                            let req_id = active_assistant_request_id;
                            let turn_id = assistant_turn_id.load(Ordering::Acquire);
                            follow_up_safety_timer.stop();
                            eye_mood_reset_timer.stop();
                            answer_auto_close_timer.stop();
                            answer_shown_at = None;
                            answer_close_pending = false;
                            let was_follow_up = awaiting_follow_up_voice;
                            awaiting_follow_up_voice = false;
                            if !from_voice {
                                follow_up_depth = 0;
                                follow_up_context = None;
                            }
                            last_user_prompt = prompt.clone();
                            if from_voice && !was_follow_up {
                                let _ = tray_cmd_tx
                                    .try_send(IslandCommand::SetAssistantAnswerPill(false));
                            }
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_assistant_prompt(SharedString::from(""));
                                ui.set_assistant_error(false);
                                ui.set_assistant_action_badge(SharedString::from(""));
                                ui.set_assistant_profile_name(SharedString::from("VeilX Hızlı"));
                            }
                            match matched {
                                FastPathMatch::LocalTime => {
                                    let reply = format!("Saat {}.", format_local_hhmm());
                                    let _ = loop_msg_tx.send(TrayUiMessage::AssistantCompleted {
                                        request_id: req_id,
                                        turn_id,
                                        result: Ok(AssistantCallSuccess {
                                            command: AssistantCommand {
                                                actions: vec![AssistantAction::Chat],
                                                reply,
                                            },
                                            used_profile_name: "VeilX Hızlı".to_owned(),
                                            used_fallback: false,
                                            latency_ms: 0,
                                        }),
                                        system_snapshot: None,
                                        controls_snapshot: None,
                                        resolved_weather: None,
                                        pre_executed_os_actions: None,
                                    });
                                }
                                FastPathMatch::LocalDate => {
                                    let reply = format!("Bugün {}.", format_local_date_turkish());
                                    let _ = loop_msg_tx.send(TrayUiMessage::AssistantCompleted {
                                        request_id: req_id,
                                        turn_id,
                                        result: Ok(AssistantCallSuccess {
                                            command: AssistantCommand {
                                                actions: vec![AssistantAction::Chat],
                                                reply,
                                            },
                                            used_profile_name: "VeilX Hızlı".to_owned(),
                                            used_fallback: false,
                                            latency_ms: 0,
                                        }),
                                        system_snapshot: None,
                                        controls_snapshot: None,
                                        resolved_weather: None,
                                        pre_executed_os_actions: None,
                                    });
                                }
                                FastPathMatch::LocalDateTime => {
                                    let reply = format!(
                                        "{}, saat {}.",
                                        format_local_date_turkish(),
                                        format_local_hhmm()
                                    );
                                    let _ = loop_msg_tx.send(TrayUiMessage::AssistantCompleted {
                                        request_id: req_id,
                                        turn_id,
                                        result: Ok(AssistantCallSuccess {
                                            command: AssistantCommand {
                                                actions: vec![AssistantAction::Chat],
                                                reply,
                                            },
                                            used_profile_name: "VeilX Hızlı".to_owned(),
                                            used_fallback: false,
                                            latency_ms: 0,
                                        }),
                                        system_snapshot: None,
                                        controls_snapshot: None,
                                        resolved_weather: None,
                                        pre_executed_os_actions: None,
                                    });
                                }
                                FastPathMatch::Command(cmd) => {
                                    // Offload `LauncherOpen` shortcut resolution & ShellExecuteW off
                                    // the UI thread so fast-path app launch never stalls the UI loop.
                                    if let [AssistantAction::LauncherOpen { ref query }] =
                                        cmd.actions.as_slice()
                                    {
                                        let query_owned = query.clone();
                                        let needle = fold_turkish_lower(&query_owned);
                                        let pinned = config
                                            .launcher_slots
                                            .iter()
                                            .flatten()
                                            .find(|app| {
                                                let nf = fold_turkish_lower(&app.name);
                                                nf == needle || nf.contains(&needle)
                                            })
                                            .map(|app| {
                                                (app.name.clone(), PathBuf::from(&app.path))
                                            });
                                        let tx = loop_msg_tx.clone();
                                        let reply_ok = cmd.reply.clone();
                                        rt_handle_for_loop.spawn_blocking(move || {
                                            let started = Instant::now();
                                            let resolved = pinned.or_else(|| {
                                                resolve_app_shortcut(&query_owned).map(|p| {
                                                    let p_str = p.to_string_lossy().into_owned();
                                                    (launcher_app_name_from_path(&p_str), p)
                                                })
                                            });
                                            let res = match resolved {
                                                None => Err(format!(
                                                    "'{query_owned}' uygulaması bulunamadı."
                                                )),
                                                Some((label, target_path)) => {
                                                    match launch_target_path(&target_path) {
                                                        Ok(()) => Ok(AssistantCallSuccess {
                                                            command: AssistantCommand {
                                                                actions: vec![AssistantAction::Chat],
                                                                reply: if reply_ok.is_empty() {
                                                                    format!("{label} açılıyor.")
                                                                } else {
                                                                    reply_ok
                                                                },
                                                            },
                                                            used_profile_name: "VeilX Hızlı"
                                                                .to_owned(),
                                                            used_fallback: false,
                                                            latency_ms: u64::try_from(
                                                                started.elapsed().as_millis(),
                                                            )
                                                            .unwrap_or(0),
                                                        }),
                                                        Err(err) => Err(format!(
                                                            "'{label}' başlatılamadı: {err}"
                                                        )),
                                                    }
                                                }
                                            };
                                            let _ = tx.send(TrayUiMessage::AssistantCompleted {
                                                request_id: req_id,
                                                turn_id,
                                                result: res,
                                                system_snapshot: None,
                                                controls_snapshot: None,
                                                resolved_weather: None,
                                                pre_executed_os_actions: None,
                                            });
                                        });
                                    } else {
                                        let _ = loop_msg_tx.send(TrayUiMessage::AssistantCompleted {
                                            request_id: req_id,
                                            turn_id,
                                            result: Ok(AssistantCallSuccess {
                                                command: cmd,
                                                used_profile_name: "VeilX Hızlı".to_owned(),
                                                used_fallback: false,
                                                latency_ms: 0,
                                            }),
                                            system_snapshot: None,
                                            controls_snapshot: None,
                                            resolved_weather: None,
                                            pre_executed_os_actions: None,
                                        });
                                    }
                                }
                                FastPathMatch::WeatherQuery { city } => {
                                    lock_anim(&anim_for_loop).eye_mood = EyeMood::Thinking;
                                    if let Some(ui) = app_weak.upgrade() {
                                        ui.set_assistant_loading(true);
                                        ui.set_eye_mood(EyeMood::Thinking.to_index());
                                    }
                                    if let Some(guards) = guards_cell.borrow().as_ref() {
                                        guards.timers.sync(
                                            &app_weak,
                                            &anim_for_loop,
                                            &loop_msg_tx,
                                        );
                                    }
                                    let weather_snap = weather_rx_loop.borrow().clone();
                                    let weather_cache_age =
                                        last_weather_cache_at.map(|ts| ts.elapsed());
                                    let default_weather_city =
                                        config.appearance.weather_city.clone();
                                    let default_weather_coords = config
                                        .appearance
                                        .weather_lat
                                        .zip(config.appearance.weather_lon);
                                    let tx = loop_msg_tx.clone();
                                    rt_handle_for_loop.spawn_blocking(move || {
                                        let started = Instant::now();
                                        let resolved_weather = resolve_assistant_weather_live(
                                            weather_snap.as_ref(),
                                            weather_cache_age,
                                            city.as_deref(),
                                            &default_weather_city,
                                            default_weather_coords,
                                        );
                                        let latency_ms =
                                            u64::try_from(started.elapsed().as_millis())
                                                .unwrap_or(0);
                                        let _ = tx.send(TrayUiMessage::AssistantCompleted {
                                            request_id: req_id,
                                            turn_id,
                                            result: Ok(AssistantCallSuccess {
                                                command: AssistantCommand {
                                                    actions: vec![AssistantAction::WeatherGet {
                                                        city,
                                                    }],
                                                    reply: String::new(),
                                                },
                                                used_profile_name: "VeilX Hızlı".to_owned(),
                                                used_fallback: false,
                                                latency_ms,
                                            }),
                                            system_snapshot: None,
                                            controls_snapshot: None,
                                            resolved_weather,
                                            pre_executed_os_actions: None,
                                        });
                                    });
                                }
                            }
                            continue;
                        }

                        let Some(mut primary_profile) = config.assistant.active_profile().cloned()
                        else {
                            if from_voice {
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_eye_mood(EyeMood::Idle.to_index());
                                    ui.set_eye_anim_phase(0.0);
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                            }
                            continue;
                        };
                        let is_builtin_local = primary_profile.provider_preset.is_builtin_local();
                        if !is_builtin_local && primary_profile.base_url.trim().is_empty() {
                            primary_profile.base_url = primary_profile
                                .provider_preset
                                .default_base_url()
                                .to_owned();
                        }
                        if primary_profile.model.trim().is_empty() {
                            let placeholder = primary_profile.provider_preset.model_placeholder();
                            if !placeholder.is_empty() {
                                primary_profile.model = placeholder.to_owned();
                            }
                        }
                        let missing_msg_opt = if is_builtin_local {
                            (!is_local_llm_ready(
                                &local_llm_dir,
                                config.assistant.local_llm.custom_gguf_path.as_deref(),
                            ))
                            .then_some(LOCAL_LLM_NOT_INSTALLED_ERR)
                        } else if primary_profile.base_url.trim().is_empty()
                            || primary_profile.model.trim().is_empty()
                        {
                            Some("Önce Ayarlar'dan bir sağlayıcı ve model seçin.")
                        } else {
                            None
                        };
                        if let Some(missing_msg) = missing_msg_opt {
                            let mut show_split = from_voice;
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_assistant_loading(false);
                                ui.set_assistant_error(true);
                                ui.set_assistant_action_badge(SharedString::from("Eksik Ayar"));
                                ui.set_assistant_reply(SharedString::from(missing_msg));
                                if ui.get_view_mode() != 3 {
                                    show_split = true;
                                }
                                if show_split {
                                    ui.set_assistant_answer_text(SharedString::from(missing_msg));
                                    ui.set_assistant_answer_error(true);
                                    ui.set_eye_mood(EyeMood::Error.to_index());
                                }
                            }
                            if show_split {
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                                let _ =
                                    tray_cmd_tx.try_send(IslandCommand::SetAssistantAnswerPill(true));
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Error;
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                                let reset_tx = loop_msg_tx.clone();
                                eye_mood_reset_timer.start(
                                    TimerMode::SingleShot,
                                    EYE_ERROR_HOLD_DURATION,
                                    move || {
                                        let _ = reset_tx.send(TrayUiMessage::EyeMoodResetToIdle);
                                    },
                                );
                                answer_shown_at = Some(Instant::now());
                                answer_close_pending = false;
                                if !answer_hovered {
                                    let close_tx = loop_msg_tx.clone();
                                    answer_auto_close_timer.start(
                                        TimerMode::SingleShot,
                                        ASSISTANT_ANSWER_AUTO_CLOSE_DURATION,
                                        move || {
                                            let _ = close_tx
                                                .send(TrayUiMessage::AssistantAnswerAutoClose);
                                        },
                                    );
                                }
                            }
                            continue;
                        }
                        let fallback_profile = config.assistant.fallback_profile().cloned();
                        // Monotonic request & turn IDs invalidate any stale in-flight request so
                        // cancelled or out-of-order responses can never mutate UI or run actions.
                        active_assistant_request_id = active_assistant_request_id.wrapping_add(1);
                        active_assistant_from_voice = from_voice;
                        let req_id = active_assistant_request_id;
                        let turn_id = assistant_turn_id.load(Ordering::Acquire);
                        follow_up_safety_timer.stop();
                        eye_mood_reset_timer.stop();
                        answer_auto_close_timer.stop();
                        answer_shown_at = None;
                        answer_close_pending = false;
                        let was_follow_up = awaiting_follow_up_voice;
                        awaiting_follow_up_voice = false;
                        if !from_voice {
                            follow_up_depth = 0;
                            follow_up_context = None;
                        }
                        last_user_prompt = prompt.clone();
                        let llm_user_prompt = if let Some(ctx) = follow_up_context.take() {
                            format_follow_up_prompt(&ctx, &prompt)
                        } else {
                            prompt.clone()
                        };
                        if from_voice && !was_follow_up {
                            let _ =
                                tray_cmd_tx.try_send(IslandCommand::SetAssistantAnswerPill(false));
                        }
                        lock_anim(&anim_for_loop).eye_mood = EyeMood::Thinking;
                        let ui_opt = app_weak.upgrade();
                        let weather_snap = weather_rx_loop.borrow().clone();
                        let weather_cache_age = last_weather_cache_at.map(|ts| ts.elapsed());
                        let default_weather_city = config.appearance.weather_city.clone();
                        let default_weather_coords = config
                            .appearance
                            .weather_lat
                            .zip(config.appearance.weather_lon);
                        let mut live_ctx = build_live_assistant_context(
                            ui_opt.as_ref(),
                            &config,
                            &widget_timers,
                            weather_snap.as_ref(),
                            &cached_shelf_items,
                            &todo_list,
                            &notification_store,
                        );

                        if let Some(ui) = ui_opt {
                            ui.set_assistant_prompt(SharedString::from(""));
                            ui.set_assistant_loading(true);
                            ui.set_assistant_error(false);
                            ui.set_assistant_action_badge(SharedString::from(""));
                            ui.set_assistant_profile_name(SharedString::from(
                                primary_profile.name.as_str(),
                            ));
                            ui.set_eye_mood(EyeMood::Thinking.to_index());
                        }
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                        }
                        let tx = loop_msg_tx.clone();
                        let llm_mgr_bg = Arc::clone(&local_llm_manager);
                        let rt_for_llm = rt_handle_for_loop.clone();
                        rt_handle_for_loop.spawn_blocking(move || {
                            // One-shot accurate Win32 CPU/RAM/Battery + Controls sample strictly on
                            // user submit (0% idle CPU) so `[Durum: ...]` carries real telemetry.
                            let mut reader = SystemStatsReader::new();
                            let _ = reader.sample();
                            std::thread::sleep(Duration::from_millis(120));
                            let stats = reader.sample();
                            let power = read_system_power_status();
                            let ctrl_snap = read_controls_snapshot();
                            live_ctx.cpu_percent = Some(stats.cpu_percent);
                            live_ctx.ram_percent = Some(stats.ram_percent);
                            live_ctx.battery_summary = Some(if power.has_battery {
                                if power.charging {
                                    format!("Pil %{} (Şarj)", power.percent)
                                } else {
                                    format!("Pil %{}", power.percent)
                                }
                            } else {
                                "AC Güç".to_owned()
                            });
                            live_ctx.brightness_percent = ctrl_snap.brightness;
                            live_ctx.wifi_enabled = ctrl_snap.wifi_enabled;
                            live_ctx.bluetooth_enabled = ctrl_snap.bluetooth_enabled;
                            live_ctx.night_light_enabled = ctrl_snap.night_light_enabled;
                            live_ctx.focus_enabled = ctrl_snap.focus_enabled;
                            live_ctx.power_mode = Some(ctrl_snap.power_mode);

                            // Widget-independent on-demand weather resolution: works even in
                            // "Sadece Gözler" (Eyes) mode with 0% background polling, and handles
                            // explicit city queries like "Kozan'da hava nasıl?".
                            let mut resolved_weather: Option<AssistantWeatherResolution> = None;
                            if let Some(requested_city) =
                                detect_weather_query_city(&llm_user_prompt)
                            {
                                if let Some(res) = resolve_assistant_weather_live(
                                    weather_snap.as_ref(),
                                    weather_cache_age,
                                    requested_city.as_deref(),
                                    &default_weather_city,
                                    default_weather_coords,
                                ) {
                                    live_ctx.weather =
                                        Some(format_weather_snapshot_for_assistant(&res.snapshot));
                                    resolved_weather = Some(res);
                                }
                            }

                            let api_prompt =
                                format_user_message_with_context(&llm_user_prompt, &live_ctx);
                            let result = if is_builtin_local {
                                let builtin_res = rt_for_llm.block_on(llm_mgr_bg.send_prompt(
                                    &api_prompt,
                                    primary_profile.timeout_secs.max(30),
                                ));
                                match builtin_res {
                                    Ok(ok) => Ok(ok),
                                    Err(err) => {
                                        if let Some(fb_profile) = fallback_profile.as_ref() {
                                            let fb_target = resolve_assistant_target(fb_profile);
                                            send_assistant_prompt(&fb_target, None, &api_prompt)
                                                .map(|mut s| {
                                                    s.used_fallback = true;
                                                    s
                                                })
                                                .map_err(|_| err)
                                        } else {
                                            Err(err)
                                        }
                                    }
                                }
                            } else {
                                let primary_target = resolve_assistant_target(&primary_profile);
                                let fallback_target = fallback_profile
                                    .as_ref()
                                    .map(resolve_assistant_target);
                                send_assistant_prompt(
                                    &primary_target,
                                    fallback_target.as_ref(),
                                    &api_prompt,
                                )
                            };

                            // If the LLM explicitly emitted `weather_get` (e.g. for an indirect
                            // prompt or another city), resolve it off the UI thread right here.
                            if let Ok(ref success) = result {
                                if let Some(requested_city) = success
                                    .command
                                    .actions
                                    .iter()
                                    .take(MAX_ASSISTANT_ACTIONS_PER_TURN)
                                    .find_map(|action| match action {
                                        AssistantAction::WeatherGet { city } => {
                                            Some(city.as_deref())
                                        }
                                        _ => None,
                                    })
                                {
                                    let (eff_cached, eff_age) = match resolved_weather.as_ref() {
                                        Some(prev) => {
                                            (Some(&prev.snapshot), Some(Duration::ZERO))
                                        }
                                        None => (weather_snap.as_ref(), weather_cache_age),
                                    };
                                    resolved_weather = resolve_assistant_weather_live(
                                        eff_cached,
                                        eff_age,
                                        requested_city,
                                        &default_weather_city,
                                        default_weather_coords,
                                    );
                                }
                            }

                            let _ = tx.send(TrayUiMessage::AssistantCompleted {
                                request_id: req_id,
                                turn_id,
                                result,
                                system_snapshot: Some((stats, power)),
                                controls_snapshot: Some(ctrl_snap),
                                resolved_weather,
                                pre_executed_os_actions: None,
                            });
                        });
                    }
                    TrayUiMessage::AssistantCompleted {
                        request_id,
                        turn_id,
                        result,
                        system_snapshot,
                        controls_snapshot,
                        resolved_weather,
                        pre_executed_os_actions,
                    } => {
                        if request_id != active_assistant_request_id
                            || turn_id != assistant_turn_id.load(Ordering::Acquire)
                        {
                            continue;
                        }
                        if let Some(snap) = controls_snapshot {
                            last_controls_snapshot = snap;
                            if let Some(ui) = app_weak.upgrade() {
                                apply_controls_snapshot_to_island(&ui, &last_controls_snapshot);
                            }
                        }
                        // Stage 1: if any action touches blocking OS/COM/WMI/WinRT/disk APIs and
                        // has not been executed off-thread yet, offload strictly to `spawn_blocking`
                        // so the STA UI thread stays well within the 16 ms frame budget.
                        if pre_executed_os_actions.is_none() {
                            if let Ok(ref success) = result {
                                let has_media = app_weak
                                    .upgrade()
                                    .is_some_and(|ui| ui.get_has_media());
                                let needs_bg = success
                                    .command
                                    .actions
                                    .iter()
                                    .take(MAX_ASSISTANT_ACTIONS_PER_TURN)
                                    .any(|a| action_requires_blocking_os_exec(a, has_media));
                                if needs_bg {
                                    let actions_bg = success.command.actions.clone();
                                    let ctrl_bg = last_controls_snapshot.clone();
                                    let launcher_slots_bg = config.launcher_slots.clone();
                                    let shelf_paths_bg: Vec<PathBuf> = cached_shelf_items
                                        .iter()
                                        .map(|item| item.path.clone())
                                        .collect();
                                    let next_shelf_id = cached_shelf_items
                                        .iter()
                                        .map(|i| i.id)
                                        .max()
                                        .unwrap_or(0)
                                        .saturating_add(1);
                                    let tx = loop_msg_tx.clone();
                                    rt_handle_for_loop.spawn_blocking(move || {
                                        let executed = execute_blocking_os_actions(
                                            &actions_bg,
                                            has_media,
                                            ctrl_bg,
                                            &launcher_slots_bg,
                                            &shelf_paths_bg,
                                            next_shelf_id,
                                        );
                                        let _ = tx.send(TrayUiMessage::AssistantCompleted {
                                            request_id,
                                            turn_id,
                                            result,
                                            system_snapshot,
                                            controls_snapshot: None,
                                            resolved_weather,
                                            pre_executed_os_actions: Some(executed),
                                        });
                                    });
                                    continue;
                                }
                            }
                        }
                        if let Some(ref weather_res) = resolved_weather {
                            if !weather_res.from_cache && weather_res.is_default_city {
                                last_weather_cache_at = Some(Instant::now());
                                let _ = event_tx_for_widgets.try_send(
                                    IslandEvent::WeatherUpdated(Some(weather_res.snapshot.clone())),
                                );
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                        match result {
                            Ok(success) => {
                                let profile_display = if success.used_fallback {
                                    format!("{} (Yedek)", success.used_profile_name)
                                } else {
                                    success.used_profile_name.clone()
                                };
                                let mut badges: Vec<String> = Vec::new();
                                let mut errors: Vec<String> = Vec::new();
                                let mut status_details: Vec<String> = Vec::new();
                                let mut pre_os_map: HashMap<usize, PreExecutedOsAction> =
                                    pre_executed_os_actions
                                        .unwrap_or_default()
                                        .into_iter()
                                        .map(|item| (item.action_index, item))
                                        .collect();

                                for (action_idx, action) in success
                                    .command
                                    .actions
                                    .iter()
                                    .take(MAX_ASSISTANT_ACTIONS_PER_TURN)
                                    .enumerate()
                                {
                                    let exec_res: Result<String, String> = match action {
                                        AssistantAction::Chat => Ok(String::new()),
                                        AssistantAction::VolumeSet { .. }
                                        | AssistantAction::VolumeAdjust { .. } => {
                                            if let Some(pre) = pre_os_map.remove(&action_idx) {
                                                if let Some(applied) = pre.applied_volume_percent {
                                                    let _ = tray_cmd_tx.try_send(
                                                        IslandCommand::SetMasterVolume(
                                                            f32::from(applied) / 100.0,
                                                        ),
                                                    );
                                                }
                                                pre.outcome
                                            } else {
                                                Err("Ses işlemi tamamlanamadı.".to_owned())
                                            }
                                        }
                                        AssistantAction::VolumeMute { .. } => pre_os_map
                                            .remove(&action_idx)
                                            .map(|pre| pre.outcome)
                                            .unwrap_or_else(|| {
                                                Err("Ses susturma işlemi tamamlanamadı.".to_owned())
                                            }),
                                        AssistantAction::MicMute { muted } => {
                                            if let Some(ui) = app_weak.upgrade() {
                                                if !ui.get_mic_available() {
                                                    Err("Aktif mikrofon bulunamadı.".to_owned())
                                                } else {
                                                    let current_muted = ui.get_mic_muted();
                                                    let target_muted =
                                                        muted.unwrap_or(!current_muted);
                                                    if target_muted != current_muted {
                                                        let _ = tray_cmd_tx.try_send(
                                                            IslandCommand::ToggleMicMute,
                                                        );
                                                    }
                                                    Ok(if target_muted {
                                                        "Mikrofon Kapalı".to_owned()
                                                    } else {
                                                        "Mikrofon Açık".to_owned()
                                                    })
                                                }
                                            } else {
                                                Err("Mikrofon durumu okunamadı.".to_owned())
                                            }
                                        }
                                        AssistantAction::MediaControl { command } => {
                                            if let Some(pre) = pre_os_map.remove(&action_idx) {
                                                pre.outcome
                                            } else {
                                                let is_playing = app_weak
                                                    .upgrade()
                                                    .is_some_and(|ui| ui.get_media_playing());
                                                match command {
                                                    AssistantMediaCommand::Play => {
                                                        if !is_playing {
                                                            let _ = tray_cmd_tx.try_send(
                                                                IslandCommand::MediaPlayPause,
                                                            );
                                                        }
                                                        Ok("Medya · Oynat".to_owned())
                                                    }
                                                    AssistantMediaCommand::Pause => {
                                                        if is_playing {
                                                            let _ = tray_cmd_tx.try_send(
                                                                IslandCommand::MediaPlayPause,
                                                            );
                                                        }
                                                        Ok("Medya · Duraklat".to_owned())
                                                    }
                                                    AssistantMediaCommand::Next => {
                                                        let _ = tray_cmd_tx
                                                            .try_send(IslandCommand::MediaNext);
                                                        Ok("Medya · Sonraki".to_owned())
                                                    }
                                                    AssistantMediaCommand::Previous => {
                                                        let _ = tray_cmd_tx
                                                            .try_send(IslandCommand::MediaPrevious);
                                                        Ok("Medya · Önceki".to_owned())
                                                    }
                                                }
                                            }
                                        }
                                        AssistantAction::TimerStart { minutes, label } => {
                                            let secs = minutes.saturating_mul(60);
                                            let clamped_main = secs.clamp(1, MAX_TIMER_SECS);
                                            let _ =
                                                tray_cmd_tx.try_send(IslandCommand::TimerStart {
                                                    duration_secs: clamped_main,
                                                });
                                            if let Some(ui) = app_weak.upgrade() {
                                                let preview_state = TimerState {
                                                    phase: TimerPhase::Running,
                                                    total_secs: clamped_main,
                                                    remaining_secs: clamped_main,
                                                };
                                                apply_timer_state_to_ui(
                                                    &ui,
                                                    &hwnd_for_loop,
                                                    &preview_state,
                                                );
                                            }
                                            let clamped_widget = clamp_widget_timer_secs(secs);
                                            let mut started_widget_timer = false;
                                            for (slot_idx, slot) in
                                                config.widget_slots.iter().enumerate()
                                            {
                                                if slot.kind == WidgetKind::Timer {
                                                    widget_timers[slot_idx]
                                                        .set_default_secs(clamped_widget);
                                                    widget_timers[slot_idx].reset();
                                                    widget_timers[slot_idx]
                                                        .toggle_start_pause(Instant::now());
                                                    started_widget_timer = true;
                                                }
                                            }
                                            if started_widget_timer {
                                                sync_widget_timers_runtime(
                                                    &config,
                                                    &widget_timers,
                                                    &cached_widget_photos,
                                                    &widget_timer_tick,
                                                    &mut widget_timer_tick_running,
                                                    &app_weak,
                                                    &settings_cell,
                                                    &loop_msg_tx,
                                                );
                                            }
                                            Ok(if label.is_empty() {
                                                format!("Sayaç {minutes} dk")
                                            } else {
                                                format!("Sayaç {minutes} dk ({label})")
                                            })
                                        }
                                        AssistantAction::TimerControl { command } => match command {
                                            AssistantTimerCommand::Stop
                                            | AssistantTimerCommand::Reset => {
                                                for timer in &mut widget_timers {
                                                    timer.reset();
                                                }
                                                stop_timer_alarm();
                                                let _ = tray_cmd_tx
                                                    .try_send(IslandCommand::TimerReset);
                                                sync_widget_timers_runtime(
                                                    &config,
                                                    &widget_timers,
                                                    &cached_widget_photos,
                                                    &widget_timer_tick,
                                                    &mut widget_timer_tick_running,
                                                    &app_weak,
                                                    &settings_cell,
                                                    &loop_msg_tx,
                                                );
                                                if let Some(ui) = app_weak.upgrade() {
                                                    apply_timer_state_to_ui(
                                                        &ui,
                                                        &hwnd_for_loop,
                                                        &TimerState::default(),
                                                    );
                                                }
                                                Ok(if *command == AssistantTimerCommand::Reset {
                                                    "Sayaç Sıfırlandı".to_owned()
                                                } else {
                                                    "Sayaç Durduruldu".to_owned()
                                                })
                                            }
                                            AssistantTimerCommand::Pause => {
                                                let mut paused_any = false;
                                                if let Some(ui) = app_weak.upgrade() {
                                                    if ui.get_timer_running() {
                                                        let _ = tray_cmd_tx.try_send(
                                                            IslandCommand::TimerTogglePause,
                                                        );
                                                        paused_any = true;
                                                    }
                                                }
                                                let now = Instant::now();
                                                let mut widget_changed = false;
                                                for timer in &mut widget_timers {
                                                    if timer.is_running() {
                                                        timer.pause(now);
                                                        widget_changed = true;
                                                        paused_any = true;
                                                    }
                                                }
                                                if widget_changed {
                                                    sync_widget_timers_runtime(
                                                        &config,
                                                        &widget_timers,
                                                        &cached_widget_photos,
                                                        &widget_timer_tick,
                                                        &mut widget_timer_tick_running,
                                                        &app_weak,
                                                        &settings_cell,
                                                        &loop_msg_tx,
                                                    );
                                                }
                                                if paused_any {
                                                    Ok("Sayaç Duraklatıldı".to_owned())
                                                } else {
                                                    Err(
                                                        "Duraklatılacak aktif bir sayaç bulunamadı."
                                                            .to_owned(),
                                                    )
                                                }
                                            }
                                            AssistantTimerCommand::Resume => {
                                                let mut resumed_any = false;
                                                if let Some(ui) = app_weak.upgrade() {
                                                    if ui.get_timer_paused() {
                                                        let _ = tray_cmd_tx.try_send(
                                                            IslandCommand::TimerTogglePause,
                                                        );
                                                        resumed_any = true;
                                                    }
                                                }
                                                let now = Instant::now();
                                                let mut widget_changed = false;
                                                for (slot_idx, slot) in
                                                    config.widget_slots.iter().enumerate()
                                                {
                                                    if slot.kind == WidgetKind::Timer
                                                        && !widget_timers[slot_idx].is_running()
                                                        && !widget_timers[slot_idx].is_finished()
                                                        && widget_timers[slot_idx].remaining_secs()
                                                            > 0
                                                    {
                                                        widget_timers[slot_idx].resume(now);
                                                        widget_changed = true;
                                                        resumed_any = true;
                                                    }
                                                }
                                                if widget_changed {
                                                    sync_widget_timers_runtime(
                                                        &config,
                                                        &widget_timers,
                                                        &cached_widget_photos,
                                                        &widget_timer_tick,
                                                        &mut widget_timer_tick_running,
                                                        &app_weak,
                                                        &settings_cell,
                                                        &loop_msg_tx,
                                                    );
                                                }
                                                if resumed_any {
                                                    Ok("Sayaç Devam Ediyor".to_owned())
                                                } else {
                                                    Err("Devam ettirilecek duraklatılmış bir sayaç bulunamadı."
                                                        .to_owned())
                                                }
                                            }
                                        },
                                        AssistantAction::Capture { mode } => match mode {
                                            AssistantCaptureMode::Screenshot => {
                                                let _ = loop_msg_tx
                                                    .send(TrayUiMessage::LauncherScreenshot);
                                                Ok("Ekran Görüntüsü".to_owned())
                                            }
                                            AssistantCaptureMode::Snip => {
                                                let _ = loop_msg_tx.send(TrayUiMessage::LauncherSnip);
                                                Ok("Ekran Kırp".to_owned())
                                            }
                                            AssistantCaptureMode::Record => {
                                                let _ =
                                                    loop_msg_tx.send(TrayUiMessage::LauncherRecord);
                                                Ok("Ekran Kaydı".to_owned())
                                            }
                                        },
                                        AssistantAction::LauncherAdd { .. } => {
                                            match pre_os_map.remove(&action_idx) {
                                                Some(PreExecutedOsAction {
                                                    resolved_launcher_add_path: Some(path),
                                                    ..
                                                }) => {
                                                    let path_str =
                                                        path.to_string_lossy().into_owned();
                                                    let app_name =
                                                        launcher_app_name_from_path(&path_str);
                                                    let already_pinned = config
                                                        .launcher_slots
                                                        .iter()
                                                        .flatten()
                                                        .any(|slot| {
                                                            slot.path.eq_ignore_ascii_case(
                                                                &path_str,
                                                            ) || fold_turkish_lower(&slot.name)
                                                                == fold_turkish_lower(&app_name)
                                                        });
                                                    if already_pinned {
                                                        Ok(format!("Hızlı · {app_name} (Ekli)"))
                                                    } else if let Some(empty_idx) = config
                                                        .launcher_slots
                                                        .iter()
                                                        .position(Option::is_none)
                                                    {
                                                        if config.set_launcher_slot(
                                                            empty_idx, path_str,
                                                        ) {
                                                            save_and_broadcast_config(
                                                                &config,
                                                                &tray_paths,
                                                                &tray_cmd_tx,
                                                            );
                                                            if let Some(ui) = app_weak.upgrade() {
                                                                let missing =
                                                                    update_launcher_slots_model(
                                                                        &ui,
                                                                        &config.launcher_slots,
                                                                    );
                                                                spawn_launcher_icon_loads(
                                                                    missing,
                                                                    &rt_handle_for_loop,
                                                                    &loop_msg_tx,
                                                                );
                                                            }
                                                            Ok(format!("Hızlı · +{app_name}"))
                                                        } else {
                                                            Err(format!(
                                                                "'{app_name}' yuvaya eklenemedi."
                                                            ))
                                                        }
                                                    } else {
                                                        Err("Tüm hızlı bağlantı yuvaları dolu (6/6). Önce bir uygulama kaldırın.".to_owned())
                                                    }
                                                }
                                                Some(pre) => pre.outcome,
                                                None => {
                                                    Err("Uygulama ekleme işlemi tamamlanamadı."
                                                        .to_owned())
                                                }
                                            }
                                        }
                                        AssistantAction::LauncherRemove { query } => {
                                            let needle = fold_turkish_lower(query);
                                            let matched = config
                                                .launcher_slots
                                                .iter()
                                                .enumerate()
                                                .find_map(|(idx, slot)| {
                                                    let app = slot.as_ref()?;
                                                    let name_f = fold_turkish_lower(&app.name);
                                                    let path_f = fold_turkish_lower(&app.path);
                                                    if name_f == needle
                                                        || name_f.contains(&needle)
                                                        || path_f.contains(&needle)
                                                    {
                                                        Some((idx, app.name.clone()))
                                                    } else {
                                                        None
                                                    }
                                                });
                                            match matched {
                                                Some((idx, removed_name)) => {
                                                    config.clear_launcher_slot(idx);
                                                    save_and_broadcast_config(
                                                        &config,
                                                        &tray_paths,
                                                        &tray_cmd_tx,
                                                    );
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        let _ = update_launcher_slots_model(
                                                            &ui,
                                                            &config.launcher_slots,
                                                        );
                                                    }
                                                    Ok(format!("Hızlı · -{removed_name}"))
                                                }
                                                None => Err(format!(
                                                    "Hızlı bağlantılarda '{query}' bulunamadı."
                                                )),
                                            }
                                        }
                                        AssistantAction::LauncherOpen { .. } => pre_os_map
                                            .remove(&action_idx)
                                            .map(|pre| pre.outcome)
                                            .unwrap_or_else(|| {
                                                Err("Uygulama başlatma işlemi tamamlanamadı."
                                                    .to_owned())
                                            }),
                                        AssistantAction::ShelfAdd { .. } => {
                                            match pre_os_map.remove(&action_idx) {
                                                Some(PreExecutedOsAction {
                                                    resolved_shelf_add_item: Some(item),
                                                    outcome,
                                                    ..
                                                }) => match event_tx_for_widgets.try_send(
                                                    IslandEvent::ShelfFilesDropped(vec![item]),
                                                ) {
                                                    Ok(()) => outcome,
                                                    Err(_) => {
                                                        Err("Dosya rafa gönderilemedi.".to_owned())
                                                    }
                                                },
                                                Some(pre) => pre.outcome,
                                                None => {
                                                    Err("Rafa ekleme işlemi tamamlanamadı."
                                                        .to_owned())
                                                }
                                            }
                                        }
                                        AssistantAction::ShelfRemove { query } => {
                                            let needle = fold_turkish_lower(query);
                                            let matched = cached_shelf_items
                                                .iter()
                                                .find(|item| {
                                                    let nf = fold_turkish_lower(&item.file_name);
                                                    nf == needle || nf.contains(&needle)
                                                })
                                                .map(|item| (item.id, item.file_name.clone()));
                                            match matched {
                                                Some((id, name)) => {
                                                    let _ = tray_cmd_tx.try_send(
                                                        IslandCommand::ShelfRemoveItem(id),
                                                    );
                                                    Ok(format!("Raf · -{name}"))
                                                }
                                                None => Err(format!(
                                                    "Rafta '{query}' ile eşleşen dosya bulunamadı."
                                                )),
                                            }
                                        }
                                        AssistantAction::ShelfClear => {
                                            if cached_shelf_items.is_empty() {
                                                Ok("Raf Boş".to_owned())
                                            } else {
                                                let _ = tray_cmd_tx
                                                    .try_send(IslandCommand::ShelfClear);
                                                Ok("Raf Temizlendi".to_owned())
                                            }
                                        }
                                        AssistantAction::ClipboardClear => {
                                            let _ = tray_cmd_tx.try_send(
                                                IslandCommand::ClipboardClearUnpinned,
                                            );
                                            Ok("Pano Temizlendi".to_owned())
                                        }
                                        AssistantAction::TodoAdd { text } => {
                                            if todo_list.add(text).is_some() {
                                                if let Err(err) =
                                                    todo_list.save(&tray_paths.todos_path)
                                                {
                                                    warn!(
                                                        error = %err,
                                                        "assistant failed to persist todos.toml"
                                                    );
                                                }
                                                if let Some(ui) = app_weak.upgrade() {
                                                    apply_todo_list_to_island(&ui, &todo_list);
                                                }
                                                if let Some(win) = settings_cell.borrow().as_ref() {
                                                    apply_todo_list_to_settings(win, &todo_list);
                                                }
                                                Ok("Görev Eklendi".to_owned())
                                            } else {
                                                Err("Görev eklenemedi (liste dolu veya metin geçersiz).".to_owned())
                                            }
                                        }
                                        AssistantAction::TodoToggle { query } => {
                                            let needle = fold_turkish_lower(query);
                                            let matched = todo_list
                                                .items()
                                                .iter()
                                                .find(|item| {
                                                    let tf = fold_turkish_lower(&item.text);
                                                    tf == needle || tf.contains(&needle)
                                                })
                                                .map(|item| {
                                                    (item.id, item.text.clone(), item.done)
                                                });
                                            match matched {
                                                Some((id, text, was_done)) => {
                                                    todo_list.toggle(id);
                                                    if let Err(err) =
                                                        todo_list.save(&tray_paths.todos_path)
                                                    {
                                                        warn!(
                                                            error = %err,
                                                            "assistant failed to persist todos.toml"
                                                        );
                                                    }
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        apply_todo_list_to_island(&ui, &todo_list);
                                                    }
                                                    if let Some(win) =
                                                        settings_cell.borrow().as_ref()
                                                    {
                                                        apply_todo_list_to_settings(
                                                            win, &todo_list,
                                                        );
                                                    }
                                                    let verb = if was_done {
                                                        "Geri Alındı"
                                                    } else {
                                                        "Tamamlandı"
                                                    };
                                                    Ok(format!("{verb} · {text}"))
                                                }
                                                None => Err(format!(
                                                    "'{query}' ile eşleşen görev bulunamadı."
                                                )),
                                            }
                                        }
                                        AssistantAction::TodoRemove { query } => {
                                            let needle = fold_turkish_lower(query);
                                            let matched = todo_list
                                                .items()
                                                .iter()
                                                .find(|item| {
                                                    let tf = fold_turkish_lower(&item.text);
                                                    tf == needle || tf.contains(&needle)
                                                })
                                                .map(|item| (item.id, item.text.clone()));
                                            match matched {
                                                Some((id, text)) => {
                                                    todo_list.remove(id);
                                                    if let Err(err) =
                                                        todo_list.save(&tray_paths.todos_path)
                                                    {
                                                        warn!(
                                                            error = %err,
                                                            "assistant failed to persist todos.toml"
                                                        );
                                                    }
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        apply_todo_list_to_island(&ui, &todo_list);
                                                    }
                                                    if let Some(win) =
                                                        settings_cell.borrow().as_ref()
                                                    {
                                                        apply_todo_list_to_settings(
                                                            win, &todo_list,
                                                        );
                                                    }
                                                    Ok(format!("Silindi · {text}"))
                                                }
                                                None => Err(format!(
                                                    "'{query}' ile eşleşen görev bulunamadı."
                                                )),
                                            }
                                        }
                                        AssistantAction::TodoClearDone => {
                                            let removed = todo_list.clear_done();
                                            if removed > 0 {
                                                if let Err(err) =
                                                    todo_list.save(&tray_paths.todos_path)
                                                {
                                                    warn!(
                                                        error = %err,
                                                        "assistant failed to persist todos.toml"
                                                    );
                                                }
                                                if let Some(ui) = app_weak.upgrade() {
                                                    apply_todo_list_to_island(&ui, &todo_list);
                                                }
                                                if let Some(win) = settings_cell.borrow().as_ref() {
                                                    apply_todo_list_to_settings(win, &todo_list);
                                                }
                                                Ok(format!("{removed} Görev Temizlendi"))
                                            } else {
                                                Err("Temizlenecek tamamlanmış görev yok."
                                                    .to_owned())
                                            }
                                        }
                                        AssistantAction::WidgetSet { slot, widget, city } => {
                                            let slot_idx = slot.index().unwrap_or_else(|| {
                                                config
                                                    .widget_slots
                                                    .iter()
                                                    .position(|s| s.kind == WidgetKind::Empty)
                                                    .unwrap_or(WIDGET_SLOT_COUNT - 1)
                                            });
                                            let mut city_err: Option<String> = None;
                                            let mut applied_city: Option<(String, i32)> = None;
                                            if *widget == WidgetKind::ClockWorld {
                                                if let Some(city_name) = city.as_deref() {
                                                    if let Some(preset) =
                                                        find_world_clock_preset(city_name)
                                                    {
                                                        applied_city = Some((
                                                            preset.label.to_owned(),
                                                            preset.offset_minutes,
                                                        ));
                                                    } else {
                                                        city_err = Some(format!(
                                                            "Desteklenmeyen dünya saati şehri: '{city_name}'."
                                                        ));
                                                    }
                                                }
                                            }
                                            if let Some(err_text) = city_err {
                                                Err(err_text)
                                            } else {
                                                config.widget_slots[slot_idx].kind = *widget;
                                                if let Some((label, offset)) = applied_city {
                                                    config.widget_slots[slot_idx]
                                                        .world_clock_label = label;
                                                    config.widget_slots[slot_idx]
                                                        .world_clock_offset_minutes = offset;
                                                }
                                                if *widget != WidgetKind::Photo {
                                                    cached_widget_photos[slot_idx] = None;
                                                } else if cached_widget_photos[slot_idx].is_none() {
                                                    cached_widget_photos[slot_idx] = config
                                                        .widget_slots[slot_idx]
                                                        .photo_path
                                                        .as_deref()
                                                        .and_then(|p| {
                                                            load_widget_photo_image(Path::new(p))
                                                        });
                                                }
                                                config.sanitize();
                                                save_and_broadcast_config(
                                                    &config,
                                                    &tray_paths,
                                                    &tray_cmd_tx,
                                                );
                                                sync_widget_slots_to_all(
                                                    &app_weak,
                                                    &settings_cell,
                                                    &config,
                                                    &widget_timers,
                                                    &cached_widget_photos,
                                                );
                                                if *widget == WidgetKind::Weather {
                                                    maybe_trigger_lazy_weather(
                                                        &config,
                                                        &weather_rx_loop,
                                                        &mut last_lazy_weather_fetch,
                                                        &event_tx_for_widgets,
                                                        &rt_handle_for_loop,
                                                    );
                                                }
                                                sync_widget_stats_gating(
                                                    &config,
                                                    island_widgets_active,
                                                    settings_widgets_active,
                                                    &sys_stats_reader,
                                                    &widget_stats_inflight,
                                                    &last_sys_stats,
                                                    &widget_stats_timer,
                                                    &mut widget_stats_timer_running,
                                                    &app_weak,
                                                    &settings_cell,
                                                    &loop_msg_tx,
                                                    &rt_handle_for_loop,
                                                );
                                                Ok(format!("Widget · {}", widget.label_tr()))
                                            }
                                        }
                                        AssistantAction::WidgetToggle { widget, visible } => {
                                            match widget {
                                                AssistantWidgetTarget::Media => {
                                                    if *visible {
                                                        let _ = tray_cmd_tx.try_send(
                                                            IslandCommand::SelectTab(
                                                                ActiveTab::Media,
                                                            ),
                                                        );
                                                        Ok("Medya · Açık".to_owned())
                                                    } else {
                                                        let _ = tray_cmd_tx
                                                            .try_send(IslandCommand::Collapse);
                                                        Ok("Medya · Gizli".to_owned())
                                                    }
                                                }
                                                _ => {
                                                    let (target_kind, label_tr) = match widget {
                                                        AssistantWidgetTarget::Clock => {
                                                            (WidgetKind::ClockWorld, "Saat")
                                                        }
                                                        AssistantWidgetTarget::SystemMonitor => {
                                                            (WidgetKind::SystemStats, "Sistem")
                                                        }
                                                        AssistantWidgetTarget::Pomodoro => {
                                                            (WidgetKind::Timer, "Sayaç")
                                                        }
                                                        AssistantWidgetTarget::Weather => {
                                                            (WidgetKind::Weather, "Hava")
                                                        }
                                                        AssistantWidgetTarget::Todo => {
                                                            (WidgetKind::Todo, "Görevler")
                                                        }
                                                        AssistantWidgetTarget::Battery => {
                                                            (WidgetKind::Battery, "Pil")
                                                        }
                                                        AssistantWidgetTarget::Photo => {
                                                            (WidgetKind::Photo, "Fotoğraf")
                                                        }
                                                        AssistantWidgetTarget::Media => {
                                                            (WidgetKind::Empty, "Medya")
                                                        }
                                                    };
                                                    let mut changed = false;
                                                    if *visible {
                                                        let already_present = config
                                                            .widget_slots
                                                            .iter()
                                                            .any(|s| s.kind == target_kind);
                                                        if !already_present {
                                                            let slot_idx = config
                                                                .widget_slots
                                                                .iter()
                                                                .position(|s| {
                                                                    s.kind == WidgetKind::Empty
                                                                })
                                                                .unwrap_or(WIDGET_SLOT_COUNT - 1);
                                                            config.widget_slots[slot_idx].kind =
                                                                target_kind;
                                                            if target_kind != WidgetKind::Photo {
                                                                cached_widget_photos[slot_idx] =
                                                                    None;
                                                            }
                                                            changed = true;
                                                        }
                                                    } else {
                                                        for (idx, slot) in config
                                                            .widget_slots
                                                            .iter_mut()
                                                            .enumerate()
                                                        {
                                                            if slot.kind == target_kind {
                                                                slot.kind = WidgetKind::Empty;
                                                                cached_widget_photos[idx] = None;
                                                                changed = true;
                                                            }
                                                        }
                                                        if *widget
                                                            == AssistantWidgetTarget::Pomodoro
                                                        {
                                                            for timer in &mut widget_timers {
                                                                timer.reset();
                                                            }
                                                            stop_timer_alarm();
                                                            let _ = tray_cmd_tx.try_send(
                                                                IslandCommand::TimerReset,
                                                            );
                                                            sync_widget_timers_runtime(
                                                                &config,
                                                                &widget_timers,
                                                                &cached_widget_photos,
                                                                &widget_timer_tick,
                                                                &mut widget_timer_tick_running,
                                                                &app_weak,
                                                                &settings_cell,
                                                                &loop_msg_tx,
                                                            );
                                                            if let Some(ui) = app_weak.upgrade() {
                                                                apply_timer_state_to_ui(
                                                                    &ui,
                                                                    &hwnd_for_loop,
                                                                    &TimerState::default(),
                                                                );
                                                            }
                                                        }
                                                    }
                                                    if changed {
                                                        save_and_broadcast_config(
                                                            &config,
                                                            &tray_paths,
                                                            &tray_cmd_tx,
                                                        );
                                                        sync_widget_slots_to_all(
                                                            &app_weak,
                                                            &settings_cell,
                                                            &config,
                                                            &widget_timers,
                                                            &cached_widget_photos,
                                                        );
                                                        if *visible
                                                            && target_kind == WidgetKind::Weather
                                                        {
                                                            maybe_trigger_lazy_weather(
                                                                &config,
                                                                &weather_rx_loop,
                                                                &mut last_lazy_weather_fetch,
                                                                &event_tx_for_widgets,
                                                                &rt_handle_for_loop,
                                                            );
                                                        }
                                                        sync_widget_stats_gating(
                                                            &config,
                                                            island_widgets_active,
                                                            settings_widgets_active,
                                                            &sys_stats_reader,
                                                            &widget_stats_inflight,
                                                            &last_sys_stats,
                                                            &widget_stats_timer,
                                                            &mut widget_stats_timer_running,
                                                            &app_weak,
                                                            &settings_cell,
                                                            &loop_msg_tx,
                                                            &rt_handle_for_loop,
                                                        );
                                                    }
                                                    Ok(if *widget
                                                        == AssistantWidgetTarget::Pomodoro
                                                    {
                                                        if *visible {
                                                            "Sayaç Açıldı".to_owned()
                                                        } else {
                                                            "Sayaç Durduruldu".to_owned()
                                                        }
                                                    } else {
                                                        format!(
                                                            "{label_tr} · {}",
                                                            if *visible {
                                                                "Açık"
                                                            } else {
                                                                "Kapalı"
                                                            }
                                                        )
                                                    })
                                                }
                                            }
                                        }
                                        AssistantAction::ThemeSet { theme } => {
                                            match parse_surface_theme_name(theme) {
                                                None => Err(format!(
                                                    "Geçersiz tema: '{theme}'. Mevcut temalar: Siyah, Grafit, Rosé, Lavanta, Şeftali, Sakura, Liquid."
                                                )),
                                                Some(next_surface) => {
                                                    if next_surface != config.appearance.surface {
                                                        config.appearance.surface = next_surface;
                                                        if transparency_save_pending {
                                                            transparency_save_timer.stop();
                                                            transparency_save_pending = false;
                                                        }
                                                        save_and_broadcast_config(
                                                            &config,
                                                            &tray_paths,
                                                            &tray_cmd_tx,
                                                        );
                                                        let monitors = snapshot_monitors();
                                                        sync_all_views(
                                                            &config,
                                                            active_mic_hotkey.as_deref(),
                                                            &monitors,
                                                            last_album_accent_rgb,
                                                            &last_custom_accent_hex,
                                                            false,
                                                        );
                                                        sync_liquid_backdrop(
                                                            &liquid_backdrop_cell,
                                                            &config,
                                                            hwnd_for_loop.load(Ordering::Relaxed),
                                                            &controller_for_settings,
                                                            &gpu_reset_cb_loop,
                                                        );
                                                    }
                                                    Ok(format!(
                                                        "Tema · {}",
                                                        surface_theme_display_name(next_surface)
                                                    ))
                                                }
                                            }
                                        }
                                        AssistantAction::TabOpen { tab } => match tab {
                                            AssistantTabTarget::Settings => {
                                                let _ =
                                                    loop_msg_tx.send(TrayUiMessage::OpenSettings);
                                                Ok("Ayarlar Açıldı".to_owned())
                                            }
                                            _ => {
                                                let (active_tab, tab_label) = match tab {
                                                    AssistantTabTarget::Media => {
                                                        (ActiveTab::Media, "Medya")
                                                    }
                                                    AssistantTabTarget::Shelf => {
                                                        (ActiveTab::Shelf, "Raf")
                                                    }
                                                    AssistantTabTarget::Clipboard => {
                                                        (ActiveTab::Clipboard, "Pano")
                                                    }
                                                    AssistantTabTarget::Timer => {
                                                        (ActiveTab::Timer, "Sayaç")
                                                    }
                                                    AssistantTabTarget::Launcher => {
                                                        (ActiveTab::Launcher, "Hızlı")
                                                    }
                                                    AssistantTabTarget::Widgets => {
                                                        (ActiveTab::Widgets, "Widget")
                                                    }
                                                    AssistantTabTarget::Assistant => {
                                                        (ActiveTab::Assistant, "Asistan")
                                                    }
                                                    AssistantTabTarget::Controls => {
                                                        (ActiveTab::Controls, "Kontroller")
                                                    }
                                                    AssistantTabTarget::Audio => {
                                                        (ActiveTab::Audio, "Ses Merkezi")
                                                    }
                                                    AssistantTabTarget::QuickLinks => {
                                                        (ActiveTab::QuickLinks, "Hızlı Bağlantılar")
                                                    }
                                                    AssistantTabTarget::Notifications => {
                                                        (ActiveTab::Notifications, "Bildirimler")
                                                    }
                                                    AssistantTabTarget::Settings => {
                                                        (ActiveTab::Assistant, "Ayarlar")
                                                    }
                                                };
                                                let _ = tray_cmd_tx.try_send(
                                                    IslandCommand::Expand(Some(active_tab)),
                                                );
                                                Ok(format!("Sekme · {tab_label}"))
                                            }
                                        },
                                        AssistantAction::SystemStatus { metric } => {
                                            let (stats, power) = system_snapshot
                                                .unwrap_or((last_sys_stats, last_power_info));
                                            let (badge, metrics_line) =
                                                format_system_status_summary(*metric, stats, power);
                                            status_details.push(metrics_line);
                                            Ok(badge)
                                        }
                                        AssistantAction::BrightnessSet { .. } => {
                                            if let Some(pre) = pre_os_map.remove(&action_idx) {
                                                if let Some(applied) = pre.updated_brightness {
                                                    last_controls_snapshot.brightness =
                                                        Some(applied);
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        apply_controls_snapshot_to_island(
                                                            &ui,
                                                            &last_controls_snapshot,
                                                        );
                                                    }
                                                }
                                                pre.outcome
                                            } else {
                                                Err("Parlaklık işlemi tamamlanamadı.".to_owned())
                                            }
                                        }
                                        AssistantAction::WifiSet { .. } => {
                                            if let Some(pre) = pre_os_map.remove(&action_idx) {
                                                if let Some(next) = pre.updated_wifi {
                                                    last_controls_snapshot.wifi_enabled =
                                                        Some(next);
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        apply_controls_snapshot_to_island(
                                                            &ui,
                                                            &last_controls_snapshot,
                                                        );
                                                    }
                                                }
                                                pre.outcome
                                            } else {
                                                Err("Wi-Fi işlemi tamamlanamadı.".to_owned())
                                            }
                                        }
                                        AssistantAction::BluetoothSet { .. } => {
                                            if let Some(pre) = pre_os_map.remove(&action_idx) {
                                                if let Some(next) = pre.updated_bluetooth {
                                                    last_controls_snapshot.bluetooth_enabled =
                                                        Some(next);
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        apply_controls_snapshot_to_island(
                                                            &ui,
                                                            &last_controls_snapshot,
                                                        );
                                                    }
                                                }
                                                pre.outcome
                                            } else {
                                                Err("Bluetooth işlemi tamamlanamadı.".to_owned())
                                            }
                                        }
                                        AssistantAction::NightLightSet { .. } => {
                                            if let Some(pre) = pre_os_map.remove(&action_idx) {
                                                if let Some(next) = pre.updated_night_light {
                                                    last_controls_snapshot.night_light_enabled =
                                                        Some(next);
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        apply_controls_snapshot_to_island(
                                                            &ui,
                                                            &last_controls_snapshot,
                                                        );
                                                    }
                                                }
                                                pre.outcome
                                            } else {
                                                Err("Gece Işığı işlemi tamamlanamadı.".to_owned())
                                            }
                                        }
                                        AssistantAction::FocusModeSet { .. } => {
                                            let _ = controls_worker_tx
                                                .send(ControlsWorkerCmd::OpenFocusSettings);
                                            Err("Windows 11 harici uygulamadan Rahatsız Etme değişimine izin vermiyor; bildirim ayarları açıldı.".to_owned())
                                        }
                                        AssistantAction::PowerModeSet { .. } => {
                                            if let Some(pre) = pre_os_map.remove(&action_idx) {
                                                if let Some(applied) = pre.updated_power_mode {
                                                    last_controls_snapshot.power_mode = applied;
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        apply_controls_snapshot_to_island(
                                                            &ui,
                                                            &last_controls_snapshot,
                                                        );
                                                    }
                                                }
                                                pre.outcome
                                            } else {
                                                Err("Güç modu işlemi tamamlanamadı.".to_owned())
                                            }
                                        }
                                        AssistantAction::OpenQuickLink { name } => {
                                            let needle = fold_turkish_lower(name);
                                            let found = config.quick_links.iter().find(|ql| {
                                                fold_turkish_lower(&ql.title).contains(&needle)
                                                    || quick_link_short_domain(&ql.url)
                                                        .contains(&needle)
                                            });
                                            match found {
                                                Some(link) => {
                                                    let url = link.url.clone();
                                                    let title = link.title.clone();
                                                    rt_handle_for_loop.spawn_blocking(move || {
                                                        if let Err(err) = open_external_url(&url) {
                                                            warn!(error = %err, "assistant open_quick_link failed");
                                                        }
                                                    });
                                                    Ok(format!("Açıldı · {title}"))
                                                }
                                                None => Err(format!(
                                                    "'{name}' için kayıtlı hızlı bağlantı bulunamadı."
                                                )),
                                            }
                                        }
                                        AssistantAction::AddQuickLink { title, url } => {
                                            match config.add_quick_link(title, url) {
                                                Some(added) => {
                                                    save_and_broadcast_config(
                                                        &config,
                                                        &tray_paths,
                                                        &tray_cmd_tx,
                                                    );
                                                    if let Some(ui) = app_weak.upgrade() {
                                                        sync_quick_links_to_island(
                                                            &ui,
                                                            &config.quick_links,
                                                        );
                                                    }
                                                    Ok(format!("Site · {}", added.title))
                                                }
                                                None => Err(
                                                    "Geçerli bir http/https URL gerekli veya limit dolu."
                                                        .to_owned(),
                                                ),
                                            }
                                        }
                                        AssistantAction::PushNotification {
                                            title,
                                            body,
                                            category,
                                        } => {
                                            push_and_sync_notification(
                                                &app_weak,
                                                &mut notification_store,
                                                title,
                                                body,
                                                *category,
                                            );
                                            Ok(format!("Bildirim · {title}"))
                                        }
                                        AssistantAction::ClearNotifications => {
                                            notification_store.clear_all();
                                            if let Some(ui) = app_weak.upgrade() {
                                                sync_notifications_to_island(
                                                    &ui,
                                                    &notification_store,
                                                );
                                            }
                                            Ok("Bildirimler temizlendi".to_owned())
                                        }
                                        AssistantAction::SwitchAudioDevice { kind, device_name } => {
                                            let is_capture =
                                                matches!(kind, AudioDeviceKind::Microphone);
                                            let label = if is_capture {
                                                "Mikrofon"
                                            } else {
                                                "Hoparlör"
                                            };
                                            let cached_match = {
                                                let list = if is_capture {
                                                    &audio_mics
                                                } else {
                                                    &audio_speakers
                                                };
                                                let needle = device_name.trim().to_lowercase();
                                                list.iter()
                                                    .find(|d| d.name.to_lowercase().contains(&needle))
                                                    .cloned()
                                            };
                                            let query = device_name.clone();
                                            let tx = loop_msg_tx.clone();
                                            let gen = Arc::clone(&audio_meter_gen);
                                            rt_handle_for_loop.spawn_blocking(move || {
                                                let target_dev = cached_match.or_else(|| {
                                                    find_audio_device_by_name(is_capture, &query)
                                                });
                                                let res = match target_dev {
                                                    Some(dev) => set_default_audio_device(&dev.id)
                                                        .map(|()| {
                                                            gen.fetch_add(1, Ordering::Release);
                                                            format!("{label} · {}", dev.name)
                                                        }),
                                                    None => Err(format!(
                                                        "'{query}' adlı {label} bulunamadı."
                                                    )),
                                                };
                                                let _ = tx.send(TrayUiMessage::AudioDeviceSwitched(res));
                                            });
                                            Ok(format!("{label} · {device_name}"))
                                        }
                                        AssistantAction::WeatherGet { city } => {
                                            match resolved_weather.as_ref() {
                                                Some(weather_res) => {
                                                    let snap = &weather_res.snapshot;
                                                    let summary =
                                                        format_weather_snapshot_for_assistant(snap);
                                                    status_details.push(summary);
                                                    let badge = if snap.city.trim().is_empty() {
                                                        format!("{}°C", snap.temp_c)
                                                    } else {
                                                        format!("{} {}°C", snap.city.trim(), snap.temp_c)
                                                    };
                                                    Ok(badge)
                                                }
                                                None => Err(match city.as_deref() {
                                                    Some(c) if !c.trim().is_empty() => format!(
                                                        "'{}' için hava durumu bilgisi alınamadı.",
                                                        c.trim()
                                                    ),
                                                    _ => "Hava durumu bilgisi alınamadı.".to_owned(),
                                                }),
                                            }
                                        }
                                    };

                                    match exec_res {
                                        Ok(badge) => {
                                            if !badge.is_empty() {
                                                badges.push(badge);
                                            }
                                        }
                                        Err(err_text) => {
                                            errors.push(err_text);
                                        }
                                    }
                                }

                                // Strict Hallucination Lock: if ANY action returned `Err`, NEVER
                                // show the model's optimistic `reply` — show real error(s) instead.
                                let (action_err, action_badge, final_reply) = if !errors.is_empty()
                                {
                                    (true, "Başarısız".to_owned(), errors.join(" • "))
                                } else {
                                    let badge = if badges.is_empty() {
                                        if success.used_fallback {
                                            "Yedek · Sohbet".to_owned()
                                        } else {
                                            "Sohbet".to_owned()
                                        }
                                    } else {
                                        badges.join(" · ")
                                    };
                                    let mut reply_text = success.command.reply.clone();
                                    let only_weather_get = success.command.actions.len() == 1
                                        && matches!(
                                            success.command.actions.first(),
                                            Some(AssistantAction::WeatherGet { .. })
                                        );
                                    if !status_details.is_empty() {
                                        let metrics_summary = status_details.join(" · ");
                                        if (only_weather_get && !reply_text.contains('°'))
                                            || reply_text.is_empty()
                                            || reply_text == "Tamam."
                                        {
                                            reply_text = metrics_summary;
                                        } else if !reply_text.contains('°') || !only_weather_get {
                                            reply_text =
                                                format!("{reply_text} ({metrics_summary})");
                                        }
                                    }
                                    (false, badge, reply_text)
                                };

                                let from_voice = active_assistant_from_voice;
                                active_assistant_from_voice = false;
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));

                                let mut should_show_split_answer = from_voice;
                                if let Some(ui) = app_weak.upgrade() {
                                    if ui.get_view_mode() != 3 {
                                        should_show_split_answer = true;
                                    }
                                }

                                let enter_follow_up = !action_err
                                    && should_show_split_answer
                                    && should_trigger_follow_up(
                                        &success.command.actions,
                                        &final_reply,
                                        follow_up_depth,
                                    )
                                    && voice_cell.borrow().is_running();

                                let next_mood = if action_err {
                                    EyeMood::Error
                                } else if enter_follow_up {
                                    EyeMood::Listening
                                } else {
                                    EyeMood::Success
                                };
                                lock_anim(&anim_for_loop).eye_mood = next_mood;

                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_assistant_loading(false);
                                    ui.set_assistant_error(action_err);
                                    ui.set_assistant_profile_name(SharedString::from(
                                        profile_display.as_str(),
                                    ));
                                    ui.set_assistant_action_badge(SharedString::from(
                                        action_badge.as_str(),
                                    ));
                                    ui.set_assistant_reply(SharedString::from(
                                        final_reply.as_str(),
                                    ));
                                    ui.set_voice_ui_state(if enter_follow_up { 1 } else { 0 });
                                    ui.set_voice_status_text(SharedString::from(""));
                                    ui.set_eye_mood(next_mood.to_index());
                                    if should_show_split_answer && !final_reply.trim().is_empty() {
                                        ui.set_assistant_answer_text(SharedString::from(
                                            final_reply.as_str(),
                                        ));
                                        ui.set_assistant_answer_error(action_err);
                                    }
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }

                                if enter_follow_up {
                                    follow_up_depth = follow_up_depth.saturating_add(1);
                                    follow_up_context = Some(FollowUpContext {
                                        prev_user_prompt: last_user_prompt.clone(),
                                        prev_assistant_reply: final_reply.clone(),
                                    });
                                    awaiting_follow_up_voice = true;
                                    active_voice_session_open = true;
                                    eye_mood_reset_timer.stop();
                                    answer_auto_close_timer.stop();
                                    answer_shown_at = None;
                                    answer_close_pending = false;
                                    let _ = tray_cmd_tx
                                        .try_send(IslandCommand::SetAssistantAnswerPill(true));
                                    let armed = voice_cell.borrow().trigger_follow_up_listen();
                                    if armed {
                                        let timeout_tx = loop_msg_tx.clone();
                                        follow_up_safety_timer.start(
                                            TimerMode::SingleShot,
                                            FOLLOW_UP_SAFETY_TIMEOUT,
                                            move || {
                                                let _ = timeout_tx
                                                    .send(TrayUiMessage::FollowUpListenTimedOut);
                                            },
                                        );
                                    } else {
                                        awaiting_follow_up_voice = false;
                                        active_voice_session_open = false;
                                        follow_up_context = None;
                                        follow_up_depth = 0;
                                    }
                                } else {
                                    follow_up_context = None;
                                    follow_up_depth = 0;
                                    awaiting_follow_up_voice = false;
                                    active_voice_session_open = false;
                                    follow_up_safety_timer.stop();
                                    if !action_err {
                                        let reset_tx = loop_msg_tx.clone();
                                        eye_mood_reset_timer.start(
                                            TimerMode::SingleShot,
                                            EYE_SUCCESS_HOLD_DURATION,
                                            move || {
                                                let _ = reset_tx
                                                    .send(TrayUiMessage::EyeMoodResetToIdle);
                                            },
                                        );
                                    }
                                    if should_show_split_answer && !final_reply.trim().is_empty() {
                                        let _ = tray_cmd_tx
                                            .try_send(IslandCommand::SetAssistantAnswerPill(true));
                                        answer_shown_at = Some(Instant::now());
                                        answer_close_pending = false;
                                        if !answer_hovered {
                                            let close_tx = loop_msg_tx.clone();
                                            answer_auto_close_timer.start(
                                                TimerMode::SingleShot,
                                                ASSISTANT_ANSWER_AUTO_CLOSE_DURATION,
                                                move || {
                                                    let _ = close_tx.send(
                                                        TrayUiMessage::AssistantAnswerAutoClose,
                                                    );
                                                },
                                            );
                                        }
                                    }
                                }
                                let should_notify_agent = action_err
                                    || (!badges.is_empty()
                                        && !success
                                            .command
                                            .actions
                                            .iter()
                                            .all(|a| matches!(a, AssistantAction::PushNotification { .. } | AssistantAction::ClearNotifications)));
                                if should_notify_agent {
                                    push_and_sync_notification(
                                        &app_weak,
                                        &mut notification_store,
                                        if action_err {
                                            "Asistan hatası"
                                        } else {
                                            "Asistan tamamlandı"
                                        },
                                        &final_reply,
                                        NotificationCategory::Agent,
                                    );
                                }
                            }
                            Err(err_msg) => {
                                let from_voice = active_assistant_from_voice;
                                active_assistant_from_voice = false;
                                follow_up_context = None;
                                follow_up_depth = 0;
                                awaiting_follow_up_voice = false;
                                active_voice_session_open = false;
                                follow_up_safety_timer.stop();
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Error;

                                let mut should_show_split_answer = from_voice;
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_assistant_loading(false);
                                    ui.set_assistant_error(true);
                                    ui.set_assistant_action_badge(SharedString::from(
                                        "Bağlantı Hatası",
                                    ));
                                    ui.set_assistant_reply(SharedString::from(err_msg.as_str()));
                                    ui.set_voice_ui_state(0);
                                    ui.set_voice_status_text(SharedString::from(""));
                                    ui.set_eye_mood(EyeMood::Error.to_index());
                                    if ui.get_view_mode() != 3 {
                                        should_show_split_answer = true;
                                    }
                                    if should_show_split_answer && !err_msg.trim().is_empty() {
                                        ui.set_assistant_answer_text(SharedString::from(
                                            err_msg.as_str(),
                                        ));
                                        ui.set_assistant_answer_error(true);
                                    }
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                                if should_show_split_answer && !err_msg.trim().is_empty() {
                                    let _ = tray_cmd_tx
                                        .try_send(IslandCommand::SetAssistantAnswerPill(true));
                                    answer_shown_at = Some(Instant::now());
                                    answer_close_pending = false;
                                    if !answer_hovered {
                                        let close_tx = loop_msg_tx.clone();
                                        answer_auto_close_timer.start(
                                            TimerMode::SingleShot,
                                            ASSISTANT_ANSWER_AUTO_CLOSE_DURATION,
                                            move || {
                                                let _ = close_tx
                                                    .send(TrayUiMessage::AssistantAnswerAutoClose);
                                            },
                                        );
                                    }
                                }
                            }
                        }
                    }
                    TrayUiMessage::AssistantToggleEnabled => {
                        config.assistant.enabled = !config.assistant.enabled;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if !config.assistant.enabled {
                            local_llm_manager.shutdown();
                            active_assistant_request_id =
                                active_assistant_request_id.wrapping_add(1);
                            assistant_scan_id = assistant_scan_id.wrapping_add(1);
                            assistant_test_id = assistant_test_id.wrapping_add(1);
                            assistant_scanning = false;
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_assistant_loading(false);
                                if ui.get_assistant_editing() {
                                    ui.set_assistant_editing(false);
                                    set_window_keyboard_focusable(
                                        hwnd_for_loop.load(Ordering::Acquire),
                                        false,
                                    );
                                }
                                if ui.get_active_tab() == 7 {
                                    let _ = tray_cmd_tx
                                        .try_send(IslandCommand::SelectTab(ActiveTab::Media));
                                }
                                sync_assistant_to_island(&ui, &config);
                            }
                        } else {
                            if let Some(ui) = app_weak.upgrade() {
                                sync_assistant_to_island(&ui, &config);
                            }
                            if should_auto_scan_assistant(&config, assistant_draft_preset)
                                && assistant_discovered_models.is_empty()
                            {
                                let scan_url = settings_cell
                                    .borrow()
                                    .as_ref()
                                    .map(|w| w.get_assistant_edit_base_url().to_string())
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or_else(|| {
                                        assistant_draft_preset.default_base_url().to_owned()
                                    });
                                let _ = loop_msg_tx.send(TrayUiMessage::AssistantScanModels {
                                    base_url: scan_url,
                                    api_key: String::new(),
                                });
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                        }
                    }
                    TrayUiMessage::AssistantModeChanged(kind_idx) => {
                        let next_kind = AssistantProviderKind::from_index(kind_idx);
                        assistant_draft_kind = next_kind;
                        let next_preset = config
                            .assistant
                            .active_profile()
                            .filter(|p| p.provider_kind == next_kind)
                            .map(|p| p.provider_preset)
                            .unwrap_or(match next_kind {
                                AssistantProviderKind::Local => {
                                    AssistantProviderPreset::VeilXBuiltin
                                }
                                AssistantProviderKind::Cloud => AssistantProviderPreset::OpenAi,
                            });
                        let provider_state = config.assistant.provider_state_for(next_preset);
                        let next_url = provider_state.endpoint;
                        let next_model = provider_state.model;

                        assistant_draft_preset = next_preset;
                        assistant_scan_id = assistant_scan_id.wrapping_add(1);
                        assistant_scanning = false;
                        assistant_discovered_models.clear();
                        assistant_scan_message.clear();
                        assistant_test_id = assistant_test_id.wrapping_add(1);
                        assistant_test_status = 0;
                        assistant_test_message.clear();

                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                Some((next_url.as_str(), next_model.as_str())),
                            );
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                        if should_auto_scan_assistant(&config, next_preset) && !next_url.is_empty()
                        {
                            let _ = loop_msg_tx.send(TrayUiMessage::AssistantScanModels {
                                base_url: next_url,
                                api_key: String::new(),
                            });
                        }
                    }
                    TrayUiMessage::AssistantPresetChanged(preset_idx) => {
                        let next_preset = AssistantProviderPreset::from_mode_index(
                            assistant_draft_kind,
                            preset_idx,
                        );
                        assistant_draft_preset = next_preset;
                        if next_preset.is_builtin_local() {
                            let profile = config.assistant.active_profile_mut();
                            profile.provider_kind = AssistantProviderKind::Local;
                            profile.provider_preset = AssistantProviderPreset::VeilXBuiltin;
                            profile.name = AssistantProviderPreset::VeilXBuiltin.label().to_owned();
                            profile.base_url.clear();
                            profile.model = AssistantProviderPreset::VeilXBuiltin
                                .model_placeholder()
                                .to_owned();
                            profile.api_key_ref = None;
                            config.sanitize();
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            if let Some(ui) = app_weak.upgrade() {
                                sync_assistant_to_island(&ui, &config);
                            }
                        }
                        let provider_state = config.assistant.provider_state_for(next_preset);
                        let next_url = provider_state.endpoint;
                        let next_model = provider_state.model;

                        assistant_scan_id = assistant_scan_id.wrapping_add(1);
                        assistant_scanning = false;
                        assistant_discovered_models.clear();
                        assistant_scan_message.clear();
                        assistant_test_id = assistant_test_id.wrapping_add(1);
                        assistant_test_status = 0;
                        assistant_test_message.clear();

                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                Some((next_url.as_str(), next_model.as_str())),
                            );
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                        if should_auto_scan_assistant(&config, next_preset) && !next_url.is_empty()
                        {
                            let _ = loop_msg_tx.send(TrayUiMessage::AssistantScanModels {
                                base_url: next_url,
                                api_key: String::new(),
                            });
                        }
                    }
                    TrayUiMessage::AssistantScanModels { base_url, api_key } => {
                        let target_url = base_url.trim().to_owned();
                        if target_url.is_empty() {
                            assistant_scanning = false;
                            assistant_discovered_models.clear();
                            assistant_scan_message = "Endpoint adresi boş".to_owned();
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                sync_assistant_to_settings(
                                    settings_win,
                                    &config,
                                    assistant_draft_kind,
                                    assistant_draft_preset,
                                    assistant_scanning,
                                    &assistant_discovered_models,
                                    &assistant_scan_message,
                                    assistant_test_status,
                                    &assistant_test_message,
                                    None,
                                );
                            }
                            continue;
                        }
                        assistant_scan_id = assistant_scan_id.wrapping_add(1);
                        let scan_id = assistant_scan_id;
                        assistant_scanning = true;
                        assistant_scan_message.clear();
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                        }
                        let draft_key = api_key.trim().to_owned();
                        let scan_preset = assistant_draft_preset;
                        let timeout_secs = if assistant_draft_kind == AssistantProviderKind::Cloud {
                            6
                        } else {
                            3
                        };
                        let tx = loop_msg_tx.clone();
                        rt_handle_for_loop.spawn_blocking(move || {
                            let resolved_key = if !draft_key.is_empty() {
                                Some(draft_key)
                            } else if scan_preset.shows_api_key() {
                                load_provider_api_key(scan_preset).ok().flatten()
                            } else {
                                None
                            };
                            let result = list_provider_models(
                                &target_url,
                                resolved_key.as_deref(),
                                timeout_secs,
                            );
                            let _ = tx.send(TrayUiMessage::AssistantModelsScanned {
                                scan_id,
                                result,
                            });
                        });
                    }
                    TrayUiMessage::AssistantModelsScanned { scan_id, result } => {
                        if scan_id != assistant_scan_id {
                            continue;
                        }
                        assistant_scanning = false;
                        let mut auto_model: Option<String> = None;
                        match result {
                            Ok(models) => {
                                if models.is_empty() {
                                    assistant_scan_message = "Model bulunamadı".to_owned();
                                } else {
                                    assistant_scan_message =
                                        format!("{} model bulundu", models.len());
                                    let current_empty = settings_cell
                                        .borrow()
                                        .as_ref()
                                        .is_some_and(|w| {
                                            w.get_assistant_edit_model().trim().is_empty()
                                        });
                                    if current_empty {
                                        auto_model = models.first().cloned();
                                    }
                                }
                                assistant_discovered_models = models;
                            }
                            Err(err) => {
                                assistant_discovered_models.clear();
                                assistant_scan_message = err;
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            if let Some(first_model) = auto_model {
                                settings_win
                                    .set_assistant_edit_model(SharedString::from(first_model));
                            }
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                        }
                    }
                    TrayUiMessage::AssistantModelFilterChanged(query) => {
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            apply_assistant_model_filter(
                                settings_win,
                                &assistant_discovered_models,
                                &query,
                            );
                        }
                    }
                    TrayUiMessage::AssistantSaveConfig {
                        base_url,
                        model,
                        api_key,
                    } => {
                        let save_preset = assistant_draft_preset;
                        let is_cloud = assistant_draft_kind == AssistantProviderKind::Cloud;
                        if !save_preset.is_builtin_local() {
                            local_llm_manager.shutdown();
                        }
                        let key_trimmed = api_key.trim();
                        if is_cloud && save_preset.shows_api_key() && !key_trimmed.is_empty() {
                            if let Err(err) = store_provider_api_key(save_preset, key_trimmed) {
                                warn!(error = %err, "failed to store provider API key in Windows Credential Manager");
                            }
                        }
                        let effective_url = if base_url.trim().is_empty() {
                            save_preset.default_base_url().to_owned()
                        } else {
                            base_url.trim().to_owned()
                        };
                        let effective_model = if model.trim().is_empty() {
                            if !is_cloud {
                                assistant_discovered_models
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| save_preset.model_placeholder().to_owned())
                            } else {
                                save_preset.model_placeholder().to_owned()
                            }
                        } else {
                            model.trim().to_owned()
                        };
                        config.assistant.save_provider_state(
                            save_preset,
                            &effective_url,
                            &effective_model,
                        );
                        let profile = config.assistant.active_profile_mut();
                        profile.provider_kind = assistant_draft_kind;
                        profile.provider_preset = save_preset;
                        profile.name = save_preset.label().to_owned();
                        profile.base_url = effective_url;
                        profile.model = effective_model;
                        profile.api_key_ref = (is_cloud
                            && save_preset.shows_api_key()
                            && has_provider_api_key(save_preset))
                        .then(|| save_preset.credential_target_name());
                        config.sanitize();
                        let saved_url = config
                            .assistant
                            .active_profile()
                            .map(|p| p.base_url.clone())
                            .unwrap_or_default();
                        active_assistant_request_id =
                            active_assistant_request_id.wrapping_add(1);
                        assistant_test_status = 2;
                        assistant_test_message = "Ayarlar kaydedildi".to_owned();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if config.voice.enabled {
                            voice_cell.borrow_mut().request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Stt,
                                None,
                            );
                        }
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_assistant_loading(false);
                            sync_assistant_to_island(&ui, &config);
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                            sync_voice_to_settings(settings_win, &config, &voice_cell.borrow());
                        }
                        if should_auto_scan_assistant(&config, assistant_draft_preset)
                            && !saved_url.is_empty()
                        {
                            let _ = loop_msg_tx.send(TrayUiMessage::AssistantScanModels {
                                base_url: saved_url,
                                api_key: String::new(),
                            });
                        }
                    }
                    TrayUiMessage::AssistantSaveAndTest {
                        base_url,
                        model,
                        api_key,
                    } => {
                        let save_preset = assistant_draft_preset;
                        let is_cloud = assistant_draft_kind == AssistantProviderKind::Cloud;
                        if !save_preset.is_builtin_local() {
                            local_llm_manager.shutdown();
                        }
                        let key_trimmed = api_key.trim();
                        if is_cloud && save_preset.shows_api_key() && !key_trimmed.is_empty() {
                            if let Err(err) = store_provider_api_key(save_preset, key_trimmed) {
                                warn!(error = %err, "failed to store provider API key in Windows Credential Manager");
                            }
                        }
                        let effective_url = if base_url.trim().is_empty() {
                            save_preset.default_base_url().to_owned()
                        } else {
                            base_url.trim().to_owned()
                        };
                        let effective_model = if model.trim().is_empty() {
                            if !is_cloud {
                                assistant_discovered_models
                                    .first()
                                    .cloned()
                                    .unwrap_or_else(|| save_preset.model_placeholder().to_owned())
                            } else {
                                save_preset.model_placeholder().to_owned()
                            }
                        } else {
                            model.trim().to_owned()
                        };
                        config.assistant.save_provider_state(
                            save_preset,
                            &effective_url,
                            &effective_model,
                        );
                        let profile = config.assistant.active_profile_mut();
                        profile.provider_kind = assistant_draft_kind;
                        profile.provider_preset = save_preset;
                        profile.name = save_preset.label().to_owned();
                        profile.base_url = effective_url.clone();
                        profile.model = effective_model.clone();
                        profile.api_key_ref = (is_cloud
                            && save_preset.shows_api_key()
                            && has_provider_api_key(save_preset))
                        .then(|| save_preset.credential_target_name());
                        config.sanitize();
                        active_assistant_request_id =
                            active_assistant_request_id.wrapping_add(1);
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if config.voice.enabled {
                            voice_cell.borrow_mut().request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Stt,
                                None,
                            );
                        }
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_assistant_loading(false);
                            sync_assistant_to_island(&ui, &config);
                        }

                        assistant_test_id = assistant_test_id.wrapping_add(1);
                        let test_id = assistant_test_id;
                        assistant_test_status = 1;
                        assistant_test_message = if save_preset.is_builtin_local() {
                            "Dahili model başlatılıyor ve test ediliyor...".to_owned()
                        } else if is_cloud {
                            "Bağlantı test ediliyor...".to_owned()
                        } else {
                            "Yerel sunucu kontrol ediliyor...".to_owned()
                        };
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                            sync_voice_to_settings(settings_win, &config, &voice_cell.borrow());
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                        if save_preset.is_builtin_local() {
                            let mgr = Arc::clone(&local_llm_manager);
                            let tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn(async move {
                                let result = mgr.test_connection().await;
                                let _ = tx.send(TrayUiMessage::AssistantTestCompleted {
                                    test_id,
                                    result,
                                });
                            });
                            continue;
                        }
                        let mut probe_profile = config
                            .assistant
                            .active_profile()
                            .cloned()
                            .unwrap_or_else(AssistantProfile::default_neutral);
                        probe_profile.provider_kind = assistant_draft_kind;
                        probe_profile.provider_preset = save_preset;
                        probe_profile.name = save_preset.label().to_owned();
                        probe_profile.base_url = effective_url;
                        probe_profile.model = effective_model;
                        probe_profile.sanitize();
                        let draft_key = if is_cloud {
                            key_trimmed.to_owned()
                        } else {
                            String::new()
                        };
                        let tx = loop_msg_tx.clone();
                        rt_handle_for_loop.spawn_blocking(move || {
                            let resolved_key = if !is_cloud {
                                None
                            } else if !draft_key.is_empty() {
                                Some(draft_key)
                            } else if probe_profile.provider_preset.shows_api_key() {
                                load_provider_api_key(probe_profile.provider_preset)
                                    .ok()
                                    .flatten()
                            } else {
                                None
                            };
                            let target = AssistantRequestTarget {
                                profile: probe_profile,
                                api_key: resolved_key,
                            };
                            let result = test_assistant_profile(&target);
                            let _ = tx.send(TrayUiMessage::AssistantTestCompleted {
                                test_id,
                                result,
                            });
                        });
                    }
                    TrayUiMessage::AssistantClearApiKey => {
                        let clear_preset = assistant_draft_preset;
                        let _ = delete_provider_api_key(clear_preset);
                        let profile = config.assistant.active_profile_mut();
                        if profile.provider_preset == clear_preset {
                            profile.api_key_ref = None;
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        }
                        if config.voice.enabled {
                            voice_cell.borrow_mut().request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Silent,
                                None,
                            );
                        }
                        assistant_scan_id = assistant_scan_id.wrapping_add(1);
                        assistant_scanning = false;
                        assistant_discovered_models.clear();
                        assistant_scan_message.clear();
                        assistant_test_id = assistant_test_id.wrapping_add(1);
                        assistant_test_status = 0;
                        assistant_test_message.clear();
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                            sync_voice_to_settings(settings_win, &config, &voice_cell.borrow());
                        }
                    }
                    TrayUiMessage::AssistantTestConfig {
                        base_url,
                        model,
                        api_key,
                    } => {
                        assistant_test_id = assistant_test_id.wrapping_add(1);
                        let test_id = assistant_test_id;
                        let is_cloud = assistant_draft_kind == AssistantProviderKind::Cloud;
                        assistant_test_status = 1;
                        assistant_test_message = if is_cloud {
                            "Bağlantı test ediliyor...".to_owned()
                        } else {
                            "Yerel sunucu kontrol ediliyor...".to_owned()
                        };
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                        }
                        let mut probe_profile = config
                            .assistant
                            .active_profile()
                            .cloned()
                            .unwrap_or_else(AssistantProfile::default_neutral);
                        probe_profile.provider_kind = assistant_draft_kind;
                        probe_profile.provider_preset = assistant_draft_preset;
                        probe_profile.name = assistant_draft_preset.label().to_owned();
                        probe_profile.base_url = if base_url.trim().is_empty() {
                            assistant_draft_preset.default_base_url().to_owned()
                        } else {
                            base_url.trim().to_owned()
                        };
                        probe_profile.model = if model.trim().is_empty() {
                            assistant_draft_preset.model_placeholder().to_owned()
                        } else {
                            model.trim().to_owned()
                        };
                        probe_profile.sanitize();
                        let draft_key = if is_cloud {
                            api_key.trim().to_owned()
                        } else {
                            String::new()
                        };
                        let tx = loop_msg_tx.clone();
                        rt_handle_for_loop.spawn_blocking(move || {
                            let resolved_key = if !is_cloud {
                                None
                            } else if !draft_key.is_empty() {
                                Some(draft_key)
                            } else if probe_profile.provider_preset.shows_api_key() {
                                load_provider_api_key(probe_profile.provider_preset)
                                    .ok()
                                    .flatten()
                            } else {
                                None
                            };
                            let target = AssistantRequestTarget {
                                profile: probe_profile,
                                api_key: resolved_key,
                            };
                            let result = test_assistant_profile(&target);
                            let _ = tx.send(TrayUiMessage::AssistantTestCompleted {
                                test_id,
                                result,
                            });
                        });
                    }
                    TrayUiMessage::AssistantTestCompleted { test_id, result } => {
                        if test_id != assistant_test_id {
                            continue;
                        }
                        assistant_test_status = if result.ok { 2 } else { 3 };
                        assistant_test_message = result.message;
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                    }
                    TrayUiMessage::LocalLlmDownload => {
                        if !local_llm_ui.downloading {
                            // Activate built-in profile cleanly so download -> immediate use works.
                            let profile = config.assistant.active_profile_mut();
                            profile.provider_kind = AssistantProviderKind::Local;
                            profile.provider_preset = AssistantProviderPreset::VeilXBuiltin;
                            profile.name = AssistantProviderPreset::VeilXBuiltin.label().to_owned();
                            profile.base_url.clear();
                            profile.model = AssistantProviderPreset::VeilXBuiltin
                                .model_placeholder()
                                .to_owned();
                            profile.api_key_ref = None;
                            assistant_draft_kind = AssistantProviderKind::Local;
                            assistant_draft_preset = AssistantProviderPreset::VeilXBuiltin;
                            config.sanitize();
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            if let Some(ui) = app_weak.upgrade() {
                                sync_assistant_to_island(&ui, &config);
                            }

                            let custom_gguf = config
                                .assistant
                                .local_llm
                                .custom_gguf_path
                                .as_deref()
                                .filter(|p| Path::new(p).is_file())
                                .map(ToOwned::to_owned);
                            if custom_gguf.is_none()
                                && config.assistant.local_llm.custom_gguf_path.is_some()
                            {
                                config.assistant.local_llm.custom_gguf_path = None;
                                save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            }
                            let expected_mb = if custom_gguf.is_some() {
                                u32::try_from(LLAMA_SERVER_ZIP_BYTES / (1024 * 1024)).unwrap_or(31)
                            } else {
                                u32::try_from(
                                    (DEFAULT_GGUF_BYTES + LLAMA_SERVER_ZIP_BYTES) / (1024 * 1024),
                                )
                                .unwrap_or(5305)
                            };
                            let cancel = local_llm_ui.begin_download(expected_mb);
                            let llm_dir_dl = local_llm_dir.clone();
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                sync_local_llm_to_settings(
                                    settings_win,
                                    &config,
                                    &local_llm_dir,
                                    &local_llm_manager,
                                    &local_llm_ui,
                                );
                            }
                            let dl_tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn(async move {
                                let avail_bytes = available_disk_space_bytes(&llm_dir_dl);
                                let res = download_local_llm_assets(
                                    &llm_dir_dl,
                                    custom_gguf.as_deref(),
                                    avail_bytes,
                                    cancel,
                                    |progress| {
                                        let _ = dl_tx.send(
                                            TrayUiMessage::LocalLlmDownloadProgress(progress),
                                        );
                                    },
                                )
                                .await;
                                let _ = dl_tx.send(TrayUiMessage::LocalLlmDownloadCompleted(res));
                            });
                        }
                    }
                    TrayUiMessage::LocalLlmDownloadProgress(progress) => {
                        local_llm_ui.update_progress(progress);
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                    }
                    TrayUiMessage::LocalLlmDownloadCompleted(result) => {
                        local_llm_ui.complete_download(result);
                        local_llm_manager.update_config(build_local_llm_manager_config(
                            &local_llm_dir,
                            &config.assistant.local_llm,
                            &rt_handle_for_loop,
                        ));
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                    }
                    TrayUiMessage::LocalLlmDownloadCancel => {
                        local_llm_ui.cancel_download();
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                    }
                    TrayUiMessage::LocalLlmPickGguf => {
                        let tx = loop_msg_tx.clone();
                        rt_handle_for_loop.spawn_blocking(move || {
                            if let Some(selected) = pick_gguf_file_dialog(0) {
                                let _ = tx.send(TrayUiMessage::LocalLlmGgufPicked(selected));
                            }
                        });
                    }
                    TrayUiMessage::LocalLlmGgufPicked(path) => {
                        let path_str = path.to_string_lossy().into_owned();
                        config.assistant.local_llm.custom_gguf_path = Some(path_str);
                        let profile = config.assistant.active_profile_mut();
                        profile.provider_kind = AssistantProviderKind::Local;
                        profile.provider_preset = AssistantProviderPreset::VeilXBuiltin;
                        profile.name = AssistantProviderPreset::VeilXBuiltin.label().to_owned();
                        profile.base_url.clear();
                        profile.model = path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "VeilX-Assistant-9B-v3".to_owned());
                        profile.api_key_ref = None;
                        assistant_draft_kind = AssistantProviderKind::Local;
                        assistant_draft_preset = AssistantProviderPreset::VeilXBuiltin;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        local_llm_manager.update_config(build_local_llm_manager_config(
                            &local_llm_dir,
                            &config.assistant.local_llm,
                            &rt_handle_for_loop,
                        ));
                        local_llm_ui.status = if is_llama_server_installed(&local_llm_dir) {
                            "Mevcut .gguf modeli bağlandı ve kullanıma hazır.".to_owned()
                        } else {
                            "Mevcut .gguf seçildi · Vulkan çalışma motoru (~31 MB) indiriliyor..."
                                .to_owned()
                        };
                        if let Some(ui) = app_weak.upgrade() {
                            sync_assistant_to_island(&ui, &config);
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                        if !is_llama_server_installed(&local_llm_dir) {
                            let _ = loop_msg_tx.send(TrayUiMessage::LocalLlmDownload);
                        }
                    }
                    TrayUiMessage::LocalLlmToggleUnloadOnGame => {
                        config.assistant.local_llm.unload_on_game =
                            !config.assistant.local_llm.unload_on_game;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                    }
                    TrayUiMessage::LocalLlmIdleTimeoutChanged(secs) => {
                        config.assistant.local_llm.idle_timeout_secs =
                            u64::try_from(secs).unwrap_or(300);
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        local_llm_manager.update_config(build_local_llm_manager_config(
                            &local_llm_dir,
                            &config.assistant.local_llm,
                            &rt_handle_for_loop,
                        ));
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                    }
                    TrayUiMessage::LocalLlmRemove => {
                        local_llm_manager.shutdown();
                        config.assistant.local_llm.custom_gguf_path = None;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        local_llm_manager.update_config(build_local_llm_manager_config(
                            &local_llm_dir,
                            &config.assistant.local_llm,
                            &rt_handle_for_loop,
                        ));
                        match remove_local_llm_files(&local_llm_dir) {
                            Ok(()) => {
                                local_llm_ui.status = "Dahili asistan modeli kaldırıldı.".to_owned();
                            }
                            Err(err) => {
                                local_llm_ui.status = format!("Kaldırılamadı: {err}");
                            }
                        }
                        assistant_test_status = 0;
                        assistant_test_message.clear();
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_assistant_to_settings(
                                settings_win,
                                &config,
                                assistant_draft_kind,
                                assistant_draft_preset,
                                assistant_scanning,
                                &assistant_discovered_models,
                                &assistant_scan_message,
                                assistant_test_status,
                                &assistant_test_message,
                                None,
                            );
                            sync_local_llm_to_settings(
                                settings_win,
                                &config,
                                &local_llm_dir,
                                &local_llm_manager,
                                &local_llm_ui,
                            );
                        }
                    }
                    TrayUiMessage::VoiceEventReceived(ev) => {
                        match ev {
                            VoiceEvent::WakeWordDetected { .. } | VoiceEvent::SpeechStarted => {
                                voice_reject_timer.stop();
                                eye_mood_reset_timer.stop();
                                answer_auto_close_timer.stop();
                                follow_up_safety_timer.stop();
                                answer_shown_at = None;
                                answer_close_pending = false;
                                active_voice_session_open = true;
                                awaiting_follow_up_voice = false;
                                follow_up_context = None;
                                follow_up_depth = 0;
                                let _ = tray_cmd_tx
                                    .try_send(IslandCommand::SetAssistantAnswerPill(false));
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Listening;
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_voice_ui_state(1);
                                    ui.set_voice_status_text(SharedString::from("Dinleniyor..."));
                                    ui.set_eye_mood(EyeMood::Listening.to_index());
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(true));
                            }
                            VoiceEvent::StateChanged(VoiceState::Transcribing) => {
                                if !active_voice_session_open {
                                    continue;
                                }
                                follow_up_safety_timer.stop();
                                eye_mood_reset_timer.stop();
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Thinking;
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_voice_ui_state(2);
                                    ui.set_voice_status_text(SharedString::from("İşleniyor..."));
                                    ui.set_eye_mood(EyeMood::Thinking.to_index());
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                                if !awaiting_follow_up_voice {
                                    let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(true));
                                }
                            }
                            VoiceEvent::TranscriptReady(text) => {
                                voice_reject_timer.stop();
                                follow_up_safety_timer.stop();
                                if !active_voice_session_open {
                                    continue;
                                }
                                active_voice_session_open = false;
                                let trimmed = text.trim();
                                if trimmed.is_empty() {
                                    awaiting_follow_up_voice = false;
                                    follow_up_context = None;
                                    follow_up_depth = 0;
                                    let _ =
                                        tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                                    let _ = tray_cmd_tx
                                        .try_send(IslandCommand::SetAssistantAnswerPill(false));
                                    lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                                    if let Some(ui) = app_weak.upgrade() {
                                        ui.set_voice_ui_state(0);
                                        ui.set_voice_status_text(SharedString::from(""));
                                        ui.set_eye_mood(EyeMood::Idle.to_index());
                                        ui.set_eye_anim_phase(0.0);
                                    }
                                    if let Some(guards) = guards_cell.borrow().as_ref() {
                                        guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                    }
                                } else {
                                    if !config.assistant.enabled {
                                        config.assistant.enabled = true;
                                        config.sanitize();
                                        save_and_broadcast_config(
                                            &config,
                                            &tray_paths,
                                            &tray_cmd_tx,
                                        );
                                        if let Some(ui) = app_weak.upgrade() {
                                            sync_assistant_to_island(&ui, &config);
                                        }
                                    }
                                    // Keep the active Eyes surface in `Thinking` mood while the LLM
                                    // processes the command; when the reply arrives, it opens or
                                    // updates the sleek medium Split Answer View.
                                    lock_anim(&anim_for_loop).eye_mood = EyeMood::Thinking;
                                    if let Some(ui) = app_weak.upgrade() {
                                        ui.set_voice_ui_state(2);
                                        ui.set_eye_mood(EyeMood::Thinking.to_index());
                                    }
                                    if let Some(guards) = guards_cell.borrow().as_ref() {
                                        guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                    }
                                    if !awaiting_follow_up_voice {
                                        let _ =
                                            tray_cmd_tx.try_send(IslandCommand::SetVoicePill(true));
                                    }
                                    let _ = loop_msg_tx.send(
                                        TrayUiMessage::AssistantSubmitFromVoice(trimmed.to_owned()),
                                    );
                                }
                            }
                            VoiceEvent::SpeakerRejected { .. } => {
                                follow_up_safety_timer.stop();
                                if !active_voice_session_open {
                                    continue;
                                }
                                active_voice_session_open = false;
                                awaiting_follow_up_voice = false;
                                follow_up_context = None;
                                follow_up_depth = 0;
                                eye_mood_reset_timer.stop();
                                answer_auto_close_timer.stop();
                                let _ = tray_cmd_tx
                                    .try_send(IslandCommand::SetAssistantAnswerPill(false));
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Error;
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_voice_ui_state(3);
                                    ui.set_voice_status_text(SharedString::from(
                                        "Ses doğrulanamadı",
                                    ));
                                    ui.set_eye_mood(EyeMood::Error.to_index());
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(true));
                                push_and_sync_notification(
                                    &app_weak,
                                    &mut notification_store,
                                    "Ses doğrulaması reddedildi",
                                    "Komut konuşmacı doğrulamasından geçemedi.",
                                    NotificationCategory::Voice,
                                );
                                let clear_tx = loop_msg_tx.clone();
                                voice_reject_timer.start(
                                    TimerMode::SingleShot,
                                    EYE_ERROR_HOLD_DURATION,
                                    move || {
                                        let _ = clear_tx.send(TrayUiMessage::VoiceClearRejectedPill);
                                    },
                                );
                            }
                            VoiceEvent::CommandTimeout => {
                                voice_reject_timer.stop();
                                eye_mood_reset_timer.stop();
                                follow_up_safety_timer.stop();
                                active_voice_session_open = false;
                                awaiting_follow_up_voice = false;
                                follow_up_context = None;
                                follow_up_depth = 0;
                                answer_shown_at = None;
                                answer_close_pending = false;
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                                let _ = tray_cmd_tx
                                    .try_send(IslandCommand::SetAssistantAnswerPill(false));
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_voice_ui_state(0);
                                    ui.set_voice_status_text(SharedString::from(""));
                                    ui.set_eye_mood(EyeMood::Idle.to_index());
                                    ui.set_eye_anim_phase(0.0);
                                }
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                            }
                            VoiceEvent::Error(msg) => {
                                warn!(error = %msg, "voice pipeline error");
                                voice_reject_timer.stop();
                                eye_mood_reset_timer.stop();
                                answer_auto_close_timer.stop();
                                follow_up_safety_timer.stop();
                                active_voice_session_open = false;
                                awaiting_follow_up_voice = false;
                                follow_up_context = None;
                                follow_up_depth = 0;
                                let lower_msg = msg.to_ascii_lowercase();
                                let guidance_msg = if lower_msg
                                    .contains("local whisper model or server binary is not installed")
                                {
                                    Some(MISSING_LOCAL_WHISPER_USER_MESSAGE)
                                } else if lower_msg.contains("api key is missing") {
                                    Some(MISSING_STT_KEY_USER_MESSAGE)
                                } else {
                                    None
                                };
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Error;
                                if let Some(user_guidance) = guidance_msg {
                                    let _ =
                                        tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                                    if let Some(ui) = app_weak.upgrade() {
                                        ui.set_voice_ui_state(0);
                                        ui.set_voice_status_text(SharedString::from(""));
                                        ui.set_eye_mood(EyeMood::Error.to_index());
                                        ui.set_assistant_answer_text(SharedString::from(
                                            user_guidance,
                                        ));
                                        ui.set_assistant_answer_error(true);
                                    }
                                    if let Some(guards) = guards_cell.borrow().as_ref() {
                                        guards.timers.sync(
                                            &app_weak,
                                            &anim_for_loop,
                                            &loop_msg_tx,
                                        );
                                    }
                                    let _ = tray_cmd_tx
                                        .try_send(IslandCommand::SetAssistantAnswerPill(true));
                                    answer_shown_at = Some(Instant::now());
                                    answer_close_pending = false;
                                    let reset_tx = loop_msg_tx.clone();
                                    eye_mood_reset_timer.start(
                                        TimerMode::SingleShot,
                                        EYE_ERROR_HOLD_DURATION,
                                        move || {
                                            let _ =
                                                reset_tx.send(TrayUiMessage::EyeMoodResetToIdle);
                                        },
                                    );
                                    if !answer_hovered {
                                        let close_tx = loop_msg_tx.clone();
                                        answer_auto_close_timer.start(
                                            TimerMode::SingleShot,
                                            ASSISTANT_ANSWER_AUTO_CLOSE_DURATION,
                                            move || {
                                                let _ = close_tx.send(
                                                    TrayUiMessage::AssistantAnswerAutoClose,
                                                );
                                            },
                                        );
                                    }
                                } else {
                                    let _ = tray_cmd_tx
                                        .try_send(IslandCommand::SetAssistantAnswerPill(false));
                                    let _ =
                                        tray_cmd_tx.try_send(IslandCommand::SetVoicePill(true));
                                    if let Some(ui) = app_weak.upgrade() {
                                        ui.set_voice_ui_state(3);
                                        ui.set_voice_status_text(SharedString::from("Ses hatası"));
                                        ui.set_eye_mood(EyeMood::Error.to_index());
                                    }
                                    if let Some(guards) = guards_cell.borrow().as_ref() {
                                        guards.timers.sync(
                                            &app_weak,
                                            &anim_for_loop,
                                            &loop_msg_tx,
                                        );
                                    }
                                    let clear_tx = loop_msg_tx.clone();
                                    voice_reject_timer.start(
                                        TimerMode::SingleShot,
                                        EYE_ERROR_HOLD_DURATION,
                                        move || {
                                            let _ = clear_tx
                                                .send(TrayUiMessage::VoiceClearRejectedPill);
                                        },
                                    );
                                }
                                let mut vc = voice_cell.borrow_mut();
                                vc.pack_message = guidance_msg
                                    .map(ToOwned::to_owned)
                                    .unwrap_or(msg);
                                if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                    sync_voice_to_settings(settings_win, &config, &vc);
                                }
                            }
                            VoiceEvent::SpeechEnded
                            | VoiceEvent::SpeakerAccepted { .. }
                            | VoiceEvent::StateChanged(_) => {}
                        }
                    }
                    TrayUiMessage::VoiceEngineSynced {
                        generation,
                        status_target,
                        pre_message,
                        result,
                    } => {
                        let mut vc = voice_cell.borrow_mut();
                        vc.apply_synced_engine(
                            generation,
                            status_target,
                            pre_message,
                            result,
                            &rt_handle_for_loop,
                            loop_msg_tx.clone(),
                        );
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceClearRejectedPill => {
                        if let Some(ui) = app_weak.upgrade() {
                            if ui.get_voice_ui_state() == 3 {
                                ui.set_voice_ui_state(0);
                                ui.set_voice_status_text(SharedString::from(""));
                                ui.set_eye_mood(EyeMood::Idle.to_index());
                                ui.set_eye_anim_phase(0.0);
                                lock_anim(&anim_for_loop).eye_mood = EyeMood::Idle;
                                if let Some(guards) = guards_cell.borrow().as_ref() {
                                    guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                                }
                                let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                            }
                        }
                    }
                    TrayUiMessage::VoiceManualTriggerPressed => {
                        let is_active = lock_anim(&anim_for_loop).eye_mood.is_active()
                            || active_voice_session_open
                            || awaiting_follow_up_voice
                            || answer_shown_at.is_some()
                            || app_weak.upgrade().is_some_and(|ui| {
                                ui.get_assistant_loading()
                                    || (ui.get_view_mode() == 1
                                        && (ui.get_pill_kind() == 3 || ui.get_pill_kind() == 4))
                            });
                        let missing_stt_guidance = if voice_cell.borrow().is_running() {
                            if config.voice.stt_mode == SttMode::LocalWhisper {
                                (!voice_cell
                                    .borrow()
                                    .is_local_whisper_ready(config.voice.local_whisper.model))
                                .then_some(MISSING_LOCAL_WHISPER_USER_MESSAGE)
                            } else {
                                resolve_effective_stt_config(&config)
                                    .api_key
                                    .trim()
                                    .is_empty()
                                    .then_some(MISSING_STT_KEY_USER_MESSAGE)
                            }
                        } else {
                            None
                        };
                        if is_active {
                            // Pressing Copilot key or Alt+Shift+V while active cancels immediately.
                            let _ = loop_msg_tx.send(TrayUiMessage::AssistantCancelRequested);
                        } else if let Some(guidance_msg) = missing_stt_guidance {
                            // Clear, actionable Split Answer guidance instead of silent red eyes.
                            voice_reject_timer.stop();
                            eye_mood_reset_timer.stop();
                            answer_auto_close_timer.stop();
                            follow_up_safety_timer.stop();
                            active_voice_session_open = false;
                            awaiting_follow_up_voice = false;
                            follow_up_context = None;
                            follow_up_depth = 0;
                            let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                            lock_anim(&anim_for_loop).eye_mood = EyeMood::Error;
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_voice_ui_state(0);
                                ui.set_voice_status_text(SharedString::from(""));
                                ui.set_eye_mood(EyeMood::Error.to_index());
                                ui.set_assistant_answer_text(SharedString::from(guidance_msg));
                                ui.set_assistant_answer_error(true);
                            }
                            if let Some(guards) = guards_cell.borrow().as_ref() {
                                guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                            }
                            let _ = tray_cmd_tx
                                .try_send(IslandCommand::SetAssistantAnswerPill(true));
                            answer_shown_at = Some(Instant::now());
                            answer_close_pending = false;
                            let reset_tx = loop_msg_tx.clone();
                            eye_mood_reset_timer.start(
                                TimerMode::SingleShot,
                                EYE_ERROR_HOLD_DURATION,
                                move || {
                                    let _ = reset_tx.send(TrayUiMessage::EyeMoodResetToIdle);
                                },
                            );
                            if !answer_hovered {
                                let close_tx = loop_msg_tx.clone();
                                answer_auto_close_timer.start(
                                    TimerMode::SingleShot,
                                    ASSISTANT_ANSWER_AUTO_CLOSE_DURATION,
                                    move || {
                                        let _ = close_tx
                                            .send(TrayUiMessage::AssistantAnswerAutoClose);
                                    },
                                );
                            }
                        } else if voice_cell.borrow().trigger_manual_listen() {
                            voice_reject_timer.stop();
                            eye_mood_reset_timer.stop();
                            answer_auto_close_timer.stop();
                            follow_up_safety_timer.stop();
                            answer_shown_at = None;
                            answer_close_pending = false;
                            active_voice_session_open = true;
                            awaiting_follow_up_voice = false;
                            follow_up_context = None;
                            follow_up_depth = 0;
                            let _ = tray_cmd_tx
                                .try_send(IslandCommand::SetAssistantAnswerPill(false));
                            lock_anim(&anim_for_loop).eye_mood = EyeMood::Listening;
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_voice_ui_state(1);
                                ui.set_voice_status_text(SharedString::from("Dinleniyor..."));
                                ui.set_eye_mood(EyeMood::Listening.to_index());
                            }
                            if let Some(guards) = guards_cell.borrow().as_ref() {
                                guards.timers.sync(&app_weak, &anim_for_loop, &loop_msg_tx);
                            }
                            let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(true));
                        }
                    }
                    TrayUiMessage::VoiceToggleEnabled => {
                        config.voice.enabled = !config.voice.enabled;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            if let Some(watcher) = guards.voice_trigger_watcher.as_ref() {
                                watcher.update_config(build_voice_trigger_config(&config.voice));
                            }
                        }
                        let mut vc = voice_cell.borrow_mut();
                        if config.voice.enabled {
                            vc.pack_message = "Sesli asistan başlatılıyor...".to_owned();
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Pack,
                                None,
                            );
                        } else {
                            vc.pack_message =
                                "Sesli asistan kapatıldı (%0 CPU, mikrofon kapalı).".to_owned();
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Silent,
                                None,
                            );
                            let _ = tray_cmd_tx.try_send(IslandCommand::SetVoicePill(false));
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceToggleHotkey => {
                        config.voice.voice_hotkey_enabled = !config.voice.voice_hotkey_enabled;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            if let Some(watcher) = guards.voice_trigger_watcher.as_ref() {
                                watcher.update_config(build_voice_trigger_config(&config.voice));
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &voice_cell.borrow());
                        }
                    }
                    TrayUiMessage::VoiceToggleCopilotKey => {
                        config.voice.copilot_key_enabled = !config.voice.copilot_key_enabled;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            if let Some(watcher) = guards.voice_trigger_watcher.as_ref() {
                                watcher.update_config(build_voice_trigger_config(&config.voice));
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &voice_cell.borrow());
                        }
                    }
                    TrayUiMessage::VoiceToggleCopilotSuppressHook => {
                        config.voice.copilot_key_suppress_hook =
                            !config.voice.copilot_key_suppress_hook;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            if let Some(watcher) = guards.voice_trigger_watcher.as_ref() {
                                watcher.update_config(build_voice_trigger_config(&config.voice));
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &voice_cell.borrow());
                        }
                    }
                    TrayUiMessage::FullscreenActiveChanged(active) => {
                        fullscreen_hook_active = active;
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            if let Some(watcher) = guards.voice_trigger_watcher.as_ref() {
                                watcher.set_hook_suspended(
                                    fullscreen_hook_active || gamestrip_hook_active,
                                );
                            }
                        }
                    }
                    TrayUiMessage::GameStripActiveChanged(active) => {
                        gamestrip_hook_active = active;
                        if let Some(guards) = guards_cell.borrow().as_ref() {
                            if let Some(watcher) = guards.voice_trigger_watcher.as_ref() {
                                watcher.set_hook_suspended(
                                    fullscreen_hook_active || gamestrip_hook_active,
                                );
                            }
                        }
                        if active
                            && config.assistant.local_llm.unload_on_game
                            && local_llm_manager.is_running()
                        {
                            local_llm_manager.unload_for_game();
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                sync_local_llm_to_settings(
                                    settings_win,
                                    &config,
                                    &local_llm_dir,
                                    &local_llm_manager,
                                    &local_llm_ui,
                                );
                            }
                        }
                    }
                    TrayUiMessage::VoiceDownloadPack => {
                        let mut vc = voice_cell.borrow_mut();
                        if !vc.pack_downloading {
                            vc.pack_downloading = true;
                            vc.pack_download_file = "Hazırlanıyor...".to_owned();
                            vc.pack_download_progress = 0.0;
                            vc.pack_message = String::new();
                            let models_dir = vc.models_dir().clone();
                            let hey_override = (!config.voice.hey_veil_model_url.trim().is_empty())
                                .then(|| config.voice.hey_veil_model_url.clone());
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                sync_voice_to_settings(settings_win, &config, &vc);
                            }
                            drop(vc);
                            let dl_tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn(async move {
                                let res = download_missing_voice_models(
                                    &models_dir,
                                    hey_override.as_deref(),
                                    |file, progress| {
                                        let _ = dl_tx.send(TrayUiMessage::VoicePackProgress {
                                            file: file.to_owned(),
                                            progress,
                                        });
                                    },
                                )
                                .await
                                .map_err(|e| e.to_string());
                                let _ = dl_tx.send(TrayUiMessage::VoicePackCompleted(res));
                            });
                        }
                    }
                    TrayUiMessage::VoicePackProgress { file, progress } => {
                        let mut vc = voice_cell.borrow_mut();
                        vc.pack_download_file = file;
                        vc.pack_download_progress = progress;
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoicePackCompleted(result) => {
                        let mut vc = voice_cell.borrow_mut();
                        vc.pack_downloading = false;
                        vc.pack_download_file.clear();
                        vc.pack_download_progress = 0.0;
                        match result {
                            Ok(()) => {
                                vc.pack_message = "Voice Pack başarıyla indirildi.".to_owned();
                                if config.voice.enabled {
                                    vc.request_sync(
                                        &config,
                                        &rt_handle_for_loop,
                                        loop_msg_tx.clone(),
                                        VoiceSyncStatusTarget::Pack,
                                        None,
                                    );
                                }
                            }
                            Err(err) => {
                                vc.pack_message = format!("İndirme hatası: {err}");
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceSetWakewordThreshold(pct) => {
                        config.voice.wakeword_threshold = (pct.clamp(40, 90) as f32) / 100.0;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let mut vc = voice_cell.borrow_mut();
                        if config.voice.enabled {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Pack,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceToggleSpeakerLock => {
                        config.voice.speaker_lock_enabled = !config.voice.speaker_lock_enabled;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let mut vc = voice_cell.borrow_mut();
                        if config.voice.enabled {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Pack,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceSetSpeakerThreshold(pct) => {
                        config.voice.speaker_threshold = (pct.clamp(35, 75) as f32) / 100.0;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let mut vc = voice_cell.borrow_mut();
                        if config.voice.enabled && config.voice.speaker_lock_enabled {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Pack,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceEnrollStart => {
                        let mut vc = voice_cell.borrow_mut();
                        if let Err(err) = vc.start_enrollment() {
                            vc.enroll_status = err;
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceEnrollToggleRecord => {
                        let mut vc = voice_cell.borrow_mut();
                        if !vc.is_enroll_recording() {
                            if let Err(err) = vc.begin_step_recording() {
                                vc.enroll_status = err;
                            }
                        } else {
                            match vc.finish_step_recording() {
                                Ok(Some(recordings)) => {
                                    let models_dir = vc.models_dir().clone();
                                    let threshold = config.voice.speaker_threshold;
                                    let enroll_tx = loop_msg_tx.clone();
                                    rt_handle_for_loop.spawn_blocking(move || {
                                        let res =
                                            run_enrollment_job(models_dir, recordings, threshold);
                                        let _ = enroll_tx
                                            .send(TrayUiMessage::VoiceEnrollCompleted(res));
                                    });
                                }
                                Ok(None) => {}
                                Err(err) => {
                                    vc.enroll_status = err;
                                }
                            }
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceEnrollCancel => {
                        let mut vc = voice_cell.borrow_mut();
                        vc.cancel_enrollment();
                        if config.voice.enabled {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Pack,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceEnrollCompleted(result) => {
                        let mut vc = voice_cell.borrow_mut();
                        vc.complete_enrollment(result);
                        if config.voice.enabled {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Pack,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceDeleteVoiceprint => {
                        let mut vc = voice_cell.borrow_mut();
                        if let Err(err) = vc.delete_voiceprint() {
                            vc.enroll_status = err;
                        }
                        if config.voice.enabled {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Pack,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceSttModeChanged(idx) => {
                        config.voice.stt_mode = SttMode::from_index(idx);
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let mut vc = voice_cell.borrow_mut();
                        vc.stt_status.clear();
                        if config.voice.enabled {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Stt,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceSttProviderChanged(idx) => {
                        let provider = DedicatedSttProvider::from_index(idx);
                        config.voice.stt_provider = provider;
                        config.voice.stt_base_url = provider.default_base_url().to_owned();
                        config.voice.stt_model = provider.default_model().to_owned();
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let mut vc = voice_cell.borrow_mut();
                        vc.stt_status.clear();
                        if config.voice.enabled {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Stt,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceSttSave {
                        base_url,
                        model,
                        api_key,
                    } => {
                        let key_to_store = api_key.trim().to_owned();
                        config.voice.stt_base_url = if base_url.trim().is_empty() {
                            config.voice.stt_provider.default_base_url().to_owned()
                        } else {
                            base_url.trim().to_owned()
                        };
                        config.voice.stt_model = if model.trim().is_empty() {
                            config.voice.stt_provider.default_model().to_owned()
                        } else {
                            model.trim().to_owned()
                        };
                        config.voice.stt_provider =
                            DedicatedSttProvider::infer_from_url(&config.voice.stt_base_url);
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let mut vc = voice_cell.borrow_mut();
                        vc.stt_status = "Ses servisi ayarları kaydediliyor...".to_owned();
                        let pre_action = Box::new(move || -> Result<Option<String>, String> {
                            if !key_to_store.is_empty() {
                                store_voice_stt_api_key(&key_to_store)
                                    .map_err(|err| format!("API anahtarı kaydedilemedi: {err}"))?;
                            }
                            Ok(Some("Ses servisi ayarları kaydedildi.".to_owned()))
                        });
                        vc.request_sync(
                            &config,
                            &rt_handle_for_loop,
                            loop_msg_tx.clone(),
                            VoiceSyncStatusTarget::Stt,
                            Some(pre_action),
                        );
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            settings_win.set_voice_stt_api_key(SharedString::from(""));
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceSttClearKey => {
                        let mut vc = voice_cell.borrow_mut();
                        vc.stt_status = "Ses API anahtarı siliniyor...".to_owned();
                        let pre_action = Box::new(|| -> Result<Option<String>, String> {
                            delete_voice_stt_api_key()
                                .map(|()| Some("Ses API anahtarı silindi.".to_owned()))
                                .map_err(|err| format!("Silinemedi: {err}"))
                        });
                        vc.request_sync(
                            &config,
                            &rt_handle_for_loop,
                            loop_msg_tx.clone(),
                            VoiceSyncStatusTarget::Stt,
                            Some(pre_action),
                        );
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            settings_win.set_voice_stt_api_key(SharedString::from(""));
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceLocalSttDownload => {
                        let mut vc = voice_cell.borrow_mut();
                        if !vc.local_stt_downloading {
                            let model = config.voice.local_whisper.model;
                            let cancel = vc.begin_local_whisper_download(model);
                            let stt_dir = vc.stt_dir().clone();
                            let spec = model_spec_for(model);
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                sync_voice_to_settings(settings_win, &config, &vc);
                            }
                            drop(vc);
                            let dl_tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn(async move {
                                let res = download_local_whisper_assets(
                                    &stt_dir,
                                    &spec,
                                    cancel,
                                    |progress| {
                                        let _ = dl_tx.send(
                                            TrayUiMessage::VoiceLocalSttDownloadProgress(progress),
                                        );
                                    },
                                )
                                .await
                                .map_err(|err| match err {
                                    VoiceError::DownloadCancelled => {
                                        "İndirme iptal edildi.".to_owned()
                                    }
                                    other => format!("İndirme hatası: {other}"),
                                });
                                let _ = dl_tx.send(TrayUiMessage::VoiceLocalSttDownloadCompleted(res));
                            });
                        }
                    }
                    TrayUiMessage::VoiceLocalSttDownloadProgress(progress) => {
                        let mut vc = voice_cell.borrow_mut();
                        vc.update_local_whisper_progress(progress);
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceLocalSttDownloadCompleted(result) => {
                        let mut vc = voice_cell.borrow_mut();
                        let ok = result.is_ok();
                        vc.complete_local_whisper_download(result);
                        if ok && config.voice.enabled && config.voice.stt_mode == SttMode::LocalWhisper
                        {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::LocalStt,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceLocalSttDownloadCancel => {
                        let mut vc = voice_cell.borrow_mut();
                        vc.cancel_local_whisper_download();
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceLocalSttModelChanged(idx) => {
                        let next_model = LocalWhisperModel::from_index(idx);
                        if config.voice.local_whisper.model != next_model {
                            config.voice.local_whisper.model = next_model;
                            config.sanitize();
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            let mut vc = voice_cell.borrow_mut();
                            vc.local_stt_status.clear();
                            if config.voice.enabled
                                && config.voice.stt_mode == SttMode::LocalWhisper
                            {
                                vc.request_sync(
                                    &config,
                                    &rt_handle_for_loop,
                                    loop_msg_tx.clone(),
                                    VoiceSyncStatusTarget::LocalStt,
                                    None,
                                );
                            } else {
                                vc.shutdown_local_whisper();
                            }
                            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                                sync_voice_to_settings(settings_win, &config, &vc);
                            }
                        }
                    }
                    TrayUiMessage::VoiceLocalSttIdleTimeoutChanged(secs) => {
                        let next_secs = u64::try_from(secs).unwrap_or(300);
                        config.voice.local_whisper.idle_timeout_secs = next_secs;
                        config.sanitize();
                        save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                        let mut vc = voice_cell.borrow_mut();
                        if config.voice.enabled && config.voice.stt_mode == SttMode::LocalWhisper {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Silent,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::VoiceLocalSttRemove => {
                        let mut vc = voice_cell.borrow_mut();
                        if let Err(err) = vc.remove_local_whisper() {
                            vc.local_stt_status = format!("Kaldırılamadı: {err}");
                        }
                        if config.voice.enabled && config.voice.stt_mode == SttMode::LocalWhisper {
                            vc.request_sync(
                                &config,
                                &rt_handle_for_loop,
                                loop_msg_tx.clone(),
                                VoiceSyncStatusTarget::Silent,
                                None,
                            );
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_voice_to_settings(settings_win, &config, &vc);
                        }
                    }
                    TrayUiMessage::ControlsTabVisibilityChanged(active) => {
                        controls_tab_active = active;
                        if active {
                            // Paint cached in-memory snapshot in 0ms; refresh Win32/WinRT on single worker.
                            if let Some(ui) = app_weak.upgrade() {
                                apply_controls_snapshot_to_island(&ui, &last_controls_snapshot);
                            }
                            let _ = controls_worker_tx.send(ControlsWorkerCmd::RefreshFast);
                            let _ = controls_worker_tx.send(ControlsWorkerCmd::RefreshRadios {
                                need_brightness_fallback: last_controls_snapshot.brightness.is_none(),
                            });
                            let tick_tx = loop_msg_tx.clone();
                            controls_sync_timer.start(
                                TimerMode::Repeated,
                                Duration::from_millis(750),
                                move || {
                                    let _ = tick_tx.send(TrayUiMessage::ControlsSyncTick);
                                },
                            );
                        } else {
                            controls_sync_timer.stop();
                            controls_error_timer.stop();
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_ctrl_error_text(SharedString::from(""));
                            }
                        }
                    }
                    TrayUiMessage::ControlsSyncTick => {
                        if !controls_tab_active
                            || controls_sync_inflight.swap(true, Ordering::AcqRel)
                        {
                            continue;
                        }
                        if controls_worker_tx
                            .send(ControlsWorkerCmd::RefreshFast)
                            .is_err()
                        {
                            controls_sync_inflight.store(false, Ordering::Release);
                        }
                    }
                    TrayUiMessage::ControlsFastSnapshotLoaded(fast) => {
                        let before = last_controls_snapshot.clone();
                        let now = Instant::now();
                        let allow_brightness = last_brightness_interact
                            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(400));
                        let allow_volume = last_volume_interact
                            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(400));

                        if allow_brightness {
                            if let Some(br) = fast.brightness_lcd {
                                last_controls_snapshot.brightness = Some(br);
                            }
                        }
                        if allow_volume {
                            last_controls_snapshot.volume = fast.volume;
                            last_controls_snapshot.volume_muted = fast.volume_muted;
                        }
                        last_controls_snapshot.wifi_signal_quality = fast.wifi_signal_quality;
                        last_controls_snapshot.night_light_enabled = fast.night_light_enabled;
                        last_controls_snapshot.focus_enabled = fast.focus_enabled;
                        last_controls_snapshot.battery_percent = fast.battery_percent;
                        last_controls_snapshot.battery_plugged_in = fast.battery_plugged_in;
                        last_controls_snapshot.power_mode = fast.power_mode;

                        if last_controls_snapshot != before {
                            if let Some(ui) = app_weak.upgrade() {
                                apply_fast_controls_to_island(
                                    &ui,
                                    &fast,
                                    allow_brightness,
                                    allow_volume,
                                );
                            }
                        }
                    }
                    TrayUiMessage::ControlsRadiosLoaded {
                        wifi,
                        bluetooth,
                        brightness_fallback,
                    } => {
                        let before = last_controls_snapshot.clone();
                        let now = Instant::now();
                        let allow_brightness = last_brightness_interact
                            .is_none_or(|t| now.duration_since(t) >= Duration::from_millis(400));
                        last_controls_snapshot.wifi_enabled = wifi;
                        last_controls_snapshot.bluetooth_enabled = bluetooth;
                        if allow_brightness && last_controls_snapshot.brightness.is_none() {
                            if let Some(br) = brightness_fallback {
                                last_controls_snapshot.brightness = Some(br);
                            }
                        }
                        if last_controls_snapshot != before {
                            if let Some(ui) = app_weak.upgrade() {
                                let wifi_on = wifi.unwrap_or(false);
                                let sig = if wifi_on {
                                    last_controls_snapshot.wifi_signal_quality
                                } else {
                                    None
                                };
                                ui.set_ctrl_wifi_available(wifi.is_some());
                                ui.set_ctrl_wifi_enabled(wifi_on);
                                ui.set_ctrl_wifi_signal_level(i32::from(wifi_signal_icon_level(
                                    wifi_on, sig,
                                )));
                                ui.set_ctrl_wifi_signal_percent(sig.map_or(-1, i32::from));
                                ui.set_ctrl_bluetooth_available(bluetooth.is_some());
                                ui.set_ctrl_bluetooth_enabled(bluetooth.unwrap_or(false));
                                if allow_brightness {
                                    if let Some(br) = last_controls_snapshot.brightness {
                                        ui.set_ctrl_brightness_available(true);
                                        ui.set_ctrl_brightness_percent(i32::from(br.min(100)));
                                    }
                                }
                            }
                        }
                    }
                    TrayUiMessage::ControlsSetBrightness(pct) => {
                        let clamped = pct.min(100);
                        last_brightness_interact = Some(Instant::now());
                        last_controls_snapshot.brightness = Some(clamped);
                        brightness_pending.store(i32::from(clamped), Ordering::Release);
                        if !brightness_worker_active.swap(true, Ordering::AcqRel) {
                            let pending = Arc::clone(&brightness_pending);
                            let active = Arc::clone(&brightness_worker_active);
                            let tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || loop {
                                let val = pending.swap(-1, Ordering::AcqRel);
                                if val < 0 {
                                    active.store(false, Ordering::Release);
                                    if pending.load(Ordering::Acquire) >= 0
                                        && !active.swap(true, Ordering::AcqRel)
                                    {
                                        continue;
                                    }
                                    break;
                                }
                                let target = u8::try_from(val.clamp(0, 100)).unwrap_or(0);
                                match set_brightness_detailed(target) {
                                    Ok((_, true)) => {}
                                    Ok((_, false)) => {
                                        std::thread::sleep(Duration::from_millis(150));
                                    }
                                    Err(err) => {
                                        warn!(error = %err, "controls set_brightness failed");
                                        let _ =
                                            tx.send(TrayUiMessage::ControlsBrightnessFailed(err));
                                        pending.store(-1, Ordering::Release);
                                        active.store(false, Ordering::Release);
                                        break;
                                    }
                                }
                            });
                        }
                    }
                    TrayUiMessage::ControlsBrightnessFailed(err) => {
                        show_controls_error_toast(&app_weak, &controls_error_timer, &loop_msg_tx, &err);
                    }
                    TrayUiMessage::ControlsSetVolume(pct) => {
                        let clamped = pct.min(100);
                        last_volume_interact = Some(Instant::now());
                        last_controls_snapshot.volume = clamped;
                        if clamped > 0 {
                            last_controls_snapshot.volume_muted = false;
                        }
                        volume_pending.store(i32::from(clamped), Ordering::Release);
                        if !volume_worker_active.swap(true, Ordering::AcqRel) {
                            let pending = Arc::clone(&volume_pending);
                            let active = Arc::clone(&volume_worker_active);
                            let cmd_tx_vol = tray_cmd_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || loop {
                                let val = pending.swap(-1, Ordering::AcqRel);
                                if val < 0 {
                                    active.store(false, Ordering::Release);
                                    if pending.load(Ordering::Acquire) >= 0
                                        && !active.swap(true, Ordering::AcqRel)
                                    {
                                        continue;
                                    }
                                    break;
                                }
                                let target = u8::try_from(val.clamp(0, 100)).unwrap_or(0);
                                if let Ok(applied) = set_system_master_volume_percent(target) {
                                    let _ = cmd_tx_vol.try_send(IslandCommand::SetMasterVolume(
                                        f32::from(applied) / 100.0,
                                    ));
                                }
                            });
                        }
                    }
                    TrayUiMessage::ControlsToggleWifi => {
                        let prev = last_controls_snapshot.wifi_enabled.unwrap_or(false);
                        let target = !prev;
                        // Optimistic UI update (0 ms perceived latency).
                        last_controls_snapshot.wifi_enabled = Some(target);
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_ctrl_wifi_enabled(target);
                            ui.set_ctrl_error_text(SharedString::from(""));
                        }
                        let _ = controls_worker_tx
                            .send(ControlsWorkerCmd::ToggleWifi { target, prev });
                    }
                    TrayUiMessage::ControlsToggleBluetooth => {
                        let prev = last_controls_snapshot.bluetooth_enabled.unwrap_or(false);
                        let target = !prev;
                        last_controls_snapshot.bluetooth_enabled = Some(target);
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_ctrl_bluetooth_enabled(target);
                            ui.set_ctrl_error_text(SharedString::from(""));
                        }
                        let _ = controls_worker_tx
                            .send(ControlsWorkerCmd::ToggleBluetooth { target, prev });
                    }
                    TrayUiMessage::ControlsToggleNightLight => {
                        let prev = last_controls_snapshot.night_light_enabled.unwrap_or(false);
                        let target = !prev;
                        last_controls_snapshot.night_light_enabled = Some(target);
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_ctrl_night_light_enabled(target);
                            ui.set_ctrl_error_text(SharedString::from(""));
                        }
                        let _ = controls_worker_tx
                            .send(ControlsWorkerCmd::ToggleNightLight { target, prev });
                    }
                    TrayUiMessage::ControlsToggleFocus => {
                        // Read-only WNF monitoring: open Windows Notifications / Do Not Disturb
                        // settings on the single background worker and let 750ms WNF sync reflect changes.
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_ctrl_error_text(SharedString::from(""));
                        }
                        let _ = controls_worker_tx.send(ControlsWorkerCmd::OpenFocusSettings);
                    }
                    TrayUiMessage::ControlsSetPowerMode(idx) => {
                        let prev = last_controls_snapshot.power_mode;
                        let mode = PowerMode::from_index(idx);
                        last_controls_snapshot.power_mode = mode;
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_ctrl_power_mode(mode.to_index());
                            ui.set_ctrl_error_text(SharedString::from(""));
                        }
                        let _ = controls_worker_tx.send(ControlsWorkerCmd::SetPowerMode {
                            target: mode,
                            prev,
                        });
                    }
                    TrayUiMessage::ControlsActionResult {
                        error,
                        wifi,
                        bluetooth,
                        night_light,
                        focus,
                        power_mode,
                    } => {
                        if let Some(v) = wifi {
                            last_controls_snapshot.wifi_enabled = Some(v);
                        }
                        if let Some(v) = bluetooth {
                            last_controls_snapshot.bluetooth_enabled = Some(v);
                        }
                        if let Some(v) = night_light {
                            last_controls_snapshot.night_light_enabled = Some(v);
                        }
                        if let Some(v) = focus {
                            last_controls_snapshot.focus_enabled = Some(v);
                        }
                        if let Some(m) = power_mode {
                            last_controls_snapshot.power_mode = m;
                        }
                        if let Some(ui) = app_weak.upgrade() {
                            apply_controls_snapshot_to_island(&ui, &last_controls_snapshot);
                        }
                        if let Some(err_msg) = error {
                            show_controls_error_toast(
                                &app_weak,
                                &controls_error_timer,
                                &loop_msg_tx,
                                &err_msg,
                            );
                        }
                    }
                    TrayUiMessage::ControlsClearError => {
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_ctrl_error_text(SharedString::from(""));
                        }
                    }
                    TrayUiMessage::AudioTabVisibilityChanged(active) => {
                        audio_tab_active = active;
                        if active {
                            if let Some(ui) = app_weak.upgrade() {
                                sync_audio_devices_to_island(&ui, &audio_speakers, &audio_mics);
                                audio_mic_muted_flag.store(
                                    ui.get_mic_muted() || !ui.get_mic_available(),
                                    Ordering::Release,
                                );
                            }
                            let tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || {
                                let speakers = list_audio_devices(false);
                                let mics = list_audio_devices(true);
                                let _ = tx.send(TrayUiMessage::AudioDevicesLoaded {
                                    speakers,
                                    mics,
                                });
                            });
                            // Spawn a single persistent on-demand mic meter thread strictly while
                            // Audio tab is open (reuses one COM apartment & IAudioMeterInformation).
                            audio_meter_stop.store(false, Ordering::Release);
                            let stop_flag = Arc::clone(&audio_meter_stop);
                            let muted_flag = Arc::clone(&audio_mic_muted_flag);
                            let gen_flag = Arc::clone(&audio_meter_gen);
                            let lb_flag = Arc::clone(&audio_loopback_running_flag);
                            let meter_tx = loop_msg_tx.clone();
                            rt_handle_for_loop.spawn_blocking(move || {
                                let mut meter = MicPeakMeter::open_default();
                                let mut meter_gen = gen_flag.load(Ordering::Acquire);
                                let mut smoothed: f32 = 0.0;
                                let mut last_sent: f32 = 0.0;
                                while !stop_flag.load(Ordering::Acquire) {
                                    let cur_gen = gen_flag.load(Ordering::Acquire);
                                    if cur_gen != meter_gen {
                                        meter_gen = cur_gen;
                                        meter = MicPeakMeter::open_default();
                                    }
                                    if lb_flag.load(Ordering::Acquire) {
                                        // Loopback RMS drives the ring while live test is active.
                                        std::thread::sleep(Duration::from_millis(65));
                                        continue;
                                    }
                                    if muted_flag.load(Ordering::Acquire) {
                                        if last_sent > 0.0 {
                                            smoothed = 0.0;
                                            last_sent = 0.0;
                                            let _ = meter_tx
                                                .send(TrayUiMessage::AudioMicPeakSampled(0.0));
                                        }
                                    } else {
                                        let peak = meter
                                            .as_ref()
                                            .and_then(MicPeakMeter::peak)
                                            .unwrap_or(0.0);
                                        smoothed = if peak > smoothed {
                                            peak
                                        } else {
                                            smoothed * 0.72 + peak * 0.28
                                        };
                                        let next = if smoothed < 0.01 { 0.0 } else { smoothed };
                                        if (next - last_sent).abs() >= 0.015
                                            || (next == 0.0 && last_sent != 0.0)
                                        {
                                            last_sent = next;
                                            let _ = meter_tx
                                                .send(TrayUiMessage::AudioMicPeakSampled(next));
                                        }
                                    }
                                    std::thread::sleep(Duration::from_millis(65));
                                }
                            });
                        } else {
                            audio_meter_stop.store(true, Ordering::Release);
                            audio_feedback_timer.stop();
                            if audio_loopback_active {
                                audio_loopback_active = false;
                                audio_loopback_running_flag.store(false, Ordering::Release);
                                let lb_slot = Arc::clone(&audio_loopback_session);
                                rt_handle_for_loop.spawn_blocking(move || {
                                    if let Ok(mut guard) = lb_slot.lock() {
                                        let _ = guard.take();
                                    }
                                });
                            }
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_audio_mic_loopback_active(false);
                                ui.set_audio_mic_level(0.0);
                                ui.set_audio_mic_feedback(SharedString::from(""));
                            }
                        }
                    }
                    TrayUiMessage::AudioDevicesLoaded { speakers, mics } => {
                        if speakers == audio_speakers && mics == audio_mics {
                            continue;
                        }
                        audio_speakers = speakers;
                        audio_mics = mics;
                        if let Some(ui) = app_weak.upgrade() {
                            sync_audio_devices_to_island(&ui, &audio_speakers, &audio_mics);
                        }
                    }
                    TrayUiMessage::AudioSelectSpeaker(device_id) => {
                        if audio_loopback_active {
                            audio_loopback_active = false;
                            audio_loopback_running_flag.store(false, Ordering::Release);
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_audio_mic_loopback_active(false);
                                ui.set_audio_mic_level(0.0);
                                ui.set_audio_mic_feedback(SharedString::from(""));
                            }
                            let lb_slot = Arc::clone(&audio_loopback_session);
                            rt_handle_for_loop.spawn_blocking(move || {
                                if let Ok(mut guard) = lb_slot.lock() {
                                    let _ = guard.take();
                                }
                            });
                        }
                        let tx = loop_msg_tx.clone();
                        let gen = Arc::clone(&audio_meter_gen);
                        rt_handle_for_loop.spawn_blocking(move || {
                            let res = set_default_audio_device(&device_id).map(|()| {
                                gen.fetch_add(1, Ordering::Release);
                                "Hoparlör değiştirildi".to_owned()
                            });
                            let _ = tx.send(TrayUiMessage::AudioDeviceSwitched(res));
                        });
                    }
                    TrayUiMessage::AudioSelectMic(device_id) => {
                        if audio_loopback_active {
                            audio_loopback_active = false;
                            audio_loopback_running_flag.store(false, Ordering::Release);
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_audio_mic_loopback_active(false);
                                ui.set_audio_mic_level(0.0);
                                ui.set_audio_mic_feedback(SharedString::from(""));
                            }
                            let lb_slot = Arc::clone(&audio_loopback_session);
                            rt_handle_for_loop.spawn_blocking(move || {
                                if let Ok(mut guard) = lb_slot.lock() {
                                    let _ = guard.take();
                                }
                            });
                        }
                        let tx = loop_msg_tx.clone();
                        let gen = Arc::clone(&audio_meter_gen);
                        rt_handle_for_loop.spawn_blocking(move || {
                            let res = set_default_audio_device(&device_id).map(|()| {
                                gen.fetch_add(1, Ordering::Release);
                                "Mikrofon değiştirildi".to_owned()
                            });
                            let _ = tx.send(TrayUiMessage::AudioDeviceSwitched(res));
                        });
                    }
                    TrayUiMessage::AudioDeviceSwitched(res) => {
                        match res {
                            Ok(_) => {
                                let tx = loop_msg_tx.clone();
                                rt_handle_for_loop.spawn_blocking(move || {
                                    let speakers = list_audio_devices(false);
                                    let mics = list_audio_devices(true);
                                    let _ = tx.send(TrayUiMessage::AudioDevicesLoaded {
                                        speakers,
                                        mics,
                                    });
                                });
                            }
                            Err(err) => {
                                warn!(error = %err, "failed to switch default audio device");
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_audio_mic_feedback(SharedString::from(
                                        "Cihaz değiştirilemedi",
                                    ));
                                }
                                let clr_tx = loop_msg_tx.clone();
                                audio_feedback_timer.start(
                                    TimerMode::SingleShot,
                                    Duration::from_millis(2200),
                                    move || {
                                        let _ = clr_tx.send(TrayUiMessage::AudioClearFeedback);
                                    },
                                );
                            }
                        }
                    }
                    TrayUiMessage::AudioMicPeakSampled(smoothed) => {
                        if !audio_tab_active {
                            continue;
                        }
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_audio_mic_level(smoothed);
                            if audio_loopback_active {
                                let pct =
                                    (smoothed.clamp(0.0, 1.0) * 100.0).round() as i32;
                                ui.set_audio_mic_feedback(SharedString::from(format!(
                                    "Ses seviyesi: %{pct}"
                                )));
                            }
                        }
                    }
                    TrayUiMessage::AudioTestSpeaker => {
                        rt_handle_for_loop.spawn_blocking(|| {
                            static TEST_CHIME: OnceLock<Vec<u8>> = OnceLock::new();
                            let wav = TEST_CHIME.get_or_init(build_timer_chime_wav);
                            play_timer_alarm_wav(wav.as_slice());
                        });
                    }
                    TrayUiMessage::AudioTestMic => {
                        audio_feedback_timer.stop();
                        if audio_loopback_active {
                            audio_loopback_active = false;
                            audio_loopback_running_flag.store(false, Ordering::Release);
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_audio_mic_loopback_active(false);
                                ui.set_audio_mic_level(0.0);
                                ui.set_audio_mic_feedback(SharedString::from(""));
                            }
                            let lb_slot = Arc::clone(&audio_loopback_session);
                            rt_handle_for_loop.spawn_blocking(move || {
                                if let Ok(mut guard) = lb_slot.lock() {
                                    let _ = guard.take();
                                }
                            });
                            continue;
                        }

                        let is_muted = app_weak
                            .upgrade()
                            .is_some_and(|ui| ui.get_mic_muted() || !ui.get_mic_available());
                        if is_muted {
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_audio_mic_feedback(SharedString::from(
                                    "Mikrofon susturulmuş",
                                ));
                            }
                            let clr_tx = loop_msg_tx.clone();
                            audio_feedback_timer.start(
                                TimerMode::SingleShot,
                                Duration::from_millis(2000),
                                move || {
                                    let _ = clr_tx.send(TrayUiMessage::AudioClearFeedback);
                                },
                            );
                            continue;
                        }

                        audio_loopback_active = true;
                        audio_loopback_running_flag.store(true, Ordering::Release);
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_audio_mic_loopback_active(true);
                            ui.set_audio_mic_feedback(SharedString::from("Ses seviyesi: %0"));
                        }
                        let lb_slot = Arc::clone(&audio_loopback_session);
                        let level_tx = loop_msg_tx.clone();
                        let stop_tx = loop_msg_tx.clone();
                        let res_tx = loop_msg_tx.clone();
                        rt_handle_for_loop.spawn_blocking(move || {
                            // Ensure any previous session is dropped before opening a new one.
                            if let Ok(mut guard) = lb_slot.lock() {
                                let _ = guard.take();
                            }
                            match MicLoopbackSession::start(
                                move |lvl| {
                                    let _ = level_tx.send(TrayUiMessage::AudioMicPeakSampled(lvl));
                                },
                                move |reason| {
                                    let msg = match reason {
                                        Some(err) => TrayUiMessage::AudioLoopbackResult(Err(err)),
                                        None => TrayUiMessage::AudioLoopbackResult(Ok(false)),
                                    };
                                    let _ = stop_tx.send(msg);
                                },
                            ) {
                                Ok(session) => {
                                    if let Ok(mut guard) = lb_slot.lock() {
                                        *guard = Some(session);
                                    }
                                    let _ = res_tx.send(TrayUiMessage::AudioLoopbackResult(Ok(true)));
                                }
                                Err(err) => {
                                    let _ = res_tx.send(TrayUiMessage::AudioLoopbackResult(Err(err)));
                                }
                            }
                        });
                    }
                    TrayUiMessage::AudioLoopbackResult(res) => match res {
                        Ok(true) => {
                            // If user left Audio tab while stream was opening, stop immediately.
                            if !audio_tab_active || !audio_loopback_active {
                                audio_loopback_active = false;
                                audio_loopback_running_flag.store(false, Ordering::Release);
                                let lb_slot = Arc::clone(&audio_loopback_session);
                                rt_handle_for_loop.spawn_blocking(move || {
                                    if let Ok(mut guard) = lb_slot.lock() {
                                        let _ = guard.take();
                                    }
                                });
                            }
                        }
                        Ok(false) => {
                            audio_loopback_active = false;
                            audio_loopback_running_flag.store(false, Ordering::Release);
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_audio_mic_loopback_active(false);
                            }
                        }
                        Err(err) => {
                            warn!(error = %err, "mic loopback stopped with error");
                            audio_loopback_active = false;
                            audio_loopback_running_flag.store(false, Ordering::Release);
                            let lb_slot = Arc::clone(&audio_loopback_session);
                            rt_handle_for_loop.spawn_blocking(move || {
                                if let Ok(mut guard) = lb_slot.lock() {
                                    let _ = guard.take();
                                }
                            });
                            if let Some(ui) = app_weak.upgrade() {
                                ui.set_audio_mic_loopback_active(false);
                                ui.set_audio_mic_level(0.0);
                                ui.set_audio_mic_feedback(SharedString::from(err));
                            }
                            let clr_tx = loop_msg_tx.clone();
                            audio_feedback_timer.start(
                                TimerMode::SingleShot,
                                Duration::from_millis(4500),
                                move || {
                                    let _ = clr_tx.send(TrayUiMessage::AudioClearFeedback);
                                },
                            );
                        }
                    },
                    TrayUiMessage::AudioOpenCamera => {
                        rt_handle_for_loop.spawn_blocking(|| {
                            if let Err(err) = open_windows_camera() {
                                warn!(error = %err, "failed to launch Windows Camera");
                            }
                        });
                    }
                    TrayUiMessage::AudioClearFeedback => {
                        if let Some(ui) = app_weak.upgrade() {
                            ui.set_audio_mic_feedback(SharedString::from(""));
                        }
                    }
                    TrayUiMessage::QuickLinkOpen(url) => {
                        rt_handle_for_loop.spawn_blocking(move || {
                            if let Err(err) = open_external_url(&url) {
                                warn!(error = %err, "failed to open quick link URL");
                            }
                        });
                    }
                    TrayUiMessage::QuickLinkAdd { title, url } => {
                        match config.add_quick_link(&title, &url) {
                            Some(_) => {
                                save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                                set_window_keyboard_focusable(
                                    hwnd_for_loop.load(Ordering::Acquire),
                                    false,
                                );
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_quick_link_adding(false);
                                    ui.set_quick_link_draft_title(SharedString::from(""));
                                    ui.set_quick_link_draft_url(SharedString::from(""));
                                    ui.set_quick_link_error_text(SharedString::from(""));
                                    sync_quick_links_to_island(&ui, &config.quick_links);
                                }
                            }
                            None => {
                                if let Some(ui) = app_weak.upgrade() {
                                    ui.set_quick_link_error_text(SharedString::from(
                                        "Geçerli bir web adresi girin (ör. github.com)",
                                    ));
                                }
                            }
                        }
                    }
                    TrayUiMessage::QuickLinkRemove(id) => {
                        if config.remove_quick_link(&id) {
                            save_and_broadcast_config(&config, &tray_paths, &tray_cmd_tx);
                            if let Some(ui) = app_weak.upgrade() {
                                sync_quick_links_to_island(&ui, &config.quick_links);
                            }
                        }
                    }
                    TrayUiMessage::NotificationsTabVisibilityChanged(active) => {
                        if active {
                            notification_store.mark_all_read();
                            if let Some(ui) = app_weak.upgrade() {
                                sync_notifications_to_island(&ui, &notification_store);
                            }
                        }
                    }
                    TrayUiMessage::NotificationDismiss(id) => {
                        if notification_store.dismiss(id) {
                            if let Some(ui) = app_weak.upgrade() {
                                sync_notifications_to_island(&ui, &notification_store);
                            }
                        }
                    }
                    TrayUiMessage::NotificationsClearAll => {
                        notification_store.clear_all();
                        if let Some(ui) = app_weak.upgrade() {
                            sync_notifications_to_island(&ui, &notification_store);
                        }
                    }
                }
                let elapsed_ms = msg_started.elapsed().as_millis();
                if elapsed_ms > 16 {
                    warn!(elapsed_ms, msg = msg_kind, "UI event loop handler exceeded 16ms frame budget");
                }
            }
        })?;
    }

    // Forward manual voice trigger signals (`Alt+Shift+V` / Copilot key) into the STA loop.
    let tray_tx_for_voice_trigger = tray_msg_tx.clone();
    let voice_trigger_bridge = runtime.spawn(async move {
        while voice_trigger_rx.recv().await.is_some() {
            if tray_tx_for_voice_trigger
                .send(TrayUiMessage::VoiceManualTriggerPressed)
                .is_err()
            {
                break;
            }
        }
    });

    // Bridge FSM state transitions to Slint view-mode animations and zero-flicker hit-test bounds.
    let app_weak_state = app.as_weak();
    let controller_for_state = overlay_controller.clone();
    let anim_for_state = Arc::clone(&anim_state);
    let tray_tx_for_state = tray_msg_tx.clone();
    let hwnd_for_state = Arc::clone(&island_hwnd);
    let state_bridge = runtime.spawn(async move {
        let mut was_widgets = false;
        let mut was_controls = false;
        let mut was_audio = false;
        let mut was_notifications = false;
        let mut was_gamestrip = false;
        while state_rx_ui.changed().await.is_ok() {
            let next_state = state_rx_ui.borrow_and_update().clone();
            lock_anim(&anim_for_state).set_island_state(&next_state);
            let _ = tray_tx_for_state.send(TrayUiMessage::SyncAnimations);

            let weak = app_weak_state.clone();
            let controller = controller_for_state.clone();
            let hwnd_ref = Arc::clone(&hwnd_for_state);
            let sync_tx = tray_tx_for_state.clone();
            let is_widgets = matches!(next_state, IslandState::Expanded(ActiveTab::Widgets));
            let widgets_changed = is_widgets != was_widgets;
            was_widgets = is_widgets;
            let is_controls = matches!(next_state, IslandState::Expanded(ActiveTab::Controls));
            let controls_changed = is_controls != was_controls;
            was_controls = is_controls;
            let is_audio = matches!(next_state, IslandState::Expanded(ActiveTab::Audio));
            let audio_changed = is_audio != was_audio;
            was_audio = is_audio;
            let is_notifications =
                matches!(next_state, IslandState::Expanded(ActiveTab::Notifications));
            let notifications_changed = is_notifications != was_notifications;
            was_notifications = is_notifications;
            let is_gamestrip = matches!(next_state, IslandState::GameStrip);
            let gamestrip_changed = is_gamestrip != was_gamestrip;
            was_gamestrip = is_gamestrip;
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    apply_state_to_ui(&ui, &controller, hwnd_ref.as_ref(), &next_state);
                }
                let _ = sync_tx.send(TrayUiMessage::SyncLiquidBackdrop);
                if widgets_changed {
                    let _ = sync_tx.send(TrayUiMessage::WidgetsTabVisibilityChanged(is_widgets));
                }
                if controls_changed {
                    let _ = sync_tx.send(TrayUiMessage::ControlsTabVisibilityChanged(is_controls));
                }
                if audio_changed {
                    let _ = sync_tx.send(TrayUiMessage::AudioTabVisibilityChanged(is_audio));
                }
                if notifications_changed {
                    let _ = sync_tx.send(TrayUiMessage::NotificationsTabVisibilityChanged(
                        is_notifications,
                    ));
                }
                if gamestrip_changed {
                    let _ = sync_tx.send(TrayUiMessage::GameStripActiveChanged(is_gamestrip));
                }
            });
        }
    });

    // Bridge target monitor & display layout changes to Win32 per-monitor repositioning + Settings UI.
    let controller_for_monitor = overlay_controller;
    let tray_tx_for_monitor = tray_msg_tx.clone();
    let app_weak_monitor = app.as_weak();
    let monitor_bridge = runtime.spawn(async move {
        loop {
            tokio::select! {
                res = target_monitor_rx_ui.changed() => {
                    if res.is_err() {
                        break;
                    }
                    if let Some(target) = target_monitor_rx_ui.borrow_and_update().clone() {
                        let dpi_changed = dpi_scale_changed(last_dpi_scale, target.dpi_scale);
                        last_dpi_scale = Some(target.dpi_scale);
                        let state_snap = state_rx_monitor.borrow().clone();
                        let controller = controller_for_monitor.clone();
                        let weak = app_weak_monitor.clone();
                        let sync_tx = tray_tx_for_monitor.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Err(err) = controller.apply_target_monitor(&target, &state_snap) {
                                warn!(error = %err, monitor = %target.device_name, "failed to reposition overlay onto target monitor");
                            }
                            if let Some(ui) = weak.upgrade() {
                                sync_slint_surface_for_monitor(&ui, &target, dpi_changed);
                            }
                            let _ = sync_tx.send(TrayUiMessage::SyncLiquidBackdrop);
                        });
                    }
                }
                res = monitors_rx_ui.changed() => {
                    if res.is_err() {
                        break;
                    }
                    let _ = monitors_rx_ui.borrow_and_update();
                    let _ = tray_tx_for_monitor.send(TrayUiMessage::SyncMonitors);
                }
            }
        }
    });

    // Bridge live shelf snapshots through the STA UI loop so both the Shelf UI and any open
    // PhoneShareWindow / LanShareServer stay synchronized live.
    let tray_tx_for_shelf = tray_msg_tx.clone();
    let shelf_bridge = runtime.spawn(async move {
        while shelf_rx_ui.changed().await.is_ok() {
            let items = shelf_rx_ui.borrow_and_update().clone();
            let _ = tray_tx_for_shelf.send(TrayUiMessage::ShelfItemsUpdated(items));
        }
    });

    // Bridge merged hardware telemetry + ETW FPS snapshots from FSM watch channel into GameStrip.
    let app_weak_stats = app.as_weak();
    let stats_bridge = runtime.spawn(async move {
        let mut last_pushed: Option<HardwareStats> = None;
        while stats_rx_ui.changed().await.is_ok() {
            let snapshot = stats_rx_ui.borrow_and_update().clone();
            if last_pushed.as_ref() == Some(&snapshot) {
                continue;
            }
            last_pushed = Some(snapshot.clone());
            let weak = app_weak_stats.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    apply_hardware_stats_to_ui(&ui, &snapshot);
                }
            });
        }
    });

    // Bridge persisted clipboard history snapshots into the STA loop for filtered card rendering.
    let tray_tx_for_clipboard = tray_msg_tx.clone();
    let clipboard_bridge = runtime.spawn(async move {
        let initial_items = clipboard_rx_ui.borrow_and_update().clone();
        if !initial_items.is_empty() {
            let _ = tray_tx_for_clipboard.send(TrayUiMessage::ClipboardItemsUpdated(initial_items));
        }
        while clipboard_rx_ui.changed().await.is_ok() {
            let items = clipboard_rx_ui.borrow_and_update().clone();
            let _ = tray_tx_for_clipboard.send(TrayUiMessage::ClipboardItemsUpdated(items));
        }
    });

    // Zero-idle-CPU countdown / Pomodoro ticker + synthesized alarm bridge.
    let app_weak_timer = app.as_weak();
    let event_tx_for_timer = event_tx.clone();
    let hwnd_for_timer = Arc::clone(&island_hwnd);
    let timer_bridge = runtime.spawn(async move {
        let mut was_running = false;
        let mut ticker: Option<tokio::time::Interval> = None;

        let initial_timer = *timer_rx_ui.borrow_and_update();
        let weak_init = app_weak_timer.clone();
        let hwnd_init = Arc::clone(&hwnd_for_timer);
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak_init.upgrade() {
                apply_timer_state_to_ui(&ui, hwnd_init.as_ref(), &initial_timer);
            }
        });

        loop {
            if let Some(interval) = ticker.as_mut() {
                tokio::select! {
                    _ = interval.tick() => {
                        let _ = event_tx_for_timer.send(IslandEvent::TimerTick).await;
                    }
                    changed = timer_rx_ui.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                }
            } else if timer_rx_ui.changed().await.is_err() {
                break;
            }

            let current = *timer_rx_ui.borrow_and_update();
            let now_running = current.phase == TimerPhase::Running;

            if now_running && (!was_running || current.remaining_secs == current.total_secs) {
                let start = tokio::time::Instant::now() + Duration::from_secs(1);
                let mut iv = tokio::time::interval_at(start, Duration::from_secs(1));
                iv.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
                ticker = Some(iv);
            } else if !now_running {
                ticker = None;
            }

            if was_running && current.phase == TimerPhase::Finished {
                play_synthesized_timer_alarm();
            }
            was_running = now_running;

            let weak = app_weak_timer.clone();
            let hwnd_ref = Arc::clone(&hwnd_for_timer);
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    apply_timer_state_to_ui(&ui, hwnd_ref.as_ref(), &current);
                }
            });
        }
    });

    // Bridge Open-Meteo weather observations into the Collapsed pill readout and Settings preview.
    let app_weak_weather = app.as_weak();
    let tray_tx_weather = tray_msg_tx.clone();
    let weather_bridge = runtime.spawn(async move {
        let initial_weather = weather_rx_ui.borrow_and_update().clone();
        let mut last_weather_pushed = initial_weather.clone();
        let weak_init = app_weak_weather.clone();
        let tx_init = tray_tx_weather.clone();
        let _ = slint::invoke_from_event_loop(move || {
            if let Some(ui) = weak_init.upgrade() {
                apply_weather_to_island(&ui, initial_weather.as_ref());
            }
            let _ = tx_init.send(TrayUiMessage::SyncSettingsPreviewWeather);
        });

        while weather_rx_ui.changed().await.is_ok() {
            let next_weather = weather_rx_ui.borrow_and_update().clone();
            if next_weather == last_weather_pushed {
                continue;
            }
            last_weather_pushed = next_weather.clone();
            let weak = app_weak_weather.clone();
            let tx_upd = tray_tx_weather.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    apply_weather_to_island(&ui, next_weather.as_ref());
                }
                let _ = tx_upd.send(TrayUiMessage::SyncSettingsPreviewWeather);
            });
        }
    });

    // Zero-CPU minute-aligned clock bridge: sleeps passively when both the idle clock pill and
    // the Widgets tab are inactive, and wakes strictly once per minute at `:00` when needed.
    let app_weak_clock = app.as_weak();
    let tray_tx_clock = tray_msg_tx.clone();
    let clock_bridge = runtime.spawn(async move {
        let clock_needed = |cfg: &AppConfig, state: &IslandState| {
            cfg.appearance.idle_display.shows_clock()
                || matches!(state, IslandState::Expanded(ActiveTab::Widgets))
        };

        loop {
            while !clock_needed(
                &config_rx_clock.borrow_and_update(),
                &state_rx_clock.borrow_and_update(),
            ) {
                tokio::select! {
                    res = config_rx_clock.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                    res = state_rx_clock.changed() => {
                        if res.is_err() {
                            return;
                        }
                    }
                }
            }

            let now_local = Local::now();
            let hhmm = now_local.format("%H:%M").to_string();
            let weekday = turkish_weekday_short(now_local.weekday().num_days_from_monday());
            let weak = app_weak_clock.clone();
            let tx_clk = tray_tx_clock.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_idle_clock_text(SharedString::from(hhmm.as_str()));
                    ui.set_widget_local_time(SharedString::from(hhmm));
                    ui.set_widget_weekday_short(SharedString::from(weekday));
                }
                let _ = tx_clk.send(TrayUiMessage::SyncSettingsPreviewClock);
            });

            let sleep_for = duration_until_next_minute(now_local.second(), now_local.nanosecond());
            let sleep = tokio::time::sleep(sleep_for);
            tokio::pin!(sleep);

            loop {
                tokio::select! {
                    changed = config_rx_clock.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        break;
                    }
                    changed = state_rx_clock.changed() => {
                        if changed.is_err() {
                            return;
                        }
                        if !clock_needed(
                            &config_rx_clock.borrow_and_update(),
                            &state_rx_clock.borrow_and_update(),
                        ) {
                            break;
                        }
                    }
                    () = &mut sleep => {
                        break;
                    }
                }
            }
        }
    });

    // Bridge media metadata, album covers (+ dynamic accent), timelines, audio/mic, and Deck events.
    let app_weak_events = app.as_weak();
    let tray_tx_for_events = tray_msg_tx;
    let anim_for_events = Arc::clone(&anim_state);
    let event_tx_for_toast = event_tx.clone();
    let event_bridge = runtime.spawn(async move {
        let mut connected_clients: usize = 0;
        let mut seen_initial_mic = false;
        let mut last_mic_muted: Option<bool> = None;
        let mut mic_toast_task: Option<tokio::task::JoinHandle<()>> = None;
        while let Ok(event) = event_rx_ui.recv().await {
            match event {
                IslandEvent::MediaUpdated(meta) => {
                    let weak = app_weak_events.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_has_media(true);
                            ui.set_media_title(SharedString::from(meta.title));
                            ui.set_media_artist(SharedString::from(meta.artist));
                        }
                    });
                }
                IslandEvent::MediaPlaybackChanged(status) => {
                    {
                        let mut anim = lock_anim(&anim_for_events);
                        anim.media_playing = status == MediaPlaybackStatus::Playing;
                        if status == MediaPlaybackStatus::Closed {
                            anim.timeline = MediaTimeline::default();
                        }
                    }
                    let _ = tray_tx_for_events.send(TrayUiMessage::SyncAnimations);
                    if status == MediaPlaybackStatus::Closed {
                        let _ = tray_tx_for_events
                            .send(TrayUiMessage::AlbumAccentChanged(DEFAULT_ACCENT_RGB));
                    }

                    let weak = app_weak_events.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            match status {
                                MediaPlaybackStatus::Playing => {
                                    ui.set_has_media(true);
                                    ui.set_media_playing(true);
                                }
                                MediaPlaybackStatus::Paused | MediaPlaybackStatus::Stopped => {
                                    ui.set_media_playing(false);
                                }
                                MediaPlaybackStatus::Closed => {
                                    ui.set_media_playing(false);
                                    ui.set_has_media(false);
                                    ui.set_has_media_cover(false);
                                    ui.set_has_media_ambient_art(false);
                                    let pure_black = accent_rgba_to_slint_color([0, 0, 0], 1.0);
                                    ui.set_media_ambient_left_ear(pure_black);
                                    ui.set_media_ambient_right_ear(pure_black);
                                    ui.set_media_title(SharedString::default());
                                    ui.set_media_artist(SharedString::default());
                                    ui.set_media_progress(0.0);
                                    ui.set_media_duration_ms(0);
                                    ui.set_media_elapsed_text(SharedString::from("0:00"));
                                    ui.set_media_remaining_text(SharedString::from("-0:00"));
                                }
                            }
                        }
                    });
                }
                IslandEvent::MediaThumbnailUpdated(thumb) => {
                    if let Some(decoded) = decode_thumbnail_rgba(&thumb.bytes) {
                        let ambient = generate_ambient_backdrop(&thumb.bytes);
                        let accent =
                            extract_accent_rgb(&decoded.bytes, decoded.width, decoded.height);
                        let _ = tray_tx_for_events
                            .send(TrayUiMessage::AlbumAccentChanged(accent));
                        let weak = app_weak_events.clone();
                        let _ = slint::invoke_from_event_loop(move || {
                            if let Some(ui) = weak.upgrade() {
                                ui.set_media_cover(decoded.into_slint_image());
                                ui.set_has_media_cover(true);
                                if let Some(amb) = ambient {
                                    ui.set_media_ambient_left_ear(accent_rgba_to_slint_color(
                                        amb.left_ear_rgb,
                                        1.0,
                                    ));
                                    ui.set_media_ambient_right_ear(accent_rgba_to_slint_color(
                                        amb.right_ear_rgb,
                                        1.0,
                                    ));
                                    ui.set_media_ambient_art(amb.texture.into_slint_image());
                                    ui.set_has_media_ambient_art(true);
                                } else {
                                    let pure_black = accent_rgba_to_slint_color([0, 0, 0], 1.0);
                                    ui.set_media_ambient_left_ear(pure_black);
                                    ui.set_media_ambient_right_ear(pure_black);
                                    ui.set_has_media_ambient_art(false);
                                }
                            }
                        });
                    }
                }
                IslandEvent::MediaTimelineUpdated(timeline) => {
                    lock_anim(&anim_for_events).timeline = timeline;
                    let _ = tray_tx_for_events.send(TrayUiMessage::SyncAnimations);
                }
                IslandEvent::AudioStateChanged(audio) => {
                    let weak = app_weak_events.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_audio_volume(audio.volume);
                            ui.set_audio_muted(audio.muted);
                        }
                    });
                }
                IslandEvent::MicStateChanged(mic) => {
                    let weak = app_weak_events.clone();
                    let available = mic.available;
                    let muted = mic.muted;
                    audio_mic_muted_events.store(muted || !available, Ordering::Release);
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_mic_available(available);
                            ui.set_mic_muted(muted);
                        }
                    });

                    if !seen_initial_mic {
                        seen_initial_mic = true;
                        last_mic_muted = Some(muted);
                    } else if available && last_mic_muted != Some(muted) {
                        last_mic_muted = Some(muted);
                        if let Some(prev_task) = mic_toast_task.take() {
                            prev_task.abort();
                        }
                        let _ = event_tx_for_toast.send(IslandEvent::MicToastRequested).await;
                        let toast_tx = event_tx_for_toast.clone();
                        mic_toast_task = Some(tokio::spawn(async move {
                            tokio::time::sleep(MIC_TOAST_DURATION).await;
                            let _ = toast_tx.send(IslandEvent::MicToastExpired).await;
                        }));
                    } else {
                        last_mic_muted = Some(muted);
                    }
                }
                IslandEvent::DeckStarted(session) => {
                    connected_clients = 0;
                    let _ = tray_tx_for_events.send(TrayUiMessage::DeckRunningChanged(true));
                    let qr_rgba = render_qr_rgba(&session.url);
                    let host_addr = extract_host_port(&session.url);
                    let weak = app_weak_events.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_deck_running(true);
                            ui.set_deck_url(SharedString::from(session.url));
                            ui.set_deck_address(SharedString::from(host_addr));
                            ui.set_deck_url_copied(false);
                            ui.set_deck_client_status(SharedString::from("Bağlantı bekleniyor"));
                            if let Some(qr) = qr_rgba {
                                ui.set_deck_qr_image(qr.into_slint_image());
                                ui.set_has_deck_qr(true);
                            } else {
                                ui.set_has_deck_qr(false);
                            }
                        }
                    });
                }
                IslandEvent::DeckStopped => {
                    connected_clients = 0;
                    let _ = tray_tx_for_events.send(TrayUiMessage::DeckRunningChanged(false));
                    let weak = app_weak_events.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_deck_running(false);
                            ui.set_has_deck_qr(false);
                            ui.set_deck_url(SharedString::default());
                            ui.set_deck_address(SharedString::default());
                            ui.set_deck_url_copied(false);
                            ui.set_deck_client_status(SharedString::from("Kapalı"));
                        }
                    });
                }
                IslandEvent::DeckClientConnected(_peer) => {
                    connected_clients = connected_clients.saturating_add(1);
                    let weak = app_weak_events.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_deck_client_status(SharedString::from("Bağlı"));
                        }
                    });
                }
                IslandEvent::DeckClientDisconnected(_) => {
                    connected_clients = connected_clients.saturating_sub(1);
                    let status_text = if connected_clients == 0 {
                        "Bağlantı bekleniyor"
                    } else {
                        "Bağlı"
                    };
                    let weak = app_weak_events.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_deck_client_status(SharedString::from(status_text));
                        }
                    });
                }
                IslandEvent::FullscreenChanged(kind) => {
                    let is_fullscreen = !matches!(kind, FullscreenKind::None);
                    let _ = tray_tx_for_events
                        .send(TrayUiMessage::FullscreenActiveChanged(is_fullscreen));
                }
                _ => {}
            }
        }
    });

    // Graceful Ctrl+C shutdown when launched from a terminal in debug mode.
    let signal_task = runtime.spawn(async move {
        if tokio::signal::ctrl_c().await.is_ok() {
            info!("Ctrl+C received; quitting Slint event loop");
            let _ = slint::quit_event_loop();
        }
    });

    let loop_result = slint::run_event_loop_until_quit();

    // Ordered teardown: stop alarm & LAN server -> drop popover/settings -> stop bridges -> stop guards -> stop services.
    stop_timer_alarm();
    if let Some(mut share) = phone_share_state.borrow_mut().take() {
        if let Some(mut server) = share.server.take() {
            server.stop();
        }
        drop(share.window);
    }
    voice_controller.borrow_mut().shutdown();
    drop(settings_window.borrow_mut().take());
    drop(liquid_backdrop.borrow_mut().take());
    drop(gpu_reset_watcher.take());
    signal_task.abort();
    voice_trigger_bridge.abort();
    state_bridge.abort();
    monitor_bridge.abort();
    shelf_bridge.abort();
    stats_bridge.abort();
    clipboard_bridge.abort();
    timer_bridge.abort();
    weather_bridge.abort();
    clock_bridge.abort();
    event_bridge.abort();

    if let Some(mut guards) = native_guards.borrow_mut().take() {
        guards.teardown();
    }

    let _ = cmd_tx.try_send(IslandCommand::DeckStop);
    let _ = cmd_tx.try_send(IslandCommand::Quit);
    clipboard_handle.shutdown();
    fps_watcher.stop();
    audio_handle.shutdown();
    smtc_handle.shutdown();

    runtime.block_on(async move {
        let _ = deck_task.await;
        stats_handle.join().await;
        weather_watcher.join().await;
        let _ = fsm_task.await;
    });

    loop_result?;
    if let Some(installer_path) = pending_update_installer.borrow_mut().take() {
        info!(path = %installer_path.display(), "VeilX teardown complete; handing off to verified installer");
        return Ok(AppExitAction::LaunchInstaller(installer_path));
    }
    if *restart_after_tdr.borrow() {
        info!("VeilX tearing down cleanly for TDR self-restart");
        return Ok(AppExitAction::RestartAfterTdr);
    }
    info!("VeilX exited cleanly");
    Ok(AppExitAction::Normal)
}

async fn attach_native_window(
    app: &IslandWindow,
    ctx: AttachContext,
) -> Result<NativeWindowGuards, UiError> {
    let winit_win = app.window().winit_window().await?;
    let hwnd_raw = match winit_win.window_handle() {
        Ok(handle) => match handle.as_raw() {
            RawWindowHandle::Win32(win32) => win32.hwnd.get(),
            _ => return Err(UiError::MissingWin32Handle),
        },
        Err(_) => return Err(UiError::MissingWin32Handle),
    };
    ctx.island_hwnd.store(hwnd_raw, Ordering::Release);

    let ole_guard = OleStaGuard::init()?;
    let overlay_guard = attach_overlay_to_hwnd_with_controller(
        hwnd_raw,
        ctx.event_tx.clone(),
        ctx.overlay_controller.clone(),
    )?;

    let current_state = ctx.state_rx_attach.borrow().clone();
    lock_anim(&ctx.anim_state).set_island_state(&current_state);
    apply_state_to_ui(
        app,
        &ctx.overlay_controller,
        ctx.island_hwnd.as_ref(),
        &current_state,
    );
    if let Some(target) =
        resolve_target_monitor(&ctx.initial_monitors, &ctx.config.monitor_preference, None)
    {
        if let Err(err) = ctx
            .overlay_controller
            .apply_target_monitor(target, &current_state)
        {
            warn!(error = %err, monitor = %target.device_name, "failed to apply initial target monitor placement");
        }
        let initial_dpi_differs = (app.window().scale_factor() - target.dpi_scale).abs() > 0.001;
        sync_slint_surface_for_monitor(app, target, initial_dpi_differs);
    }

    // Start in cross-process click-through mode so empty regions of the 460x230 transparent
    // canvas immediately pass clicks to underlying windows (Chrome, VS Code, Desktop).
    if !current_state.is_hidden() {
        if let Err(err) = winit_win.set_cursor_hittest(false) {
            warn!(error = %err, "failed to initialize winit cursor hittest(false)");
        }
    }

    let next_shelf_id = Arc::new(AtomicU64::new(1));
    let drop_target = register_drop_target_with_flag(
        hwnd_raw,
        ctx.event_tx.clone(),
        next_shelf_id,
        ctx.is_dragging_out,
    )?;

    let hover_cfg = HoverPollerConfig {
        top_margin_logical: DEFAULT_TOP_MARGIN_LOGICAL,
        use_full_monitor_top: ctx.config.use_full_monitor_top,
        hover_delay_ms: ctx.config.hover_delay_ms,
    };
    let weak_for_hittest = app.as_weak();
    let controller_for_hittest = overlay_guard.controller();
    let hover_watcher = HoverWatcher::start_with_hittest(
        ctx.event_tx.clone(),
        ctx.state_rx_hover,
        overlay_guard.controller(),
        hover_cfg,
        move |enabled| {
            let weak = weak_for_hittest.clone();
            let controller = controller_for_hittest.clone();
            let _ = slint::invoke_from_event_loop(move || {
                if controller.is_hidden() {
                    return;
                }
                if let Some(ui) = weak.upgrade() {
                    let _ = ui.window().with_winit_window(|winit_window| {
                        if let Err(err) = winit_window.set_cursor_hittest(enabled) {
                            warn!(error = %err, enabled, "winit set_cursor_hittest failed");
                        }
                    });
                }
            });
        },
    )?;
    let fullscreen_watcher =
        FullscreenWatcher::start(hwnd_raw, ctx.event_tx, ctx.config.game_processes)?;
    let system_tray = SystemTray::new(
        ctx.config.autostart,
        ctx.hotkey_watcher.active_hotkey_label(),
    )?;

    Ok(NativeWindowGuards {
        timers: UiTimers::new(),
        system_tray: Some(system_tray),
        hotkey_watcher: Some(ctx.hotkey_watcher),
        voice_trigger_watcher: Some(ctx.voice_trigger_watcher),
        hover_watcher: Some(hover_watcher),
        fullscreen_watcher: Some(fullscreen_watcher),
        drop_target: Some(drop_target),
        overlay: Some(overlay_guard),
        _ole_guard: ole_guard,
    })
}

fn save_and_broadcast_config(
    config: &AppConfig,
    paths: &AppPaths,
    cmd_tx: &mpsc::Sender<IslandCommand>,
) {
    if let Err(err) = config.save(&paths.config_path) {
        warn!(
            error = %err,
            path = %paths.config_path.display(),
            "failed to save updated config.toml"
        );
    }
    let _ = cmd_tx.try_send(IslandCommand::UpdateConfig(config.clone()));
}

/// Handles a tray context-menu activation on the main STA thread.
/// Returns `true` when the application should exit.
#[allow(clippy::too_many_arguments)]
fn handle_tray_menu_click(
    id: &str,
    guards_cell: &Rc<RefCell<Option<NativeWindowGuards>>>,
    app_weak: &Weak<IslandWindow>,
    settings_cell: &Rc<RefCell<Option<SettingsWindow>>>,
    cmd_tx: &mpsc::Sender<IslandCommand>,
    ui_msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
    config: &mut AppConfig,
    active_mic_hotkey: Option<&str>,
    monitors: &[MonitorInfo],
    album_rgb: [u8; 3],
    custom_hex: &str,
    paths: &AppPaths,
) -> bool {
    match id {
        ID_TOGGLE_VISIBILITY => {
            let _ = cmd_tx.try_send(IslandCommand::ToggleVisibility);
            false
        }
        ID_TOGGLE_GAME_STRIP => {
            let _ = cmd_tx.try_send(IslandCommand::ToggleGameStripPreview);
            false
        }
        ID_TOGGLE_MIC => {
            let _ = cmd_tx.try_send(IslandCommand::ToggleMicMute);
            false
        }
        ID_TOGGLE_DECK => {
            let is_running = guards_cell
                .borrow()
                .as_ref()
                .and_then(|g| g.system_tray.as_ref())
                .is_some_and(SystemTray::is_deck_running);
            let cmd = if is_running {
                IslandCommand::DeckStop
            } else {
                IslandCommand::DeckStart
            };
            let _ = cmd_tx.try_send(cmd);
            false
        }
        ID_OPEN_SETTINGS => {
            let _ = ui_msg_tx.send(TrayUiMessage::OpenSettings);
            false
        }
        ID_AUTOSTART => {
            let desired = guards_cell
                .borrow()
                .as_ref()
                .and_then(|g| g.system_tray.as_ref())
                .map(SystemTray::is_autostart_checked);

            if let Some(enabled) = desired {
                match set_autostart(enabled) {
                    Ok(()) => {
                        config.autostart = enabled;
                        save_and_broadcast_config(config, paths, cmd_tx);
                        if let Some(ui) = app_weak.upgrade() {
                            apply_config_to_island(&ui, config, album_rgb);
                        }
                        if let Some(settings_win) = settings_cell.borrow().as_ref() {
                            sync_config_to_settings_window(
                                settings_win,
                                config,
                                active_mic_hotkey,
                                monitors,
                                album_rgb,
                                custom_hex,
                                false,
                            );
                        }
                    }
                    Err(err) => {
                        warn!(error = %err, "failed to update Windows autostart registry entry; reverting tray checkmark");
                        if let Some(guards) = guards_cell.borrow_mut().as_mut() {
                            if let Some(tray) = guards.system_tray.as_mut() {
                                tray.set_autostart_checked(!enabled);
                            }
                        }
                    }
                }
            }
            false
        }
        ID_OPEN_CONFIG => {
            let _ = std::fs::create_dir_all(&paths.config_dir);
            if let Err(err) = std::process::Command::new("explorer")
                .arg(&paths.config_dir)
                .spawn()
            {
                warn!(
                    error = %err,
                    dir = %paths.config_dir.display(),
                    "failed to open config folder in Windows Explorer"
                );
            }
            false
        }
        ID_QUIT => {
            info!("tray Quit selected; exiting VeilX");
            if let Some(win) = settings_cell.borrow_mut().take() {
                let _ = win.hide();
                drop(win);
            }
            let _ = cmd_tx.try_send(IslandCommand::DeckStop);
            let _ = cmd_tx.try_send(IslandCommand::Quit);
            let _ = slint::quit_event_loop();
            true
        }
        _ => false,
    }
}

fn sync_autostart_with_config(desired: bool) {
    match is_autostart_enabled() {
        Ok(current) if current == desired => {}
        Ok(_) => {
            if let Err(err) = set_autostart(desired) {
                warn!(error = %err, desired, "failed to synchronize Windows autostart registry key");
            }
        }
        Err(err) => {
            warn!(error = %err, "failed to query Windows autostart registry key");
        }
    }
}

const fn tab_to_index(tab: ActiveTab) -> i32 {
    match tab {
        ActiveTab::Media => 0,
        ActiveTab::Shelf => 1,
        ActiveTab::Clipboard => 2,
        ActiveTab::Deck => 3,
        ActiveTab::Timer => 4,
        ActiveTab::Launcher => 5,
        ActiveTab::Widgets => 6,
        ActiveTab::Assistant => 7,
        ActiveTab::Controls => 8,
        ActiveTab::Audio => 9,
        ActiveTab::QuickLinks => 10,
        ActiveTab::Notifications => 11,
    }
}

fn world_clock_preset_index_for_slot(slot: &WidgetSlotConfig) -> i32 {
    WORLD_CLOCK_PRESETS
        .iter()
        .position(|p| {
            p.label.eq_ignore_ascii_case(slot.world_clock_label.trim())
                && p.offset_minutes == slot.world_clock_offset_minutes
        })
        .and_then(|idx| i32::try_from(idx).ok())
        .unwrap_or(0)
}

fn build_widget_slot_state(
    slot_cfg: &WidgetSlotConfig,
    timer: &WidgetTimerRuntime,
    photo: Option<&slint::Image>,
    utc_hour: u32,
    utc_min: u32,
) -> WidgetSlotState {
    let world_hhmm = format_world_clock_hhmm(utc_hour, utc_min, slot_cfg.world_clock_offset_minutes);
    let world_offset = format_world_clock_offset(slot_cfg.world_clock_offset_minutes);
    let photo_name = slot_cfg
        .photo_path
        .as_deref()
        .and_then(|p| Path::new(p).file_name())
        .map(|n| middle_truncate_filename(&n.to_string_lossy(), 20))
        .unwrap_or_default();
    let (photo_image, photo_has_image) = match photo {
        Some(img) => (img.clone(), true),
        None => (slint::Image::default(), false),
    };
    WidgetSlotState {
        kind: slot_cfg.kind.to_index(),
        world_label: SharedString::from(slot_cfg.world_clock_label.as_str()),
        world_time: SharedString::from(world_hhmm),
        world_offset: SharedString::from(world_offset),
        world_preset: world_clock_preset_index_for_slot(slot_cfg),
        timer_text: SharedString::from(format_mm_ss(timer.remaining_secs())),
        timer_running: timer.is_running(),
        timer_finished: timer.is_finished(),
        timer_progress: timer.progress(),
        timer_default_secs: i32::try_from(slot_cfg.timer_default_seconds).unwrap_or(300),
        photo_image,
        photo_has_image,
        photo_name: SharedString::from(photo_name),
    }
}

fn apply_widget_slots_to_island(
    app: &IslandWindow,
    config: &AppConfig,
    timers: &[WidgetTimerRuntime; WIDGET_SLOT_COUNT],
    photos: &[Option<slint::Image>; WIDGET_SLOT_COUNT],
) {
    let now_utc = Utc::now();
    let (h, m) = (now_utc.hour(), now_utc.minute());
    app.set_widget_slot_0(build_widget_slot_state(&config.widget_slots[0], &timers[0], photos[0].as_ref(), h, m));
    app.set_widget_slot_1(build_widget_slot_state(&config.widget_slots[1], &timers[1], photos[1].as_ref(), h, m));
    app.set_widget_slot_2(build_widget_slot_state(&config.widget_slots[2], &timers[2], photos[2].as_ref(), h, m));
    app.set_widget_slot_3(build_widget_slot_state(&config.widget_slots[3], &timers[3], photos[3].as_ref(), h, m));
}

fn apply_widget_slots_to_settings(
    win: &SettingsWindow,
    config: &AppConfig,
    timers: &[WidgetTimerRuntime; WIDGET_SLOT_COUNT],
    photos: &[Option<slint::Image>; WIDGET_SLOT_COUNT],
) {
    let now_utc = Utc::now();
    let (h, m) = (now_utc.hour(), now_utc.minute());
    win.set_widget_slot_0(build_widget_slot_state(&config.widget_slots[0], &timers[0], photos[0].as_ref(), h, m));
    win.set_widget_slot_1(build_widget_slot_state(&config.widget_slots[1], &timers[1], photos[1].as_ref(), h, m));
    win.set_widget_slot_2(build_widget_slot_state(&config.widget_slots[2], &timers[2], photos[2].as_ref(), h, m));
    win.set_widget_slot_3(build_widget_slot_state(&config.widget_slots[3], &timers[3], photos[3].as_ref(), h, m));
}

fn sync_widget_slots_to_all(
    app_weak: &Weak<IslandWindow>,
    settings_cell: &Rc<RefCell<Option<SettingsWindow>>>,
    config: &AppConfig,
    timers: &[WidgetTimerRuntime; WIDGET_SLOT_COUNT],
    photos: &[Option<slint::Image>; WIDGET_SLOT_COUNT],
) {
    if let Some(ui) = app_weak.upgrade() {
        apply_widget_slots_to_island(&ui, config, timers, photos);
    }
    if let Some(settings_win) = settings_cell.borrow().as_ref() {
        apply_widget_slots_to_settings(settings_win, config, timers, photos);
    }
}

fn apply_clock_snapshot_to_island(app: &IslandWindow) {
    let now_local = Local::now();
    let hhmm = now_local.format("%H:%M").to_string();
    let weekday = turkish_weekday_short(now_local.weekday().num_days_from_monday());
    app.set_idle_clock_text(SharedString::from(hhmm.as_str()));
    app.set_widget_local_time(SharedString::from(hhmm));
    app.set_widget_weekday_short(SharedString::from(weekday));
}

fn apply_todo_list_to_island(app: &IslandWindow, list: &TodoList) {
    let mapped: Vec<TodoItemData> = list
        .items()
        .iter()
        .map(|item| TodoItemData {
            id: i32::try_from(item.id).unwrap_or(i32::MAX),
            text: SharedString::from(item.text.as_str()),
            done: item.done,
        })
        .collect();
    app.set_todo_items(ModelRc::from(Rc::new(VecModel::from(mapped))));
    app.set_todo_remaining(i32::try_from(list.remaining_count()).unwrap_or(0));
}

fn apply_power_to_island(app: &IslandWindow, power: SystemPowerInfo) {
    app.set_battery_has_battery(power.has_battery);
    app.set_battery_percent(i32::from(power.percent));
    app.set_battery_charging(power.charging);
    if power.has_battery {
        app.set_battery_percent_text(SharedString::from(format!("%{}", power.percent)));
        let sub = if power.charging {
            if power.percent >= 100 {
                "Tam dolu · Adaptörde"
            } else {
                "Şarj oluyor"
            }
        } else if power.percent <= 15 {
            "Düşük pil"
        } else {
            "Pilde çalışıyor"
        };
        app.set_battery_sub_text(SharedString::from(sub));
    } else {
        app.set_battery_percent_text(SharedString::from("AC Güç"));
        app.set_battery_sub_text(SharedString::from("Adaptöre bağlı · %100"));
    }
}

fn apply_clock_snapshot_to_settings(win: &SettingsWindow) {
    let now_local = Local::now();
    let hhmm = now_local.format("%H:%M").to_string();
    let weekday = turkish_weekday_short(now_local.weekday().num_days_from_monday());
    win.set_widget_local_time(SharedString::from(hhmm));
    win.set_widget_weekday_short(SharedString::from(weekday));
}

fn apply_todo_list_to_settings(win: &SettingsWindow, list: &TodoList) {
    let mapped: Vec<TodoItemData> = list
        .items()
        .iter()
        .map(|item| TodoItemData {
            id: i32::try_from(item.id).unwrap_or(i32::MAX),
            text: SharedString::from(item.text.as_str()),
            done: item.done,
        })
        .collect();
    win.set_todo_items(ModelRc::from(Rc::new(VecModel::from(mapped))));
    win.set_todo_remaining(i32::try_from(list.remaining_count()).unwrap_or(0));
}

fn apply_power_to_settings(win: &SettingsWindow, power: SystemPowerInfo) {
    win.set_battery_has_battery(power.has_battery);
    win.set_battery_percent(i32::from(power.percent));
    win.set_battery_charging(power.charging);
    if power.has_battery {
        win.set_battery_percent_text(SharedString::from(format!("%{}", power.percent)));
        let sub = if power.charging {
            if power.percent >= 100 {
                "Tam dolu · Adaptörde"
            } else {
                "Şarj oluyor"
            }
        } else if power.percent <= 15 {
            "Düşük pil"
        } else {
            "Pilde çalışıyor"
        };
        win.set_battery_sub_text(SharedString::from(sub));
    } else {
        win.set_battery_percent_text(SharedString::from("AC Güç"));
        win.set_battery_sub_text(SharedString::from("Adaptöre bağlı · %100"));
    }
}

fn apply_weather_to_settings(
    win: &SettingsWindow,
    weather: Option<&WeatherSnapshot>,
    config: &AppConfig,
) {
    match weather {
        Some(snap) => {
            win.set_weather_available(true);
            win.set_weather_temp_text(SharedString::from(format!("{}°", snap.temp_c)));
            win.set_weather_kind(weather_kind_to_index(snap.kind));
            win.set_weather_city_text(SharedString::from(snap.city.as_str()));
            win.set_weather_condition_text(SharedString::from(snap.kind.label_tr()));
            let hl = match (snap.high_c, snap.low_c) {
                (Some(hi), Some(lo)) => format!("Y: {hi}°  D: {lo}°"),
                _ => String::new(),
            };
            win.set_weather_high_low_text(SharedString::from(hl));
        }
        None => {
            win.set_weather_available(false);
            win.set_weather_temp_text(SharedString::from("--°"));
            win.set_weather_kind(weather_kind_to_index(WeatherKind::Cloudy));
            win.set_weather_city_text(SharedString::from(config.appearance.weather_city.as_str()));
            win.set_weather_condition_text(SharedString::from("Bekleniyor"));
            win.set_weather_high_low_text(SharedString::from(""));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_widget_timers_runtime(
    config: &AppConfig,
    timers: &[WidgetTimerRuntime; WIDGET_SLOT_COUNT],
    photos: &[Option<slint::Image>; WIDGET_SLOT_COUNT],
    tick_timer: &Timer,
    tick_running: &mut bool,
    app_weak: &Weak<IslandWindow>,
    settings_cell: &Rc<RefCell<Option<SettingsWindow>>>,
    ui_msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
) {
    sync_widget_slots_to_all(app_weak, settings_cell, config, timers, photos);
    if timers.iter().any(WidgetTimerRuntime::is_running) {
        if !*tick_running {
            let tx = ui_msg_tx.clone();
            tick_timer.start(TimerMode::Repeated, Duration::from_millis(500), move || {
                let _ = tx.send(TrayUiMessage::WidgetTimerTick);
            });
            *tick_running = true;
        }
    } else if *tick_running {
        tick_timer.stop();
        *tick_running = false;
    }
}

fn apply_sys_stats_to_island(app: &IslandWindow, stats: SystemStatsSnapshot) {
    app.set_widget_sys_cpu_percent(i32::from(stats.cpu_percent));
    app.set_widget_sys_ram_percent(i32::from(stats.ram_percent));
    app.set_widget_sys_cpu_text(SharedString::from(format!("{}%", stats.cpu_percent)));
    app.set_widget_sys_ram_text(SharedString::from(format!("{}%", stats.ram_percent)));
}

fn apply_sys_stats_to_settings(win: &SettingsWindow, stats: SystemStatsSnapshot) {
    win.set_widget_sys_cpu_percent(i32::from(stats.cpu_percent));
    win.set_widget_sys_ram_percent(i32::from(stats.ram_percent));
    win.set_widget_sys_cpu_text(SharedString::from(format!("{}%", stats.cpu_percent)));
    win.set_widget_sys_ram_text(SharedString::from(format!("{}%", stats.ram_percent)));
}

fn spawn_power_refresh(
    rt_handle: &tokio::runtime::Handle,
    ui_msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
) {
    let tx = ui_msg_tx.clone();
    rt_handle.spawn_blocking(move || {
        let power = read_system_power_status();
        let _ = tx.send(TrayUiMessage::PowerInfoLoaded(power));
    });
}

fn spawn_widget_stats_sample(
    reader: &Arc<Mutex<SystemStatsReader>>,
    inflight: &Arc<AtomicBool>,
    rt_handle: &tokio::runtime::Handle,
    ui_msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
) {
    if inflight.swap(true, Ordering::AcqRel) {
        return;
    }
    let reader_bg = Arc::clone(reader);
    let inflight_bg = Arc::clone(inflight);
    let tx = ui_msg_tx.clone();
    rt_handle.spawn_blocking(move || {
        let stats = match reader_bg.lock() {
            Ok(mut guard) => guard.sample(),
            Err(poisoned) => poisoned.into_inner().sample(),
        };
        inflight_bg.store(false, Ordering::Release);
        let _ = tx.send(TrayUiMessage::WidgetStatsLoaded(stats));
    });
}

fn spawn_launcher_icon_loads(
    paths: Vec<String>,
    rt_handle: &tokio::runtime::Handle,
    ui_msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
) {
    if paths.is_empty() {
        return;
    }
    let tx = ui_msg_tx.clone();
    rt_handle.spawn_blocking(move || {
        let icons = paths
            .into_iter()
            .map(|path| {
                let rgba = extract_file_icon_rgba(Path::new(&path));
                (path, rgba)
            })
            .collect();
        let _ = tx.send(TrayUiMessage::LauncherIconsLoaded(icons));
    });
}

#[allow(clippy::too_many_arguments)]
fn sync_widget_stats_gating(
    config: &AppConfig,
    island_widgets_active: bool,
    settings_widgets_active: bool,
    reader: &Arc<Mutex<SystemStatsReader>>,
    inflight: &Arc<AtomicBool>,
    last_stats: &SystemStatsSnapshot,
    stats_timer: &Timer,
    timer_running: &mut bool,
    app_weak: &Weak<IslandWindow>,
    settings_cell: &Rc<RefCell<Option<SettingsWindow>>>,
    ui_msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
    rt_handle: &tokio::runtime::Handle,
) {
    let needed = config.has_system_stats_widget()
        && (island_widgets_active || settings_widgets_active);
    if needed {
        if !*timer_running {
            // Immediately render cached snapshot (0ms UI thread); sample fresh Win32 stats off-thread.
            if let Some(ui) = app_weak.upgrade() {
                apply_sys_stats_to_island(&ui, *last_stats);
            }
            if let Some(settings_win) = settings_cell.borrow().as_ref() {
                apply_sys_stats_to_settings(settings_win, *last_stats);
            }
            spawn_widget_stats_sample(reader, inflight, rt_handle, ui_msg_tx);
            let tx = ui_msg_tx.clone();
            stats_timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
                let _ = tx.send(TrayUiMessage::WidgetStatsTick);
            });
            *timer_running = true;
        }
    } else if *timer_running {
        stats_timer.stop();
        match reader.lock() {
            Ok(mut guard) => guard.reset(),
            Err(poisoned) => poisoned.into_inner().reset(),
        }
        *timer_running = false;
    }
}

#[allow(clippy::too_many_arguments)]
fn sync_live_preview_to_settings_window(
    win: &SettingsWindow,
    config: &AppConfig,
    todo_list: &TodoList,
    weather: Option<&WeatherSnapshot>,
    power: SystemPowerInfo,
    widget_timers: &[WidgetTimerRuntime; WIDGET_SLOT_COUNT],
    sys_stats: SystemStatsSnapshot,
    photos: &[Option<slint::Image>; WIDGET_SLOT_COUNT],
) {
    apply_clock_snapshot_to_settings(win);
    apply_todo_list_to_settings(win, todo_list);
    apply_weather_to_settings(win, weather, config);
    apply_power_to_settings(win, power);
    apply_sys_stats_to_settings(win, sys_stats);
    apply_widget_slots_to_settings(win, config, widget_timers, photos);
}

const CURRENT_RELEASE_SUMMARY: &str = concat!(
    "# VeilX v",
    env!("CARGO_PKG_VERSION"),
    "\n\n",
    "## Öne Çıkan Yenilikler\n",
    "- **31 Aksiyonlu Yapay Zekâ Asistanı (Local & Bulut):** Ollama, LM Studio, llama.cpp, Groq, Gemini, OpenAI, Claude, Grok ve OpenRouter desteği; sağlayıcı bazlı Windows Credential Manager izolasyonu, aramalı model seçici ve Rust taraflı Halüsinasyon Kilidi.\n",
    "- **Windows 11 Kontrol Merkezi (`Kontroller`):** Dikey Parlaklık ve Ses kaydırıcıları, Wi-Fi, Bluetooth, Gece Işığı, canlı Odak durumu, Pil ve 3'lü Güç Modu (`Pil | Dengeli | Performans`).\n",
    "- **Lucide İkon Sistemi & Akıcı Hover:** Tüm arayüzde tek tip, ince çizgili resmi Lucide Icons (ISC) seti, sabit tuval Liquid Glass swapchain ve soğuk-başlangıç ön ısıtmasıyla sıfır takılma.\n",
    "- **2×2 Modüler Widget'lar & 1:1 Canlı Önizleme:** Slot bazlı Saat/Dünya Saati, Hava, Görevler, Pil, Sayaç, CPU/RAM ve Fotoğraf kartları."
);

fn current_version_summary() -> &'static str {
    CURRENT_RELEASE_SUMMARY
}

struct UpdateUiState {
    status: i32,
    status_text: String,
    latest_tag: String,
    notes_title: String,
    release_notes: String,
    release: Option<ReleaseInfo>,
}

impl Default for UpdateUiState {
    fn default() -> Self {
        Self {
            status: 0,
            status_text: "Henüz kontrol edilmedi".to_owned(),
            latest_tag: String::new(),
            notes_title: concat!("Sürüm Notları · v", env!("CARGO_PKG_VERSION")).to_owned(),
            release_notes: current_version_summary().to_owned(),
            release: None,
        }
    }
}

impl UpdateUiState {
    fn is_busy(&self) -> bool {
        self.status == 1 || self.status == 4
    }
}

fn apply_update_state_to_settings(win: &SettingsWindow, state: &UpdateUiState) {
    win.set_update_status(state.status);
    win.set_update_status_text(SharedString::from(state.status_text.as_str()));
    win.set_update_latest_tag(SharedString::from(state.latest_tag.as_str()));
    win.set_update_has_installer(
        state
            .release
            .as_ref()
            .and_then(|r| r.installer_url.as_ref())
            .is_some(),
    );
    win.set_update_notes_title(SharedString::from(state.notes_title.as_str()));
    let parsed_lines: Vec<ReleaseNoteLine> = parse_release_notes(&state.release_notes)
        .into_iter()
        .map(|block| ReleaseNoteLine {
            kind: block.kind.to_index(),
            lead: SharedString::from(block.lead),
            text: SharedString::from(block.text),
        })
        .collect();
    win.set_update_release_note_lines(ModelRc::from(Rc::new(VecModel::from(parsed_lines))));
}

fn resolve_assistant_target(profile: &AssistantProfile) -> AssistantRequestTarget {
    let api_key = if profile.provider_kind == AssistantProviderKind::Cloud
        && profile.provider_preset.shows_api_key()
    {
        load_provider_api_key(profile.provider_preset).ok().flatten()
    } else {
        None
    };
    AssistantRequestTarget {
        profile: profile.clone(),
        api_key,
    }
}

fn sync_assistant_to_island(app: &IslandWindow, config: &AppConfig) {
    app.set_assistant_enabled(config.assistant.enabled);
    let active_name = config
        .assistant
        .active_profile()
        .map(|p| {
            if p.model.trim().is_empty() {
                p.provider_preset.label().to_owned()
            } else {
                format!("{} · {}", p.provider_preset.label(), p.model.trim())
            }
        })
        .unwrap_or_else(|| "Ollama".to_owned());
    app.set_assistant_profile_name(SharedString::from(active_name));
}

fn surface_theme_display_name(surface: SurfaceTheme) -> &'static str {
    match surface {
        SurfaceTheme::Black => "Siyah",
        SurfaceTheme::Graphite => "Grafit",
        SurfaceTheme::Rose => "Rosé",
        SurfaceTheme::Lavender => "Lavanta",
        SurfaceTheme::Peach => "Şeftali",
        SurfaceTheme::Sakura => "Sakura",
        SurfaceTheme::Liquid => "Liquid",
    }
}

fn tab_index_display_name(tab_idx: i32) -> &'static str {
    match tab_idx {
        0 => "Medya",
        1 => "Raf",
        2 => "Pano",
        3 => "Deck",
        4 => "Sayaç",
        5 => "Başlatıcı",
        6 => "Widget'lar",
        7 => "Asistan",
        8 => "Kontroller",
        9 => "Ses Merkezi",
        10 => "Hızlı Bağlantılar",
        11 => "Bildirimler",
        _ => "Ada",
    }
}

fn unix_now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn quick_link_card_colors(accent_hex: &str) -> (slint::Color, slint::Color, slint::Color) {
    let [r, g, b] = parse_hex_rgb(accent_hex).unwrap_or([0x3B, 0x82, 0xF6]);
    let accent = slint::Color::from_rgb_u8(r, g, b);
    // Soft dark brand-tinted gradient matching AMOLED aesthetic (subtle top-left tint -> #0B0B0D).
    let mix = |chan: u8, factor: f32, base: u8| -> u8 {
        ((f32::from(chan) * factor) + (f32::from(base) * (1.0 - factor)))
            .round()
            .clamp(0.0, 255.0) as u8
    };
    let start = slint::Color::from_rgb_u8(mix(r, 0.24, 0x0B), mix(g, 0.24, 0x0B), mix(b, 0.24, 0x0D));
    let end = slint::Color::from_rgb_u8(mix(r, 0.06, 0x0B), mix(g, 0.06, 0x0B), mix(b, 0.06, 0x0D));
    (accent, start, end)
}

fn sync_quick_links_to_island(app: &IslandWindow, links: &[QuickLink]) {
    let items: Vec<QuickLinkItemData> = links
        .iter()
        .map(|ql| {
            let accent_hex = if ql.accent_hex.trim().is_empty() {
                default_accent_for_domain(&ql.url)
            } else {
                ql.accent_hex.clone()
            };
            let (accent_color, card_bg_start, card_bg_end) = quick_link_card_colors(&accent_hex);
            let initial = ql
                .title
                .chars()
                .next()
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "W".to_owned());
            QuickLinkItemData {
                id: SharedString::from(ql.id.as_str()),
                title: SharedString::from(ql.title.as_str()),
                domain: SharedString::from(quick_link_short_domain(&ql.url)),
                url: SharedString::from(ql.url.as_str()),
                initial: SharedString::from(initial),
                accent_color,
                card_bg_start,
                card_bg_end,
            }
        })
        .collect();
    app.set_quick_links(ModelRc::new(VecModel::from(items)));
}

fn sync_notifications_to_island(app: &IslandWindow, store: &NotificationStore) {
    let now = unix_now_secs();
    let total = store.len();
    let items: Vec<NotificationItemData> = store
        .items()
        .iter()
        .map(|it| NotificationItemData {
            id: i32::try_from(it.id).unwrap_or(0),
            title: SharedString::from(it.title.as_str()),
            body: SharedString::from(it.body.as_str()),
            category: it.category.to_index(),
            age_label: SharedString::from(format_notification_age(it.created_at_secs, now)),
            unread: !it.read,
        })
        .collect();
    let summary = if total == 0 {
        String::new()
    } else if total > 3 {
        format!("1-3 / {total}, kaydır")
    } else {
        format!("{total} bildirim")
    };
    app.set_notifications(ModelRc::new(VecModel::from(items)));
    app.set_has_unread_notifications(store.unread_count() > 0);
    app.set_notifications_summary_text(SharedString::from(summary));
}

fn push_and_sync_notification(
    app_weak: &slint::Weak<IslandWindow>,
    store: &mut NotificationStore,
    title: &str,
    body: &str,
    category: NotificationCategory,
) {
    store.push(title, body, category, unix_now_secs());
    if let Some(ui) = app_weak.upgrade() {
        sync_notifications_to_island(&ui, store);
    }
}

fn sync_audio_devices_to_island(
    app: &IslandWindow,
    speakers: &[AudioDeviceInfo],
    mics: &[AudioDeviceInfo],
) {
    let spk_items: Vec<AudioDeviceOptionData> = speakers
        .iter()
        .map(|d| AudioDeviceOptionData {
            id: SharedString::from(d.id.as_str()),
            name: SharedString::from(d.name.as_str()),
            is_default: d.is_default,
        })
        .collect();
    let mic_items: Vec<AudioDeviceOptionData> = mics
        .iter()
        .map(|d| AudioDeviceOptionData {
            id: SharedString::from(d.id.as_str()),
            name: SharedString::from(d.name.as_str()),
            is_default: d.is_default,
        })
        .collect();
    let selected_speaker = speakers
        .iter()
        .find(|d| d.is_default)
        .or_else(|| speakers.first())
        .map(|d| d.name.as_str())
        .unwrap_or("Varsayılan Hoparlör");
    let selected_mic = mics
        .iter()
        .find(|d| d.is_default)
        .or_else(|| mics.first())
        .map(|d| d.name.as_str())
        .unwrap_or("Varsayılan Mikrofon");
    app.set_audio_speaker_devices(ModelRc::new(VecModel::from(spk_items)));
    app.set_audio_mic_devices(ModelRc::new(VecModel::from(mic_items)));
    app.set_audio_selected_speaker_name(SharedString::from(selected_speaker));
    app.set_audio_selected_mic_name(SharedString::from(selected_mic));
}

fn apply_controls_snapshot_to_island(app: &IslandWindow, snap: &ControlsSnapshot) {
    app.set_ctrl_brightness_available(snap.brightness.is_some());
    if let Some(br) = snap.brightness {
        app.set_ctrl_brightness_percent(i32::from(br.min(100)));
    }
    let wifi_on = snap.wifi_enabled.unwrap_or(false);
    let wifi_sig = if wifi_on {
        snap.wifi_signal_quality
    } else {
        None
    };
    app.set_ctrl_wifi_available(snap.wifi_enabled.is_some());
    app.set_ctrl_wifi_enabled(wifi_on);
    app.set_ctrl_wifi_signal_level(i32::from(wifi_signal_icon_level(wifi_on, wifi_sig)));
    app.set_ctrl_wifi_signal_percent(wifi_sig.map_or(-1, i32::from));
    app.set_ctrl_bluetooth_available(snap.bluetooth_enabled.is_some());
    app.set_ctrl_bluetooth_enabled(snap.bluetooth_enabled.unwrap_or(false));
    app.set_ctrl_night_light_available(snap.night_light_enabled.is_some());
    app.set_ctrl_night_light_enabled(snap.night_light_enabled.unwrap_or(false));
    app.set_ctrl_focus_available(snap.focus_enabled.is_some());
    app.set_ctrl_focus_enabled(snap.focus_enabled.unwrap_or(false));
    app.set_battery_has_battery(snap.battery_percent.is_some());
    if let Some(pct) = snap.battery_percent {
        app.set_battery_percent(i32::from(pct.min(100)));
    }
    app.set_ctrl_battery_plugged_in(snap.battery_plugged_in);
    app.set_ctrl_power_mode(snap.power_mode.to_index());
}

fn apply_fast_controls_to_island(
    app: &IslandWindow,
    fast: &FastControlsSnapshot,
    allow_brightness: bool,
    allow_volume: bool,
) {
    if allow_brightness {
        if let Some(br) = fast.brightness_lcd {
            app.set_ctrl_brightness_available(true);
            app.set_ctrl_brightness_percent(i32::from(br.min(100)));
        }
    }
    if allow_volume {
        app.set_audio_volume(f32::from(fast.volume.min(100)) / 100.0);
        app.set_audio_muted(fast.volume_muted);
    }
    if app.get_ctrl_wifi_available() {
        let wifi_on = app.get_ctrl_wifi_enabled();
        let wifi_sig = if wifi_on {
            fast.wifi_signal_quality
        } else {
            None
        };
        app.set_ctrl_wifi_signal_level(i32::from(wifi_signal_icon_level(wifi_on, wifi_sig)));
        app.set_ctrl_wifi_signal_percent(wifi_sig.map_or(-1, i32::from));
    }
    app.set_ctrl_night_light_available(fast.night_light_enabled.is_some());
    app.set_ctrl_night_light_enabled(fast.night_light_enabled.unwrap_or(false));
    app.set_ctrl_focus_available(fast.focus_enabled.is_some());
    app.set_ctrl_focus_enabled(fast.focus_enabled.unwrap_or(false));
    app.set_battery_has_battery(fast.battery_percent.is_some());
    if let Some(pct) = fast.battery_percent {
        app.set_battery_percent(i32::from(pct.min(100)));
    }
    app.set_ctrl_battery_plugged_in(fast.battery_plugged_in);
    app.set_ctrl_power_mode(fast.power_mode.to_index());
}

fn show_controls_error_toast(
    app_weak: &Weak<IslandWindow>,
    error_timer: &Timer,
    msg_tx: &mpsc::UnboundedSender<TrayUiMessage>,
    message: &str,
) {
    if let Some(ui) = app_weak.upgrade() {
        ui.set_ctrl_error_text(SharedString::from(message));
    }
    let tx = msg_tx.clone();
    error_timer.start(TimerMode::SingleShot, Duration::from_secs(3), move || {
        let _ = tx.send(TrayUiMessage::ControlsClearError);
    });
}

fn format_weather_snapshot_for_assistant(snap: &WeatherSnapshot) -> String {
    let base = if snap.city.trim().is_empty() {
        format!("{}°C {}", snap.temp_c, snap.kind.label_tr())
    } else {
        format!("{} {}°C {}", snap.city.trim(), snap.temp_c, snap.kind.label_tr())
    };
    match (snap.high_c, snap.low_c) {
        (Some(hi), Some(lo)) => format!("{base} (Y:{hi}° D:{lo}°)"),
        _ => base,
    }
}

fn build_live_assistant_context(
    app: Option<&IslandWindow>,
    config: &AppConfig,
    widget_timers: &[WidgetTimerRuntime; WIDGET_SLOT_COUNT],
    weather: Option<&WeatherSnapshot>,
    shelf_items: &[ShelfItem],
    todo_list: &TodoList,
    notification_store: &NotificationStore,
) -> AssistantLiveContext {
    let now = Local::now();
    let local_datetime = Some(format!(
        "{:02}.{:02}.{} {} {:02}:{:02}",
        now.day(),
        now.month(),
        now.year(),
        turkish_weekday_short(now.weekday().num_days_from_monday()),
        now.hour(),
        now.minute(),
    ));

    let weather_text = weather.map(|w| {
        if w.city.trim().is_empty() {
            format!("{}°C {}", w.temp_c, w.kind.label_tr())
        } else {
            format!("{} {}°C {}", w.city.trim(), w.temp_c, w.kind.label_tr())
        }
    });

    let volume_muted = app.map(IslandWindow::get_audio_muted);
    let volume_percent = app.map(|ui| {
        let pct = (ui.get_audio_volume().clamp(0.0, 1.0) * 100.0).round() as i32;
        u8::try_from(pct.clamp(0, 100)).unwrap_or(0)
    });
    let mic_muted = app.and_then(|ui| ui.get_mic_available().then(|| ui.get_mic_muted()));

    let timer_summary = if let Some(ui) = app {
        if ui.get_timer_running() {
            Some(format!("Çalışıyor ({})", ui.get_timer_display_text()))
        } else if ui.get_timer_paused() {
            Some(format!("Duraklatıldı ({})", ui.get_timer_display_text()))
        } else if ui.get_timer_finished() {
            Some("Tamamlandı".to_owned())
        } else if let Some(running_widget) = widget_timers.iter().find(|t| t.is_running()) {
            Some(format!(
                "Çalışıyor ({})",
                format_mm_ss(running_widget.remaining_secs())
            ))
        } else {
            Some("Kapalı".to_owned())
        }
    } else if let Some(running_widget) = widget_timers.iter().find(|t| t.is_running()) {
        Some(format!(
            "Çalışıyor ({})",
            format_mm_ss(running_widget.remaining_secs())
        ))
    } else {
        Some("Kapalı".to_owned())
    };

    let active_tab = app.map(|ui| tab_index_display_name(ui.get_active_tab()).to_owned());
    let theme = Some(surface_theme_display_name(config.appearance.surface).to_owned());
    let available_themes = vec![
        "Siyah".to_owned(),
        "Grafit".to_owned(),
        "Rosé".to_owned(),
        "Lavanta".to_owned(),
        "Şeftali".to_owned(),
        "Sakura".to_owned(),
        "Liquid".to_owned(),
    ];
    let launcher_apps: Vec<String> = config
        .launcher_slots
        .iter()
        .flatten()
        .map(|app| app.name.clone())
        .collect();
    let shelf_names: Vec<String> = shelf_items
        .iter()
        .map(|item| item.file_name.clone())
        .collect();
    let todos: Vec<String> = todo_list
        .items()
        .iter()
        .map(|item| {
            let mark = if item.done { "☑" } else { "☐" };
            format!("{mark} {}", item.text)
        })
        .collect();

    AssistantLiveContext {
        local_datetime,
        weather: weather_text,
        cpu_percent: None,
        ram_percent: None,
        battery_summary: None,
        volume_percent,
        volume_muted,
        mic_muted,
        timer_summary,
        active_tab,
        theme,
        available_themes,
        launcher_apps,
        shelf_items: shelf_names,
        todos,
        brightness_percent: None,
        wifi_enabled: None,
        bluetooth_enabled: None,
        night_light_enabled: None,
        focus_enabled: None,
        power_mode: None,
        quick_links: config.quick_links.iter().map(|q| q.title.clone()).collect(),
        unread_notifications: notification_store.unread_count(),
    }
}

fn should_auto_scan_assistant(config: &AppConfig, draft_preset: AssistantProviderPreset) -> bool {
    if !config.assistant.enabled {
        return false;
    }
    if draft_preset.supports_local_model_scan() {
        return true;
    }
    if draft_preset.provider_kind() == AssistantProviderKind::Cloud {
        return has_provider_api_key(draft_preset);
    }
    false
}

fn apply_assistant_model_filter(win: &SettingsWindow, discovered_models: &[String], query: &str) {
    let needle = query.trim().to_ascii_lowercase();
    let filtered: Vec<SharedString> = discovered_models
        .iter()
        .filter(|m| needle.is_empty() || m.to_ascii_lowercase().contains(&needle))
        .map(|m| SharedString::from(m.as_str()))
        .collect();
    win.set_assistant_filtered_models(ModelRc::from(Rc::new(VecModel::from(filtered))));
}

#[allow(clippy::too_many_arguments)]
fn sync_assistant_to_settings(
    win: &SettingsWindow,
    config: &AppConfig,
    draft_kind: AssistantProviderKind,
    draft_preset: AssistantProviderPreset,
    scanning: bool,
    discovered_models: &[String],
    scan_message: &str,
    test_status: i32,
    test_message: &str,
    override_fields: Option<(&str, &str)>,
) {
    win.set_assistant_enabled(config.assistant.enabled);
    win.set_assistant_edit_kind(draft_kind.to_index());
    win.set_assistant_edit_preset(draft_preset.to_mode_index());
    win.set_assistant_model_placeholder(SharedString::from(draft_preset.model_placeholder()));
    win.set_assistant_scanning(scanning);
    let model_list: Vec<SharedString> = discovered_models
        .iter()
        .map(|m| SharedString::from(m.as_str()))
        .collect();
    win.set_assistant_discovered_models(ModelRc::from(Rc::new(VecModel::from(model_list))));
    let current_filter = if override_fields.is_some() {
        win.set_assistant_model_filter(SharedString::from(""));
        String::new()
    } else {
        win.get_assistant_model_filter().to_string()
    };
    apply_assistant_model_filter(win, discovered_models, &current_filter);
    win.set_assistant_scan_message(SharedString::from(scan_message));
    win.set_assistant_test_status(test_status);
    win.set_assistant_test_message(SharedString::from(test_message));

    let has_key = has_provider_api_key(draft_preset);
    win.set_assistant_edit_has_key(has_key);

    if let Some((base_url, model)) = override_fields {
        win.set_assistant_edit_base_url(SharedString::from(base_url));
        win.set_assistant_edit_model(SharedString::from(model));
        win.set_assistant_edit_api_key(SharedString::from(""));
    }
}

#[derive(Default)]
struct LocalLlmUiState {
    downloading: bool,
    stage: String,
    percent: u8,
    downloaded_mb: u32,
    total_mb: u32,
    status: String,
    cancel: Option<Arc<AtomicBool>>,
}

impl LocalLlmUiState {
    fn begin_download(&mut self, expected_total_mb: u32) -> Arc<AtomicBool> {
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel = Some(Arc::clone(&cancel));
        self.downloading = true;
        self.stage = "Hazırlanıyor...".to_owned();
        self.percent = 0;
        self.downloaded_mb = 0;
        self.total_mb = expected_total_mb;
        self.status.clear();
        cancel
    }

    fn update_progress(&mut self, progress: LocalLlmDownloadProgress) {
        self.stage = progress.stage;
        self.percent = progress.percent.min(100);
        self.downloaded_mb =
            u32::try_from(progress.downloaded_bytes / (1024 * 1024)).unwrap_or(u32::MAX);
        self.total_mb = u32::try_from(progress.total_bytes / (1024 * 1024)).unwrap_or(u32::MAX);
    }

    fn cancel_download(&mut self) {
        if let Some(flag) = self.cancel.as_ref() {
            flag.store(true, Ordering::Relaxed);
            self.status = "İndirme iptal ediliyor...".to_owned();
        }
    }

    fn complete_download(&mut self, result: Result<(), String>) {
        self.downloading = false;
        self.cancel = None;
        self.stage.clear();
        match result {
            Ok(()) => {
                self.percent = 100;
                self.status = "VeilX Dahili Model kuruldu ve kullanıma hazır.".to_owned();
            }
            Err(err) => {
                self.percent = 0;
                self.status = err;
            }
        }
    }
}

fn build_local_llm_manager_config(
    llm_dir: &Path,
    cfg: &veil_core::LocalLlmConfig,
    rt_handle: &tokio::runtime::Handle,
) -> LocalLlmManagerConfig {
    let binder: LlmChildJobBinder = Arc::new(|child| {
        JobGuard::for_child(child)
            .map(|g| Box::new(g) as Box<dyn Send + Sync>)
            .map_err(|e| e.to_string())
    });
    LocalLlmManagerConfig {
        llm_dir: llm_dir.to_path_buf(),
        custom_gguf_path: cfg.custom_gguf_path.clone(),
        idle_timeout: Duration::from_secs(cfg.idle_timeout_secs),
        gpu_layers: cfg.gpu_layers,
        job_binder: Some(binder),
        watchdog_runtime: Some(rt_handle.clone()),
    }
}

fn sync_local_llm_to_settings(
    win: &SettingsWindow,
    config: &AppConfig,
    llm_dir: &Path,
    mgr: &LocalLlmManager,
    ui_state: &LocalLlmUiState,
) {
    let custom_path = config.assistant.local_llm.custom_gguf_path.as_deref();
    let ready = is_local_llm_ready(llm_dir, custom_path);
    let custom_name = custom_path
        .and_then(|p| Path::new(p).file_name())
        .map(|n| middle_truncate_filename(&n.to_string_lossy(), 36))
        .unwrap_or_default();

    win.set_local_llm_ready(ready);
    win.set_local_llm_running(mgr.is_running());
    win.set_local_llm_unload_on_game(config.assistant.local_llm.unload_on_game);
    win.set_local_llm_idle_secs(
        i32::try_from(config.assistant.local_llm.idle_timeout_secs).unwrap_or(300),
    );
    win.set_local_llm_custom_gguf_name(SharedString::from(custom_name));
    win.set_local_llm_downloading(ui_state.downloading);
    win.set_local_llm_stage(SharedString::from(ui_state.stage.as_str()));
    win.set_local_llm_percent(i32::from(ui_state.percent));
    win.set_local_llm_downloaded_mb(i32::try_from(ui_state.downloaded_mb).unwrap_or(0));
    win.set_local_llm_total_mb(
        i32::try_from(if ui_state.total_mb > 0 {
            ui_state.total_mb
        } else {
            5_562
        })
        .unwrap_or(5_562),
    );
    win.set_local_llm_status(SharedString::from(ui_state.status.as_str()));
}

fn sync_voice_to_settings(win: &SettingsWindow, config: &AppConfig, vc: &VoiceController) {
    win.set_voice_enabled(config.voice.enabled);
    win.set_voice_hotkey_enabled(config.voice.voice_hotkey_enabled);
    win.set_voice_copilot_key_enabled(config.voice.copilot_key_enabled);
    win.set_voice_copilot_suppress_hook(config.voice.copilot_key_suppress_hook);
    let pack_status = vc.pack_status();
    let (pack_ready, missing_text) = match &pack_status {
        VoicePackStatus::Ready => (true, String::new()),
        VoicePackStatus::Missing(list) => (false, list.join(", ")),
        VoicePackStatus::Downloading { .. } => (false, String::new()),
    };
    let status_label = if !config.voice.enabled {
        "Kapalı (%0 CPU, mikrofon kapalı)".to_owned()
    } else if !pack_ready {
        "Model paketi eksik — Voice Pack indirin".to_owned()
    } else if vc.is_enroll_active() {
        "Ses profili kaydı sürüyor...".to_owned()
    } else if vc.is_syncing() {
        "Başlatılıyor...".to_owned()
    } else if vc.is_running() {
        "Dinleniyor ('Hey Veil')".to_owned()
    } else {
        "Başlatılamadı".to_owned()
    };
    win.set_voice_status_label(SharedString::from(status_label));
    win.set_voice_pack_ready(pack_ready);
    win.set_voice_pack_missing_text(SharedString::from(missing_text));
    win.set_voice_pack_downloading(vc.pack_downloading);
    win.set_voice_pack_download_file(SharedString::from(vc.pack_download_file.as_str()));
    win.set_voice_pack_download_progress(vc.pack_download_progress);
    win.set_voice_pack_message(SharedString::from(vc.pack_message.as_str()));
    win.set_voice_wakeword_threshold_pct((config.voice.wakeword_threshold * 100.0).round() as i32);
    win.set_voice_speaker_lock_enabled(config.voice.speaker_lock_enabled);
    win.set_voice_speaker_threshold_pct((config.voice.speaker_threshold * 100.0).round() as i32);
    win.set_voice_has_voiceprint(vc.has_voiceprint());
    win.set_voice_enroll_active(vc.is_enroll_active());
    win.set_voice_enroll_step(i32::try_from(vc.enroll_step()).unwrap_or(0));
    win.set_voice_enroll_recording(vc.is_enroll_recording());
    win.set_voice_enroll_prompt(SharedString::from(vc.current_enroll_prompt()));
    win.set_voice_enroll_status(SharedString::from(vc.enroll_status.as_str()));
    let resolved_stt = resolve_effective_stt_config(config);
    win.set_voice_stt_base_url(SharedString::from(config.voice.stt_base_url.as_str()));
    win.set_voice_stt_model(SharedString::from(config.voice.stt_model.as_str()));
    win.set_voice_stt_has_key(vc.has_stt_api_key());
    win.set_voice_stt_status(SharedString::from(vc.stt_status.as_str()));
    win.set_voice_stt_mode(config.voice.stt_mode.to_index());
    win.set_voice_stt_provider(config.voice.stt_provider.to_index());
    win.set_voice_stt_auto_available(resolved_stt.auto_share_available);
    win.set_voice_stt_using_shared(resolved_stt.using_shared_assistant_key);
    win.set_voice_stt_shared_provider_label(SharedString::from(
        resolved_stt.shared_provider_label.unwrap_or(""),
    ));
    let local_model = config.voice.local_whisper.model;
    let local_ready = vc.is_local_whisper_ready(local_model);
    win.set_voice_local_stt_ready(local_ready);
    win.set_voice_local_stt_model(local_model.to_index());
    win.set_voice_local_stt_idle_secs(
        i32::try_from(config.voice.local_whisper.idle_timeout_secs).unwrap_or(300),
    );
    win.set_voice_local_stt_downloading(vc.local_stt_downloading);
    win.set_voice_local_stt_stage(SharedString::from(vc.local_stt_stage.as_str()));
    win.set_voice_local_stt_percent(i32::from(vc.local_stt_percent));
    win.set_voice_local_stt_downloaded_mb(i32::try_from(vc.local_stt_downloaded_mb).unwrap_or(0));
    win.set_voice_local_stt_total_mb(
        i32::try_from(if vc.local_stt_total_mb > 0 {
            vc.local_stt_total_mb
        } else {
            local_model.approx_size_mb()
        })
        .unwrap_or(190),
    );
    win.set_voice_local_stt_status(SharedString::from(vc.local_stt_status.as_str()));
}

fn format_system_status_summary(
    metric: AssistantStatusMetric,
    stats: SystemStatsSnapshot,
    power: SystemPowerInfo,
) -> (String, String) {
    let battery_text = if power.has_battery {
        if power.charging {
            format!("Pil %{} (Şarj)", power.percent)
        } else {
            format!("Pil %{}", power.percent)
        }
    } else {
        "AC Güç".to_owned()
    };

    match metric {
        AssistantStatusMetric::Cpu => (
            format!("CPU %{}", stats.cpu_percent),
            format!("CPU %{}", stats.cpu_percent),
        ),
        AssistantStatusMetric::Ram => (
            format!("RAM %{}", stats.ram_percent),
            format!(
                "RAM %{} ({:.1}/{:.1} GB)",
                stats.ram_percent, stats.ram_used_gb, stats.ram_total_gb
            ),
        ),
        AssistantStatusMetric::Battery => (battery_text.clone(), battery_text),
        AssistantStatusMetric::All => (
            format!("CPU %{} · RAM %{}", stats.cpu_percent, stats.ram_percent),
            format!(
                "CPU %{} · RAM %{} ({:.1}/{:.1} GB) · {}",
                stats.cpu_percent,
                stats.ram_percent,
                stats.ram_used_gb,
                stats.ram_total_gb,
                battery_text
            ),
        ),
    }
}

/// Lazily constructed procedural album cover + ambient backdrop for `SettingsWindow` when no
/// live SMTC media is active. Dropped cleanly on `DropSettings` to retain 0 idle RAM/VRAM.
struct CachedSampleMedia {
    cover: slint::Image,
    ambient: Option<slint::Image>,
    left_ear: slint::Color,
    right_ear: slint::Color,
    accent_rgb: [u8; 3],
}

impl CachedSampleMedia {
    fn generate() -> Self {
        let sample = generate_sample_preview_media_art();
        let cover = sample.cover.into_slint_image();
        let (ambient, left_ear, right_ear) = match sample.ambient {
            Some(bd) => (
                Some(bd.texture.into_slint_image()),
                accent_rgba_to_slint_color(bd.left_ear_rgb, 1.0),
                accent_rgba_to_slint_color(bd.right_ear_rgb, 1.0),
            ),
            None => (
                None,
                slint::Color::from_argb_u8(255, 0, 0, 0),
                slint::Color::from_argb_u8(255, 0, 0, 0),
            ),
        };
        Self {
            cover,
            ambient,
            left_ear,
            right_ear,
            accent_rgb: sample.accent_rgb,
        }
    }
}

fn resolve_preview_album_rgb(
    app: Option<&IslandWindow>,
    live_album_rgb: [u8; 3],
    sample: Option<&CachedSampleMedia>,
) -> [u8; 3] {
    let has_live_cover = app.is_some_and(|ui| ui.get_has_media() && ui.get_has_media_cover());
    if has_live_cover {
        live_album_rgb
    } else if let Some(s) = sample {
        s.accent_rgb
    } else {
        live_album_rgb
    }
}

fn apply_media_preview_to_settings(
    win: &SettingsWindow,
    app: Option<&IslandWindow>,
    sample_cache: &mut Option<CachedSampleMedia>,
) {
    if let Some(ui) = app {
        win.set_preview_audio_volume(ui.get_audio_volume());
        win.set_preview_audio_muted(ui.get_audio_muted());

        if ui.get_has_media() {
            win.set_preview_media_title(ui.get_media_title());
            win.set_preview_media_artist(ui.get_media_artist());
            win.set_preview_media_playing(ui.get_media_playing());
            win.set_preview_media_progress(ui.get_media_progress());
            win.set_preview_media_elapsed_text(ui.get_media_elapsed_text());
            win.set_preview_media_remaining_text(ui.get_media_remaining_text());

            if ui.get_has_media_cover() {
                win.set_preview_media_cover(ui.get_media_cover());
                win.set_preview_has_media_cover(true);
                win.set_preview_media_ambient_art(ui.get_media_ambient_art());
                win.set_preview_has_media_ambient_art(ui.get_has_media_ambient_art());
                win.set_preview_media_ambient_left_ear(ui.get_media_ambient_left_ear());
                win.set_preview_media_ambient_right_ear(ui.get_media_ambient_right_ear());
                return;
            }
        }
    }

    let sample = sample_cache.get_or_insert_with(CachedSampleMedia::generate);
    if !app.is_some_and(|ui| ui.get_has_media()) {
        win.set_preview_media_title(SharedString::from("Midnight Horizon"));
        win.set_preview_media_artist(SharedString::from("VeilX Studio"));
        win.set_preview_media_playing(true);
        win.set_preview_media_progress(0.58);
        win.set_preview_media_elapsed_text(SharedString::from("1:42"));
        win.set_preview_media_remaining_text(SharedString::from("-1:14"));
    }
    win.set_preview_media_cover(sample.cover.clone());
    win.set_preview_has_media_cover(true);
    if let Some(ambient) = sample.ambient.as_ref() {
        win.set_preview_media_ambient_art(ambient.clone());
        win.set_preview_has_media_ambient_art(true);
    } else {
        win.set_preview_has_media_ambient_art(false);
    }
    win.set_preview_media_ambient_left_ear(sample.left_ear);
    win.set_preview_media_ambient_right_ear(sample.right_ear);
}

fn maybe_trigger_lazy_weather(
    config: &AppConfig,
    weather_rx: &watch::Receiver<Option<WeatherSnapshot>>,
    last_lazy_fetch: &mut Option<Instant>,
    event_tx: &mpsc::Sender<IslandEvent>,
    rt_handle: &tokio::runtime::Handle,
) {
    if !config.has_weather_widget() || config.appearance.idle_display.shows_weather() {
        return;
    }
    let missing_weather = weather_rx.borrow().is_none();
    let stale = last_lazy_fetch.is_none_or(|ts| ts.elapsed() >= Duration::from_secs(30 * 60));
    if missing_weather || stale {
        *last_lazy_fetch = Some(Instant::now());
        let city = config.appearance.weather_city.clone();
        let coords = config
            .appearance
            .weather_lat
            .zip(config.appearance.weather_lon);
        let ev_tx = event_tx.clone();
        rt_handle.spawn(async move {
            if let Ok(Some(snap)) =
                tokio::task::spawn_blocking(move || fetch_weather_once(&city, coords)).await
            {
                let _ = ev_tx.send(IslandEvent::WeatherUpdated(Some(snap))).await;
            }
        });
    }
}

fn apply_config_to_island(app: &IslandWindow, config: &AppConfig, album_rgb: [u8; 3]) {
    let is_liquid = config.appearance.surface.is_liquid();
    let palette = config.appearance.surface.palette();
    let (accent_rgb, accent_alpha) = resolve_accent_rgba(config, album_rgb);
    app.set_bg_opacity(config.appearance.bg_opacity);
    app.set_top_margin(f32::from(config.appearance.effective_top_margin_px()));
    app.set_corner_style(corner_style_to_index(config.appearance.corner_style));
    app.set_is_liquid(is_liquid);
    if is_liquid {
        app.set_surface_bg(slint::Color::from_argb_u8(0, 0, 0, 0));
        app.set_surface_card_bg(slint::Color::from_argb_u8(0x14, 0xFF, 0xFF, 0xFF));
        app.set_surface_border(slint::Color::from_argb_u8(0x22, 0xFF, 0xFF, 0xFF));
    } else {
        app.set_surface_bg(accent_rgba_to_slint_color(palette.bg_rgb, 1.0));
        app.set_surface_card_bg(accent_rgba_to_slint_color(palette.card_rgb, 1.0));
        app.set_surface_border(rgba_u8_to_slint_color(palette.border_rgba));
    }
    app.set_accent_mode(accent_mode_to_index(
        &config.appearance.effective_accent_mode(),
    ));
    app.set_accent_color(accent_rgba_to_slint_color(accent_rgb, accent_alpha));
    app.set_idle_display(idle_display_to_index(config.appearance.idle_display));
    app.set_eye_style(eye_style_to_index(config.appearance.eye_style));
    app.set_idle_font_family(SharedString::from(config.appearance.idle_font.font_family()));
    app.set_show_fps(config.game_strip_metrics.show_fps);
    app.set_show_cpu(config.game_strip_metrics.show_cpu);
    app.set_show_gpu(config.game_strip_metrics.show_gpu);
    app.set_show_ram(config.game_strip_metrics.show_ram);
    app.set_show_network(config.game_strip_metrics.show_network);
    app.set_show_clock(config.game_strip_metrics.show_clock);
    if !app.get_weather_available() {
        app.set_weather_city_text(SharedString::from(config.appearance.weather_city.as_str()));
    }
}

fn sync_liquid_backdrop(
    backdrop_cell: &Rc<RefCell<Option<LiquidBackdropWindow>>>,
    config: &AppConfig,
    slint_hwnd: isize,
    controller: &ExternalOverlayController,
    gpu_reset_cb: &Arc<dyn Fn(&'static str) + Send + Sync>,
) {
    let is_liquid = config.appearance.surface.is_liquid();
    if !is_liquid {
        // Completely tear down the D3D11/DirectComposition/DXGI engine, backdrop HWND, and
        // worker thread when switching away from `Liquid` so VRAM and RAM are returned to the OS.
        if let Some(backdrop) = backdrop_cell.borrow_mut().take() {
            drop(backdrop);
        }
        return;
    }

    if slint_hwnd == 0 {
        if let Some(backdrop) = backdrop_cell.borrow_mut().as_mut() {
            backdrop.sync(0, false, None);
        }
        return;
    }

    let mut slot = backdrop_cell.borrow_mut();
    if slot.is_none() {
        match LiquidBackdropWindow::new() {
            Ok(mut win) => {
                win.set_device_lost_callback(Arc::clone(gpu_reset_cb));
                *slot = Some(win);
            }
            Err(err) => {
                warn!(error = %err, "failed to create D3D11 DirectComposition liquid backdrop window");
                return;
            }
        }
    }

    if let Some(backdrop) = slot.as_mut() {
        backdrop.set_transparency(config.appearance.liquid_transparency);
        let geometry = controller.active_screen_rect_with_radius();
        let visible = geometry.is_some();
        backdrop.sync(slint_hwnd, visible, geometry);
    }
}

fn apply_weather_to_island(app: &IslandWindow, weather: Option<&WeatherSnapshot>) {
    match weather {
        Some(snap) => {
            app.set_weather_available(true);
            app.set_weather_temp_text(SharedString::from(format!("{}°", snap.temp_c)));
            app.set_weather_kind(weather_kind_to_index(snap.kind));
            app.set_weather_city_text(SharedString::from(snap.city.as_str()));
            app.set_weather_condition_text(SharedString::from(snap.kind.label_tr()));
            let hl = match (snap.high_c, snap.low_c) {
                (Some(hi), Some(lo)) => format!("Y: {hi}°  D: {lo}°"),
                _ => String::new(),
            };
            app.set_weather_high_low_text(SharedString::from(hl));
        }
        None => {
            app.set_weather_available(false);
            app.set_weather_temp_text(SharedString::from("--°"));
            app.set_weather_kind(weather_kind_to_index(WeatherKind::Cloudy));
            app.set_weather_condition_text(SharedString::from("Bekleniyor"));
            app.set_weather_high_low_text(SharedString::from(""));
        }
    }
}

fn sync_config_to_settings_window(
    win: &SettingsWindow,
    config: &AppConfig,
    active_hotkey: Option<&str>,
    monitors: &[MonitorInfo],
    album_rgb: [u8; 3],
    custom_hex: &str,
    sync_hsv_sliders: bool,
) {
    let palette = config.appearance.surface.palette();
    let (preview_accent_rgb, preview_accent_alpha) = resolve_accent_rgba(config, album_rgb);
    win.set_surface_bg(accent_rgba_to_slint_color(palette.bg_rgb, 1.0));
    win.set_surface_card_bg(accent_rgba_to_slint_color(palette.card_rgb, 1.0));
    win.set_surface_border(rgba_u8_to_slint_color(palette.border_rgba));
    win.set_preview_accent_color(accent_rgba_to_slint_color(
        preview_accent_rgb,
        preview_accent_alpha,
    ));
    win.set_surface_theme(surface_theme_to_index(config.appearance.surface));
    win.set_liquid_transparency(i32::from(config.appearance.liquid_transparency));
    win.set_app_version(SharedString::from(concat!("v", env!("CARGO_PKG_VERSION"))));

    win.set_autostart(config.autostart);
    win.set_hide_fullscreen(config.hide_in_fullscreen);

    let monitor_opts = build_monitor_options(&config.monitor_preference, monitors);
    let selected_detail = monitor_opts
        .iter()
        .find(|o| o.selected)
        .map(|o| o.detail.clone())
        .unwrap_or_default();
    win.set_selected_monitor_detail(selected_detail);
    win.set_monitor_options(ModelRc::from(Rc::new(VecModel::from(monitor_opts))));

    let preferred_norm = HotkeySpec::parse(&config.mic_mute_hotkey)
        .map(|spec| spec.label())
        .unwrap_or_else(|_| config.mic_mute_hotkey.trim().to_owned());
    win.set_selected_mic_hotkey(SharedString::from(preferred_norm.as_str()));
    match active_hotkey {
        Some(active) if !active.trim().is_empty() => {
            win.set_active_mic_hotkey_label(SharedString::from(active));
            win.set_mic_hotkey_warning(!active.eq_ignore_ascii_case(&preferred_norm));
        }
        _ => {
            win.set_active_mic_hotkey_label(SharedString::from("Atanamadı"));
            win.set_mic_hotkey_warning(true);
        }
    }

    win.set_idle_display(idle_display_to_index(config.appearance.idle_display));
    win.set_eye_style(eye_style_to_index(config.appearance.eye_style));
    win.set_idle_font(idle_font_to_index(config.appearance.idle_font));
    win.set_weather_location_label(SharedString::from(format_weather_location_label(config)));

    win.set_top_margin_px(i32::from(config.appearance.top_margin_px));
    win.set_corner_style(corner_style_to_index(config.appearance.corner_style));
    win.set_accent_mode(accent_mode_to_index(
        &config.appearance.effective_accent_mode(),
    ));

    let (effective_hex, effective_alpha) = match &config.appearance.accent_mode {
        AccentMode::Custom { hex, alpha } => (hex.as_str(), *alpha),
        _ => (custom_hex, DEFAULT_ACCENT_ALPHA),
    };
    win.set_custom_accent_hex(SharedString::from(effective_hex));
    if let Some(rgb) = parse_hex_rgb(effective_hex) {
        win.set_custom_accent_preview(accent_rgba_to_slint_color(rgb, effective_alpha));
        if sync_hsv_sliders {
            let (h, s, v) = rgb_to_hsv(rgb);
            win.set_custom_hue(h.round().clamp(0.0, 360.0) as i32);
            win.set_custom_sat((s * 100.0).round().clamp(0.0, 100.0) as i32);
            win.set_custom_val((v * 100.0).round().clamp(15.0, 100.0) as i32);
            win.set_custom_alpha_percent((effective_alpha * 100.0).round().clamp(35.0, 100.0) as i32);
        }
    }

    win.set_game_strip_enabled(config.game_strip_in_fullscreen);
    win.set_show_fps(config.game_strip_metrics.show_fps);
    win.set_show_cpu(config.game_strip_metrics.show_cpu);
    win.set_show_gpu(config.game_strip_metrics.show_gpu);
    win.set_show_ram(config.game_strip_metrics.show_ram);
    win.set_show_network(config.game_strip_metrics.show_network);
    win.set_show_clock(config.game_strip_metrics.show_clock);

    let games: Vec<SharedString> = config
        .game_processes
        .iter()
        .map(|exe| SharedString::from(exe.as_str()))
        .collect();
    win.set_game_processes(ModelRc::from(Rc::new(VecModel::from(games))));
}

/// Lazily creates or focuses the external frameless `SettingsWindow`.
#[allow(clippy::too_many_arguments)]
fn open_or_focus_settings_window(
    settings_cell: &Rc<RefCell<Option<SettingsWindow>>>,
    config: &AppConfig,
    active_hotkey: Option<&str>,
    monitors: &[MonitorInfo],
    album_rgb: [u8; 3],
    custom_hex: &str,
    target_monitor: Option<MonitorInfo>,
    ui_msg_tx: mpsc::UnboundedSender<TrayUiMessage>,
) {
    if let Some(existing) = settings_cell.borrow().as_ref() {
        sync_config_to_settings_window(
            existing,
            config,
            active_hotkey,
            monitors,
            album_rgb,
            custom_hex,
            false,
        );
        let _ = existing.show();
        let _ = existing.window().with_winit_window(|winit_win| {
            winit_win.focus_window();
        });
        return;
    }

    let win = match SettingsWindow::new() {
        Ok(w) => w,
        Err(err) => {
            warn!(error = %err, "failed to create external SettingsWindow");
            return;
        }
    };

    sync_config_to_settings_window(
        &win,
        config,
        active_hotkey,
        monitors,
        album_rgb,
        custom_hex,
        true,
    );

    // Both the titlebar `×` button and OS close (`Alt+F4`) hide and fully drop `SettingsWindow`
    // without closing the main event loop.
    {
        let tx = ui_msg_tx.clone();
        win.on_close_requested(move || {
            let _ = tx.send(TrayUiMessage::CloseSettings);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.window().on_close_requested(move || {
            let _ = tx.send(TrayUiMessage::CloseSettings);
            slint::CloseRequestResponse::HideWindow
        });
    }

    // Wire Settings controls into the STA message channel.
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_autostart(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleAutostart);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_hide_fullscreen(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleHideFullscreen);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_select_monitor(move |id| {
            let _ = tx.send(TrayUiMessage::SettingsSelectMonitor(id.to_string()));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_select_mic_hotkey(move |preset| {
            let _ = tx.send(TrayUiMessage::SettingsSelectMicHotkey(preset.to_string()));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_idle_display(move |idx| {
            let _ = tx.send(TrayUiMessage::SettingsSetIdleDisplay(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_eye_style(move |idx| {
            let _ = tx.send(TrayUiMessage::SettingsSetEyeStyle(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_idle_font(move |idx| {
            let _ = tx.send(TrayUiMessage::SettingsSetIdleFont(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_search_weather_locations(move |query| {
            let _ = tx.send(TrayUiMessage::SettingsSearchWeatherLocations(
                query.to_string(),
            ));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_select_weather_location(move |idx| {
            let _ = tx.send(TrayUiMessage::SettingsSelectWeatherLocation(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_top_margin_px(move |px| {
            let _ = tx.send(TrayUiMessage::SettingsSetTopMarginPx(px));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_corner_style(move |idx| {
            let _ = tx.send(TrayUiMessage::SettingsSetCornerStyle(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_surface_changed(move |idx| {
            let _ = tx.send(TrayUiMessage::SettingsSetSurface(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_liquid_transparency_changed(move |pct| {
            let _ = tx.send(TrayUiMessage::SettingsSetLiquidTransparency(pct));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_accent_mode(move |idx| {
            let _ = tx.send(TrayUiMessage::SettingsSetAccentMode(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_custom_accent_hsv(move |h, s, v, alpha_pct| {
            let _ = tx.send(TrayUiMessage::SettingsSetCustomAccentHsv {
                h,
                s,
                v,
                alpha_pct,
            });
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_game_strip(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleGameStrip);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_metric_fps(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleMetric(
                GameStripMetricKind::Fps,
            ));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_metric_cpu(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleMetric(
                GameStripMetricKind::Cpu,
            ));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_metric_gpu(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleMetric(
                GameStripMetricKind::Gpu,
            ));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_metric_ram(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleMetric(
                GameStripMetricKind::Ram,
            ));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_metric_network(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleMetric(
                GameStripMetricKind::Network,
            ));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_toggle_metric_clock(move || {
            let _ = tx.send(TrayUiMessage::SettingsToggleMetric(
                GameStripMetricKind::Clock,
            ));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_add_game_process(move |exe| {
            let _ = tx.send(TrayUiMessage::SettingsAddGameProcess(exe.to_string()));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_remove_game_process(move |exe| {
            let _ = tx.send(TrayUiMessage::SettingsRemoveGameProcess(exe.to_string()));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_category_changed(move |cat| {
            let _ = tx.send(TrayUiMessage::SettingsCategoryChanged(cat));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_widget_slot(move |slot, kind_idx| {
            if let Ok(slot_idx) = usize::try_from(slot) {
                let _ = tx.send(TrayUiMessage::SettingsSetWidgetSlot {
                    slot: slot_idx,
                    kind_idx,
                });
            }
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_world_clock_preset(move |slot, preset_idx| {
            if let (Ok(slot_idx), Ok(idx)) = (usize::try_from(slot), usize::try_from(preset_idx)) {
                let _ = tx.send(TrayUiMessage::SettingsSetWorldClockPreset {
                    slot: slot_idx,
                    preset_idx: idx,
                });
            }
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_set_widget_timer_default(move |slot, secs| {
            if let (Ok(slot_idx), Ok(sec_u32)) = (usize::try_from(slot), u32::try_from(secs)) {
                let _ = tx.send(TrayUiMessage::SettingsSetWidgetTimerDefault {
                    slot: slot_idx,
                    secs: sec_u32,
                });
            }
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_pick_widget_photo(move |slot| {
            if let Ok(slot_idx) = usize::try_from(slot) {
                let _ = tx.send(TrayUiMessage::PickWidgetPhoto(slot_idx));
            }
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_clear_widget_photo(move |slot| {
            if let Ok(slot_idx) = usize::try_from(slot) {
                let _ = tx.send(TrayUiMessage::ClearWidgetPhoto(slot_idx));
            }
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_check_for_updates(move || {
            let _ = tx.send(TrayUiMessage::CheckForUpdates);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_install_update(move || {
            let _ = tx.send(TrayUiMessage::InstallLatestUpdate);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_open_release_page(move || {
            let _ = tx.send(TrayUiMessage::OpenReleasePage);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_toggle_enabled(move || {
            let _ = tx.send(TrayUiMessage::AssistantToggleEnabled);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_mode_changed(move |kind| {
            let _ = tx.send(TrayUiMessage::AssistantModeChanged(kind));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_preset_changed(move |preset| {
            let _ = tx.send(TrayUiMessage::AssistantPresetChanged(preset));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_scan_models(move |base_url, api_key| {
            let _ = tx.send(TrayUiMessage::AssistantScanModels {
                base_url: base_url.to_string(),
                api_key: api_key.to_string(),
            });
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_api_key_committed(move |base_url, api_key| {
            let _ = tx.send(TrayUiMessage::AssistantScanModels {
                base_url: base_url.to_string(),
                api_key: api_key.to_string(),
            });
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_model_filter_changed(move |query| {
            let _ = tx.send(TrayUiMessage::AssistantModelFilterChanged(query.to_string()));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_save(move |base_url, model, api_key| {
            let _ = tx.send(TrayUiMessage::AssistantSaveConfig {
                base_url: base_url.to_string(),
                model: model.to_string(),
                api_key: api_key.to_string(),
            });
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_clear_api_key(move || {
            let _ = tx.send(TrayUiMessage::AssistantClearApiKey);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_test(move |base_url, model, api_key| {
            let _ = tx.send(TrayUiMessage::AssistantTestConfig {
                base_url: base_url.to_string(),
                model: model.to_string(),
                api_key: api_key.to_string(),
            });
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_assistant_save_and_test(move |base_url, model, api_key| {
            let _ = tx.send(TrayUiMessage::AssistantSaveAndTest {
                base_url: base_url.to_string(),
                model: model.to_string(),
                api_key: api_key.to_string(),
            });
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_local_llm_download(move || {
            let _ = tx.send(TrayUiMessage::LocalLlmDownload);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_local_llm_cancel(move || {
            let _ = tx.send(TrayUiMessage::LocalLlmDownloadCancel);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_local_llm_pick_gguf(move || {
            let _ = tx.send(TrayUiMessage::LocalLlmPickGguf);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_local_llm_toggle_unload_on_game(move || {
            let _ = tx.send(TrayUiMessage::LocalLlmToggleUnloadOnGame);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_local_llm_idle_timeout_changed(move |secs| {
            let _ = tx.send(TrayUiMessage::LocalLlmIdleTimeoutChanged(secs));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_local_llm_remove(move || {
            let _ = tx.send(TrayUiMessage::LocalLlmRemove);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_toggle_enabled(move || {
            let _ = tx.send(TrayUiMessage::VoiceToggleEnabled);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_toggle_hotkey(move || {
            let _ = tx.send(TrayUiMessage::VoiceToggleHotkey);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_toggle_copilot_key(move || {
            let _ = tx.send(TrayUiMessage::VoiceToggleCopilotKey);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_toggle_copilot_suppress_hook(move || {
            let _ = tx.send(TrayUiMessage::VoiceToggleCopilotSuppressHook);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_download_pack(move || {
            let _ = tx.send(TrayUiMessage::VoiceDownloadPack);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_set_wakeword_threshold(move |pct| {
            let _ = tx.send(TrayUiMessage::VoiceSetWakewordThreshold(pct));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_toggle_speaker_lock(move || {
            let _ = tx.send(TrayUiMessage::VoiceToggleSpeakerLock);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_set_speaker_threshold(move |pct| {
            let _ = tx.send(TrayUiMessage::VoiceSetSpeakerThreshold(pct));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_enroll_start(move || {
            let _ = tx.send(TrayUiMessage::VoiceEnrollStart);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_enroll_toggle_record(move || {
            let _ = tx.send(TrayUiMessage::VoiceEnrollToggleRecord);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_enroll_cancel(move || {
            let _ = tx.send(TrayUiMessage::VoiceEnrollCancel);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_delete_voiceprint(move || {
            let _ = tx.send(TrayUiMessage::VoiceDeleteVoiceprint);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_stt_mode_changed(move |idx| {
            let _ = tx.send(TrayUiMessage::VoiceSttModeChanged(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_stt_provider_changed(move |idx| {
            let _ = tx.send(TrayUiMessage::VoiceSttProviderChanged(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_local_stt_download(move || {
            let _ = tx.send(TrayUiMessage::VoiceLocalSttDownload);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_local_stt_cancel(move || {
            let _ = tx.send(TrayUiMessage::VoiceLocalSttDownloadCancel);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_local_stt_model_changed(move |idx| {
            let _ = tx.send(TrayUiMessage::VoiceLocalSttModelChanged(idx));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_local_stt_idle_timeout_changed(move |secs| {
            let _ = tx.send(TrayUiMessage::VoiceLocalSttIdleTimeoutChanged(secs));
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_local_stt_remove(move || {
            let _ = tx.send(TrayUiMessage::VoiceLocalSttRemove);
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_stt_save(move |base_url, model, api_key| {
            let _ = tx.send(TrayUiMessage::VoiceSttSave {
                base_url: base_url.to_string(),
                model: model.to_string(),
                api_key: api_key.to_string(),
            });
        });
    }
    {
        let tx = ui_msg_tx.clone();
        win.on_voice_stt_clear_key(move || {
            let _ = tx.send(TrayUiMessage::VoiceSttClearKey);
        });
    }
    {
        let tx = ui_msg_tx;
        win.on_open_config(move || {
            let _ = tx.send(TrayUiMessage::SettingsOpenConfig);
        });
    }

    if let Err(err) = win.show() {
        warn!(error = %err, "failed to show external SettingsWindow");
        return;
    }

    let weak_center = win.as_weak();
    *settings_cell.borrow_mut() = Some(win);

    let _ = slint::spawn_local(async move {
        let Some(w) = weak_center.upgrade() else {
            return;
        };
        if let Ok(winit_win) = w.window().winit_window().await {
            if let Ok(handle) = winit_win.window_handle() {
                if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                    let hwnd = win32.hwnd.get();
                    apply_rounded_window_corners(hwnd);
                    attach_frameless_drag_subclass(hwnd, 38.0, 44.0);
                    if let Some(monitor) = target_monitor {
                        center_window_on_monitor(hwnd, &monitor);
                    }
                }
            }
            winit_win.focus_window();
        }
    });
}

/// Hides the external `SettingsWindow` immediately and schedules dropping `Option<SettingsWindow>`
/// via `slint::invoke_from_event_loop` so its Skia GPU surface and backing memory are completely
/// freed on the next event-loop turn without re-entrant borrows.
fn close_and_schedule_drop_settings_window(
    settings_cell: &Rc<RefCell<Option<SettingsWindow>>>,
    generation: u64,
    ui_msg_tx: mpsc::UnboundedSender<TrayUiMessage>,
) {
    if let Some(win) = settings_cell.borrow().as_ref() {
        let _ = win.hide();
    }
    let _ = slint::invoke_from_event_loop(move || {
        let _ = ui_msg_tx.send(TrayUiMessage::DropSettings(generation));
    });
}

/// Active state for the lazily opened floating `PhoneShareWindow` and its LAN HTTP server.
struct PhoneShareState {
    window: PhoneShareWindow,
    server: Option<LanShareServer>,
    generation: u64,
}

fn sync_surface_to_phone_share_window(win: &PhoneShareWindow, cfg: &AppConfig) {
    let palette = cfg.appearance.surface.palette();
    let [bg_r, bg_g, bg_b] = palette.bg_rgb;
    let [card_r, card_g, card_b] = palette.card_rgb;
    win.set_surface_bg(rgba_u8_to_slint_color([bg_r, bg_g, bg_b, 0xFF]));
    win.set_surface_card_bg(rgba_u8_to_slint_color([card_r, card_g, card_b, 0xFF]));
    win.set_surface_border(rgba_u8_to_slint_color(palette.border_rgba));
}

fn format_phone_share_summary(items: &[ShelfItem]) -> Vec<SharedString> {
    if items.len() <= 3 {
        items
            .iter()
            .map(|item| {
                SharedString::from(format!("• {}", middle_truncate_filename(&item.file_name, 26)))
            })
            .collect()
    } else {
        let mut lines: Vec<SharedString> = items
            .iter()
            .take(2)
            .map(|item| {
                SharedString::from(format!("• {}", middle_truncate_filename(&item.file_name, 26)))
            })
            .collect();
        lines.push(SharedString::from(format!(
            "+{} dosya daha",
            items.len() - 2
        )));
        lines
    }
}

fn sync_files_to_phone_share_window(win: &PhoneShareWindow, items: &[ShelfItem]) {
    let lines = format_phone_share_summary(items);
    win.set_file_preview_lines(ModelRc::from(Rc::new(VecModel::from(lines))));
}

fn open_phone_share_window(
    share_cell: &Rc<RefCell<Option<PhoneShareState>>>,
    app_weak: &Weak<IslandWindow>,
    config: &AppConfig,
    items: &[ShelfItem],
    target_monitor: Option<MonitorInfo>,
    generation: u64,
    ui_msg_tx: mpsc::UnboundedSender<TrayUiMessage>,
) {
    let win = match PhoneShareWindow::new() {
        Ok(w) => w,
        Err(err) => {
            warn!(error = %err, "failed to create external PhoneShareWindow");
            return;
        }
    };

    sync_surface_to_phone_share_window(&win, config);
    sync_files_to_phone_share_window(&win, items);

    let paths = items.iter().map(|item| item.path.clone()).collect();
    let server = match LanShareServer::start(paths) {
        Ok(srv) => {
            let url = srv.url();
            let host_port = srv.host_port();
            win.set_address_label(SharedString::from(host_port.as_str()));
            if let Some(decoded) = render_qr_rgba(&url) {
                let buf = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    &decoded.bytes,
                    decoded.width,
                    decoded.height,
                );
                win.set_qr_image(slint::Image::from_rgba8(buf));
                win.set_has_qr(true);
                win.set_error_message(SharedString::default());
            } else {
                win.set_has_qr(false);
                win.set_error_message(SharedString::from("QR kodu oluşturulamadı."));
            }
            Some(srv)
        }
        Err(err) => {
            warn!(error = %err, "failed to start Shelf LAN share server");
            win.set_has_qr(false);
            win.set_address_label(SharedString::default());
            win.set_error_message(SharedString::from(err.to_string()));
            None
        }
    };

    {
        let tx = ui_msg_tx.clone();
        win.on_close_requested(move || {
            let _ = tx.send(TrayUiMessage::ClosePhoneShare);
        });
    }
    {
        let tx = ui_msg_tx;
        win.window().on_close_requested(move || {
            let _ = tx.send(TrayUiMessage::ClosePhoneShare);
            slint::CloseRequestResponse::HideWindow
        });
    }

    if let Err(err) = win.show() {
        warn!(error = %err, "failed to show external PhoneShareWindow");
        return;
    }

    if let Some(ui) = app_weak.upgrade() {
        ui.set_phone_share_active(true);
    }

    let weak_popover = win.as_weak();
    let effective_top_margin = u32::from(config.appearance.effective_top_margin_px());
    *share_cell.borrow_mut() = Some(PhoneShareState {
        window: win,
        server,
        generation,
    });

    let _ = slint::spawn_local(async move {
        let Some(w) = weak_popover.upgrade() else {
            return;
        };
        if let Ok(winit_win) = w.window().winit_window().await {
            if let Ok(handle) = winit_win.window_handle() {
                if let RawWindowHandle::Win32(win32) = handle.as_raw() {
                    let hwnd = win32.hwnd.get();
                    if let Some(monitor) = target_monitor {
                        let dpi_scale = if monitor.dpi_scale.is_finite() && monitor.dpi_scale > 0.0
                        {
                            monitor.dpi_scale.clamp(0.5, 4.0)
                        } else {
                            1.0
                        };
                        let outer = winit_win.outer_size();
                        let pop_w = if outer.width > 0 {
                            i32::try_from(outer.width).unwrap_or(248)
                        } else {
                            (248.0 * dpi_scale).round() as i32
                        };
                        let pop_h = if outer.height > 0 {
                            i32::try_from(outer.height).unwrap_or(356)
                        } else {
                            (356.0 * dpi_scale).round() as i32
                        };
                        let island_rect = compute_monitor_canvas_rect(
                            &monitor,
                            LogicalSize::new(440, 195),
                            effective_top_margin,
                        );
                        let (x, y) =
                            compute_floating_popover_origin(&monitor, island_rect, pop_w, pop_h, 10);
                        configure_floating_popover(hwnd, x, y);
                    } else {
                        apply_rounded_window_corners(hwnd);
                    }
                    attach_frameless_drag_subclass(hwnd, 36.0, 36.0);
                }
            }
        }
    });
}

fn close_and_schedule_drop_phone_share(
    share_cell: &Rc<RefCell<Option<PhoneShareState>>>,
    app_weak: &Weak<IslandWindow>,
    generation: u64,
    ui_msg_tx: mpsc::UnboundedSender<TrayUiMessage>,
) {
    if let Some(state) = share_cell.borrow_mut().as_mut() {
        if let Some(mut server) = state.server.take() {
            server.stop();
        }
        let _ = state.window.hide();
    }
    if let Some(ui) = app_weak.upgrade() {
        ui.set_phone_share_active(false);
    }
    let _ = slint::invoke_from_event_loop(move || {
        let _ = ui_msg_tx.send(TrayUiMessage::DropPhoneShare(generation));
    });
}

fn apply_state_to_ui(
    app: &IslandWindow,
    overlay_controller: &ExternalOverlayController,
    island_hwnd: &AtomicIsize,
    state: &IslandState,
) {
    if !matches!(state, IslandState::Expanded(ActiveTab::Timer)) && app.get_timer_editing() {
        app.set_timer_editing(false);
        set_window_keyboard_focusable(island_hwnd.load(Ordering::Acquire), false);
    }
    if !matches!(state, IslandState::Expanded(ActiveTab::Widgets)) && app.get_todo_adding() {
        app.set_todo_adding(false);
        app.set_todo_draft(SharedString::from(""));
        set_window_keyboard_focusable(island_hwnd.load(Ordering::Acquire), false);
    }
    if !matches!(state, IslandState::Expanded(ActiveTab::QuickLinks))
        && app.get_quick_link_adding()
    {
        app.set_quick_link_adding(false);
        set_window_keyboard_focusable(island_hwnd.load(Ordering::Acquire), false);
    }
    if !matches!(state, IslandState::Expanded(ActiveTab::Assistant)) && app.get_assistant_editing() {
        app.set_assistant_editing(false);
        set_window_keyboard_focusable(island_hwnd.load(Ordering::Acquire), false);
    } else if matches!(state, IslandState::Expanded(ActiveTab::Assistant))
        && !app.get_assistant_editing()
    {
        app.set_assistant_editing(true);
        set_window_keyboard_focusable(island_hwnd.load(Ordering::Acquire), true);
    }
    if matches!(state, IslandState::Collapsed) {
        // Guarantee non-activating style and live clock text whenever returning to Collapsed
        // (prevents focus-out / transparent-click state lockup in Liquid & standard themes).
        set_window_keyboard_focusable(island_hwnd.load(Ordering::Acquire), false);
        if app.get_idle_clock_text().is_empty() {
            apply_clock_snapshot_to_island(app);
        }
    }
    match state {
        IslandState::Hidden => {}
        IslandState::Collapsed => app.set_view_mode(0),
        IslandState::Pill(kind) => {
            let kind_idx = match kind {
                PillKind::Mic => 1,
                PillKind::Timer => 2,
                PillKind::Voice => 3,
                PillKind::AssistantAnswer => 4,
                _ => 0,
            };
            app.set_pill_kind(kind_idx);
            app.set_view_mode(1);
        }
        IslandState::DropZone => app.set_view_mode(2),
        IslandState::Expanded(tab) => {
            app.set_active_tab(tab_to_index(*tab));
            app.set_view_mode(3);
        }
        IslandState::GameStrip => app.set_view_mode(4),
    }

    overlay_controller.apply_state(state);
}

fn extract_host_port(url: &str) -> String {
    let trimmed = url.trim();
    let without_scheme = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    without_scheme
        .split(['/', '?'])
        .next()
        .unwrap_or("")
        .to_owned()
}

fn apply_timer_state_to_ui(ui: &IslandWindow, island_hwnd: &AtomicIsize, timer: &TimerState) {
    let finished = timer.phase == TimerPhase::Finished;
    let running = timer.phase == TimerPhase::Running;
    let paused = timer.phase == TimerPhase::Paused;
    let display_secs = if timer.phase == TimerPhase::Idle {
        if timer.total_secs > 0 {
            timer.total_secs
        } else {
            u32::try_from(ui.get_timer_selected_secs()).unwrap_or(1500)
        }
    } else {
        timer.remaining_secs
    };
    ui.set_timer_display_text(SharedString::from(format_mm_ss(display_secs)));
    ui.set_timer_progress(timer.progress_ratio());
    ui.set_timer_running(running);
    ui.set_timer_paused(paused);
    ui.set_timer_finished(finished);
    if (running || paused || finished) && ui.get_timer_editing() {
        ui.set_timer_editing(false);
        set_window_keyboard_focusable(island_hwnd.load(Ordering::Acquire), false);
    }
    if timer.total_secs > 0 {
        if let Ok(secs_i32) = i32::try_from(timer.total_secs.min(MAX_TIMER_SECS)) {
            ui.set_timer_selected_secs(secs_i32);
        }
    }
}

fn apply_hardware_stats_to_ui(app: &IslandWindow, stats: &HardwareStats) {
    app.set_stats_has_fps(stats.fps.is_some());
    app.set_stats_fps_text(SharedString::from(
        stats.fps.map(|fps| fps.to_string()).unwrap_or_default(),
    ));
    app.set_stats_cpu_text(SharedString::from(format!("{}%", stats.cpu_percent)));
    app.set_stats_has_cpu_temp(stats.cpu_temp_c.is_some());
    app.set_stats_cpu_temp_text(SharedString::from(
        stats
            .cpu_temp_c
            .map(|temp| format!("{temp}°"))
            .unwrap_or_default(),
    ));
    app.set_stats_has_gpu(stats.gpu_percent.is_some() || stats.gpu_temp_c.is_some());
    app.set_stats_gpu_text(SharedString::from(
        stats
            .gpu_percent
            .map(|pct| format!("{pct}%"))
            .unwrap_or_default(),
    ));
    app.set_stats_gpu_temp_text(SharedString::from(
        stats
            .gpu_temp_c
            .map(|temp| format!("{temp}°"))
            .unwrap_or_default(),
    ));
    app.set_stats_gpu_hot(stats.gpu_temp_c.is_some_and(|temp| temp >= 85));
    app.set_stats_ram_text(SharedString::from(format!("{}%", stats.ram_percent)));
    app.set_stats_net_text(SharedString::from(format!("{:.1} Mbps", stats.net_down_mbps)));
    app.set_stats_clock_text(SharedString::from(stats.clock_hhmm.as_str()));
}

thread_local! {
    static SHELF_THUMB_CACHE: RefCell<ShelfThumbCache> = RefCell::new(ShelfThumbCache::new());
    static LAUNCHER_ICON_CACHE: RefCell<HashMap<String, Option<slint::Image>>> =
        RefCell::new(HashMap::new());
}

fn insert_launcher_icons_rgba(icons: NamedRgbaEntries) {
    LAUNCHER_ICON_CACHE.with(|cache_cell| {
        let mut cache = cache_cell.borrow_mut();
        for (path, rgba_opt) in icons {
            let img = rgba_opt.map(|(w, h, rgba)| {
                let buf =
                    slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(&rgba, w, h);
                slint::Image::from_rgba8(buf)
            });
            cache.insert(path, img);
        }
    });
}

/// Updates the Launcher slot model strictly from in-memory cached icons (0ms UI-thread I/O)
/// and returns any uncached application paths to extract on a background worker thread.
fn update_launcher_slots_model(app: &IslandWindow, slots: &[Option<LauncherApp>]) -> Vec<String> {
    let active_paths: HashSet<&str> = slots
        .iter()
        .filter_map(Option::as_ref)
        .map(|entry| entry.path.as_str())
        .collect();

    let mut missing_paths: Vec<String> = Vec::new();
    let mapped: Vec<LauncherSlotData> = LAUNCHER_ICON_CACHE.with(|cache_cell| {
        let mut cache = cache_cell.borrow_mut();
        cache.retain(|path, _| active_paths.contains(path.as_str()));

        (0..LAUNCHER_SLOT_COUNT)
            .map(|idx| {
                let slot_idx = i32::try_from(idx).unwrap_or(0);
                match slots.get(idx).and_then(Option::as_ref) {
                    Some(entry) => {
                        let icon_opt = match cache.get(&entry.path) {
                            Some(cached) => cached.clone(),
                            None => {
                                if !missing_paths.iter().any(|p| p == &entry.path) {
                                    missing_paths.push(entry.path.clone());
                                }
                                None
                            }
                        };
                        let initial = entry
                            .name
                            .chars()
                            .next()
                            .map(|ch| ch.to_uppercase().to_string())
                            .unwrap_or_else(|| "A".to_owned());
                        let has_icon = icon_opt.is_some();
                        LauncherSlotData {
                            index: slot_idx,
                            has_app: true,
                            name: SharedString::from(entry.name.as_str()),
                            initial: SharedString::from(initial),
                            icon: icon_opt.unwrap_or_default(),
                            has_icon,
                        }
                    }
                    None => LauncherSlotData {
                        index: slot_idx,
                        has_app: false,
                        name: SharedString::default(),
                        initial: SharedString::default(),
                        icon: slint::Image::default(),
                        has_icon: false,
                    },
                }
            })
            .collect()
    });

    app.set_launcher_slots(ModelRc::from(Rc::new(VecModel::from(mapped))));
    missing_paths
}

fn screenshots_output_dir() -> PathBuf {
    if let Some(user_dirs) = directories::UserDirs::new() {
        if let Some(pics) = user_dirs.picture_dir() {
            return pics.join("Screenshots");
        }
        return user_dirs.home_dir().join("Pictures").join("Screenshots");
    }
    PathBuf::from("Screenshots")
}

fn capture_and_save_screenshot() {
    let (width, height, bgra) = match capture_fullscreen_bgra() {
        Ok(frame) => frame,
        Err(err) => {
            warn!(error = %err, "failed to capture primary display screenshot");
            return;
        }
    };

    if let Err(err) = set_clipboard_dib_bgra(width, height, &bgra) {
        warn!(error = %err, "failed to copy captured screenshot to Windows clipboard");
    }

    let mut rgba = bgra;
    for px in rgba.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }

    let Some(img) = image::RgbaImage::from_raw(width, height, rgba) else {
        warn!(width, height, "screenshot RGBA buffer dimensions mismatch");
        return;
    };

    let dir = screenshots_output_dir();
    if let Err(err) = std::fs::create_dir_all(&dir) {
        warn!(path = %dir.display(), error = %err, "failed to create Screenshots directory");
        return;
    }

    let file_name = format!("VeilX_{}.png", Local::now().format("%Y%m%d_%H%M%S"));
    let out_path = dir.join(file_name);
    if let Err(err) = img.save(&out_path) {
        warn!(path = %out_path.display(), error = %err, "failed to save screenshot PNG");
    } else {
        info!(path = %out_path.display(), width, height, "saved fullscreen screenshot and copied to clipboard");
    }
}

const fn shelf_file_kind_index(kind: ShelfFileKind) -> i32 {
    match kind {
        ShelfFileKind::Image => 0,
        ShelfFileKind::Video => 1,
        ShelfFileKind::Audio => 2,
        ShelfFileKind::Pdf => 3,
        ShelfFileKind::Archive => 4,
        ShelfFileKind::Document => 5,
        ShelfFileKind::Code => 6,
        ShelfFileKind::Other => 7,
        ShelfFileKind::Folder => 8,
    }
}

/// Updates the Shelf UI model strictly from in-memory cached thumbnails (0ms UI-thread I/O)
/// and returns any uncached image file paths to decode on a background worker thread.
fn update_shelf_model(app: &IslandWindow, items: &[ShelfItem]) -> Vec<PathBuf> {
    let classified: Vec<(ShelfFileKind, String)> = items
        .iter()
        .map(|item| classify_shelf_item(&item.file_name, item.is_dir))
        .collect();

    let active_image_keys: Vec<String> = items
        .iter()
        .zip(classified.iter())
        .filter(|&(item, (kind, _))| !item.is_dir && *kind == ShelfFileKind::Image)
        .map(|(item, _)| item.path.to_string_lossy().into_owned())
        .collect();

    let mut missing_paths: Vec<PathBuf> = Vec::new();
    let mapped: Vec<ShelfItemData> = SHELF_THUMB_CACHE.with(|cache_cell| {
        let mut cache = cache_cell.borrow_mut();
        let active_refs: HashSet<&str> = active_image_keys.iter().map(String::as_str).collect();
        cache.retain_paths(&active_refs);

        items
            .iter()
            .zip(classified.iter())
            .map(|(item, (kind, badge))| {
                // Zero disk I/O on UI thread: read only already-decoded thumbnails.
                let thumb_opt = if !item.is_dir && *kind == ShelfFileKind::Image {
                    let key = item.path.to_string_lossy();
                    if cache.contains(key.as_ref()) {
                        cache.get_cached(key.as_ref())
                    } else {
                        missing_paths.push(item.path.clone());
                        None
                    }
                } else {
                    None
                };
                let has_thumb = thumb_opt.is_some();
                ShelfItemData {
                    id: i32::try_from(item.id).unwrap_or(i32::MAX),
                    file_name: SharedString::from(item.file_name.as_str()),
                    display_name: SharedString::from(middle_truncate_filename(
                        &item.file_name,
                        11,
                    )),
                    size_label: SharedString::from(format_byte_size(item.size_bytes)),
                    is_dir: item.is_dir,
                    file_kind: shelf_file_kind_index(*kind),
                    ext_badge: SharedString::from(badge.as_str()),
                    thumb: thumb_opt.unwrap_or_default(),
                    has_thumb,
                }
            })
            .collect()
    });
    let model = Rc::new(VecModel::from(mapped));
    app.set_shelf_items(ModelRc::from(model));
    missing_paths
}

thread_local! {
    static CLIPBOARD_THUMB_CACHE: RefCell<ClipboardThumbCache> = RefCell::new(ClipboardThumbCache::new());
    static CLIPBOARD_FILE_THUMB_CACHE: RefCell<ShelfThumbCache> = RefCell::new(ShelfThumbCache::new());
}

const MAX_CARD_BODY_CHARS: usize = 160;

const fn clipboard_card_kind_index(kind: ClipboardCardKind) -> i32 {
    match kind {
        ClipboardCardKind::Text => 0,
        ClipboardCardKind::Link => 1,
        ClipboardCardKind::Image => 2,
        ClipboardCardKind::Color => 3,
        ClipboardCardKind::Files => 4,
    }
}

fn clipboard_card_matches_filter(kind: ClipboardCardKind, filter: i32) -> bool {
    match filter {
        1 => matches!(kind, ClipboardCardKind::Text | ClipboardCardKind::Color),
        2 => kind == ClipboardCardKind::Link,
        3 => kind == ClipboardCardKind::Image,
        4 => kind == ClipboardCardKind::Files,
        _ => true,
    }
}

fn darken_color_header_rgb(rgb: [u8; 3]) -> [u8; 3] {
    [
        (rgb[0] / 5).max(16),
        (rgb[1] / 5).max(16),
        (rgb[2] / 5).max(18),
    ]
}

fn format_card_body_text(content: &str) -> String {
    let trimmed = content.trim();
    let mut out = String::with_capacity(trimmed.len().min(MAX_CARD_BODY_CHARS + 3));
    let mut chars = trimmed.chars();
    for _ in 0..MAX_CARD_BODY_CHARS {
        match chars.next() {
            Some(ch) => out.push(ch),
            None => return out,
        }
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// Updates the Clipboard UI model strictly from in-memory cached thumbnails (0ms UI-thread I/O)
/// and returns `(missing_image_paths, missing_file_image_paths)` to decode off the UI thread.
fn update_clipboard_model(
    app: &IslandWindow,
    items: &[ClipboardItem],
    filter: i32,
) -> (Vec<String>, Vec<PathBuf>) {
    // Retain thumbnails across ALL persisted items so switching filters never evicts cached PNGs.
    let active_paths: HashSet<&str> = items
        .iter()
        .filter(|item| item.kind == ClipboardKind::Image)
        .filter_map(|item| item.image_path.as_deref())
        .collect();

    let active_file_image_keys: Vec<String> = items
        .iter()
        .filter(|item| {
            item.kind == ClipboardKind::Files
                && !item.primary_is_dir
                && item.primary_file_kind == Some(ShelfFileKind::Image)
        })
        .filter_map(|item| item.files.first())
        .map(|p| p.to_string_lossy().into_owned())
        .collect();

    let now_ms = i64::try_from(current_unix_ms()).unwrap_or(i64::MAX);
    let default_card_color = slint::Color::from_rgb_u8(0x20, 0x20, 0x24);
    let mut missing_images: Vec<String> = Vec::new();
    let mut missing_file_images: Vec<PathBuf> = Vec::new();

    let mapped: Vec<ClipboardItemData> = CLIPBOARD_THUMB_CACHE.with(|cell| {
        let mut cache = cell.borrow_mut();
        cache.retain_paths(&active_paths);

        CLIPBOARD_FILE_THUMB_CACHE.with(|file_cache_cell| {
            let mut file_cache = file_cache_cell.borrow_mut();
            let active_file_refs: HashSet<&str> =
                active_file_image_keys.iter().map(String::as_str).collect();
            file_cache.retain_paths(&active_file_refs);

            items
                .iter()
                .filter_map(|item| {
                    let card_kind = classify_item(item);
                    if !clipboard_card_matches_filter(card_kind, filter) {
                        return None;
                    }

                    let file_kind_enum = item.primary_file_kind.unwrap_or(if item.primary_is_dir {
                        ShelfFileKind::Folder
                    } else {
                        ShelfFileKind::Other
                    });
                    let ext_badge = item
                        .primary_ext_badge
                        .clone()
                        .unwrap_or_else(|| if item.primary_is_dir { "DIR" } else { "FILE" }.to_owned());

                    let (thumbnail, has_thumbnail) = if card_kind == ClipboardCardKind::Image {
                        match item.image_path.as_deref() {
                            Some(path) if cache.contains(path) => match cache.get_cached(path) {
                                Some(img) => (img, true),
                                None => (slint::Image::default(), false),
                            },
                            Some(path) => {
                                if !missing_images.iter().any(|p| p == path) {
                                    missing_images.push(path.to_owned());
                                }
                                (slint::Image::default(), false)
                            }
                            None => (slint::Image::default(), false),
                        }
                    } else if card_kind == ClipboardCardKind::Files
                        && !item.primary_is_dir
                        && file_kind_enum == ShelfFileKind::Image
                    {
                        match item.files.first() {
                            Some(path) => {
                                let key = path.to_string_lossy();
                                if file_cache.contains(key.as_ref()) {
                                    match file_cache.get_cached(key.as_ref()) {
                                        Some(img) => (img, true),
                                        None => (slint::Image::default(), false),
                                    }
                                } else {
                                    if !missing_file_images.iter().any(|p| p == path) {
                                        missing_file_images.push(path.clone());
                                    }
                                    (slint::Image::default(), false)
                                }
                            }
                            None => (slint::Image::default(), false),
                        }
                    } else {
                        (slint::Image::default(), false)
                    };

                    let body_text = match card_kind {
                        ClipboardCardKind::Text | ClipboardCardKind::Link => {
                            format_card_body_text(&item.content)
                        }
                        ClipboardCardKind::Image
                        | ClipboardCardKind::Color
                        | ClipboardCardKind::Files => String::new(),
                    };

                    let (file_name, extra_files_label) = if card_kind == ClipboardCardKind::Files {
                        let raw_name = item
                            .primary_file_name
                            .as_deref()
                            .unwrap_or("Dosya");
                        let extra = if item.files.len() > 1 {
                            format!("+{} dosya daha", item.files.len() - 1)
                        } else {
                            String::new()
                        };
                        (middle_truncate_filename(raw_name, 22), extra)
                    } else {
                        (String::new(), String::new())
                    };

                    let footer_label = match card_kind {
                        ClipboardCardKind::Image => match (item.image_width, item.image_height) {
                            (Some(w), Some(h)) => format!("{w} × {h}"),
                            _ => item.preview.clone(),
                        },
                        ClipboardCardKind::Link => extract_link_domain(&item.content),
                        ClipboardCardKind::Text | ClipboardCardKind::Color => {
                            format!("{} kar.", item.content.chars().count())
                        }
                        ClipboardCardKind::Files => {
                            if item.files.len() > 1 {
                                match item.files_total_bytes {
                                    Some(bytes) if bytes > 0 => {
                                        format!("{} öğe · {}", item.files.len(), format_byte_size(bytes))
                                    }
                                    _ => format!("{} öğe", item.files.len()),
                                }
                            } else if item.primary_is_dir {
                                "Klasör".to_owned()
                            } else if let Some(bytes) = item.files_total_bytes {
                                format_byte_size(bytes)
                            } else {
                                "Dosya".to_owned()
                            }
                        }
                    };

                    let (color_swatch, color_header_bg, color_hex_label) =
                        if card_kind == ClipboardCardKind::Color {
                            let rgb =
                                parse_hex_rgb(item.content.trim()).unwrap_or([0x20, 0x20, 0x24]);
                            let hdr = darken_color_header_rgb(rgb);
                            let hex_label = normalize_hex_color(item.content.trim())
                                .unwrap_or_else(|| item.content.trim().to_ascii_uppercase());
                            (
                                slint::Color::from_rgb_u8(rgb[0], rgb[1], rgb[2]),
                                slint::Color::from_rgb_u8(hdr[0], hdr[1], hdr[2]),
                                hex_label,
                            )
                        } else {
                            (default_card_color, default_card_color, String::new())
                        };

                    let age_label = format_relative_age(item.created_at_unix_ms, now_ms);

                    Some(ClipboardItemData {
                        id: i32::try_from(item.id).unwrap_or(i32::MAX),
                        card_kind: clipboard_card_kind_index(card_kind),
                        preview: SharedString::from(item.preview.as_str()),
                        body_text: SharedString::from(body_text),
                        footer_label: SharedString::from(footer_label),
                        age_label: SharedString::from(age_label),
                        pinned: item.pinned,
                        color_swatch,
                        color_header_bg,
                        color_hex_label: SharedString::from(color_hex_label),
                        thumbnail,
                        has_thumbnail,
                        file_kind: shelf_file_kind_index(file_kind_enum),
                        ext_badge: SharedString::from(ext_badge),
                        file_name: SharedString::from(file_name),
                        extra_files_label: SharedString::from(extra_files_label),
                        is_dir: item.primary_is_dir,
                    })
                })
                .collect()
        })
    });

    let model = Rc::new(VecModel::from(mapped));
    app.set_clipboard_items(ModelRc::from(model));
    (missing_images, missing_file_images)
}

#[allow(clippy::too_many_arguments)]
fn wire_ui_callbacks(
    app: &IslandWindow,
    cmd_tx: mpsc::Sender<IslandCommand>,
    shelf_rx: watch::Receiver<Vec<ShelfItem>>,
    clipboard_rx: watch::Receiver<Vec<ClipboardItem>>,
    is_dragging_out: Arc<AtomicBool>,
    island_hwnd: Arc<AtomicIsize>,
    anim_state: Arc<Mutex<UiAnimState>>,
    tray_msg_tx: mpsc::UnboundedSender<TrayUiMessage>,
    rt_handle: tokio::runtime::Handle,
) {
    {
        let tx = cmd_tx.clone();
        let hwnd_ref = Arc::clone(&island_hwnd);
        let weak = app.as_weak();
        app.on_select_tab(move |idx| {
            let tab = match idx {
                1 => ActiveTab::Shelf,
                2 => ActiveTab::Clipboard,
                3 => ActiveTab::Deck,
                4 => ActiveTab::Timer,
                5 => ActiveTab::Launcher,
                6 => ActiveTab::Widgets,
                7 => ActiveTab::Assistant,
                8 => ActiveTab::Controls,
                9 => ActiveTab::Audio,
                10 => ActiveTab::QuickLinks,
                11 => ActiveTab::Notifications,
                _ => ActiveTab::Media,
            };
            if tab != ActiveTab::Timer {
                if let Some(ui) = weak.upgrade() {
                    if ui.get_timer_editing() {
                        ui.set_timer_editing(false);
                        set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), false);
                    }
                }
            }
            if tab != ActiveTab::Widgets {
                if let Some(ui) = weak.upgrade() {
                    if ui.get_todo_adding() {
                        ui.set_todo_adding(false);
                        ui.set_todo_draft(SharedString::from(""));
                        set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), false);
                    }
                }
            }
            if tab == ActiveTab::Assistant {
                if let Some(ui) = weak.upgrade() {
                    ui.set_assistant_editing(true);
                }
                set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), true);
            } else if let Some(ui) = weak.upgrade() {
                if ui.get_assistant_editing() {
                    ui.set_assistant_editing(false);
                    set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), false);
                }
            }
            if tab != ActiveTab::QuickLinks {
                if let Some(ui) = weak.upgrade() {
                    if ui.get_quick_link_adding() {
                        ui.set_quick_link_adding(false);
                        ui.set_quick_link_error_text(SharedString::from(""));
                        set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), false);
                    }
                }
            }
            let _ = tx.try_send(IslandCommand::SelectTab(tab));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_open_settings_requested(move || {
            let _ = tray_tx.send(TrayUiMessage::OpenSettings);
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_media_play_pause(move || {
            let _ = tx.try_send(IslandCommand::MediaPlayPause);
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_media_next(move || {
            let _ = tx.try_send(IslandCommand::MediaNext);
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_media_previous(move || {
            let _ = tx.try_send(IslandCommand::MediaPrevious);
        });
    }
    {
        let tx = cmd_tx.clone();
        let tray_tx = tray_msg_tx.clone();
        app.on_media_seek(move |pos_ms| {
            if let Ok(target_ms) = u64::try_from(pos_ms) {
                {
                    let mut anim = lock_anim(&anim_state);
                    anim.timeline.position_ms = target_ms.min(anim.timeline.duration_ms);
                    anim.timeline.last_updated_unix_ms = current_unix_ms();
                }
                let _ = tray_tx.send(TrayUiMessage::SyncAnimations);
                let _ = tx.try_send(IslandCommand::MediaSeek(target_ms));
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_audio_set_volume(move |level| {
            let _ = tx.try_send(IslandCommand::SetMasterVolume(level));
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_audio_toggle_mute(move || {
            let _ = tx.try_send(IslandCommand::ToggleMasterMute);
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_mic_toggle_mute(move || {
            let _ = tx.try_send(IslandCommand::ToggleMicMute);
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_shelf_remove_item(move |id| {
            if let Ok(item_id) = u64::try_from(id) {
                let _ = tx.try_send(IslandCommand::ShelfRemoveItem(item_id));
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_shelf_clear(move || {
            let _ = tx.try_send(IslandCommand::ShelfClear);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_shelf_toggle_phone_share(move || {
            let _ = tray_tx.send(TrayUiMessage::TogglePhoneShare);
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_shelf_start_drag_out(move |id| {
            let Ok(item_id) = u64::try_from(id) else {
                return;
            };
            let maybe_path = shelf_rx
                .borrow()
                .iter()
                .find(|item| item.id == item_id)
                .map(|item| item.path.clone());

            if let Some(path) = maybe_path {
                let _ = tx.try_send(IslandCommand::ShelfStartDragOut(vec![item_id]));
                info!(id = item_id, path = %path.display(), "starting OLE drag-out from Shelf UI");
                match start_drag_out_with_flag(&[path], Arc::clone(&is_dragging_out)) {
                    Ok(outcome) => info!(?outcome, "Shelf UI drag-out completed"),
                    Err(err) => warn!(error = %err, "Shelf UI drag-out failed"),
                }
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        let weak = app.as_weak();
        let rt = rt_handle.clone();
        let clip_rx = clipboard_rx;
        app.on_clipboard_copy_item(move |id| {
            let item_id = i64::from(id);
            let files_entry = {
                let items = clip_rx.borrow();
                items
                    .iter()
                    .find(|item| item.id == item_id && item.kind == ClipboardKind::Files)
                    .map(|item| item.files.clone())
            };

            if let Some(paths) = files_entry {
                match set_clipboard_files(&paths) {
                    Ok(written) if written > 0 => {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_missing_clipboard_id(-1);
                            ui.set_copied_clipboard_id(id);
                        }
                        let weak_clear = weak.clone();
                        rt.spawn(async move {
                            tokio::time::sleep(CLIPBOARD_COPY_FEEDBACK_DURATION).await;
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = weak_clear.upgrade() {
                                    if ui.get_copied_clipboard_id() == id {
                                        ui.set_copied_clipboard_id(-1);
                                    }
                                }
                            });
                        });
                    }
                    Ok(_) => {
                        if let Some(ui) = weak.upgrade() {
                            ui.set_copied_clipboard_id(-1);
                            ui.set_missing_clipboard_id(id);
                        }
                        let weak_clear = weak.clone();
                        rt.spawn(async move {
                            tokio::time::sleep(CLIPBOARD_COPY_FEEDBACK_DURATION).await;
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = weak_clear.upgrade() {
                                    if ui.get_missing_clipboard_id() == id {
                                        ui.set_missing_clipboard_id(-1);
                                    }
                                }
                            });
                        });
                    }
                    Err(err) => {
                        warn!(id = item_id, error = %err, "failed to write CF_HDROP files back to Windows clipboard");
                        if let Some(ui) = weak.upgrade() {
                            ui.set_copied_clipboard_id(-1);
                            ui.set_missing_clipboard_id(id);
                        }
                        let weak_clear = weak.clone();
                        rt.spawn(async move {
                            tokio::time::sleep(CLIPBOARD_COPY_FEEDBACK_DURATION).await;
                            let _ = slint::invoke_from_event_loop(move || {
                                if let Some(ui) = weak_clear.upgrade() {
                                    if ui.get_missing_clipboard_id() == id {
                                        ui.set_missing_clipboard_id(-1);
                                    }
                                }
                            });
                        });
                    }
                }
                return;
            }

            let _ = tx.try_send(IslandCommand::ClipboardCopyItem(item_id));
            if let Some(ui) = weak.upgrade() {
                ui.set_missing_clipboard_id(-1);
                ui.set_copied_clipboard_id(id);
            }
            let weak_clear = weak.clone();
            rt.spawn(async move {
                tokio::time::sleep(CLIPBOARD_COPY_FEEDBACK_DURATION).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak_clear.upgrade() {
                        if ui.get_copied_clipboard_id() == id {
                            ui.set_copied_clipboard_id(-1);
                        }
                    }
                });
            });
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_clipboard_toggle_pin(move |id| {
            let _ = tx.try_send(IslandCommand::ClipboardTogglePin(i64::from(id)));
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_clipboard_delete_item(move |id| {
            let _ = tx.try_send(IslandCommand::ClipboardDeleteItem(i64::from(id)));
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_clipboard_clear_unpinned(move || {
            let _ = tx.try_send(IslandCommand::ClipboardClearUnpinned);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_clipboard_set_filter(move |filter| {
            let _ = tray_tx.send(TrayUiMessage::ClipboardSetFilter(filter));
        });
    }
    {
        let hwnd_ref = Arc::clone(&island_hwnd);
        app.on_timer_edit_mode_changed(move |editing| {
            set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), editing);
        });
    }
    {
        let tx = cmd_tx.clone();
        let weak = app.as_weak();
        app.on_timer_set_custom_secs(move |total_secs| {
            stop_timer_alarm();
            let max_i32 = i32::try_from(MAX_TIMER_SECS).unwrap_or(10_800);
            let clamped = total_secs.clamp(1, max_i32);
            let clamped_u32 = u32::try_from(clamped).unwrap_or(1);
            if let Some(ui) = weak.upgrade() {
                ui.set_timer_selected_secs(clamped);
                ui.set_timer_display_text(SharedString::from(format_mm_ss(clamped_u32)));
            }
            let _ = tx.try_send(IslandCommand::TimerSetDuration {
                duration_secs: clamped_u32,
            });
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_timer_start(move |duration_secs| {
            stop_timer_alarm();
            if let Ok(secs) = u32::try_from(duration_secs) {
                if secs > 0 {
                    let _ = tx.try_send(IslandCommand::TimerStart {
                        duration_secs: secs.clamp(1, MAX_TIMER_SECS),
                    });
                }
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_timer_toggle_pause(move || {
            stop_timer_alarm();
            let _ = tx.try_send(IslandCommand::TimerTogglePause);
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_timer_reset(move || {
            stop_timer_alarm();
            let _ = tx.try_send(IslandCommand::TimerReset);
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_timer_dismiss_finished(move || {
            stop_timer_alarm();
            let _ = tx.try_send(IslandCommand::TimerDismissFinished);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_launcher_screenshot(move || {
            let _ = tray_tx.send(TrayUiMessage::LauncherScreenshot);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_launcher_snip(move || {
            let _ = tray_tx.send(TrayUiMessage::LauncherSnip);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_launcher_record(move || {
            let _ = tray_tx.send(TrayUiMessage::LauncherRecord);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_launcher_slot_clicked(move |idx| {
            if let Ok(slot) = usize::try_from(idx) {
                let _ = tray_tx.send(TrayUiMessage::LauncherSlotClicked(slot));
            }
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_launcher_slot_remove(move |idx| {
            if let Ok(slot) = usize::try_from(idx) {
                let _ = tray_tx.send(TrayUiMessage::LauncherSlotRemove(slot));
            }
        });
    }
    {
        let tx = cmd_tx.clone();
        app.on_deck_start(move || {
            let _ = tx.try_send(IslandCommand::DeckStart);
        });
    }
    {
        let weak = app.as_weak();
        let rt = rt_handle.clone();
        app.on_deck_copy_url(move || {
            let Some(ui) = weak.upgrade() else {
                return;
            };
            let url = ui.get_deck_url();
            if url.is_empty() {
                return;
            }
            if let Err(err) = copy_text_to_clipboard(url.as_str()) {
                warn!(error = %err, "failed to copy PC Deck URL to Windows clipboard");
                return;
            }
            ui.set_deck_url_copied(true);
            let weak_clear = weak.clone();
            rt.spawn(async move {
                tokio::time::sleep(DECK_COPY_FEEDBACK_DURATION).await;
                let _ = slint::invoke_from_event_loop(move || {
                    if let Some(ui) = weak_clear.upgrade() {
                        ui.set_deck_url_copied(false);
                    }
                });
            });
        });
    }
    {
        let hwnd_ref = Arc::clone(&island_hwnd);
        app.on_widget_todo_adding_changed(move |editing| {
            set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), editing);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_widget_todo_add(move |text| {
            let _ = tray_tx.send(TrayUiMessage::WidgetTodoAdd(text.to_string()));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_controls_set_brightness(move |pct| {
            let clamped = u8::try_from(pct.clamp(0, 100)).unwrap_or(0);
            let _ = tray_tx.send(TrayUiMessage::ControlsSetBrightness(clamped));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_controls_set_volume(move |pct| {
            let clamped = u8::try_from(pct.clamp(0, 100)).unwrap_or(0);
            let _ = tray_tx.send(TrayUiMessage::ControlsSetVolume(clamped));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_controls_toggle_wifi(move || {
            let _ = tray_tx.send(TrayUiMessage::ControlsToggleWifi);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_controls_toggle_bluetooth(move || {
            let _ = tray_tx.send(TrayUiMessage::ControlsToggleBluetooth);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_controls_toggle_night_light(move || {
            let _ = tray_tx.send(TrayUiMessage::ControlsToggleNightLight);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_controls_toggle_focus(move || {
            let _ = tray_tx.send(TrayUiMessage::ControlsToggleFocus);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_controls_set_power_mode(move |idx| {
            let _ = tray_tx.send(TrayUiMessage::ControlsSetPowerMode(idx));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_audio_select_speaker(move |id| {
            let _ = tray_tx.send(TrayUiMessage::AudioSelectSpeaker(id.to_string()));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_audio_select_mic(move |id| {
            let _ = tray_tx.send(TrayUiMessage::AudioSelectMic(id.to_string()));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_audio_test_speaker(move || {
            let _ = tray_tx.send(TrayUiMessage::AudioTestSpeaker);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_audio_test_mic(move || {
            let _ = tray_tx.send(TrayUiMessage::AudioTestMic);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_audio_open_camera(move || {
            let _ = tray_tx.send(TrayUiMessage::AudioOpenCamera);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_quick_link_open(move |url| {
            let _ = tray_tx.send(TrayUiMessage::QuickLinkOpen(url.to_string()));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_quick_link_add(move |title, url| {
            let _ = tray_tx.send(TrayUiMessage::QuickLinkAdd {
                title: title.to_string(),
                url: url.to_string(),
            });
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_quick_link_remove(move |id| {
            let _ = tray_tx.send(TrayUiMessage::QuickLinkRemove(id.to_string()));
        });
    }
    {
        let hwnd_ref = Arc::clone(&island_hwnd);
        app.on_quick_link_adding_changed(move |editing| {
            set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), editing);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_notification_dismiss(move |id| {
            if let Ok(item_id) = u64::try_from(id) {
                let _ = tray_tx.send(TrayUiMessage::NotificationDismiss(item_id));
            }
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_notifications_clear_all(move || {
            let _ = tray_tx.send(TrayUiMessage::NotificationsClearAll);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_widget_todo_toggle(move |id| {
            if let Ok(item_id) = u64::try_from(id) {
                let _ = tray_tx.send(TrayUiMessage::WidgetTodoToggle(item_id));
            }
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_widget_todo_delete(move |id| {
            if let Ok(item_id) = u64::try_from(id) {
                let _ = tray_tx.send(TrayUiMessage::WidgetTodoDelete(item_id));
            }
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_widget_timer_toggle(move |slot| {
            if let Ok(slot_idx) = usize::try_from(slot) {
                let _ = tray_tx.send(TrayUiMessage::WidgetTimerToggle(slot_idx));
            }
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_widget_timer_reset(move |slot| {
            if let Ok(slot_idx) = usize::try_from(slot) {
                let _ = tray_tx.send(TrayUiMessage::WidgetTimerReset(slot_idx));
            }
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_widget_timer_add_secs(move |slot, secs| {
            if let (Ok(slot_idx), Ok(sec_u32)) = (usize::try_from(slot), u32::try_from(secs)) {
                let _ = tray_tx.send(TrayUiMessage::WidgetTimerAddSecs {
                    slot: slot_idx,
                    secs: sec_u32,
                });
            }
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_widget_photo_pick_requested(move |slot| {
            if let Ok(slot_idx) = usize::try_from(slot) {
                let _ = tray_tx.send(TrayUiMessage::PickWidgetPhoto(slot_idx));
            }
        });
    }
    {
        let hwnd_ref = Arc::clone(&island_hwnd);
        app.on_assistant_editing_changed(move |editing| {
            set_window_keyboard_focusable(hwnd_ref.load(Ordering::Acquire), editing);
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_assistant_submit(move |prompt| {
            let _ = tray_tx.send(TrayUiMessage::AssistantSubmit(prompt.to_string()));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_assistant_answer_hover_changed(move |hovered| {
            let _ = tray_tx.send(TrayUiMessage::AssistantAnswerHoverChanged(hovered));
        });
    }
    {
        let tray_tx = tray_msg_tx.clone();
        app.on_assistant_answer_dismiss(move || {
            let _ = tray_tx.send(TrayUiMessage::AssistantAnswerDismiss);
        });
    }
    {
        let tray_tx = tray_msg_tx;
        app.on_assistant_cancel_requested(move || {
            let _ = tray_tx.send(TrayUiMessage::AssistantCancelRequested);
        });
    }
    {
        app.on_deck_stop(move || {
            let _ = cmd_tx.try_send(IslandCommand::DeckStop);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_host_and_port_without_token_from_deck_url() {
        assert_eq!(
            extract_host_port("http://192.168.1.42:51234/?token=abcdef0123456789"),
            "192.168.1.42:51234"
        );
        assert_eq!(
            extract_host_port("https://10.0.0.5:8080/session"),
            "10.0.0.5:8080"
        );
        assert_eq!(extract_host_port(""), "");
    }

    #[test]
    fn resolves_accent_rgba_across_monochrome_album_and_custom_modes() {
        let album = [0x12, 0xAA, 0x66];
        let mut cfg = AppConfig::default();

        cfg.appearance.accent_mode = AccentMode::AlbumArt;
        assert_eq!(resolve_accent_rgba(&cfg, album), (album, 1.0));

        cfg.appearance.accent_mode = AccentMode::Monochrome;
        cfg.appearance.surface = SurfaceTheme::Black;
        assert_eq!(resolve_accent_rgba(&cfg, album), ([255, 255, 255], 1.0));
        cfg.appearance.surface = SurfaceTheme::Rose;
        assert_eq!(
            resolve_accent_rgba(&cfg, album),
            (SurfaceTheme::Rose.palette().accent_rgb, 1.0)
        );

        cfg.appearance.accent_mode = AccentMode::Custom {
            hex: "#38BDF8".to_owned(),
            alpha: 0.65,
        };
        assert_eq!(resolve_accent_rgba(&cfg, album), ([0x38, 0xBD, 0xF8], 0.65));

        cfg.appearance.accent_mode = AccentMode::Custom {
            hex: "invalid".to_owned(),
            alpha: 0.1,
        };
        assert_eq!(
            resolve_accent_rgba(&cfg, album),
            ([255, 255, 255], MIN_ACCENT_ALPHA)
        );

        // Liquid locks effective accent to white Monochrome regardless of saved mode.
        cfg.appearance.surface = SurfaceTheme::Liquid;
        cfg.appearance.accent_mode = AccentMode::Custom {
            hex: "#FB923C".to_owned(),
            alpha: 0.75,
        };
        assert_eq!(resolve_accent_rgba(&cfg, album), ([255, 255, 255], 1.0));
        cfg.appearance.accent_mode = AccentMode::AlbumArt;
        assert_eq!(resolve_accent_rgba(&cfg, album), ([255, 255, 255], 1.0));
    }

    #[test]
    fn builds_monitor_options_and_maps_selection_ids() {
        let monitors = vec![
            MonitorInfo {
                device_name: r"\\.\DISPLAY1".to_owned(),
                label: "DISPLAY1 (1920×1080)".to_owned(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                dpi_scale: 1.0,
                is_primary: true,
            },
            MonitorInfo {
                device_name: r"\\.\DISPLAY2".to_owned(),
                label: "DISPLAY2 (2560×1440)".to_owned(),
                x: 1920,
                y: 0,
                width: 2560,
                height: 1440,
                dpi_scale: 1.5,
                is_primary: false,
            },
        ];

        let opts = build_monitor_options(&MonitorPreference::ActiveWindow, &monitors);
        assert_eq!(opts.len(), 4);
        assert!(!opts[0].selected);
        assert!(opts[1].selected);
        assert_eq!(
            monitor_preference_from_option_id(opts[0].id.as_str()),
            MonitorPreference::Primary
        );
        assert_eq!(
            monitor_preference_from_option_id(opts[1].id.as_str()),
            MonitorPreference::ActiveWindow
        );
        assert_eq!(
            monitor_preference_from_option_id(opts[3].id.as_str()),
            MonitorPreference::Fixed {
                device_name: r"\\.\DISPLAY2".to_owned()
            }
        );

        // Disconnected saved monitor remains visible so the user sees why it fell back.
        let disconnected = MonitorPreference::Fixed {
            device_name: r"\\.\DISPLAY3".to_owned(),
        };
        let opts_disc = build_monitor_options(&disconnected, &monitors);
        assert_eq!(opts_disc.len(), 5);
        assert!(opts_disc[4].selected);
        assert_eq!(opts_disc[4].label.as_str(), "DISPLAY3 (Bağlı değil)");
    }

    #[test]
    fn normalizes_game_process_input_trims_paths_and_quotes() {
        assert_eq!(
            normalize_game_process_input("  javaw.exe  "),
            Some("javaw.exe".to_owned())
        );
        assert_eq!(
            normalize_game_process_input(r#""C:\Games\EldenRing\eldenring.exe""#),
            Some("eldenring.exe".to_owned())
        );
        assert_eq!(normalize_game_process_input("   "), None);
    }

    #[test]
    fn computes_minute_aligned_clock_sleep_and_idle_mappings() {
        assert_eq!(duration_until_next_minute(0, 0), Duration::from_millis(60_050));
        assert_eq!(
            duration_until_next_minute(30, 500_000_000),
            Duration::from_millis(29_550)
        );
        assert_eq!(
            duration_until_next_minute(59, 999_000_000),
            Duration::from_millis(51)
        );

        assert_eq!(idle_display_from_index(0), IdleDisplayMode::Minimal);
        assert_eq!(idle_display_from_index(1), IdleDisplayMode::Clock);
        assert_eq!(idle_display_from_index(2), IdleDisplayMode::Weather);
        assert_eq!(idle_display_from_index(3), IdleDisplayMode::ClockAndWeather);
        assert_eq!(idle_display_from_index(4), IdleDisplayMode::Eyes);
        assert_eq!(idle_display_to_index(IdleDisplayMode::ClockAndWeather), 3);
        assert_eq!(idle_display_to_index(IdleDisplayMode::Eyes), 4);

        assert_eq!(eye_style_from_index(0), EyeStyle::Round);
        assert_eq!(eye_style_from_index(1), EyeStyle::Focused);
        assert_eq!(eye_style_from_index(2), EyeStyle::Happy);
        assert_eq!(eye_style_to_index(EyeStyle::Happy), 2);

        // Follow-up trigger rules: chat/empty actions + trailing '?' + depth < 2.
        assert!(should_trigger_follow_up(&[], "Hangi şehir?", 0));
        assert!(should_trigger_follow_up(
            &[AssistantAction::Chat],
            "Kaç dakikalık sayaç kurayım?  ",
            1
        ));
        assert!(!should_trigger_follow_up(
            &[AssistantAction::Chat],
            "Tekrar sorayım mı?",
            2
        ));
        assert!(!should_trigger_follow_up(
            &[AssistantAction::Chat],
            "İstanbul şu an 21 derece.",
            0
        ));
        assert!(!should_trigger_follow_up(
            &[AssistantAction::VolumeSet { level: 50 }],
            "Sesi %50 yaptım, başka bir şey ister misin?",
            0
        ));
        let follow_ctx = FollowUpContext {
            prev_user_prompt: "Hava nasıl?".to_owned(),
            prev_assistant_reply: "Hangi şehir için?".to_owned(),
        };
        let combined = format_follow_up_prompt(&follow_ctx, "Ankara");
        assert!(combined.contains("Hava nasıl?"));
        assert!(combined.contains("Hangi şehir için?"));
        assert!(combined.contains("Ankara"));

        assert_eq!(idle_font_from_index(0), IdleFontStyle::Modern);
        assert_eq!(idle_font_from_index(1), IdleFontStyle::Mono);
        assert_eq!(idle_font_from_index(2), IdleFontStyle::Geometric);
        assert_eq!(idle_font_to_index(IdleFontStyle::Geometric), 2);
        assert_eq!(weather_kind_to_index(WeatherKind::Storm), 5);
        assert_eq!(weather_kind_to_index(WeatherKind::ClearNight), 6);
        assert_eq!(weather_kind_to_index(WeatherKind::Drizzle), 7);
        assert_eq!(weather_kind_to_index(WeatherKind::Fog), 8);
        assert_eq!(weather_kind_to_index(WeatherKind::Wind), 9);
    }

    #[test]
    fn monitor_canvas_physical_size_and_dpi_change_handle_mixed_dpi() {
        let make_mon = |scale: f32| MonitorInfo {
            device_name: r"\\.\DISPLAY1".to_owned(),
            label: "DISPLAY1".to_owned(),
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            dpi_scale: scale,
            is_primary: true,
        };

        assert_eq!(
            monitor_canvas_physical_size(&make_mon(1.0)),
            slint::PhysicalSize::new(500, 230)
        );
        assert_eq!(
            monitor_canvas_physical_size(&make_mon(1.25)),
            slint::PhysicalSize::new(625, 288)
        );
        assert_eq!(
            monitor_canvas_physical_size(&make_mon(1.5)),
            slint::PhysicalSize::new(750, 345)
        );
        assert_eq!(
            monitor_canvas_physical_size(&make_mon(2.0)),
            slint::PhysicalSize::new(1000, 460)
        );

        assert!(dpi_scale_changed(Some(1.5), 1.0));
        assert!(dpi_scale_changed(Some(1.0), 1.5));
        assert!(!dpi_scale_changed(Some(1.5), 1.5));
        assert!(!dpi_scale_changed(None, 1.0));
    }

    #[test]
    fn clipboard_card_filters_and_color_header_darkening_work() {
        assert!(clipboard_card_matches_filter(ClipboardCardKind::Text, 0));
        assert!(clipboard_card_matches_filter(ClipboardCardKind::Link, 0));
        assert!(clipboard_card_matches_filter(ClipboardCardKind::Image, 0));
        assert!(clipboard_card_matches_filter(ClipboardCardKind::Color, 0));

        assert!(clipboard_card_matches_filter(ClipboardCardKind::Text, 1));
        assert!(clipboard_card_matches_filter(ClipboardCardKind::Color, 1));
        assert!(!clipboard_card_matches_filter(ClipboardCardKind::Link, 1));
        assert!(!clipboard_card_matches_filter(ClipboardCardKind::Image, 1));

        assert!(clipboard_card_matches_filter(ClipboardCardKind::Link, 2));
        assert!(!clipboard_card_matches_filter(ClipboardCardKind::Text, 2));

        assert!(clipboard_card_matches_filter(ClipboardCardKind::Image, 3));
        assert!(!clipboard_card_matches_filter(ClipboardCardKind::Color, 3));

        assert_eq!(darken_color_header_rgb([0, 0, 0]), [16, 16, 18]);
        assert_eq!(darken_color_header_rgb([255, 100, 50]), [51, 20, 18]);
        assert_eq!(format_card_body_text("  hello world  "), "hello world");
    }

    #[test]
    fn tdr_restart_cooldown_blocks_loops_and_allows_after_30s() {
        // Fresh process with no prior restart -> allowed.
        assert!(is_tdr_restart_allowed(1_000, None, false, 5));

        // Process launched via `--recovered-tdr` less than 30s ago -> blocked.
        assert!(!is_tdr_restart_allowed(1_010, None, true, 10));
        assert!(!is_tdr_restart_allowed(1_029, None, true, 29));
        // After 30s uptime with no recent stamp -> allowed again.
        assert!(is_tdr_restart_allowed(1_030, None, true, 30));

        // Stamp recorded less than 30s ago -> blocked even without flag.
        assert!(!is_tdr_restart_allowed(1_029, Some(1_000), false, 120));
        // Stamp >= 30s old -> allowed.
        assert!(is_tdr_restart_allowed(1_030, Some(1_000), false, 120));
    }
}
