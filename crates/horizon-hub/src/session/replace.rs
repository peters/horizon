//! A new connection of one run of a client ends the older connections of that run.
//!
//! The two values of `Hello` are a claim of the client. The hub compares them only with sessions of
//! the same authenticated device, and it never writes the instance into a log.

use horizon_sync_protocol::{CLIENT_INSTANCE_BYTES, Hello};

use super::{SessionEnd, release_session};
use crate::server::HubState;

/// One run of a client and the number of the connection. There is no `Debug`, so no log can show it.
pub(super) struct ClientRun {
    instance: [u8; CLIENT_INSTANCE_BYTES],
    connect_number: u64,
}

impl ClientRun {
    /// The result is `None` for a client that does not take part: an older one, and the connection of
    /// a home, which the hub replaces by its node ID.
    pub(super) fn from_hello(hello: &Hello) -> Option<Self> {
        let instance = hello.client_instance.as_slice().try_into().ok()?;
        (hello.connect_number > 0 && hello.node_id.is_empty()).then_some(Self {
            instance,
            connect_number: hello.connect_number,
        })
    }
}

/// Releases each session of the run with a lower number. The result is `false` when the run has a
/// session with the same or a higher number: the client gave up the connection that says hello now.
pub(super) fn end_older_sessions(st: &mut HubState, device_id: &str, run: &ClientRun, now_ms: u64) -> bool {
    let of_this_run: Vec<(u64, u64)> = st
        .sessions
        .iter()
        .filter(|(_, slot)| slot.device_id == device_id)
        .filter_map(|(conn_id, slot)| Some((*conn_id, slot.client_run.as_ref()?)))
        .filter(|(_, other)| other.instance == run.instance)
        .map(|(conn_id, other)| (conn_id, other.connect_number))
        .collect();
    if of_this_run.iter().any(|(_, number)| *number >= run.connect_number) {
        return false;
    }
    for (conn_id, _) in of_this_run {
        release_session(st, conn_id, SessionEnd::Replaced, now_ms);
    }
    true
}

#[cfg(test)]
mod tests;
