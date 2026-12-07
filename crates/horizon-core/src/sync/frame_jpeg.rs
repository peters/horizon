use image::ColorType;
use image::codecs::jpeg::JpegEncoder;

/// Encode a tightly packed RGB8 frame as a baseline JPEG with the given quality.
///
/// Returns `None` when either dimension is zero, `rgb.len()` is not
/// `width * height * 3`, the encoder fails, or the encoded output is empty.
#[must_use]
pub(crate) fn encode_rgb_jpeg(width: u32, height: u32, rgb: &[u8], quality: u8) -> Option<Vec<u8>> {
    if width == 0 || height == 0 {
        return None;
    }
    let expected_len = usize::try_from(width)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?
        .checked_mul(3)?;
    if rgb.len() != expected_len {
        return None;
    }
    let mut buf = Vec::new();
    let mut encoder = JpegEncoder::new_with_quality(&mut buf, quality);
    encoder.encode(rgb, width, height, ColorType::Rgb8.into()).ok()?;
    (!buf.is_empty()).then_some(buf)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::time::{Duration, Instant};

    use horizon_sync_protocol::{MAX_BROWSER_FRAME_BYTES, MAX_DEVICE_FRAME_BYTES};
    use image::{ImageFormat, ImageReader};

    use super::encode_rgb_jpeg;

    // Measured on synthetic_ui_frame(320, 240): q50=4.533, q75=2.974, q85=2.094 (~50% headroom).
    const MAX_MAE_Q50: f64 = 6.8;
    const MAX_MAE_Q75: f64 = 4.5;
    const MAX_MAE_Q85: f64 = 3.2;

    fn synthetic_ui_frame(width: u32, height: u32) -> Vec<u8> {
        let (cols, rows) = (width as usize, height as usize);
        let mut rgb = vec![0u8; cols * rows * 3];
        let gradient_end = (rows / 5).max(1);
        for row in 0..rows {
            for col in 0..cols {
                let pixel = if row < gradient_end {
                    let red = u8::try_from((col * 255) / cols.max(1)).unwrap_or(255);
                    let green = u8::try_from((row * 255) / gradient_end.max(1)).unwrap_or(255);
                    let blue = 255u8.saturating_sub(red / 2);
                    [red, green, blue]
                } else {
                    let in_glyph_row = (row % 18) >= 4 && (row % 18) < 14;
                    let in_glyph_col = (col % 12) >= 2 && (col % 12) < 9;
                    let in_margin = col < cols / 16 || col >= cols.saturating_sub(cols / 16);
                    if !in_margin && in_glyph_row && in_glyph_col && ((col / 12 + row / 18) % 3 != 0) {
                        [24, 28, 36]
                    } else {
                        [242, 244, 248]
                    }
                };
                let idx = (row * cols + col) * 3;
                rgb[idx..idx + 3].copy_from_slice(&pixel);
            }
        }
        rgb
    }

    fn decode_jpeg_checked(jpeg: &[u8], expected_w: u32, expected_h: u32) -> Vec<u8> {
        let header_dims = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg)
            .into_dimensions()
            .expect("valid jpeg header");
        assert_eq!(header_dims, (expected_w, expected_h));
        let decoded = ImageReader::with_format(Cursor::new(jpeg), ImageFormat::Jpeg)
            .decode()
            .expect("decode jpeg")
            .into_rgb8();
        assert_eq!(decoded.dimensions(), (expected_w, expected_h));
        decoded.into_raw()
    }

    fn mean_abs_channel_error(a: &[u8], b: &[u8]) -> f64 {
        assert_eq!(a.len(), b.len());
        let sum: u64 = a
            .iter()
            .zip(b.iter())
            .map(|(&lhs, &rhs)| u64::from(lhs.abs_diff(rhs)))
            .sum();
        #[allow(clippy::cast_precision_loss)]
        {
            sum as f64 / a.len() as f64
        }
    }

    #[test]
    fn synthetic_frame_roundtrips_within_quality_error_and_size_bounds() {
        let (w, h) = (320, 240);
        let raw = synthetic_ui_frame(w, h);

        let j50 = encode_rgb_jpeg(w, h, &raw, 50).expect("encode q50");
        let j75 = encode_rgb_jpeg(w, h, &raw, 75).expect("encode q75");
        let j85 = encode_rgb_jpeg(w, h, &raw, 85).expect("encode q85");

        assert!(j50.len() <= j75.len(), "q50 {} > q75 {}", j50.len(), j75.len());
        assert!(j75.len() <= j85.len(), "q75 {} > q85 {}", j75.len(), j85.len());
        assert!(j85.len() < raw.len(), "q85 {} >= raw {}", j85.len(), raw.len());

        let mae50 = mean_abs_channel_error(&raw, &decode_jpeg_checked(&j50, w, h));
        let mae75 = mean_abs_channel_error(&raw, &decode_jpeg_checked(&j75, w, h));
        let mae85 = mean_abs_channel_error(&raw, &decode_jpeg_checked(&j85, w, h));

        assert!(mae50 < MAX_MAE_Q50, "q50 mae {mae50:.3} >= {MAX_MAE_Q50}");
        assert!(mae75 < MAX_MAE_Q75, "q75 mae {mae75:.3} >= {MAX_MAE_Q75}");
        assert!(mae85 < MAX_MAE_Q85, "q85 mae {mae85:.3} >= {MAX_MAE_Q85}");
    }

    #[test]
    fn odd_dimensions_encode_and_decode_preserving_dimensions() {
        for (w, h) in [(1, 1), (1, 7), (7, 1), (17, 9), (255, 3)] {
            let raw = synthetic_ui_frame(w, h);
            let jpeg = encode_rgb_jpeg(w, h, &raw, 75).expect("encode odd size");
            let decoded = decode_jpeg_checked(&jpeg, w, h);
            assert_eq!(decoded.len(), raw.len());
        }
    }

    #[test]
    fn browser_bound_flat_frame_encodes_under_wire_cap() {
        let (w, h) = (1_920, 1_200);
        let raw = vec![120u8; (w as usize) * (h as usize) * 3];
        let jpeg = encode_rgb_jpeg(w, h, &raw, 75).expect("encode 1920x1200");
        assert!(jpeg.len() <= MAX_BROWSER_FRAME_BYTES);
        let decoded = decode_jpeg_checked(&jpeg, w, h);
        assert_eq!(decoded.len(), raw.len());
    }

    #[test]
    fn device_bound_flat_frame_encodes_under_wire_cap() {
        let (w, h) = (3_840, 2_160);
        let raw = vec![120u8; (w as usize) * (h as usize) * 3];
        let jpeg = encode_rgb_jpeg(w, h, &raw, 75).expect("encode 3840x2160");
        assert!(jpeg.len() <= MAX_DEVICE_FRAME_BYTES);
        let decoded = decode_jpeg_checked(&jpeg, w, h);
        assert_eq!(decoded.len(), raw.len());
    }

    #[test]
    fn refuses_zero_dimensions_and_mismatched_buffer_lengths() {
        assert!(encode_rgb_jpeg(0, 8, &[], 75).is_none());
        assert!(encode_rgb_jpeg(8, 0, &[], 75).is_none());
        assert!(encode_rgb_jpeg(0, 0, &[], 75).is_none());

        let exact = vec![0u8; 4 * 4 * 3];
        assert!(encode_rgb_jpeg(4, 4, &exact[..exact.len() - 1], 75).is_none());
        let mut long = exact;
        long.push(0);
        assert!(encode_rgb_jpeg(4, 4, &long, 75).is_none());
    }

    #[test]
    #[ignore = "measurement: run in release with --ignored --nocapture"]
    fn measure_frame_encode() {
        for (w, h) in [(390, 844), (1_280, 720), (1_920, 1_200)] {
            let raw = synthetic_ui_frame(w, h);
            for quality in [50u8, 75u8] {
                let mut best = Duration::MAX;
                let mut bytes = 0usize;
                for _ in 0..20 {
                    let start = Instant::now();
                    let jpeg = encode_rgb_jpeg(w, h, &raw, quality).expect("encode");
                    best = best.min(start.elapsed());
                    bytes = jpeg.len();
                }
                let best_ms = best.as_secs_f64() * 1_000.0;
                println!("{w}x{h} q={quality}: best_of_20={best_ms:.3} ms, bytes={bytes}");
            }
        }
    }
}
