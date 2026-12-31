use crate::sanitize::ensure;
use crate::{
    CAPABILITY_PANEL_FILE_FETCH_TEXT_V1, CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1, MAX_LABEL_CHARS, MAX_PATH_BYTES,
    PanelFileChunk, PanelFileChunkAck, PanelFileOutcome, PanelFileRequest, ProtocolValidationError, sanitize_label,
    validate_sync_id,
};

pub const MAX_PANEL_FILE_BYTES: u64 = 20 * 1024 * 1024;
pub const MAX_PANEL_FILE_CHUNK_BYTES: usize = 256 * 1024;
pub const MAX_PANEL_FILE_PATH_BYTES: usize = MAX_PATH_BYTES;
pub const MAX_PANEL_FILE_CHUNKS: u32 = 1_024;

pub const PANEL_FILE_MEDIA_PNG: &str = "image/png";
pub const PANEL_FILE_MEDIA_JPEG: &str = "image/jpeg";
pub const PANEL_FILE_MEDIA_GIF: &str = "image/gif";
pub const PANEL_FILE_MEDIA_WEBP: &str = "image/webp";
pub const PANEL_FILE_MEDIA_PDF: &str = "application/pdf";
pub const PANEL_FILE_MEDIA_MP4: &str = "video/mp4";
pub const PANEL_FILE_MEDIA_QUICKTIME: &str = "video/quicktime";
/// All UTF-8 text files, also source code, HTML and SVG: a receiver shows the text and never runs or draws it.
pub const PANEL_FILE_MEDIA_TEXT: &str = "text/plain";
pub const PANEL_FILE_MEDIA_OCTET_STREAM: &str = "application/octet-stream";

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Inspect leading file bytes and return the canonical MIME type for allowed image or PDF formats.
/// File names and extensions are never consulted.
#[must_use]
pub fn detect_allowed_panel_file_media_type(header: &[u8]) -> Option<&'static str> {
    if header.len() >= 8 && &header[0..8] == b"\x89PNG\r\n\x1a\n" {
        return Some(PANEL_FILE_MEDIA_PNG);
    }
    if header.len() >= 3 && header[0] == 0xFF && header[1] == 0xD8 && header[2] == 0xFF {
        return Some(PANEL_FILE_MEDIA_JPEG);
    }
    if header.len() >= 6 && (&header[0..6] == b"GIF87a" || &header[0..6] == b"GIF89a") {
        return Some(PANEL_FILE_MEDIA_GIF);
    }
    if header.len() >= 12 && &header[0..4] == b"RIFF" && &header[8..12] == b"WEBP" {
        return Some(PANEL_FILE_MEDIA_WEBP);
    }
    if header.len() >= 5 && &header[0..5] == b"%PDF-" {
        return Some(PANEL_FILE_MEDIA_PDF);
    }
    None
}

/// Inspect leading file bytes for allowed MP4 or `QuickTime` video formats
/// (strict ISO BMFF `ftyp` box with size >= 12 and an explicit video major brand).
#[must_use]
pub fn detect_allowed_panel_file_video_media_type(header: &[u8]) -> Option<&'static str> {
    if header.len() >= 12 && &header[4..8] == b"ftyp" {
        let box_size = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        if box_size >= 12 {
            return match &header[8..12] {
                b"qt  " => Some(PANEL_FILE_MEDIA_QUICKTIME),
                b"isom" | b"iso2" | b"iso3" | b"iso4" | b"iso5" | b"iso6" | b"mp41" | b"mp42" | b"avc1" | b"M4V "
                | b"M4VH" | b"M4VP" | b"dash" | b"MSNV" | b"mp71" => Some(PANEL_FILE_MEDIA_MP4),
                _ => None,
            };
        }
    }
    None
}

/// The file types beyond pictures and PDF that both peers and the hub negotiated for a panel file fetch.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PanelFileFetchTypes {
    /// MP4 and `QuickTime` video (`panel-file-fetch-video-v1`).
    pub video: bool,
    /// UTF-8 text of any kind (`panel-file-fetch-text-v1`).
    pub text: bool,
}

impl PanelFileFetchTypes {
    pub const ALL: Self = Self {
        video: true,
        text: true,
    };

    /// Read the negotiated types from the capabilities of one side.
    #[must_use]
    pub fn from_capabilities(has: impl Fn(&str) -> bool) -> Self {
        Self {
            video: has(CAPABILITY_PANEL_FILE_FETCH_VIDEO_V1),
            text: has(CAPABILITY_PANEL_FILE_FETCH_TEXT_V1),
        }
    }

    /// The types that both sides negotiated.
    #[must_use]
    pub const fn and(self, other: Self) -> Self {
        Self {
            video: self.video && other.video,
            text: self.text && other.text,
        }
    }

    #[must_use]
    pub fn permits(self, media_type: &str) -> bool {
        is_allowed_panel_file_media_type(media_type)
            || (self.video && is_allowed_panel_file_video_media_type(media_type))
            || (self.text && media_type == PANEL_FILE_MEDIA_TEXT)
    }

    /// Inspect the first bytes of a file. The file name is never consulted. Text comes last, so a known
    /// binary format keeps its own type.
    #[must_use]
    pub fn detect(self, first_bytes: &[u8]) -> Option<&'static str> {
        detect_allowed_panel_file_media_type(first_bytes)
            .or_else(|| {
                self.video
                    .then(|| detect_allowed_panel_file_video_media_type(first_bytes))
                    .flatten()
            })
            .or_else(|| (self.text && is_panel_file_text(first_bytes)).then_some(PANEL_FILE_MEDIA_TEXT))
    }
}

/// Whether the first bytes of a file are UTF-8 text without a NUL.
/// A character that the end of the part cuts is permitted.
#[must_use]
pub fn is_panel_file_text(first_bytes: &[u8]) -> bool {
    !first_bytes.is_empty()
        && !first_bytes.contains(&0)
        && std::str::from_utf8(first_bytes)
            .map_or_else(|err| err.error_len().is_none() && err.valid_up_to() > 0, |_| true)
}

#[must_use]
pub fn is_allowed_panel_file_media_type(media_type: &str) -> bool {
    matches!(
        media_type,
        PANEL_FILE_MEDIA_PNG
            | PANEL_FILE_MEDIA_JPEG
            | PANEL_FILE_MEDIA_GIF
            | PANEL_FILE_MEDIA_WEBP
            | PANEL_FILE_MEDIA_PDF
    )
}

#[must_use]
pub fn is_allowed_panel_file_video_media_type(media_type: &str) -> bool {
    matches!(media_type, PANEL_FILE_MEDIA_MP4 | PANEL_FILE_MEDIA_QUICKTIME)
}

/// # Errors
/// Returns [`ProtocolValidationError`] if `raw` is empty, oversized, or contains control characters.
pub fn validate_panel_file_path(raw: &str) -> Result<(), ProtocolValidationError> {
    ensure(!raw.is_empty(), VErr::InvalidPayload("panel_file_request.path"))?;
    ensure(
        raw.len() <= MAX_PANEL_FILE_PATH_BYTES,
        VErr::FieldTooLong("panel_file_request.path", MAX_PANEL_FILE_PATH_BYTES),
    )?;
    ensure(
        !raw.chars().any(char::is_control),
        VErr::InvalidPayload("panel_file_request.path"),
    )?;
    Ok(())
}

/// Build a terminal error or refusal [`PanelFileChunk`] carrying zero file bytes.
#[must_use]
pub fn panel_file_terminal_chunk(
    node_id: impl Into<String>,
    panel_id: impl Into<String>,
    request_id: u64,
    outcome: PanelFileOutcome,
    detail: impl Into<String>,
) -> PanelFileChunk {
    let raw_detail = detail.into();
    PanelFileChunk {
        node_id: node_id.into(),
        panel_id: panel_id.into(),
        request_id,
        seq: 0,
        data: Vec::new(),
        last: true,
        total_size: 0,
        media_type: String::new(),
        outcome: outcome as i32,
        detail: sanitize_label(&raw_detail, MAX_LABEL_CHARS),
        file_name: String::new(),
    }
}

pub(crate) fn sanitize_panel_file_request(req: PanelFileRequest) -> VResult<PanelFileRequest> {
    validate_sync_id(&req.node_id, "panel_file_request.node_id")?;
    validate_sync_id(&req.panel_id, "panel_file_request.panel_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("panel_file_request.request_id"),
    )?;
    validate_panel_file_path(&req.path)?;
    Ok(req)
}

pub(crate) fn sanitize_panel_file_chunk(mut chunk: PanelFileChunk) -> VResult<PanelFileChunk> {
    validate_sync_id(&chunk.node_id, "panel_file_chunk.node_id")?;
    validate_sync_id(&chunk.panel_id, "panel_file_chunk.panel_id")?;
    ensure(
        chunk.request_id > 0,
        VErr::InvalidPayload("panel_file_chunk.request_id"),
    )?;
    ensure(
        chunk.seq < MAX_PANEL_FILE_CHUNKS,
        VErr::InvalidPayload("panel_file_chunk.seq"),
    )?;
    ensure(
        chunk.data.len() <= MAX_PANEL_FILE_CHUNK_BYTES,
        VErr::FieldTooLong("panel_file_chunk.data", MAX_PANEL_FILE_CHUNK_BYTES),
    )?;
    ensure(
        chunk.total_size <= MAX_PANEL_FILE_BYTES,
        VErr::InvalidPayload("panel_file_chunk.total_size"),
    )?;
    let outcome = PanelFileOutcome::try_from(chunk.outcome).unwrap_or(PanelFileOutcome::Unspecified);
    chunk.outcome = outcome as i32;
    chunk.detail = sanitize_label(&chunk.detail, MAX_LABEL_CHARS);

    if outcome == PanelFileOutcome::Ok {
        ensure(
            chunk.total_size > 0,
            VErr::InvalidPayload("panel_file_chunk.total_size"),
        )?;
        ensure(!chunk.data.is_empty(), VErr::InvalidPayload("panel_file_chunk.data"))?;
        ensure(
            PanelFileFetchTypes::ALL.permits(&chunk.media_type),
            VErr::InvalidPayload("panel_file_chunk.media_type"),
        )?;
        if chunk.seq == 0 {
            ensure(
                PanelFileFetchTypes::ALL.detect(&chunk.data) == Some(chunk.media_type.as_str()),
                VErr::InvalidPayload("panel_file_chunk.magic"),
            )?;
        }
    } else {
        ensure(chunk.last, VErr::InvalidPayload("panel_file_chunk.last"))?;
        ensure(chunk.data.is_empty(), VErr::InvalidPayload("panel_file_chunk.data"))?;
        ensure(
            chunk.total_size == 0,
            VErr::InvalidPayload("panel_file_chunk.total_size"),
        )?;
        ensure(
            chunk.media_type.is_empty(),
            VErr::InvalidPayload("panel_file_chunk.media_type"),
        )?;
    }
    Ok(chunk)
}

pub(crate) fn sanitize_panel_file_chunk_ack(ack: PanelFileChunkAck) -> VResult<PanelFileChunkAck> {
    validate_sync_id(&ack.node_id, "panel_file_chunk_ack.node_id")?;
    validate_sync_id(&ack.panel_id, "panel_file_chunk_ack.panel_id")?;
    ensure(
        ack.request_id > 0,
        VErr::InvalidPayload("panel_file_chunk_ack.request_id"),
    )?;
    ensure(
        ack.seq < MAX_PANEL_FILE_CHUNKS,
        VErr::InvalidPayload("panel_file_chunk_ack.seq"),
    )?;
    Ok(ack)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        CAPABILITY_PANEL_FILE_FETCH_V1, DeviceRole, EnvelopePayload, Hello, PROTOCOL_VERSION, SyncEnvelope, Welcome,
        decode_and_sanitize_envelope, encode_envelope,
    };

    fn roundtrip(payload: EnvelopePayload) -> Result<EnvelopePayload, crate::WireCodecError> {
        let bytes = encode_envelope(&SyncEnvelope { payload: Some(payload) })?;
        let env = decode_and_sanitize_envelope(&bytes)?;
        Ok(env.payload.expect("payload"))
    }

    #[test]
    fn detect_media_type_matches_only_allowed_magic_bytes() {
        let video = PanelFileFetchTypes {
            video: true,
            text: false,
        };
        assert_eq!(
            detect_allowed_panel_file_media_type(b"\x89PNG\r\n\x1a\n\x00\x00"),
            Some(PANEL_FILE_MEDIA_PNG)
        );
        assert_eq!(
            detect_allowed_panel_file_media_type(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some(PANEL_FILE_MEDIA_JPEG)
        );
        assert_eq!(
            detect_allowed_panel_file_media_type(b"GIF87a\x01\x00"),
            Some(PANEL_FILE_MEDIA_GIF)
        );
        assert_eq!(
            detect_allowed_panel_file_media_type(b"GIF89a\x01\x00"),
            Some(PANEL_FILE_MEDIA_GIF)
        );
        assert_eq!(
            detect_allowed_panel_file_media_type(b"RIFF\x24\x00\x00\x00WEBPVP8 "),
            Some(PANEL_FILE_MEDIA_WEBP)
        );
        assert_eq!(
            detect_allowed_panel_file_media_type(b"%PDF-1.7\n"),
            Some(PANEL_FILE_MEDIA_PDF)
        );
        // Video formats stay outside the legacy 5-type helper and must be negotiated.
        assert_eq!(
            detect_allowed_panel_file_media_type(b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00"),
            None
        );
        assert_eq!(
            PanelFileFetchTypes::default().detect(b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00"),
            None
        );
        assert_eq!(
            video.detect(b"\x00\x00\x00\x18ftypisom\x00\x00\x02\x00"),
            Some(PANEL_FILE_MEDIA_MP4)
        );
        assert_eq!(
            video.detect(b"\x00\x00\x00\x1cftypmp42\x00\x00\x00\x00"),
            Some(PANEL_FILE_MEDIA_MP4)
        );
        assert_eq!(
            video.detect(b"\x00\x00\x00\x18ftypM4V \x00\x00\x00\x00"),
            Some(PANEL_FILE_MEDIA_MP4)
        );
        assert_eq!(
            video.detect(b"\x00\x00\x00\x14ftypqt  \x00\x00\x02\x00"),
            Some(PANEL_FILE_MEDIA_QUICKTIME)
        );
        assert_eq!(video.detect(b"\x00\x00\x00\x0bftypisom"), None);
        assert_eq!(video.detect(b"\x00\x00\x00\x18ftypM4A \x00\x00\x00\x00"), None);
        assert_eq!(video.detect(b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00"), None);
        assert_eq!(video.detect(b"RIFF\x24\x00\x00\x00WAVE"), None);
        assert_eq!(video.detect(b"<svg></svg>"), None);
        assert_eq!(video.detect(b"#!/bin/sh\n"), None);
        assert_eq!(video.detect(b""), None);
        assert!(video.permits(PANEL_FILE_MEDIA_MP4));
        assert!(!PanelFileFetchTypes::default().permits(PANEL_FILE_MEDIA_MP4));
        assert!(video.permits(PANEL_FILE_MEDIA_QUICKTIME));
        assert!(!PanelFileFetchTypes::default().permits(PANEL_FILE_MEDIA_QUICKTIME));
    }

    #[test]
    fn text_is_utf8_without_nul_and_comes_after_the_known_formats() {
        let all = PanelFileFetchTypes::ALL;
        for sample in ["# Notes\n", "a,b\n", "<svg></svg>", "#!/bin/sh\n", "blå dag"] {
            assert_eq!(all.detect(sample.as_bytes()), Some(PANEL_FILE_MEDIA_TEXT), "{sample}");
        }
        assert_eq!(all.detect(b"%PDF-1.7\n"), Some(PANEL_FILE_MEDIA_PDF));
        // The end of a part can cut a character, but nothing else can be wrong.
        assert_eq!(all.detect(b"bl\xc3"), Some(PANEL_FILE_MEDIA_TEXT));
        for bad in [&b"bl\xe5 dag"[..], b"a\0b", b"\xc3", b"\x7fELF\x02\x01\x01\0", b""] {
            assert_eq!(all.detect(bad), None, "{bad:?}");
        }
        assert!(all.permits(PANEL_FILE_MEDIA_TEXT));
        assert!(!all.permits("text/html"));
        assert!(!PanelFileFetchTypes::default().permits(PANEL_FILE_MEDIA_TEXT));
        assert!(!is_allowed_panel_file_media_type(PANEL_FILE_MEDIA_TEXT));
    }

    #[test]
    fn panel_file_messages_and_capability_round_trip() {
        let hello = Hello {
            protocol_version: PROTOCOL_VERSION,
            device_id: "dev-away".into(),
            node_id: String::new(),
            display_name: "Away".into(),
            color_idx: 0,
            role: DeviceRole::Full as i32,
            capabilities: vec![CAPABILITY_PANEL_FILE_FETCH_V1.into()],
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
            capabilities: vec![CAPABILITY_PANEL_FILE_FETCH_V1.into()],
            server_time_ms: 100,
            acked_input_seq: 0,
        };
        assert_eq!(
            roundtrip(EnvelopePayload::Welcome(welcome.clone())).expect("welcome"),
            EnvelopePayload::Welcome(welcome)
        );

        let req = PanelFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            path: "/home/user/plot.png".into(),
        };
        assert_eq!(
            roundtrip(EnvelopePayload::PanelFileRequest(req.clone())).expect("req"),
            EnvelopePayload::PanelFileRequest(req)
        );

        let chunk0 = PanelFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            seq: 0,
            data: b"\x89PNG\r\n\x1a\nhello".to_vec(),
            last: false,
            total_size: 20,
            media_type: PANEL_FILE_MEDIA_PNG.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        };
        assert_eq!(
            roundtrip(EnvelopePayload::PanelFileChunk(chunk0.clone())).expect("chunk0"),
            EnvelopePayload::PanelFileChunk(chunk0)
        );

        let chunk1 = PanelFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            seq: 1,
            data: b"tail123".to_vec(),
            last: true,
            total_size: 20,
            media_type: PANEL_FILE_MEDIA_PNG.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        };
        assert_eq!(
            roundtrip(EnvelopePayload::PanelFileChunk(chunk1.clone())).expect("chunk1"),
            EnvelopePayload::PanelFileChunk(chunk1)
        );

        let ack = PanelFileChunkAck {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 7,
            seq: 0,
        };
        assert_eq!(
            roundtrip(EnvelopePayload::PanelFileChunkAck(ack.clone())).expect("ack"),
            EnvelopePayload::PanelFileChunkAck(ack)
        );

        let refused = panel_file_terminal_chunk("home-1", "panel-1", 7, PanelFileOutcome::Refused, "");
        assert_eq!(
            roundtrip(EnvelopePayload::PanelFileChunk(refused.clone())).expect("refused"),
            EnvelopePayload::PanelFileChunk(refused)
        );

        let disabled = panel_file_terminal_chunk("home-1", "panel-1", 8, PanelFileOutcome::Disabled, "");
        assert_eq!(
            roundtrip(EnvelopePayload::PanelFileChunk(disabled.clone())).expect("disabled"),
            EnvelopePayload::PanelFileChunk(disabled)
        );
    }

    #[test]
    fn panel_file_validation_rejects_malformed_requests_and_chunks() {
        let bad_req_id = PanelFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 0,
            path: "/home/user/a.png".into(),
        };
        assert!(roundtrip(EnvelopePayload::PanelFileRequest(bad_req_id)).is_err());

        let bad_req_ctrl = PanelFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 1,
            path: "/home/user/a.png\0evil".into(),
        };
        assert!(roundtrip(EnvelopePayload::PanelFileRequest(bad_req_ctrl)).is_err());

        let bad_req_long = PanelFileRequest {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 1,
            path: format!("/{}", "a".repeat(MAX_PANEL_FILE_PATH_BYTES)),
        };
        assert!(roundtrip(EnvelopePayload::PanelFileRequest(bad_req_long)).is_err());

        let wrong_magic = PanelFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 1,
            seq: 0,
            data: b"not a png at all".to_vec(),
            last: true,
            total_size: 16,
            media_type: PANEL_FILE_MEDIA_PNG.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        };
        assert!(roundtrip(EnvelopePayload::PanelFileChunk(wrong_magic)).is_err());

        let oversized_chunk = PanelFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 1,
            seq: 1,
            data: vec![0x42; MAX_PANEL_FILE_CHUNK_BYTES + 1],
            last: false,
            total_size: MAX_PANEL_FILE_BYTES,
            media_type: PANEL_FILE_MEDIA_PNG.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        };
        assert!(roundtrip(EnvelopePayload::PanelFileChunk(oversized_chunk)).is_err());

        let oversized_total = PanelFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 1,
            seq: 0,
            data: b"%PDF-1.7\n".to_vec(),
            last: false,
            total_size: MAX_PANEL_FILE_BYTES + 1,
            media_type: PANEL_FILE_MEDIA_PDF.into(),
            outcome: PanelFileOutcome::Ok as i32,
            detail: String::new(),
            file_name: String::new(),
        };
        assert!(roundtrip(EnvelopePayload::PanelFileChunk(oversized_total)).is_err());

        let non_terminal_refusal = PanelFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 1,
            seq: 0,
            data: Vec::new(),
            last: false,
            total_size: 0,
            media_type: String::new(),
            outcome: PanelFileOutcome::Refused as i32,
            detail: String::new(),
            file_name: String::new(),
        };
        assert!(roundtrip(EnvelopePayload::PanelFileChunk(non_terminal_refusal)).is_err());

        // Unknown future outcome maps to Unspecified when terminal and empty.
        let future_outcome = PanelFileChunk {
            node_id: "home-1".into(),
            panel_id: "panel-1".into(),
            request_id: 1,
            seq: 0,
            data: Vec::new(),
            last: true,
            total_size: 0,
            media_type: String::new(),
            outcome: 99,
            detail: String::new(),
            file_name: String::new(),
        };
        let decoded = roundtrip(EnvelopePayload::PanelFileChunk(future_outcome)).expect("future outcome");
        let EnvelopePayload::PanelFileChunk(c) = decoded else {
            panic!("expected PanelFileChunk");
        };
        assert_eq!(c.outcome, PanelFileOutcome::Unspecified as i32);
    }
}
