//! Worker-side validation, opening, and first-chunk reading for `conversation-files-v1`.

use std::fs::File;
use std::io::{ErrorKind, Read as _};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use horizon_conversation::AssetRef;
use horizon_sync_protocol::{
    ConversationFileChunk, ConversationFileOutcome, MAX_CONVERSATION_FILE_BYTES, conversation_file_error_chunk,
    conversation_file_too_large_chunk,
};

use super::part_size::PartSize;
use super::{ConversationFilePolicy, OpenConversationFile, ReadyConversationFileOpen};
use crate::conversation_assets::{AssetResolveError, ConversationAssetRoots, OpenedAsset, open_resolved_asset};
use crate::sync::panel_file_refuse::refused_below_home;

/// Inputs sent from the publisher thread to the open worker thread.
pub(super) struct OpenFileParams {
    pub(super) node_id: String,
    pub(super) panel_id: String,
    pub(super) request_id: u64,
    pub(super) subscriber_id: u64,
    pub(super) stream_epoch: u64,
    pub(super) asset: AssetRef,
    pub(super) roots: ConversationAssetRoots,
    pub(super) max_bytes: u64,
    pub(super) cancelled: Arc<AtomicBool>,
}

/// Compare the file owner uid against the expected home process uid.
#[must_use]
pub(crate) const fn uid_matches(file_uid: u32, expected_uid: u32) -> bool {
    file_uid == expected_uid
}

/// Check whether a canonical path lies below a refused folder of `home_dir`.
pub(crate) fn refused_canonical_path_group(canonical_path: &Path, home_dir: Option<&Path>) -> Option<&'static str> {
    let home = home_dir?;
    let canon_home = std::fs::canonicalize(home).ok()?;
    let rel = canonical_path.strip_prefix(&canon_home).ok()?;
    refused_below_home(rel)
}

fn refuse_open(params: &OpenFileParams, reason: &'static str) -> ReadyConversationFileOpen {
    error_open(params, ConversationFileOutcome::Refused, reason)
}

fn error_open(
    params: &OpenFileParams,
    outcome: ConversationFileOutcome,
    reason: &'static str,
) -> ReadyConversationFileOpen {
    tracing::debug!(
        panel_id = %params.panel_id,
        request_id = params.request_id,
        subscriber_id = params.subscriber_id,
        ?outcome,
        reason,
        "ended conversation sent-file transfer before the first chunk"
    );
    ReadyConversationFileOpen {
        subscriber_id: params.subscriber_id,
        request_id: params.request_id,
        chunk: conversation_file_error_chunk(
            params.node_id.clone(),
            params.panel_id.clone(),
            params.request_id,
            params.subscriber_id,
            outcome,
        ),
        open: None,
    }
}

fn too_large_open(params: &OpenFileParams, actual_size: u64, reason: &'static str) -> ReadyConversationFileOpen {
    tracing::debug!(
        panel_id = %params.panel_id,
        request_id = params.request_id,
        subscriber_id = params.subscriber_id,
        total_size = actual_size,
        reason,
        "refused conversation sent-file transfer"
    );
    ReadyConversationFileOpen {
        subscriber_id: params.subscriber_id,
        request_id: params.request_id,
        chunk: conversation_file_too_large_chunk(
            params.node_id.clone(),
            params.panel_id.clone(),
            params.request_id,
            params.subscriber_id,
            actual_size,
        ),
        open: None,
    }
}

enum OpenReject {
    Refused(&'static str),
    TooLarge(u64),
}

fn validate_opened_file(
    opened: &OpenedAsset,
    params: &OpenFileParams,
    policy: &ConversationFilePolicy,
) -> Result<u64, OpenReject> {
    // The private folders of the panel are below `.cache/horizon`. The resolver
    // opened them itself: the uploads by folder identity, and the copies of
    // sent pictures by the panel ID.
    if !opened.own_private_file
        && let Some(group) = refused_canonical_path_group(&opened.resolved.canonical_path, policy.home_dir.as_deref())
    {
        return Err(OpenReject::Refused(group));
    }

    let Ok(meta) = opened.file.metadata() else {
        return Err(OpenReject::Refused("stat_failed"));
    };
    if !meta.file_type().is_file() {
        return Err(OpenReject::Refused("not_regular_file"));
    }
    #[cfg(unix)]
    if !uid_matches(meta.uid(), policy.expected_uid) {
        return Err(OpenReject::Refused("not_owned_by_user"));
    }

    let total_size = meta.len();
    let effective_max = params.max_bytes.min(MAX_CONVERSATION_FILE_BYTES);
    if total_size > effective_max {
        return Err(OpenReject::TooLarge(total_size));
    }
    Ok(total_size)
}

/// Resolve, validate, open, and read the first chunk (`seq = 0`) of an agent-sent file.
///
/// Runs on a worker thread off `horizon-sync-pub`. Never logs paths or file names at `info` level or above.
pub(super) fn open_and_read_first_chunk(
    params: &OpenFileParams,
    policy: &ConversationFilePolicy,
    now: Instant,
) -> Option<ReadyConversationFileOpen> {
    if params.cancelled.load(Ordering::Acquire) {
        return None;
    }

    // Disable the image-sized resolver cap so refuse-list and owner checks run before
    // any size response and the size check always uses the opened handle's fstat metadata.
    let mut roots = params.roots.clone();
    roots.max_bytes = u64::MAX;

    let mut opened = match open_resolved_asset(&params.asset, &roots) {
        Ok(opened) => opened,
        Err(AssetResolveError::TooLarge { bytes, .. }) => {
            return Some(too_large_open(params, bytes, "resolver_too_large"));
        }
        // The picture transfer gives the same answer for a path with no file.
        Err(AssetResolveError::Missing) => {
            return Some(error_open(params, ConversationFileOutcome::NotFound, "missing"));
        }
        Err(_) => return Some(refuse_open(params, "resolve_failed")),
    };

    if params.cancelled.load(Ordering::Acquire) {
        return None;
    }

    let total_size = match validate_opened_file(&opened, params, policy) {
        Ok(size) => size,
        Err(OpenReject::Refused(reason)) => return Some(refuse_open(params, reason)),
        Err(OpenReject::TooLarge(size)) => return Some(too_large_open(params, size, "too_large")),
    };

    let part_size = PartSize::new(policy.chunk_bytes, total_size);
    let first_target = part_size.next_len(total_size, 0);
    let Ok(first_data) = read_exact_bounded(&mut opened.file, first_target) else {
        return Some(refuse_open(params, "read_failed"));
    };

    let last = (first_data.len() as u64) >= total_size;
    let size_unchanged = opened
        .file
        .metadata()
        .is_ok_and(|after| after.file_type().is_file() && after.len() == total_size);
    if !size_unchanged {
        return Some(refuse_open(params, "size_changed"));
    }

    if params.cancelled.load(Ordering::Acquire) {
        return None;
    }

    let chunk = ConversationFileChunk {
        node_id: params.node_id.clone(),
        panel_id: params.panel_id.clone(),
        request_id: params.request_id,
        subscriber_id: params.subscriber_id,
        seq: 0,
        data: first_data,
        last,
        total_size,
        outcome: ConversationFileOutcome::Ok as i32,
    };

    let open = (!last).then(|| OpenConversationFile {
        file: opened.file,
        node_id: params.node_id.clone(),
        panel_id: params.panel_id.clone(),
        request_id: params.request_id,
        subscriber_id: params.subscriber_id,
        stream_epoch: params.stream_epoch,
        total_size,
        bytes_sent: chunk.data.len() as u64,
        next_seq: 1,
        part_size,
        started_at: now,
        last_activity: now,
    });

    Some(ReadyConversationFileOpen {
        subscriber_id: params.subscriber_id,
        request_id: params.request_id,
        chunk,
        open,
    })
}

pub(super) fn read_exact_bounded(file: &mut File, target: usize) -> std::io::Result<Vec<u8>> {
    let mut buf = vec![0u8; target];
    let mut filled = 0usize;
    while filled < target {
        match file.read(&mut buf[filled..]) {
            Ok(0) => {
                return Err(std::io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "file truncated while reading",
                ));
            }
            Ok(n) => filled += n,
            Err(err) if err.kind() == ErrorKind::Interrupted => {}
            Err(err) => return Err(err),
        }
    }
    Ok(buf)
}
