//! State that all connections of one proxy share.

use std::collections::HashMap;
use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use super::connection::Connection;
use super::{ConnectionCounts, LinkStats, ProxyConfig};
use crate::NetSimError;
use crate::model::{ChunkDecision, Clock, LinkMetrics, LinkMetricsGuard, LinkStateSnapshot};
use crate::profile::{Direction, GapSchedule, NetworkProfile};

#[derive(Default)]
struct TrafficCounters {
    connections: AtomicU64,
    bytes_up: AtomicU64,
    bytes_down: AtomicU64,
    stalls_up: AtomicU64,
    stalls_down: AtomicU64,
    gaps: AtomicU64,
}

/// Connections of the proxy, and the state that a new one starts with.
struct Table {
    profile: NetworkProfile,
    gap: Option<GapSchedule>,
    blackout: bool,
    stopped: bool,
    next_id: u64,
    connections: HashMap<u64, Arc<Connection>>,
}

pub(super) struct Link {
    pub(super) clock: Arc<dyn Clock>,
    pub(super) metrics: LinkMetricsGuard,
    seed: u64,
    max_connections: usize,
    stalls_enabled: AtomicBool,
    frozen: AtomicBool,
    scheduled_chunks: AtomicU64,
    scheduled_bytes: AtomicU64,
    traffic: TrafficCounters,
    table: Mutex<Table>,
}

impl Link {
    pub(super) fn new(config: &ProxyConfig) -> Result<Self, NetSimError> {
        let collector = config.metrics.clone().unwrap_or_else(|| Arc::new(LinkMetrics::new()));
        let metrics = collector.attach(LinkStateSnapshot {
            gap: config.gap,
            manual_blackout: false,
            awaiting_first_frame: false,
        })?;
        Ok(Self {
            clock: metrics.clock(),
            metrics,
            seed: config.seed,
            max_connections: config.max_connections.max(1),
            stalls_enabled: AtomicBool::new(true),
            frozen: AtomicBool::new(false),
            scheduled_chunks: AtomicU64::new(0),
            scheduled_bytes: AtomicU64::new(0),
            traffic: TrafficCounters::default(),
            table: Mutex::new(Table {
                profile: config.profile,
                gap: config.gap,
                blackout: false,
                stopped: false,
                next_id: 0,
                connections: HashMap::new(),
            }),
        })
    }

    fn table(&self) -> MutexGuard<'_, Table> {
        self.table.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes a client into the table, or returns `None` when the link does not accept it.
    pub(super) fn admit(&self, client: TcpStream) -> Option<(u64, Arc<Connection>)> {
        let mut table = self.table();
        if table.stopped || table.blackout || table.counts().live >= self.max_connections {
            return None;
        }
        let id = table.next_id;
        table.next_id += 1;
        let seed = self.seed.wrapping_add(id.wrapping_mul(0x9e37_79b9_7f4a_7c15));
        let connection = Arc::new(Connection::new(client, table.profile, seed, table.gap));
        table.connections.insert(id, Arc::clone(&connection));
        Some((id, connection))
    }

    /// Forgets a connection that has ended, which closes its sockets.
    pub(super) fn remove(&self, id: u64) {
        self.table().connections.remove(&id);
    }

    pub(super) fn connection_counts(&self) -> ConnectionCounts {
        self.table().counts()
    }

    pub(super) fn is_frozen(&self) -> bool {
        self.frozen.load(Ordering::Acquire)
    }

    pub(super) fn set_frozen(&self, frozen: bool) {
        self.frozen.store(frozen, Ordering::Release);
        for connection in self.table().connections.values() {
            connection.wake();
        }
    }

    pub(super) fn strand_all(&self) {
        for connection in self.table().connections.values() {
            connection.strand();
        }
    }

    pub(super) fn sever_all(&self) {
        for connection in self.table().connections.values() {
            connection.sever();
        }
    }

    pub(super) fn set_blackout(&self, down: bool) {
        let mut table = self.table();
        if table.stopped {
            return;
        }
        table.blackout = down;
        self.metrics.set_manual_blackout(down);
        if down {
            table.connections.values().for_each(|connection| connection.sever());
        }
    }

    pub(super) fn set_profile(&self, profile: NetworkProfile) {
        let mut table = self.table();
        if table.stopped {
            return;
        }
        table.profile = profile;
        table.gap = profile.gap;
        self.metrics.set_gap_schedule(profile.gap);
        for connection in table.connections.values() {
            connection.set_profile(profile, profile.gap);
        }
    }

    /// Refuses new connections and closes all sockets, also those of stranded connections.
    /// Returns `false` when the link was stopped before.
    pub(super) fn stop(&self) -> bool {
        let mut table = self.table();
        if std::mem::replace(&mut table.stopped, true) {
            return false;
        }
        for (_, connection) in table.connections.drain() {
            connection.close();
        }
        true
    }

    pub(super) fn profile(&self) -> NetworkProfile {
        self.table().profile
    }

    pub(super) fn is_stopped(&self) -> bool {
        self.table().stopped
    }

    pub(super) fn stalls_enabled(&self) -> bool {
        self.stalls_enabled.load(Ordering::Relaxed)
    }

    pub(super) fn set_stalls_enabled(&self, enabled: bool) {
        self.stalls_enabled.store(enabled, Ordering::Relaxed);
    }

    pub(super) fn record_open(&self) {
        self.traffic.connections.fetch_add(1, Ordering::Relaxed);
        self.metrics.record_connection();
    }

    pub(super) fn record_scheduled(&self, bytes: usize) {
        self.scheduled_bytes.fetch_add(bytes as u64, Ordering::Release);
        self.scheduled_chunks.fetch_add(1, Ordering::Release);
    }

    pub(super) fn scheduled_chunks(&self) -> u64 {
        self.scheduled_chunks.load(Ordering::Acquire)
    }

    pub(super) fn scheduled_bytes(&self) -> u64 {
        self.scheduled_bytes.load(Ordering::Acquire)
    }

    pub(super) fn record_delivered(&self, direction: Direction, bytes: u64, decision: ChunkDecision) {
        let (byte_count, stall_count) = match direction {
            Direction::Up => (&self.traffic.bytes_up, &self.traffic.stalls_up),
            Direction::Down => (&self.traffic.bytes_down, &self.traffic.stalls_down),
        };
        byte_count.fetch_add(bytes, Ordering::Relaxed);
        stall_count.fetch_add(u64::from(decision.stalled), Ordering::Relaxed);
        self.traffic
            .gaps
            .fetch_add(u64::from(decision.entered_new_gap), Ordering::Relaxed);
        self.metrics.record_delivered(direction, bytes, decision);
    }

    pub(super) fn stats(&self) -> LinkStats {
        LinkStats {
            connections: self.traffic.connections.load(Ordering::Relaxed),
            bytes_up: self.traffic.bytes_up.load(Ordering::Relaxed),
            bytes_down: self.traffic.bytes_down.load(Ordering::Relaxed),
            stalls_up: self.traffic.stalls_up.load(Ordering::Relaxed),
            stalls_down: self.traffic.stalls_down.load(Ordering::Relaxed),
            gaps: self.traffic.gaps.load(Ordering::Relaxed),
        }
    }
}

impl Table {
    fn counts(&self) -> ConnectionCounts {
        let stranded = self
            .connections
            .values()
            .filter(|connection| connection.is_stranded())
            .count();
        ConnectionCounts {
            live: self.connections.len() - stranded,
            stranded,
        }
    }
}
