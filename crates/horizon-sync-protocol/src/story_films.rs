//! Wire bounds, validation, and error reply builder for `story-films-v1`.

use crate::sanitize::ensure;
use crate::{
    CAPABILITY_STORY_FILMS_V1, ProtocolValidationError, StoryFilmFace, StoryFilmReply, StoryFilmRequest,
    StoryFilmStatus, validate_sync_id,
};

/// Maximum payload size of one [`StoryFilmReply::data`] chunk (256 KiB).
pub const MAX_STORY_FILM_CHUNK_BYTES: usize = 256 * 1024;

/// Maximum complete file size of an MP4 story film (24 MiB).
pub const MAX_STORY_FILM_BYTES: u64 = 24 * 1024 * 1024;

/// Maximum complete file size of an animated GIF story film (10 MiB).
pub const MAX_STORY_FILM_GIF_BYTES: u64 = 10 * 1024 * 1024;

/// Byte length of a SHA-256 digest carried in `known_sha256` and `sha256`.
pub const STORY_FILM_SHA256_BYTES: usize = 32;

/// Hexadecimal character length of a 16-byte random `film_key`.
pub const STORY_FILM_KEY_HEX_LEN: usize = 32;

/// MIME media type for an MP4 story film.
pub const STORY_FILM_MIME_MP4: &str = "video/mp4";

/// MIME media type for an animated GIF story film.
pub const STORY_FILM_MIME_GIF: &str = "image/gif";

type VResult<T = ()> = Result<T, ProtocolValidationError>;
use ProtocolValidationError as VErr;

/// Returns `true` when `capabilities` carries [`CAPABILITY_STORY_FILMS_V1`].
#[must_use]
pub fn has_story_films_capability<I, S>(capabilities: I) -> bool
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    capabilities
        .into_iter()
        .any(|cap| cap.as_ref() == CAPABILITY_STORY_FILMS_V1)
}

/// Build a non-`Ok` [`StoryFilmReply`] with empty data and zeroed metadata.
#[must_use]
pub fn story_film_error_reply(node_id: impl Into<String>, request_id: u64, status: StoryFilmStatus) -> StoryFilmReply {
    StoryFilmReply {
        node_id: node_id.into(),
        request_id,
        status: status as i32,
        total_bytes: 0,
        offset: 0,
        data: Vec::new(),
        sha256: Vec::new(),
        mime: String::new(),
        width: 0,
        height: 0,
        duration_ms: 0,
    }
}

pub(crate) fn sanitize_story_film_request(req: StoryFilmRequest) -> VResult<StoryFilmRequest> {
    validate_sync_id(&req.node_id, "story_film_request.node_id")?;
    ensure(
        req.request_id > 0,
        VErr::InvalidPayload("story_film_request.request_id"),
    )?;
    validate_sync_id(&req.film_key, "story_film_request.film_key")?;
    ensure(
        StoryFilmFace::try_from(req.face).is_ok(),
        VErr::InvalidPayload("story_film_request.face"),
    )?;
    ensure(
        req.offset < MAX_STORY_FILM_BYTES,
        VErr::InvalidPayload("story_film_request.offset"),
    )?;
    ensure(
        req.known_sha256.is_empty() || req.known_sha256.len() == STORY_FILM_SHA256_BYTES,
        VErr::InvalidPayload("story_film_request.known_sha256"),
    )?;
    Ok(req)
}

pub(crate) fn sanitize_story_film_reply(reply: StoryFilmReply) -> VResult<StoryFilmReply> {
    validate_sync_id(&reply.node_id, "story_film_reply.node_id")?;
    ensure(
        reply.request_id > 0,
        VErr::InvalidPayload("story_film_reply.request_id"),
    )?;
    let status = StoryFilmStatus::try_from(reply.status).unwrap_or(StoryFilmStatus::Unspecified);
    ensure(
        status != StoryFilmStatus::Unspecified,
        VErr::InvalidPayload("story_film_reply.status"),
    )?;
    if status != StoryFilmStatus::Ok {
        let empty = reply.total_bytes == 0
            && reply.offset == 0
            && reply.data.is_empty()
            && reply.sha256.is_empty()
            && reply.mime.is_empty()
            && reply.width == 0
            && reply.height == 0
            && reply.duration_ms == 0;
        ensure(empty, VErr::InvalidPayload("story_film_reply.error_fields"))?;
        return Ok(reply);
    }

    let max_total = match reply.mime.as_str() {
        STORY_FILM_MIME_MP4 => MAX_STORY_FILM_BYTES,
        STORY_FILM_MIME_GIF => MAX_STORY_FILM_GIF_BYTES,
        _ => return Err(VErr::InvalidPayload("story_film_reply.mime")),
    };
    ensure(
        reply.total_bytes > 0 && reply.total_bytes <= max_total,
        VErr::InvalidPayload("story_film_reply.total_bytes"),
    )?;
    ensure(
        !reply.data.is_empty() && reply.data.len() <= MAX_STORY_FILM_CHUNK_BYTES,
        VErr::InvalidPayload("story_film_reply.data"),
    )?;
    let end = reply
        .offset
        .checked_add(reply.data.len() as u64)
        .ok_or(VErr::InvalidPayload("story_film_reply.offset"))?;
    ensure(
        reply.offset < reply.total_bytes && end <= reply.total_bytes,
        VErr::InvalidPayload("story_film_reply.offset"),
    )?;
    ensure(
        reply.sha256.len() == STORY_FILM_SHA256_BYTES,
        VErr::InvalidPayload("story_film_reply.sha256"),
    )?;
    ensure(
        reply.width > 0 && reply.height > 0,
        VErr::InvalidPayload("story_film_reply.dimensions"),
    )?;
    Ok(reply)
}
