use serde::{Deserialize, Serialize};

/// Snapshot of the default system audio output endpoint volume and mute state.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AudioState {
    /// Master scalar volume in `[0.0, 1.0]`.
    pub volume: f32,
    /// Whether the default output endpoint is currently muted.
    pub muted: bool,
    /// Human-readable friendly name of the active output endpoint.
    pub device_name: String,
}

/// Snapshot of the default system audio capture (microphone) endpoint availability and mute state.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MicState {
    /// Whether an active default microphone capture endpoint is present.
    pub available: bool,
    /// Whether the default microphone is currently muted.
    pub muted: bool,
    /// Human-readable friendly name of the active capture endpoint.
    pub device_name: String,
}

impl Default for AudioState {
    fn default() -> Self {
        Self {
            volume: 0.0,
            muted: false,
            device_name: String::new(),
        }
    }
}

impl AudioState {
    /// Creates an [`AudioState`] with `volume` clamped to `[0.0, 1.0]` (NaN maps to `0.0`).
    pub fn normalized(volume: f32, muted: bool, device_name: String) -> Self {
        Self {
            volume: clamp_scalar_volume(volume),
            muted,
            device_name,
        }
    }
}

/// Clamps a master scalar volume into `[0.0, 1.0]`, sanitizing `NaN`/infinities cleanly.
pub fn clamp_scalar_volume(volume: f32) -> f32 {
    if volume.is_nan() {
        0.0
    } else {
        volume.clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_volume_bounds_and_nan() {
        assert_eq!(clamp_scalar_volume(f32::NAN), 0.0);
        assert_eq!(clamp_scalar_volume(-0.4), 0.0);
        assert_eq!(clamp_scalar_volume(1.8), 1.0);
        assert_eq!(clamp_scalar_volume(0.65), 0.65);

        let state = AudioState::normalized(1.5, true, "Headphones".to_owned());
        assert_eq!(state.volume, 1.0);
        assert!(state.muted);
        assert_eq!(state.device_name, "Headphones");
    }
}
