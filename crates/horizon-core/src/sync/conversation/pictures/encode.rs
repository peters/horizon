//! Off-UI-thread picture loading, content-sniffed decoding, downscaling,
//! PNG/JPEG re-encoding, and bounded content-keyed RAM caching for
//! `conversation-pictures-v1`.

use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use horizon_conversation::AssetRef;
use horizon_sync_protocol::{
    CONVERSATION_PICTURE_CACHE_MAX_BYTES, CONVERSATION_PICTURE_CACHE_MAX_ENTRIES, CONVERSATION_PICTURE_MAX_BYTES,
    CONVERSATION_PICTURE_MAX_SIDE, ConversationPictureFormat, ConversationPictureOutcome,
};
use image::codecs::jpeg::JpegEncoder;
use image::codecs::png::PngEncoder;
use image::imageops::FilterType;
use image::{ColorType, DynamicImage, ImageEncoder as _};
use sha2::{Digest as _, Sha256};

use super::probe::identity_matches_disk;
use super::state_machine::{
    JobToken, PermanentProbeFailure, PictureEvent, PictureIdentity, TemporaryProbeFailure, is_within_settle_window,
};
use crate::conversation_assets::{AssetResolveError, ConversationAssetRoots, open_resolved_asset};
use crate::picture::{PictureError, decode_preview_cancellable, read_bounded_opened_file_cancellable};

/// Structured failure from [`resolve_and_encode_picture`], keeping the wire outcome for the
/// away device separate from the identity-bound event reported to the probe state machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EncodePictureError {
    pub(crate) wire_outcome: ConversationPictureOutcome,
    pub(crate) cause: EncodeFailureCause,
}

/// Identity-bound failure classification reported by the home bytes server as a
/// [`PictureEvent`] (the bytes server reports events and never mutates probe state directly).
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum EncodeFailureCause {
    Cancelled,
    NotFound,
    NotAllowed,
    IoError {
        identity: Option<PictureIdentity>,
    },
    Unsettled {
        identity: PictureIdentity,
    },
    DecodeFailure {
        kind: PermanentProbeFailure,
        identity: PictureIdentity,
        settled: bool,
    },
}

impl EncodeFailureCause {
    /// Convert this bytes-server failure into the corresponding [`PictureEvent`], or `None`
    /// if the request was cancelled before completion.
    #[must_use]
    pub(crate) fn into_event(self, token: JobToken, roots_fp: u64, now: std::time::Instant) -> Option<PictureEvent> {
        match self {
            Self::Cancelled => None,
            Self::NotFound => Some(PictureEvent::BytesRequestIoError {
                token,
                kind: TemporaryProbeFailure::NotFound,
                identity: None,
                roots_fp,
                now,
            }),
            Self::NotAllowed => Some(PictureEvent::BytesRequestNotAllowed { token, roots_fp, now }),
            Self::IoError { identity } => Some(PictureEvent::BytesRequestIoError {
                token,
                kind: TemporaryProbeFailure::PartialOrUnreadable,
                identity,
                roots_fp,
                now,
            }),
            Self::Unsettled { identity } => Some(PictureEvent::BytesRequestIoError {
                token,
                kind: TemporaryProbeFailure::Unsettled,
                identity: Some(identity),
                roots_fp,
                now,
            }),
            Self::DecodeFailure {
                kind,
                identity,
                settled,
            } => Some(PictureEvent::BytesRequestDecodeFailure {
                token,
                kind,
                identity,
                roots_fp,
                settled,
                now,
            }),
        }
    }
}

/// Re-encoded picture ready to be chunked and sent over `conversation-pictures-v1`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct EncodedConversationPicture {
    pub(crate) original_size: [u32; 2],
    pub(crate) encoded_size: [u32; 2],
    pub(crate) format: ConversationPictureFormat,
    pub(crate) bytes: Vec<u8>,
}

/// Content-identity cache key: SHA-256 of the opened file bytes plus the effective max side.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct PictureCacheKey {
    pub(crate) content_sha256: [u8; 32],
    pub(crate) max_side: u32,
}

/// Bounded LRU RAM cache of re-encoded conversation pictures on the home workstation.
pub(crate) struct PictureEncodeCache {
    entries: HashMap<PictureCacheKey, EncodedConversationPicture>,
    order: VecDeque<PictureCacheKey>,
    total_bytes: usize,
    max_entries: usize,
    max_bytes: usize,
}

impl Default for PictureEncodeCache {
    fn default() -> Self {
        Self::with_limits(
            CONVERSATION_PICTURE_CACHE_MAX_ENTRIES,
            CONVERSATION_PICTURE_CACHE_MAX_BYTES,
        )
    }
}

impl PictureEncodeCache {
    #[must_use]
    pub(crate) fn with_limits(max_entries: usize, max_bytes: usize) -> Self {
        Self {
            entries: HashMap::new(),
            order: VecDeque::new(),
            total_bytes: 0,
            max_entries,
            max_bytes,
        }
    }

    pub(crate) fn get(&mut self, key: &PictureCacheKey) -> Option<EncodedConversationPicture> {
        let found = self.entries.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(*key);
        Some(found)
    }

    pub(crate) fn insert(&mut self, key: PictureCacheKey, value: EncodedConversationPicture) {
        let val_bytes = value.bytes.len();
        if self.max_entries == 0 || val_bytes > self.max_bytes {
            return;
        }
        if let Some(prev) = self.entries.remove(&key) {
            self.total_bytes = self.total_bytes.saturating_sub(prev.bytes.len());
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        }
        while self.entries.len() >= self.max_entries || self.total_bytes.saturating_add(val_bytes) > self.max_bytes {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            if let Some(evicted) = self.entries.remove(&oldest) {
                self.total_bytes = self.total_bytes.saturating_sub(evicted.bytes.len());
            }
        }
        self.total_bytes = self.total_bytes.saturating_add(val_bytes);
        self.entries.insert(key, value);
        self.order.push_back(key);
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.entries.len()
    }

    #[cfg(test)]
    pub(crate) const fn total_bytes(&self) -> usize {
        self.total_bytes
    }
}

/// Resolve `asset` with the exact same desktop resolver (`open_resolved_asset`), capture
/// its [`PictureIdentity`] from the same opened handle, sniff and decode its bytes, downscale
/// to `effective_max_side`, re-encode as PNG or JPEG within [`CONVERSATION_PICTURE_MAX_BYTES`],
/// and consult/update `cache` only AFTER resolver approval.
pub(crate) fn resolve_and_encode_picture(
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    requested_max_side: u32,
    cancel: &AtomicBool,
    cache: &mut PictureEncodeCache,
) -> Result<(EncodedConversationPicture, PictureIdentity), EncodePictureError> {
    if cancel.load(Ordering::Acquire) {
        return Err(EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotFound,
            cause: EncodeFailureCause::Cancelled,
        });
    }

    let wall_now = SystemTime::now();
    let opened = open_resolved_asset(asset, roots)
        .map_err(|err| map_resolve_error_to_encode_error(err, asset, roots, wall_now))?;
    let meta = opened.file.metadata().map_err(|_| EncodePictureError {
        wire_outcome: ConversationPictureOutcome::NotAllowed,
        cause: EncodeFailureCause::IoError { identity: None },
    })?;
    if !meta.file_type().is_file() {
        return Err(EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotAllowed,
            cause: EncodeFailureCause::NotFound,
        });
    }
    let file_identity = PictureIdentity::from_opened(opened.resolved.canonical_path, &meta);
    let raw = read_bounded_opened_file_cancellable(opened.file, roots.max_bytes, &|| cancel.load(Ordering::Acquire))
        .map_err(|err| map_read_error(err, &file_identity, cancel, wall_now))?;
    let effective_max_side = if requested_max_side == 0 {
        CONVERSATION_PICTURE_MAX_SIDE
    } else {
        requested_max_side.min(CONVERSATION_PICTURE_MAX_SIDE)
    };

    let digest: [u8; 32] = Sha256::digest(&raw).into();
    let cache_key = PictureCacheKey {
        content_sha256: digest,
        max_side: effective_max_side,
    };
    if let Some(hit) = cache.get(&cache_key) {
        return Ok((hit, file_identity));
    }

    let preview = decode_preview_cancellable(&raw, effective_max_side, &|| cancel.load(Ordering::Acquire))
        .map_err(|err| map_decode_error(err, &file_identity, cancel, wall_now))?;

    if cancel.load(Ordering::Acquire) {
        return Err(EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotFound,
            cause: EncodeFailureCause::Cancelled,
        });
    }

    let encoded = reencode_bounded(preview.file_size, preview.size, preview.rgba).map_err(|wire_outcome| {
        let settled =
            identity_matches_disk(&file_identity) && !is_within_settle_window(file_identity.modified, wall_now);
        let kind = match wire_outcome {
            ConversationPictureOutcome::TooLarge => PermanentProbeFailure::TooLarge,
            _ => PermanentProbeFailure::NotAnImage,
        };
        EncodePictureError {
            wire_outcome,
            cause: EncodeFailureCause::DecodeFailure {
                kind,
                identity: file_identity.clone(),
                settled,
            },
        }
    })?;
    cache.insert(cache_key, encoded.clone());
    Ok((encoded, file_identity))
}

fn map_read_error(
    err: PictureError,
    file_identity: &PictureIdentity,
    cancel: &AtomicBool,
    wall_now: SystemTime,
) -> EncodePictureError {
    if cancel.load(Ordering::Acquire) {
        return EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotFound,
            cause: EncodeFailureCause::Cancelled,
        };
    }
    match err {
        PictureError::TooLarge => {
            let settled =
                identity_matches_disk(file_identity) && !is_within_settle_window(file_identity.modified, wall_now);
            EncodePictureError {
                wire_outcome: ConversationPictureOutcome::TooLarge,
                cause: EncodeFailureCause::DecodeFailure {
                    kind: PermanentProbeFailure::TooLarge,
                    identity: file_identity.clone(),
                    settled,
                },
            }
        }
        PictureError::Unreadable => EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotAllowed,
            cause: EncodeFailureCause::IoError {
                identity: Some(file_identity.clone()),
            },
        },
    }
}

fn map_decode_error(
    err: PictureError,
    file_identity: &PictureIdentity,
    cancel: &AtomicBool,
    wall_now: SystemTime,
) -> EncodePictureError {
    if cancel.load(Ordering::Acquire) {
        return EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotFound,
            cause: EncodeFailureCause::Cancelled,
        };
    }
    let unchanged = identity_matches_disk(file_identity);
    let settled = unchanged && !is_within_settle_window(file_identity.modified, wall_now);
    match err {
        PictureError::TooLarge => EncodePictureError {
            wire_outcome: ConversationPictureOutcome::TooLarge,
            cause: EncodeFailureCause::DecodeFailure {
                kind: PermanentProbeFailure::TooLarge,
                identity: file_identity.clone(),
                settled,
            },
        },
        PictureError::Unreadable => {
            if unchanged {
                EncodePictureError {
                    wire_outcome: ConversationPictureOutcome::NotAPicture,
                    cause: EncodeFailureCause::DecodeFailure {
                        kind: PermanentProbeFailure::NotAnImage,
                        identity: file_identity.clone(),
                        settled,
                    },
                }
            } else {
                EncodePictureError {
                    wire_outcome: ConversationPictureOutcome::NotAPicture,
                    cause: EncodeFailureCause::Unsettled {
                        identity: file_identity.clone(),
                    },
                }
            }
        }
    }
}

fn map_resolve_error_to_encode_error(
    err: AssetResolveError,
    asset: &AssetRef,
    roots: &ConversationAssetRoots,
    wall_now: SystemTime,
) -> EncodePictureError {
    match err {
        AssetResolveError::Missing => EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotFound,
            cause: EncodeFailureCause::NotFound,
        },
        AssetResolveError::TooLarge { .. } => {
            let mut stat_roots = roots.clone();
            stat_roots.max_bytes = u64::MAX;
            let cause = if let Ok(opened) = open_resolved_asset(asset, &stat_roots)
                && let Ok(meta) = opened.file.metadata()
                && meta.file_type().is_file()
            {
                let identity = PictureIdentity::from_opened(opened.resolved.canonical_path, &meta);
                let settled = !is_within_settle_window(identity.modified, wall_now);
                EncodeFailureCause::DecodeFailure {
                    kind: PermanentProbeFailure::TooLarge,
                    identity,
                    settled,
                }
            } else {
                EncodeFailureCause::IoError { identity: None }
            };
            EncodePictureError {
                wire_outcome: ConversationPictureOutcome::TooLarge,
                cause,
            }
        }
        AssetResolveError::Unreadable => EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotAllowed,
            cause: EncodeFailureCause::IoError { identity: None },
        },
        AssetResolveError::NotRegularFile => EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotAllowed,
            cause: EncodeFailureCause::NotFound,
        },
        AssetResolveError::InvalidSyntax
        | AssetResolveError::NetworkOrUrlRefused
        | AssetResolveError::OutsideAllowedRoots => EncodePictureError {
            wire_outcome: ConversationPictureOutcome::NotAllowed,
            cause: EncodeFailureCause::NotAllowed,
        },
    }
}

fn reencode_bounded(
    original_size: [u32; 2],
    size: [u32; 2],
    rgba: Vec<u8>,
) -> Result<EncodedConversationPicture, ConversationPictureOutcome> {
    let has_alpha = rgba.as_chunks::<4>().0.iter().any(|px| px[3] < 255);
    let Some(img) = image::RgbaImage::from_raw(size[0], size[1], rgba) else {
        return Err(ConversationPictureOutcome::NotAPicture);
    };
    let mut dyn_img = DynamicImage::ImageRgba8(img);

    if has_alpha {
        if let Some(png_bytes) = encode_png(&dyn_img)
            && png_bytes.len() <= CONVERSATION_PICTURE_MAX_BYTES
        {
            return Ok(EncodedConversationPicture {
                original_size,
                encoded_size: [dyn_img.width(), dyn_img.height()],
                format: ConversationPictureFormat::Png,
                bytes: png_bytes,
            });
        }
        let shrunk = shrink_three_quarters(&dyn_img);
        if let Some(png_bytes) = encode_png(&shrunk)
            && png_bytes.len() <= CONVERSATION_PICTURE_MAX_BYTES
        {
            return Ok(EncodedConversationPicture {
                original_size,
                encoded_size: [shrunk.width(), shrunk.height()],
                format: ConversationPictureFormat::Png,
                bytes: png_bytes,
            });
        }
        dyn_img = shrunk;
    }

    for quality in [85u8, 72, 55] {
        if let Some(jpeg_bytes) = encode_jpeg(&dyn_img, quality)
            && jpeg_bytes.len() <= CONVERSATION_PICTURE_MAX_BYTES
        {
            return Ok(EncodedConversationPicture {
                original_size,
                encoded_size: [dyn_img.width(), dyn_img.height()],
                format: ConversationPictureFormat::Jpeg,
                bytes: jpeg_bytes,
            });
        }
    }

    let shrunk = shrink_three_quarters(&dyn_img);
    for quality in [75u8, 55] {
        if let Some(jpeg_bytes) = encode_jpeg(&shrunk, quality)
            && jpeg_bytes.len() <= CONVERSATION_PICTURE_MAX_BYTES
        {
            return Ok(EncodedConversationPicture {
                original_size,
                encoded_size: [shrunk.width(), shrunk.height()],
                format: ConversationPictureFormat::Jpeg,
                bytes: jpeg_bytes,
            });
        }
    }

    Err(ConversationPictureOutcome::TooLarge)
}

fn shrink_three_quarters(img: &DynamicImage) -> DynamicImage {
    let w = (img.width().saturating_mul(3) / 4).max(1);
    let h = (img.height().saturating_mul(3) / 4).max(1);
    img.resize(w, h, FilterType::Triangle)
}

fn encode_png(img: &DynamicImage) -> Option<Vec<u8>> {
    let rgba = img.to_rgba8();
    let mut out = Vec::new();
    let encoder = PngEncoder::new(Cursor::new(&mut out));
    encoder
        .write_image(rgba.as_raw(), rgba.width(), rgba.height(), ColorType::Rgba8.into())
        .ok()?;
    Some(out)
}

fn encode_jpeg(img: &DynamicImage, quality: u8) -> Option<Vec<u8>> {
    let rgb = img.to_rgb8();
    let mut out = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(Cursor::new(&mut out), quality);
    encoder
        .encode(rgb.as_raw(), rgb.width(), rgb.height(), ColorType::Rgb8.into())
        .ok()?;
    Some(out)
}

#[cfg(test)]
mod tests {
    use image::{ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;
    use crate::picture::MAX_PICTURE_SIDE;

    fn make_png(w: u32, h: u32, rgba: [u8; 4]) -> Vec<u8> {
        let img = DynamicImage::ImageRgba8(RgbaImage::from_pixel(w, h, Rgba(rgba)));
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, ImageFormat::Png).expect("encode png");
        out.into_inner()
    }

    fn crc32(data: &[u8]) -> u32 {
        let mut crc = u32::MAX;
        for byte in data {
            crc ^= u32::from(*byte);
            for _ in 0..8 {
                crc = (crc >> 1) ^ (0xEDB8_8320 & 0u32.wrapping_sub(crc & 1));
            }
        }
        !crc
    }

    fn patch_png_dims(png: &mut [u8], w: u32, h: u32) {
        png[16..20].copy_from_slice(&w.to_be_bytes());
        png[20..24].copy_from_slice(&h.to_be_bytes());
        let crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&crc.to_be_bytes());
    }

    #[test]
    fn home_picture_resolver_refuses_traversal_symlink_non_picture_oversized_and_bomb() {
        let root = TempDir::new().expect("root");
        let outside = TempDir::new().expect("outside");
        let secret = outside.path().join("secret.png");
        std::fs::write(&secret, make_png(16, 16, [10, 20, 30, 255])).expect("write secret");

        let roots = ConversationAssetRoots::for_panel(Some(root.path().to_path_buf()));
        let cancel = AtomicBool::new(false);
        let mut cache = PictureEncodeCache::default();

        // 1. Path traversal out of root.
        let traversal = AssetRef::new("../outside.png");
        assert_eq!(
            resolve_and_encode_picture(&traversal, &roots, 0, &cancel, &mut cache)
                .unwrap_err()
                .wire_outcome,
            ConversationPictureOutcome::NotAllowed
        );

        // 2. Symlink escaping out of root.
        #[cfg(unix)]
        {
            let link = root.path().join("escape.png");
            std::os::unix::fs::symlink(&secret, &link).expect("symlink");
            assert_eq!(
                resolve_and_encode_picture(&AssetRef::new("escape.png"), &roots, 0, &cancel, &mut cache)
                    .unwrap_err()
                    .wire_outcome,
                ConversationPictureOutcome::NotAllowed
            );
        }

        // 3. Non-picture bytes with a .png extension (content sniffing refuses).
        let fake_png = root.path().join("fake.png");
        std::fs::write(&fake_png, b"this is plain text pretending to be png").expect("write fake");
        assert_eq!(
            resolve_and_encode_picture(&AssetRef::new("fake.png"), &roots, 0, &cancel, &mut cache)
                .unwrap_err()
                .wire_outcome,
            ConversationPictureOutcome::NotAPicture
        );

        // 4. Oversized file exceeding roots.max_bytes.
        let ok_png = root.path().join("ok.png");
        std::fs::write(&ok_png, make_png(64, 64, [200, 100, 50, 255])).expect("write ok");
        let mut tight_roots = roots.clone();
        tight_roots.max_bytes = 32;
        assert_eq!(
            resolve_and_encode_picture(&AssetRef::new("ok.png"), &tight_roots, 0, &cancel, &mut cache)
                .unwrap_err()
                .wire_outcome,
            ConversationPictureOutcome::TooLarge
        );

        // 5. Decompression bomb dimensions (> MAX_PICTURE_SIDE and > MAX_PICTURE_PIXELS).
        let mut bomb_side = make_png(16, 16, [1, 2, 3, 255]);
        patch_png_dims(&mut bomb_side, MAX_PICTURE_SIDE + 1, 16);
        let bomb_side_path = root.path().join("bomb_side.png");
        std::fs::write(&bomb_side_path, &bomb_side).expect("write bomb_side");
        assert_eq!(
            resolve_and_encode_picture(&AssetRef::new("bomb_side.png"), &roots, 0, &cancel, &mut cache)
                .unwrap_err()
                .wire_outcome,
            ConversationPictureOutcome::TooLarge
        );

        let mut bomb_pixels = make_png(16, 16, [1, 2, 3, 255]);
        patch_png_dims(&mut bomb_pixels, 10_000, 10_000);
        let bomb_pixels_path = root.path().join("bomb_pixels.png");
        std::fs::write(&bomb_pixels_path, &bomb_pixels).expect("write bomb_pixels");
        assert_eq!(
            resolve_and_encode_picture(&AssetRef::new("bomb_pixels.png"), &roots, 0, &cancel, &mut cache)
                .unwrap_err()
                .wire_outcome,
            ConversationPictureOutcome::TooLarge
        );
    }

    #[test]
    fn home_picture_downscales_chunks_caches_and_returns_original_dimensions() {
        let root = TempDir::new().expect("root");
        let large_opaque = root.path().join("wide.png");
        std::fs::write(&large_opaque, make_png(2_400, 1_200, [40, 120, 200, 255])).expect("write wide");
        let alpha_pic = root.path().join("alpha.png");
        std::fs::write(&alpha_pic, make_png(120, 80, [40, 120, 200, 128])).expect("write alpha");

        let roots = ConversationAssetRoots::for_panel(Some(root.path().to_path_buf()));
        let cancel = AtomicBool::new(false);
        let mut cache = PictureEncodeCache::with_limits(2, 1024 * 1024);

        let (wide, wide_id) = resolve_and_encode_picture(&AssetRef::new("wide.png"), &roots, 0, &cancel, &mut cache)
            .expect("encode wide");
        assert_eq!(wide.original_size, [2_400, 1_200]);
        assert_eq!(wide.encoded_size, [CONVERSATION_PICTURE_MAX_SIDE, 800]);
        assert_eq!(wide.format, ConversationPictureFormat::Jpeg);
        assert!(wide.bytes.len() <= CONVERSATION_PICTURE_MAX_BYTES);
        assert_eq!(cache.len(), 1);

        // Second request hits cache and returns identical bytes and file identity.
        let (wide_again, wide_again_id) =
            resolve_and_encode_picture(&AssetRef::new("wide.png"), &roots, 0, &cancel, &mut cache).expect("cache hit");
        assert_eq!(wide_again, wide);
        assert_eq!(wide_again_id, wide_id);
        assert_eq!(cache.len(), 1);

        // Alpha image stays PNG.
        let (alpha, _) = resolve_and_encode_picture(&AssetRef::new("alpha.png"), &roots, 0, &cancel, &mut cache)
            .expect("encode alpha");
        assert_eq!(alpha.original_size, [120, 80]);
        assert_eq!(alpha.encoded_size, [120, 80]);
        assert_eq!(alpha.format, ConversationPictureFormat::Png);
        assert_eq!(cache.len(), 2);
        assert!(cache.total_bytes() <= 1024 * 1024);
    }
}
