//! Defense-in-depth validation of untrusted `repo-clone-v1` replies and events
//! on the away device. Never panics and never touches the local filesystem.

use horizon_sync_protocol::{
    MAX_REPO_CLONE_ERROR_DETAIL_CHARS, MAX_REPO_CLONE_PERCENT, MAX_REPO_DESCRIPTION_CHARS, MAX_REPO_SEARCH_RESULTS,
    RepoCloneDestinationState, RepoCloneErrorKind, RepoCloneEvent, RepoClonePhase, RepoCloneProbeOutcome,
    RepoCloneProbeReply, RepoCloneRefusal, RepoCloneState, RepoSearchReply, RepoSearchStatus, sanitize_label,
    validate_folder_abs_path, validate_repo_host, validate_repo_name_with_owner, validate_sync_id,
};

use super::{
    RepoCloneJobEvent, RepoCloneProbe, RepoCloneProbeError, RepoCloneRefusalReason, RepoSearchError, RepoSearchListing,
    RepoSearchRow,
};

/// Re-validates an untrusted [`RepoSearchReply`] and converts it into a typed result.
pub(crate) fn validate_search_reply(reply: &RepoSearchReply) -> Result<RepoSearchListing, RepoSearchError> {
    if let Err(err) = validate_sync_id(&reply.node_id, "repo_search_reply.node_id") {
        tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, error = %err, "invalid node_id in repo search reply");
        return Err(RepoSearchError::Invalid);
    }
    if reply.request_id == 0 {
        tracing::warn!(node_id = %reply.node_id, "zero request_id in repo search reply");
        return Err(RepoSearchError::Invalid);
    }
    let status = RepoSearchStatus::try_from(reply.status).unwrap_or(RepoSearchStatus::Unspecified);
    if status != RepoSearchStatus::Ok {
        if !reply.rows.is_empty() || reply.truncated {
            tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, status = ?status, "non-Ok repo search reply carried rows or truncated flag");
            return Err(RepoSearchError::Invalid);
        }
        return Err(map_search_status(reply, status));
    }
    if reply.rows.len() > MAX_REPO_SEARCH_RESULTS {
        tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, count = reply.rows.len(), "repo search reply exceeded row limit");
        return Err(RepoSearchError::Invalid);
    }
    let mut rows = Vec::with_capacity(reply.rows.len());
    for row in &reply.rows {
        if let Err(err) = validate_repo_name_with_owner(&row.name_with_owner, "repo_search_row.name_with_owner") {
            tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, error = %err, "invalid name_with_owner in repo search reply");
            return Err(RepoSearchError::Invalid);
        }
        let local_path = if row.local_path.is_empty() {
            None
        } else {
            if let Err(err) = validate_folder_abs_path(&row.local_path, "repo_search_row.local_path") {
                tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, error = %err, "invalid local_path in repo search reply");
                return Err(RepoSearchError::Invalid);
            }
            Some(row.local_path.clone())
        };
        rows.push(RepoSearchRow {
            name_with_owner: row.name_with_owner.clone(),
            description: sanitize_label(&row.description, MAX_REPO_DESCRIPTION_CHARS),
            is_private: row.is_private,
            is_fork: row.is_fork,
            local_path,
        });
    }
    Ok(RepoSearchListing {
        rows,
        truncated: reply.truncated,
    })
}

fn map_search_status(reply: &RepoSearchReply, status: RepoSearchStatus) -> RepoSearchError {
    match status {
        RepoSearchStatus::Loading => RepoSearchError::Loading,
        RepoSearchStatus::GhMissing => RepoSearchError::GhMissing,
        RepoSearchStatus::GhSignedOut => RepoSearchError::GhSignedOut,
        RepoSearchStatus::GhFailed => RepoSearchError::GhFailed,
        RepoSearchStatus::RoleDenied => RepoSearchError::RoleDenied,
        RepoSearchStatus::Unavailable => RepoSearchError::Unavailable,
        RepoSearchStatus::Invalid => RepoSearchError::Invalid,
        RepoSearchStatus::Unspecified | RepoSearchStatus::Ok => {
            tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, raw_status = reply.status, "unspecified status in repo search reply");
            RepoSearchError::Invalid
        }
    }
}

/// Re-validates an untrusted [`RepoCloneProbeReply`] and converts it into a typed result.
pub(crate) fn validate_probe_reply(reply: &RepoCloneProbeReply) -> Result<RepoCloneProbe, RepoCloneProbeError> {
    if let Err(err) = validate_sync_id(&reply.node_id, "repo_clone_probe_reply.node_id") {
        tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, error = %err, "invalid node_id in repo clone probe reply");
        return Err(RepoCloneProbeError::Invalid);
    }
    if reply.request_id == 0 {
        tracing::warn!(node_id = %reply.node_id, "zero request_id in repo clone probe reply");
        return Err(RepoCloneProbeError::Invalid);
    }
    let outcome = RepoCloneProbeOutcome::try_from(reply.outcome).unwrap_or(RepoCloneProbeOutcome::Unspecified);
    if outcome != RepoCloneProbeOutcome::Ok {
        if !reply.host.is_empty()
            || !reply.name_with_owner.is_empty()
            || !reply.destination.is_empty()
            || reply.destination_state != RepoCloneDestinationState::Unspecified as i32
        {
            tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, outcome = ?outcome, "non-Ok repo clone probe reply carried payload");
            return Err(RepoCloneProbeError::Invalid);
        }
        return Err(map_probe_outcome(reply, outcome));
    }
    if let Err(err) = validate_repo_host(&reply.host, "repo_clone_probe_reply.host") {
        tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, error = %err, "invalid host in repo clone probe reply");
        return Err(RepoCloneProbeError::Invalid);
    }
    if let Err(err) = validate_repo_name_with_owner(&reply.name_with_owner, "repo_clone_probe_reply.name_with_owner") {
        tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, error = %err, "invalid name_with_owner in repo clone probe reply");
        return Err(RepoCloneProbeError::Invalid);
    }
    if let Err(err) = validate_folder_abs_path(&reply.destination, "repo_clone_probe_reply.destination") {
        tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, error = %err, "invalid destination in repo clone probe reply");
        return Err(RepoCloneProbeError::Invalid);
    }
    let dest_state =
        RepoCloneDestinationState::try_from(reply.destination_state).unwrap_or(RepoCloneDestinationState::Unspecified);
    if dest_state == RepoCloneDestinationState::Unspecified {
        tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, raw_state = reply.destination_state, "unspecified destination_state in repo clone probe reply");
        return Err(RepoCloneProbeError::Invalid);
    }
    Ok(RepoCloneProbe {
        host: reply.host.clone(),
        name_with_owner: reply.name_with_owner.clone(),
        destination: reply.destination.clone(),
        destination_state: dest_state,
    })
}

fn map_probe_outcome(reply: &RepoCloneProbeReply, outcome: RepoCloneProbeOutcome) -> RepoCloneProbeError {
    match outcome {
        RepoCloneProbeOutcome::InvalidSource => RepoCloneProbeError::InvalidSource,
        RepoCloneProbeOutcome::RoleDenied => RepoCloneProbeError::RoleDenied,
        RepoCloneProbeOutcome::Unavailable => RepoCloneProbeError::Unavailable,
        RepoCloneProbeOutcome::Invalid => RepoCloneProbeError::Invalid,
        RepoCloneProbeOutcome::Unspecified | RepoCloneProbeOutcome::Ok => {
            tracing::warn!(node_id = %reply.node_id, request_id = reply.request_id, raw_outcome = reply.outcome, "unspecified outcome in repo clone probe reply");
            RepoCloneProbeError::Invalid
        }
    }
}

fn invalid_event(ev: &RepoCloneEvent, reason: &'static str) -> RepoCloneJobEvent {
    tracing::warn!(node_id = %ev.node_id, request_id = ev.request_id, reason, "malformed repo clone event");
    RepoCloneJobEvent::Refused {
        refusal: RepoCloneRefusalReason::Invalid,
        destination_state: None,
    }
}

fn has_progress(ev: &RepoCloneEvent) -> bool {
    ev.phase != RepoClonePhase::Unspecified as i32 || ev.percent.is_some() || ev.stalled
}

fn has_error(ev: &RepoCloneEvent) -> bool {
    ev.error != RepoCloneErrorKind::Unspecified as i32 || !ev.error_detail.is_empty()
}

fn has_refusal(ev: &RepoCloneEvent) -> bool {
    ev.refusal != RepoCloneRefusal::Unspecified as i32
        || ev.destination_state != RepoCloneDestinationState::Unspecified as i32
}

/// Re-validates an untrusted [`RepoCloneEvent`] and converts it into a typed job event.
pub(crate) fn validate_clone_event(ev: &RepoCloneEvent) -> RepoCloneJobEvent {
    if validate_sync_id(&ev.node_id, "repo_clone_event.node_id").is_err() || ev.request_id == 0 {
        return invalid_event(ev, "invalid node_id or zero request_id");
    }
    if !ev.destination.is_empty() && validate_folder_abs_path(&ev.destination, "repo_clone_event.destination").is_err()
    {
        return invalid_event(ev, "invalid destination path");
    }
    let state = RepoCloneState::try_from(ev.state).unwrap_or(RepoCloneState::Unspecified);
    match state {
        RepoCloneState::Unspecified => invalid_event(ev, "unspecified state"),
        RepoCloneState::Started => validate_started(ev),
        RepoCloneState::Progress => validate_progress(ev),
        RepoCloneState::Done => validate_done(ev),
        RepoCloneState::Failed => validate_failed(ev),
        RepoCloneState::Cancelled => validate_cancelled(ev),
        RepoCloneState::Refused => validate_refused(ev),
    }
}

fn validate_started(ev: &RepoCloneEvent) -> RepoCloneJobEvent {
    if ev.destination.is_empty() || has_progress(ev) || has_error(ev) || has_refusal(ev) || !ev.workspace_id.is_empty()
    {
        return invalid_event(ev, "bad Started payload");
    }
    RepoCloneJobEvent::Started {
        destination: ev.destination.clone(),
    }
}

fn validate_progress(ev: &RepoCloneEvent) -> RepoCloneJobEvent {
    let Ok(phase) = RepoClonePhase::try_from(ev.phase) else {
        return invalid_event(ev, "unknown progress phase");
    };
    if !ev.stalled && phase == RepoClonePhase::Unspecified {
        return invalid_event(ev, "progress missing phase and stalled");
    }
    if let Some(pct) = ev.percent
        && (phase == RepoClonePhase::Unspecified || pct > MAX_REPO_CLONE_PERCENT)
    {
        return invalid_event(ev, "invalid progress percent");
    }
    if has_error(ev) || has_refusal(ev) || !ev.workspace_id.is_empty() {
        return invalid_event(ev, "progress carried unexpected fields");
    }
    RepoCloneJobEvent::Progress {
        phase: (phase != RepoClonePhase::Unspecified).then_some(phase),
        percent: ev.percent,
        stalled: ev.stalled,
    }
}

fn validate_done(ev: &RepoCloneEvent) -> RepoCloneJobEvent {
    if ev.destination.is_empty() || has_progress(ev) || has_error(ev) || has_refusal(ev) {
        return invalid_event(ev, "bad Done payload");
    }
    let workspace_id = if ev.workspace_id.is_empty() {
        None
    } else {
        if validate_sync_id(&ev.workspace_id, "repo_clone_event.workspace_id").is_err() {
            return invalid_event(ev, "invalid workspace_id");
        }
        Some(ev.workspace_id.clone())
    };
    RepoCloneJobEvent::Done {
        destination: ev.destination.clone(),
        workspace_id,
    }
}

fn validate_failed(ev: &RepoCloneEvent) -> RepoCloneJobEvent {
    if has_progress(ev) || has_refusal(ev) || !ev.workspace_id.is_empty() {
        return invalid_event(ev, "bad Failed payload");
    }
    let error = RepoCloneErrorKind::try_from(ev.error).unwrap_or(RepoCloneErrorKind::Unspecified);
    if error == RepoCloneErrorKind::Unspecified {
        return invalid_event(ev, "unspecified Failed error");
    }
    let detail = if error == RepoCloneErrorKind::Other {
        let clean = sanitize_label(&ev.error_detail, MAX_REPO_CLONE_ERROR_DETAIL_CHARS);
        (!clean.is_empty()).then_some(clean)
    } else {
        if !ev.error_detail.is_empty() {
            return invalid_event(ev, "unexpected error_detail on non-Other failure");
        }
        None
    };
    RepoCloneJobEvent::Failed { error, detail }
}

fn validate_cancelled(ev: &RepoCloneEvent) -> RepoCloneJobEvent {
    if has_progress(ev) || has_error(ev) || has_refusal(ev) || !ev.workspace_id.is_empty() {
        return invalid_event(ev, "bad Cancelled payload");
    }
    RepoCloneJobEvent::Cancelled
}

fn validate_refused(ev: &RepoCloneEvent) -> RepoCloneJobEvent {
    if has_progress(ev) || has_error(ev) || !ev.workspace_id.is_empty() {
        return invalid_event(ev, "bad Refused payload");
    }
    let wire_refusal = RepoCloneRefusal::try_from(ev.refusal).unwrap_or(RepoCloneRefusal::Unspecified);
    if wire_refusal == RepoCloneRefusal::Unspecified {
        return invalid_event(ev, "unspecified refusal");
    }
    if wire_refusal == RepoCloneRefusal::Destination {
        let dest_state =
            RepoCloneDestinationState::try_from(ev.destination_state).unwrap_or(RepoCloneDestinationState::Unspecified);
        if dest_state == RepoCloneDestinationState::Unspecified {
            return invalid_event(ev, "Destination refusal missing destination_state");
        }
        return RepoCloneJobEvent::Refused {
            refusal: RepoCloneRefusalReason::Destination,
            destination_state: Some(dest_state),
        };
    }
    if ev.destination_state != RepoCloneDestinationState::Unspecified as i32 {
        return invalid_event(ev, "non-Destination refusal carried destination_state");
    }
    let refusal = match wire_refusal {
        RepoCloneRefusal::RoleDenied => RepoCloneRefusalReason::RoleDenied,
        RepoCloneRefusal::Busy => RepoCloneRefusalReason::Busy,
        RepoCloneRefusal::InvalidSource => RepoCloneRefusalReason::InvalidSource,
        RepoCloneRefusal::Unavailable => RepoCloneRefusalReason::Unavailable,
        RepoCloneRefusal::Invalid | RepoCloneRefusal::Unspecified | RepoCloneRefusal::Destination => {
            RepoCloneRefusalReason::Invalid
        }
    };
    RepoCloneJobEvent::Refused {
        refusal,
        destination_state: None,
    }
}
