use horizon_sync_protocol::{BoardSummary, EnvelopePayload, HomeHealth, MAX_SYNC_NODES, NodeHealth, Ping, Pong};

use crate::server::HubState;

/// Record RAM-only health from an authenticated `NodePublish` when `cid` is the active node session.
///
/// Returns `true` when this call populates the first RAM-only health snapshot for `node_id` on
/// this node session, so connected away subscribers receive `NodeSummary.health` at once even when
/// the persisted catalog in SQLite did not change across a restart.
pub(crate) fn record_node_publish_health(
    st: &mut HubState,
    cid: u64,
    node_id: &str,
    health: Option<HomeHealth>,
) -> bool {
    if st.active_node_conn.get(node_id) == Some(&cid)
        && (st.node_health.contains_key(node_id) || st.node_health.len() < MAX_SYNC_NODES)
        && let Some(h) = health
    {
        return st.node_health.insert(node_id.to_owned(), h).is_none();
    }
    false
}

/// Record the RAM-only publisher `run_id` from an authenticated `NodePublish` when `cid` is the
/// active node session. Returns `true` when the recorded value changed, so away subscribers receive
/// the new `NodeSummary.run_id` even if the persisted SQLite catalog is unchanged.
pub(crate) fn record_node_publish_run_id(st: &mut HubState, cid: u64, node_id: &str, run_id: u64) -> bool {
    if st.active_node_conn.get(node_id) != Some(&cid) {
        return false;
    }
    if run_id == 0 {
        return st.node_run_ids.remove(node_id).is_some();
    }
    if !st.node_run_ids.contains_key(node_id) && st.node_run_ids.len() >= MAX_SYNC_NODES {
        return false;
    }
    st.node_run_ids.insert(node_id.to_owned(), run_id) != Some(run_id)
}

/// Handle an inbound `Ping`, updating RAM-only health only for an authenticated node session and
/// attaching online node health snapshots only on `Pong` replies to away subscribers.
pub(crate) fn handle_ping(st: &mut HubState, cid: u64, owned: Option<&str>, ping: Ping) {
    let node_health = if let Some(nid) = owned {
        if st.active_node_conn.get(nid) == Some(&cid)
            && (st.node_health.contains_key(nid) || st.node_health.len() < MAX_SYNC_NODES)
            && let Some(h) = ping.node_health
        {
            st.node_health.insert(nid.to_owned(), h);
        }
        Vec::new()
    } else {
        collect_pong_node_health(st)
    };
    if let Some(slot) = st.sessions.get_mut(&cid) {
        slot.push_control(EnvelopePayload::Pong(Pong {
            seq: ping.seq,
            sent_at_ms: ping.sent_at_ms,
            node_health,
        }));
    }
}

/// Remove cached RAM-only health, desktops, and publisher `run_id` for `node_id` on disconnect, replacement, or revocation.
pub(crate) fn on_node_disconnect(st: &mut HubState, node_id: &str) {
    st.node_health.remove(node_id);
    st.node_desktops.remove(node_id);
    st.node_run_ids.remove(node_id);
}

/// Collect sorted RAM-only health snapshots for all currently online active nodes.
pub(crate) fn collect_pong_node_health(st: &HubState) -> Vec<NodeHealth> {
    let mut out = Vec::with_capacity(st.node_health.len().min(MAX_SYNC_NODES));
    for node_id in st.active_node_conn.keys() {
        if let Some(&health) = st.node_health.get(node_id) {
            out.push(NodeHealth {
                node_id: node_id.clone(),
                health: Some(health),
            });
        }
    }
    out.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    out.truncate(MAX_SYNC_NODES);
    out
}

/// Load `BoardSummary` from SQLite and enrich online nodes with their latest RAM-only health, desktops, and publisher `run_id`.
pub(crate) fn board_summary_with_health(st: &HubState) -> Option<BoardSummary> {
    let mut summary = st.store.board_summary().ok()?;
    for node in &mut summary.nodes {
        if node.online && st.active_node_conn.contains_key(&node.node_id) {
            node.health = st.node_health.get(&node.node_id).copied();
            node.desktops = st.node_desktops.get(&node.node_id).cloned().unwrap_or_default();
            node.run_id = st.node_run_ids.get(&node.node_id).copied().unwrap_or(0);
        }
    }
    Some(summary)
}
