#![forbid(unsafe_code)]

//! OS-independent core domain types, event/command definitions, and central finite
//! state machine (FSM) for the Dynamic Island for Windows workspace.

pub mod assistant;
pub mod audio;
pub mod clipboard;
pub mod config;
pub mod deck;
pub mod error;
pub mod event;
pub mod fsm;
pub mod media;
pub mod monitor;
pub mod notifications;
pub mod shelf;
pub mod state;
pub mod stats;
pub mod timer;
pub mod updater;
pub mod widgets;

pub use assistant::{
    detect_weather_query_city, find_world_clock_preset, fold_turkish_lower,
    format_user_message_with_context, normalize_chat_completions_url,
    normalize_models_endpoint_urls, parse_assistant_response, parse_surface_theme_name,
    try_fast_path_command, AssistantAction, AssistantCaptureMode, AssistantCommand,
    AssistantConfig, AssistantLiveContext, AssistantMediaCommand, AssistantProfile,
    AssistantProviderKind, AssistantProviderPreset, AssistantProviderState, AssistantStatusMetric,
    AssistantTabTarget, AssistantTimerCommand, AssistantWidgetSlot, AssistantWidgetTarget,
    AudioDeviceKind, FastPathMatch, LocalLlmConfig, PowerMode, ASSISTANT_COMPACT_SYSTEM_PROMPT,
    ASSISTANT_SYSTEM_PROMPT,
    DEFAULT_ASSISTANT_TIMEOUT_SECS, DEFAULT_LOCAL_LLM_GPU_LAYERS,
    DEFAULT_LOCAL_LLM_IDLE_TIMEOUT_SECS, MAX_ASSISTANT_ACTIONS_PER_TURN,
    MAX_ASSISTANT_CONTEXT_LIST_ITEMS, MAX_ASSISTANT_FALLBACK_CHARS, MAX_ASSISTANT_TIMEOUT_SECS,
    MAX_ASSISTANT_TIMER_MINUTES, MAX_LOCAL_LLM_IDLE_TIMEOUT_SECS, MIN_ASSISTANT_TIMEOUT_SECS,
    MIN_LOCAL_LLM_IDLE_TIMEOUT_SECS,
};
pub use audio::{clamp_scalar_volume, AudioState, MicState};
pub use clipboard::{
    classify_item, extract_link_domain, format_relative_age, ClipboardCardKind, ClipboardItem,
    ClipboardKind,
};
pub use config::{
    brightness_icon_level, default_accent_for_domain, default_launcher_slots, default_quick_links,
    format_hex_rgb, hsv_to_rgb, launcher_app_name_from_path, map_wmo_code,
    map_wmo_code_with_context, normalize_hex_color, normalize_quick_link_url, parse_hex_rgb,
    quick_link_short_domain, rgb_to_hsv, volume_icon_level, wifi_signal_icon_level, AccentMode,
    AppConfig, AppearanceConfig, BorderStyle, CornerStyle, DedicatedSttProvider, EyeMood, EyeStyle,
    GameStripMetricsConfig, HotkeyModifiers, HotkeySpec, IdleDisplayMode, IdleFontStyle,
    LauncherApp, LocalWhisperConfig, LocalWhisperModel, QuickLink, SttMode, SurfacePalette,
    SurfaceTheme, VoiceSettingsConfig, WeatherKind, WeatherLocationCandidate, WeatherSnapshot,
    DEFAULT_ACCENT_ALPHA, DEFAULT_BG_OPACITY, DEFAULT_CUSTOM_ACCENT_HEX,
    DEFAULT_LIQUID_TRANSPARENCY, DEFAULT_LOCAL_WHISPER_IDLE_TIMEOUT_SECS,
    DEFAULT_LOCAL_WHISPER_LANGUAGE, DEFAULT_MIC_MUTE_HOTKEY, DEFAULT_TOP_MARGIN_PX,
    DEFAULT_VOICE_SPEAKER_THRESHOLD, DEFAULT_VOICE_STT_BASE_URL, DEFAULT_VOICE_STT_MODEL,
    DEFAULT_VOICE_WAKEWORD_THRESHOLD, DEFAULT_WEATHER_CITY, LAUNCHER_SLOT_COUNT, MAX_ACCENT_ALPHA,
    MAX_BG_OPACITY, MAX_LIQUID_TRANSPARENCY, MAX_LOCAL_WHISPER_IDLE_TIMEOUT_SECS, MAX_QUICK_LINKS,
    MAX_TOP_MARGIN_PX, MIN_ACCENT_ALPHA, MIN_BG_OPACITY, MIN_LOCAL_WHISPER_IDLE_TIMEOUT_SECS,
};
pub use deck::{DeckInputEvent, DeckSessionInfo, InputInjector, MediaKeyKind, MouseButton};
pub use error::CoreError;
pub use event::{
    is_fullscreen_ignored_overlay, should_trigger_fullscreen, FullscreenKind, IslandCommand,
    IslandEvent, FULLSCREEN_IGNORED_PROCESSES,
};
pub use fsm::StateMachine;
pub use media::{MediaMetadata, MediaPlaybackStatus, MediaThumbnail, MediaTimeline};
pub use monitor::{resolve_target_monitor, MonitorInfo, MonitorPreference};
pub use notifications::{
    format_notification_age, NotificationCategory, NotificationItem, NotificationStore,
    MAX_NOTIFICATIONS, MAX_NOTIFICATION_BODY_CHARS, MAX_NOTIFICATION_TITLE_CHARS,
};
pub use shelf::{
    classify_shelf_extension, classify_shelf_item, middle_truncate_filename, ShelfFileKind,
    ShelfItem,
};
pub use state::{ActiveTab, IslandState, LogicalSize, PillKind};
pub use stats::HardwareStats;
pub use timer::{build_timer_chime_wav, format_mm_ss, TimerPhase, TimerState, MAX_TIMER_SECS};
pub use updater::{
    clean_inline_markdown, is_allowed_release_download_url, is_allowed_release_page_url,
    is_newer_version, is_valid_sha256_hex, parse_release_notes, parse_sha256_for_asset,
    ReleaseInfo, ReleaseNoteBlock, ReleaseNoteKind, SemVer, UpdateCheckOutcome,
    GITHUB_RELEASES_API_URL, GITHUB_RELEASES_PAGE_URL,
};
pub use widgets::{
    clamp_widget_timer_secs, clamp_world_clock_offset_minutes, default_timer_default_seconds,
    default_widget_slot_configs, default_widget_slots, default_world_clock_label,
    default_world_clock_offset_minutes, format_world_clock_hhmm, format_world_clock_offset,
    turkish_weekday_short, TodoItem, TodoList, WidgetKind, WidgetSlotConfig, WidgetTimerRuntime,
    WorldClockPreset, DEFAULT_WIDGET_TIMER_SECS, DEFAULT_WORLD_CLOCK_LABEL,
    DEFAULT_WORLD_CLOCK_OFFSET_MINUTES, MAX_TODO_ITEMS, MAX_WIDGET_TIMER_SECS,
    MIN_WIDGET_TIMER_SECS, WIDGET_SLOT_COUNT, WORLD_CLOCK_PRESETS,
};
