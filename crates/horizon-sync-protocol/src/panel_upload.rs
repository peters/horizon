use crate::{
    MAX_PANEL_FILE_BYTES, MAX_PANEL_FILE_CHUNK_BYTES, MAX_PANEL_FILE_CHUNKS, PanelFileChunk, PanelFileDiscard,
    PanelFileDiscardOutcome, PanelFileDiscardReply, PanelFileOutcome, PanelFileUploadReply, ProtocolValidationError,
    detect_allowed_panel_file_media_type, validate_panel_file_path, validate_sync_id,
};

/// Maximum number of unacknowledged upload chunks a device with `panel-file-upload-window-v1` may have in flight.
pub const PANEL_FILE_UPLOAD_WINDOW: usize = 8;

/// The hub and the home use the same sequence and length checks on an upload.
#[derive(Debug, Default)]
pub struct PanelUploadProgress {
    pub next_seq: u32,
    pub received: u64,
    pub total: u64,
    media: String,
}

impl PanelUploadProgress {
    /// Account for one chunk from this upload.
    ///
    /// # Errors
    ///
    /// Returns a refusal when the type, size or sequence is invalid.
    pub fn accept(&mut self, chunk: &PanelFileChunk) -> Result<(), PanelFileOutcome> {
        let end = self.received.saturating_add(chunk.data.len() as u64);
        if chunk.seq != self.next_seq
            || chunk.seq >= MAX_PANEL_FILE_CHUNKS
            || chunk.data.is_empty()
            || chunk.data.len() > MAX_PANEL_FILE_CHUNK_BYTES
            || chunk.total_size > MAX_PANEL_FILE_BYTES
            || end > chunk.total_size
            || chunk.last != (end == chunk.total_size)
            || chunk.outcome != PanelFileOutcome::Ok as i32
            || !chunk.detail.is_empty()
        {
            return Err(PanelFileOutcome::Refused);
        }
        if chunk.seq == 0 {
            if detect_allowed_panel_file_media_type(&chunk.data) != Some(chunk.media_type.as_str()) {
                return Err(PanelFileOutcome::Refused);
            }
            self.media.clone_from(&chunk.media_type);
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
}
