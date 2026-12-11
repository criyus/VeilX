use serde::{Deserialize, Serialize};

/// OS-independent snapshot of a physical display monitor in virtual-desktop coordinates.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    /// Display device identifier (e.g. `\\.\DISPLAY1`).
    pub device_name: String,
    /// Human-readable display label (e.g. `DISPLAY1 (1920×1080)`).
    pub label: String,
    /// Left origin in physical virtual-screen coordinates (may be negative on left monitors).
    pub x: i32,
    /// Top origin in physical virtual-screen coordinates (may be negative on upper monitors).
    pub y: i32,
    /// Monitor width in physical pixels.
    pub width: i32,
    /// Monitor height in physical pixels.
    pub height: i32,
    /// Effective per-monitor DPI scale factor (`dpi / 96.0`, e.g. `1.0`, `1.25`, `1.5`, `2.0`).
    pub dpi_scale: f32,
    /// `true` when this display is the Windows primary monitor.
    pub is_primary: bool,
}

impl MonitorInfo {
    /// Returns the effective integer DPI (`96` at 100% scale), falling back to `96` if invalid.
    pub fn effective_dpi(&self) -> u32 {
        if !self.dpi_scale.is_finite() || self.dpi_scale <= 0.0 {
            return 96;
        }
        let clamped = self.dpi_scale.clamp(0.5, 4.0);
        let dpi = (clamped * 96.0).round() as u32;
        dpi.max(48)
    }

    /// Returns the device name stripped of the Windows `\\.\` prefix (e.g. `DISPLAY1`).
    pub fn short_device_name(&self) -> &str {
        self.device_name
            .strip_prefix(r"\\.\")
            .unwrap_or(self.device_name.as_str())
    }
}

/// User preference selecting which monitor anchors the Dynamic Island overlay.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum MonitorPreference {
    /// Always anchor on the Windows primary monitor.
    #[default]
    Primary,
    /// Follow the monitor containing the active foreground window.
    ActiveWindow,
    /// Anchor on a specific display device (falls back silently to `Primary` if disconnected).
    Fixed { device_name: String },
}

/// Pure resolver choosing the target [`MonitorInfo`] according to `pref` and the optional
/// `active_device` (device name of the foreground window's monitor).
///
/// Always falls back silently to the primary monitor (or the first available monitor if none
/// is flagged `is_primary`) when a `Fixed` or `ActiveWindow` monitor is unavailable.
pub fn resolve_target_monitor<'a>(
    monitors: &'a [MonitorInfo],
    pref: &MonitorPreference,
    active_device: Option<&str>,
) -> Option<&'a MonitorInfo> {
    if monitors.is_empty() {
        return None;
    }

    let primary_or_first = || {
        monitors
            .iter()
            .find(|mon| mon.is_primary)
            .or_else(|| monitors.first())
    };

    let find_by_device = |name: &str| {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            return None;
        }
        monitors
            .iter()
            .find(|mon| mon.device_name.eq_ignore_ascii_case(trimmed))
    };

    match pref {
        MonitorPreference::Primary => primary_or_first(),
        MonitorPreference::ActiveWindow => active_device
            .and_then(find_by_device)
            .or_else(primary_or_first),
        MonitorPreference::Fixed { device_name } => {
            find_by_device(device_name).or_else(primary_or_first)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_monitors() -> Vec<MonitorInfo> {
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
                x: -2560,
                y: 0,
                width: 2560,
                height: 1440,
                dpi_scale: 1.5,
                is_primary: false,
            },
        ]
    }

    #[test]
    fn empty_monitor_list_returns_none() {
        assert_eq!(
            resolve_target_monitor(&[], &MonitorPreference::Primary, None),
            None
        );
        assert_eq!(
            resolve_target_monitor(&[], &MonitorPreference::ActiveWindow, Some(r"\\.\DISPLAY1")),
            None
        );
    }

    #[test]
    fn primary_preference_picks_primary_or_first_when_unflagged() {
        let monitors = sample_monitors();
        let resolved = resolve_target_monitor(
            &monitors,
            &MonitorPreference::Primary,
            Some(r"\\.\DISPLAY2"),
        );
        assert_eq!(resolved, Some(&monitors[0]));

        let mut no_primary = sample_monitors();
        no_primary[0].is_primary = false;
        let fallback = resolve_target_monitor(&no_primary, &MonitorPreference::Primary, None);
        assert_eq!(fallback, Some(&no_primary[0]));
    }

    #[test]
    fn active_window_preference_follows_active_device_with_primary_fallback() {
        let monitors = sample_monitors();

        // Case-insensitive match picks DISPLAY2.
        let resolved = resolve_target_monitor(
            &monitors,
            &MonitorPreference::ActiveWindow,
            Some(r"\\.\display2"),
        );
        assert_eq!(resolved, Some(&monitors[1]));

        // Unknown or missing active device falls back silently to primary.
        let missing = resolve_target_monitor(
            &monitors,
            &MonitorPreference::ActiveWindow,
            Some(r"\\.\DISPLAY9"),
        );
        assert_eq!(missing, Some(&monitors[0]));

        let none = resolve_target_monitor(&monitors, &MonitorPreference::ActiveWindow, None);
        assert_eq!(none, Some(&monitors[0]));
    }

    #[test]
    fn fixed_preference_picks_device_and_falls_back_silently_when_disconnected() {
        let monitors = sample_monitors();

        let fixed_ok = resolve_target_monitor(
            &monitors,
            &MonitorPreference::Fixed {
                device_name: r"\\.\DISPLAY2".to_owned(),
            },
            Some(r"\\.\DISPLAY1"),
        );
        assert_eq!(fixed_ok, Some(&monitors[1]));

        // Disconnected monitor falls back silently to primary without error.
        let disconnected = resolve_target_monitor(
            &monitors,
            &MonitorPreference::Fixed {
                device_name: r"\\.\DISPLAY3".to_owned(),
            },
            Some(r"\\.\DISPLAY2"),
        );
        assert_eq!(disconnected, Some(&monitors[0]));
    }

    #[test]
    fn monitor_info_helpers_compute_dpi_and_short_name() {
        let monitors = sample_monitors();
        assert_eq!(monitors[0].effective_dpi(), 96);
        assert_eq!(monitors[0].short_device_name(), "DISPLAY1");
        assert_eq!(monitors[1].effective_dpi(), 144);
        assert_eq!(monitors[1].short_device_name(), "DISPLAY2");

        let invalid_dpi = MonitorInfo {
            dpi_scale: f32::NAN,
            ..monitors[0].clone()
        };
        assert_eq!(invalid_dpi.effective_dpi(), 96);
    }

    #[test]
    fn monitor_preference_serializes_with_mode_tag() -> Result<(), toml::ser::Error> {
        let primary = toml::to_string(&MonitorPreference::Primary)?;
        assert!(primary.contains(r#"mode = "primary""#));

        let active = toml::to_string(&MonitorPreference::ActiveWindow)?;
        assert!(active.contains(r#"mode = "active_window""#));

        let fixed = toml::to_string(&MonitorPreference::Fixed {
            device_name: r"\\.\DISPLAY2".to_owned(),
        })?;
        assert!(fixed.contains(r#"mode = "fixed""#));
        assert!(fixed.contains("DISPLAY2"));
        Ok(())
    }
}
