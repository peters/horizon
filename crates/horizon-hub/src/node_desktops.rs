use horizon_sync_protocol::{DesktopTarget, MAX_SYNC_NODES};

use crate::server::HubState;

/// Records the desktops that the active session of a node offers. The hub never writes them to its store.
///
/// Returns `true` when the list changed, so that connected away devices get it at once.
pub(crate) fn record(st: &mut HubState, cid: u64, node_id: &str, desktops: Vec<DesktopTarget>) -> bool {
    if st.active_node_conn.get(node_id) != Some(&cid) {
        return false;
    }
    if desktops.is_empty() {
        return st.node_desktops.remove(node_id).is_some();
    }
    if !st.node_desktops.contains_key(node_id) && st.node_desktops.len() >= MAX_SYNC_NODES {
        return false;
    }
    let previous = st.node_desktops.insert(node_id.to_owned(), desktops);
    previous.as_ref() != st.node_desktops.get(node_id)
}
