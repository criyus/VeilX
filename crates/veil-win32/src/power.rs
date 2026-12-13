//! Zero-polling Windows battery / AC power reader backed by `GetSystemPowerStatus`.
//!
//! Callers invoke [`read_system_power_status`] strictly on-demand (when the Widgets tab opens or
//! when `WM_POWERBROADCAST` delivers `PBT_APMPOWERSTATUSCHANGE`), avoiding any background thread.

use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};

const AC_LINE_ONLINE: u8 = 1;
const BATTERY_FLAG_CHARGING: u8 = 8;
const BATTERY_FLAG_NO_BATTERY: u8 = 128;
const BATTERY_PERCENT_UNKNOWN: u8 = 255;

/// Snapshot of the local system's battery / AC power status.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemPowerInfo {
    /// `true` when the system has an installed battery; `false` on desktop PCs without a battery.
    pub has_battery: bool,
    /// Battery charge percentage (`0..=100`; `100` when no battery is present on AC power).
    pub percent: u8,
    /// `true` when the battery is actively charging or plugged into AC while a battery is present.
    pub charging: bool,
    /// `true` when running on AC wall power.
    pub on_ac: bool,
}

impl Default for SystemPowerInfo {
    fn default() -> Self {
        Self {
            has_battery: false,
            percent: 100,
            charging: false,
            on_ac: true,
        }
    }
}

/// Pure decoder for raw Win32 `SYSTEM_POWER_STATUS` byte fields.
pub(crate) fn parse_power_status_fields(
    ac_line_status: u8,
    battery_flag: u8,
    battery_life_percent: u8,
) -> SystemPowerInfo {
    let on_ac = ac_line_status == AC_LINE_ONLINE;
    let no_battery_flag =
        battery_flag != BATTERY_PERCENT_UNKNOWN && (battery_flag & BATTERY_FLAG_NO_BATTERY) != 0;

    if no_battery_flag || (battery_life_percent == BATTERY_PERCENT_UNKNOWN && on_ac) {
        return SystemPowerInfo {
            has_battery: false,
            percent: 100,
            charging: false,
            on_ac: true,
        };
    }

    let percent = if battery_life_percent <= 100 {
        battery_life_percent
    } else {
        100
    };
    let flag_charging =
        battery_flag != BATTERY_PERCENT_UNKNOWN && (battery_flag & BATTERY_FLAG_CHARGING) != 0;

    SystemPowerInfo {
        has_battery: true,
        percent,
        charging: flag_charging || on_ac,
        on_ac,
    }
}

/// Reads the current system battery / AC power state synchronously via Win32 `GetSystemPowerStatus`.
///
/// Falls back cleanly to `AC Power / 100%` if the OS API reports an error.
pub fn read_system_power_status() -> SystemPowerInfo {
    let mut status = SYSTEM_POWER_STATUS::default();
    // SAFETY: `status` is a valid, stack-allocated, zero-initialized `SYSTEM_POWER_STATUS` struct.
    if unsafe { GetSystemPowerStatus(&mut status) }.is_err() {
        return SystemPowerInfo::default();
    }
    parse_power_status_fields(
        status.ACLineStatus,
        status.BatteryFlag,
        status.BatteryLifePercent,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desktop_laptop_charging_and_discharging_power_states() {
        // Desktop PC with no system battery (flag 128, percent 255, AC online).
        assert_eq!(
            parse_power_status_fields(1, 128, 255),
            SystemPowerInfo {
                has_battery: false,
                percent: 100,
                charging: false,
                on_ac: true,
            }
        );

        // Laptop discharging at 64%.
        assert_eq!(
            parse_power_status_fields(0, 1, 64),
            SystemPowerInfo {
                has_battery: true,
                percent: 64,
                charging: false,
                on_ac: false,
            }
        );

        // Laptop actively charging at 18%.
        assert_eq!(
            parse_power_status_fields(1, 8 | 2, 18),
            SystemPowerInfo {
                has_battery: true,
                percent: 18,
                charging: true,
                on_ac: true,
            }
        );

        // Smoke-test live Win32 query (never panics, percent always clamped to <= 100).
        let live = read_system_power_status();
        assert!(live.percent <= 100);
    }
}
