use serde::{Deserialize, Serialize};

/// Playback state reported by an active system media session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum MediaPlaybackStatus {
    /// Media is actively playing.
    Playing,
    /// Media playback is paused.
    Paused,
    /// Media playback has stopped.
    Stopped,
    /// Media session is closed or unavailable.
    #[default]
    Closed,
}

/// Descriptive metadata for the active media track.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaMetadata {
    /// Track title.
    pub title: String,
    /// Track artist or creator.
    pub artist: String,
    /// Album or collection title.
    pub album: String,
    /// Source application AUMID or identifier.
    pub app_id: String,
    /// Hex-encoded SHA-256 hash of the current album artwork, if available.
    pub thumbnail_hash: Option<String>,
}

/// Decoded album artwork bytes tagged with their SHA-256 hex digest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaThumbnail {
    /// Hex-encoded SHA-256 digest of `bytes`.
    pub hash: String,
    /// Raw image bytes read from the SMTC stream.
    pub bytes: Vec<u8>,
}

/// Playback timeline snapshot reported by the active system media session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MediaTimeline {
    /// Current playback position relative to track start, in milliseconds.
    pub position_ms: u64,
    /// Total track duration, in milliseconds.
    pub duration_ms: u64,
    /// UTC Unix timestamp (milliseconds) when `position_ms` was sampled.
    pub last_updated_unix_ms: u64,
}
