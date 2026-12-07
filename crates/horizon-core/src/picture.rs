//! Decoding of a picture file for a preview in the UI.
//!
//! The bytes can come from a different computer, so the decode has limits on the picture size and on the memory,
//! and the result is not larger than the caller asks. Call it on a worker thread: a large picture takes time.

use std::io::Cursor;

use image::imageops::FilterType;
use image::{ImageReader, Limits};
use thiserror::Error;

/// The largest width or height of a picture file that the decode accepts.
pub const MAX_PICTURE_SIDE: u32 = 16_384;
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

/// Decode a PNG, JPEG, GIF or WebP picture. The result is at most `max_side` pixels wide and high.
///
/// # Errors
/// [`PictureError::TooLarge`] when the picture is above the size or memory limit, and
/// [`PictureError::Unreadable`] for each other decode failure.
pub fn decode_preview(bytes: &[u8], max_side: u32) -> Result<PreviewPicture, PictureError> {
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|_| PictureError::Unreadable)?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_PICTURE_SIDE);
    limits.max_image_height = Some(MAX_PICTURE_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let picture = reader.decode().map_err(|error| match error {
        image::ImageError::Limits(_) => PictureError::TooLarge,
        _ => PictureError::Unreadable,
    })?;
    let file_size = [picture.width(), picture.height()];
    if file_size.contains(&0) {
        return Err(PictureError::Unreadable);
    }
    let max_side = max_side.max(1);
    let picture = if file_size.iter().any(|side| *side > max_side) {
        picture.resize(max_side, max_side, FilterType::Triangle)
    } else {
        picture
    };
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

    #[test]
    fn picture_preview_decodes_each_type_and_keeps_the_file_size() {
        for format in [ImageFormat::Png, ImageFormat::Jpeg, ImageFormat::Gif, ImageFormat::WebP] {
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

        // A PNG header that declares more pixels than the limit, without the pixel data.
        let mut huge = encoded(40, 20, ImageFormat::Png);
        huge[16..20].copy_from_slice(&(MAX_PICTURE_SIDE + 1).to_be_bytes());
        let header_crc = crc32(&huge[12..29]);
        huge[29..33].copy_from_slice(&header_crc.to_be_bytes());
        assert_eq!(decode_preview(&huge, 64), Err(PictureError::TooLarge));
    }
}
