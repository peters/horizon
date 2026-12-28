//! Wire bounds, validation, sanitization, and the error reply builder for `github-references-v1`.

use crate::sanitize::ensure;
use crate::{
    GithubItem, GithubReferenceFound, GithubReferenceReply, GithubReferenceRequest, GithubReferenceStatus,
    GithubReferenceTarget, MAX_PULL_REQUEST_SUMMARY_CHARS, MAX_PULL_REQUEST_TITLE_CHARS, ProtocolValidationError,
    sanitize_label, sanitize_pull_request_row, validate_repo_name_with_owner, validate_sync_id,
};

/// GitHub gives the number of a pull request or an issue as a signed 32-bit integer.
pub const MAX_GITHUB_NUMBER: u64 = 2_147_483_647;

/// GitHub accepts no shorter ID of a commit.
const MIN_COMMIT_CHARS: usize = 7;

/// Length of a full SHA-1 commit ID.
const MAX_COMMIT_CHARS: usize = 40;

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Build a non-`Ok` [`GithubReferenceReply`] without an item.
#[must_use]
pub fn github_reference_error_reply(
    node_id: impl Into<String>,
    request_id: u64,
    status: GithubReferenceStatus,
) -> GithubReferenceReply {
    GithubReferenceReply {
        node_id: node_id.into(),
        request_id,
        status: status as i32,
        found: None,
    }
}

/// Bounds the text of `item` and checks its repository. A state that this version does not know reads as unspecified,
/// so the item stays useful without it.
///
/// # Errors
/// Returns [`ProtocolValidationError`] if the repository is not a valid `owner/repo` pair.
pub fn sanitize_github_item(item: &mut GithubItem) -> VResult {
    validate_repo_name_with_owner(&item.repository, "github_item.repository")?;
    item.title = sanitize_label(&item.title, MAX_PULL_REQUEST_TITLE_CHARS);
    item.summary = sanitize_label(&item.summary, MAX_PULL_REQUEST_SUMMARY_CHARS);
    item.state = item.state() as i32;
    Ok(())
}

pub(crate) fn sanitize_github_reference_request(req: GithubReferenceRequest) -> VResult<GithubReferenceRequest> {
    validate_sync_id(&req.node_id, "github_reference_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("github_reference_request.request_id"),
    )?;
    validate_repo_name_with_owner(&req.repository, "github_reference_request.repository")?;
    let is_valid = match &req.target {
        Some(GithubReferenceTarget::Number(number)) => (1..=MAX_GITHUB_NUMBER).contains(number),
        Some(GithubReferenceTarget::Commit(commit)) => {
            (MIN_COMMIT_CHARS..=MAX_COMMIT_CHARS).contains(&commit.len())
                && commit.bytes().all(|byte| byte.is_ascii_hexdigit())
        }
        Some(GithubReferenceTarget::WorkflowRun(run)) => *run > 0,
        None => false,
    };
    ensure(is_valid, VErr::InvalidPayload("github_reference_request.target"))?;
    Ok(req)
}

pub(crate) fn sanitize_github_reference_reply(mut reply: GithubReferenceReply) -> VResult<GithubReferenceReply> {
    validate_sync_id(&reply.node_id, "github_reference_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("github_reference_reply.request_id"),
    )?;
    let status = reply.status();
    ensure(
        status != GithubReferenceStatus::Unspecified,
        VErr::InvalidPayload("github_reference_reply.status"),
    )?;
    ensure(
        reply.found.is_some() == (status == GithubReferenceStatus::Ok),
        VErr::InvalidPayload("github_reference_reply.found"),
    )?;
    match &mut reply.found {
        Some(GithubReferenceFound::PullRequest(row)) => sanitize_pull_request_row(row)?,
        Some(GithubReferenceFound::Item(item)) => sanitize_github_item(item)?,
        None => {}
    }
    Ok(reply)
}
