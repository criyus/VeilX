use std::path::Path;
use std::time::Instant;

use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::error::CoreError;

/// Number of customizable widget slots in the 2x2 Widgets tab grid.
pub const WIDGET_SLOT_COUNT: usize = 4;

/// Maximum number of local To-Do items persisted in `todos.toml`.
pub const MAX_TODO_ITEMS: usize = 20;

/// Maximum Unicode scalar characters accepted for a single To-Do item label.
pub const MAX_TODO_TEXT_CHARS: usize = 64;

/// Default secondary city displayed inside the Clock + World Clock widget.
pub const DEFAULT_WORLD_CLOCK_LABEL: &str = "Tokyo";

/// Default UTC offset in minutes for the secondary world clock (`+540` = UTC+09:00).
pub const DEFAULT_WORLD_CLOCK_OFFSET_MINUTES: i32 = 540;

/// Minimum allowed UTC offset in minutes (`UTC-12:00`).
pub const MIN_WORLD_CLOCK_OFFSET_MINUTES: i32 = -720;

/// Maximum allowed UTC offset in minutes (`UTC+14:00`).
pub const MAX_WORLD_CLOCK_OFFSET_MINUTES: i32 = 840;

/// Default countdown duration in seconds for the Timer widget (`300` = 5 minutes).
pub const DEFAULT_WIDGET_TIMER_SECS: u32 = 300;

/// Minimum allowed default duration in seconds for the Timer widget (`10` seconds).
pub const MIN_WIDGET_TIMER_SECS: u32 = 10;

/// Maximum allowed countdown duration in seconds for the Timer widget (`5999` = 99:59).
pub const MAX_WIDGET_TIMER_SECS: u32 = 5_999;

/// Widget card type placed inside one of the four 2x2 Widgets grid slots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WidgetKind {
    #[default]
    ClockWorld,
    Weather,
    Todo,
    Battery,
    Timer,
    SystemStats,
    Photo,
    Empty,
}

impl WidgetKind {
    /// Converts a compact UI selector index (`0..=7`) into a [`WidgetKind`].
    pub const fn from_index(index: i32) -> Self {
        match index {
            0 => Self::ClockWorld,
            1 => Self::Todo,
            2 => Self::Weather,
            3 => Self::Battery,
            4 => Self::Timer,
            5 => Self::SystemStats,
            6 => Self::Photo,
            _ => Self::Empty,
        }
    }

    /// Converts this [`WidgetKind`] into its compact UI selector index (`0..=7`).
    pub const fn to_index(self) -> i32 {
        match self {
            Self::ClockWorld => 0,
            Self::Todo => 1,
            Self::Weather => 2,
            Self::Battery => 3,
            Self::Timer => 4,
            Self::SystemStats => 5,
            Self::Photo => 6,
            Self::Empty => 7,
        }
    }

    /// Returns the short Turkish display name for this widget type.
    pub const fn label_tr(self) -> &'static str {
        match self {
            Self::ClockWorld => "Saat",
            Self::Todo => "Yapılacaklar",
            Self::Weather => "Hava Durumu",
            Self::Battery => "Pil",
            Self::Timer => "Sayaç",
            Self::SystemStats => "Sistem",
            Self::Photo => "Fotoğraf",
            Self::Empty => "Boş",
        }
    }
}

/// Default Timer widget duration in seconds for serde deserialization.
pub const fn default_timer_default_seconds() -> u32 {
    DEFAULT_WIDGET_TIMER_SECS
}

/// Clamps a Timer widget duration in seconds to safe bounds (`10..=5999`).
pub const fn clamp_widget_timer_secs(secs: u32) -> u32 {
    if secs < MIN_WIDGET_TIMER_SECS {
        MIN_WIDGET_TIMER_SECS
    } else if secs > MAX_WIDGET_TIMER_SECS {
        MAX_WIDGET_TIMER_SECS
    } else {
        secs
    }
}

/// Independent per-slot widget configuration persisted for each of the 4 grid slots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WidgetSlotConfig {
    pub kind: WidgetKind,
    #[serde(default = "default_world_clock_label")]
    pub world_clock_label: String,
    #[serde(default = "default_world_clock_offset_minutes")]
    pub world_clock_offset_minutes: i32,
    #[serde(default = "default_timer_default_seconds")]
    pub timer_default_seconds: u32,
    #[serde(default)]
    pub photo_path: Option<String>,
}

impl Default for WidgetSlotConfig {
    fn default() -> Self {
        Self::new(WidgetKind::ClockWorld)
    }
}

impl WidgetSlotConfig {
    /// Constructs a slot configuration with `kind` and default per-slot parameters.
    pub fn new(kind: WidgetKind) -> Self {
        Self {
            kind,
            world_clock_label: default_world_clock_label(),
            world_clock_offset_minutes: default_world_clock_offset_minutes(),
            timer_default_seconds: default_timer_default_seconds(),
            photo_path: None,
        }
    }

    /// Clamps and trims per-slot parameters safely.
    pub fn sanitize(&mut self) {
        let trimmed_wc = self.world_clock_label.trim();
        if trimmed_wc.is_empty() {
            self.world_clock_label = DEFAULT_WORLD_CLOCK_LABEL.to_owned();
        } else if trimmed_wc.len() != self.world_clock_label.len() {
            self.world_clock_label = trimmed_wc.to_owned();
        }
        self.world_clock_offset_minutes =
            clamp_world_clock_offset_minutes(self.world_clock_offset_minutes);
        self.timer_default_seconds = clamp_widget_timer_secs(self.timer_default_seconds);
        if let Some(raw_path) = self.photo_path.as_deref() {
            let trimmed = raw_path.trim();
            if trimmed.is_empty() {
                self.photo_path = None;
            } else if trimmed.len() != raw_path.len() {
                self.photo_path = Some(trimmed.to_owned());
            }
        }
    }
}

/// Returns the default 4 per-slot widget configurations (`[ClockWorld, Todo, Weather, Battery]`).
pub fn default_widget_slot_configs() -> [WidgetSlotConfig; WIDGET_SLOT_COUNT] {
    [
        WidgetSlotConfig::new(WidgetKind::ClockWorld),
        WidgetSlotConfig::new(WidgetKind::Todo),
        WidgetSlotConfig::new(WidgetKind::Weather),
        WidgetSlotConfig::new(WidgetKind::Battery),
    ]
}

/// Runtime countdown state for the `WidgetKind::Timer` card, anchored on `std::time::Instant`.
///
/// Produces zero ticks when idle, paused, or finished.
#[derive(Debug, Clone)]
pub struct WidgetTimerRuntime {
    default_secs: u32,
    total_secs: u32,
    remaining_secs: u32,
    running: bool,
    finished: bool,
    started_at: Option<Instant>,
    base_remaining_secs: u32,
}

impl WidgetTimerRuntime {
    /// Creates an idle timer initialized to `default_secs`.
    pub fn new(default_secs: u32) -> Self {
        let clamped = clamp_widget_timer_secs(default_secs);
        Self {
            default_secs: clamped,
            total_secs: clamped,
            remaining_secs: clamped,
            running: false,
            finished: false,
            started_at: None,
            base_remaining_secs: clamped,
        }
    }

    /// Updates the configured default reset duration. If the timer is currently idle (neither
    /// running nor finished and at its previous default), updates the displayed duration too.
    pub fn set_default_secs(&mut self, secs: u32) {
        let clamped = clamp_widget_timer_secs(secs);
        let was_idle_default =
            !self.running && !self.finished && self.remaining_secs == self.default_secs;
        self.default_secs = clamped;
        if was_idle_default {
            self.total_secs = clamped;
            self.remaining_secs = clamped;
            self.base_remaining_secs = clamped;
        }
    }

    /// Toggles between running and paused states (restarting from `default_secs` if finished or 0).
    pub fn toggle_start_pause(&mut self, now: Instant) {
        if self.running {
            self.sync_elapsed(now);
            self.running = false;
            self.started_at = None;
            self.base_remaining_secs = self.remaining_secs;
            return;
        }

        if self.finished || self.remaining_secs == 0 {
            self.finished = false;
            self.total_secs = self.default_secs;
            self.remaining_secs = self.default_secs;
        }
        self.base_remaining_secs = self.remaining_secs;
        self.started_at = Some(now);
        self.running = true;
    }

    /// Pauses the timer if currently running (no-op if already paused/idle).
    pub fn pause(&mut self, now: Instant) {
        if self.running {
            self.sync_elapsed(now);
            self.running = false;
            self.started_at = None;
            self.base_remaining_secs = self.remaining_secs;
        }
    }

    /// Resumes the timer if paused with remaining time (no-op if already running or finished/0).
    pub fn resume(&mut self, now: Instant) {
        if !self.running && !self.finished && self.remaining_secs > 0 {
            self.base_remaining_secs = self.remaining_secs;
            self.started_at = Some(now);
            self.running = true;
        }
    }

    /// Stops the timer and restores `default_secs`.
    pub fn reset(&mut self) {
        self.running = false;
        self.finished = false;
        self.started_at = None;
        self.total_secs = self.default_secs;
        self.remaining_secs = self.default_secs;
        self.base_remaining_secs = self.default_secs;
    }

    /// Adds `delta_secs` (e.g. `+60` or `+300`) to the countdown, capping at [`MAX_WIDGET_TIMER_SECS`].
    pub fn add_seconds(&mut self, delta_secs: u32, now: Instant) {
        if self.running {
            self.sync_elapsed(now);
        }
        let base = if self.finished { 0 } else { self.remaining_secs };
        let next = base.saturating_add(delta_secs).min(MAX_WIDGET_TIMER_SECS);
        self.finished = false;
        self.remaining_secs = next;
        self.total_secs = self.total_secs.max(next).max(1);
        self.base_remaining_secs = next;
        if self.running {
            self.started_at = Some(now);
        }
    }

    /// Advances the countdown against `now`. Returns `true` only on the exact transition into `finished`.
    pub fn tick(&mut self, now: Instant) -> bool {
        if !self.running {
            return false;
        }
        self.sync_elapsed(now);
        if self.remaining_secs == 0 {
            self.running = false;
            self.finished = true;
            self.started_at = None;
            self.base_remaining_secs = 0;
            return true;
        }
        false
    }

    fn sync_elapsed(&mut self, now: Instant) {
        if let Some(started) = self.started_at {
            let elapsed = u32::try_from(now.saturating_duration_since(started).as_secs())
                .unwrap_or(u32::MAX);
            self.remaining_secs = self.base_remaining_secs.saturating_sub(elapsed);
        }
    }

    pub const fn remaining_secs(&self) -> u32 {
        self.remaining_secs
    }

    pub const fn is_running(&self) -> bool {
        self.running
    }

    pub const fn is_finished(&self) -> bool {
        self.finished
    }

    /// Returns elapsed progress ratio in `0.0..=1.0` (`1.0` when finished).
    pub fn progress(&self) -> f32 {
        if self.finished {
            return 1.0;
        }
        if self.total_secs == 0 {
            return 0.0;
        }
        let done = self.total_secs.saturating_sub(self.remaining_secs);
        (done as f32 / self.total_secs as f32).clamp(0.0, 1.0)
    }
}

/// Default 2x2 widget grid layout (`[ClockWorld, Todo, Weather, Battery]`).
pub const fn default_widget_slots() -> [WidgetKind; WIDGET_SLOT_COUNT] {
    [
        WidgetKind::ClockWorld,
        WidgetKind::Todo,
        WidgetKind::Weather,
        WidgetKind::Battery,
    ]
}

/// Default world clock city label for serde deserialization.
pub fn default_world_clock_label() -> String {
    DEFAULT_WORLD_CLOCK_LABEL.to_owned()
}

/// Default world clock UTC offset in minutes for serde deserialization.
pub const fn default_world_clock_offset_minutes() -> i32 {
    DEFAULT_WORLD_CLOCK_OFFSET_MINUTES
}

/// Clamps a UTC offset in minutes to the valid Earth timezone range (`-720..=840`).
pub const fn clamp_world_clock_offset_minutes(offset_minutes: i32) -> i32 {
    if offset_minutes < MIN_WORLD_CLOCK_OFFSET_MINUTES {
        MIN_WORLD_CLOCK_OFFSET_MINUTES
    } else if offset_minutes > MAX_WORLD_CLOCK_OFFSET_MINUTES {
        MAX_WORLD_CLOCK_OFFSET_MINUTES
    } else {
        offset_minutes
    }
}

/// A selectable world-clock city preset for the Settings UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WorldClockPreset {
    pub label: &'static str,
    pub offset_minutes: i32,
}

/// Curated world clock city presets offered in Settings.
pub const WORLD_CLOCK_PRESETS: &[WorldClockPreset] = &[
    WorldClockPreset {
        label: "Tokyo",
        offset_minutes: 540,
    },
    WorldClockPreset {
        label: "Londra",
        offset_minutes: 0,
    },
    WorldClockPreset {
        label: "New York",
        offset_minutes: -300,
    },
    WorldClockPreset {
        label: "Paris",
        offset_minutes: 60,
    },
    WorldClockPreset {
        label: "Dubai",
        offset_minutes: 240,
    },
    WorldClockPreset {
        label: "Seul",
        offset_minutes: 540,
    },
    WorldClockPreset {
        label: "Sidney",
        offset_minutes: 600,
    },
    WorldClockPreset {
        label: "Los Angeles",
        offset_minutes: -480,
    },
];

/// Formats a UTC `(hour, minute)` shifted by `offset_minutes` into `HH:MM` (24-hour wrap-around).
pub fn format_world_clock_hhmm(utc_hour: u32, utc_minute: u32, offset_minutes: i32) -> String {
    let clamped_offset = clamp_world_clock_offset_minutes(offset_minutes);
    let base_minutes = ((utc_hour % 24) * 60 + (utc_minute % 60)) as i32;
    let shifted = (base_minutes + clamped_offset).rem_euclid(24 * 60);
    let hour = shifted / 60;
    let minute = shifted % 60;
    format!("{hour:02}:{minute:02}")
}

/// Formats a UTC offset in minutes as a compact label (`"UTC+9"`, `"UTC-5"`, `"UTC+5:30"`, `"UTC"`).
pub fn format_world_clock_offset(offset_minutes: i32) -> String {
    let clamped = clamp_world_clock_offset_minutes(offset_minutes);
    if clamped == 0 {
        return "UTC".to_owned();
    }
    let sign = if clamped > 0 { '+' } else { '-' };
    let abs = clamped.unsigned_abs();
    let hours = abs / 60;
    let mins = abs % 60;
    if mins == 0 {
        format!("UTC{sign}{hours}")
    } else {
        format!("UTC{sign}{hours}:{mins:02}")
    }
}

/// Maps a Monday-based weekday index (`0 = Monday .. 6 = Sunday`) to a 3-letter Turkish label.
pub const fn turkish_weekday_short(weekday_mon0: u32) -> &'static str {
    match weekday_mon0 {
        0 => "Pzt",
        1 => "Sal",
        2 => "Çar",
        3 => "Per",
        4 => "Cum",
        5 => "Cmt",
        _ => "Paz",
    }
}

/// Single task entry stored inside the lightweight local To-Do widget.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TodoItem {
    pub id: u64,
    pub text: String,
    #[serde(default)]
    pub done: bool,
}

/// Lightweight local To-Do store capped at [`MAX_TODO_ITEMS`] entries.
///
/// Never writes to disk on load or during idle — callers persist strictly after mutations.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TodoList {
    pub items: Vec<TodoItem>,
    pub next_id: u64,
}

impl Default for TodoList {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            next_id: 1,
        }
    }
}

impl TodoList {
    /// Loads the local To-Do list from `path`, falling back silently to an empty list when the
    /// file does not exist or cannot be parsed (zero disk writes on startup).
    pub fn load_or_default(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref();
        if !path.exists() {
            return Self::default();
        }
        let raw = match std::fs::read_to_string(path) {
            Ok(content) => content,
            Err(err) => {
                warn!(path = %path.display(), error = %err, "failed to read todos.toml; starting empty");
                return Self::default();
            }
        };
        match toml::from_str::<Self>(&raw) {
            Ok(mut list) => {
                list.sanitize();
                debug!(count = list.items.len(), "loaded local To-Do list");
                list
            }
            Err(err) => {
                warn!(path = %path.display(), error = %err, "corrupt todos.toml; starting empty");
                Self::default()
            }
        }
    }

    /// Persists the To-Do list to `path` as TOML (call strictly after add/toggle/delete mutations).
    pub fn save(&self, path: impl AsRef<Path>) -> Result<(), CoreError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|err| CoreError::ConfigIo(err.to_string()))?;
            }
        }
        let serialized =
            toml::to_string_pretty(self).map_err(|err| CoreError::ConfigFormat(err.to_string()))?;
        std::fs::write(path, serialized).map_err(|err| CoreError::ConfigIo(err.to_string()))
    }

    /// Normalizes loaded items: strips blank text, caps at [`MAX_TODO_ITEMS`], and ensures `next_id`
    /// stays strictly greater than any existing item ID.
    pub fn sanitize(&mut self) {
        self.items.retain(|item| !item.text.trim().is_empty());
        self.items.truncate(MAX_TODO_ITEMS);
        for item in &mut self.items {
            item.text = sanitize_todo_text(&item.text);
        }
        let max_id = self.items.iter().map(|i| i.id).max().unwrap_or(0);
        if self.next_id <= max_id {
            self.next_id = max_id.saturating_add(1);
        }
        if self.next_id == 0 {
            self.next_id = 1;
        }
    }

    /// Adds a new incomplete task at the top of the list.
    /// Returns `None` if `raw_text` is empty after trimming or if the 20-item cap is reached.
    pub fn add(&mut self, raw_text: &str) -> Option<&TodoItem> {
        if self.items.len() >= MAX_TODO_ITEMS {
            return None;
        }
        let text = sanitize_todo_text(raw_text);
        if text.is_empty() {
            return None;
        }
        let id = self.next_id.max(1);
        self.next_id = id.saturating_add(1);
        self.items.insert(0, TodoItem { id, text, done: false });
        self.items.first()
    }

    /// Toggles the `done` state of the task with `id`. Returns `true` if the item existed.
    pub fn toggle(&mut self, id: u64) -> bool {
        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
            item.done = !item.done;
            true
        } else {
            false
        }
    }

    /// Deletes the task with `id`. Returns `true` if an item was removed.
    pub fn remove(&mut self, id: u64) -> bool {
        let before = self.items.len();
        self.items.retain(|item| item.id != id);
        self.items.len() < before
    }

    /// Removes all completed (`done == true`) tasks and returns the number removed.
    pub fn clear_done(&mut self) -> usize {
        let before = self.items.len();
        self.items.retain(|item| !item.done);
        before.saturating_sub(self.items.len())
    }

    /// Returns the number of incomplete (`!done`) tasks.
    pub fn remaining_count(&self) -> usize {
        self.items.iter().filter(|item| !item.done).count()
    }

    /// Returns the slice of stored tasks.
    pub fn items(&self) -> &[TodoItem] {
        &self.items
    }
}

fn sanitize_todo_text(raw: &str) -> String {
    let collapsed: String = raw
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = collapsed.chars();
    let truncated: String = chars.by_ref().take(MAX_TODO_TEXT_CHARS).collect();
    truncated
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn widget_kind_indices_and_defaults_roundtrip() {
        let defaults = default_widget_slots();
        assert_eq!(
            defaults,
            [
                WidgetKind::ClockWorld,
                WidgetKind::Todo,
                WidgetKind::Weather,
                WidgetKind::Battery,
            ]
        );
        for kind in [
            WidgetKind::ClockWorld,
            WidgetKind::Todo,
            WidgetKind::Weather,
            WidgetKind::Battery,
            WidgetKind::Timer,
            WidgetKind::SystemStats,
            WidgetKind::Photo,
            WidgetKind::Empty,
        ] {
            assert_eq!(WidgetKind::from_index(kind.to_index()), kind);
            assert!(!kind.label_tr().is_empty());
        }
        assert_eq!(WidgetKind::from_index(99), WidgetKind::Empty);
    }

    #[test]
    fn widget_timer_runtime_handles_start_pause_add_and_finish() {
        let t0 = Instant::now();
        let mut timer = WidgetTimerRuntime::new(60);
        assert_eq!(timer.remaining_secs(), 60);
        assert!(!timer.is_running());
        assert!(!timer.is_finished());

        // Start and advance 25s -> 35s left.
        timer.toggle_start_pause(t0);
        assert!(timer.is_running());
        let t1 = t0 + std::time::Duration::from_secs(25);
        assert!(!timer.tick(t1));
        assert_eq!(timer.remaining_secs(), 35);

        // Pause -> ticking does not advance while paused.
        timer.toggle_start_pause(t1);
        assert!(!timer.is_running());
        let t2 = t1 + std::time::Duration::from_secs(100);
        assert!(!timer.tick(t2));
        assert_eq!(timer.remaining_secs(), 35);

        // Add +60s -> 95s, resume and finish cleanly.
        timer.add_seconds(60, t2);
        assert_eq!(timer.remaining_secs(), 95);
        timer.toggle_start_pause(t2);
        let t3 = t2 + std::time::Duration::from_secs(95);
        assert!(timer.tick(t3));
        assert!(timer.is_finished());
        assert!(!timer.is_running());
        assert_eq!(timer.remaining_secs(), 0);

        timer.reset();
        assert_eq!(timer.remaining_secs(), 60);
        assert!(!timer.is_finished());
    }

    #[test]
    fn world_clock_formatting_handles_positive_negative_and_midnight_wrap() {
        assert_eq!(format_world_clock_hhmm(15, 30, 540), "00:30"); // UTC+9 next day
        assert_eq!(format_world_clock_hhmm(2, 15, -300), "21:15"); // UTC-5 prev day
        assert_eq!(format_world_clock_hhmm(10, 5, 330), "15:35"); // UTC+5:30
        assert_eq!(format_world_clock_offset(540), "UTC+9");
        assert_eq!(format_world_clock_offset(-300), "UTC-5");
        assert_eq!(format_world_clock_offset(330), "UTC+5:30");
        assert_eq!(format_world_clock_offset(0), "UTC");
        assert_eq!(turkish_weekday_short(0), "Pzt");
        assert_eq!(turkish_weekday_short(6), "Paz");
    }

    #[test]
    fn todo_list_enforces_cap_mutations_and_disk_roundtrip() -> Result<(), CoreError> {
        let mut list = TodoList::default();
        assert!(list.add("   ").is_none());

        for idx in 0..MAX_TODO_ITEMS {
            assert!(list.add(&format!("Task {idx}")).is_some());
        }
        assert_eq!(list.items().len(), MAX_TODO_ITEMS);
        assert_eq!(list.remaining_count(), MAX_TODO_ITEMS);
        // 21st item is rejected.
        assert!(list.add("Overflow task").is_none());

        let first_id = list.items()[0].id;
        assert!(list.toggle(first_id));
        assert_eq!(list.remaining_count(), MAX_TODO_ITEMS - 1);
        assert!(list.toggle(first_id));
        assert_eq!(list.remaining_count(), MAX_TODO_ITEMS);

        assert!(list.remove(first_id));
        assert_eq!(list.items().len(), MAX_TODO_ITEMS - 1);
        assert!(!list.remove(999_999));

        let next_id = list.items()[0].id;
        assert!(list.toggle(next_id));
        assert_eq!(list.clear_done(), 1);
        assert_eq!(list.clear_done(), 0);
        assert_eq!(list.items().len(), MAX_TODO_ITEMS - 2);

        let temp_dir = std::env::temp_dir().join(format!(
            "veil_core_todo_test_{}",
            std::process::id()
        ));
        let path = temp_dir.join("todos.toml");
        list.save(&path)?;
        let reloaded = TodoList::load_or_default(&path);
        assert_eq!(reloaded.items(), list.items());
        let _ = std::fs::remove_dir_all(&temp_dir);
        Ok(())
    }
}
