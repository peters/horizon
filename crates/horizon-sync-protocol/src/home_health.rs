use std::collections::HashSet;

use crate::{HomeHealth, MAX_SYNC_NODES, NodeHealth, clamp_machine_timestamp_ms, validate_sync_id};

/// Maximum logical CPU core count accepted in a sanitized [`HomeHealth`] snapshot.
pub const MAX_HOME_CPU_CORES: u32 = 4_096;

/// Maximum one-minute system load average (`load_1m * 100`) accepted in a sanitized [`HomeHealth`] snapshot.
pub const MAX_HOME_LOAD_AVG_X100: u32 = 1_000_000;

const MAX_HOME_CPU_PERCENT: u32 = 100;

/// Validate and clamp an untrusted [`HomeHealth`] snapshot against protocol bounds and `now_ms`.
///
/// Returns `None` when `raw` is `None` or carries an empty all-zero resource snapshot.
#[must_use]
pub const fn sanitize_home_health(raw: Option<HomeHealth>, now_ms: u64) -> Option<HomeHealth> {
    let Some(mut h) = raw else {
        return None;
    };
    if h.memory_total_bytes == 0 && h.disk_total_bytes == 0 && h.cpu_cores == 0 && h.uptime_secs == 0 {
        return None;
    }
    if h.cpu_percent > MAX_HOME_CPU_PERCENT {
        h.cpu_percent = MAX_HOME_CPU_PERCENT;
    }
    if h.cpu_cores > MAX_HOME_CPU_CORES {
        h.cpu_cores = MAX_HOME_CPU_CORES;
    }
    if h.load_avg_1m_x100 > MAX_HOME_LOAD_AVG_X100 {
        h.load_avg_1m_x100 = MAX_HOME_LOAD_AVG_X100;
    }
    if h.memory_used_bytes > h.memory_total_bytes {
        h.memory_used_bytes = h.memory_total_bytes;
    }
    if h.disk_avail_bytes > h.disk_total_bytes {
        h.disk_avail_bytes = h.disk_total_bytes;
    }
    h.sampled_at_ms = clamp_machine_timestamp_ms(h.sampled_at_ms, now_ms);
    Some(h)
}

/// Sanitize `Pong.node_health`, dropping invalid identifiers or empty snapshots, deduplicating by
/// `node_id` (keeping the first valid entry per node), and capping at [`MAX_SYNC_NODES`].
pub(crate) fn sanitize_pong_node_health(entries: Vec<NodeHealth>, now_ms: u64) -> Vec<NodeHealth> {
    if entries.is_empty() {
        return Vec::new();
    }
    let cap = entries.len().min(MAX_SYNC_NODES);
    let mut seen = HashSet::with_capacity(cap);
    let mut out = Vec::with_capacity(cap);
    for mut entry in entries {
        if out.len() >= MAX_SYNC_NODES {
            break;
        }
        if validate_sync_id(&entry.node_id, "pong.node_health.node_id").is_err() {
            continue;
        }
        let Some(health) = sanitize_home_health(entry.health.take(), now_ms) else {
            continue;
        };
        if seen.insert(entry.node_id.clone()) {
            out.push(NodeHealth {
                node_id: entry.node_id,
                health: Some(health),
            });
        }
    }
    out
}
