use crate::{
    MAX_PANEL_FILE_BYTES, MAX_PANEL_FILE_CHUNK_BYTES, MAX_PANEL_FILE_CHUNKS, PANEL_FILE_MEDIA_GIF,
    PANEL_FILE_MEDIA_JPEG, PANEL_FILE_MEDIA_OCTET_STREAM, PANEL_FILE_MEDIA_PDF, PANEL_FILE_MEDIA_PNG,
    PANEL_FILE_MEDIA_WEBP, PanelFileChunk, PanelFileDiscard, PanelFileDiscardOutcome, PanelFileDiscardReply,
    PanelFileOutcome, PanelFileUploadReply, ProtocolValidationError, detect_allowed_panel_file_media_type,
    validate_panel_file_path, validate_sync_id,
};

/// Maximum size of one panel file upload when the home declares `panel-file-upload-any-v1`.
pub const MAX_PANEL_UPLOAD_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// Maximum number of chunks in one [`MAX_PANEL_UPLOAD_BYTES`] upload (`2 GiB / 256 KiB = 8192`).
pub const MAX_PANEL_UPLOAD_CHUNKS: u32 = 8_192;
/// Maximum UTF-8 byte length of the untrusted original file name carried on an upload chunk.
pub const MAX_PANEL_UPLOAD_FILE_NAME_BYTES: usize = 255;

const _: () = assert!(MAX_PANEL_UPLOAD_BYTES == (MAX_PANEL_UPLOAD_CHUNKS as u64) * (MAX_PANEL_FILE_CHUNK_BYTES as u64));

/// Maximum number of unacknowledged upload chunks a device with `panel-file-upload-window-v1` may have in flight.
pub const PANEL_FILE_UPLOAD_WINDOW: usize = 8;

/// Returns `true` for the legacy image/PDF MIME types accepted on panel uploads
/// without `panel-file-upload-any-v1` (and preserved for bidirectional wire
/// compatibility under `panel-file-upload-any-v1`).
#[must_use]
pub fn is_legacy_panel_upload_media_type(media_type: &str) -> bool {
    matches!(
        media_type,
        PANEL_FILE_MEDIA_PNG
            | PANEL_FILE_MEDIA_JPEG
            | PANEL_FILE_MEDIA_GIF
            | PANEL_FILE_MEDIA_WEBP
            | PANEL_FILE_MEDIA_PDF
    )
}

/// Inspect leading file bytes for the legacy image/PDF upload allowlist.
#[must_use]
pub fn detect_legacy_panel_upload_media_type(header: &[u8]) -> Option<&'static str> {
    detect_allowed_panel_file_media_type(header).filter(|media_type| is_legacy_panel_upload_media_type(media_type))
}

/// Inspect leading file bytes for a panel upload: returns the canonical image/PDF MIME type when the
/// signature matches, or [`PANEL_FILE_MEDIA_OCTET_STREAM`] otherwise.
#[must_use]
pub fn detect_panel_upload_media_type(header: &[u8]) -> &'static str {
    detect_legacy_panel_upload_media_type(header).unwrap_or(PANEL_FILE_MEDIA_OCTET_STREAM)
}

/// Returns `true` for every MIME type accepted on a panel upload with `panel-file-upload-any-v1`.
#[must_use]
pub fn is_allowed_panel_upload_media_type(media_type: &str) -> bool {
    is_legacy_panel_upload_media_type(media_type) || media_type == PANEL_FILE_MEDIA_OCTET_STREAM
}

/// The hub and the home use the same sequence and length checks on an upload.
#[derive(Debug, Default)]
pub struct PanelUploadProgress {
    pub next_seq: u32,
    pub received: u64,
    pub total: u64,
    allow_any: bool,
    media: String,
    file_name: String,
}

impl PanelUploadProgress {
    #[must_use]
    pub fn new(allow_any: bool) -> Self {
        Self {
            allow_any,
            ..Self::default()
        }
    }

    #[must_use]
    pub fn file_name(&self) -> &str {
        &self.file_name
    }

    /// Account for one chunk from this upload.
    ///
    /// # Errors
    ///
    /// Returns a refusal when the type, size or sequence is invalid.
    pub fn accept(&mut self, chunk: &PanelFileChunk) -> Result<(), PanelFileOutcome> {
        let max_bytes = if self.allow_any {
            MAX_PANEL_UPLOAD_BYTES
        } else {
            MAX_PANEL_FILE_BYTES
        };
        let max_chunks = if self.allow_any {
            MAX_PANEL_UPLOAD_CHUNKS
        } else {
            MAX_PANEL_FILE_CHUNKS
        };
        let end = self.received.saturating_add(chunk.data.len() as u64);
        if chunk.seq != self.next_seq
            || chunk.seq >= max_chunks
            || chunk.data.is_empty()
            || chunk.data.len() > MAX_PANEL_FILE_CHUNK_BYTES
            || chunk.total_size > max_bytes
            || end > chunk.total_size
            || chunk.last != (end == chunk.total_size)
            || chunk.outcome != PanelFileOutcome::Ok as i32
            || !chunk.detail.is_empty()
        {
            return Err(PanelFileOutcome::Refused);
        }
        if chunk.seq == 0 {
            let media_ok = if self.allow_any {
                detect_panel_upload_media_type(&chunk.data) == chunk.media_type.as_str()
            } else {
                detect_legacy_panel_upload_media_type(&chunk.data) == Some(chunk.media_type.as_str())
            };
            if !media_ok {
                return Err(PanelFileOutcome::Refused);
            }
            self.media.clone_from(&chunk.media_type);
            self.file_name.clone_from(&chunk.file_name);
            self.total = chunk.total_size;
        } else if self.total != chunk.total_size || self.media != chunk.media_type {
            return Err(PanelFileOutcome::Refused);
        }
        self.next_seq += 1;
        self.received = end;
        Ok(())
    }
}

pub(crate) fn sanitize_upload(chunk: PanelFileChunk) -> Result<PanelFileChunk, ProtocolValidationError> {
    validate_sync_id(&chunk.node_id, "upload.node")?;
    validate_sync_id(&chunk.panel_id, "upload.panel")?;
    if chunk.request_id == 0
        || chunk.data.len() > MAX_PANEL_FILE_CHUNK_BYTES
        || chunk.media_type.len() > 64
        || !chunk.detail.is_empty()
        || chunk.file_name.len() > MAX_PANEL_UPLOAD_FILE_NAME_BYTES
        || chunk.file_name.chars().any(char::is_control)
    {
        return Err(ProtocolValidationError::InvalidPayload("upload.chunk"));
    }
    Ok(chunk)
}

pub(crate) fn sanitize_reply(reply: PanelFileUploadReply) -> Result<PanelFileUploadReply, ProtocolValidationError> {
    validate_sync_id(&reply.node_id, "upload.node")?;
    validate_sync_id(&reply.panel_id, "upload.panel")?;
    let outcome = PanelFileOutcome::try_from(reply.outcome).unwrap_or(PanelFileOutcome::Unspecified);
    if reply.request_id == 0 || outcome == PanelFileOutcome::Unspecified {
        return Err(ProtocolValidationError::InvalidPayload("upload.reply"));
    }
    if !reply.saved_path.is_empty() {
        validate_panel_file_path(&reply.saved_path)?;
        if outcome != PanelFileOutcome::Ok || !reply.saved_path.starts_with('/') {
            return Err(ProtocolValidationError::InvalidPayload("upload.saved_path"));
        }
    }
    Ok(reply)
}

#[must_use]
pub fn upload_reply(chunk: &PanelFileChunk, outcome: PanelFileOutcome, saved_path: String) -> PanelFileUploadReply {
    PanelFileUploadReply {
        node_id: chunk.node_id.clone(),
        panel_id: chunk.panel_id.clone(),
        request_id: chunk.request_id,
        seq: chunk.seq,
        outcome: outcome as i32,
        saved_path,
    }
}

pub(crate) fn sanitize_discard(req: PanelFileDiscard) -> Result<PanelFileDiscard, ProtocolValidationError> {
    validate_sync_id(&req.node_id, "discard.node")?;
    validate_sync_id(&req.panel_id, "discard.panel")?;
    if req.request_id == 0 {
        return Err(ProtocolValidationError::InvalidPayload("discard.request_id"));
    }
    let has_path = !req.saved_path.is_empty();
    let has_upload = req.upload_request_id != 0;
    if has_path == has_upload {
        return Err(ProtocolValidationError::InvalidPayload("discard.target"));
    }
    if has_path {
        validate_panel_file_path(&req.saved_path)?;
    }
    Ok(req)
}

pub(crate) fn sanitize_discard_reply(
    reply: PanelFileDiscardReply,
) -> Result<PanelFileDiscardReply, ProtocolValidationError> {
    validate_sync_id(&reply.node_id, "discard.node")?;
    validate_sync_id(&reply.panel_id, "discard.panel")?;
    let outcome = PanelFileDiscardOutcome::try_from(reply.outcome).unwrap_or(PanelFileDiscardOutcome::Unspecified);
    if reply.request_id == 0 || outcome == PanelFileDiscardOutcome::Unspecified {
        return Err(ProtocolValidationError::InvalidPayload("discard.reply"));
    }
    Ok(reply)
}

#[must_use]
pub fn discard_reply(req: &PanelFileDiscard, outcome: PanelFileDiscardOutcome) -> PanelFileDiscardReply {
    PanelFileDiscardReply {
        node_id: req.node_id.clone(),
        panel_id: req.panel_id.clone(),
        request_id: req.request_id,
        outcome: outcome as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_upload_wire_bytes_keep_the_v2_field_numbers() {
        use crate::{EnvelopePayload, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope};
        let chunk = PanelFileChunk {
            node_id: "n".into(),
            panel_id: "p".into(),
            request_id: 7,
            data: b"%PDF-".to_vec(),
            last: true,
            total_size: 5,
            media_type: "application/pdf".into(),
            outcome: PanelFileOutcome::Ok as i32,
            ..Default::default()
        };
        let envelope = SyncEnvelope {
            payload: Some(EnvelopePayload::PanelFileUpload(chunk)),
        };
        let wire = [
            b"\xda\x02\x26\x0a\x01n\x12\x01p\x18\x07\x2a\x05%PDF-\x30\x01\x38\x05\x42\x0f".as_slice(),
            b"application/pdf\x48\x01",
        ]
        .concat();
        assert_eq!(encode_envelope(&envelope).expect("encode"), wire);
        assert_eq!(decode_and_sanitize_envelope(&wire).expect("decode"), envelope);
    }

    #[test]
    fn sync_upload_checks_each_sequence_and_size_before_accepting_bytes() {
        let mut chunk = PanelFileChunk {
            request_id: 1,
            data: b"%PDF-1".to_vec(),
            total_size: 9,
            media_type: "application/pdf".into(),
            outcome: PanelFileOutcome::Ok as i32,
            ..Default::default()
        };
        let mut progress = PanelUploadProgress::default();
        assert!(progress.accept(&chunk).is_ok());
        assert_eq!(progress.accept(&chunk), Err(PanelFileOutcome::Refused));
        chunk.seq = 1;
        chunk.data = vec![1, 2, 3];
        assert_eq!(progress.accept(&chunk), Err(PanelFileOutcome::Refused));
        chunk.last = true;
        chunk.total_size = MAX_PANEL_FILE_BYTES + 1;
        assert_eq!(progress.accept(&chunk), Err(PanelFileOutcome::Refused));
        chunk.total_size = 9;
        assert!(progress.accept(&chunk).is_ok());
        assert_eq!(progress.received, 9);
    }

    #[test]
    fn sync_discard_wire_roundtrip_and_validation() {
        use crate::{EnvelopePayload, SyncEnvelope, decode_and_sanitize_envelope, encode_envelope};

        let by_path = PanelFileDiscard {
            node_id: "n".into(),
            panel_id: "p".into(),
            request_id: 3,
            saved_path: "/home/u/.horizon-panel-files/p/a.png".into(),
            upload_request_id: 0,
        };
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::PanelFileDiscard(by_path.clone())),
        };
        let wire = encode_envelope(&env).expect("encode discard");
        // Field 46, wire type 2 => (46 << 3) | 2 = 370 => varint [0xf2, 0x02].
        assert_eq!(&wire[..2], &[0xf2, 0x02]);
        assert_eq!(decode_and_sanitize_envelope(&wire).expect("decode"), env);

        let by_upload = PanelFileDiscard {
            node_id: "n".into(),
            panel_id: "p".into(),
            request_id: 4,
            saved_path: String::new(),
            upload_request_id: 9,
        };
        let env_u = SyncEnvelope {
            payload: Some(EnvelopePayload::PanelFileDiscard(by_upload)),
        };
        let wire_u = encode_envelope(&env_u).expect("encode cancel");
        assert_eq!(decode_and_sanitize_envelope(&wire_u).expect("decode cancel"), env_u);

        let reply = discard_reply(&by_path, PanelFileDiscardOutcome::Deleted);
        let env_r = SyncEnvelope {
            payload: Some(EnvelopePayload::PanelFileDiscardReply(reply)),
        };
        let wire_r = encode_envelope(&env_r).expect("encode reply");
        // Field 47, wire type 2 => (47 << 3) | 2 = 378 => varint [0xfa, 0x02].
        assert_eq!(&wire_r[..2], &[0xfa, 0x02]);
        assert_eq!(decode_and_sanitize_envelope(&wire_r).expect("decode reply"), env_r);

        // Both targets set or neither set must fail validation.
        let both = PanelFileDiscard {
            upload_request_id: 9,
            ..by_path.clone()
        };
        assert!(sanitize_discard(both).is_err());
        let neither = PanelFileDiscard {
            saved_path: String::new(),
            upload_request_id: 0,
            ..by_path.clone()
        };
        assert!(sanitize_discard(neither).is_err());
        let zero_req = PanelFileDiscard {
            request_id: 0,
            ..by_path
        };
        assert!(sanitize_discard(zero_req).is_err());
        let bad_reply = PanelFileDiscardReply {
            node_id: "n".into(),
            panel_id: "p".into(),
            request_id: 1,
            outcome: PanelFileDiscardOutcome::Unspecified as i32,
        };
        assert!(sanitize_discard_reply(bad_reply).is_err());
    }

    #[test]
    fn sync_upload_any_capability_media_type_and_2gib_bounds() {
        use crate::{
            CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1, EnvelopePayload, PANEL_FILE_MEDIA_PDF, PANEL_FILE_MEDIA_PNG,
            SyncEnvelope, decode_and_sanitize_envelope, encode_envelope, is_allowed_panel_file_media_type,
        };

        assert_eq!(CAPABILITY_PANEL_FILE_UPLOAD_ANY_V1, "panel-file-upload-any-v1");
        assert_eq!(MAX_PANEL_UPLOAD_BYTES, 2 * 1024 * 1024 * 1024);
        assert_eq!(MAX_PANEL_UPLOAD_CHUNKS, 8_192);

        // Upload media detection: image/PDF keeps its signature type; any other bytes become octet-stream.
        assert_eq!(
            detect_panel_upload_media_type(b"\x89PNG\r\n\x1a\nrest"),
            PANEL_FILE_MEDIA_PNG
        );
        assert_eq!(detect_panel_upload_media_type(b"%PDF-1.7"), PANEL_FILE_MEDIA_PDF);
        assert_eq!(
            detect_panel_upload_media_type(b"\x00\x00\x00\x18ftypmp42"),
            PANEL_FILE_MEDIA_OCTET_STREAM
        );
        assert_eq!(
            detect_panel_upload_media_type(b"PK\x03\x04zipdata"),
            PANEL_FILE_MEDIA_OCTET_STREAM
        );
        assert!(is_allowed_panel_upload_media_type(PANEL_FILE_MEDIA_OCTET_STREAM));
        assert!(is_allowed_panel_upload_media_type(PANEL_FILE_MEDIA_PNG));
        assert!(!is_allowed_panel_upload_media_type("video/mp4"));

        // Fetch path still rejects octet-stream and >20 MiB.
        assert!(!is_allowed_panel_file_media_type(PANEL_FILE_MEDIA_OCTET_STREAM));
        let fetch_octet = PanelFileChunk {
            node_id: "n".into(),
            panel_id: "p".into(),
            request_id: 1,
            seq: 0,
            data: b"PK\x03\x04zipdata".to_vec(),
            last: true,
            total_size: 11,
            media_type: PANEL_FILE_MEDIA_OCTET_STREAM.into(),
            outcome: PanelFileOutcome::Ok as i32,
            ..Default::default()
        };
        assert!(
            decode_and_sanitize_envelope(
                &encode_envelope(&SyncEnvelope {
                    payload: Some(EnvelopePayload::PanelFileChunk(fetch_octet)),
                })
                .expect("encode")
            )
            .is_err()
        );

        // Upload progress with allow_any = true accepts octet-stream and 2 GiB / 8192 chunks.
        let mut any_progress = PanelUploadProgress::new(true);
        let first = PanelFileChunk {
            node_id: "n".into(),
            panel_id: "p".into(),
            request_id: 1,
            seq: 0,
            data: vec![0x50, 0x4B, 0x03, 0x04],
            last: false,
            total_size: MAX_PANEL_UPLOAD_BYTES,
            media_type: PANEL_FILE_MEDIA_OCTET_STREAM.into(),
            outcome: PanelFileOutcome::Ok as i32,
            file_name: "report.ZIP".into(),
            ..Default::default()
        };
        assert!(any_progress.accept(&first).is_ok());
        assert_eq!(any_progress.file_name(), "report.ZIP");

        // Rejects total_size > 2 GiB and seq >= MAX_PANEL_UPLOAD_CHUNKS.
        let mut too_big = PanelUploadProgress::new(true);
        let over = PanelFileChunk {
            total_size: MAX_PANEL_UPLOAD_BYTES + 1,
            ..first.clone()
        };
        assert_eq!(too_big.accept(&over), Err(PanelFileOutcome::Refused));

        let mut at_last_chunk = PanelUploadProgress::new(true);
        at_last_chunk.next_seq = MAX_PANEL_UPLOAD_CHUNKS;
        at_last_chunk.total = MAX_PANEL_UPLOAD_BYTES;
        at_last_chunk.received = MAX_PANEL_UPLOAD_BYTES - 1;
        at_last_chunk.media = PANEL_FILE_MEDIA_OCTET_STREAM.into();
        let over_seq = PanelFileChunk {
            seq: MAX_PANEL_UPLOAD_CHUNKS,
            data: vec![1],
            last: true,
            ..first.clone()
        };
        assert_eq!(at_last_chunk.accept(&over_seq), Err(PanelFileOutcome::Refused));

        // Legacy upload progress (allow_any = false) still rejects octet-stream and >20 MiB.
        let mut legacy = PanelUploadProgress::new(false);
        assert_eq!(legacy.accept(&first), Err(PanelFileOutcome::Refused));

        // Additive file_name field roundtrips and rejects control characters or >255 bytes.
        let env = SyncEnvelope {
            payload: Some(EnvelopePayload::PanelFileUpload(first.clone())),
        };
        let wire = encode_envelope(&env).expect("encode upload");
        assert_eq!(decode_and_sanitize_envelope(&wire).expect("decode upload"), env);

        let bad_ctrl = PanelFileChunk {
            file_name: "bad\nname.zip".into(),
            ..first.clone()
        };
        assert!(sanitize_upload(bad_ctrl).is_err());
        let bad_long = PanelFileChunk {
            file_name: "a".repeat(MAX_PANEL_UPLOAD_FILE_NAME_BYTES + 1),
            ..first
        };
        assert!(sanitize_upload(bad_long).is_err());
    }
}
