//! Wire bounds, validation, sanitization, and error reply builders for `pull-requests-v1` and `pull-request-pictures-v1`.

use crate::sanitize::ensure;
use crate::{
    CAPABILITY_PULL_REQUESTS_V1, ProtocolValidationError, PullRequestChecks, PullRequestListReply,
    PullRequestListRequest, PullRequestListStatus, PullRequestMerge, PullRequestPictureReply,
    PullRequestPictureRequest, PullRequestPictureStatus, PullRequestReach, PullRequestReview, PullRequestRow,
    PullRequestState, sanitize_label, validate_repo_name_with_owner, validate_sync_id,
};

/// Maximum number of open and draft rows that a home puts in a [`PullRequestListReply`].
pub const MAX_OPEN_PULL_REQUESTS: usize = 50;

/// Maximum number of merged and closed rows that a home puts in a [`PullRequestListReply`].
pub const MAX_FINISHED_PULL_REQUESTS: usize = 100;

/// Maximum number of rows of all states carried in a [`PullRequestListReply`].
pub const MAX_PULL_REQUEST_ROWS: usize = MAX_OPEN_PULL_REQUESTS + MAX_FINISHED_PULL_REQUESTS;

/// Maximum character length of a sanitized [`PullRequestRow::title`].
pub const MAX_PULL_REQUEST_TITLE_CHARS: usize = 256;

/// Maximum character length of a sanitized [`PullRequestRow::head_branch`].
pub const MAX_PULL_REQUEST_BRANCH_CHARS: usize = 255;

/// Maximum character length of a sanitized [`PullRequestRow::summary`].
pub const MAX_PULL_REQUEST_SUMMARY_CHARS: usize = 240;

/// Maximum byte length of [`PullRequestRow::test_build`].
pub const MAX_PULL_REQUEST_TEST_BUILD_BYTES: usize = 32;

/// Maximum size of [`PullRequestPictureReply::jpeg`]. A reply with it uses a quarter of a frame.
pub const MAX_PULL_REQUEST_PICTURE_BYTES: usize = 256 * 1024;

/// The first bytes of each JPEG file.
const JPEG_START: [u8; 3] = [0xff, 0xd8, 0xff];

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Returns `true` when `capabilities` carries [`CAPABILITY_PULL_REQUESTS_V1`].
#[must_use]
pub fn has_pull_requests_capability<I, S>(capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    capabilities
        .into_iter()
        .any(|cap| cap.as_ref() == CAPABILITY_PULL_REQUESTS_V1)
}

/// Build a non-`Ok` [`PullRequestListReply`] with empty rows and `truncated = false`.
#[must_use]
pub fn pull_request_list_error_reply(
    node_id: impl Into<String>,
    request_id: u64,
    status: PullRequestListStatus,
) -> PullRequestListReply {
    PullRequestListReply {
        node_id: node_id.into(),
        request_id,
        status: status as i32,
        rows: Vec::new(),
        truncated: false,
    }
}

/// Build a non-`Ok` [`PullRequestPictureReply`] without a picture.
#[must_use]
pub fn pull_request_picture_error_reply(
    node_id: impl Into<String>,
    request_id: u64,
    status: PullRequestPictureStatus,
) -> PullRequestPictureReply {
    PullRequestPictureReply {
        node_id: node_id.into(),
        request_id,
        status: status as i32,
        jpeg: Vec::new(),
    }
}

/// Returns `true` when `raw` is a valid test build number: 1 to 32 ASCII bytes in `0-9`, `A-Z`, `a-z`, `.` or `-`.
#[must_use]
pub fn is_valid_pull_request_test_build(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    (1..=MAX_PULL_REQUEST_TEST_BUILD_BYTES).contains(&bytes.len())
        && bytes
            .iter()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
}

/// Bounds the text of `row` and checks its repository, number, states and times.
///
/// # Errors
/// Returns [`ProtocolValidationError`] if the repository is not a valid `owner/repo` pair, the number is zero, a state
/// is unknown, or `finished_ms` or `merge` does not agree with the state.
pub fn sanitize_pull_request_row(row: &mut PullRequestRow) -> VResult {
    validate_repo_name_with_owner(&row.repository, "pull_request_row.repository")?;
    ensure(row.number > 0, VErr::InvalidPayload("pull_request_row.number"))?;
    row.title = sanitize_label(&row.title, MAX_PULL_REQUEST_TITLE_CHARS);
    row.head_branch = sanitize_label(&row.head_branch, MAX_PULL_REQUEST_BRANCH_CHARS);
    row.summary = sanitize_label(&row.summary, MAX_PULL_REQUEST_SUMMARY_CHARS);
    let finished = match row.state() {
        PullRequestState::Unspecified => return Err(VErr::InvalidPayload("pull_request_row.state")),
        PullRequestState::Open | PullRequestState::Draft => false,
        PullRequestState::Merged | PullRequestState::Closed => true,
    };
    ensure(
        (row.finished_ms > 0) == finished,
        VErr::InvalidPayload("pull_request_row.finished_ms"),
    )?;
    ensure(
        row.checks() != PullRequestChecks::Unspecified,
        VErr::InvalidPayload("pull_request_row.checks"),
    )?;
    ensure(
        row.review() != PullRequestReview::Unspecified,
        VErr::InvalidPayload("pull_request_row.review"),
    )?;
    // An older home does not send this field, and a newer one can send a value that this version does not know.
    // Both read as "not said": the row stays useful without it.
    row.merge = row.merge() as i32;
    let agrees = match row.merge() {
        PullRequestMerge::Unspecified | PullRequestMerge::None => true,
        PullRequestMerge::Ready => row.state() == PullRequestState::Open,
        PullRequestMerge::Conflict => !finished,
    };
    ensure(agrees, VErr::InvalidPayload("pull_request_row.merge"))?;
    if !row.panel_id.is_empty() && validate_sync_id(&row.panel_id, "pull_request_row.panel_id").is_err() {
        row.panel_id.clear();
    }
    let mut reach = row.reach();
    if row.state() != PullRequestState::Merged {
        reach = PullRequestReach::Unspecified;
    }
    if reach == PullRequestReach::InTestBuild && is_valid_pull_request_test_build(&row.test_build) {
        row.reach = reach as i32;
    } else {
        if reach == PullRequestReach::InTestBuild {
            reach = PullRequestReach::Unspecified;
        }
        row.reach = reach as i32;
        row.test_build.clear();
    }
    Ok(())
}

pub(crate) fn sanitize_pull_request_list_request(req: PullRequestListRequest) -> VResult<PullRequestListRequest> {
    validate_sync_id(&req.node_id, "pull_request_list_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("pull_request_list_request.request_id"),
    )?;
    Ok(req)
}

pub(crate) fn sanitize_pull_request_list_reply(mut reply: PullRequestListReply) -> VResult<PullRequestListReply> {
    validate_sync_id(&reply.node_id, "pull_request_list_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("pull_request_list_reply.request_id"),
    )?;
    let status = reply.status();
    ensure(
        status != PullRequestListStatus::Unspecified,
        VErr::InvalidPayload("pull_request_list_reply.status"),
    )?;
    ensure(
        status == PullRequestListStatus::Ok || (reply.rows.is_empty() && !reply.truncated),
        VErr::InvalidPayload("pull_request_list_reply.rows"),
    )?;
    ensure(
        reply.rows.len() <= MAX_PULL_REQUEST_ROWS,
        VErr::CountExceeded("pull_request_list_reply.rows", reply.rows.len(), MAX_PULL_REQUEST_ROWS),
    )?;
    for row in &mut reply.rows {
        sanitize_pull_request_row(row)?;
    }
    Ok(reply)
}

pub(crate) fn sanitize_pull_request_picture_request(
    req: PullRequestPictureRequest,
) -> VResult<PullRequestPictureRequest> {
    validate_sync_id(&req.node_id, "pull_request_picture_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("pull_request_picture_request.request_id"),
    )?;
    validate_repo_name_with_owner(&req.repository, "pull_request_picture_request.repository")?;
    ensure(
        req.number > 0,
        VErr::InvalidPayload("pull_request_picture_request.number"),
    )?;
    Ok(req)
}

pub(crate) fn sanitize_pull_request_picture_reply(reply: PullRequestPictureReply) -> VResult<PullRequestPictureReply> {
    validate_sync_id(&reply.node_id, "pull_request_picture_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("pull_request_picture_reply.request_id"),
    )?;
    let has_valid_picture = match reply.status() {
        PullRequestPictureStatus::Unspecified => {
            return Err(VErr::InvalidPayload("pull_request_picture_reply.status"));
        }
        PullRequestPictureStatus::Ok => reply.jpeg.starts_with(&JPEG_START),
        _ => reply.jpeg.is_empty(),
    };
    ensure(
        has_valid_picture && reply.jpeg.len() <= MAX_PULL_REQUEST_PICTURE_BYTES,
        VErr::InvalidPayload("pull_request_picture_reply.jpeg"),
    )?;
    Ok(reply)
}
