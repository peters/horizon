//! Decoding of a picture file for a preview in the UI.
//!
//! The bytes can come from a different computer, so the decode has limits on the picture size and on the memory,
//! and the result is not larger than the caller asks. Call it on a worker thread: a large picture takes time.

use std::fs::File;
use std::io::{BufReader, Cursor, Read as _};
use std::path::Path;

use image::imageops::FilterType;
use image::{ImageReader, Limits};
use thiserror::Error;

/// The largest width or height of a picture file that the decode accepts.
pub const MAX_PICTURE_SIDE: u32 = 16_384;
/// The largest total pixel count (`width * height`) accepted before decoding (64 megapixels).
pub const MAX_PICTURE_PIXELS: u64 = 64 * 1024 * 1024;
/// Default maximum encoded image file size accepted for preview decoding (20 MiB).
pub const MAX_PICTURE_FILE_BYTES: u64 = 20 * 1024 * 1024;
/// The most memory that the decoder can allocate for one picture.
const MAX_DECODE_BYTES: u64 = 768 * 1024 * 1024;

/// A decoded picture, made smaller where necessary. An animated picture gives its first frame.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PreviewPicture {
    /// The size of the picture in the file, in pixels.
    pub file_size: [u32; 2],
    /// The size of `rgba`, in pixels.
    pub size: [u32; 2],
    /// Rows of RGBA pixels with straight alpha.
    pub rgba: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Error)]
pub enum PictureError {
    #[error("the picture is larger than the preview limit")]
    TooLarge,
    #[error("the picture data is not readable")]
    Unreadable,
}

/// Return `Some([width, height])` when untrusted pixel dimensions are non-zero and within
/// [`MAX_PICTURE_SIDE`] and [`MAX_PICTURE_PIXELS`].
#[must_use]
pub const fn valid_picture_dims(width: u32, height: u32) -> Option<[u32; 2]> {
    if width == 0
        || height == 0
        || width > MAX_PICTURE_SIDE
        || height > MAX_PICTURE_SIDE
        || (width as u64).saturating_mul(height as u64) > MAX_PICTURE_PIXELS
    {
        return None;
    }
    Some([width, height])
}

fn validate_dimensions(width: u32, height: u32) -> Result<[u32; 2], PictureError> {
    if width == 0 || height == 0 {
        return Err(PictureError::Unreadable);
    }
    if width > MAX_PICTURE_SIDE || height > MAX_PICTURE_SIDE {
        return Err(PictureError::TooLarge);
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > MAX_PICTURE_PIXELS {
        return Err(PictureError::TooLarge);
    }
    Ok([width, height])
}

fn decode_limits() -> Limits {
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PICTURE_SIDE);
    limits.max_image_height = Some(MAX_PICTURE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    limits
}

/// Read only the header of a picture file to determine its intrinsic pixel dimensions
/// without decoding pixel data.
///
/// # Errors
/// [`PictureError::TooLarge`] when the file size or declared dimensions exceed the caps,
/// and [`PictureError::Unreadable`] when the header cannot be read or parsed.
pub fn probe_dimensions_from_file(path: &Path, max_file_bytes: u64) -> Result<[u32; 2], PictureError> {
    let file = File::open(path).map_err(|_| PictureError::Unreadable)?;
    probe_dimensions_from_opened_file(file, max_file_bytes)
}

/// Read only the header of an already-opened regular picture file to determine its
/// intrinsic pixel dimensions without reopening the path.
///
/// # Errors
/// [`PictureError::TooLarge`] when the file size or declared dimensions exceed the caps,
/// and [`PictureError::Unreadable`] when the header cannot be read or parsed.
pub fn probe_dimensions_from_opened_file(file: File, max_file_bytes: u64) -> Result<[u32; 2], PictureError> {
    let meta = file.metadata().map_err(|_| PictureError::Unreadable)?;
    if !meta.file_type().is_file() {
        return Err(PictureError::Unreadable);
    }
    if meta.len() > max_file_bytes {
        return Err(PictureError::TooLarge);
    }
    let mut reader = ImageReader::new(BufReader::new(file.take(max_file_bytes)))
        .with_guessed_format()
        .map_err(|_| PictureError::Unreadable)?;
    reader.limits(decode_limits());
    let (width, height) = reader.into_dimensions().map_err(|error| match error {
        image::ImageError::Limits(_) => PictureError::TooLarge,
        _ => PictureError::Unreadable,
    })?;
    validate_dimensions(width, height)
}

/// Read a bounded picture file from disk and decode it through [`decode_preview`].
///
/// # Errors
/// [`PictureError::TooLarge`] when the file exceeds `max_file_bytes` or the image dimensions
/// exceed preview limits, and [`PictureError::Unreadable`] for any I/O or decode failure.
pub fn decode_preview_from_file(
    path: &Path,
    max_side: u32,
    max_file_bytes: u64,
) -> Result<PreviewPicture, PictureError> {
    let file = File::open(path).map_err(|_| PictureError::Unreadable)?;
    decode_preview_from_opened_file(file, max_side, max_file_bytes)
}

/// Read an already-opened regular picture file and decode it through [`decode_preview`]
/// without reopening the path.
///
/// # Errors
/// [`PictureError::TooLarge`] when the file exceeds `max_file_bytes` or the image dimensions
/// exceed preview limits, and [`PictureError::Unreadable`] for any I/O or decode failure.
pub fn decode_preview_from_opened_file(
    file: File,
    max_side: u32,
    max_file_bytes: u64,
) -> Result<PreviewPicture, PictureError> {
    decode_preview_from_opened_file_cancellable(file, max_side, max_file_bytes, || false)
}

pub(crate) fn read_bounded_opened_file_cancellable(
    file: File,
    max_file_bytes: u64,
    is_cancelled: &impl Fn() -> bool,
) -> Result<Vec<u8>, PictureError> {
    if is_cancelled() {
        return Err(PictureError::Unreadable);
    }
    let meta = file.metadata().map_err(|_| PictureError::Unreadable)?;
    if !meta.file_type().is_file() {
        return Err(PictureError::Unreadable);
    }
    if meta.len() > max_file_bytes {
        return Err(PictureError::TooLarge);
    }
    let cap = usize::try_from(meta.len().min(max_file_bytes)).unwrap_or(0);
    let mut bytes = Vec::with_capacity(cap);
    let mut limited = file.take(max_file_bytes.saturating_add(1));
    let mut chunk = [0u8; 16 * 1024];
    loop {
        if is_cancelled() {
            return Err(PictureError::Unreadable);
        }
        let read = limited.read(&mut chunk).map_err(|_| PictureError::Unreadable)?;
        if read == 0 {
            break;
        }
        bytes.extend_from_slice(&chunk[..read]);
        if (bytes.len() as u64) > max_file_bytes {
            return Err(PictureError::TooLarge);
        }
    }
    Ok(bytes)
}

pub(crate) fn decode_preview_from_opened_file_cancellable(
    file: File,
    max_side: u32,
    max_file_bytes: u64,
    is_cancelled: impl Fn() -> bool,
) -> Result<PreviewPicture, PictureError> {
    let bytes = read_bounded_opened_file_cancellable(file, max_file_bytes, &is_cancelled)?;
    decode_preview_cancellable(&bytes, max_side, &is_cancelled)
}

/// Decode a PNG, JPEG, GIF (first frame), WebP or BMP picture. The result is at most
/// `max_side` pixels wide and high.
///
/// # Errors
/// [`PictureError::TooLarge`] when the picture is above the side, pixel count, or memory limit,
/// and [`PictureError::Unreadable`] for each other decode failure.
pub fn decode_preview(bytes: &[u8], max_side: u32) -> Result<PreviewPicture, PictureError> {
    decode_preview_cancellable(bytes, max_side, &|| false)
}

pub(crate) fn decode_preview_cancellable(
    bytes: &[u8],
    max_side: u32,
    is_cancelled: &dyn Fn() -> bool,
) -> Result<PreviewPicture, PictureError> {
    if is_cancelled() {
        return Err(PictureError::Unreadable);
    }
    let mut probe = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| PictureError::Unreadable)?;
    probe.limits(decode_limits());
    let (header_w, header_h) = probe.into_dimensions().map_err(|error| match error {
        image::ImageError::Limits(_) => PictureError::TooLarge,
        _ => PictureError::Unreadable,
    })?;
    let _ = validate_dimensions(header_w, header_h)?;
    if is_cancelled() {
        return Err(PictureError::Unreadable);
    }

    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| PictureError::Unreadable)?;
    reader.limits(decode_limits());
    let picture = reader.decode().map_err(|error| match error {
        image::ImageError::Limits(_) => PictureError::TooLarge,
        _ => PictureError::Unreadable,
    })?;
    let file_size = validate_dimensions(picture.width(), picture.height())?;
    if is_cancelled() {
        return Err(PictureError::Unreadable);
    }
    let max_side = max_side.max(1);
    let picture = if file_size.iter().any(|side| *side > max_side) {
        picture.resize(max_side, max_side, FilterType::Triangle)
    } else {
        picture
    };
    if is_cancelled() {
        return Err(PictureError::Unreadable);
    }
    let rgba = picture.into_rgba8();
    Ok(PreviewPicture {
        file_size,
        size: [rgba.width(), rgba.height()],
        rgba: rgba.into_raw(),
    })
}

#[cfg(test)]
mod tests {
    use image::{ImageFormat, Rgba, RgbaImage};
    use tempfile::TempDir;

    use super::*;

    fn encoded(width: u32, height: u32, format: ImageFormat) -> Vec<u8> {
        let picture = image::DynamicImage::ImageRgba8(RgbaImage::from_pixel(width, height, Rgba([200, 40, 40, 255])));
        let picture = if format == ImageFormat::Jpeg {
            image::DynamicImage::ImageRgb8(picture.into_rgb8())
        } else {
            picture
        };
        let mut bytes = Cursor::new(Vec::new());
        picture.write_to(&mut bytes, format).expect("encode");
        bytes.into_inner()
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

    fn patch_png_dimensions(png: &mut [u8], width: u32, height: u32) {
        png[16..20].copy_from_slice(&width.to_be_bytes());
        png[20..24].copy_from_slice(&height.to_be_bytes());
        let header_crc = crc32(&png[12..29]);
        png[29..33].copy_from_slice(&header_crc.to_be_bytes());
    }

    #[test]
    fn picture_preview_decodes_each_type_and_keeps_the_file_size() {
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::WebP,
            ImageFormat::Bmp,
        ] {
            let small = decode_preview(&encoded(40, 20, format), 64).expect("small picture");
            assert_eq!((small.file_size, small.size), ([40, 20], [40, 20]), "{format:?}");
            assert_eq!(small.rgba.len(), 40 * 20 * 4);

            let large = decode_preview(&encoded(400, 100, format), 64).expect("large picture");
            assert_eq!((large.file_size, large.size), ([400, 100], [64, 16]), "{format:?}");
            assert_eq!(large.rgba.len(), 64 * 16 * 4);
        }
    }

    #[test]
    fn picture_preview_refuses_data_that_is_not_a_picture_or_is_too_large() {
        assert_eq!(decode_preview(b"", 64), Err(PictureError::Unreadable));
        assert_eq!(
            decode_preview(b"\x89PNG\r\n\x1a\nnot a picture", 64),
            Err(PictureError::Unreadable)
        );
        let mut cut = encoded(40, 20, ImageFormat::Png);
        cut.truncate(cut.len() / 2);
        assert_eq!(decode_preview(&cut, 64), Err(PictureError::Unreadable));

        // A PNG header that declares more pixels than MAX_PICTURE_SIDE, without the pixel data.
        let mut huge_side = encoded(40, 20, ImageFormat::Png);
        patch_png_dimensions(&mut huge_side, MAX_PICTURE_SIDE + 1, 20);
        assert_eq!(decode_preview(&huge_side, 64), Err(PictureError::TooLarge));

        // A PNG header within MAX_PICTURE_SIDE on each axis but exceeding MAX_PICTURE_PIXELS (10000x10000 = 100M > 64M).
        let mut huge_pixels = encoded(40, 20, ImageFormat::Png);
        patch_png_dimensions(&mut huge_pixels, 10_000, 10_000);
        assert_eq!(decode_preview(&huge_pixels, 64), Err(PictureError::TooLarge));
    }

    #[test]
    fn probe_dimensions_reads_header_only_and_enforces_caps() {
        let dir = TempDir::new().expect("tempdir");
        for (ext, format) in [
            ("png", ImageFormat::Png),
            ("jpg", ImageFormat::Jpeg),
            ("gif", ImageFormat::Gif),
            ("webp", ImageFormat::WebP),
            ("bmp", ImageFormat::Bmp),
        ] {
            let path = dir.path().join(format!("sample.{ext}"));
            let bytes = encoded(320, 180, format);
            std::fs::write(&path, &bytes).expect("write sample");
            let dims = probe_dimensions_from_file(&path, MAX_PICTURE_FILE_BYTES).expect("probe header");
            assert_eq!(dims, [320, 180], "{format:?}");
        }

        // File larger than max_file_bytes is rejected before parsing.
        let big_path = dir.path().join("too_big.png");
        let png = encoded(40, 20, ImageFormat::Png);
        std::fs::write(&big_path, &png).expect("write");
        assert_eq!(probe_dimensions_from_file(&big_path, 16), Err(PictureError::TooLarge));
        assert_eq!(decode_preview_from_file(&big_path, 64, 16), Err(PictureError::TooLarge));
    }

    #[test]
    fn truncated_and_corrupt_files_of_every_format_return_error_without_panic() {
        for format in [
            ImageFormat::Png,
            ImageFormat::Jpeg,
            ImageFormat::Gif,
            ImageFormat::WebP,
            ImageFormat::Bmp,
        ] {
            let valid = encoded(32, 24, format);
            // Every prefix truncation must either return Err or Ok without panicking;
            // short prefixes must definitely fail.
            for len in [0usize, 1, 2, 4, 8, 12, 16, valid.len() / 3, valid.len() / 2] {
                if len < valid.len() {
                    let _ = decode_preview(&valid[..len], 64);
                }
            }
            assert!(
                decode_preview(&valid[..valid.len().min(8)], 64).is_err(),
                "8-byte prefix of {format:?} must fail"
            );

            // Corrupt payload bytes deterministically.
            let mut corrupted = valid.clone();
            for idx in (corrupted.len() / 4)..corrupted.len() {
                corrupted[idx] ^= 0xA5;
            }
            let _ = decode_preview(&corrupted, 64);
        }
    }
}
