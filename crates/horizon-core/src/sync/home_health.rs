mod sampler;
#[cfg(test)]
mod tests;

use std::time::Duration;

use horizon_sync_protocol::{HomeHealth, MAX_HOME_LOAD_AVG_X100};

pub use self::sampler::HomeHealthSampler;
pub(crate) use self::sampler::HomeHealthSlot;

/// Periodic host resource sampling cadence on the `horizon-sync-pub` worker thread.
pub const HOME_HEALTH_SAMPLE_INTERVAL: Duration = Duration::from_secs(5);

/// One binary gibibyte (`2^30` bytes).
pub const GIB_BYTES: u64 = 1_024 * 1_024 * 1_024;

const KIB_BYTES: u64 = 1_024;
const MIB_BYTES: u64 = 1_024 * KIB_BYTES;
const TIB_BYTES: u64 = 1_024 * GIB_BYTES;

/// High-level summary severity for a home workstation's host resources.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HomeHealthLevel {
    #[default]
    Healthy,
    Busy,
    Overloaded,
}

/// Per-resource pressure tier contributing to [`HomeHealthEvaluation`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum HomeResourcePressure {
    #[default]
    Normal,
    Elevated,
    Critical,
}

/// Evaluated severity, short badge (`<= 14` characters), headline, and percentages for one [`HomeHealth`] snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HomeHealthEvaluation {
    pub level: HomeHealthLevel,
    pub badge: &'static str,
    pub headline: &'static str,
    pub cpu: HomeResourcePressure,
    pub memory: HomeResourcePressure,
    pub disk: HomeResourcePressure,
    pub cpu_percent: u32,
    pub memory_percent: Option<u32>,
    pub disk_used_percent: Option<u32>,
    pub disk_free_percent: Option<u32>,
}

impl HomeHealthEvaluation {
    #[must_use]
    pub fn evaluate(health: &HomeHealth) -> Self {
        evaluate_home_health(health)
    }
}

/// Evaluate CPU, memory, and disk resource pressure for `health` using the shared Horizon thresholds.
#[must_use]
pub fn evaluate_home_health(health: &HomeHealth) -> HomeHealthEvaluation {
    let cpu_percent = health.cpu_percent.min(100);
    let cpu = evaluate_cpu_pressure(cpu_percent, health.cpu_cores, health.load_avg_1m_x100);
    let (memory, memory_percent) = evaluate_memory_pressure(health.memory_used_bytes, health.memory_total_bytes);
    let (disk, disk_used_percent, disk_free_percent) =
        evaluate_disk_pressure(health.disk_avail_bytes, health.disk_total_bytes);

    let (level, badge, headline) = summarize_pressures(cpu, memory, disk);
    HomeHealthEvaluation {
        level,
        badge,
        headline,
        cpu,
        memory,
        disk,
        cpu_percent,
        memory_percent,
        disk_used_percent,
        disk_free_percent,
    }
}

const fn evaluate_cpu_pressure(cpu_percent: u32, cpu_cores: u32, load_avg_1m_x100: u32) -> HomeResourcePressure {
    if cpu_percent >= 95 || (cpu_cores > 0 && load_avg_1m_x100 >= cpu_cores.saturating_mul(175) && cpu_percent >= 85) {
        HomeResourcePressure::Critical
    } else if cpu_percent >= 80 || (cpu_cores > 0 && load_avg_1m_x100 >= cpu_cores.saturating_mul(115)) {
        HomeResourcePressure::Elevated
    } else {
        HomeResourcePressure::Normal
    }
}

fn evaluate_memory_pressure(used_bytes: u64, total_bytes: u64) -> (HomeResourcePressure, Option<u32>) {
    if total_bytes == 0 {
        return (HomeResourcePressure::Normal, None);
    }
    let used = used_bytes.min(total_bytes);
    let mem_percent = rounded_percent(used, total_bytes);
    let mem_avail = total_bytes.saturating_sub(used);
    let pressure = if mem_percent >= 94 || (total_bytes >= 8 * GIB_BYTES && mem_avail < GIB_BYTES) {
        HomeResourcePressure::Critical
    } else if mem_percent >= 85 {
        HomeResourcePressure::Elevated
    } else {
        HomeResourcePressure::Normal
    };
    (pressure, Some(mem_percent))
}

fn evaluate_disk_pressure(avail_bytes: u64, total_bytes: u64) -> (HomeResourcePressure, Option<u32>, Option<u32>) {
    if total_bytes == 0 {
        return (HomeResourcePressure::Normal, None, None);
    }
    let avail = avail_bytes.min(total_bytes);
    let used = total_bytes.saturating_sub(avail);
    let used_pct = rounded_percent(used, total_bytes);
    let free_pct = 100 - used_pct;
    let pressure = if avail < 5 * GIB_BYTES || (total_bytes >= 32 * GIB_BYTES && free_pct <= 4) {
        HomeResourcePressure::Critical
    } else if avail < 20 * GIB_BYTES || (total_bytes >= 32 * GIB_BYTES && free_pct <= 10) {
        HomeResourcePressure::Elevated
    } else {
        HomeResourcePressure::Normal
    };
    (pressure, Some(used_pct), Some(free_pct))
}

const fn summarize_pressures(
    cpu: HomeResourcePressure,
    memory: HomeResourcePressure,
    disk: HomeResourcePressure,
) -> (HomeHealthLevel, &'static str, &'static str) {
    use HomeResourcePressure::{Critical, Elevated, Normal};

    if matches!((cpu, memory, disk), (Normal, Normal, Normal)) {
        return (HomeHealthLevel::Healthy, "Healthy", "Home is healthy");
    }
    if matches!(cpu, Critical) || matches!(memory, Critical) || matches!(disk, Critical) {
        if matches!(disk, Critical) {
            (HomeHealthLevel::Overloaded, "Disk full", "Disk space is critically low")
        } else if matches!(memory, Critical) && !matches!(cpu, Critical) {
            (HomeHealthLevel::Overloaded, "Memory high", "Memory is nearly full")
        } else {
            (HomeHealthLevel::Overloaded, "Overloaded", "Home is overloaded")
        }
    } else if matches!(disk, Elevated) && matches!(cpu, Normal) && matches!(memory, Normal) {
        (HomeHealthLevel::Busy, "Disk low", "Disk space is getting low")
    } else if matches!(memory, Elevated) && matches!(cpu, Normal) {
        (HomeHealthLevel::Busy, "Memory high", "Memory use is high")
    } else {
        (HomeHealthLevel::Busy, "High load", "Home is under heavy load")
    }
}

fn rounded_percent(part: u64, total: u64) -> u32 {
    if total == 0 {
        return 0;
    }
    let numer = u128::from(part) * 100 + u128::from(total) / 2;
    let pct = (numer / u128::from(total)).min(100);
    u32::try_from(pct).unwrap_or(100)
}

/// Format a byte count using binary IEC units (`B`, `KiB`, `MiB`, `GiB`, `TiB`).
#[must_use]
pub fn format_bytes_human(bytes: u64) -> String {
    const UNITS: &[(u64, &str)] = &[
        (KIB_BYTES, "KiB"),
        (MIB_BYTES, "MiB"),
        (GIB_BYTES, "GiB"),
        (TIB_BYTES, "TiB"),
    ];
    if bytes < KIB_BYTES {
        return format!("{bytes} B");
    }
    let mut chosen = UNITS[0];
    for &(unit, label) in &UNITS[1..] {
        if bytes >= unit {
            chosen = (unit, label);
        }
    }
    for (idx, &(unit, label)) in UNITS.iter().enumerate() {
        if unit != chosen.0 {
            continue;
        }
        let tenths = (u128::from(bytes) * 10 + u128::from(unit) / 2) / u128::from(unit);
        if tenths >= 10_240
            && let Some(&(next_unit, next_label)) = UNITS.get(idx + 1)
        {
            return format_scaled_unit(bytes, next_unit, next_label);
        }
        return format_scaled_unit(bytes, unit, label);
    }
    format!("{bytes} B")
}

fn format_scaled_unit(bytes: u64, unit: u64, label: &str) -> String {
    let tenths = (u128::from(bytes) * 10 + u128::from(unit) / 2) / u128::from(unit);
    if tenths >= 1_000 {
        let whole = (u128::from(bytes) + u128::from(unit) / 2) / u128::from(unit);
        return format!("{whole} {label}");
    }
    let whole = tenths / 10;
    let frac = tenths % 10;
    if frac == 0 {
        format!("{whole} {label}")
    } else {
        format!("{whole}.{frac} {label}")
    }
}

/// Format a host uptime in seconds into a compact summary (`"42s"`, `"15m"`, `"2h 15m"`, `"14d 3h"`).
#[must_use]
pub fn format_uptime_short(uptime_secs: u64) -> String {
    if uptime_secs < 60 {
        return format!("{uptime_secs}s");
    }
    let total_mins = uptime_secs / 60;
    if total_mins < 60 {
        return format!("{total_mins}m");
    }
    let total_hours = total_mins / 60;
    if total_hours < 24 {
        let mins = total_mins % 60;
        return if mins == 0 {
            format!("{total_hours}h")
        } else {
            format!("{total_hours}h {mins}m")
        };
    }
    let days = total_hours / 24;
    let hours = total_hours % 24;
    if hours == 0 {
        format!("{days}d")
    } else {
        format!("{days}d {hours}h")
    }
}

/// Format a `load_avg_1m_x100` integer (`245` -> `"2.45"`).
#[must_use]
pub fn format_load_avg(load_avg_1m_x100: u32) -> String {
    let clamped = load_avg_1m_x100.min(MAX_HOME_LOAD_AVG_X100);
    format!("{}.{:02}", clamped / 100, clamped % 100)
}
