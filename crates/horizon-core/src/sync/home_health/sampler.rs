use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_sync_protocol::{HomeHealth, MAX_HOME_CPU_CORES, MAX_HOME_LOAD_AVG_X100, sanitize_home_health};

use super::HOME_HEALTH_SAMPLE_INTERVAL;
use crate::sync::SyncPublisher;

const MIN_WARMUP_DELAY: Duration = Duration::from_millis(250);

/// Lock-isolated shared slot holding the latest sampled [`HomeHealth`] on [`SyncPublisher`].
#[derive(Default)]
pub(crate) struct HomeHealthSlot {
    health: Mutex<Option<HomeHealth>>,
}

impl HomeHealthSlot {
    pub(crate) fn set(&self, health: Option<HomeHealth>) {
        *self.health.lock().unwrap_or_else(PoisonError::into_inner) = health;
    }

    pub(crate) fn snapshot(&self) -> Option<HomeHealth> {
        *self.health.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl SyncPublisher {
    /// Latest sampled host resource health for this home publisher, or `None` before the first sample or after stop.
    #[must_use]
    pub fn home_health(&self) -> Option<HomeHealth> {
        if self.0.is_stopped() {
            return None;
        }
        self.0.home_health.snapshot()
    }
}

/// Host-only CPU, memory, load average, filesystem capacity, and uptime sampler.
///
/// Never scans the process table (`System::new_all` and `refresh_all` are never called).
pub struct HomeHealthSampler {
    system: Option<sysinfo::System>,
    disk_path: PathBuf,
    warmed_up: bool,
    next_sample_at: Option<Instant>,
}

impl HomeHealthSampler {
    /// Create a persistent host health sampler rooted at `horizon_root` (or `HORIZON_HOME` / `~/.horizon`).
    #[must_use]
    pub fn new(horizon_root: Option<PathBuf>) -> Self {
        let disk_path = resolve_disk_path(horizon_root);
        let mut system = sysinfo::System::new().ok();
        if let Some(sys) = &mut system {
            sys.refresh_cpu_usage();
        }
        Self {
            system,
            disk_path,
            warmed_up: false,
            next_sample_at: None,
        }
    }

    #[must_use]
    pub fn disk_path(&self) -> &Path {
        &self.disk_path
    }

    /// Sample host metrics immediately and sanitize the resulting [`HomeHealth`] against `now_ms`.
    pub fn sample(&mut self, now_ms: u64) -> Option<HomeHealth> {
        let (mut cpu_percent, mut cpu_cores, mut memory_used_bytes, mut memory_total_bytes) = (0, 0, 0, 0);
        if let Some(sys) = &mut self.system {
            sys.refresh_cpu_usage();
            sys.refresh_memory();
            cpu_percent = clamp_cpu_percent(sys.global_cpu_usage());
            let raw_cores = sys.cpus().len();
            let fallback_cores = if raw_cores == 0 {
                std::thread::available_parallelism().map_or(0, std::num::NonZeroUsize::get)
            } else {
                raw_cores
            };
            cpu_cores = u32::try_from(fallback_cores)
                .unwrap_or(MAX_HOME_CPU_CORES)
                .min(MAX_HOME_CPU_CORES);
            (memory_used_bytes, memory_total_bytes) =
                resolve_memory_bytes(sys.used_memory(), sys.total_memory(), sys.cgroup_limits().as_ref());
        } else if let Ok(par) = std::thread::available_parallelism() {
            cpu_cores = u32::try_from(par.get())
                .unwrap_or(MAX_HOME_CPU_CORES)
                .min(MAX_HOME_CPU_CORES);
        }

        let load_avg_1m_x100 = sysinfo::System::load_average().map_or(0, |load| clamp_load_avg_x100(load.one));
        let uptime_secs = sysinfo::System::uptime().unwrap_or(0);
        let (disk_avail_bytes, disk_total_bytes) = sample_disk_bytes(&self.disk_path);

        sanitize_home_health(
            Some(HomeHealth {
                cpu_percent,
                cpu_cores,
                load_avg_1m_x100,
                memory_used_bytes,
                memory_total_bytes,
                disk_avail_bytes,
                disk_total_bytes,
                uptime_secs,
                sampled_at_ms: now_ms,
            }),
            now_ms,
        )
    }

    /// Take the initial or next scheduled sample when due, storing the latest snapshot in `slot`.
    pub(crate) fn sample_if_due(&mut self, slot: &HomeHealthSlot, now: Instant, now_ms: u64) {
        if self.next_sample_at.is_some_and(|due| now < due) {
            return;
        }
        let is_first = self.next_sample_at.is_none();
        if let Some(health) = self.sample(now_ms) {
            slot.set(Some(health));
        }
        let interval = if is_first && !self.warmed_up {
            self.warmed_up = true;
            sysinfo::MINIMUM_CPU_UPDATE_INTERVAL.max(MIN_WARMUP_DELAY)
        } else {
            HOME_HEALTH_SAMPLE_INTERVAL
        };
        self.next_sample_at = Some(now + interval);
    }

    pub(crate) fn next_wait(&self, now: Instant) -> Option<Duration> {
        self.next_sample_at.map(|due| due.saturating_duration_since(now))
    }
}

fn resolve_disk_path(horizon_root: Option<PathBuf>) -> PathBuf {
    if let Some(explicit) = horizon_root.filter(|p| !p.as_os_str().is_empty()) {
        return explicit;
    }
    let resolved = crate::HorizonHome::resolve().root().to_path_buf();
    if resolved.as_os_str().is_empty() {
        std::env::temp_dir()
    } else {
        resolved
    }
}

pub(super) fn resolve_memory_bytes(
    host_used: u64,
    host_total: u64,
    cgroup: Option<&sysinfo::CGroupLimits>,
) -> (u64, u64) {
    if let Some(cg) = cgroup
        && cg.total_memory > 0
        && (host_total == 0 || cg.total_memory < host_total)
    {
        return (cg.rss.min(cg.total_memory), cg.total_memory);
    }
    (host_used.min(host_total), host_total)
}

#[cfg(unix)]
fn sample_disk_bytes(path: &Path) -> (u64, u64) {
    for candidate in path.ancestors() {
        if candidate.as_os_str().is_empty() {
            continue;
        }
        if let Ok(stat) = rustix::fs::statvfs(candidate) {
            let unit = if stat.f_frsize > 0 { stat.f_frsize } else { stat.f_bsize };
            let total = stat.f_blocks.saturating_mul(unit);
            let avail = stat.f_bavail.saturating_mul(unit).min(total);
            return (avail, total);
        }
    }
    (0, 0)
}

#[cfg(not(unix))]
fn sample_disk_bytes(_path: &Path) -> (u64, u64) {
    (0, 0)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn clamp_cpu_percent(raw: f32) -> u32 {
    if !raw.is_finite() || raw <= 0.0 {
        return 0;
    }
    (raw.clamp(0.0, 100.0).round() as u32).min(100)
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
pub(super) fn clamp_load_avg_x100(raw_one: f64) -> u32 {
    if !raw_one.is_finite() || raw_one <= 0.0 {
        return 0;
    }
    let scaled = (raw_one * 100.0).clamp(0.0, f64::from(MAX_HOME_LOAD_AVG_X100));
    (scaled.round() as u32).min(MAX_HOME_LOAD_AVG_X100)
}
