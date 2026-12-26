use serde::{Deserialize, Serialize};

use crate::audio::{AudioState, MicState};
use crate::clipboard::ClipboardItem;
use crate::config::{AppConfig, WeatherSnapshot};
use crate::deck::DeckSessionInfo;
use crate::media::{MediaMetadata, MediaPlaybackStatus, MediaThumbnail, MediaTimeline};
use crate::monitor::MonitorInfo;
use crate::shelf::ShelfItem;
use crate::state::{ActiveTab, PillKind};
use crate::stats::HardwareStats;
use crate::timer::TimerState;

/// Windows system overlay / screen-snipping executables that must NEVER trigger fullscreen
/// hiding or `GameStrip` (so `Win+Shift+S`, Start Menu, Search, etc. keep VeilX visible).
pub const FULLSCREEN_IGNORED_PROCESSES: [&str; 6] = [
    "screenclippinghost.exe",
    "snippingtool.exe",
    "shellexperiencehost.exe",
    "searchhost.exe",
    "startmenuexperiencehost.exe",
    "lockapp.exe",
];

/// Returns `true` when a foreground window belonging to `exe_path_or_name` / `window_class`
/// is a Windows system overlay or screen-clipping tool that must NOT be counted as a
/// fullscreen application.
pub fn is_fullscreen_ignored_overlay(
    exe_path_or_name: Option<&str>,
    window_class: Option<&str>,
) -> bool {
    if let Some(cls) = window_class {
        if cls.trim().eq_ignore_ascii_case("ScreenClippingHost") {
            return true;
        }
    }

    let Some(raw_exe) = exe_path_or_name else {
        return false;
    };
    let normalized = raw_exe.trim().replace('/', "\\").to_ascii_lowercase();
    if normalized.is_empty() {
        return false;
    }
    let exe_name = normalized
        .rsplit('\\')
        .next()
        .unwrap_or(normalized.as_str());

    let is_ignored_proc = FULLSCREEN_IGNORED_PROCESSES.contains(&exe_name);
    if !is_ignored_proc {
        return false;
    }

    // Matches any window (including `Windows.UI.Core.CoreWindow`) owned by the ignored system processes.
    true
}

/// Returns `true` when a fullscreen foreground window should actually trigger VeilX fullscreen
/// handling (i.e. it is NOT an ignored Windows system / screen-snipping overlay).
pub fn should_trigger_fullscreen(
    exe_path_or_name: Option<&str>,
    window_class: Option<&str>,
) -> bool {
    !is_fullscreen_ignored_overlay(exe_path_or_name, window_class)
}

/// Classification of the active fullscreen foreground window on a monitor.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum FullscreenKind {
    /// No fullscreen window is currently active.
    #[default]
    None,
    /// Fullscreen non-game application (browser, video player, IDE, etc.) on `monitor_device`.
    NonGame { monitor_device: String },
    /// Fullscreen game identified by its OS process ID and display `monitor_device`.
    Game { pid: u32, monitor_device: String },
}

/// System and sensor events ingested by the central FSM and broadcast to listeners.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum IslandEvent {
    /// Cursor entered the top-center hover trigger region.
    HoverEnter,
    /// Cursor left the active hover region.
    HoverLeave,
    /// Fullscreen state or foreground process classification changed on the active monitor.
    FullscreenChanged(FullscreenKind),
    /// Monitor DPI for the overlay window changed (e.g., 96, 120, 144, 192).
    DpiChanged(u32),
    /// Active media track metadata changed.
    MediaUpdated(MediaMetadata),
    /// Active media playback status changed.
    MediaPlaybackChanged(MediaPlaybackStatus),
    /// Active media album artwork bytes changed (deduplicated by SHA-256 hash).
    MediaThumbnailUpdated(MediaThumbnail),
    /// Active media timeline (position/duration) updated.
    MediaTimelineUpdated(MediaTimeline),
    /// A supported file drag entered the overlay drop target.
    DragHoverStarted,
    /// An active file drag left the overlay drop target without dropping.
    DragHoverEnded,
    /// One or more files were dropped onto the shelf.
    ShelfFilesDropped(Vec<ShelfItem>),
    /// A single item was removed from the shelf.
    ShelfItemRemoved(u64),
    /// All items were cleared from the shelf.
    ShelfCleared,
    /// Local PC Deck HTTP/WebSocket server started and is accepting LAN connections.
    DeckStarted(DeckSessionInfo),
    /// Local PC Deck server stopped.
    DeckStopped,
    /// A LAN client connected to the PC Deck WebSocket (peer IP string).
    DeckClientConnected(String),
    /// A LAN client disconnected from the PC Deck WebSocket (peer IP string).
    DeckClientDisconnected(String),
    /// Default system audio output volume, mute state, or active device changed.
    AudioStateChanged(AudioState),
    /// Default system microphone availability, mute state, or active device changed.
    MicStateChanged(MicState),
    /// Request displaying the transient microphone status pill (`Pill(PillKind::Mic)`).
    MicToastRequested,
    /// Clear the transient microphone status pill after its display timeout expires.
    MicToastExpired,
    /// Host CPU/GPU/RAM/network/clock telemetry snapshot sampled while in `IslandState::GameStrip`.
    HardwareStatsUpdated(HardwareStats),
    /// Real-time FPS reading emitted by the ETW DXGI watcher for the active game PID (`None` when stale/unavailable).
    FpsUpdated(Option<u16>),
    /// Snapshot of persisted clipboard history items ordered by pinned first, then recency.
    ClipboardUpdated(Vec<ClipboardItem>),
    /// Active runtime configuration was updated live (e.g. from Settings UI or Tray).
    ConfigUpdated(Box<AppConfig>),
    /// Connected physical monitor list or DPI/geometry layout changed (`EnumDisplayMonitors`).
    MonitorsChanged(Vec<MonitorInfo>),
    /// The monitor hosting the active foreground window changed (`EVENT_SYSTEM_FOREGROUND`).
    ActiveMonitorChanged(String),
    /// Countdown timer state snapshot updated (`Idle`, `Running`, `Paused`, `Finished`).
    TimerStateChanged(TimerState),
    /// 1-second timer tick emitted strictly while `TimerPhase::Running`.
    TimerTick,
    /// Latest weather snapshot fetched for the idle `Collapsed` pill (`None` on error or unavailable).
    WeatherUpdated(Option<WeatherSnapshot>),
}

/// Explicit control commands sent to the central FSM.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[allow(clippy::large_enum_variant)]
pub enum IslandCommand {
    /// Switch the active tab (immediately reflected if currently expanded).
    SelectTab(ActiveTab),
    /// Explicitly expand the island, optionally selecting a tab.
    Expand(Option<ActiveTab>),
    /// Collapse the island back to its passive pill or idle state.
    Collapse,
    /// Explicitly hide the island until [`IslandCommand::Show`] is received.
    Hide,
    /// Clear user-hidden state and show the island (unless fullscreen is active).
    Show,
    /// Toggle between user-hidden ([`IslandState::Hidden`]) and visible (`Collapsed`/`Pill`).
    ToggleVisibility,
    /// Set or clear the active compact pill summary.
    SetPill(Option<PillKind>),
    /// Show or clear the transient voice assistant status pill (`Pill(PillKind::Voice)`).
    SetVoicePill(bool),
    /// Show or clear the medium split assistant answer card (`Pill(PillKind::AssistantAnswer)`).
    SetAssistantAnswerPill(bool),
    /// Activate or deactivate the drag-and-drop shelf state.
    SetDropZone(bool),
    /// Enable or disable the borderless game strip state.
    SetGameStrip(bool),
    /// Toggle desktop GameStrip preview mode between `GameStrip` and `Collapsed`/`Pill(Media)`.
    ToggleGameStripPreview,
    /// Toggle play/pause on the active system media session.
    MediaPlayPause,
    /// Skip to the next track on the active system media session.
    MediaNext,
    /// Skip to the previous track on the active system media session.
    MediaPrevious,
    /// Seek the active media session to the given position in milliseconds.
    MediaSeek(u64),
    /// Set the default Windows audio output master scalar volume (`0.0..=1.0`).
    SetMasterVolume(f32),
    /// Toggle mute on the default Windows audio output endpoint.
    ToggleMasterMute,
    /// Toggle mute on the default Windows microphone capture endpoint(s).
    ToggleMicMute,
    /// Initiate an OLE drag-out operation for the given shelf item IDs.
    ShelfStartDragOut(Vec<u64>),
    /// Remove a specific item from the shelf by ID.
    ShelfRemoveItem(u64),
    /// Remove all items from the shelf.
    ShelfClear,
    /// Write the clipboard item with the given ID back to the Windows clipboard.
    ClipboardCopyItem(i64),
    /// Toggle pinned status on the clipboard item with the given ID.
    ClipboardTogglePin(i64),
    /// Permanently delete the clipboard item with the given ID from SQLite storage.
    ClipboardDeleteItem(i64),
    /// Clear all unpinned clipboard history items while preserving pinned entries.
    ClipboardClearUnpinned,
    /// Configure countdown timer duration (`1..=10800` seconds) in `Idle` state without starting it.
    TimerSetDuration { duration_secs: u32 },
    /// Start or restart the countdown timer with the specified duration in seconds.
    TimerStart { duration_secs: u32 },
    /// Pause a running timer or resume a paused timer.
    TimerTogglePause,
    /// Reset the timer back to `Idle`.
    TimerReset,
    /// Acknowledge and clear a `Finished` timer back to `Idle`.
    TimerDismissFinished,
    /// Start the on-demand local PC Deck HTTP/WebSocket server.
    DeckStart,
    /// Stop the local PC Deck HTTP/WebSocket server.
    DeckStop,
    /// Request graceful shutdown of the state machine loop.
    Shutdown,
    /// Apply updated runtime configuration live without restarting the application.
    UpdateConfig(AppConfig),
    /// Request complete application exit from UI/tray controls.
    Quit,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignores_snipping_and_windows_system_overlays_for_fullscreen() {
        assert!(!should_trigger_fullscreen(
            Some(r"C:\Windows\SystemApps\MicrosoftWindows.Client.CBS_cw5n1h2txyewy\ScreenClippingHost.exe"),
            Some("ScreenClippingHost"),
        ));
        assert!(!should_trigger_fullscreen(
            Some(r"C:\Program Files\WindowsApps\Microsoft.ScreenSketch\SnippingTool.exe"),
            Some("Windows.UI.Core.CoreWindow"),
        ));
        assert!(!should_trigger_fullscreen(
            Some("ShellExperienceHost.exe"),
            Some("Windows.UI.Core.CoreWindow"),
        ));
        assert!(!should_trigger_fullscreen(
            Some("SearchHost.exe"),
            Some("Windows.UI.Core.CoreWindow"),
        ));
        assert!(!should_trigger_fullscreen(
            Some("StartMenuExperienceHost.exe"),
            Some("Windows.UI.Core.CoreWindow"),
        ));
        assert!(!should_trigger_fullscreen(Some("LockApp.exe"), None));

        // Class `ScreenClippingHost` alone is ignored even if process path lookup fails.
        assert!(!should_trigger_fullscreen(None, Some("ScreenClippingHost")));

        // `Windows.UI.Core.CoreWindow` for non-system apps/games MUST still trigger fullscreen.
        assert!(should_trigger_fullscreen(
            Some(r"C:\Program Files\WindowsApps\Minecraft\Minecraft.Windows.exe"),
            Some("Windows.UI.Core.CoreWindow"),
        ));
        assert!(should_trigger_fullscreen(
            None,
            Some("Windows.UI.Core.CoreWindow"),
        ));

        // Real fullscreen games and browsers trigger fullscreen normally.
        assert!(should_trigger_fullscreen(
            Some(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
            Some("Chrome_WidgetWin_1"),
        ));
        assert!(should_trigger_fullscreen(
            Some(r"D:\SteamLibrary\steamapps\common\EldenRing\eldenring.exe"),
            Some("ELDEN RING"),
        ));
    }
}
