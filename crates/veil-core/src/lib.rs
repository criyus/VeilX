#![forbid(unsafe_code)]

//! OS-independent core domain types, event/command definitions, and central finite
//! state machine (FSM) for the Dynamic Island for Windows workspace.

pub mod audio;
pub mod clipboard;
pub mod config;
pub mod deck;
pub mod error;
pub mod event;
pub mod fsm;
pub mod media;
pub mod monitor;
pub mod shelf;
pub mod state;
pub mod stats;
pub mod timer;

pub use audio::{clamp_scalar_volume, AudioState, MicState};
pub use clipboard::{
    classify_item, extract_link_domain, format_relative_age, ClipboardCardKind, ClipboardItem,
    ClipboardKind,
};
pub use config::{
    default_launcher_slots, format_hex_rgb, hsv_to_rgb, launcher_app_name_from_path, map_wmo_code,
    normalize_hex_color, parse_hex_rgb, rgb_to_hsv, AccentMode, AppConfig, AppearanceConfig,
    BorderStyle, CornerStyle, GameStripMetricsConfig, HotkeyModifiers, HotkeySpec, IdleDisplayMode,
    IdleFontStyle, LauncherApp, SurfacePalette, SurfaceTheme, WeatherKind,
    WeatherLocationCandidate, WeatherSnapshot, DEFAULT_ACCENT_ALPHA, DEFAULT_BG_OPACITY,
    DEFAULT_CUSTOM_ACCENT_HEX, DEFAULT_LIQUID_TRANSPARENCY, DEFAULT_MIC_MUTE_HOTKEY,
    DEFAULT_TOP_MARGIN_PX, DEFAULT_WEATHER_CITY, LAUNCHER_SLOT_COUNT, MAX_ACCENT_ALPHA,
    MAX_BG_OPACITY, MAX_LIQUID_TRANSPARENCY, MAX_TOP_MARGIN_PX, MIN_ACCENT_ALPHA, MIN_BG_OPACITY,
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
pub use shelf::{
    classify_shelf_extension, classify_shelf_item, middle_truncate_filename, ShelfFileKind,
    ShelfItem,
};
pub use state::{ActiveTab, IslandState, LogicalSize, PillKind};
pub use stats::HardwareStats;
pub use timer::{build_timer_chime_wav, format_mm_ss, TimerPhase, TimerState, MAX_TIMER_SECS};
