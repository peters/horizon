use std::path::Path;

use crate::sanitize::ensure;
use crate::{
    FolderListOutcome, FolderListReply, FolderListRequest, MAX_PATH_BYTES, ProtocolValidationError, validate_sync_id,
};

pub const MAX_FOLDER_LIST_ENTRIES: usize = 500;
pub const MAX_FOLDER_NAME_BYTES: usize = 255;
pub const MAX_FOLDER_LIST_RECENT: usize = 12;

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// # Errors
/// Returns [`ProtocolValidationError`] if `raw` is oversized, relative, or contains NUL or control characters.
pub fn validate_folder_list_request_path(raw: &str) -> Result<(), ProtocolValidationError> {
    if raw.is_empty() {
        return Ok(());
    }
    validate_folder_abs_path(raw, "folder_list_request.path")
}

/// # Errors
/// Returns [`ProtocolValidationError`] if `raw` is empty, oversized, relative, or contains control characters.
pub fn validate_folder_abs_path(raw: &str, field: &'static str) -> Result<(), ProtocolValidationError> {
    ensure(!raw.is_empty(), VErr::InvalidPayload(field))?;
    ensure(raw.len() <= MAX_PATH_BYTES, VErr::FieldTooLong(field, MAX_PATH_BYTES))?;
    ensure(Path::new(raw).is_absolute(), VErr::InvalidPayload(field))?;
    ensure(!raw.chars().any(char::is_control), VErr::InvalidPayload(field))?;
    Ok(())
}

/// # Errors
/// Returns [`ProtocolValidationError`] if `name` is empty, oversized, a dot traversal, or contains path separators or control characters.
pub fn validate_folder_entry_name(name: &str) -> Result<(), ProtocolValidationError> {
    ensure(
        !name.is_empty() && name != "." && name != "..",
        VErr::InvalidPayload("folder_entry.name"),
    )?;
    ensure(
        name.len() <= MAX_FOLDER_NAME_BYTES,
        VErr::FieldTooLong("folder_entry.name", MAX_FOLDER_NAME_BYTES),
    )?;
    ensure(
        !name.chars().any(|ch| ch == '/' || ch == '\\' || ch.is_control()),
        VErr::InvalidPayload("folder_entry.name"),
    )?;
    Ok(())
}

/// Build a non-`Ok` [`FolderListReply`] with empty path, parent, entries, and recent list.
#[must_use]
pub fn folder_list_error_reply(
    node_id: impl Into<String>,
    request_id: u64,
    outcome: FolderListOutcome,
    home: impl Into<String>,
) -> FolderListReply {
    FolderListReply {
        node_id: node_id.into(),
        request_id,
        outcome: outcome as i32,
        path: String::new(),
        parent: String::new(),
        entries: Vec::new(),
        truncated: false,
        recent: Vec::new(),
        home: home.into(),
    }
}

pub(crate) fn sanitize_folder_list_request(req: FolderListRequest) -> VResult<FolderListRequest> {
    validate_sync_id(&req.node_id, "folder_list_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("folder_list_request.request_id"),
    )?;
    validate_folder_list_request_path(&req.path)?;
    Ok(req)
}

pub(crate) fn sanitize_folder_list_reply(mut reply: FolderListReply) -> VResult<FolderListReply> {
    validate_sync_id(&reply.node_id, "folder_list_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("folder_list_reply.request_id"),
    )?;
    let outcome = FolderListOutcome::try_from(reply.outcome).unwrap_or(FolderListOutcome::Unspecified);
    reply.outcome = outcome as i32;
    if !reply.home.is_empty() {
        validate_folder_abs_path(&reply.home, "folder_list_reply.home")?;
    }
    if outcome == FolderListOutcome::Ok {
        validate_folder_abs_path(&reply.path, "folder_list_reply.path")?;
        if !reply.parent.is_empty() {
            validate_folder_abs_path(&reply.parent, "folder_list_reply.parent")?;
        }
        ensure(
            reply.entries.len() <= MAX_FOLDER_LIST_ENTRIES,
            VErr::CountExceeded(
                "folder_list_reply.entries",
                reply.entries.len(),
                MAX_FOLDER_LIST_ENTRIES,
            ),
        )?;
        for entry in &reply.entries {
            validate_folder_entry_name(&entry.name)?;
        }
        ensure(
            reply.recent.len() <= MAX_FOLDER_LIST_RECENT,
            VErr::CountExceeded("folder_list_reply.recent", reply.recent.len(), MAX_FOLDER_LIST_RECENT),
        )?;
        for recent in &reply.recent {
            validate_folder_abs_path(recent, "folder_list_reply.recent")?;
        }
    } else {
        ensure(reply.path.is_empty(), VErr::InvalidPayload("folder_list_reply.path"))?;
        ensure(
            reply.parent.is_empty(),
            VErr::InvalidPayload("folder_list_reply.parent"),
        )?;
        ensure(
            reply.entries.is_empty(),
            VErr::InvalidPayload("folder_list_reply.entries"),
        )?;
        ensure(!reply.truncated, VErr::InvalidPayload("folder_list_reply.truncated"))?;
        ensure(
            reply.recent.is_empty(),
            VErr::InvalidPayload("folder_list_reply.recent"),
        )?;
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CAPABILITY_FOLDER_LIST_V1, DeviceRole, EnvelopePayload, FolderEntry, Hello, PROTOCOL_VERSION, SyncEnvelope,
        Welcome, decode_and_sanitize_envelope, encode_envelope,
    };

    fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, crate::WireCodecError> {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
        let env = decode_and_sanitize_envelope(&bytes)?;
        Ok(env.payload.expect("payload"))
    }

    #[test]
    fn sync_folder_list_messages_and_capability_round_trip() {
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-away".into(),
            node_id: String::new(),
            display_name: "Away".into(),
            color_idx: 0,
            role: DeviceRole::Full as i32,
            capabilities: vec![CAPABILITY_FOLDER_LIST_V1.into()],
            known_store_id: String::new(),
            ..Default::default()
        };
        assert_eq!(
            roundtrip(EnvelopePayload::Hello(hello.clone())).expect("hello"),
            EnvelopePayload::Hello(hello)
        );

        let welcome = Welcome {
            protocol_version: PROTOCOL_VERSION,
            store_id: "store-1".into(),
            role: DeviceRole::Full as i32,
            capabilities: vec![CAPABILITY_FOLDER_LIST_V1.into()],
            server_time_ms: 100,
            acked_input_seq: 0,
        };
        assert_eq!(
            roundtrip(EnvelopePayload::Welcome(welcome.clone())).expect("welcome"),
            EnvelopePayload::Welcome(welcome)
        );

        let req_home = FolderListRequest {
            node_id: "home-1".into(),
            request_id: 1,
            path: String::new(),
            show_hidden: false,
        };
        assert_eq!(
            roundtrip(EnvelopePayload::FolderListRequest(req_home.clone())).expect("req_home"),
            EnvelopePayload::FolderListRequest(req_home)
        );

        let req_sub = FolderListRequest {
            node_id: "home-1".into(),
            request_id: 2,
            path: "/home/user/projects".into(),
            show_hidden: true,
        };
        assert_eq!(
            roundtrip(EnvelopePayload::FolderListRequest(req_sub.clone())).expect("req_sub"),
            EnvelopePayload::FolderListRequest(req_sub)
        );

        let reply_ok = FolderListReply {
            node_id: "home-1".into(),
            request_id: 2,
            outcome: FolderListOutcome::Ok as i32,
            path: "/home/user/projects".into(),
            parent: "/home/user".into(),
            entries: vec![
                FolderEntry {
                    name: "alpha".into(),
                    is_git_repo: true,
                },
                FolderEntry {
                    name: "beta".into(),
                    is_git_repo: false,
                },
            ],
            truncated: false,
            recent: vec!["/home/user/projects/alpha".into()],
            home: "/home/user".into(),
        };
        assert_eq!(
            roundtrip(EnvelopePayload::FolderListReply(reply_ok.clone())).expect("reply_ok"),
            EnvelopePayload::FolderListReply(reply_ok)
        );

        let reply_denied = folder_list_error_reply("home-1", 3, FolderListOutcome::Denied, "/home/user");
        assert_eq!(
            roundtrip(EnvelopePayload::FolderListReply(reply_denied.clone())).expect("reply_denied"),
            EnvelopePayload::FolderListReply(reply_denied)
        );

        let reply_role_denied = folder_list_error_reply("home-1", 4, FolderListOutcome::RoleDenied, "");
        assert_eq!(
            roundtrip(EnvelopePayload::FolderListReply(reply_role_denied.clone())).expect("reply_role_denied"),
            EnvelopePayload::FolderListReply(reply_role_denied)
        );
    }

    #[test]
    fn sync_folder_list_validation_rejects_malformed_requests() {
        let zero_req_id = FolderListRequest {
            node_id: "home-1".into(),
            request_id: 0,
            path: String::new(),
            show_hidden: false,
        };
        assert!(roundtrip(EnvelopePayload::FolderListRequest(zero_req_id)).is_err());

        let relative_path = FolderListRequest {
            node_id: "home-1".into(),
            request_id: 1,
            path: "projects/alpha".into(),
            show_hidden: false,
        };
        assert!(roundtrip(EnvelopePayload::FolderListRequest(relative_path)).is_err());

        let nul_path = FolderListRequest {
            node_id: "home-1".into(),
            request_id: 1,
            path: "/home/user\0evil".into(),
            show_hidden: false,
        };
        assert!(roundtrip(EnvelopePayload::FolderListRequest(nul_path)).is_err());

        let oversized_path = FolderListRequest {
            node_id: "home-1".into(),
            request_id: 1,
            path: format!("/{}", "a".repeat(MAX_PATH_BYTES)),
            show_hidden: false,
        };
        assert!(roundtrip(EnvelopePayload::FolderListRequest(oversized_path)).is_err());
    }

    #[test]
    fn sync_folder_list_validation_rejects_malformed_replies() {
        let ok_reply = |entries: Vec<FolderEntry>, recent: Vec<String>| FolderListReply {
            node_id: "home-1".into(),
            request_id: 1,
            outcome: FolderListOutcome::Ok as i32,
            path: "/home/user".into(),
            parent: String::new(),
            entries,
            truncated: false,
            recent,
            home: "/home/user".into(),
        };

        let too_many_entries = ok_reply(
            (0..=MAX_FOLDER_LIST_ENTRIES)
                .map(|i| FolderEntry {
                    name: format!("dir-{i}"),
                    is_git_repo: false,
                })
                .collect(),
            Vec::new(),
        );
        assert!(roundtrip(EnvelopePayload::FolderListReply(too_many_entries)).is_err());

        let long_name = ok_reply(
            vec![FolderEntry {
                name: "a".repeat(MAX_FOLDER_NAME_BYTES + 1),
                is_git_repo: false,
            }],
            Vec::new(),
        );
        assert!(roundtrip(EnvelopePayload::FolderListReply(long_name)).is_err());

        for bad_name in ["", ".", "..", "a/b", "a\\b", "bad\0name"] {
            let bad_entry = ok_reply(
                vec![FolderEntry {
                    name: bad_name.into(),
                    is_git_repo: false,
                }],
                Vec::new(),
            );
            assert!(
                roundtrip(EnvelopePayload::FolderListReply(bad_entry)).is_err(),
                "expected rejection for entry name {bad_name:?}"
            );
        }

        let too_many_recent = ok_reply(
            Vec::new(),
            (0..=MAX_FOLDER_LIST_RECENT)
                .map(|i| format!("/home/user/r-{i}"))
                .collect(),
        );
        assert!(roundtrip(EnvelopePayload::FolderListReply(too_many_recent)).is_err());

        let relative_recent = ok_reply(Vec::new(), vec!["relative/dir".into()]);
        assert!(roundtrip(EnvelopePayload::FolderListReply(relative_recent)).is_err());

        let error_with_entries = FolderListReply {
            node_id: "home-1".into(),
            request_id: 1,
            outcome: FolderListOutcome::Denied as i32,
            path: String::new(),
            parent: String::new(),
            entries: vec![FolderEntry {
                name: "leak".into(),
                is_git_repo: false,
            }],
            truncated: false,
            recent: Vec::new(),
            home: "/home/user".into(),
        };
        assert!(roundtrip(EnvelopePayload::FolderListReply(error_with_entries)).is_err());

        let unknown_outcome = FolderListReply {
            node_id: "home-1".into(),
            request_id: 1,
            outcome: 99,
            path: String::new(),
            parent: String::new(),
            entries: Vec::new(),
            truncated: false,
            recent: Vec::new(),
            home: String::new(),
        };
        let decoded = roundtrip(EnvelopePayload::FolderListReply(unknown_outcome)).expect("unknown outcome");
        let EnvelopePayload::FolderListReply(reply) = decoded else {
            panic!("expected FolderListReply");
        };
        assert_eq!(reply.outcome, FolderListOutcome::Unspecified as i32);
    }
}
