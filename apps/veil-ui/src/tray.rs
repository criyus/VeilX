use std::path::PathBuf;

use veil_core::{ClipboardItem, ShelfItem, UpdateCheckOutcome, WeatherLocationCandidate};
use veil_stats::{AssistantCallSuccess, AssistantTestResult};
use thiserror::Error;
use tray_icon::menu::{CheckMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

use crate::voice_bridge::{VoiceSyncPayload, VoiceSyncStatusTarget};

pub const ID_TOGGLE_VISIBILITY: &str = "tray.toggle_visibility";
pub const ID_TOGGLE_GAME_STRIP: &str = "tray.toggle_game_strip";
pub const ID_TOGGLE_MIC: &str = "tray.toggle_mic";
pub const ID_TOGGLE_DECK: &str = "tray.toggle_deck";
pub const ID_OPEN_SETTINGS: &str = "tray.open_settings";
pub const ID_AUTOSTART: &str = "tray.autostart";
pub const ID_OPEN_CONFIG: &str = "tray.open_config";
pub const ID_QUIT: &str = "tray.quit";

const ICON_SIZE: u32 = 32;
const VEILX_ICO_BYTES: &[u8] = include_bytes!("../assets/veilx.ico");

/// Individual telemetry fields toggleable live in `GameStrip`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GameStripMetricKind {
    Fps,
    Cpu,
    Gpu,
    Ram,
    Network,
    Clock,
}

/// Decoded `(width, height, rgba8_pixels)` image payload passed safely across thread boundaries.
pub type RgbaBuffer = (u32, u32, Vec<u8>);

/// Keyed collection of background-decoded image buffers (`None` marks a negative cache entry).
pub type NamedRgbaEntries = Vec<(String, Option<RgbaBuffer>)>;

/// Result of a single blocking OS/Win32/COM/disk action executed off the STA UI thread for
/// `TrayUiMessage::AssistantCompleted` so the UI event loop stays strictly within 16 ms.
#[derive(Debug, Clone)]
pub struct PreExecutedOsAction {
    pub action_index: usize,
    pub outcome: Result<String, String>,
    pub applied_volume_percent: Option<u8>,
    pub updated_brightness: Option<u8>,
    pub updated_wifi: Option<bool>,
    pub updated_bluetooth: Option<bool>,
    pub updated_night_light: Option<bool>,
    pub updated_power_mode: Option<veil_core::PowerMode>,
    pub resolved_launcher_add_path: Option<PathBuf>,
    pub resolved_shelf_add_item: Option<ShelfItem>,
}

/// Messages sent from menu callbacks, external Settings window, or background FSM events to the STA UI handler.
#[derive(Debug, Clone)]
pub enum TrayUiMessage {
    MenuClicked(String),
    DeckRunningChanged(bool),
    SyncAnimations,
    SyncLiquidBackdrop,
    GpuDeviceReset(&'static str),
    SyncMonitors,
    AlbumAccentChanged([u8; 3]),
    OpenSettings,
    CloseSettings,
    DropSettings(u64),
    SettingsToggleAutostart,
    SettingsToggleHideFullscreen,
    SettingsToggleGameStrip,
    SettingsSelectMonitor(String),
    SettingsSelectMicHotkey(String),
    SettingsSetTopMarginPx(i32),
    SettingsSetCornerStyle(i32),
    SettingsSetSurface(i32),
    SettingsSetLiquidTransparency(i32),
    FlushLiquidTransparencyConfig,
    SettingsSetAccentMode(i32),
    SettingsSetCustomAccentHsv {
        h: i32,
        s: i32,
        v: i32,
        alpha_pct: i32,
    },
    SettingsSetIdleDisplay(i32),
    SettingsSetEyeStyle(i32),
    SettingsSetIdleFont(i32),
    SettingsSearchWeatherLocations(String),
    WeatherLocationsFound {
        generation: u64,
        results: Vec<WeatherLocationCandidate>,
    },
    SettingsSelectWeatherLocation(i32),
    SettingsToggleMetric(GameStripMetricKind),
    SettingsAddGameProcess(String),
    SettingsRemoveGameProcess(String),
    SettingsOpenConfig,
    ClipboardItemsUpdated(Vec<ClipboardItem>),
    ClipboardThumbsDecoded {
        images: NamedRgbaEntries,
        file_images: NamedRgbaEntries,
    },
    ClipboardSetFilter(i32),
    ShelfItemsUpdated(Vec<ShelfItem>),
    ShelfThumbsDecoded(NamedRgbaEntries),
    TogglePhoneShare,
    ClosePhoneShare,
    DropPhoneShare(u64),
    LauncherSlotClicked(usize),
    LauncherSlotPicked {
        slot: usize,
        path: PathBuf,
    },
    LauncherIconsLoaded(NamedRgbaEntries),
    LauncherSlotRemove(usize),
    LauncherScreenshot,
    LauncherSnip,
    LauncherRecord,
    ColdStartWarmed {
        controls: veil_win32::ControlsSnapshot,
        power: veil_win32::SystemPowerInfo,
        sys_stats: veil_win32::SystemStatsSnapshot,
        launcher_icons: NamedRgbaEntries,
        widget_photos: Vec<(usize, u32, u32, Vec<u8>)>,
    },
    WidgetsTabVisibilityChanged(bool),
    PowerStatusChanged,
    PowerInfoLoaded(veil_win32::SystemPowerInfo),
    WidgetTodoAdd(String),
    WidgetTodoToggle(u64),
    WidgetTodoDelete(u64),
    WidgetTimerToggle(usize),
    WidgetTimerReset(usize),
    WidgetTimerAddSecs {
        slot: usize,
        secs: u32,
    },
    WidgetTimerTick,
    WidgetStatsTick,
    WidgetStatsLoaded(veil_win32::SystemStatsSnapshot),
    PickWidgetPhoto(usize),
    WidgetPhotoPicked {
        slot: usize,
        path: PathBuf,
    },
    ClearWidgetPhoto(usize),
    SyncSettingsPreviewClock,
    SyncSettingsPreviewWeather,
    SettingsCategoryChanged(i32),
    SettingsSetWidgetSlot {
        slot: usize,
        kind_idx: i32,
    },
    SettingsSetWorldClockPreset {
        slot: usize,
        preset_idx: usize,
    },
    SettingsSetWidgetTimerDefault {
        slot: usize,
        secs: u32,
    },
    CheckForUpdates,
    UpdateCheckCompleted(UpdateCheckOutcome),
    InstallLatestUpdate,
    UpdateInstallerReady(PathBuf),
    UpdateInstallFailed(String),
    OpenReleasePage,
    AssistantSubmit(String),
    AssistantSubmitFromVoice(String),
    AssistantAnswerHoverChanged(bool),
    AssistantAnswerAutoClose,
    AssistantAnswerDismiss,
    AssistantCancelRequested,
    FollowUpListenTimedOut,
    EyeMoodResetToIdle,
    EyeErrorAnimFinished,
    EyeIdleBlinkTick,
    AssistantCompleted {
        request_id: u64,
        turn_id: u64,
        result: Result<AssistantCallSuccess, String>,
        system_snapshot: Option<(veil_win32::SystemStatsSnapshot, veil_win32::SystemPowerInfo)>,
        controls_snapshot: Option<veil_win32::ControlsSnapshot>,
        resolved_weather: Option<veil_stats::AssistantWeatherResolution>,
        pre_executed_os_actions: Option<Vec<PreExecutedOsAction>>,
    },
    ControlsTabVisibilityChanged(bool),
    ControlsSyncTick,
    ControlsFastSnapshotLoaded(veil_win32::FastControlsSnapshot),
    ControlsRadiosLoaded {
        wifi: Option<bool>,
        bluetooth: Option<bool>,
        brightness_fallback: Option<u8>,
    },
    ControlsSetBrightness(u8),
    ControlsBrightnessFailed(String),
    ControlsSetVolume(u8),
    ControlsToggleWifi,
    ControlsToggleBluetooth,
    ControlsToggleNightLight,
    ControlsToggleFocus,
    ControlsSetPowerMode(i32),
    ControlsActionResult {
        error: Option<String>,
        wifi: Option<bool>,
        bluetooth: Option<bool>,
        night_light: Option<bool>,
        focus: Option<bool>,
        power_mode: Option<veil_core::PowerMode>,
    },
    ControlsClearError,
    AudioTabVisibilityChanged(bool),
    AudioDevicesLoaded {
        speakers: Vec<veil_audio::AudioDeviceInfo>,
        mics: Vec<veil_audio::AudioDeviceInfo>,
    },
    AudioSelectSpeaker(String),
    AudioSelectMic(String),
    AudioDeviceSwitched(Result<String, String>),
    AudioMicPeakSampled(f32),
    AudioTestSpeaker,
    AudioTestMic,
    AudioLoopbackResult(Result<bool, String>),
    AudioOpenCamera,
    AudioClearFeedback,
    QuickLinkOpen(String),
    QuickLinkAdd {
        title: String,
        url: String,
    },
    QuickLinkRemove(String),
    NotificationsTabVisibilityChanged(bool),
    NotificationDismiss(u64),
    NotificationsClearAll,
    AssistantToggleEnabled,
    AssistantModeChanged(i32),
    AssistantPresetChanged(i32),
    AssistantScanModels {
        base_url: String,
        api_key: String,
    },
    AssistantModelsScanned {
        scan_id: u64,
        result: Result<Vec<String>, String>,
    },
    AssistantModelFilterChanged(String),
    AssistantSaveConfig {
        base_url: String,
        model: String,
        api_key: String,
    },
    AssistantSaveAndTest {
        base_url: String,
        model: String,
        api_key: String,
    },
    AssistantClearApiKey,
    AssistantTestConfig {
        base_url: String,
        model: String,
        api_key: String,
    },
    AssistantTestCompleted {
        test_id: u64,
        result: AssistantTestResult,
    },
    VoiceEventReceived(veil_voice::VoiceEvent),
    VoiceEngineSynced {
        generation: u64,
        status_target: VoiceSyncStatusTarget,
        pre_message: Option<String>,
        result: Result<Option<VoiceSyncPayload>, String>,
    },
    VoiceManualTriggerPressed,
    VoiceClearRejectedPill,
    VoiceToggleEnabled,
    VoiceToggleHotkey,
    VoiceToggleCopilotKey,
    VoiceToggleCopilotSuppressHook,
    FullscreenActiveChanged(bool),
    GameStripActiveChanged(bool),
    VoiceDownloadPack,
    VoicePackProgress {
        file: String,
        progress: f32,
    },
    VoicePackCompleted(Result<(), String>),
    VoiceSetWakewordThreshold(i32),
    VoiceToggleSpeakerLock,
    VoiceSetSpeakerThreshold(i32),
    VoiceEnrollStart,
    VoiceEnrollToggleRecord,
    VoiceEnrollCancel,
    VoiceEnrollCompleted(Result<(), String>),
    VoiceDeleteVoiceprint,
    VoiceSttSave {
        base_url: String,
        model: String,
        api_key: String,
    },
    VoiceSttClearKey,
    VoiceSttModeChanged(i32),
    VoiceSttProviderChanged(i32),
    VoiceLocalSttDownload,
    VoiceLocalSttDownloadProgress(veil_voice::stt::LocalWhisperDownloadProgress),
    VoiceLocalSttDownloadCompleted(Result<(), String>),
    VoiceLocalSttDownloadCancel,
    VoiceLocalSttModelChanged(i32),
    VoiceLocalSttIdleTimeoutChanged(i32),
    VoiceLocalSttRemove,
    LocalLlmDownload,
    LocalLlmDownloadProgress(veil_stats::LocalLlmDownloadProgress),
    LocalLlmDownloadCompleted(Result<(), String>),
    LocalLlmDownloadCancel,
    LocalLlmPickGguf,
    LocalLlmGgufPicked(PathBuf),
    LocalLlmToggleUnloadOnGame,
    LocalLlmIdleTimeoutChanged(i32),
    LocalLlmRemove,
}

impl TrayUiMessage {
    /// Short static label used for 16ms frame-budget telemetry warnings.
    pub fn kind_name(&self) -> &'static str {
        match self {
            Self::MenuClicked(_) => "MenuClicked",
            Self::DeckRunningChanged(_) => "DeckRunningChanged",
            Self::SyncAnimations => "SyncAnimations",
            Self::SyncLiquidBackdrop => "SyncLiquidBackdrop",
            Self::GpuDeviceReset(_) => "GpuDeviceReset",
            Self::SyncMonitors => "SyncMonitors",
            Self::AlbumAccentChanged(_) => "AlbumAccentChanged",
            Self::OpenSettings => "OpenSettings",
            Self::CloseSettings => "CloseSettings",
            Self::DropSettings(_) => "DropSettings",
            Self::SettingsToggleAutostart => "SettingsToggleAutostart",
            Self::SettingsToggleHideFullscreen => "SettingsToggleHideFullscreen",
            Self::SettingsToggleGameStrip => "SettingsToggleGameStrip",
            Self::SettingsSelectMonitor(_) => "SettingsSelectMonitor",
            Self::SettingsSelectMicHotkey(_) => "SettingsSelectMicHotkey",
            Self::SettingsSetTopMarginPx(_) => "SettingsSetTopMarginPx",
            Self::SettingsSetCornerStyle(_) => "SettingsSetCornerStyle",
            Self::SettingsSetSurface(_) => "SettingsSetSurface",
            Self::SettingsSetLiquidTransparency(_) => "SettingsSetLiquidTransparency",
            Self::FlushLiquidTransparencyConfig => "FlushLiquidTransparencyConfig",
            Self::SettingsSetAccentMode(_) => "SettingsSetAccentMode",
            Self::SettingsSetCustomAccentHsv { .. } => "SettingsSetCustomAccentHsv",
            Self::SettingsSetIdleDisplay(_) => "SettingsSetIdleDisplay",
            Self::SettingsSetEyeStyle(_) => "SettingsSetEyeStyle",
            Self::SettingsSetIdleFont(_) => "SettingsSetIdleFont",
            Self::SettingsSearchWeatherLocations(_) => "SettingsSearchWeatherLocations",
            Self::WeatherLocationsFound { .. } => "WeatherLocationsFound",
            Self::SettingsSelectWeatherLocation(_) => "SettingsSelectWeatherLocation",
            Self::SettingsToggleMetric(_) => "SettingsToggleMetric",
            Self::SettingsAddGameProcess(_) => "SettingsAddGameProcess",
            Self::SettingsRemoveGameProcess(_) => "SettingsRemoveGameProcess",
            Self::SettingsOpenConfig => "SettingsOpenConfig",
            Self::ClipboardItemsUpdated(_) => "ClipboardItemsUpdated",
            Self::ClipboardThumbsDecoded { .. } => "ClipboardThumbsDecoded",
            Self::ClipboardSetFilter(_) => "ClipboardSetFilter",
            Self::ShelfItemsUpdated(_) => "ShelfItemsUpdated",
            Self::ShelfThumbsDecoded(_) => "ShelfThumbsDecoded",
            Self::TogglePhoneShare => "TogglePhoneShare",
            Self::ClosePhoneShare => "ClosePhoneShare",
            Self::DropPhoneShare(_) => "DropPhoneShare",
            Self::LauncherSlotClicked(_) => "LauncherSlotClicked",
            Self::LauncherSlotPicked { .. } => "LauncherSlotPicked",
            Self::LauncherIconsLoaded(_) => "LauncherIconsLoaded",
            Self::LauncherSlotRemove(_) => "LauncherSlotRemove",
            Self::LauncherScreenshot => "LauncherScreenshot",
            Self::LauncherSnip => "LauncherSnip",
            Self::LauncherRecord => "LauncherRecord",
            Self::ColdStartWarmed { .. } => "ColdStartWarmed",
            Self::WidgetsTabVisibilityChanged(_) => "WidgetsTabVisibilityChanged",
            Self::PowerStatusChanged => "PowerStatusChanged",
            Self::PowerInfoLoaded(_) => "PowerInfoLoaded",
            Self::WidgetTodoAdd(_) => "WidgetTodoAdd",
            Self::WidgetTodoToggle(_) => "WidgetTodoToggle",
            Self::WidgetTodoDelete(_) => "WidgetTodoDelete",
            Self::WidgetTimerToggle(_) => "WidgetTimerToggle",
            Self::WidgetTimerReset(_) => "WidgetTimerReset",
            Self::WidgetTimerAddSecs { .. } => "WidgetTimerAddSecs",
            Self::WidgetTimerTick => "WidgetTimerTick",
            Self::WidgetStatsTick => "WidgetStatsTick",
            Self::WidgetStatsLoaded(_) => "WidgetStatsLoaded",
            Self::PickWidgetPhoto(_) => "PickWidgetPhoto",
            Self::WidgetPhotoPicked { .. } => "WidgetPhotoPicked",
            Self::ClearWidgetPhoto(_) => "ClearWidgetPhoto",
            Self::SyncSettingsPreviewClock => "SyncSettingsPreviewClock",
            Self::SyncSettingsPreviewWeather => "SyncSettingsPreviewWeather",
            Self::SettingsCategoryChanged(_) => "SettingsCategoryChanged",
            Self::SettingsSetWidgetSlot { .. } => "SettingsSetWidgetSlot",
            Self::SettingsSetWorldClockPreset { .. } => "SettingsSetWorldClockPreset",
            Self::SettingsSetWidgetTimerDefault { .. } => "SettingsSetWidgetTimerDefault",
            Self::CheckForUpdates => "CheckForUpdates",
            Self::UpdateCheckCompleted(_) => "UpdateCheckCompleted",
            Self::InstallLatestUpdate => "InstallLatestUpdate",
            Self::UpdateInstallerReady(_) => "UpdateInstallerReady",
            Self::UpdateInstallFailed(_) => "UpdateInstallFailed",
            Self::OpenReleasePage => "OpenReleasePage",
            Self::AssistantSubmit(_) => "AssistantSubmit",
            Self::AssistantSubmitFromVoice(_) => "AssistantSubmitFromVoice",
            Self::AssistantAnswerHoverChanged(_) => "AssistantAnswerHoverChanged",
            Self::AssistantAnswerAutoClose => "AssistantAnswerAutoClose",
            Self::AssistantAnswerDismiss => "AssistantAnswerDismiss",
            Self::AssistantCancelRequested => "AssistantCancelRequested",
            Self::FollowUpListenTimedOut => "FollowUpListenTimedOut",
            Self::EyeMoodResetToIdle => "EyeMoodResetToIdle",
            Self::EyeErrorAnimFinished => "EyeErrorAnimFinished",
            Self::EyeIdleBlinkTick => "EyeIdleBlinkTick",
            Self::AssistantCompleted { .. } => "AssistantCompleted",
            Self::ControlsTabVisibilityChanged(_) => "ControlsTabVisibilityChanged",
            Self::ControlsSyncTick => "ControlsSyncTick",
            Self::ControlsFastSnapshotLoaded(_) => "ControlsFastSnapshotLoaded",
            Self::ControlsRadiosLoaded { .. } => "ControlsRadiosLoaded",
            Self::ControlsSetBrightness(_) => "ControlsSetBrightness",
            Self::ControlsBrightnessFailed(_) => "ControlsBrightnessFailed",
            Self::ControlsSetVolume(_) => "ControlsSetVolume",
            Self::ControlsToggleWifi => "ControlsToggleWifi",
            Self::ControlsToggleBluetooth => "ControlsToggleBluetooth",
            Self::ControlsToggleNightLight => "ControlsToggleNightLight",
            Self::ControlsToggleFocus => "ControlsToggleFocus",
            Self::ControlsSetPowerMode(_) => "ControlsSetPowerMode",
            Self::ControlsActionResult { .. } => "ControlsActionResult",
            Self::ControlsClearError => "ControlsClearError",
            Self::AudioTabVisibilityChanged(_) => "AudioTabVisibilityChanged",
            Self::AudioDevicesLoaded { .. } => "AudioDevicesLoaded",
            Self::AudioSelectSpeaker(_) => "AudioSelectSpeaker",
            Self::AudioSelectMic(_) => "AudioSelectMic",
            Self::AudioDeviceSwitched(_) => "AudioDeviceSwitched",
            Self::AudioMicPeakSampled(_) => "AudioMicPeakSampled",
            Self::AudioTestSpeaker => "AudioTestSpeaker",
            Self::AudioTestMic => "AudioTestMic",
            Self::AudioLoopbackResult(_) => "AudioLoopbackResult",
            Self::AudioOpenCamera => "AudioOpenCamera",
            Self::AudioClearFeedback => "AudioClearFeedback",
            Self::QuickLinkOpen(_) => "QuickLinkOpen",
            Self::QuickLinkAdd { .. } => "QuickLinkAdd",
            Self::QuickLinkRemove(_) => "QuickLinkRemove",
            Self::NotificationsTabVisibilityChanged(_) => "NotificationsTabVisibilityChanged",
            Self::NotificationDismiss(_) => "NotificationDismiss",
            Self::NotificationsClearAll => "NotificationsClearAll",
            Self::AssistantToggleEnabled => "AssistantToggleEnabled",
            Self::AssistantModeChanged(_) => "AssistantModeChanged",
            Self::AssistantPresetChanged(_) => "AssistantPresetChanged",
            Self::AssistantScanModels { .. } => "AssistantScanModels",
            Self::AssistantModelsScanned { .. } => "AssistantModelsScanned",
            Self::AssistantModelFilterChanged(_) => "AssistantModelFilterChanged",
            Self::AssistantSaveConfig { .. } => "AssistantSaveConfig",
            Self::AssistantSaveAndTest { .. } => "AssistantSaveAndTest",
            Self::AssistantClearApiKey => "AssistantClearApiKey",
            Self::AssistantTestConfig { .. } => "AssistantTestConfig",
            Self::AssistantTestCompleted { .. } => "AssistantTestCompleted",
            Self::VoiceEventReceived(_) => "VoiceEventReceived",
            Self::VoiceEngineSynced { .. } => "VoiceEngineSynced",
            Self::VoiceManualTriggerPressed => "VoiceManualTriggerPressed",
            Self::VoiceClearRejectedPill => "VoiceClearRejectedPill",
            Self::VoiceToggleEnabled => "VoiceToggleEnabled",
            Self::VoiceToggleHotkey => "VoiceToggleHotkey",
            Self::VoiceToggleCopilotKey => "VoiceToggleCopilotKey",
            Self::VoiceToggleCopilotSuppressHook => "VoiceToggleCopilotSuppressHook",
            Self::FullscreenActiveChanged(_) => "FullscreenActiveChanged",
            Self::GameStripActiveChanged(_) => "GameStripActiveChanged",
            Self::VoiceDownloadPack => "VoiceDownloadPack",
            Self::VoicePackProgress { .. } => "VoicePackProgress",
            Self::VoicePackCompleted(_) => "VoicePackCompleted",
            Self::VoiceSetWakewordThreshold(_) => "VoiceSetWakewordThreshold",
            Self::VoiceToggleSpeakerLock => "VoiceToggleSpeakerLock",
            Self::VoiceSetSpeakerThreshold(_) => "VoiceSetSpeakerThreshold",
            Self::VoiceEnrollStart => "VoiceEnrollStart",
            Self::VoiceEnrollToggleRecord => "VoiceEnrollToggleRecord",
            Self::VoiceEnrollCancel => "VoiceEnrollCancel",
            Self::VoiceEnrollCompleted(_) => "VoiceEnrollCompleted",
            Self::VoiceDeleteVoiceprint => "VoiceDeleteVoiceprint",
            Self::VoiceSttSave { .. } => "VoiceSttSave",
            Self::VoiceSttClearKey => "VoiceSttClearKey",
            Self::VoiceSttModeChanged(_) => "VoiceSttModeChanged",
            Self::VoiceSttProviderChanged(_) => "VoiceSttProviderChanged",
            Self::VoiceLocalSttDownload => "VoiceLocalSttDownload",
            Self::VoiceLocalSttDownloadProgress(_) => "VoiceLocalSttDownloadProgress",
            Self::VoiceLocalSttDownloadCompleted(_) => "VoiceLocalSttDownloadCompleted",
            Self::VoiceLocalSttDownloadCancel => "VoiceLocalSttDownloadCancel",
            Self::VoiceLocalSttModelChanged(_) => "VoiceLocalSttModelChanged",
            Self::VoiceLocalSttIdleTimeoutChanged(_) => "VoiceLocalSttIdleTimeoutChanged",
            Self::VoiceLocalSttRemove => "VoiceLocalSttRemove",
            Self::LocalLlmDownload => "LocalLlmDownload",
            Self::LocalLlmDownloadProgress(_) => "LocalLlmDownloadProgress",
            Self::LocalLlmDownloadCompleted(_) => "LocalLlmDownloadCompleted",
            Self::LocalLlmDownloadCancel => "LocalLlmDownloadCancel",
            Self::LocalLlmPickGguf => "LocalLlmPickGguf",
            Self::LocalLlmGgufPicked(_) => "LocalLlmGgufPicked",
            Self::LocalLlmToggleUnloadOnGame => "LocalLlmToggleUnloadOnGame",
            Self::LocalLlmIdleTimeoutChanged(_) => "LocalLlmIdleTimeoutChanged",
            Self::LocalLlmRemove => "LocalLlmRemove",
        }
    }
}

/// Errors emitted while constructing the embedded system tray icon and menu.
#[derive(Debug, Error)]
pub enum TrayError {
    #[error("failed to create RGBA tray icon: {0}")]
    Icon(#[from] tray_icon::BadIcon),

    #[error("failed to build tray context menu: {0}")]
    Menu(#[from] tray_icon::menu::Error),

    #[error("failed to register system tray icon: {0}")]
    Build(#[from] tray_icon::Error),
}

/// Windows system tray icon and right-click context menu owned strictly by the STA UI thread.
pub struct SystemTray {
    _tray_icon: TrayIcon,
    mic_item: MenuItem,
    deck_item: MenuItem,
    autostart_item: CheckMenuItem,
    deck_running: bool,
}

/// Formats the dynamic system tray label for toggling microphone mute.
pub fn format_mic_menu_label(active_hotkey: Option<&str>) -> String {
    match active_hotkey {
        Some(label) if !label.trim().is_empty() => {
            format!("Mikrofonu Sustur / Aç ({label})")
        }
        _ => "Mikrofonu Sustur / Aç".to_owned(),
    }
}

impl SystemTray {
    /// Builds the VeilX tray icon from the embedded `veilx.ico` asset (falling back to the
    /// procedural 32x32 RGBA pill icon if decoding fails) and attaches the right-click menu.
    pub fn new(autostart_checked: bool, active_mic_hotkey: Option<&str>) -> Result<Self, TrayError> {
        let icon = Icon::from_rgba(load_tray_icon_rgba(), ICON_SIZE, ICON_SIZE)?;

        let toggle_item =
            MenuItem::with_id(ID_TOGGLE_VISIBILITY, "Göster / Gizle", true, None);
        let game_strip_item =
            MenuItem::with_id(ID_TOGGLE_GAME_STRIP, "Game Strip Önizleme", true, None);
        let mic_label = format_mic_menu_label(active_mic_hotkey);
        let mic_item = MenuItem::with_id(ID_TOGGLE_MIC, mic_label, true, None);
        let deck_item = MenuItem::with_id(ID_TOGGLE_DECK, "PC Deck Başlat", true, None);
        let sep_top = PredefinedMenuItem::separator();
        let settings_item = MenuItem::with_id(ID_OPEN_SETTINGS, "Ayarlar...", true, None);
        let autostart_item = CheckMenuItem::with_id(
            ID_AUTOSTART,
            "Windows ile Başlat",
            true,
            autostart_checked,
            None,
        );
        let open_config_item =
            MenuItem::with_id(ID_OPEN_CONFIG, "Ayar Klasörünü Aç", true, None);
        let sep_bottom = PredefinedMenuItem::separator();
        let quit_item = MenuItem::with_id(ID_QUIT, "Çıkış", true, None);

        let menu = Menu::new();
        menu.append(&toggle_item)?;
        menu.append(&game_strip_item)?;
        menu.append(&mic_item)?;
        menu.append(&deck_item)?;
        menu.append(&sep_top)?;
        menu.append(&settings_item)?;
        menu.append(&autostart_item)?;
        menu.append(&open_config_item)?;
        menu.append(&sep_bottom)?;
        menu.append(&quit_item)?;

        let tray_icon = TrayIconBuilder::new()
            .with_tooltip("VeilX")
            .with_icon(icon)
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .build()?;

        Ok(Self {
            _tray_icon: tray_icon,
            mic_item,
            deck_item,
            autostart_item,
            deck_running: false,
        })
    }

    /// Updates the dynamic microphone hotkey label shown in the tray context menu.
    pub fn set_mic_hotkey_label(&mut self, active_hotkey: Option<&str>) {
        self.mic_item.set_text(format_mic_menu_label(active_hotkey));
    }

    /// Updates the cached PC Deck state and synchronizes the tray menu item label.
    pub fn set_deck_running(&mut self, running: bool) {
        self.deck_running = running;
        self.deck_item.set_text(if running {
            "PC Deck Durdur"
        } else {
            "PC Deck Başlat"
        });
    }

    /// Returns whether PC Deck is currently known to be running.
    pub const fn is_deck_running(&self) -> bool {
        self.deck_running
    }

    /// Reads the current checked state of the "Windows ile Başlat" menu item.
    pub fn is_autostart_checked(&self) -> bool {
        self.autostart_item.is_checked()
    }

    /// Sets the checked state of the "Windows ile Başlat" menu item.
    pub fn set_autostart_checked(&self, checked: bool) {
        self.autostart_item.set_checked(checked);
    }
}

/// Decodes the embedded `assets/veilx.ico` into a crisp 32x32 RGBA buffer for the system tray,
/// falling back cleanly to [`build_tray_icon_rgba`] if decoding fails.
pub fn load_tray_icon_rgba() -> Vec<u8> {
    if let Ok(decoded) = image::load_from_memory_with_format(VEILX_ICO_BYTES, image::ImageFormat::Ico)
    {
        let resized = if decoded.width() == ICON_SIZE && decoded.height() == ICON_SIZE {
            decoded.into_rgba8()
        } else {
            decoded
                .resize_exact(ICON_SIZE, ICON_SIZE, image::imageops::FilterType::Lanczos3)
                .into_rgba8()
        };
        let raw = resized.into_raw();
        if raw.len() == (ICON_SIZE as usize) * (ICON_SIZE as usize) * 4 {
            return raw;
        }
    }
    build_tray_icon_rgba()
}

/// Generates an embedded 32x32 RGBA pixel buffer representing a minimalist obsidian
/// fallback tray icon if `veilx.ico` decoding is unavailable.
pub fn build_tray_icon_rgba() -> Vec<u8> {
    let size = ICON_SIZE as usize;
    let mut buf = vec![0u8; size * size * 4];

    // Centered pill bounds: x in [2..30), y in [9..23) -> 28x14 pill with radius 7.
    let min_x = 2.0_f32;
    let max_x = 30.0_f32;
    let min_y = 9.0_f32;
    let max_y = 23.0_f32;
    let radius = 7.0_f32;

    for y in 0..size {
        for x in 0..size {
            let px = x as f32 + 0.5;
            let py = y as f32 + 0.5;

            let inner_l = min_x + radius;
            let inner_r = max_x - radius;
            let inner_t = min_y + radius;
            let inner_b = max_y - radius;

            let clamped_x = px.clamp(inner_l, inner_r);
            let clamped_y = py.clamp(inner_t, inner_b);
            let dist = ((px - clamped_x).powi(2) + (py - clamped_y).powi(2)).sqrt() - radius;

            let idx = (y * size + x) * 4;
            if dist <= 0.6 {
                // Smooth anti-aliased edge
                let coverage = (0.6 - dist).clamp(0.0, 1.0);
                // Crisp #FFFFFFB8 rim within outer ~1.5px of pill border
                if dist > -1.3 {
                    let alpha = (coverage * 210.0).round() as u8;
                    buf[idx] = 240;
                    buf[idx + 1] = 240;
                    buf[idx + 2] = 245;
                    buf[idx + 3] = alpha;
                } else {
                    // Subtle green accent dot on the right half of the pill
                    let dot_dx = px - 22.5;
                    let dot_dy = py - 16.0;
                    let dot_dist = (dot_dx * dot_dx + dot_dy * dot_dy).sqrt();
                    if dot_dist <= 2.3 {
                        buf[idx] = 48;
                        buf[idx + 1] = 209;
                        buf[idx + 2] = 88;
                        buf[idx + 3] = 255;
                    } else {
                        buf[idx] = 10;
                        buf[idx + 1] = 10;
                        buf[idx + 2] = 14;
                        buf[idx + 3] = 245;
                    }
                }
            }
        }
    }

    buf
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_tray_icon_rgba_builds_valid_32x32_icon() {
        let rgba = build_tray_icon_rgba();
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Top-left corner pixel must remain fully transparent.
        assert_eq!(rgba[3], 0);
        // Center pixel inside pill interior must be opaque dark obsidian.
        let center_idx = (16 * 32 + 12) * 4;
        assert!(rgba[center_idx + 3] > 200);
        assert!(Icon::from_rgba(rgba, ICON_SIZE, ICON_SIZE).is_ok());

        let ico_rgba = load_tray_icon_rgba();
        assert_eq!(ico_rgba.len(), 32 * 32 * 4);
        assert!(Icon::from_rgba(ico_rgba, ICON_SIZE, ICON_SIZE).is_ok());
    }

    #[test]
    fn formats_mic_menu_label_with_and_without_hotkey() {
        assert_eq!(
            format_mic_menu_label(Some("Alt+Shift+M")),
            "Mikrofonu Sustur / Aç (Alt+Shift+M)"
        );
        assert_eq!(format_mic_menu_label(None), "Mikrofonu Sustur / Aç");
        assert_eq!(format_mic_menu_label(Some("   ")), "Mikrofonu Sustur / Aç");
    }
}
