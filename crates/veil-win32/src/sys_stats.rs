//! Zero-extra-dependency, zero-background-thread Win32 CPU & RAM reader for the
//! `WidgetKind::SystemStats` card.
//!
//! Uses `GetSystemTimes` (idle/kernel/user delta) and `GlobalMemoryStatusEx` directly.
//! Callers invoke [`SystemStatsReader::sample`] on demand strictly while the Widgets tab
//! or the Settings Widgets preview is visible (`0%` idle CPU otherwise).

use std::mem::size_of;

use windows::Win32::Foundation::FILETIME;
use windows::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
use windows::Win32::System::Threading::GetSystemTimes;

const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

/// Instantaneous CPU and RAM snapshot displayed by the `SystemStats` widget.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SystemStatsSnapshot {
    /// Total system CPU utilization percentage (`0..=100`).
    pub cpu_percent: u8,
    /// Physical memory load percentage (`0..=100`).
    pub ram_percent: u8,
    /// Used physical memory in GiB.
    pub ram_used_gb: f32,
    /// Total installed physical memory in GiB.
    pub ram_total_gb: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CpuTimesRaw {
    idle: u64,
    kernel: u64,
    user: u64,
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime)
}

/// Pure delta calculation for Win32 `GetSystemTimes` (where `kernel` already includes `idle`).
pub(crate) fn compute_cpu_percent_delta(
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    curr_idle: u64,
    curr_kernel: u64,
    curr_user: u64,
) -> u8 {
    let d_idle = curr_idle.saturating_sub(prev_idle);
    let d_kernel = curr_kernel.saturating_sub(prev_kernel);
    let d_user = curr_user.saturating_sub(prev_user);
    let total = d_kernel.saturating_add(d_user);
    if total == 0 {
        return 0;
    }
    let busy = total.saturating_sub(d_idle);
    let pct = ((busy as f64 / total as f64) * 100.0).round();
    pct.clamp(0.0, 100.0) as u8
}

/// Converts raw physical byte totals into `(used_gib, total_gib)`.
pub(crate) fn compute_ram_gib(total_bytes: u64, avail_bytes: u64) -> (f32, f32) {
    let used_bytes = total_bytes.saturating_sub(avail_bytes);
    let used_gb = (used_bytes as f64 / BYTES_PER_GIB) as f32;
    let total_gb = (total_bytes as f64 / BYTES_PER_GIB) as f32;
    (used_gb.max(0.0), total_gb.max(0.0))
}

/// Lightweight stateful Win32 CPU/RAM reader (holds only the previous `GetSystemTimes` sample).
#[derive(Debug, Default)]
pub struct SystemStatsReader {
    prev_cpu: Option<CpuTimesRaw>,
    last_cpu_percent: u8,
}

impl SystemStatsReader {
    /// Creates a new unprimed reader (no OS calls until [`Self::sample`] is invoked).
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears the cached CPU time baseline (call when pausing the 1s widget timer).
    pub fn reset(&mut self) {
        self.prev_cpu = None;
    }

    /// Reads current CPU% (`GetSystemTimes` delta) and RAM usage (`GlobalMemoryStatusEx`).
    pub fn sample(&mut self) -> SystemStatsSnapshot {
        let mut idle_ft = FILETIME::default();
        let mut kernel_ft = FILETIME::default();
        let mut user_ft = FILETIME::default();

        // SAFETY: All three pointers reference valid stack-allocated `FILETIME` structs.
        if unsafe { GetSystemTimes(Some(&mut idle_ft), Some(&mut kernel_ft), Some(&mut user_ft)) }
            .is_ok()
        {
            let curr = CpuTimesRaw {
                idle: filetime_to_u64(idle_ft),
                kernel: filetime_to_u64(kernel_ft),
                user: filetime_to_u64(user_ft),
            };
            if let Some(prev) = self.prev_cpu {
                self.last_cpu_percent = compute_cpu_percent_delta(
                    prev.idle,
                    prev.kernel,
                    prev.user,
                    curr.idle,
                    curr.kernel,
                    curr.user,
                );
            }
            self.prev_cpu = Some(curr);
        }

        let mut mem = MEMORYSTATUSEX {
            dwLength: u32::try_from(size_of::<MEMORYSTATUSEX>()).unwrap_or(64),
            ..Default::default()
        };
        // SAFETY: `mem` is zero-initialized with `dwLength` set to `size_of::<MEMORYSTATUSEX>()`.
        let (ram_percent, ram_used_gb, ram_total_gb) =
            if unsafe { GlobalMemoryStatusEx(&mut mem) }.is_ok() {
                let pct = u8::try_from(mem.dwMemoryLoad.min(100)).unwrap_or(100);
                let (used_gb, total_gb) = compute_ram_gib(mem.ullTotalPhys, mem.ullAvailPhys);
                (pct, used_gb, total_gb)
            } else {
                (0, 0.0, 0.0)
            };

        SystemStatsSnapshot {
            cpu_percent: self.last_cpu_percent,
            ram_percent,
            ram_used_gb,
            ram_total_gb,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_delta_and_ram_gib_math_are_accurate() {
        // 100 total ticks, 75 idle -> 25% busy.
        assert_eq!(compute_cpu_percent_delta(100, 110, 20, 175, 200, 30), 25);
        // Zero delta -> 0% without division by zero.
        assert_eq!(compute_cpu_percent_delta(50, 50, 50, 50, 50, 50), 0);
        // 100% busy (idle unchanged).
        assert_eq!(compute_cpu_percent_delta(100, 100, 50, 100, 140, 110), 100);

        let total = 16u64 * 1024 * 1024 * 1024;
        let avail = 6u64 * 1024 * 1024 * 1024;
        let (used, tot) = compute_ram_gib(total, avail);
        assert!((used - 10.0).abs() < 0.01);
        assert!((tot - 16.0).abs() < 0.01);
    }

    #[test]
    fn live_system_stats_reader_samples_within_bounds() {
        let mut reader = SystemStatsReader::new();
        let first = reader.sample();
        assert!(first.cpu_percent <= 100);
        assert!(first.ram_percent <= 100);
        assert!(first.ram_total_gb > 0.0);
        assert!(first.ram_used_gb <= first.ram_total_gb + 0.01);

        let second = reader.sample();
        assert!(second.cpu_percent <= 100);
        reader.reset();
    }
}
