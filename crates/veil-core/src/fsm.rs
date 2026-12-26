use std::path::PathBuf;

use tokio::sync::{broadcast, mpsc, watch};
use tracing::{debug, info, trace, warn};

use crate::audio::{AudioState, MicState};
use crate::clipboard::ClipboardItem;
use crate::config::{AppConfig, WeatherSnapshot};
use crate::deck::DeckSessionInfo;
use crate::error::CoreError;
use crate::event::{FullscreenKind, IslandCommand, IslandEvent};
use crate::media::{MediaMetadata, MediaPlaybackStatus, MediaTimeline};
use crate::monitor::{resolve_target_monitor, MonitorInfo, MonitorPreference};
use crate::shelf::ShelfItem;
use crate::state::{ActiveTab, IslandState, PillKind};
use crate::stats::HardwareStats;
use crate::timer::{TimerPhase, TimerState};

/// Standard Windows 100% scale DPI.
pub const DEFAULT_DPI: u32 = 96;

const DEFAULT_EVENT_CAPACITY: usize = 64;
const DEFAULT_COMMAND_CAPACITY: usize = 64;

/// Central finite state machine (FSM) governing all [`IslandState`] transitions.
///
/// State snapshots are published over a [`watch::Sender<IslandState>`] so renderers
/// always observe only the latest valid state, while incoming events and commands
/// are fanned out over [`broadcast::Sender`] channels.
pub struct StateMachine {
    state_tx: watch::Sender<IslandState>,
    event_tx: broadcast::Sender<IslandEvent>,
    command_broadcast_tx: broadcast::Sender<IslandCommand>,
    command_tx: mpsc::Sender<IslandCommand>,
    command_rx: mpsc::Receiver<IslandCommand>,
    active_tab: ActiveTab,
    active_pill: Option<PillKind>,
    media_metadata: Option<MediaMetadata>,
    media_playback_status: MediaPlaybackStatus,
    media_thumbnail_hash: Option<String>,
    media_timeline: Option<MediaTimeline>,
    shelf_items: Vec<ShelfItem>,
    shelf_tx: watch::Sender<Vec<ShelfItem>>,
    audio_tx: watch::Sender<AudioState>,
    mic_tx: watch::Sender<MicState>,
    stats_tx: watch::Sender<HardwareStats>,
    game_pid_tx: watch::Sender<Option<u32>>,
    clipboard_tx: watch::Sender<Vec<ClipboardItem>>,
    config_tx: watch::Sender<AppConfig>,
    timer_state: TimerState,
    timer_tx: watch::Sender<TimerState>,
    weather_tx: watch::Sender<Option<WeatherSnapshot>>,
    monitors_tx: watch::Sender<Vec<MonitorInfo>>,
    target_monitor_tx: watch::Sender<Option<MonitorInfo>>,
    active_monitor_device: Option<String>,
    monitor_preference: MonitorPreference,
    deck_session: Option<DeckSessionInfo>,
    fullscreen_kind: FullscreenKind,
    hide_in_fullscreen: bool,
    game_strip_in_fullscreen: bool,
    is_hovered: bool,
    user_hidden: bool,
    is_drop_zone: bool,
    is_mic_toast: bool,
    is_voice_pill: bool,
    is_assistant_answer: bool,
    is_game_strip: bool,
    dpi: u32,
    shutdown_requested: bool,
}

impl Default for StateMachine {
    fn default() -> Self {
        Self::new()
    }
}

impl StateMachine {
    /// Creates a new state machine initialized in [`IslandState::Collapsed`].
    pub fn new() -> Self {
        Self::with_capacity(DEFAULT_EVENT_CAPACITY, DEFAULT_COMMAND_CAPACITY)
    }

    /// Creates a new state machine configured from [`AppConfig`].
    pub fn with_config(config: &AppConfig) -> Self {
        let mut fsm = Self::new();
        fsm.active_tab = config.default_tab;
        let mut sanitized = config.clone();
        sanitized.sanitize();
        fsm.hide_in_fullscreen = sanitized.hide_in_fullscreen;
        fsm.game_strip_in_fullscreen = sanitized.game_strip_in_fullscreen;
        fsm.monitor_preference = sanitized.monitor_preference.clone();
        fsm.config_tx.send_replace(sanitized);
        fsm
    }

    /// Creates a new state machine with custom broadcast and command channel capacities.
    pub fn with_capacity(event_capacity: usize, command_capacity: usize) -> Self {
        let initial_state = IslandState::Collapsed;
        let (state_tx, _state_rx) = watch::channel(initial_state);
        let (event_tx, _event_rx) = broadcast::channel(event_capacity.max(1));
        let (command_broadcast_tx, _cmd_broadcast_rx) =
            broadcast::channel(command_capacity.max(1));
        let (command_tx, command_rx) = mpsc::channel(command_capacity.max(1));
        let (shelf_tx, _shelf_rx) = watch::channel(Vec::new());
        let (audio_tx, _audio_rx) = watch::channel(AudioState::default());
        let (mic_tx, _mic_rx) = watch::channel(MicState::default());
        let (stats_tx, _stats_rx) = watch::channel(HardwareStats::default());
        let (game_pid_tx, _game_pid_rx) = watch::channel(None);
        let (clipboard_tx, _clipboard_rx) = watch::channel(Vec::new());
        let (config_tx, _config_rx) = watch::channel(AppConfig::default());
        let (timer_tx, _timer_rx) = watch::channel(TimerState::default());
        let (weather_tx, _weather_rx) = watch::channel(None);
        let (monitors_tx, _monitors_rx) = watch::channel(Vec::new());
        let (target_monitor_tx, _target_monitor_rx) = watch::channel(None);

        Self {
            state_tx,
            event_tx,
            command_broadcast_tx,
            command_tx,
            command_rx,
            active_tab: ActiveTab::default(),
            active_pill: None,
            media_metadata: None,
            media_playback_status: MediaPlaybackStatus::Closed,
            media_thumbnail_hash: None,
            media_timeline: None,
            shelf_items: Vec::new(),
            shelf_tx,
            audio_tx,
            mic_tx,
            stats_tx,
            game_pid_tx,
            clipboard_tx,
            config_tx,
            timer_state: TimerState::default(),
            timer_tx,
            weather_tx,
            monitors_tx,
            target_monitor_tx,
            active_monitor_device: None,
            monitor_preference: MonitorPreference::Primary,
            deck_session: None,
            fullscreen_kind: FullscreenKind::None,
            hide_in_fullscreen: true,
            game_strip_in_fullscreen: true,
            is_hovered: false,
            user_hidden: false,
            is_drop_zone: false,
            is_mic_toast: false,
            is_voice_pill: false,
            is_assistant_answer: false,
            is_game_strip: false,
            dpi: DEFAULT_DPI,
            shutdown_requested: false,
        }
    }

    /// Returns a watch receiver for observing the latest [`IslandState`].
    pub fn subscribe_state(&self) -> watch::Receiver<IslandState> {
        self.state_tx.subscribe()
    }

    /// Returns a broadcast receiver for observing all processed [`IslandEvent`]s.
    pub fn subscribe_events(&self) -> broadcast::Receiver<IslandEvent> {
        self.event_tx.subscribe()
    }

    /// Returns a broadcast receiver for observing processed [`IslandCommand`]s.
    pub fn subscribe_commands(&self) -> broadcast::Receiver<IslandCommand> {
        self.command_broadcast_tx.subscribe()
    }

    /// Returns a cloneable sender for dispatching [`IslandCommand`]s to this FSM.
    pub fn command_sender(&self) -> mpsc::Sender<IslandCommand> {
        self.command_tx.clone()
    }

    /// Returns a watch receiver for observing the live shelf item list.
    pub fn subscribe_shelf(&self) -> watch::Receiver<Vec<ShelfItem>> {
        self.shelf_tx.subscribe()
    }

    /// Returns a watch receiver for observing the latest system [`AudioState`].
    pub fn subscribe_audio(&self) -> watch::Receiver<AudioState> {
        self.audio_tx.subscribe()
    }

    /// Returns a snapshot of the most recently observed system [`AudioState`].
    pub fn current_audio_state(&self) -> AudioState {
        self.audio_tx.borrow().clone()
    }

    /// Returns a watch receiver for observing the latest system [`MicState`].
    pub fn subscribe_mic(&self) -> watch::Receiver<MicState> {
        self.mic_tx.subscribe()
    }

    /// Returns a snapshot of the most recently observed system [`MicState`].
    pub fn current_mic_state(&self) -> MicState {
        self.mic_tx.borrow().clone()
    }

    /// Returns a watch receiver for observing the latest host [`HardwareStats`].
    pub fn subscribe_stats(&self) -> watch::Receiver<HardwareStats> {
        self.stats_tx.subscribe()
    }

    /// Returns a snapshot of the most recently observed host [`HardwareStats`].
    pub fn current_hardware_stats(&self) -> HardwareStats {
        self.stats_tx.borrow().clone()
    }

    /// Returns a watch receiver for observing the currently active fullscreen game PID, if any.
    pub fn subscribe_game_pid(&self) -> watch::Receiver<Option<u32>> {
        self.game_pid_tx.subscribe()
    }

    /// Returns the currently tracked fullscreen game PID, if any.
    pub fn current_game_pid(&self) -> Option<u32> {
        *self.game_pid_tx.borrow()
    }

    /// Returns a watch receiver for observing the live clipboard history list.
    pub fn subscribe_clipboard(&self) -> watch::Receiver<Vec<ClipboardItem>> {
        self.clipboard_tx.subscribe()
    }

    /// Returns a snapshot of the most recently published clipboard history items.
    pub fn current_clipboard_items(&self) -> Vec<ClipboardItem> {
        self.clipboard_tx.borrow().clone()
    }

    /// Returns a watch receiver for observing the latest weather snapshot for the idle pill.
    pub fn subscribe_weather(&self) -> watch::Receiver<Option<WeatherSnapshot>> {
        self.weather_tx.subscribe()
    }

    /// Returns a snapshot of the most recently published weather observation, if any.
    pub fn current_weather(&self) -> Option<WeatherSnapshot> {
        self.weather_tx.borrow().clone()
    }

    /// Returns a watch receiver for observing the active runtime [`AppConfig`].
    pub fn subscribe_config(&self) -> watch::Receiver<AppConfig> {
        self.config_tx.subscribe()
    }

    /// Returns a snapshot of the currently active runtime [`AppConfig`].
    pub fn current_config(&self) -> AppConfig {
        self.config_tx.borrow().clone()
    }

    /// Returns a watch receiver for observing countdown timer transitions.
    pub fn subscribe_timer(&self) -> watch::Receiver<TimerState> {
        self.timer_tx.subscribe()
    }

    /// Returns the most recently computed countdown [`TimerState`].
    pub const fn current_timer_state(&self) -> TimerState {
        self.timer_state
    }

    /// Returns a watch receiver for observing the connected physical monitors.
    pub fn subscribe_monitors(&self) -> watch::Receiver<Vec<MonitorInfo>> {
        self.monitors_tx.subscribe()
    }

    /// Returns a snapshot of the most recently reported physical monitors.
    pub fn current_monitors(&self) -> Vec<MonitorInfo> {
        self.monitors_tx.borrow().clone()
    }

    /// Returns a watch receiver for observing the currently resolved target [`MonitorInfo`].
    pub fn subscribe_target_monitor(&self) -> watch::Receiver<Option<MonitorInfo>> {
        self.target_monitor_tx.subscribe()
    }

    /// Returns a snapshot of the currently resolved target [`MonitorInfo`], if any.
    pub fn current_target_monitor(&self) -> Option<MonitorInfo> {
        self.target_monitor_tx.borrow().clone()
    }

    /// Returns the active PC Deck session metadata when the server is running.
    pub fn current_deck_session(&self) -> Option<&DeckSessionInfo> {
        self.deck_session.as_ref()
    }

    /// Returns a snapshot of the current [`IslandState`].
    pub fn current_state(&self) -> IslandState {
        self.state_tx.borrow().clone()
    }

    /// Returns the most recently observed media metadata, if any.
    pub fn current_media_metadata(&self) -> Option<&MediaMetadata> {
        self.media_metadata.as_ref()
    }

    /// Returns the current media playback status.
    pub const fn current_media_status(&self) -> MediaPlaybackStatus {
        self.media_playback_status
    }

    /// Returns the most recently observed media timeline snapshot, if any.
    pub const fn current_media_timeline(&self) -> Option<MediaTimeline> {
        self.media_timeline
    }

    /// Returns the items currently held on the drag-and-drop shelf.
    pub fn shelf_items(&self) -> &[ShelfItem] {
        &self.shelf_items
    }

    /// Resolves filesystem paths for the given shelf item IDs in requested order.
    pub fn shelf_paths_for_ids(&self, ids: &[u64]) -> Vec<PathBuf> {
        ids.iter()
            .filter_map(|id| {
                self.shelf_items
                    .iter()
                    .find(|item| item.id == *id)
                    .map(|item| item.path.clone())
            })
            .collect()
    }

    /// Returns the last known monitor DPI.
    pub const fn current_dpi(&self) -> u32 {
        self.dpi
    }

    /// Returns `true` if a shutdown command has been processed.
    pub const fn is_shutdown_requested(&self) -> bool {
        self.shutdown_requested
    }

    fn preferred_monitor(&self) -> Option<MonitorInfo> {
        let monitors = self.monitors_tx.borrow();
        resolve_target_monitor(
            &monitors,
            &self.monitor_preference,
            self.active_monitor_device.as_deref(),
        )
        .cloned()
    }

    fn compute_target_monitor(&self) -> Option<MonitorInfo> {
        if self.is_game_strip_by_fullscreen() {
            if let FullscreenKind::Game { monitor_device, .. } = &self.fullscreen_kind {
                if !monitor_device.is_empty() {
                    let monitors = self.monitors_tx.borrow();
                    if let Some(game_mon) = monitors
                        .iter()
                        .find(|mon| mon.device_name.eq_ignore_ascii_case(monitor_device))
                    {
                        return Some(game_mon.clone());
                    }
                }
            }
        }
        self.preferred_monitor()
    }

    fn sync_target_monitor(&self) {
        let next = self.compute_target_monitor();
        self.target_monitor_tx.send_if_modified(|current| {
            if *current != next {
                *current = next;
                true
            } else {
                false
            }
        });
    }

    fn is_fullscreen_on_anchored_monitor(&self, monitor_device: &str) -> bool {
        if monitor_device.is_empty() {
            return true;
        }
        match self.preferred_monitor() {
            Some(anchored) => anchored.device_name.eq_ignore_ascii_case(monitor_device),
            None => true,
        }
    }

    fn is_hidden_by_fullscreen(&self) -> bool {
        match &self.fullscreen_kind {
            FullscreenKind::None => false,
            FullscreenKind::NonGame { monitor_device } => {
                self.hide_in_fullscreen && self.is_fullscreen_on_anchored_monitor(monitor_device)
            }
            FullscreenKind::Game { monitor_device, .. } => {
                !self.game_strip_in_fullscreen
                    && self.hide_in_fullscreen
                    && self.is_fullscreen_on_anchored_monitor(monitor_device)
            }
        }
    }

    const fn is_game_strip_by_fullscreen(&self) -> bool {
        matches!(self.fullscreen_kind, FullscreenKind::Game { .. })
            && self.game_strip_in_fullscreen
    }

    fn is_fullscreen_suppressed(&self) -> bool {
        self.is_hidden_by_fullscreen() || self.is_game_strip_by_fullscreen()
    }

    fn update_game_pid(&self, next_pid: Option<u32>) {
        self.game_pid_tx.send_if_modified(|current| {
            if *current != next_pid {
                *current = next_pid;
                true
            } else {
                false
            }
        });
    }

    fn set_fps(&self, fps: Option<u16>) {
        self.stats_tx.send_if_modified(|current| {
            if current.fps != fps {
                current.fps = fps;
                true
            } else {
                false
            }
        });
    }

    fn set_timer_state(&mut self, next: TimerState) {
        self.timer_state = next;
        self.timer_tx.send_if_modified(|current| {
            if *current != next {
                *current = next;
                true
            } else {
                false
            }
        });
    }

    fn apply_config(&mut self, new_cfg: &AppConfig) -> AppConfig {
        let mut next = new_cfg.clone();
        next.sanitize();
        self.hide_in_fullscreen = next.hide_in_fullscreen;
        self.game_strip_in_fullscreen = next.game_strip_in_fullscreen;
        self.monitor_preference = next.monitor_preference.clone();
        // Preserve `self.active_tab` during live config edits so editing from the external
        // Settings window does not disrupt the currently selected island tab.
        let published = next.clone();
        self.config_tx.send_if_modified(|current| {
            if *current != next {
                *current = next;
                true
            } else {
                false
            }
        });
        self.sync_target_monitor();
        published
    }

    /// Processes a single [`IslandEvent`], updating state and broadcasting the event.
    pub fn handle_event(&mut self, event: IslandEvent) -> Result<IslandState, CoreError> {
        debug!(?event, "processing island event");

        match &event {
            IslandEvent::HoverEnter => {
                if !self.is_fullscreen_suppressed() && !self.user_hidden {
                    self.is_hovered = true;
                }
            }
            IslandEvent::HoverLeave => {
                self.is_hovered = false;
            }
            IslandEvent::FullscreenChanged(kind) => {
                let prev_pid = match &self.fullscreen_kind {
                    FullscreenKind::Game { pid, .. } => Some(*pid),
                    FullscreenKind::None | FullscreenKind::NonGame { .. } => None,
                };
                self.fullscreen_kind = kind.clone();
                match kind {
                    FullscreenKind::Game { pid, .. } => {
                        if self.is_fullscreen_suppressed() {
                            self.is_hovered = false;
                            self.is_drop_zone = false;
                            self.is_mic_toast = false;
                            self.is_assistant_answer = false;
                        }
                        if prev_pid != Some(*pid) {
                            self.set_fps(None);
                        }
                        self.update_game_pid(Some(*pid));
                    }
                    FullscreenKind::NonGame { .. } => {
                        if self.is_hidden_by_fullscreen() {
                            self.is_hovered = false;
                            self.is_drop_zone = false;
                            self.is_mic_toast = false;
                            self.is_assistant_answer = false;
                        }
                        self.update_game_pid(None);
                        self.set_fps(None);
                    }
                    FullscreenKind::None => {
                        self.update_game_pid(None);
                        self.set_fps(None);
                    }
                }
                self.sync_target_monitor();
            }
            IslandEvent::DpiChanged(new_dpi) => {
                if *new_dpi == 0 {
                    warn!("ignoring invalid DPI value 0");
                    return Err(CoreError::InvalidDpi(0));
                }
                self.dpi = *new_dpi;
                debug!(dpi = self.dpi, "updated island DPI");
            }
            IslandEvent::MediaUpdated(metadata) => {
                self.media_metadata = Some(metadata.clone());
                if metadata.thumbnail_hash.is_some() {
                    self.media_thumbnail_hash = metadata.thumbnail_hash.clone();
                }
            }
            IslandEvent::MediaPlaybackChanged(status) => {
                self.media_playback_status = *status;
                match status {
                    MediaPlaybackStatus::Playing => {
                        if self.active_pill.is_none() {
                            self.active_pill = Some(PillKind::Media);
                        }
                    }
                    MediaPlaybackStatus::Paused => {}
                    MediaPlaybackStatus::Stopped | MediaPlaybackStatus::Closed => {
                        if self.active_pill == Some(PillKind::Media) {
                            self.active_pill = None;
                        }
                        if *status == MediaPlaybackStatus::Closed {
                            self.media_metadata = None;
                            self.media_thumbnail_hash = None;
                            self.media_timeline = None;
                        }
                    }
                }
            }
            IslandEvent::MediaThumbnailUpdated(thumbnail) => {
                self.media_thumbnail_hash = Some(thumbnail.hash.clone());
                if let Some(metadata) = &mut self.media_metadata {
                    metadata.thumbnail_hash = Some(thumbnail.hash.clone());
                }
            }
            IslandEvent::MediaTimelineUpdated(timeline) => {
                self.media_timeline = Some(*timeline);
            }
            IslandEvent::DragHoverStarted => {
                if !self.is_fullscreen_suppressed() && !self.user_hidden {
                    self.is_drop_zone = true;
                }
            }
            IslandEvent::DragHoverEnded => {
                self.is_drop_zone = false;
            }
            IslandEvent::ShelfFilesDropped(items) => {
                self.is_drop_zone = false;
                let mut changed = false;
                for item in items {
                    if !self.shelf_items.iter().any(|existing| existing.id == item.id) {
                        self.shelf_items.push(item.clone());
                        changed = true;
                    }
                }
                if changed {
                    self.shelf_tx.send_replace(self.shelf_items.clone());
                }
                if !items.is_empty() && !self.is_fullscreen_suppressed() && !self.user_hidden {
                    self.active_tab = ActiveTab::Shelf;
                    self.is_hovered = true;
                }
            }
            IslandEvent::ShelfItemRemoved(id) => {
                let prev_len = self.shelf_items.len();
                self.shelf_items.retain(|item| item.id != *id);
                if self.shelf_items.len() != prev_len {
                    self.shelf_tx.send_replace(self.shelf_items.clone());
                }
            }
            IslandEvent::ShelfCleared => {
                if !self.shelf_items.is_empty() {
                    self.shelf_items.clear();
                    self.shelf_tx.send_replace(Vec::new());
                }
            }
            IslandEvent::DeckStarted(session) => {
                self.deck_session = Some(session.clone());
            }
            IslandEvent::DeckStopped => {
                self.deck_session = None;
            }
            IslandEvent::DeckClientConnected(peer) => {
                info!(%peer, "PC Deck client connected");
            }
            IslandEvent::DeckClientDisconnected(peer) => {
                info!(%peer, "PC Deck client disconnected");
            }
            IslandEvent::AudioStateChanged(audio) => {
                let normalized = AudioState::normalized(
                    audio.volume,
                    audio.muted,
                    audio.device_name.clone(),
                );
                self.audio_tx.send_if_modified(|current| {
                    if *current != normalized {
                        *current = normalized;
                        true
                    } else {
                        false
                    }
                });
            }
            IslandEvent::MicStateChanged(mic) => {
                let next_mic = mic.clone();
                self.mic_tx.send_if_modified(|current| {
                    if *current != next_mic {
                        *current = next_mic;
                        true
                    } else {
                        false
                    }
                });
            }
            IslandEvent::MicToastRequested => {
                if !self.is_fullscreen_suppressed()
                    && !self.user_hidden
                    && !self.is_hovered
                    && !self.is_drop_zone
                    && !self.is_game_strip
                {
                    self.is_mic_toast = true;
                }
            }
            IslandEvent::MicToastExpired => {
                self.is_mic_toast = false;
            }
            IslandEvent::HardwareStatsUpdated(stats) => {
                let mut normalized = stats.clone().normalized();
                // Preserve live ETW FPS when periodic sysinfo/NVML telemetry updates arrive with `fps: None`.
                if normalized.fps.is_none() {
                    normalized.fps = self.stats_tx.borrow().fps;
                }
                self.stats_tx.send_if_modified(|current| {
                    if *current != normalized {
                        *current = normalized;
                        true
                    } else {
                        false
                    }
                });
            }
            IslandEvent::FpsUpdated(fps) => {
                self.set_fps(*fps);
            }
            IslandEvent::ClipboardUpdated(items) => {
                let next_items = items.clone();
                self.clipboard_tx.send_if_modified(|current| {
                    if *current != next_items {
                        *current = next_items;
                        true
                    } else {
                        false
                    }
                });
            }
            IslandEvent::ConfigUpdated(cfg) => {
                self.apply_config(cfg);
            }
            IslandEvent::MonitorsChanged(monitors) => {
                let next_monitors = monitors.clone();
                self.monitors_tx.send_if_modified(|current| {
                    if *current != next_monitors {
                        *current = next_monitors;
                        true
                    } else {
                        false
                    }
                });
                self.sync_target_monitor();
            }
            IslandEvent::ActiveMonitorChanged(device) => {
                let trimmed = device.trim();
                self.active_monitor_device = if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_owned())
                };
                self.sync_target_monitor();
            }
            IslandEvent::TimerStateChanged(state) => {
                self.set_timer_state(*state);
            }
            IslandEvent::WeatherUpdated(snapshot) => {
                let next = snapshot.clone();
                self.weather_tx.send_if_modified(|current| {
                    if *current != next {
                        *current = next;
                        true
                    } else {
                        false
                    }
                });
            }
            IslandEvent::TimerTick => {
                if self.timer_state.phase == TimerPhase::Running {
                    let next = if self.timer_state.remaining_secs > 1 {
                        TimerState {
                            phase: TimerPhase::Running,
                            total_secs: self.timer_state.total_secs,
                            remaining_secs: self.timer_state.remaining_secs - 1,
                        }
                    } else {
                        TimerState {
                            phase: TimerPhase::Finished,
                            total_secs: self.timer_state.total_secs,
                            remaining_secs: 0,
                        }
                    };
                    self.set_timer_state(next);
                }
            }
        }

        let next_state = self.sync_state();
        self.broadcast_event(event);
        Ok(next_state)
    }

    /// Processes a single [`IslandCommand`], updates the published state, and
    /// broadcasts the command to subscribed adapters.
    pub fn handle_command(&mut self, command: IslandCommand) -> IslandState {
        debug!(?command, "processing island command");

        let mut derived_event: Option<IslandEvent> = None;

        match &command {
            IslandCommand::SelectTab(tab) => {
                self.active_tab = *tab;
            }
            IslandCommand::Expand(tab) => {
                if let Some(selected) = tab {
                    self.active_tab = *selected;
                }
                self.user_hidden = false;
                if !self.is_fullscreen_suppressed() {
                    self.is_hovered = true;
                }
            }
            IslandCommand::Collapse => {
                self.is_hovered = false;
                self.is_drop_zone = false;
            }
            IslandCommand::Hide => {
                self.user_hidden = true;
                self.is_hovered = false;
                self.is_drop_zone = false;
                self.is_mic_toast = false;
                self.is_assistant_answer = false;
            }
            IslandCommand::Show => {
                self.user_hidden = false;
            }
            IslandCommand::ToggleVisibility => {
                if self.user_hidden {
                    self.user_hidden = false;
                } else {
                    self.user_hidden = true;
                    self.is_hovered = false;
                    self.is_drop_zone = false;
                    self.is_mic_toast = false;
                    self.is_assistant_answer = false;
                }
            }
            IslandCommand::SetPill(pill) => {
                self.active_pill = pill.clone();
            }
            IslandCommand::SetDropZone(active) => {
                if !self.is_fullscreen_suppressed() && !self.user_hidden {
                    self.is_drop_zone = *active;
                } else if !*active {
                    self.is_drop_zone = false;
                }
            }
            IslandCommand::SetGameStrip(active) => {
                self.is_game_strip = *active;
            }
            IslandCommand::SetVoicePill(active) => {
                self.is_voice_pill = *active;
            }
            IslandCommand::SetAssistantAnswerPill(active) => {
                self.is_assistant_answer = *active;
            }
            IslandCommand::ToggleGameStripPreview => {
                if self.is_game_strip {
                    self.is_game_strip = false;
                } else {
                    self.user_hidden = false;
                    self.is_hovered = false;
                    self.is_drop_zone = false;
                    self.is_mic_toast = false;
                    self.is_game_strip = true;
                }
            }
            IslandCommand::MediaPlayPause
            | IslandCommand::MediaNext
            | IslandCommand::MediaPrevious
            | IslandCommand::MediaSeek(_)
            | IslandCommand::SetMasterVolume(_)
            | IslandCommand::ToggleMasterMute
            | IslandCommand::ToggleMicMute
            | IslandCommand::ShelfStartDragOut(_)
            | IslandCommand::ClipboardCopyItem(_)
            | IslandCommand::ClipboardTogglePin(_)
            | IslandCommand::ClipboardDeleteItem(_)
            | IslandCommand::ClipboardClearUnpinned
            | IslandCommand::DeckStart
            | IslandCommand::DeckStop => {}
            IslandCommand::ShelfRemoveItem(id) => {
                let prev_len = self.shelf_items.len();
                self.shelf_items.retain(|item| item.id != *id);
                if self.shelf_items.len() != prev_len {
                    self.shelf_tx.send_replace(self.shelf_items.clone());
                    derived_event = Some(IslandEvent::ShelfItemRemoved(*id));
                }
            }
            IslandCommand::ShelfClear => {
                if !self.shelf_items.is_empty() {
                    self.shelf_items.clear();
                    self.shelf_tx.send_replace(Vec::new());
                    derived_event = Some(IslandEvent::ShelfCleared);
                }
            }
            IslandCommand::UpdateConfig(new_cfg) => {
                let sanitized = self.apply_config(new_cfg);
                derived_event = Some(IslandEvent::ConfigUpdated(Box::new(sanitized)));
            }
            IslandCommand::TimerSetDuration { duration_secs } => {
                let mut next = self.timer_state;
                next.set_duration_secs(u64::from(*duration_secs));
                self.set_timer_state(next);
                derived_event = Some(IslandEvent::TimerStateChanged(next));
            }
            IslandCommand::TimerStart { duration_secs } => {
                if *duration_secs > 0 {
                    let clamped = (*duration_secs).clamp(1, crate::timer::MAX_TIMER_SECS);
                    let next = TimerState {
                        phase: TimerPhase::Running,
                        total_secs: clamped,
                        remaining_secs: clamped,
                    };
                    self.set_timer_state(next);
                    derived_event = Some(IslandEvent::TimerStateChanged(next));
                }
            }
            IslandCommand::TimerTogglePause => match self.timer_state.phase {
                TimerPhase::Running if self.timer_state.remaining_secs > 0 => {
                    let next = TimerState {
                        phase: TimerPhase::Paused,
                        ..self.timer_state
                    };
                    self.set_timer_state(next);
                    derived_event = Some(IslandEvent::TimerStateChanged(next));
                }
                TimerPhase::Paused if self.timer_state.remaining_secs > 0 => {
                    let next = TimerState {
                        phase: TimerPhase::Running,
                        ..self.timer_state
                    };
                    self.set_timer_state(next);
                    derived_event = Some(IslandEvent::TimerStateChanged(next));
                }
                _ => {}
            },
            IslandCommand::TimerReset | IslandCommand::TimerDismissFinished => {
                let idle = TimerState::default();
                if self.timer_state != idle {
                    self.set_timer_state(idle);
                    derived_event = Some(IslandEvent::TimerStateChanged(idle));
                }
            }
            IslandCommand::Shutdown | IslandCommand::Quit => {
                self.shutdown_requested = true;
            }
        }

        let next_state = self.sync_state();
        if let Some(event) = derived_event {
            self.broadcast_event(event);
        }
        self.broadcast_command(command);
        next_state
    }

    /// Drains all currently queued commands without blocking.
    pub fn drain_commands(&mut self) -> usize {
        let mut processed = 0;
        while let Ok(command) = self.command_rx.try_recv() {
            let _ = self.handle_command(command);
            processed += 1;
        }
        processed
    }

    /// Runs the asynchronous FSM event/command loop until [`IslandCommand::Shutdown`]
    /// is received or all input channels close.
    pub async fn run(mut self, mut event_rx: mpsc::Receiver<IslandEvent>) {
        info!(initial_state = ?self.current_state(), "starting island state machine loop");

        while !self.shutdown_requested {
            tokio::select! {
                maybe_event = event_rx.recv() => {
                    match maybe_event {
                        Some(event) => {
                            if let Err(err) = self.handle_event(event) {
                                warn!(error = %err, "event rejected by state machine");
                            }
                        }
                        None => {
                            info!("event input channel closed; stopping state machine loop");
                            break;
                        }
                    }
                }
                maybe_cmd = self.command_rx.recv() => {
                    match maybe_cmd {
                        Some(command) => {
                            let _ = self.handle_command(command);
                        }
                        None => {
                            info!("command channel closed; stopping state machine loop");
                            break;
                        }
                    }
                }
            }
        }

        info!("island state machine loop stopped");
    }

    fn compute_state(&self) -> IslandState {
        if self.user_hidden || self.is_hidden_by_fullscreen() {
            IslandState::Hidden
        } else if self.is_game_strip_by_fullscreen() {
            IslandState::GameStrip
        } else if self.is_drop_zone {
            IslandState::DropZone
        } else if self.is_hovered {
            IslandState::Expanded(self.active_tab)
        } else if self.is_game_strip {
            IslandState::GameStrip
        } else if self.is_mic_toast {
            IslandState::Pill(PillKind::Mic)
        } else if self.is_voice_pill {
            IslandState::Pill(PillKind::Voice)
        } else if self.is_assistant_answer {
            IslandState::Pill(PillKind::AssistantAnswer)
        } else if matches!(
            self.timer_state.phase,
            TimerPhase::Running | TimerPhase::Finished
        ) {
            IslandState::Pill(PillKind::Timer)
        } else if let Some(pill) = &self.active_pill {
            IslandState::Pill(pill.clone())
        } else {
            IslandState::Collapsed
        }
    }

    fn sync_state(&self) -> IslandState {
        let next_state = self.compute_state();
        let next_clone = next_state.clone();
        self.state_tx.send_if_modified(|current| {
            if *current != next_clone {
                debug!(from = ?current, to = ?next_clone, "island state transition");
                *current = next_clone;
                true
            } else {
                false
            }
        });
        next_state
    }

    fn broadcast_event(&self, event: IslandEvent) {
        if let Err(err) = self.event_tx.send(event) {
            trace!(?err, "no active broadcast subscribers for island event");
        }
    }

    fn broadcast_command(&self, command: IslandCommand) {
        if let Err(err) = self.command_broadcast_tx.send(command) {
            trace!(?err, "no active broadcast subscribers for island command");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::media::MediaThumbnail;

    fn sample_shelf_item(id: u64, name: &str) -> ShelfItem {
        ShelfItem {
            id,
            path: PathBuf::from(format!(r"C:\Temp\{name}")),
            file_name: name.to_owned(),
            size_bytes: 1024 * id,
            is_dir: false,
        }
    }

    #[test]
    fn collapsed_to_expanded_and_back_on_hover() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let state_rx = fsm.subscribe_state();

        assert_eq!(*state_rx.borrow(), IslandState::Collapsed);

        let expanded = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(expanded, IslandState::Expanded(ActiveTab::Media));
        assert_eq!(*state_rx.borrow(), IslandState::Expanded(ActiveTab::Media));

        let collapsed = fsm.handle_event(IslandEvent::HoverLeave)?;
        assert_eq!(collapsed, IslandState::Collapsed);
        assert_eq!(*state_rx.borrow(), IslandState::Collapsed);
        Ok(())
    }

    fn fsm_hide_in_fullscreen() -> StateMachine {
        StateMachine::with_config(&AppConfig {
            hide_in_fullscreen: true,
            game_strip_in_fullscreen: false,
            ..AppConfig::default()
        })
    }

    #[test]
    fn expanded_to_hidden_when_fullscreen_opens() -> Result<(), CoreError> {
        let mut fsm = fsm_hide_in_fullscreen();
        let state_rx = fsm.subscribe_state();

        let _ = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(*state_rx.borrow(), IslandState::Expanded(ActiveTab::Media));

        let hidden = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::NonGame {
            monitor_device: r"\\.\DISPLAY1".to_owned(),
        }))?;
        assert_eq!(hidden, IslandState::Hidden);
        assert_eq!(*state_rx.borrow(), IslandState::Hidden);

        // Hover events must not reveal the overlay while fullscreen is active.
        let still_hidden = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(still_hidden, IslandState::Hidden);

        // Exiting fullscreen restores the passive collapsed state.
        let restored = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?;
        assert_eq!(restored, IslandState::Collapsed);
        assert_eq!(*state_rx.borrow(), IslandState::Collapsed);
        Ok(())
    }

    #[test]
    fn pill_returns_after_hover_leave_and_fullscreen_exit() -> Result<(), CoreError> {
        let mut fsm = fsm_hide_in_fullscreen();

        let pill_state = fsm.handle_command(IslandCommand::SetPill(Some(PillKind::Media)));
        assert_eq!(pill_state, IslandState::Pill(PillKind::Media));

        let expanded = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(expanded, IslandState::Expanded(ActiveTab::Media));

        let back_to_pill = fsm.handle_event(IslandEvent::HoverLeave)?;
        assert_eq!(back_to_pill, IslandState::Pill(PillKind::Media));

        let hidden = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::NonGame {
            monitor_device: r"\\.\DISPLAY1".to_owned(),
        }))?;
        assert_eq!(hidden, IslandState::Hidden);

        let restored_pill =
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?;
        assert_eq!(restored_pill, IslandState::Pill(PillKind::Media));
        Ok(())
    }

    #[test]
    fn dpi_change_updates_dpi_without_mutating_state_and_broadcasts() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let mut event_rx = fsm.subscribe_events();

        assert_eq!(fsm.current_dpi(), DEFAULT_DPI);
        let state = fsm.handle_event(IslandEvent::DpiChanged(144))?;
        assert_eq!(state, IslandState::Collapsed);
        assert_eq!(fsm.current_dpi(), 144);

        let received = event_rx.try_recv();
        assert_eq!(received, Ok(IslandEvent::DpiChanged(144)));

        let invalid = fsm.handle_event(IslandEvent::DpiChanged(0));
        assert_eq!(invalid, Err(CoreError::InvalidDpi(0)));
        assert_eq!(fsm.current_dpi(), 144);
        Ok(())
    }

    #[test]
    fn commands_manage_tabs_hide_show_and_drain() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let cmd_tx = fsm.command_sender();

        assert!(cmd_tx.try_send(IslandCommand::SelectTab(ActiveTab::Shelf)).is_ok());
        assert!(cmd_tx.try_send(IslandCommand::Expand(None)).is_ok());

        let count = fsm.drain_commands();
        assert_eq!(count, 2);
        assert_eq!(fsm.current_state(), IslandState::Expanded(ActiveTab::Shelf));

        let hidden = fsm.handle_command(IslandCommand::Hide);
        assert_eq!(hidden, IslandState::Hidden);

        let still_hidden = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(still_hidden, IslandState::Hidden);

        let shown = fsm.handle_command(IslandCommand::Show);
        assert_eq!(shown, IslandState::Collapsed);
        Ok(())
    }

    #[test]
    fn media_playing_transitions_collapsed_to_media_pill_and_stopped_returns_to_collapsed(
    ) -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let state_rx = fsm.subscribe_state();

        assert_eq!(*state_rx.borrow(), IslandState::Collapsed);

        let playing = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Playing,
        ))?;
        assert_eq!(playing, IslandState::Pill(PillKind::Media));
        assert_eq!(*state_rx.borrow(), IslandState::Pill(PillKind::Media));

        // Pausing keeps the media pill visible.
        let paused = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Paused,
        ))?;
        assert_eq!(paused, IslandState::Pill(PillKind::Media));

        // Stopping clears the media pill back to Collapsed.
        let stopped = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Stopped,
        ))?;
        assert_eq!(stopped, IslandState::Collapsed);
        assert_eq!(*state_rx.borrow(), IslandState::Collapsed);
        Ok(())
    }

    #[test]
    fn media_closed_while_expanded_keeps_expanded_and_collapses_on_hover_leave(
    ) -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();

        let _ = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Playing,
        ))?;
        assert_eq!(fsm.current_state(), IslandState::Pill(PillKind::Media));

        let expanded = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(expanded, IslandState::Expanded(ActiveTab::Media));

        // Media closing while Expanded must not collapse the card prematurely.
        let still_expanded = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Closed,
        ))?;
        assert_eq!(still_expanded, IslandState::Expanded(ActiveTab::Media));
        assert_eq!(fsm.current_media_metadata(), None);

        // Once the cursor leaves, it collapses cleanly instead of returning to Pill(Media).
        let collapsed = fsm.handle_event(IslandEvent::HoverLeave)?;
        assert_eq!(collapsed, IslandState::Collapsed);
        Ok(())
    }

    #[test]
    fn media_playing_while_hidden_stays_hidden_until_fullscreen_exits() -> Result<(), CoreError> {
        let mut fsm = fsm_hide_in_fullscreen();

        let _ = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::NonGame {
            monitor_device: r"\\.\DISPLAY1".to_owned(),
        }))?;
        assert_eq!(fsm.current_state(), IslandState::Hidden);

        let still_hidden = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Playing,
        ))?;
        assert_eq!(still_hidden, IslandState::Hidden);

        let restored_pill =
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?;
        assert_eq!(restored_pill, IslandState::Pill(PillKind::Media));
        Ok(())
    }

    #[test]
    fn media_metadata_thumbnail_and_command_broadcast_flow() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let mut cmd_rx = fsm.subscribe_commands();
        let mut event_rx = fsm.subscribe_events();

        let meta = MediaMetadata {
            title: "Midnight City".to_owned(),
            artist: "M83".to_owned(),
            album: "Hurry Up, We're Dreaming".to_owned(),
            app_id: "Spotify.exe".to_owned(),
            thumbnail_hash: None,
        };
        let _ = fsm.handle_event(IslandEvent::MediaUpdated(meta.clone()))?;
        assert_eq!(fsm.current_media_metadata(), Some(&meta));

        let thumb = MediaThumbnail {
            hash: "abc123".to_owned(),
            bytes: vec![1, 2, 3, 4],
        };
        let _ = fsm.handle_event(IslandEvent::MediaThumbnailUpdated(thumb.clone()))?;
        assert_eq!(
            fsm.current_media_metadata()
                .and_then(|m| m.thumbnail_hash.as_deref()),
            Some("abc123")
        );

        assert_eq!(event_rx.try_recv(), Ok(IslandEvent::MediaUpdated(meta)));
        assert_eq!(
            event_rx.try_recv(),
            Ok(IslandEvent::MediaThumbnailUpdated(thumb))
        );

        let _ = fsm.handle_command(IslandCommand::MediaPlayPause);
        let _ = fsm.handle_command(IslandCommand::MediaNext);
        let _ = fsm.handle_command(IslandCommand::MediaPrevious);

        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::MediaPlayPause));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::MediaNext));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::MediaPrevious));
        Ok(())
    }

    #[test]
    fn drag_hover_transitions_to_drop_zone_and_restores_previous_state() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();

        let drop_zone = fsm.handle_event(IslandEvent::DragHoverStarted)?;
        assert_eq!(drop_zone, IslandState::DropZone);

        let collapsed = fsm.handle_event(IslandEvent::DragHoverEnded)?;
        assert_eq!(collapsed, IslandState::Collapsed);

        // When Expanded on Media, dragging over switches to DropZone and leaving restores Media.
        let _ = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(fsm.current_state(), IslandState::Expanded(ActiveTab::Media));

        let drop_zone_again = fsm.handle_event(IslandEvent::DragHoverStarted)?;
        assert_eq!(drop_zone_again, IslandState::DropZone);

        let restored_expanded = fsm.handle_event(IslandEvent::DragHoverEnded)?;
        assert_eq!(restored_expanded, IslandState::Expanded(ActiveTab::Media));
        Ok(())
    }

    #[test]
    fn drag_hover_ignored_when_hidden() -> Result<(), CoreError> {
        let mut fsm = fsm_hide_in_fullscreen();

        let _ = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::NonGame {
            monitor_device: r"\\.\DISPLAY1".to_owned(),
        }))?;
        assert_eq!(fsm.current_state(), IslandState::Hidden);

        let still_hidden = fsm.handle_event(IslandEvent::DragHoverStarted)?;
        assert_eq!(still_hidden, IslandState::Hidden);

        // Exiting fullscreen does not spuriously enter DropZone.
        let restored = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?;
        assert_eq!(restored, IslandState::Collapsed);
        Ok(())
    }

    #[test]
    fn shelf_files_dropped_opens_expanded_shelf_and_tracks_items() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let item1 = sample_shelf_item(1, "report.pdf");
        let item2 = sample_shelf_item(2, "clip.png");

        let _ = fsm.handle_event(IslandEvent::DragHoverStarted)?;
        assert_eq!(fsm.current_state(), IslandState::DropZone);

        let after_drop = fsm.handle_event(IslandEvent::ShelfFilesDropped(vec![
            item1.clone(),
            item2.clone(),
        ]))?;
        assert_eq!(after_drop, IslandState::Expanded(ActiveTab::Shelf));
        assert_eq!(fsm.shelf_items(), &[item1.clone(), item2.clone()]);
        assert_eq!(
            fsm.shelf_paths_for_ids(&[2, 99, 1]),
            vec![item2.path.clone(), item1.path.clone()]
        );

        let collapsed = fsm.handle_event(IslandEvent::HoverLeave)?;
        assert_eq!(collapsed, IslandState::Collapsed);
        Ok(())
    }

    #[test]
    fn shelf_commands_remove_clear_and_broadcast_drag_out() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let mut event_rx = fsm.subscribe_events();
        let mut cmd_rx = fsm.subscribe_commands();

        let item1 = sample_shelf_item(1, "a.txt");
        let item2 = sample_shelf_item(2, "b.txt");
        let _ = fsm.handle_event(IslandEvent::ShelfFilesDropped(vec![
            item1,
            item2.clone(),
        ]))?;
        let _ = event_rx.try_recv();

        let _ = fsm.handle_command(IslandCommand::ShelfStartDragOut(vec![2]));
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(IslandCommand::ShelfStartDragOut(vec![2]))
        );

        let _ = fsm.handle_command(IslandCommand::ShelfRemoveItem(1));
        assert_eq!(fsm.shelf_items(), &[item2]);
        assert_eq!(event_rx.try_recv(), Ok(IslandEvent::ShelfItemRemoved(1)));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::ShelfRemoveItem(1)));

        let _ = fsm.handle_command(IslandCommand::ShelfClear);
        assert!(fsm.shelf_items().is_empty());
        assert_eq!(event_rx.try_recv(), Ok(IslandEvent::ShelfCleared));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::ShelfClear));
        Ok(())
    }

    #[test]
    fn shelf_watch_reflects_dropped_removed_and_cleared_items() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let shelf_rx = fsm.subscribe_shelf();
        assert!(shelf_rx.borrow().is_empty());

        let item1 = sample_shelf_item(10, "notes.txt");
        let item2 = sample_shelf_item(11, "photo.jpg");

        let _ = fsm.handle_event(IslandEvent::ShelfFilesDropped(vec![
            item1.clone(),
            item2.clone(),
        ]))?;
        assert_eq!(*shelf_rx.borrow(), vec![item1, item2.clone()]);

        let _ = fsm.handle_command(IslandCommand::ShelfRemoveItem(10));
        assert_eq!(*shelf_rx.borrow(), vec![item2]);

        let _ = fsm.handle_command(IslandCommand::ShelfClear);
        assert!(shelf_rx.borrow().is_empty());
        Ok(())
    }

    #[test]
    fn deck_lifecycle_events_and_commands_track_session_and_broadcast() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let mut cmd_rx = fsm.subscribe_commands();
        let mut event_rx = fsm.subscribe_events();

        assert_eq!(fsm.current_deck_session(), None);

        let _ = fsm.handle_command(IslandCommand::DeckStart);
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::DeckStart));

        let session = DeckSessionInfo {
            url: "http://192.168.1.42:50123/?token=abc".to_owned(),
            token: "abc".to_owned(),
            port: 50123,
            qr_svg: "<svg/>".to_owned(),
        };
        let _ = fsm.handle_event(IslandEvent::DeckStarted(session.clone()))?;
        assert_eq!(fsm.current_deck_session(), Some(&session));
        assert_eq!(event_rx.try_recv(), Ok(IslandEvent::DeckStarted(session)));

        let _ = fsm.handle_event(IslandEvent::DeckClientConnected("192.168.1.99".to_owned()))?;
        assert_eq!(
            event_rx.try_recv(),
            Ok(IslandEvent::DeckClientConnected("192.168.1.99".to_owned()))
        );

        let _ = fsm.handle_command(IslandCommand::DeckStop);
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::DeckStop));

        let _ = fsm.handle_event(IslandEvent::DeckStopped)?;
        assert_eq!(fsm.current_deck_session(), None);
        assert_eq!(event_rx.try_recv(), Ok(IslandEvent::DeckStopped));
        Ok(())
    }

    #[tokio::test]
    async fn async_run_loop_processes_events_and_shutdown() -> Result<(), CoreError> {
        let fsm = fsm_hide_in_fullscreen();
        let mut state_rx = fsm.subscribe_state();
        let mut event_rx = fsm.subscribe_events();
        let cmd_tx = fsm.command_sender();
        let (event_tx, event_rx_in) = mpsc::channel(16);

        let task = tokio::spawn(fsm.run(event_rx_in));

        event_tx
            .send(IslandEvent::HoverEnter)
            .await
            .map_err(|_| CoreError::EventChannelClosed)?;

        assert!(state_rx.changed().await.is_ok());
        assert_eq!(*state_rx.borrow(), IslandState::Expanded(ActiveTab::Media));

        let broadcast_ev = event_rx.recv().await;
        assert_eq!(broadcast_ev, Ok(IslandEvent::HoverEnter));

        event_tx
            .send(IslandEvent::FullscreenChanged(FullscreenKind::NonGame {
            monitor_device: r"\\.\DISPLAY1".to_owned(),
        }))
            .await
            .map_err(|_| CoreError::EventChannelClosed)?;

        assert!(state_rx.changed().await.is_ok());
        assert_eq!(*state_rx.borrow(), IslandState::Hidden);

        cmd_tx
            .send(IslandCommand::Shutdown)
            .await
            .map_err(|_| CoreError::CommandChannelClosed)?;

        assert!(task.await.is_ok());
        Ok(())
    }

    #[test]
    fn toggle_visibility_switches_between_hidden_and_collapsed_or_pill() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        assert_eq!(fsm.current_state(), IslandState::Collapsed);

        let hidden = fsm.handle_command(IslandCommand::ToggleVisibility);
        assert_eq!(hidden, IslandState::Hidden);

        // Hover while user-hidden does not re-open the island.
        let still_hidden = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(still_hidden, IslandState::Hidden);

        let restored = fsm.handle_command(IslandCommand::ToggleVisibility);
        assert_eq!(restored, IslandState::Collapsed);

        // With active media playback, ToggleVisibility toggles between Hidden and Pill(Media).
        let _ = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Playing,
        ))?;
        assert_eq!(fsm.current_state(), IslandState::Pill(PillKind::Media));

        let hidden_pill = fsm.handle_command(IslandCommand::ToggleVisibility);
        assert_eq!(hidden_pill, IslandState::Hidden);

        let restored_pill = fsm.handle_command(IslandCommand::ToggleVisibility);
        assert_eq!(restored_pill, IslandState::Pill(PillKind::Media));
        Ok(())
    }

    #[tokio::test]
    async fn quit_command_requests_shutdown_and_broadcasts() -> Result<(), CoreError> {
        let fsm = StateMachine::new();
        let mut cmd_rx = fsm.subscribe_commands();
        let cmd_tx = fsm.command_sender();
        let (_event_tx, event_rx_in) = mpsc::channel(4);

        let task = tokio::spawn(fsm.run(event_rx_in));

        cmd_tx
            .send(IslandCommand::Quit)
            .await
            .map_err(|_| CoreError::CommandChannelClosed)?;

        assert_eq!(cmd_rx.recv().await, Ok(IslandCommand::Quit));
        assert!(task.await.is_ok());
        Ok(())
    }

    #[test]
    fn with_config_applies_default_tab_and_hide_in_fullscreen() -> Result<(), CoreError> {
        let cfg = AppConfig {
            autostart: false,
            hide_in_fullscreen: false,
            game_strip_in_fullscreen: false,
            use_full_monitor_top: true,
            hover_delay_ms: 80,
            default_tab: ActiveTab::Shelf,
            ..AppConfig::default()
        };
        let mut fsm = StateMachine::with_config(&cfg);

        let expanded = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(expanded, IslandState::Expanded(ActiveTab::Shelf));

        // When hide_in_fullscreen = false, fullscreen events do not hide the island.
        let not_hidden =
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::NonGame {
            monitor_device: r"\\.\DISPLAY1".to_owned(),
        }))?;
        assert_eq!(not_hidden, IslandState::Expanded(ActiveTab::Shelf));
        Ok(())
    }

    #[test]
    fn media_timeline_updates_clears_on_close_and_broadcasts_seek() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let mut event_rx = fsm.subscribe_events();
        let mut cmd_rx = fsm.subscribe_commands();

        let tl = MediaTimeline {
            position_ms: 98_000,
            duration_ms: 186_000,
            last_updated_unix_ms: 1_700_000_000_000,
        };
        let _ = fsm.handle_event(IslandEvent::MediaTimelineUpdated(tl))?;
        assert_eq!(fsm.current_media_timeline(), Some(tl));
        assert_eq!(
            event_rx.try_recv(),
            Ok(IslandEvent::MediaTimelineUpdated(tl))
        );

        let _ = fsm.handle_command(IslandCommand::MediaSeek(45_000));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::MediaSeek(45_000)));

        let _ = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Closed,
        ))?;
        assert_eq!(fsm.current_media_timeline(), None);
        Ok(())
    }

    #[test]
    fn audio_state_watch_updates_and_master_commands_broadcast() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let audio_rx = fsm.subscribe_audio();
        let mut event_rx = fsm.subscribe_events();
        let mut cmd_rx = fsm.subscribe_commands();

        assert_eq!(*audio_rx.borrow(), AudioState::default());

        let snapshot = AudioState::normalized(0.72, false, "Speakers (Realtek)".to_owned());
        let _ = fsm.handle_event(IslandEvent::AudioStateChanged(snapshot.clone()))?;
        assert_eq!(*audio_rx.borrow(), snapshot);
        assert_eq!(fsm.current_audio_state(), snapshot);
        assert_eq!(
            event_rx.try_recv(),
            Ok(IslandEvent::AudioStateChanged(snapshot))
        );

        let _ = fsm.handle_command(IslandCommand::SetMasterVolume(0.45));
        let _ = fsm.handle_command(IslandCommand::ToggleMasterMute);
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::SetMasterVolume(0.45)));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::ToggleMasterMute));
        Ok(())
    }

    #[test]
    fn mic_state_watch_and_toggle_command_broadcast() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let mic_rx = fsm.subscribe_mic();
        let mut event_rx = fsm.subscribe_events();
        let mut cmd_rx = fsm.subscribe_commands();

        assert_eq!(*mic_rx.borrow(), MicState::default());

        let mic = MicState {
            available: true,
            muted: true,
            device_name: "USB Condenser Mic".to_owned(),
        };
        let _ = fsm.handle_event(IslandEvent::MicStateChanged(mic.clone()))?;
        assert_eq!(*mic_rx.borrow(), mic);
        assert_eq!(fsm.current_mic_state(), mic);
        assert_eq!(event_rx.try_recv(), Ok(IslandEvent::MicStateChanged(mic)));

        let _ = fsm.handle_command(IslandCommand::ToggleMicMute);
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::ToggleMicMute));
        Ok(())
    }

    #[test]
    fn mic_toast_transitions_and_restores_collapsed_or_media_pill() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        assert_eq!(fsm.current_state(), IslandState::Collapsed);

        let toast = fsm.handle_event(IslandEvent::MicToastRequested)?;
        assert_eq!(toast, IslandState::Pill(PillKind::Mic));

        let restored = fsm.handle_event(IslandEvent::MicToastExpired)?;
        assert_eq!(restored, IslandState::Collapsed);

        // When media is playing, Mic toast temporarily takes Pill and restores Pill(Media).
        let _ = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Playing,
        ))?;
        assert_eq!(fsm.current_state(), IslandState::Pill(PillKind::Media));

        let mic_pill = fsm.handle_event(IslandEvent::MicToastRequested)?;
        assert_eq!(mic_pill, IslandState::Pill(PillKind::Mic));

        let back_to_media = fsm.handle_event(IslandEvent::MicToastExpired)?;
        assert_eq!(back_to_media, IslandState::Pill(PillKind::Media));
        Ok(())
    }

    #[test]
    fn mic_toast_does_not_interrupt_expanded_or_drop_zone() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();

        // While Expanded, MicToastRequested must not collapse back to Pill(Mic).
        let _ = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(fsm.current_state(), IslandState::Expanded(ActiveTab::Media));

        let still_expanded = fsm.handle_event(IslandEvent::MicToastRequested)?;
        assert_eq!(still_expanded, IslandState::Expanded(ActiveTab::Media));

        // If user hovers during an active Mic toast, expiring the toast keeps Expanded.
        let _ = fsm.handle_event(IslandEvent::HoverLeave)?;
        let _ = fsm.handle_event(IslandEvent::MicToastRequested)?;
        assert_eq!(fsm.current_state(), IslandState::Pill(PillKind::Mic));
        let _ = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(fsm.current_state(), IslandState::Expanded(ActiveTab::Media));
        let expired_while_expanded = fsm.handle_event(IslandEvent::MicToastExpired)?;
        assert_eq!(
            expired_while_expanded,
            IslandState::Expanded(ActiveTab::Media)
        );
        let _ = fsm.handle_event(IslandEvent::HoverLeave)?;
        assert_eq!(fsm.current_state(), IslandState::Collapsed);

        // While in DropZone, MicToastRequested must not override DropZone.
        let _ = fsm.handle_event(IslandEvent::DragHoverStarted)?;
        let still_drop = fsm.handle_event(IslandEvent::MicToastRequested)?;
        assert_eq!(still_drop, IslandState::DropZone);
        Ok(())
    }

    #[test]
    fn fullscreen_game_opens_game_strip_while_non_game_hides_and_restores_state(
    ) -> Result<(), CoreError> {
        let mut fsm = StateMachine::with_config(&AppConfig {
            game_strip_in_fullscreen: true,
            hide_in_fullscreen: true,
            ..AppConfig::default()
        });
        let state_rx = fsm.subscribe_state();
        let pid_rx = fsm.subscribe_game_pid();

        // Fullscreen browser/video (NonGame) MUST hide and NEVER open GameStrip.
        let _ = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(fsm.current_state(), IslandState::Expanded(ActiveTab::Media));

        let non_game = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::NonGame {
            monitor_device: r"\\.\DISPLAY1".to_owned(),
        }))?;
        assert_eq!(non_game, IslandState::Hidden);
        assert_eq!(*pid_rx.borrow(), None);

        assert_eq!(
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?,
            IslandState::Collapsed
        );

        // Fullscreen game opens GameStrip and tracks the active game PID.
        let strip =
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::Game {
                pid: 4242,
                monitor_device: r"\\.\DISPLAY1".to_owned(),
            }))?;
        assert_eq!(strip, IslandState::GameStrip);
        assert_eq!(*state_rx.borrow(), IslandState::GameStrip);
        assert_eq!(fsm.current_game_pid(), Some(4242));
        assert_eq!(*pid_rx.borrow(), Some(4242));

        // Hover and DragHover are ignored while fullscreen GameStrip is active.
        assert_eq!(
            fsm.handle_event(IslandEvent::HoverEnter)?,
            IslandState::GameStrip
        );
        assert_eq!(
            fsm.handle_event(IslandEvent::DragHoverStarted)?,
            IslandState::GameStrip
        );

        // ETW FPS updates populate stats_tx and reset to None when leaving fullscreen.
        let _ = fsm.handle_event(IslandEvent::FpsUpdated(Some(182)))?;
        assert_eq!(fsm.current_hardware_stats().fps, Some(182));

        assert_eq!(
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?,
            IslandState::Collapsed
        );
        assert_eq!(fsm.current_game_pid(), None);
        assert_eq!(fsm.current_hardware_stats().fps, None);

        // When media is playing, fullscreen game switches to GameStrip and exits back to Pill(Media).
        let _ = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Playing,
        ))?;
        assert_eq!(fsm.current_state(), IslandState::Pill(PillKind::Media));

        assert_eq!(
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::Game {
                pid: 7777,
                monitor_device: r"\\.\DISPLAY1".to_owned(),
            }))?,
            IslandState::GameStrip
        );
        assert_eq!(
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?,
            IslandState::Pill(PillKind::Media)
        );
        Ok(())
    }

    #[test]
    fn toggle_game_strip_preview_switches_between_game_strip_and_collapsed_or_media_pill(
    ) -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        assert_eq!(fsm.current_state(), IslandState::Collapsed);

        let preview_on = fsm.handle_command(IslandCommand::ToggleGameStripPreview);
        assert_eq!(preview_on, IslandState::GameStrip);

        let preview_off = fsm.handle_command(IslandCommand::ToggleGameStripPreview);
        assert_eq!(preview_off, IslandState::Collapsed);

        // With active media playback, preview toggles GameStrip <-> Pill(Media).
        let _ = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Playing,
        ))?;
        assert_eq!(fsm.current_state(), IslandState::Pill(PillKind::Media));

        assert_eq!(
            fsm.handle_command(IslandCommand::ToggleGameStripPreview),
            IslandState::GameStrip
        );
        assert_eq!(
            fsm.handle_command(IslandCommand::ToggleGameStripPreview),
            IslandState::Pill(PillKind::Media)
        );
        Ok(())
    }

    #[test]
    fn hardware_stats_watch_merges_etw_fps_and_broadcasts() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let stats_rx = fsm.subscribe_stats();
        let mut event_rx = fsm.subscribe_events();

        assert_eq!(*stats_rx.borrow(), HardwareStats::default());

        let _ = fsm.handle_event(IslandEvent::FpsUpdated(Some(144)))?;
        assert_eq!(stats_rx.borrow().fps, Some(144));
        assert_eq!(event_rx.try_recv(), Ok(IslandEvent::FpsUpdated(Some(144))));

        let snapshot = HardwareStats {
            fps: None,
            cpu_percent: 67,
            cpu_temp_c: None,
            ram_used_gb: 14.2,
            ram_total_gb: 32.0,
            ram_percent: 94,
            gpu_percent: Some(86),
            gpu_temp_c: Some(87),
            net_down_mbps: 1.0,
            clock_hhmm: "12:09".to_owned(),
        };
        let _ = fsm.handle_event(IslandEvent::HardwareStatsUpdated(snapshot.clone()))?;

        // HardwareStatsUpdated with fps=None preserves the live ETW FPS value.
        let mut expected = snapshot.clone();
        expected.fps = Some(144);
        assert_eq!(*stats_rx.borrow(), expected);
        assert_eq!(fsm.current_hardware_stats(), expected);
        assert_eq!(
            event_rx.try_recv(),
            Ok(IslandEvent::HardwareStatsUpdated(snapshot))
        );

        let _ = fsm.handle_event(IslandEvent::FpsUpdated(None))?;
        assert_eq!(stats_rx.borrow().fps, None);
        Ok(())
    }

    #[test]
    fn clipboard_watch_updates_tab_selection_and_commands_broadcast() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let clip_rx = fsm.subscribe_clipboard();
        let mut event_rx = fsm.subscribe_events();
        let mut cmd_rx = fsm.subscribe_commands();

        assert!(clip_rx.borrow().is_empty());

        let expanded = fsm.handle_command(IslandCommand::Expand(Some(ActiveTab::Clipboard)));
        assert_eq!(expanded, IslandState::Expanded(ActiveTab::Clipboard));
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(IslandCommand::Expand(Some(ActiveTab::Clipboard)))
        );

        let item = ClipboardItem {
            id: 7,
            kind: crate::clipboard::ClipboardKind::Text,
            content: "https://example.com/docs".to_owned(),
            preview: ClipboardItem::make_preview("https://example.com/docs"),
            is_url: true,
            pinned: true,
            created_at_unix_ms: 1_700_000_000_000,
            image_path: None,
            image_width: None,
            image_height: None,
            files: Vec::new(),
            primary_file_name: None,
            primary_file_kind: None,
            primary_ext_badge: None,
            primary_is_dir: false,
            files_total_bytes: None,
        };
        let _ = fsm.handle_event(IslandEvent::ClipboardUpdated(vec![item.clone()]))?;
        assert_eq!(*clip_rx.borrow(), vec![item.clone()]);
        assert_eq!(fsm.current_clipboard_items(), vec![item.clone()]);
        assert_eq!(
            event_rx.try_recv(),
            Ok(IslandEvent::ClipboardUpdated(vec![item]))
        );

        let _ = fsm.handle_command(IslandCommand::ClipboardCopyItem(7));
        let _ = fsm.handle_command(IslandCommand::ClipboardTogglePin(7));
        let _ = fsm.handle_command(IslandCommand::ClipboardDeleteItem(7));
        let _ = fsm.handle_command(IslandCommand::ClipboardClearUnpinned);

        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::ClipboardCopyItem(7)));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::ClipboardTogglePin(7)));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::ClipboardDeleteItem(7)));
        assert_eq!(cmd_rx.try_recv(), Ok(IslandCommand::ClipboardClearUnpinned));
        Ok(())
    }

    #[test]
    fn update_config_updates_watch_fullscreen_behavior_and_broadcasts_event(
    ) -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let config_rx = fsm.subscribe_config();
        let mut event_rx = fsm.subscribe_events();
        let mut cmd_rx = fsm.subscribe_commands();

        let _ = fsm.handle_command(IslandCommand::Expand(Some(ActiveTab::Timer)));
        assert_eq!(fsm.current_state(), IslandState::Expanded(ActiveTab::Timer));
        let _ = cmd_rx.try_recv();

        let updated = AppConfig {
            autostart: true,
            hide_in_fullscreen: true,
            game_strip_in_fullscreen: false,
            use_full_monitor_top: false,
            hover_delay_ms: 120,
            default_tab: ActiveTab::Media,
            mic_mute_hotkey: "Ctrl+Shift+M".to_owned(),
            game_processes: vec!["eldenring.exe".to_owned()],
            monitor_preference: MonitorPreference::Primary,
            appearance: crate::config::AppearanceConfig::default(),
            game_strip_metrics: crate::config::GameStripMetricsConfig::default(),
            launcher_slots: crate::config::default_launcher_slots(),
            widget_slots: crate::widgets::default_widget_slot_configs(),
            ..AppConfig::default()
        };

        // Live UpdateConfig while Expanded(Timer) keeps user on ActiveTab::Timer.
        let after_update = fsm.handle_command(IslandCommand::UpdateConfig(updated.clone()));
        assert_eq!(after_update, IslandState::Expanded(ActiveTab::Timer));
        assert_eq!(*config_rx.borrow(), updated);
        assert_eq!(fsm.current_config(), updated);
        assert_eq!(
            event_rx.try_recv(),
            Ok(IslandEvent::ConfigUpdated(Box::new(updated.clone())))
        );
        assert_eq!(
            cmd_rx.try_recv(),
            Ok(IslandCommand::UpdateConfig(updated.clone()))
        );

        // Enter fullscreen game while game_strip_in_fullscreen is true -> GameStrip.
        let mut enabled_strip = updated.clone();
        enabled_strip.game_strip_in_fullscreen = true;
        let _ = fsm.handle_command(IslandCommand::UpdateConfig(enabled_strip.clone()));
        let _ = event_rx.try_recv();
        let _ = fsm.handle_event(IslandEvent::HoverLeave)?;
        let _ = event_rx.try_recv();

        let in_game =
            fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::Game {
                pid: 9001,
                monitor_device: r"\\.\DISPLAY1".to_owned(),
            }))?;
        assert_eq!(in_game, IslandState::GameStrip);
        let _ = event_rx.try_recv();

        // Disabling game_strip_in_fullscreen live while in GameStrip transitions to Hidden immediately.
        let mut disabled_strip = enabled_strip;
        disabled_strip.game_strip_in_fullscreen = false;
        let after_toggle = fsm.handle_command(IslandCommand::UpdateConfig(disabled_strip));
        assert_eq!(after_toggle, IslandState::Hidden);
        Ok(())
    }

    fn dual_monitors() -> Vec<MonitorInfo> {
        vec![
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
        ]
    }

    #[test]
    fn non_game_fullscreen_on_other_monitor_does_not_hide_island() -> Result<(), CoreError> {
        let mut fsm = StateMachine::with_config(&AppConfig {
            hide_in_fullscreen: true,
            monitor_preference: MonitorPreference::Primary,
            ..AppConfig::default()
        });
        let monitors = dual_monitors();
        let _ = fsm.handle_event(IslandEvent::MonitorsChanged(monitors.clone()))?;
        assert_eq!(fsm.current_target_monitor(), Some(monitors[0].clone()));

        // Hover on primary monitor (DISPLAY1).
        let _ = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(fsm.current_state(), IslandState::Expanded(ActiveTab::Media));

        // Fullscreen YouTube on DISPLAY2 must NOT hide or collapse the island on DISPLAY1.
        let still_expanded = fsm.handle_event(IslandEvent::FullscreenChanged(
            FullscreenKind::NonGame {
                monitor_device: r"\\.\DISPLAY2".to_owned(),
            },
        ))?;
        assert_eq!(still_expanded, IslandState::Expanded(ActiveTab::Media));

        // Fullscreen YouTube on DISPLAY1 (the island's anchored monitor) DOES hide the island.
        let hidden = fsm.handle_event(IslandEvent::FullscreenChanged(
            FullscreenKind::NonGame {
                monitor_device: r"\\.\DISPLAY1".to_owned(),
            },
        ))?;
        assert_eq!(hidden, IslandState::Hidden);

        // Exiting fullscreen restores Collapsed.
        let restored = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?;
        assert_eq!(restored, IslandState::Collapsed);
        Ok(())
    }

    #[test]
    fn game_fullscreen_on_secondary_monitor_moves_target_to_game_monitor_and_restores(
    ) -> Result<(), CoreError> {
        let mut fsm = StateMachine::with_config(&AppConfig {
            game_strip_in_fullscreen: true,
            monitor_preference: MonitorPreference::Primary,
            ..AppConfig::default()
        });
        let monitors = dual_monitors();
        let target_rx = fsm.subscribe_target_monitor();
        let _ = fsm.handle_event(IslandEvent::MonitorsChanged(monitors.clone()))?;
        assert_eq!(*target_rx.borrow(), Some(monitors[0].clone()));

        // Game launches fullscreen on DISPLAY2 -> GameStrip activates & target moves to DISPLAY2.
        let state = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::Game {
            pid: 5555,
            monitor_device: r"\\.\DISPLAY2".to_owned(),
        }))?;
        assert_eq!(state, IslandState::GameStrip);
        assert_eq!(*target_rx.borrow(), Some(monitors[1].clone()));

        // Game closes -> island returns to Primary (DISPLAY1).
        let after = fsm.handle_event(IslandEvent::FullscreenChanged(FullscreenKind::None))?;
        assert_eq!(after, IslandState::Collapsed);
        assert_eq!(*target_rx.borrow(), Some(monitors[0].clone()));
        Ok(())
    }

    #[test]
    fn active_monitor_and_config_changes_update_monitors_and_target_watches(
    ) -> Result<(), CoreError> {
        let mut fsm = StateMachine::with_config(&AppConfig {
            monitor_preference: MonitorPreference::ActiveWindow,
            ..AppConfig::default()
        });
        let monitors = dual_monitors();
        let monitors_rx = fsm.subscribe_monitors();
        let target_rx = fsm.subscribe_target_monitor();

        let _ = fsm.handle_event(IslandEvent::MonitorsChanged(monitors.clone()))?;
        assert_eq!(*monitors_rx.borrow(), monitors);
        assert_eq!(fsm.current_monitors(), monitors);
        assert_eq!(*target_rx.borrow(), Some(monitors[0].clone()));

        // Active window moves to DISPLAY2 -> target follows automatically.
        let _ = fsm.handle_event(IslandEvent::ActiveMonitorChanged(
            r"\\.\DISPLAY2".to_owned(),
        ))?;
        assert_eq!(*target_rx.borrow(), Some(monitors[1].clone()));

        // Switching preference to Fixed(DISPLAY2) and unplugging DISPLAY2 falls back to DISPLAY1.
        let mut fixed_cfg = fsm.current_config();
        fixed_cfg.monitor_preference = MonitorPreference::Fixed {
            device_name: r"\\.\DISPLAY2".to_owned(),
        };
        let _ = fsm.handle_command(IslandCommand::UpdateConfig(fixed_cfg));
        assert_eq!(*target_rx.borrow(), Some(monitors[1].clone()));

        let _ = fsm.handle_event(IslandEvent::MonitorsChanged(vec![monitors[0].clone()]))?;
        assert_eq!(*target_rx.borrow(), Some(monitors[0].clone()));
        Ok(())
    }

    #[test]
    fn timer_lifecycle_priority_over_media_and_non_interruption() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let timer_rx = fsm.subscribe_timer();
        assert_eq!(*timer_rx.borrow(), TimerState::default());

        // Setting a preset/custom duration leaves the timer Idle (does not auto-start).
        let preset_state = fsm.handle_command(IslandCommand::TimerSetDuration {
            duration_secs: 5 * 60 + 23,
        });
        assert_eq!(preset_state, IslandState::Collapsed);
        assert_eq!(
            *timer_rx.borrow(),
            TimerState {
                phase: TimerPhase::Idle,
                total_secs: 323,
                remaining_secs: 323,
            }
        );

        // Start a 3-second timer while Collapsed -> shows Pill(Timer) on collapse / idle.
        let started_state = fsm.handle_command(IslandCommand::TimerStart { duration_secs: 3 });
        assert_eq!(started_state, IslandState::Pill(PillKind::Timer));
        assert_eq!(
            *timer_rx.borrow(),
            TimerState {
                phase: TimerPhase::Running,
                total_secs: 3,
                remaining_secs: 3,
            }
        );

        // Media starting while timer runs stays Pill(Timer) because Timer takes precedence over Media.
        let media_while_timer = fsm.handle_event(IslandEvent::MediaPlaybackChanged(
            MediaPlaybackStatus::Playing,
        ))?;
        assert_eq!(media_while_timer, IslandState::Pill(PillKind::Timer));

        // Pausing yields Pill(Media) while paused, and resuming restores Pill(Timer).
        let paused_state = fsm.handle_command(IslandCommand::TimerTogglePause);
        assert_eq!(paused_state, IslandState::Pill(PillKind::Media));
        assert_eq!(timer_rx.borrow().phase, TimerPhase::Paused);

        let resumed_state = fsm.handle_command(IslandCommand::TimerTogglePause);
        assert_eq!(resumed_state, IslandState::Pill(PillKind::Timer));
        assert_eq!(timer_rx.borrow().phase, TimerPhase::Running);

        // Expanding while running keeps Expanded and timer ticks must NOT pull focus away from Expanded.
        let _ = fsm.handle_event(IslandEvent::HoverEnter)?;
        assert_eq!(fsm.current_state(), IslandState::Expanded(ActiveTab::Media));

        let during_expand = fsm.handle_event(IslandEvent::TimerTick)?;
        assert_eq!(during_expand, IslandState::Expanded(ActiveTab::Media));
        assert_eq!(timer_rx.borrow().remaining_secs, 2);

        let _ = fsm.handle_event(IslandEvent::HoverLeave)?;
        assert_eq!(fsm.current_state(), IslandState::Pill(PillKind::Timer));

        // Remaining ticks countdown to 0 -> TimerPhase::Finished and Pill(Timer).
        let _ = fsm.handle_event(IslandEvent::TimerTick)?;
        assert_eq!(fsm.current_timer_state().remaining_secs, 1);
        let finished_state = fsm.handle_event(IslandEvent::TimerTick)?;
        assert_eq!(finished_state, IslandState::Pill(PillKind::Timer));
        assert_eq!(
            *timer_rx.borrow(),
            TimerState {
                phase: TimerPhase::Finished,
                total_secs: 3,
                remaining_secs: 0,
            }
        );

        // Dismissing finished restores underlying Pill(Media) (or Collapsed if no media).
        let dismissed = fsm.handle_command(IslandCommand::TimerDismissFinished);
        assert_eq!(dismissed, IslandState::Pill(PillKind::Media));
        assert_eq!(*timer_rx.borrow(), TimerState::default());

        // Timer finishing while in GameStrip must NOT override GameStrip.
        let _ = fsm.handle_command(IslandCommand::ToggleGameStripPreview);
        assert_eq!(fsm.current_state(), IslandState::GameStrip);
        let _ = fsm.handle_command(IslandCommand::TimerStart { duration_secs: 1 });
        let finish_in_strip = fsm.handle_event(IslandEvent::TimerTick)?;
        assert_eq!(finish_in_strip, IslandState::GameStrip);
        assert_eq!(fsm.current_timer_state().phase, TimerPhase::Finished);
        Ok(())
    }

    #[test]
    fn weather_watch_updates_and_clears_without_mutating_state() -> Result<(), CoreError> {
        let mut fsm = StateMachine::new();
        let weather_rx = fsm.subscribe_weather();
        let mut event_rx = fsm.subscribe_events();

        assert_eq!(fsm.current_weather(), None);
        assert_eq!(*weather_rx.borrow(), None);

        let snap = WeatherSnapshot {
            temp_c: 19,
            kind: crate::config::WeatherKind::PartlyCloudy,
            city: "Istanbul".to_owned(),
            high_c: Some(23),
            low_c: Some(14),
        };
        let state = fsm.handle_event(IslandEvent::WeatherUpdated(Some(snap.clone())))?;
        assert_eq!(state, IslandState::Collapsed);
        assert_eq!(fsm.current_weather(), Some(snap.clone()));
        assert_eq!(*weather_rx.borrow(), Some(snap.clone()));
        assert_eq!(
            event_rx.try_recv(),
            Ok(IslandEvent::WeatherUpdated(Some(snap)))
        );

        let cleared = fsm.handle_event(IslandEvent::WeatherUpdated(None))?;
        assert_eq!(cleared, IslandState::Collapsed);
        assert_eq!(fsm.current_weather(), None);
        assert_eq!(*weather_rx.borrow(), None);
        Ok(())
    }

    #[test]
    fn voice_pill_command_toggles_pill_state_and_restores_prior_state() {
        let mut fsm = StateMachine::new();
        assert_eq!(fsm.current_state(), IslandState::Collapsed);

        let active = fsm.handle_command(IslandCommand::SetVoicePill(true));
        assert_eq!(active, IslandState::Pill(PillKind::Voice));

        let restored = fsm.handle_command(IslandCommand::SetVoicePill(false));
        assert_eq!(restored, IslandState::Collapsed);
    }

    #[test]
    fn assistant_answer_pill_shows_split_card_and_yields_to_new_voice_wake() {
        let mut fsm = StateMachine::new();
        assert_eq!(fsm.current_state(), IslandState::Collapsed);

        let answer = fsm.handle_command(IslandCommand::SetAssistantAnswerPill(true));
        assert_eq!(answer, IslandState::Pill(PillKind::AssistantAnswer));

        let voice = fsm.handle_command(IslandCommand::SetVoicePill(true));
        assert_eq!(voice, IslandState::Pill(PillKind::Voice));

        let back = fsm.handle_command(IslandCommand::SetVoicePill(false));
        assert_eq!(back, IslandState::Pill(PillKind::AssistantAnswer));

        let closed = fsm.handle_command(IslandCommand::SetAssistantAnswerPill(false));
        assert_eq!(closed, IslandState::Collapsed);
    }
}
