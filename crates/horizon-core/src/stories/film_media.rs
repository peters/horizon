//! Bounded MP4 and animated GIF header reader for `story-films-v1`.
//!
//! File type is always decided from the file bytes (`ftyp` for MP4, `GIF8` for
//! GIF), never from a file name or URL path. A single-frame GIF is treated as a
//! still picture (`Unsupported`). Reading uses fixed stack buffers and strict
//! loop bounds so damaged files with lying sizes never panic or allocate
//! unbounded memory.

use std::io::{Cursor, Read, Seek, SeekFrom};

use horizon_sync_protocol::{MAX_STORY_FILM_BYTES, MAX_STORY_FILM_GIF_BYTES, STORY_FILM_MIME_GIF, STORY_FILM_MIME_MP4};

const MAX_MP4_BOXES: usize = 4_096;
const MAX_MP4_DEPTH: usize = 8;
const MAX_GIF_BLOCKS: usize = 65_536;

/// Recognized moving-picture container format from file magic bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FilmKind {
    Mp4,
    Gif,
}

impl FilmKind {
    /// MIME media type sent in `StoryFilmReply.mime`.
    #[must_use]
    pub const fn mime(self) -> &'static str {
        match self {
            Self::Mp4 => STORY_FILM_MIME_MP4,
            Self::Gif => STORY_FILM_MIME_GIF,
        }
    }

    /// Maximum accepted file size in bytes for this format.
    #[must_use]
    pub const fn max_bytes(self) -> u64 {
        match self {
            Self::Mp4 => MAX_STORY_FILM_BYTES,
            Self::Gif => MAX_STORY_FILM_GIF_BYTES,
        }
    }
}

/// Verified container metadata for one story film.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FilmMetadata {
    pub kind: FilmKind,
    pub total_bytes: u64,
    pub width: u32,
    pub height: u32,
    pub duration_ms: u32,
}

/// Typed outcome when inspecting a candidate film file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FilmInspectError {
    #[error("film exceeds maximum size")]
    TooLarge,
    #[error("film format is unsupported or damaged")]
    Unsupported,
}

/// Identifies the container kind from the leading bytes alone, ignoring any file name.
#[must_use]
pub fn sniff_film_kind(header: &[u8]) -> Option<FilmKind> {
    if header.len() >= 6 && (&header[..6] == b"GIF87a" || &header[..6] == b"GIF89a") {
        return Some(FilmKind::Gif);
    }
    if header.len() >= 12 && &header[4..8] == b"ftyp" {
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        if size32 == 1 || size32 >= 12 {
            return Some(FilmKind::Mp4);
        }
    }
    None
}

/// Inspects an in-memory buffer as a bounded MP4 or animated GIF.
///
/// # Errors
/// Returns [`FilmInspectError::TooLarge`] when the buffer exceeds the format's
/// byte cap, or [`FilmInspectError::Unsupported`] when the bytes are neither a
/// valid MP4 nor a multi-frame GIF.
pub fn inspect_film_bytes(bytes: &[u8]) -> Result<FilmMetadata, FilmInspectError> {
    let total_bytes = u64::try_from(bytes.len()).map_err(|_| FilmInspectError::TooLarge)?;
    let mut cursor = Cursor::new(bytes);
    inspect_film_reader(&mut cursor, total_bytes)
}

/// Inspects a seekable stream of known byte length `total_bytes` without
/// buffering the entire file in memory.
///
/// # Errors
/// Returns [`FilmInspectError::TooLarge`] when `total_bytes` exceeds the
/// format's size cap, or [`FilmInspectError::Unsupported`] when the stream is
/// damaged, unsupported, or a single-frame GIF.
pub fn inspect_film_reader<R: Read + Seek>(reader: &mut R, total_bytes: u64) -> Result<FilmMetadata, FilmInspectError> {
    if total_bytes < 12 {
        return Err(FilmInspectError::Unsupported);
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| FilmInspectError::Unsupported)?;
    let mut head = [0u8; 16];
    let head_len = usize::try_from(total_bytes.min(16)).unwrap_or(16);
    read_exact_checked(reader, &mut head[..head_len])?;
    let kind = sniff_film_kind(&head[..head_len]).ok_or(FilmInspectError::Unsupported)?;
    if total_bytes > kind.max_bytes() {
        return Err(FilmInspectError::TooLarge);
    }
    match kind {
        FilmKind::Mp4 => inspect_mp4(reader, total_bytes),
        FilmKind::Gif => inspect_gif(reader, total_bytes),
    }
}

#[derive(Default)]
struct Mp4Scan {
    seen_ftyp: bool,
    duration_ms: Option<u32>,
    dimensions: Option<(u32, u32)>,
    boxes_visited: usize,
}

fn inspect_mp4<R: Read + Seek>(reader: &mut R, total_bytes: u64) -> Result<FilmMetadata, FilmInspectError> {
    let mut scan = Mp4Scan::default();
    walk_mp4_boxes(reader, 0, total_bytes, 0, &mut scan)?;
    if !scan.seen_ftyp {
        return Err(FilmInspectError::Unsupported);
    }
    let duration_ms = scan.duration_ms.ok_or(FilmInspectError::Unsupported)?;
    let (width, height) = scan.dimensions.ok_or(FilmInspectError::Unsupported)?;
    if width == 0 || height == 0 {
        return Err(FilmInspectError::Unsupported);
    }
    Ok(FilmMetadata {
        kind: FilmKind::Mp4,
        total_bytes,
        width,
        height,
        duration_ms,
    })
}

fn walk_mp4_boxes<R: Read + Seek>(
    reader: &mut R,
    start: u64,
    end: u64,
    depth: usize,
    scan: &mut Mp4Scan,
) -> Result<(), FilmInspectError> {
    if depth > MAX_MP4_DEPTH {
        return Err(FilmInspectError::Unsupported);
    }
    let mut pos = start;
    while pos < end {
        scan.boxes_visited = scan.boxes_visited.saturating_add(1);
        if scan.boxes_visited > MAX_MP4_BOXES {
            return Err(FilmInspectError::Unsupported);
        }
        let remaining = end.checked_sub(pos).ok_or(FilmInspectError::Unsupported)?;
        if remaining < 8 {
            return Err(FilmInspectError::Unsupported);
        }
        reader
            .seek(SeekFrom::Start(pos))
            .map_err(|_| FilmInspectError::Unsupported)?;
        let mut header = [0u8; 8];
        read_exact_checked(reader, &mut header)?;
        let size32 = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
        let box_type = [header[4], header[5], header[6], header[7]];
        let (box_size, header_len) = match size32 {
            0 => (remaining, 8u64),
            1 => {
                if remaining < 16 {
                    return Err(FilmInspectError::Unsupported);
                }
                let mut ext = [0u8; 8];
                read_exact_checked(reader, &mut ext)?;
                let size64 = u64::from_be_bytes(ext);
                if size64 < 16 {
                    return Err(FilmInspectError::Unsupported);
                }
                (size64, 16u64)
            }
            2..=7 => return Err(FilmInspectError::Unsupported),
            n => (u64::from(n), 8u64),
        };
        if box_size > remaining {
            return Err(FilmInspectError::Unsupported);
        }
        let payload_start = pos.checked_add(header_len).ok_or(FilmInspectError::Unsupported)?;
        let box_end = pos.checked_add(box_size).ok_or(FilmInspectError::Unsupported)?;
        let payload_len = box_end
            .checked_sub(payload_start)
            .ok_or(FilmInspectError::Unsupported)?;

        if depth == 0 && pos == 0 {
            if &box_type != b"ftyp" || payload_len < 4 {
                return Err(FilmInspectError::Unsupported);
            }
            scan.seen_ftyp = true;
        }
        match (&box_type, depth) {
            (b"moov", 0) | (b"trak", 1) => {
                walk_mp4_boxes(reader, payload_start, box_end, depth + 1, scan)?;
            }
            (b"mvhd", 1) => {
                scan.duration_ms = Some(parse_mvhd(reader, payload_start, payload_len)?);
            }
            (b"tkhd", 2) => {
                if let Some((w, h)) = parse_tkhd(reader, payload_start, payload_len)?
                    && scan.dimensions.is_none()
                {
                    scan.dimensions = Some((w, h));
                }
            }
            _ => {}
        }
        pos = box_end;
    }
    Ok(())
}

fn parse_mvhd<R: Read + Seek>(reader: &mut R, start: u64, len: u64) -> Result<u32, FilmInspectError> {
    if len < 24 {
        return Err(FilmInspectError::Unsupported);
    }
    reader
        .seek(SeekFrom::Start(start))
        .map_err(|_| FilmInspectError::Unsupported)?;
    let mut buf = [0u8; 32];
    let to_read = usize::try_from(len.min(32)).unwrap_or(32);
    read_exact_checked(reader, &mut buf[..to_read])?;
    let version = buf[0];
    let (timescale, duration) = match version {
        0 => {
            let ts = u32::from_be_bytes([buf[12], buf[13], buf[14], buf[15]]);
            let dur = u64::from(u32::from_be_bytes([buf[16], buf[17], buf[18], buf[19]]));
            (ts, dur)
        }
        1 => {
            if len < 32 {
                return Err(FilmInspectError::Unsupported);
            }
            let ts = u32::from_be_bytes([buf[20], buf[21], buf[22], buf[23]]);
            let dur = u64::from_be_bytes([buf[24], buf[25], buf[26], buf[27], buf[28], buf[29], buf[30], buf[31]]);
            (ts, dur)
        }
        _ => return Err(FilmInspectError::Unsupported),
    };
    if timescale == 0 {
        return Err(FilmInspectError::Unsupported);
    }
    let ms = u128::from(duration).saturating_mul(1_000) / u128::from(timescale);
    Ok(u32::try_from(ms).unwrap_or(u32::MAX))
}

fn parse_tkhd<R: Read + Seek>(reader: &mut R, start: u64, len: u64) -> Result<Option<(u32, u32)>, FilmInspectError> {
    if len < 84 {
        return Err(FilmInspectError::Unsupported);
    }
    reader
        .seek(SeekFrom::Start(start))
        .map_err(|_| FilmInspectError::Unsupported)?;
    let mut buf = [0u8; 96];
    let to_read = usize::try_from(len.min(96)).unwrap_or(96);
    read_exact_checked(reader, &mut buf[..to_read])?;
    let version = buf[0];
    let (matrix_off, dims_off) = match version {
        0 => (40usize, 76usize),
        1 => {
            if len < 96 {
                return Err(FilmInspectError::Unsupported);
            }
            (52usize, 88usize)
        }
        _ => return Err(FilmInspectError::Unsupported),
    };
    let width_fixed = u32::from_be_bytes([buf[dims_off], buf[dims_off + 1], buf[dims_off + 2], buf[dims_off + 3]]);
    let height_fixed = u32::from_be_bytes([
        buf[dims_off + 4],
        buf[dims_off + 5],
        buf[dims_off + 6],
        buf[dims_off + 7],
    ]);
    let width = width_fixed >> 16;
    let height = height_fixed >> 16;
    if width == 0 || height == 0 {
        return Ok(None);
    }
    // Check upper-left 2x2 transformation matrix for 90 or 270 degree rotation.
    let a = i32::from_be_bytes([
        buf[matrix_off],
        buf[matrix_off + 1],
        buf[matrix_off + 2],
        buf[matrix_off + 3],
    ]);
    let b = i32::from_be_bytes([
        buf[matrix_off + 4],
        buf[matrix_off + 5],
        buf[matrix_off + 6],
        buf[matrix_off + 7],
    ]);
    let c = i32::from_be_bytes([
        buf[matrix_off + 12],
        buf[matrix_off + 13],
        buf[matrix_off + 14],
        buf[matrix_off + 15],
    ]);
    let d = i32::from_be_bytes([
        buf[matrix_off + 16],
        buf[matrix_off + 17],
        buf[matrix_off + 18],
        buf[matrix_off + 19],
    ]);
    if a == 0 && d == 0 && b != 0 && c != 0 {
        Ok(Some((height, width)))
    } else {
        Ok(Some((width, height)))
    }
}

fn inspect_gif<R: Read + Seek>(reader: &mut R, total_bytes: u64) -> Result<FilmMetadata, FilmInspectError> {
    if total_bytes < 14 {
        return Err(FilmInspectError::Unsupported);
    }
    reader
        .seek(SeekFrom::Start(0))
        .map_err(|_| FilmInspectError::Unsupported)?;
    let mut header = [0u8; 13];
    read_exact_checked(reader, &mut header)?;
    if &header[..6] != b"GIF87a" && &header[..6] != b"GIF89a" {
        return Err(FilmInspectError::Unsupported);
    }
    let width = u32::from(u16::from_le_bytes([header[6], header[7]]));
    let height = u32::from(u16::from_le_bytes([header[8], header[9]]));
    if width == 0 || height == 0 {
        return Err(FilmInspectError::Unsupported);
    }
    let mut pos = 13u64;
    if header[10] & 0x80 != 0 {
        let gct_bytes = gif_color_table_bytes(header[10]);
        pos = advance_bounded(reader, pos, gct_bytes, total_bytes)?;
    }

    let mut frames = 0u32;
    let mut total_delay_cs = 0u64;
    let mut pending_delay_cs: Option<u16> = None;
    let mut blocks = 0usize;

    while pos < total_bytes {
        blocks = blocks.saturating_add(1);
        if blocks > MAX_GIF_BLOCKS {
            return Err(FilmInspectError::Unsupported);
        }
        let introducer = read_u8_at(reader, &mut pos, total_bytes)?;
        match introducer {
            0x3B => break,
            0x21 => {
                let label = read_u8_at(reader, &mut pos, total_bytes)?;
                if label == 0xF9 {
                    let block_size = read_u8_at(reader, &mut pos, total_bytes)?;
                    if block_size != 4 {
                        return Err(FilmInspectError::Unsupported);
                    }
                    if total_bytes.checked_sub(pos).is_none_or(|rem| rem < 5) {
                        return Err(FilmInspectError::Unsupported);
                    }
                    let mut gce = [0u8; 5];
                    read_exact_checked(reader, &mut gce)?;
                    pos = pos.checked_add(5).ok_or(FilmInspectError::Unsupported)?;
                    if gce[4] != 0 {
                        return Err(FilmInspectError::Unsupported);
                    }
                    pending_delay_cs = Some(u16::from_le_bytes([gce[1], gce[2]]));
                } else {
                    pos = skip_gif_sub_blocks(reader, pos, total_bytes)?;
                }
            }
            0x2C => {
                if total_bytes.checked_sub(pos).is_none_or(|rem| rem < 9) {
                    return Err(FilmInspectError::Unsupported);
                }
                let mut desc = [0u8; 9];
                read_exact_checked(reader, &mut desc)?;
                pos = pos.checked_add(9).ok_or(FilmInspectError::Unsupported)?;
                let img_w = u16::from_le_bytes([desc[4], desc[5]]);
                let img_h = u16::from_le_bytes([desc[6], desc[7]]);
                if img_w == 0 || img_h == 0 {
                    return Err(FilmInspectError::Unsupported);
                }
                if desc[8] & 0x80 != 0 {
                    let lct_bytes = gif_color_table_bytes(desc[8]);
                    pos = advance_bounded(reader, pos, lct_bytes, total_bytes)?;
                }
                let lzw_min_code_size = read_u8_at(reader, &mut pos, total_bytes)?;
                if lzw_min_code_size > 12 {
                    return Err(FilmInspectError::Unsupported);
                }
                pos = skip_gif_sub_blocks(reader, pos, total_bytes)?;
                frames = frames.saturating_add(1);
                total_delay_cs = total_delay_cs.saturating_add(u64::from(pending_delay_cs.take().unwrap_or(0)));
            }
            _ => return Err(FilmInspectError::Unsupported),
        }
    }

    // A GIF with one frame is a still picture, not a film.
    if frames < 2 {
        return Err(FilmInspectError::Unsupported);
    }
    let duration_ms = u32::try_from(total_delay_cs.saturating_mul(10)).unwrap_or(u32::MAX);
    Ok(FilmMetadata {
        kind: FilmKind::Gif,
        total_bytes,
        width,
        height,
        duration_ms,
    })
}

const fn gif_color_table_bytes(packed: u8) -> u64 {
    let entries = 1u64 << ((packed & 0x07) + 1);
    entries * 3
}

fn read_u8_at<R: Read>(reader: &mut R, pos: &mut u64, total_bytes: u64) -> Result<u8, FilmInspectError> {
    if *pos >= total_bytes {
        return Err(FilmInspectError::Unsupported);
    }
    let mut byte = [0u8; 1];
    read_exact_checked(reader, &mut byte)?;
    *pos = pos.checked_add(1).ok_or(FilmInspectError::Unsupported)?;
    Ok(byte[0])
}

fn advance_bounded<R: Seek>(reader: &mut R, pos: u64, delta: u64, total_bytes: u64) -> Result<u64, FilmInspectError> {
    let next = pos.checked_add(delta).ok_or(FilmInspectError::Unsupported)?;
    if next > total_bytes {
        return Err(FilmInspectError::Unsupported);
    }
    reader
        .seek(SeekFrom::Start(next))
        .map_err(|_| FilmInspectError::Unsupported)?;
    Ok(next)
}

fn skip_gif_sub_blocks<R: Read + Seek>(
    reader: &mut R,
    mut pos: u64,
    total_bytes: u64,
) -> Result<u64, FilmInspectError> {
    let mut sub_blocks = 0usize;
    loop {
        sub_blocks = sub_blocks.saturating_add(1);
        if sub_blocks > MAX_GIF_BLOCKS {
            return Err(FilmInspectError::Unsupported);
        }
        let len = read_u8_at(reader, &mut pos, total_bytes)?;
        if len == 0 {
            return Ok(pos);
        }
        pos = advance_bounded(reader, pos, u64::from(len), total_bytes)?;
    }
}

fn read_exact_checked<R: Read>(reader: &mut R, buf: &mut [u8]) -> Result<(), FilmInspectError> {
    reader.read_exact(buf).map_err(|_| FilmInspectError::Unsupported)
}
