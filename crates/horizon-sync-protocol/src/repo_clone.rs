//! Wire bounds, validation, sanitization, and error reply builders for `repo-clone-v1`.

use crate::folder_list::validate_folder_abs_path;
use crate::sanitize::ensure;
use crate::{
    CAPABILITY_REPO_CLONE_V1, MAX_LABEL_CHARS, ProtocolValidationError, RepoCloneCancel, RepoCloneDestinationState,
    RepoCloneErrorKind, RepoCloneEvent, RepoClonePhase, RepoCloneProbeOutcome, RepoCloneProbeReply,
    RepoCloneProbeRequest, RepoCloneRefusal, RepoCloneStart, RepoCloneState, RepoSearchReply, RepoSearchRequest,
    RepoSearchStatus, sanitize_label, validate_sync_id,
};

/// Maximum UTF-8 byte length of a [`RepoSearchRequest::query`].
pub const MAX_REPO_SEARCH_QUERY_BYTES: usize = 256;

/// Maximum number of repository rows carried in a [`RepoSearchReply`].
pub const MAX_REPO_SEARCH_RESULTS: usize = 50;

/// Maximum character length of a sanitized repository description in [`crate::RepoSearchRow`].
pub const MAX_REPO_DESCRIPTION_CHARS: usize = 200;

/// Maximum byte length of a repository owner segment (`owner` in `owner/repo`).
pub const MAX_REPO_OWNER_LEN: usize = 100;

/// Maximum byte length of a repository name segment (`repo` in `owner/repo`).
pub const MAX_REPO_NAME_LEN: usize = 100;

/// Maximum byte length of a repository hostname (`github.com`, `git.example.org`, etc.).
pub const MAX_REPO_HOST_LEN: usize = 253;

/// Maximum byte length of raw clone source text carried in [`RepoCloneProbeRequest`] or [`RepoCloneStart`].
pub const MAX_REPO_SOURCE_INPUT_BYTES: usize = 512;

/// Maximum character length of a sanitized untrusted display error detail in [`RepoCloneEvent`].
pub const MAX_REPO_CLONE_ERROR_DETAIL_CHARS: usize = 200;

/// Maximum progress percentage carried in [`RepoCloneEvent::percent`].
pub const MAX_REPO_CLONE_PERCENT: u32 = 100;

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Returns `true` when `capabilities` carries [`CAPABILITY_REPO_CLONE_V1`].
#[must_use]
pub fn has_repo_clone_capability<I, S>(capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    capabilities
        .into_iter()
        .any(|cap| cap.as_ref() == CAPABILITY_REPO_CLONE_V1)
}

/// Validates a canonical `owner/repo` string using the repository owner and name segment rules.
///
/// # Errors
/// Returns [`ProtocolValidationError`] if `raw` is not a valid `owner/repo` pair.
pub fn validate_repo_name_with_owner(raw: &str, field: &'static str) -> VResult {
    let Some((owner, repo)) = raw.split_once('/') else {
        return Err(VErr::InvalidPayload(field));
    };
    if repo.contains('/') {
        return Err(VErr::InvalidPayload(field));
    }
    ensure(
        is_valid_repo_segment(owner, MAX_REPO_OWNER_LEN) && !owner.starts_with('.'),
        VErr::InvalidPayload(field),
    )?;
    ensure(
        is_valid_repo_segment(repo, MAX_REPO_NAME_LEN),
        VErr::InvalidPayload(field),
    )
}

/// Validates a canonical hostname (`github.com`, `git.example.org`, etc.).
///
/// # Errors
/// Returns [`ProtocolValidationError`] if `raw` is empty, oversized, or not a valid dotted ASCII hostname.
pub fn validate_repo_host(raw: &str, field: &'static str) -> VResult {
    ensure(!raw.is_empty(), VErr::InvalidPayload(field))?;
    ensure(
        raw.len() <= MAX_REPO_HOST_LEN,
        VErr::FieldTooLong(field, MAX_REPO_HOST_LEN),
    )?;
    let valid = raw.contains('.')
        && !raw.starts_with('.')
        && !raw.ends_with('.')
        && !raw.contains("..")
        && raw.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        });
    ensure(valid, VErr::InvalidPayload(field))
}

/// Validates raw untrusted clone source text on the wire (size bound and no control characters).
///
/// # Errors
/// Returns [`ProtocolValidationError`] if `raw` is empty/whitespace-only, oversized, or contains control characters.
pub fn validate_repo_source_input(raw: &str, field: &'static str) -> VResult {
    ensure(!raw.trim().is_empty(), VErr::InvalidPayload(field))?;
    ensure(
        raw.len() <= MAX_REPO_SOURCE_INPUT_BYTES,
        VErr::FieldTooLong(field, MAX_REPO_SOURCE_INPUT_BYTES),
    )?;
    ensure(!raw.chars().any(char::is_control), VErr::InvalidPayload(field))
}

fn is_valid_repo_segment(segment: &str, max_len: usize) -> bool {
    if segment.is_empty() || segment.len() > max_len {
        return false;
    }
    if segment == "." || segment == ".." || segment.contains("..") || segment.starts_with('-') {
        return false;
    }
    segment
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Build a non-`Ok` [`RepoSearchReply`] with empty rows and `truncated = false`.
#[must_use]
pub fn repo_search_error_reply(
    node_id: impl Into<String>,
    request_id: u64,
    status: RepoSearchStatus,
) -> RepoSearchReply {
    RepoSearchReply {
        node_id: node_id.into(),
        request_id,
        status: status as i32,
        rows: Vec::new(),
        truncated: false,
    }
}

/// Build a non-`Ok` [`RepoCloneProbeReply`] with empty host, repository, and destination fields.
#[must_use]
pub fn repo_clone_probe_error_reply(
    node_id: impl Into<String>,
    request_id: u64,
    outcome: RepoCloneProbeOutcome,
) -> RepoCloneProbeReply {
    RepoCloneProbeReply {
        node_id: node_id.into(),
        request_id,
        outcome: outcome as i32,
        host: String::new(),
        name_with_owner: String::new(),
        destination: String::new(),
        destination_state: RepoCloneDestinationState::Unspecified as i32,
    }
}

/// Build a `REFUSED` [`RepoCloneEvent`] for a clone start request.
#[must_use]
pub fn repo_clone_refused_event(
    node_id: impl Into<String>,
    request_id: u64,
    refusal: RepoCloneRefusal,
    destination_state: RepoCloneDestinationState,
    destination: impl Into<String>,
) -> RepoCloneEvent {
    RepoCloneEvent {
        node_id: node_id.into(),
        request_id,
        state: RepoCloneState::Refused as i32,
        phase: RepoClonePhase::Unspecified as i32,
        percent: None,
        stalled: false,
        error: RepoCloneErrorKind::Unspecified as i32,
        error_detail: String::new(),
        refusal: refusal as i32,
        destination_state: destination_state as i32,
        destination: destination.into(),
        workspace_id: String::new(),
    }
}

pub(crate) fn sanitize_repo_search_request(req: RepoSearchRequest) -> VResult<RepoSearchRequest> {
    validate_sync_id(&req.node_id, "repo_search_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("repo_search_request.request_id"),
    )?;
    ensure(
        req.query.len() <= MAX_REPO_SEARCH_QUERY_BYTES,
        VErr::FieldTooLong("repo_search_request.query", MAX_REPO_SEARCH_QUERY_BYTES),
    )?;
    ensure(
        !req.query.chars().any(char::is_control),
        VErr::InvalidPayload("repo_search_request.query"),
    )?;
    Ok(req)
}

pub(crate) fn sanitize_repo_search_reply(mut reply: RepoSearchReply) -> VResult<RepoSearchReply> {
    validate_sync_id(&reply.node_id, "repo_search_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("repo_search_reply.request_id"),
    )?;
    let status = RepoSearchStatus::try_from(reply.status).unwrap_or(RepoSearchStatus::Unspecified);
    ensure(
        status != RepoSearchStatus::Unspecified,
        VErr::InvalidPayload("repo_search_reply.status"),
    )?;
    reply.status = status as i32;

    if status == RepoSearchStatus::Ok {
        ensure(
            reply.rows.len() <= MAX_REPO_SEARCH_RESULTS,
            VErr::CountExceeded("repo_search_reply.rows", reply.rows.len(), MAX_REPO_SEARCH_RESULTS),
        )?;
        for row in &mut reply.rows {
            validate_repo_name_with_owner(&row.name_with_owner, "repo_search_row.name_with_owner")?;
            row.description = sanitize_label(&row.description, MAX_REPO_DESCRIPTION_CHARS);
            if !row.local_path.is_empty() {
                validate_folder_abs_path(&row.local_path, "repo_search_row.local_path")?;
            }
        }
    } else {
        ensure(reply.rows.is_empty(), VErr::InvalidPayload("repo_search_reply.rows"))?;
        ensure(!reply.truncated, VErr::InvalidPayload("repo_search_reply.truncated"))?;
    }
    Ok(reply)
}

pub(crate) fn sanitize_repo_clone_probe_request(req: RepoCloneProbeRequest) -> VResult<RepoCloneProbeRequest> {
    validate_sync_id(&req.node_id, "repo_clone_probe_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("repo_clone_probe_request.request_id"),
    )?;
    validate_repo_source_input(&req.source, "repo_clone_probe_request.source")?;
    if !req.destination.is_empty() {
        validate_folder_abs_path(&req.destination, "repo_clone_probe_request.destination")?;
    }
    Ok(req)
}

pub(crate) fn sanitize_repo_clone_probe_reply(mut reply: RepoCloneProbeReply) -> VResult<RepoCloneProbeReply> {
    validate_sync_id(&reply.node_id, "repo_clone_probe_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("repo_clone_probe_reply.request_id"),
    )?;
    let outcome = RepoCloneProbeOutcome::try_from(reply.outcome).unwrap_or(RepoCloneProbeOutcome::Unspecified);
    ensure(
        outcome != RepoCloneProbeOutcome::Unspecified,
        VErr::InvalidPayload("repo_clone_probe_reply.outcome"),
    )?;
    reply.outcome = outcome as i32;

    if outcome == RepoCloneProbeOutcome::Ok {
        validate_repo_host(&reply.host, "repo_clone_probe_reply.host")?;
        validate_repo_name_with_owner(&reply.name_with_owner, "repo_clone_probe_reply.name_with_owner")?;
        validate_folder_abs_path(&reply.destination, "repo_clone_probe_reply.destination")?;
        let dest_state = RepoCloneDestinationState::try_from(reply.destination_state)
            .unwrap_or(RepoCloneDestinationState::Unspecified);
        ensure(
            dest_state != RepoCloneDestinationState::Unspecified,
            VErr::InvalidPayload("repo_clone_probe_reply.destination_state"),
        )?;
        reply.destination_state = dest_state as i32;
    } else {
        ensure(
            reply.host.is_empty(),
            VErr::InvalidPayload("repo_clone_probe_reply.host"),
        )?;
        ensure(
            reply.name_with_owner.is_empty(),
            VErr::InvalidPayload("repo_clone_probe_reply.name_with_owner"),
        )?;
        ensure(
            reply.destination.is_empty(),
            VErr::InvalidPayload("repo_clone_probe_reply.destination"),
        )?;
        ensure(
            reply.destination_state == RepoCloneDestinationState::Unspecified as i32,
            VErr::InvalidPayload("repo_clone_probe_reply.destination_state"),
        )?;
    }
    Ok(reply)
}

pub(crate) fn sanitize_repo_clone_start(mut msg: RepoCloneStart) -> VResult<RepoCloneStart> {
    validate_sync_id(&msg.node_id, "repo_clone_start.node_id")?;
    ensure(msg.request_id > 0, VErr::InvalidPayload("repo_clone_start.request_id"))?;
    validate_repo_source_input(&msg.source, "repo_clone_start.source")?;
    validate_folder_abs_path(&msg.destination, "repo_clone_start.destination")?;
    msg.workspace_name = sanitize_label(&msg.workspace_name, MAX_LABEL_CHARS);
    ensure(
        !msg.workspace_name.is_empty(),
        VErr::InvalidPayload("repo_clone_start.workspace_name"),
    )?;
    Ok(msg)
}

pub(crate) fn sanitize_repo_clone_event(mut msg: RepoCloneEvent) -> VResult<RepoCloneEvent> {
    validate_sync_id(&msg.node_id, "repo_clone_event.node_id")?;
    ensure(msg.request_id > 0, VErr::InvalidPayload("repo_clone_event.request_id"))?;
    let state = RepoCloneState::try_from(msg.state).unwrap_or(RepoCloneState::Unspecified);
    msg.state = state as i32;

    if !msg.destination.is_empty() {
        validate_folder_abs_path(&msg.destination, "repo_clone_event.destination")?;
    }

    match state {
        RepoCloneState::Unspecified => return Err(VErr::InvalidPayload("repo_clone_event.state")),
        RepoCloneState::Started => {
            ensure(
                !msg.destination.is_empty(),
                VErr::InvalidPayload("repo_clone_event.destination"),
            )?;
            ensure_no_progress(&msg)?;
            ensure_no_error(&msg)?;
            ensure_no_refusal(&msg)?;
            ensure_no_workspace_id(&msg)?;
        }
        RepoCloneState::Progress => sanitize_event_progress(&msg)?,
        RepoCloneState::Done => {
            ensure(
                !msg.destination.is_empty(),
                VErr::InvalidPayload("repo_clone_event.destination"),
            )?;
            if !msg.workspace_id.is_empty() {
                validate_sync_id(&msg.workspace_id, "repo_clone_event.workspace_id")?;
            }
            ensure_no_progress(&msg)?;
            ensure_no_error(&msg)?;
            ensure_no_refusal(&msg)?;
        }
        RepoCloneState::Failed => sanitize_event_failed(&mut msg)?,
        RepoCloneState::Cancelled => {
            ensure_no_progress(&msg)?;
            ensure_no_error(&msg)?;
            ensure_no_refusal(&msg)?;
            ensure_no_workspace_id(&msg)?;
        }
        RepoCloneState::Refused => sanitize_event_refused(&mut msg)?,
    }

    Ok(msg)
}

fn sanitize_event_progress(msg: &RepoCloneEvent) -> VResult {
    let phase = RepoClonePhase::try_from(msg.phase).map_err(|_| VErr::InvalidPayload("repo_clone_event.phase"))?;
    ensure(
        msg.stalled || phase != RepoClonePhase::Unspecified,
        VErr::InvalidPayload("repo_clone_event.phase"),
    )?;
    if let Some(percent) = msg.percent {
        ensure(
            phase != RepoClonePhase::Unspecified && percent <= MAX_REPO_CLONE_PERCENT,
            VErr::InvalidPayload("repo_clone_event.percent"),
        )?;
    }
    ensure_no_error(msg)?;
    ensure_no_refusal(msg)?;
    ensure_no_workspace_id(msg)
}

fn sanitize_event_failed(msg: &mut RepoCloneEvent) -> VResult {
    ensure_no_progress(msg)?;
    ensure_no_refusal(msg)?;
    ensure_no_workspace_id(msg)?;
    let error = RepoCloneErrorKind::try_from(msg.error).unwrap_or(RepoCloneErrorKind::Unspecified);
    ensure(
        error != RepoCloneErrorKind::Unspecified,
        VErr::InvalidPayload("repo_clone_event.error"),
    )?;
    msg.error = error as i32;
    if error == RepoCloneErrorKind::Other {
        msg.error_detail = sanitize_label(&msg.error_detail, MAX_REPO_CLONE_ERROR_DETAIL_CHARS);
        Ok(())
    } else {
        ensure(
            msg.error_detail.is_empty(),
            VErr::InvalidPayload("repo_clone_event.error_detail"),
        )
    }
}

fn sanitize_event_refused(msg: &mut RepoCloneEvent) -> VResult {
    ensure_no_progress(msg)?;
    ensure_no_error(msg)?;
    ensure_no_workspace_id(msg)?;
    let refusal = RepoCloneRefusal::try_from(msg.refusal).unwrap_or(RepoCloneRefusal::Unspecified);
    ensure(
        refusal != RepoCloneRefusal::Unspecified,
        VErr::InvalidPayload("repo_clone_event.refusal"),
    )?;
    msg.refusal = refusal as i32;
    if refusal == RepoCloneRefusal::Destination {
        let dest_state = RepoCloneDestinationState::try_from(msg.destination_state)
            .unwrap_or(RepoCloneDestinationState::Unspecified);
        ensure(
            dest_state != RepoCloneDestinationState::Unspecified,
            VErr::InvalidPayload("repo_clone_event.destination_state"),
        )?;
        msg.destination_state = dest_state as i32;
        Ok(())
    } else {
        ensure(
            msg.destination_state == RepoCloneDestinationState::Unspecified as i32,
            VErr::InvalidPayload("repo_clone_event.destination_state"),
        )
    }
}

pub(crate) fn sanitize_repo_clone_cancel(msg: RepoCloneCancel) -> VResult<RepoCloneCancel> {
    validate_sync_id(&msg.node_id, "repo_clone_cancel.node_id")?;
    ensure(msg.request_id > 0, VErr::InvalidPayload("repo_clone_cancel.request_id"))?;
    Ok(msg)
}

fn ensure_no_workspace_id(msg: &RepoCloneEvent) -> VResult {
    ensure(
        msg.workspace_id.is_empty(),
        VErr::InvalidPayload("repo_clone_event.workspace_id"),
    )
}

fn ensure_no_progress(msg: &RepoCloneEvent) -> VResult {
    ensure(
        msg.phase == RepoClonePhase::Unspecified as i32 && msg.percent.is_none() && !msg.stalled,
        VErr::InvalidPayload("repo_clone_event.progress"),
    )
}

fn ensure_no_error(msg: &RepoCloneEvent) -> VResult {
    ensure(
        msg.error == RepoCloneErrorKind::Unspecified as i32 && msg.error_detail.is_empty(),
        VErr::InvalidPayload("repo_clone_event.error"),
    )
}

fn ensure_no_refusal(msg: &RepoCloneEvent) -> VResult {
    ensure(
        msg.refusal == RepoCloneRefusal::Unspecified as i32
            && msg.destination_state == RepoCloneDestinationState::Unspecified as i32,
        VErr::InvalidPayload("repo_clone_event.refusal"),
    )
}
