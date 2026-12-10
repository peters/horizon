use std::sync::atomic::Ordering;
use std::time::Instant;

use horizon_sync_protocol::{
    CAPABILITY_PANEL_FILE_DISCARD_V1, DeviceRole, EnvelopePayload, PanelFileDiscard, PanelFileDiscardOutcome,
    PanelFileDiscardReply, PanelFileOutcome, PanelFileUploadReply, discard_reply,
};

use super::{ActivePanelFileDiscard, ActivePanelFileRelay, FileOperation, PanelFileRelayState, PendingUploadCancel};
use crate::server::HubState;
use crate::session::SessionClientInfo;

const MAX_IN_FLIGHT_DISCARDS_PER_DEVICE: usize = 8;

fn route_discard(
    st: &mut HubState,
    cid: u64,
    dev_id: &str,
    req: &mut PanelFileDiscard,
    now: Instant,
) -> Result<Option<u64>, PanelFileDiscardOutcome> {
    let peer = st.sessions.get(&cid).ok_or(PanelFileDiscardOutcome::Unavailable)?;
    if peer.role != DeviceRole::Full || peer.node_id.is_some() {
        return Err(PanelFileDiscardOutcome::Refused);
    }
    if !peer.capabilities.contains(CAPABILITY_PANEL_FILE_DISCARD_V1) {
        return Err(PanelFileDiscardOutcome::Unavailable);
    }
    let in_flight = st
        .panel_files
        .discards_by_relay_id
        .values()
        .filter(|d| d.client_device_id == dev_id)
        .count()
        + st.panel_files
            .by_relay_id
            .values()
            .filter(|r| r.client_device_id == dev_id && r.pending_cancel.is_some())
            .count();
    if in_flight >= MAX_IN_FLIGHT_DISCARDS_PER_DEVICE
        || !PanelFileRelayState::check_and_record_rate(
            &mut st.panel_files.discard_rate_windows,
            dev_id,
            now,
            st.config.panel_file_rate_window,
            st.config.panel_file_max_requests_per_window,
        )
    {
        return Err(PanelFileDiscardOutcome::RateLimited);
    }
    let owner_cid = *st
        .active_node_conn
        .get(&req.node_id)
        .ok_or(PanelFileDiscardOutcome::Unavailable)?;
    if !node_supports_discard(st, owner_cid) {
        return Err(PanelFileDiscardOutcome::Unavailable);
    }
    if req.upload_request_id != 0 {
        let active_id = st
            .panel_files
            .by_device
            .get(dev_id)
            .copied()
            .ok_or(PanelFileDiscardOutcome::NotFound)?;
        let final_forwarded = {
            let relay = st
                .panel_files
                .by_relay_id
                .get(&active_id)
                .ok_or(PanelFileDiscardOutcome::NotFound)?;
            let matches = relay.operation == FileOperation::Upload
                && relay.pending_cancel.is_none()
                && relay.client_conn_id == cid
                && relay.client_request_id == req.upload_request_id
                && relay.node_id == req.node_id
                && relay.panel_id == req.panel_id;
            if !matches {
                return Err(PanelFileDiscardOutcome::NotFound);
            }
            relay.final_chunk_forwarded()
        };
        if final_forwarded {
            if st.panel_files.by_device.get(dev_id) == Some(&active_id) {
                st.panel_files.by_device.remove(dev_id);
            }
            if let Some(relay) = st.panel_files.by_relay_id.get_mut(&active_id) {
                relay.pending_cancel = Some(PendingUploadCancel {
                    client_discard: Some((cid, req.request_id)),
                    requested_at: now,
                });
            }
            return Ok(None);
        }
        let _ = st.panel_files.remove_relay(active_id);
        req.upload_request_id = active_id;
    }
    Ok(Some(owner_cid))
}

pub(crate) fn handle_discard(
    st: &mut HubState,
    cid: u64,
    dev_id: &str,
    mut req: PanelFileDiscard,
    now: Instant,
) -> bool {
    match route_discard(st, cid, dev_id, &mut req, now) {
        Ok(Some(owner_cid)) => {
            let relay_id = st.panel_files.alloc_relay_id();
            let client_request_id = req.request_id;
            let client_info = st
                .sessions
                .get(&cid)
                .map_or_else(SessionClientInfo::unknown, |s| s.client.clone());
            st.panel_files.discards_by_relay_id.insert(
                relay_id,
                ActivePanelFileDiscard {
                    client_conn_id: Some(cid),
                    client_device_id: dev_id.to_string(),
                    client_info,
                    client_request_id,
                    node_id: req.node_id.clone(),
                    panel_id: req.panel_id.clone(),
                    started_at: now,
                },
            );
            req.request_id = relay_id;
            if let Some(slot) = st.sessions.get_mut(&owner_cid) {
                slot.push_control(EnvelopePayload::PanelFileDiscard(req));
            }
        }
        Ok(None) => {}
        Err(outcome) => {
            if let Some(slot) = st.sessions.get(&cid) {
                log_discard_failure(
                    &slot.device_id,
                    &slot.client,
                    &req.node_id,
                    &req.panel_id,
                    req.request_id,
                    outcome,
                );
            }
            if let Some(slot) = st.sessions.get_mut(&cid) {
                slot.push_control(EnvelopePayload::PanelFileDiscardReply(discard_reply(&req, outcome)));
            }
        }
    }
    true
}

pub(crate) fn handle_discard_reply(st: &mut HubState, cid: u64, mut reply: PanelFileDiscardReply) -> bool {
    if st.active_node_conn.get(&reply.node_id) != Some(&cid) {
        return false;
    }
    let id = reply.request_id;
    let matches = st
        .panel_files
        .discards_by_relay_id
        .get(&id)
        .is_some_and(|d| d.node_id == reply.node_id && d.panel_id == reply.panel_id);
    if !matches {
        return true;
    }
    let Some(discard) = st.panel_files.discards_by_relay_id.remove(&id) else {
        return true;
    };
    if let Some(client) = discard.client_conn_id {
        let outcome = PanelFileDiscardOutcome::try_from(reply.outcome).unwrap_or(PanelFileDiscardOutcome::Unspecified);
        if outcome != PanelFileDiscardOutcome::Deleted {
            log_discard_failure(
                &discard.client_device_id,
                &discard.client_info,
                &reply.node_id,
                &reply.panel_id,
                discard.client_request_id,
                outcome,
            );
        }
        reply.request_id = discard.client_request_id;
        if let Some(slot) = st.sessions.get_mut(&client) {
            slot.push_control(EnvelopePayload::PanelFileDiscardReply(reply));
        }
    }
    true
}

pub(super) fn resolve_pending_upload_cancel(
    st: &mut HubState,
    owner_cid: u64,
    relay: ActivePanelFileRelay,
    reply: &PanelFileUploadReply,
) {
    let Some(cancel) = relay.pending_cancel else {
        return;
    };
    if reply.outcome == PanelFileOutcome::Ok as i32 && !reply.saved_path.is_empty() {
        if node_supports_discard(st, owner_cid) {
            let discard_id = st.panel_files.alloc_relay_id();
            st.panel_files.discards_by_relay_id.insert(
                discard_id,
                ActivePanelFileDiscard {
                    client_conn_id: cancel.client_discard.map(|(c, _)| c),
                    client_device_id: if cancel.client_discard.is_some() {
                        relay.client_device_id
                    } else {
                        String::new()
                    },
                    client_info: relay.client_info,
                    client_request_id: cancel.client_discard.map_or(0, |(_, r)| r),
                    node_id: relay.node_id.clone(),
                    panel_id: relay.panel_id.clone(),
                    started_at: cancel.requested_at,
                },
            );
            let discard = PanelFileDiscard {
                node_id: relay.node_id,
                panel_id: relay.panel_id,
                request_id: discard_id,
                saved_path: reply.saved_path.clone(),
                upload_request_id: 0,
            };
            if let Some(slot) = st.sessions.get_mut(&owner_cid) {
                slot.push_control(EnvelopePayload::PanelFileDiscard(discard));
            }
        } else if let Some((client_cid, client_req_id)) = cancel.client_discard {
            send_discard_reply_to_client(
                st,
                client_cid,
                relay.node_id,
                relay.panel_id,
                client_req_id,
                PanelFileDiscardOutcome::Unavailable,
            );
        }
    } else if let Some((client_cid, client_req_id)) = cancel.client_discard {
        send_discard_reply_to_client(
            st,
            client_cid,
            relay.node_id,
            relay.panel_id,
            client_req_id,
            upload_outcome_to_discard_outcome(reply.outcome),
        );
    }
}

pub(super) fn abandon_relay_on_client_gone(st: &mut HubState, relay_id: u64, now: Instant) {
    let keep_for_final_reply = st.panel_files.by_relay_id.get(&relay_id).is_some_and(|r| {
        r.pending_cancel.is_some()
            || (r.final_chunk_forwarded()
                && st
                    .active_node_conn
                    .get(&r.node_id)
                    .is_some_and(|&owner| node_supports_discard(st, owner)))
    });
    if keep_for_final_reply {
        if let Some(relay) = st.panel_files.by_relay_id.get_mut(&relay_id) {
            if st.panel_files.by_device.get(&relay.client_device_id) == Some(&relay_id) {
                st.panel_files.by_device.remove(&relay.client_device_id);
            }
            if let Some(cancel) = relay.pending_cancel.as_mut() {
                cancel.client_discard = None;
            } else {
                relay.pending_cancel = Some(PendingUploadCancel {
                    client_discard: None,
                    requested_at: now,
                });
            }
        }
    } else if let Some(relay) = st.panel_files.remove_relay(relay_id) {
        notify_node_upload_abandoned(st, &relay, now);
    }
}

pub(super) fn notify_node_upload_abandoned(st: &mut HubState, relay: &ActivePanelFileRelay, now: Instant) {
    if relay.operation != FileOperation::Upload {
        return;
    }
    let Some(&owner_cid) = st.active_node_conn.get(&relay.node_id) else {
        return;
    };
    if !node_supports_discard(st, owner_cid) {
        return;
    }
    let relay_id = st.panel_files.alloc_relay_id();
    st.panel_files.discards_by_relay_id.insert(
        relay_id,
        ActivePanelFileDiscard {
            client_conn_id: None,
            client_device_id: String::new(),
            client_info: SessionClientInfo::unknown(),
            client_request_id: 0,
            node_id: relay.node_id.clone(),
            panel_id: relay.panel_id.clone(),
            started_at: now,
        },
    );
    let cancel = PanelFileDiscard {
        node_id: relay.node_id.clone(),
        panel_id: relay.panel_id.clone(),
        request_id: relay_id,
        saved_path: String::new(),
        upload_request_id: relay.relay_request_id,
    };
    if let Some(slot) = st.sessions.get_mut(&owner_cid) {
        slot.push_control(EnvelopePayload::PanelFileDiscard(cancel));
    }
}

pub(super) fn node_supports_discard(st: &HubState, owner_cid: u64) -> bool {
    st.sessions.get(&owner_cid).is_some_and(|s| {
        !s.disconnect.load(Ordering::Acquire) && s.capabilities.contains(CAPABILITY_PANEL_FILE_DISCARD_V1)
    })
}

pub(super) fn send_discard_reply_to_client(
    st: &mut HubState,
    client_cid: u64,
    node_id: String,
    panel_id: String,
    request_id: u64,
    outcome: PanelFileDiscardOutcome,
) {
    if let Some(slot) = st.sessions.get_mut(&client_cid) {
        if outcome != PanelFileDiscardOutcome::Deleted {
            log_discard_failure(&slot.device_id, &slot.client, &node_id, &panel_id, request_id, outcome);
        }
        slot.push_control(EnvelopePayload::PanelFileDiscardReply(PanelFileDiscardReply {
            node_id,
            panel_id,
            request_id,
            outcome: outcome as i32,
        }));
    }
}

fn log_discard_failure(
    device_id: &str,
    client: &SessionClientInfo,
    node_id: &str,
    panel_id: &str,
    request_id: u64,
    outcome: PanelFileDiscardOutcome,
) {
    tracing::info!(
        device_id = %device_id,
        client_software = %client.software,
        client_version = %client.version,
        node_id = %node_id,
        panel_id = %panel_id,
        request_id,
        operation = "discard",
        outcome = ?outcome,
        "panel file request failed"
    );
}

fn upload_outcome_to_discard_outcome(raw_outcome: i32) -> PanelFileDiscardOutcome {
    match PanelFileOutcome::try_from(raw_outcome).unwrap_or(PanelFileOutcome::Unspecified) {
        PanelFileOutcome::Disabled => PanelFileDiscardOutcome::Disabled,
        PanelFileOutcome::Refused => PanelFileDiscardOutcome::Refused,
        PanelFileOutcome::RateLimited => PanelFileDiscardOutcome::RateLimited,
        PanelFileOutcome::TimedOut => PanelFileDiscardOutcome::TimedOut,
        PanelFileOutcome::Unavailable => PanelFileDiscardOutcome::Unavailable,
        _ => PanelFileDiscardOutcome::NotFound,
    }
}
