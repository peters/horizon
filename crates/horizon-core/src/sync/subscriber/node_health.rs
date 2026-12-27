use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use horizon_sync_protocol::{BoardSummary, HomeHealth, MAX_SYNC_NODES, NodeHealth};

use super::SyncSubscriber;
use crate::sync::home_health::{HomeHealthLevel, evaluate_home_health};

/// Callback woken when home health transitions severity or when a live listener subscribes to health ticks.
pub type HomeHealthWake = Arc<dyn Fn() + Send + Sync>;

type EffectiveBadge = (HomeHealthLevel, &'static str);

#[derive(Default)]
pub(super) struct NodeHealthSubState {
    by_node: HashMap<String, HomeHealth>,
    online_nodes: HashSet<String>,
    has_board: bool,
    level_wake: Option<HomeHealthWake>,
    live_wake: Option<HomeHealthWake>,
}

impl NodeHealthSubState {
    pub(super) fn get(&self, node_id: &str) -> Option<HomeHealth> {
        self.by_node.get(node_id).copied()
    }

    pub(super) fn set_level_wake(&mut self, wake: Option<HomeHealthWake>) {
        self.level_wake = wake;
    }

    pub(super) fn set_live_wake(&mut self, wake: Option<HomeHealthWake>) {
        self.live_wake = wake;
    }

    pub(super) fn clear_entries(&mut self) {
        self.by_node.clear();
        self.online_nodes.clear();
        self.has_board = false;
    }

    /// Clear all live node health on subscriber disconnect and return due wake callbacks.
    pub(super) fn on_disconnected(&mut self) -> Vec<HomeHealthWake> {
        self.online_nodes.clear();
        self.has_board = false;
        if self.by_node.is_empty() {
            return Vec::new();
        }
        let had_non_healthy = self.by_node.values().any(|h| !is_healthy_badge(badge_of(Some(h))));
        self.by_node.clear();
        self.collect_wakes(had_non_healthy, true)
    }

    /// Update live node health from an inbound `BoardSummary` and return due wake callbacks.
    pub(super) fn apply_live_board(&mut self, summary: &BoardSummary) -> Vec<HomeHealthWake> {
        let mut level_changed = false;
        let mut any_changed = false;

        self.has_board = true;
        self.online_nodes.clear();
        for node in summary.nodes.iter().filter(|n| n.online).take(MAX_SYNC_NODES) {
            self.online_nodes.insert(node.node_id.clone());
        }

        let removed: Vec<String> = self
            .by_node
            .keys()
            .filter(|nid| !self.online_nodes.contains(nid.as_str()))
            .cloned()
            .collect();
        for nid in removed {
            if let Some(prev) = self.by_node.remove(&nid) {
                any_changed = true;
                if !is_healthy_badge(badge_of(Some(&prev))) {
                    level_changed = true;
                }
            }
        }

        for node in &summary.nodes {
            if !node.online || !self.online_nodes.contains(node.node_id.as_str()) {
                continue;
            }
            let prev = self.by_node.get(&node.node_id).copied();
            let next = node.health;
            if prev != next {
                any_changed = true;
                if badge_of(prev.as_ref()) != badge_of(next.as_ref()) {
                    level_changed = true;
                }
                if let Some(h) = next {
                    self.by_node.insert(node.node_id.clone(), h);
                } else {
                    self.by_node.remove(&node.node_id);
                }
            }
        }

        self.collect_wakes(level_changed, any_changed)
    }

    /// Update live node health from an inbound `Pong` and return due wake callbacks.
    pub(super) fn apply_pong(&mut self, entries: &[NodeHealth]) -> Vec<HomeHealthWake> {
        if entries.is_empty() {
            return Vec::new();
        }
        let mut level_changed = false;
        let mut any_changed = false;
        for entry in entries {
            let Some(next) = entry.health else {
                continue;
            };
            if self.has_board {
                if !self.online_nodes.contains(entry.node_id.as_str()) {
                    continue;
                }
            } else if !self.by_node.contains_key(entry.node_id.as_str()) && self.by_node.len() >= MAX_SYNC_NODES {
                continue;
            }
            let prev = self.by_node.insert(entry.node_id.clone(), next);
            if prev != Some(next) {
                any_changed = true;
                if badge_of(prev.as_ref()) != badge_of(Some(&next)) {
                    level_changed = true;
                }
            }
        }
        self.collect_wakes(level_changed, any_changed)
    }

    /// Enrich `board.nodes` with live RAM-only health when `online`, or strip presence and health when offline.
    pub(super) fn apply_to_board(&self, board: &mut BoardSummary, is_online: bool) {
        if is_online {
            for node in &mut board.nodes {
                node.health = if node.online {
                    self.by_node.get(&node.node_id).copied()
                } else {
                    None
                };
            }
        } else {
            for node in &mut board.nodes {
                node.online = false;
                node.health = None;
            }
        }
    }

    fn collect_wakes(&self, level_changed: bool, any_changed: bool) -> Vec<HomeHealthWake> {
        let mut out = Vec::new();
        if level_changed && let Some(wake) = &self.level_wake {
            out.push(Arc::clone(wake));
        }
        if any_changed && let Some(wake) = &self.live_wake {
            out.push(Arc::clone(wake));
        }
        out
    }
}

fn badge_of(health: Option<&HomeHealth>) -> EffectiveBadge {
    health.map_or((HomeHealthLevel::Healthy, "Healthy"), |h| {
        let eval = evaluate_home_health(h);
        (eval.level, eval.badge)
    })
}

const fn is_healthy_badge(badge: EffectiveBadge) -> bool {
    matches!(badge.0, HomeHealthLevel::Healthy)
}

/// Return a copy of `summary` with `node.health` cleared on every node so offline SQLite never stores live telemetry.
pub(super) fn strip_board_health(summary: &BoardSummary) -> BoardSummary {
    let mut clean = summary.clone();
    for node in &mut clean.nodes {
        node.health = None;
    }
    clean
}

pub(super) fn fire_health_wakes(wakes: Vec<HomeHealthWake>) {
    for wake in wakes {
        wake();
    }
}

impl SyncSubscriber {
    /// Latest live RAM-only host health snapshot reported for `node_id`, or `None` while offline or unreported.
    #[must_use]
    pub fn node_health(&self, node_id: &str) -> Option<HomeHealth> {
        let st = self.0.lock();
        if !st.core.0 {
            return None;
        }
        st.node_health.get(node_id)
    }

    /// Register or clear a callback woken only when a node's evaluated [`HomeHealthLevel`] or badge changes.
    ///
    /// Steady-state `Healthy` heartbeat updates do not invoke this callback.
    pub fn set_health_level_wake(&self, wake: Option<HomeHealthWake>) {
        self.0.lock().node_health.set_level_wake(wake);
    }

    /// Register or clear a callback woken whenever a live health snapshot changes (for open health details UI).
    pub fn set_live_health_wake(&self, wake: Option<HomeHealthWake>) {
        self.0.lock().node_health.set_live_wake(wake);
    }

    /// Ensure the level-transition wake is installed and the live-tick wake matches `live_open`,
    /// constructing a callback at most once when a slot transitions from `None` to `Some`.
    pub fn sync_health_wakes(&self, live_open: bool, make_wake: impl FnOnce() -> HomeHealthWake) {
        let mut st = self.0.lock();
        let need_level = st.node_health.level_wake.is_none();
        let need_live = live_open && st.node_health.live_wake.is_none();
        if need_level || need_live {
            let wake = make_wake();
            if need_level {
                st.node_health.set_level_wake(Some(Arc::clone(&wake)));
            }
            if need_live {
                st.node_health.set_live_wake(Some(wake));
            }
        }
        if !live_open && st.node_health.live_wake.is_some() {
            st.node_health.set_live_wake(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    use horizon_hub::{HubConfig, start_hub, unix_now_ms};
    use horizon_sync_protocol::{DeviceRole, EnvelopePayload, HomeHealth, NodeHealth, NodeSummary, RetentionPolicy};
    use rusqlite::Connection;
    use tempfile::tempdir;

    use super::*;
    use crate::sync::home_health::GIB_BYTES;
    use crate::sync::subscriber::{SharedSub, SubscriberMem, apply_board_summary};
    use crate::sync::{
        SyncHomeConfig, SyncHomeService, SyncSubscriber, SyncSubscriberAuth, SyncSubscriberCache, SyncSubscriberConfig,
    };

    fn mk_health(cpu_percent: u32, uptime_secs: u64) -> HomeHealth {
        HomeHealth {
            cpu_percent,
            cpu_cores: 8,
            load_avg_1m_x100: 100,
            memory_used_bytes: 8 * GIB_BYTES,
            memory_total_bytes: 32 * GIB_BYTES,
            disk_avail_bytes: 100 * GIB_BYTES,
            disk_total_bytes: 256 * GIB_BYTES,
            uptime_secs,
            sampled_at_ms: 1_700_000_000_000,
        }
    }

    fn wake_counter() -> (Arc<AtomicUsize>, HomeHealthWake) {
        let count = Arc::new(AtomicUsize::new(0));
        let c = Arc::clone(&count);
        (
            count,
            Arc::new(move || {
                c.fetch_add(1, Ordering::AcqRel);
            }),
        )
    }

    fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
        let dl = Instant::now() + timeout;
        while Instant::now() < dl {
            if pred() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        pred()
    }

    #[test]
    fn level_wake_ignores_steady_healthy_ticks_and_fires_on_transitions_while_sqlite_strips_health() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("sub-health.sqlite");
        let mut cache = SyncSubscriberCache::open(&db_path, "dev-away", RetentionPolicy::default()).expect("open");
        let pol = ("dev-away".to_string(), DeviceRole::Full, RetentionPolicy::default());
        let sh = SharedSub::new(pol, SubscriberMem::default());

        let (level_hits, level_wake) = wake_counter();
        let (live_hits, live_wake) = wake_counter();
        {
            let mut m = sh.lock();
            m.core.0 = true;
            m.node_health.set_level_wake(Some(level_wake));
        }

        let h1 = mk_health(15, 100);
        let board = BoardSummary {
            store_id: "store-1".into(),
            board_rev: 1,
            nodes: vec![NodeSummary {
                node_id: "home-a".into(),
                display_name: "Home A".into(),
                online: true,
                health: Some(h1),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(apply_board_summary(&mut cache, &sh, &board));
        assert_eq!(sh.lock().node_health.get("home-a"), Some(h1));
        assert_eq!(
            level_hits.load(Ordering::Acquire),
            0,
            "initial Healthy must not fire level_wake"
        );

        // Offline SQLite cached_board blob must NOT contain live health metrics.
        let conn = Connection::open(&db_path).expect("open raw sqlite");
        let raw_proto: Vec<u8> = conn
            .query_row("SELECT proto FROM cached_board WHERE singleton=1", [], |r| r.get(0))
            .expect("cached_board row");
        let decoded = horizon_sync_protocol::decode_and_sanitize_envelope(&raw_proto)
            .expect("decode cached_board")
            .payload;
        let Some(EnvelopePayload::BoardSummary(cached_summary)) = decoded else {
            panic!("expected BoardSummary in cached_board");
        };
        assert_eq!(
            cached_summary.nodes[0].health, None,
            "SQLite cache must strip node.health"
        );

        // Steady Healthy Pong ticks do not wake idle windows when live_wake is None.
        let h2 = mk_health(22, 110);
        let wakes = sh.lock().node_health.apply_pong(&[NodeHealth {
            node_id: "home-a".into(),
            health: Some(h2),
        }]);
        fire_health_wakes(wakes);
        assert_eq!(sh.lock().node_health.get("home-a"), Some(h2));
        assert_eq!(level_hits.load(Ordering::Acquire), 0);

        // Registering live_wake wakes on Healthy tick changes.
        sh.lock().node_health.set_live_wake(Some(live_wake));
        let h3 = mk_health(25, 120);
        let wakes = sh.lock().node_health.apply_pong(&[NodeHealth {
            node_id: "home-a".into(),
            health: Some(h3),
        }]);
        fire_health_wakes(wakes);
        assert_eq!(level_hits.load(Ordering::Acquire), 0);
        assert_eq!(live_hits.load(Ordering::Acquire), 1);

        // Transition Healthy -> Busy fires level_wake (and live_wake).
        let busy = mk_health(86, 130);
        let wakes = sh.lock().node_health.apply_pong(&[NodeHealth {
            node_id: "home-a".into(),
            health: Some(busy),
        }]);
        fire_health_wakes(wakes);
        assert_eq!(level_hits.load(Ordering::Acquire), 1);
        assert_eq!(live_hits.load(Ordering::Acquire), 2);

        // Disconnect clears live health and fires level_wake because node was Busy.
        let wakes = sh.lock().node_health.on_disconnected();
        fire_health_wakes(wakes);
        assert_eq!(sh.lock().node_health.get("home-a"), None);
        assert_eq!(level_hits.load(Ordering::Acquire), 2);
        assert_eq!(live_hits.load(Ordering::Acquire), 3);
    }

    #[test]
    fn pong_ignores_unknown_nodes_and_never_exceeds_max_sync_nodes() {
        let mut st = NodeHealthSubState::default();
        // Before any BoardSummary arrives, repeated Pongs with distinct IDs cannot exceed MAX_SYNC_NODES.
        for batch in 0..3 {
            let entries: Vec<NodeHealth> = (0..MAX_SYNC_NODES)
                .map(|idx| NodeHealth {
                    node_id: format!("pre-node-{batch}-{idx}"),
                    health: Some(mk_health(30, 100)),
                })
                .collect();
            let _ = st.apply_pong(&entries);
            assert!(st.by_node.len() <= MAX_SYNC_NODES);
        }

        // Once BoardSummary establishes online nodes, Pong entries for unlisted or offline nodes are ignored.
        let board = BoardSummary {
            store_id: "store-1".into(),
            board_rev: 2,
            nodes: vec![
                NodeSummary {
                    node_id: "online-home".into(),
                    display_name: "Online".into(),
                    online: true,
                    health: Some(mk_health(12, 50)),
                    ..Default::default()
                },
                NodeSummary {
                    node_id: "offline-home".into(),
                    display_name: "Offline".into(),
                    online: false,
                    health: None,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let _ = st.apply_live_board(&board);
        assert_eq!(st.by_node.len(), 1);
        assert_eq!(st.get("online-home"), Some(mk_health(12, 50)));

        let _ = st.apply_pong(&[
            NodeHealth {
                node_id: "phantom-home".into(),
                health: Some(mk_health(99, 50)),
            },
            NodeHealth {
                node_id: "offline-home".into(),
                health: Some(mk_health(99, 50)),
            },
            NodeHealth {
                node_id: "online-home".into(),
                health: Some(mk_health(28, 60)),
            },
        ]);
        assert_eq!(st.by_node.len(), 1);
        assert_eq!(st.get("phantom-home"), None);
        assert_eq!(st.get("offline-home"), None);
        assert_eq!(st.get("online-home"), Some(mk_health(28, 60)));
    }

    #[test]
    fn end_to_end_home_service_publishes_and_subscriber_receives_and_clears_live_health() {
        let dir = tempdir().expect("tempdir");
        let home_root = dir.path().join("home-root");
        std::fs::create_dir_all(&home_root).expect("create home root");

        let mut home_cfg = SyncHomeConfig::new(home_root, "home-live", "Home Live")
            .with_port(0)
            .with_tailnet_ips(Vec::new());
        home_cfg.ping_interval = Duration::from_millis(120);
        home_cfg.silence_timeout = Duration::from_secs(5);
        home_cfg.poll_interval = Duration::from_millis(20);
        home_cfg.flush_interval = Duration::from_millis(20);
        let mut home = SyncHomeService::start(home_cfg).expect("start SyncHomeService");

        let code = home.create_code(DeviceRole::Full).expect("create pairing code");
        let mut sub_cfg = SyncSubscriberConfig::new(
            &home.loopback_ws_url(),
            SyncSubscriberAuth::pairing_code(code.code()),
            dir.path().join("away-cache.sqlite"),
            "dev-away-e2e",
            "Away",
            DeviceRole::Full,
        );
        sub_cfg.ping_interval = Duration::from_millis(120);
        sub_cfg.silence_timeout = Duration::from_secs(5);
        sub_cfg.poll_interval = Duration::from_millis(20);
        sub_cfg.reconnect_min = Duration::from_millis(50);
        sub_cfg.reconnect_max = Duration::from_millis(150);

        let mut sub = SyncSubscriber::start(sub_cfg).expect("start subscriber");
        assert!(wait_until(Duration::from_secs(5), || {
            home.home_health().is_some() && sub.node_health("home-live").is_some()
        }));

        let live = sub.node_health("home-live").expect("away received live home health");
        assert!(live.memory_total_bytes > 0);
        assert!(live.disk_total_bytes > 0);
        assert_eq!(
            sub.board_summary()
                .and_then(|b| b.nodes.into_iter().find(|n| n.node_id == "home-live"))
                .and_then(|n| n.health),
            Some(live)
        );

        // Stopping the home disconnects the subscriber and clears live health immediately.
        home.stop(Duration::from_secs(2));
        assert_eq!(home.home_health(), None);
        assert!(wait_until(Duration::from_secs(5), || {
            !sub.is_online() && sub.node_health("home-live").is_none()
        }));
        assert!(
            sub.board_summary()
                .is_none_or(|b| b.nodes.iter().all(|n| !n.online && n.health.is_none()))
        );
        assert!(sub.shutdown(Duration::from_secs(2)));

        // Unused import guard for standalone hub symbol check.
        let _ = (HubConfig::loopback_default, start_hub, unix_now_ms);
    }
}
