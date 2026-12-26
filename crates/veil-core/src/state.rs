use serde::{Deserialize, Serialize};

/// Logical pixel dimensions (at 96 DPI / 100% scale).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogicalSize {
    pub width: u32,
    pub height: u32,
}

impl LogicalSize {
    /// Creates a new logical size.
    pub const fn new(width: u32, height: u32) -> Self {
        Self { width, height }
    }
}

/// Compact summary variant shown when the island is in [`IslandState::Pill`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PillKind {
    /// Active media playback summary.
    Media,
    /// Ongoing voice/video call indicator.
    Call,
    /// Short transient notification summary.
    Notification,
    /// Transient microphone mute/unmute status toast.
    Mic,
    /// Active or completed Pomodoro / countdown timer pill.
    Timer,
    /// Active voice assistant listening, processing, or rejection feedback pill.
    Voice,
    /// Medium-sized split assistant answer card (Left VeilX Eyes + Right 3-line reply).
    AssistantAnswer,
}

/// Active tab displayed while the island is in [`IslandState::Expanded`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ActiveTab {
    #[default]
    Media,
    Shelf,
    Clipboard,
    Deck,
    Timer,
    Launcher,
    Widgets,
    Assistant,
    Controls,
    Audio,
    QuickLinks,
    Notifications,
}

/// Central state of the Dynamic Island overlay.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum IslandState {
    /// Exclusive fullscreen active or explicitly hidden by the user.
    Hidden,
    /// Passive compact pill anchored to the top-center of the primary monitor.
    Collapsed,
    /// Compact live summary pill for active media, call, or brief notification.
    Pill(PillKind),
    /// Full interactive card expanded via hover or explicit command.
    Expanded(ActiveTab),
    /// File shelf opened while dragging files with the left mouse button.
    DropZone,
    /// Thin strip used in borderless/windowed fullscreen games.
    GameStrip,
}

impl IslandState {
    /// Returns the target logical pixel dimensions (at 96 DPI) for this state.
    pub const fn logical_size(&self) -> LogicalSize {
        match self {
            Self::Hidden => LogicalSize::new(0, 0),
            Self::Collapsed => LogicalSize::new(160, 32),
            Self::Pill(_) => LogicalSize::new(220, 36),
            Self::Expanded(_) => LogicalSize::new(420, 160),
            Self::DropZone => LogicalSize::new(360, 120),
            Self::GameStrip => LogicalSize::new(480, 26),
        }
    }

    /// Returns `true` when the overlay window should be hidden.
    pub const fn is_hidden(&self) -> bool {
        matches!(self, Self::Hidden)
    }

    /// Returns `true` when the island is expanded.
    pub const fn is_expanded(&self) -> bool {
        matches!(self, Self::Expanded(_))
    }
}
