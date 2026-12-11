use serde::{Deserialize, Serialize};

use crate::error::CoreError;

/// Active local PC Deck HTTP/WebSocket session metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeckSessionInfo {
    /// Full local URL including session token query parameter.
    pub url: String,
    /// Hex-encoded 32-byte cryptographic session token.
    pub token: String,
    /// Ephemeral TCP port bound on `0.0.0.0`.
    pub port: u16,
    /// Rendered SVG QR code encoding `url`.
    pub qr_svg: String,
}

/// Mouse buttons supported by remote trackpad input injection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

/// Media and volume keys supported by remote Deck controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKeyKind {
    PlayPause,
    Next,
    Previous,
    VolumeUp,
    VolumeDown,
    VolumeMute,
}

/// Remote input events transmitted over the authenticated PC Deck WebSocket.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeckInputEvent {
    /// Relative pointer displacement in Mickeys/pixels.
    MouseMove { dx: i32, dy: i32 },
    /// Mouse button press or release.
    MouseClick { button: MouseButton, pressed: bool },
    /// Vertical scroll wheel delta (`WHEEL_DELTA` units, positive = up).
    MouseScroll { delta: i32 },
    /// Media or volume key tap.
    MediaKey(MediaKeyKind),
}

/// OS-agnostic boundary trait implemented by `veil-win32` to inject remote
/// trackpad and key events into the active desktop session.
pub trait InputInjector: Send + Sync {
    /// Injects a single [`DeckInputEvent`] into the host input stream.
    fn inject(&self, event: DeckInputEvent) -> Result<(), CoreError>;
}
