use serde::{Deserialize, Serialize};

/// Snapshot of host hardware telemetry displayed in [`crate::IslandState::GameStrip`].
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct HardwareStats {
    /// Real-time game frame rate measured via Windows ETW (`Microsoft-Windows-DXGI`),
    /// strictly `None` unless real ETW frames are arriving for the active game PID.
    pub fps: Option<u16>,
    /// Global CPU utilization percentage (`0..=100`).
    pub cpu_percent: u8,
    /// CPU package temperature in degrees Celsius when available (`None` when unread).
    pub cpu_temp_c: Option<u8>,
    /// Used physical RAM in GiB (e.g. `14.2`).
    pub ram_used_gb: f32,
    /// Total physical RAM in GiB (e.g. `32.0`).
    pub ram_total_gb: f32,
    /// Physical RAM utilization percentage (`0..=100`).
    pub ram_percent: u8,
    /// GPU core utilization percentage (`0..=100`), if available.
    pub gpu_percent: Option<u8>,
    /// GPU core temperature in degrees Celsius, if available.
    pub gpu_temp_c: Option<u8>,
    /// Aggregate network download throughput across active interfaces in Mbps.
    pub net_down_mbps: f32,
    /// Local host clock formatted as `HH:MM`.
    pub clock_hhmm: String,
}

impl HardwareStats {
    /// Normalizes telemetry fields by clamping percentages to `0..=100`
    /// and sanitizing non-finite or negative floating-point values.
    pub fn normalized(mut self) -> Self {
        let total_gb = sanitize_non_negative_f32(self.ram_total_gb);
        let used_gb = if total_gb > 0.0 {
            sanitize_non_negative_f32(self.ram_used_gb).min(total_gb)
        } else {
            sanitize_non_negative_f32(self.ram_used_gb)
        };

        self.cpu_percent = self.cpu_percent.min(100);
        self.ram_used_gb = used_gb;
        self.ram_total_gb = total_gb;
        self.ram_percent = self.ram_percent.min(100);
        self.gpu_percent = self.gpu_percent.map(|v| v.min(100));
        self.net_down_mbps = sanitize_non_negative_f32(self.net_down_mbps);
        self
    }
}

fn sanitize_non_negative_f32(value: f32) -> f32 {
    if value.is_finite() && value > 0.0 {
        value
    } else {
        0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalized_clamps_percentages_and_sanitizes_floats() {
        let stats = HardwareStats {
            fps: Some(182),
            cpu_percent: 142,
            cpu_temp_c: None,
            ram_used_gb: 40.0,
            ram_total_gb: 32.0,
            ram_percent: 110,
            gpu_percent: Some(120),
            gpu_temp_c: Some(87),
            net_down_mbps: 1.4,
            clock_hhmm: "12:09".to_owned(),
        }
        .normalized();
        assert_eq!(stats.fps, Some(182));
        assert_eq!(stats.cpu_percent, 100);
        assert_eq!(stats.cpu_temp_c, None);
        assert_eq!(stats.ram_used_gb, 32.0);
        assert_eq!(stats.ram_total_gb, 32.0);
        assert_eq!(stats.ram_percent, 100);
        assert_eq!(stats.gpu_percent, Some(100));
        assert_eq!(stats.gpu_temp_c, Some(87));
        assert_eq!(stats.net_down_mbps, 1.4);
        assert_eq!(stats.clock_hhmm, "12:09");

        let invalid = HardwareStats {
            fps: None,
            cpu_percent: 15,
            cpu_temp_c: None,
            ram_used_gb: f32::NAN,
            ram_total_gb: -8.0,
            ram_percent: 20,
            gpu_percent: None,
            gpu_temp_c: None,
            net_down_mbps: f32::NEG_INFINITY,
            clock_hhmm: String::new(),
        }
        .normalized();
        assert_eq!(invalid.ram_used_gb, 0.0);
        assert_eq!(invalid.ram_total_gb, 0.0);
        assert_eq!(invalid.net_down_mbps, 0.0);
    }
}
