use std::time::Instant;

use chrono::Local;
use veil_core::{HardwareStats, IslandState};
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::Nvml;
use sysinfo::{CpuRefreshKind, MemoryRefreshKind, Networks, RefreshKind, System};
use tracing::{debug, info, warn};

const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const BITS_PER_MEGABIT: f64 = 1_000_000.0;
const MAX_NET_DELTA_SECS: f64 = 5.0;
const MIN_NET_DELTA_SECS: f64 = 0.05;

/// Returns `true` strictly when hardware telemetry sampling should be active.
pub const fn should_sample_for_state(state: &IslandState) -> bool {
    matches!(state, IslandState::GameStrip)
}

/// Clamps and rounds a floating-point utilization percentage into `0..=100`.
pub fn clamp_percent_f32(value: f32) -> u8 {
    if !value.is_finite() || value <= 0.0 {
        return 0;
    }
    value.clamp(0.0, 100.0).round() as u8
}

/// Clamps an integer utilization percentage into `0..=100`.
pub fn clamp_percent_u32(value: u32) -> u8 {
    u8::try_from(value.min(100)).unwrap_or(100)
}

/// Clamps a temperature reading in degrees Celsius into `0..=255`.
pub fn clamp_temp_c(value: u32) -> u8 {
    u8::try_from(value.min(u32::from(u8::MAX))).unwrap_or(u8::MAX)
}

/// Converts a raw byte count into GiB rounded to one decimal place (e.g. `14.2`).
pub fn bytes_to_gb_tenths(bytes: u64) -> f32 {
    let gib = (bytes as f64) / BYTES_PER_GIB;
    let rounded = (gib * 10.0).round() / 10.0;
    if rounded.is_finite() && rounded > 0.0 {
        rounded as f32
    } else {
        0.0
    }
}

/// Converts received byte delta over `elapsed_secs` into Mbps rounded to one decimal place.
pub fn bytes_per_sec_to_mbps(bytes: u64, elapsed_secs: f64) -> f32 {
    if bytes == 0 || !elapsed_secs.is_finite() || elapsed_secs < MIN_NET_DELTA_SECS {
        return 0.0;
    }
    let mbps = ((bytes as f64) * 8.0) / (BITS_PER_MEGABIT * elapsed_secs);
    let rounded = (mbps * 10.0).round() / 10.0;
    if rounded.is_finite() && rounded > 0.0 {
        rounded as f32
    } else {
        0.0
    }
}

/// Computes RAM utilization percentage (`0..=100`) from used and total byte counts.
pub fn compute_ram_percent(used_bytes: u64, total_bytes: u64) -> u8 {
    if total_bytes == 0 {
        return 0;
    }
    let ratio = (used_bytes as f64) / (total_bytes as f64);
    let pct = (ratio * 100.0).clamp(0.0, 100.0).round();
    pct as u8
}

/// Abstraction over hardware metric collection (enables deterministic unit testing).
pub trait HardwareSampler: Send + 'static {
    /// Collects a single snapshot of CPU, RAM, network download, local clock, and optional GPU telemetry.
    fn sample(&mut self) -> HardwareStats;
}

/// Real host hardware telemetry sampler backed by `sysinfo` (CPU, RAM, and network counters only;
/// zero process scans) and optional dynamic `nvml-wrapper` GPU queries.
pub struct SystemHardwareSampler {
    system: Option<System>,
    networks: Option<Networks>,
    last_net_sample_at: Option<Instant>,
    nvml_checked: bool,
    nvml: Option<Nvml>,
    gpu_device_unavailable_logged: bool,
}

impl Default for SystemHardwareSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemHardwareSampler {
    /// Initializes lightweight `sysinfo::System` (CPU + RAM only) and `sysinfo::Networks`
    /// backends without enumerating processes or disks.
    pub fn new() -> Self {
        let specifics = RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing().with_usage())
            .with_memory(MemoryRefreshKind::nothing().with_ram());
        let system = match System::new_with_specifics(specifics) {
            Ok(mut sys) => {
                // Prime initial CPU ticks baseline once so subsequent 1s samples compute accurate deltas.
                sys.refresh_cpu_usage();
                Some(sys)
            }
            Err(err) => {
                warn!(
                    error = %err,
                    "failed to initialize sysinfo CPU/RAM backend; CPU/RAM metrics will read zero"
                );
                None
            }
        };

        let networks = match Networks::new_with_refreshed_list() {
            Ok(nets) => Some(nets),
            Err(err) => {
                warn!(
                    error = %err,
                    "failed to initialize sysinfo network backend; download Mbps will read 0.0"
                );
                None
            }
        };

        Self {
            system,
            networks,
            last_net_sample_at: None,
            nvml_checked: false,
            nvml: None,
            gpu_device_unavailable_logged: false,
        }
    }

    fn ensure_nvml_initialized(&mut self) {
        if self.nvml_checked {
            return;
        }
        self.nvml_checked = true;

        match Nvml::init() {
            Ok(nvml) => {
                info!("NVML initialized dynamically for GameStrip GPU telemetry");
                self.nvml = Some(nvml);
            }
            Err(err) => {
                info!(
                    error = %err,
                    "NVML unavailable on this host; GPU telemetry disabled for GameStrip"
                );
                self.nvml = None;
            }
        }
    }

    fn sample_gpu(&mut self) -> (Option<u8>, Option<u8>) {
        self.ensure_nvml_initialized();
        let Some(nvml) = self.nvml.as_ref() else {
            return (None, None);
        };

        let device = match nvml.device_by_index(0) {
            Ok(dev) => dev,
            Err(err) => {
                if !self.gpu_device_unavailable_logged {
                    self.gpu_device_unavailable_logged = true;
                    info!(
                        error = %err,
                        "NVML GPU device 0 unavailable; hiding GPU metrics in GameStrip"
                    );
                }
                return (None, None);
            }
        };

        let gpu_percent = match device.utilization_rates() {
            Ok(rates) => Some(clamp_percent_u32(rates.gpu)),
            Err(err) => {
                debug!(error = %err, "NVML utilization_rates query failed");
                None
            }
        };

        let gpu_temp_c = match device.temperature(TemperatureSensor::Gpu) {
            Ok(temp) => Some(clamp_temp_c(temp)),
            Err(err) => {
                debug!(error = %err, "NVML GPU temperature query failed");
                None
            }
        };

        (gpu_percent, gpu_temp_c)
    }

    fn sample_network_down_mbps(&mut self, now: Instant) -> f32 {
        let Some(networks) = self.networks.as_mut() else {
            return 0.0;
        };

        networks.refresh(true);
        let received_bytes: u64 = networks
            .values()
            .fold(0u64, |acc, data| acc.saturating_add(data.received()));

        let prev = self.last_net_sample_at.replace(now);
        let Some(prev_instant) = prev else {
            return 0.0;
        };

        let elapsed = now.saturating_duration_since(prev_instant).as_secs_f64();
        if elapsed > MAX_NET_DELTA_SECS {
            // Returning from idle sleep: reset baseline without emitting a stale spike.
            return 0.0;
        }

        bytes_per_sec_to_mbps(received_bytes, elapsed)
    }
}

impl HardwareSampler for SystemHardwareSampler {
    fn sample(&mut self) -> HardwareStats {
        let now = Instant::now();
        let (cpu_percent, ram_used_gb, ram_total_gb, ram_percent) =
            if let Some(sys) = self.system.as_mut() {
                // Strictly refresh ONLY CPU usage and RAM — never scan the process list.
                sys.refresh_cpu_usage();
                sys.refresh_memory();

                let cpu_pct = clamp_percent_f32(sys.global_cpu_usage());
                let used_bytes = sys.used_memory();
                let total_bytes = sys.total_memory();
                (
                    cpu_pct,
                    bytes_to_gb_tenths(used_bytes),
                    bytes_to_gb_tenths(total_bytes),
                    compute_ram_percent(used_bytes, total_bytes),
                )
            } else {
                (0, 0.0, 0.0, 0)
            };

        let (gpu_percent, gpu_temp_c) = self.sample_gpu();
        let net_down_mbps = self.sample_network_down_mbps(now);
        let clock_hhmm = Local::now().format("%H:%M").to_string();

        HardwareStats {
            fps: None,
            cpu_percent,
            cpu_temp_c: None,
            ram_used_gb,
            ram_total_gb,
            ram_percent,
            gpu_percent,
            gpu_temp_c,
            net_down_mbps,
            clock_hhmm,
        }
        .normalized()
    }
}

#[cfg(test)]
mod tests {
    use veil_core::{ActiveTab, PillKind};

    use super::*;

    #[test]
    fn percent_and_temp_clamping_handles_edge_values() {
        assert_eq!(clamp_percent_f32(-5.0), 0);
        assert_eq!(clamp_percent_f32(f32::NAN), 0);
        assert_eq!(clamp_percent_f32(f32::INFINITY), 0);
        assert_eq!(clamp_percent_f32(23.6), 24);
        assert_eq!(clamp_percent_f32(104.9), 100);

        assert_eq!(clamp_percent_u32(0), 0);
        assert_eq!(clamp_percent_u32(68), 68);
        assert_eq!(clamp_percent_u32(150), 100);

        assert_eq!(clamp_temp_c(64), 64);
        assert_eq!(clamp_temp_c(320), 255);
    }

    #[test]
    fn bytes_to_gb_and_ram_percent_round_cleanly() {
        let gib = 1024_u64 * 1024 * 1024;
        assert_eq!(bytes_to_gb_tenths(0), 0.0);
        assert_eq!(bytes_to_gb_tenths(16 * gib), 16.0);
        let used = (14.24 * BYTES_PER_GIB) as u64;
        assert!((bytes_to_gb_tenths(used) - 14.2).abs() < 0.01);

        assert_eq!(compute_ram_percent(0, 0), 0);
        assert_eq!(compute_ram_percent(16 * gib, 32 * gib), 50);
        assert_eq!(compute_ram_percent(40 * gib, 32 * gib), 100);
    }

    #[test]
    fn network_mbps_conversion_rounds_to_tenths_and_guards_invalid_elapsed() {
        // 125_000 bytes/sec * 8 = 1_000_000 bits/sec = 1.0 Mbps
        assert!((bytes_per_sec_to_mbps(125_000, 1.0) - 1.0).abs() < 0.01);
        // 1_562_500 bytes/sec = 12.5 Mbps
        assert!((bytes_per_sec_to_mbps(1_562_500, 1.0) - 12.5).abs() < 0.01);
        assert_eq!(bytes_per_sec_to_mbps(0, 1.0), 0.0);
        assert_eq!(bytes_per_sec_to_mbps(125_000, 0.0), 0.0);
        assert_eq!(bytes_per_sec_to_mbps(125_000, f64::NAN), 0.0);
    }

    #[test]
    fn state_gate_only_samples_in_game_strip() {
        assert!(should_sample_for_state(&IslandState::GameStrip));
        assert!(!should_sample_for_state(&IslandState::Collapsed));
        assert!(!should_sample_for_state(&IslandState::Hidden));
        assert!(!should_sample_for_state(&IslandState::DropZone));
        assert!(!should_sample_for_state(&IslandState::Pill(PillKind::Media)));
        assert!(!should_sample_for_state(&IslandState::Expanded(
            ActiveTab::Media
        )));
    }
}
