use std::borrow::Cow;
use std::path::PathBuf;

use horizon_sync_protocol::{
    MAX_DEVICE_FRAME_BYTES, MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_QUALITY,
    MIN_DEVICE_FRAMEBUFFER_HEIGHT, MIN_DEVICE_FRAMEBUFFER_WIDTH, MIN_DEVICE_QUALITY,
};
use openh264::encoder::{
    BitRate, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, Profile, SpsPpsStrategy, UsageType,
};
use openh264::formats::{RgbaSliceU8, YUVBuffer};

use super::DeviceVideoError;
use super::library::{current_target_library, load_verified_api};

/// Maximum number of frames between H.264 key frames so the hub's 120-frame group cap is not hit.
pub const H264_KEY_FRAME_INTERVAL: u32 = 90;

/// Minimum encoder target bitrate when stepping down for oversized frames (250 kbit/s).
pub const MIN_H264_BITRATE_BPS: u32 = 250_000;

/// Parameters for creating one per-panel H.264 encoder stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct H264EncodeParams {
    pub width: u32,
    pub height: u32,
    pub target_bitrate_bps: u32,
    pub max_fps: u32,
}

/// One Annex B H.264 access unit returned by a [`DeviceH264Encoder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedH264Frame {
    pub data: Vec<u8>,
    pub key_frame: bool,
}

/// Per-panel H.264 encoder abstraction so unit tests can inject a deterministic fake encoder.
pub trait DeviceH264Encoder: Send {
    /// Encode one RGBA frame of `width` x `height` (even dimensions) into one Annex B access unit.
    ///
    /// # Errors
    /// Returns [`DeviceVideoError`] on invalid input geometry or encoder failure.
    fn encode_rgba(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        force_key_frame: bool,
    ) -> Result<EncodedH264Frame, DeviceVideoError>;
}

/// Factory creating fresh per-panel [`DeviceH264Encoder`] instances.
pub trait DeviceH264EncoderFactory: Send + Sync {
    /// Create a new encoder configured for `params`.
    ///
    /// # Errors
    /// Returns [`DeviceVideoError`] if the runtime library cannot be verified/loaded or init fails.
    fn create(&self, params: H264EncodeParams) -> Result<Box<dyn DeviceH264Encoder>, DeviceVideoError>;
}

/// Map watcher `quality` (30..=90) to target H.264 bitrate in bits per second.
///
/// Piecewise linear anchor points:
/// - `30` -> `500_000` bps (0.50 Mbit/s)
/// - `50` -> `1_000_000` bps (1.00 Mbit/s)
/// - `55` -> `1_250_000` bps (1.25 Mbit/s, unfocused default)
/// - `70` -> `2_000_000` bps (2.00 Mbit/s, default)
/// - `75` -> `2_500_000` bps (2.50 Mbit/s, focused default)
/// - `90` -> `4_000_000` bps (4.00 Mbit/s)
#[must_use]
pub fn quality_to_bitrate_bps(quality: u32) -> u32 {
    let q = quality.clamp(MIN_DEVICE_QUALITY, MAX_DEVICE_QUALITY);
    if q <= 50 {
        500_000 + (q - 30) * 25_000
    } else if q <= 70 {
        1_000_000 + (q - 50) * 50_000
    } else {
        2_000_000 + (q - 70) * 100_000
    }
}

/// Compute proportionally downscaled even dimensions `(width, height)` without upscaling.
#[must_use]
pub fn even_bounded_dimensions(src_w: u32, src_h: u32, max_w: u32, max_h: u32) -> Option<(u32, u32)> {
    if src_w < 2 || src_h < 2 {
        return None;
    }
    let cap_w = max_w.clamp(MIN_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_FRAMEBUFFER_WIDTH);
    let cap_h = max_h.clamp(MIN_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_HEIGHT);
    let (raw_w, raw_h) = if src_w <= cap_w && src_h <= cap_h {
        (src_w, src_h)
    } else {
        let scale = (f64::from(cap_w) / f64::from(src_w)).min(f64::from(cap_h) / f64::from(src_h));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let w = ((f64::from(src_w) * scale).round() as u32).clamp(2, cap_w.min(src_w));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let h = ((f64::from(src_h) * scale).round() as u32).clamp(2, cap_h.min(src_h));
        (w, h)
    };
    let even_w = (raw_w & !1).max(2);
    let even_h = (raw_h & !1).max(2);
    Some((even_w, even_h))
}

/// Downscale RGBA pixels to `(dst_w, dst_h)` using nearest-neighbor sampling when dimensions differ.
#[must_use]
pub fn scale_rgba_for_h264(src_dims: (u32, u32), rgba: &[u8], dst_dims: (u32, u32)) -> Cow<'_, [u8]> {
    if src_dims == dst_dims {
        return Cow::Borrowed(rgba);
    }
    let (sw, sh, dw, dh) = (
        src_dims.0 as usize,
        src_dims.1 as usize,
        dst_dims.0 as usize,
        dst_dims.1 as usize,
    );
    let mut out = vec![0u8; dw.saturating_mul(dh).saturating_mul(4)];
    for y in 0..dh {
        let sy = (y * sh / dh).min(sh.saturating_sub(1));
        for x in 0..dw {
            let sx = (x * sw / dw).min(sw.saturating_sub(1));
            let s_idx = (sy * sw + sx) * 4;
            let d_idx = (y * dw + x) * 4;
            if let (Some(src_px), Some(dst_px)) = (rgba.get(s_idx..s_idx + 4), out.get_mut(d_idx..d_idx + 4)) {
                dst_px.copy_from_slice(src_px);
            }
        }
    }
    Cow::Owned(out)
}

/// Real `OpenH264` encoder factory that re-verifies the pinned SHA-256 on every load.
pub struct OpenH264EncoderFactory {
    library_path: PathBuf,
}

impl OpenH264EncoderFactory {
    #[must_use]
    pub fn new(library_path: PathBuf) -> Self {
        Self { library_path }
    }
}

impl DeviceH264EncoderFactory for OpenH264EncoderFactory {
    fn create(&self, params: H264EncodeParams) -> Result<Box<dyn DeviceH264Encoder>, DeviceVideoError> {
        let encoder = OpenH264DeviceEncoder::new(&self.library_path, params)?;
        Ok(Box::new(encoder))
    }
}

/// One per-panel `OpenH264` software encoder configured for real-time screen content.
pub struct OpenH264DeviceEncoder {
    encoder: Encoder,
    yuv: YUVBuffer,
    width: u32,
    height: u32,
}

impl OpenH264DeviceEncoder {
    /// Verify and load the pinned library, then initialize an `OpenH264` encoder with screen-content
    /// real-time settings, 1 thread, constrained baseline profile (no B-frames), and periodic IDR.
    ///
    /// # Errors
    /// Returns [`DeviceVideoError`] if geometry is invalid, library verification fails, or init fails.
    pub fn new(library_path: &std::path::Path, params: H264EncodeParams) -> Result<Self, DeviceVideoError> {
        if params.width < 2 || params.height < 2 || !params.width.is_multiple_of(2) || !params.height.is_multiple_of(2)
        {
            return Err(DeviceVideoError::InvalidGeometry {
                width: params.width,
                height: params.height,
            });
        }
        let entry = current_target_library().ok_or(super::OpenH264LibraryError::UnsupportedTarget {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        })?;
        let api = load_verified_api(library_path, entry)?;
        #[allow(clippy::cast_precision_loss)]
        let max_fps_hz = params.max_fps.max(1) as f32;
        let config = EncoderConfig::new()
            .usage_type(UsageType::ScreenContentRealTime)
            .num_threads(1)
            .profile(Profile::Baseline)
            .rate_control_mode(openh264::encoder::RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(params.target_bitrate_bps.max(MIN_H264_BITRATE_BPS)))
            .max_frame_rate(FrameRate::from_hz(max_fps_hz))
            .skip_frames(false)
            .adaptive_quantization(false)
            .background_detection(false)
            .sps_pps_strategy(SpsPpsStrategy::ConstantId)
            .intra_frame_period(IntraFramePeriod::from_num_frames(H264_KEY_FRAME_INTERVAL))
            .debug(false);
        let encoder =
            Encoder::with_api_config(api, config).map_err(|err| DeviceVideoError::EncoderInit(err.to_string()))?;
        let yuv = YUVBuffer::new(params.width as usize, params.height as usize);
        Ok(Self {
            encoder,
            yuv,
            width: params.width,
            height: params.height,
        })
    }
}

impl DeviceH264Encoder for OpenH264DeviceEncoder {
    fn encode_rgba(
        &mut self,
        rgba: &[u8],
        width: u32,
        height: u32,
        force_key_frame: bool,
    ) -> Result<EncodedH264Frame, DeviceVideoError> {
        if width != self.width || height != self.height {
            return Err(DeviceVideoError::InvalidGeometry { width, height });
        }
        let expected = (width as usize).saturating_mul(height as usize).saturating_mul(4);
        if rgba.len() != expected {
            return Err(DeviceVideoError::InvalidRgbaLength {
                expected,
                actual: rgba.len(),
            });
        }
        self.yuv
            .read_rgba8(RgbaSliceU8::new(rgba, (width as usize, height as usize)));
        if force_key_frame {
            self.encoder.force_intra_frame();
        }
        let bitstream = self
            .encoder
            .encode(&self.yuv)
            .map_err(|err| DeviceVideoError::EncodeFailed(err.to_string()))?;
        let key_frame = matches!(bitstream.frame_type(), FrameType::IDR | FrameType::I);
        let data = bitstream.to_vec();
        if !has_annex_b_start_code(&data) {
            return Err(DeviceVideoError::InvalidBitstream);
        }
        Ok(EncodedH264Frame { data, key_frame })
    }
}

#[must_use]
pub(crate) fn has_annex_b_start_code(data: &[u8]) -> bool {
    data.starts_with(&[0x00, 0x00, 0x01]) || data.starts_with(&[0x00, 0x00, 0x00, 0x01])
}

/// Output of one bounded H.264 encode attempt on a panel stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct H264StreamOutput {
    pub(crate) encoded_width: u32,
    pub(crate) encoded_height: u32,
    pub(crate) data: Vec<u8>,
    pub(crate) key_frame: bool,
    pub(crate) stream_id: u64,
}

/// One frame for [`H264PanelStream::encode_bounded`].
pub(crate) struct H264FrameRequest<'a> {
    pub(crate) fb_dims: (u32, u32),
    pub(crate) rgba: &'a [u8],
    pub(crate) bounds: (u32, u32),
    pub(crate) target_bitrate_bps: u32,
    /// The frame rate that the watchers asked for. It must not follow the encode budget:
    /// a change of the encoder parameters starts a new stream with a key frame.
    pub(crate) max_fps: u32,
    pub(crate) force_key_frame: bool,
}

/// Stateful per-panel H.264 stream managing encoder lifetime, key frame cadence (at least every
/// [`H264_KEY_FRAME_INTERVAL`] frames), `stream_id` bumps on restart or dimension changes, and
/// bounded retries so no frame ever exceeds [`MAX_DEVICE_FRAME_BYTES`].
pub(crate) struct H264PanelStream {
    encoder: Box<dyn DeviceH264Encoder>,
    /// The parameters that the demand asked for.
    requested: H264EncodeParams,
    /// The parameters of the encoder. They are smaller than `requested` after an oversized frame.
    params: H264EncodeParams,
    stream_id: u64,
    frames_since_key_frame: u32,
}

impl H264PanelStream {
    /// Encode one frame into a bounded Annex B H.264 access unit, creating or restarting the
    /// encoder as needed. Never returns a frame above `MAX_DEVICE_FRAME_BYTES`.
    ///
    /// A stream that had to shrink after an oversized frame stays small until its next periodic
    /// key frame, then tries the requested parameters again.
    pub(crate) fn encode_bounded(
        slot: &mut Option<Self>,
        factory: &dyn DeviceH264EncoderFactory,
        next_stream_id: &mut u64,
        request: &H264FrameRequest<'_>,
    ) -> Result<Option<H264StreamOutput>, DeviceVideoError> {
        let (fb_dims, rgba) = (request.fb_dims, request.rgba);
        let Some((enc_w, enc_h)) = even_bounded_dimensions(fb_dims.0, fb_dims.1, request.bounds.0, request.bounds.1)
        else {
            return Ok(None);
        };
        let desired = H264EncodeParams {
            width: enc_w,
            height: enc_h,
            target_bitrate_bps: request.target_bitrate_bps.max(MIN_H264_BITRATE_BPS),
            max_fps: request.max_fps.max(1),
        };
        let needs_restart = slot.as_ref().is_none_or(|active| {
            active.requested != desired
                || (active.params != desired && active.frames_since_key_frame >= H264_KEY_FRAME_INTERVAL)
        });
        if needs_restart {
            *slot = Some(Self::start_new(factory, next_stream_id, desired, desired)?);
        }
        let Some(active) = slot.as_mut() else {
            return Ok(None);
        };
        let must_key = request.force_key_frame
            || active.frames_since_key_frame == 0
            || active.frames_since_key_frame >= H264_KEY_FRAME_INTERVAL;
        let (cur_w, cur_h) = (active.params.width, active.params.height);
        let scaled = scale_rgba_for_h264(fb_dims, rgba, (cur_w, cur_h));
        let frame = active.encoder.encode_rgba(&scaled, cur_w, cur_h, must_key)?;
        if has_annex_b_start_code(&frame.data) && frame.data.len() <= MAX_DEVICE_FRAME_BYTES {
            active.record_emitted(frame.key_frame);
            return Ok(Some(H264StreamOutput {
                encoded_width: cur_w,
                encoded_height: cur_h,
                data: frame.data,
                key_frame: frame.key_frame,
                stream_id: active.stream_id,
            }));
        }

        // Oversized frame: retry smaller (lower bitrate first, then downscale up to two steps).
        let retry_plans = [
            H264EncodeParams {
                target_bitrate_bps: (desired.target_bitrate_bps / 2).max(MIN_H264_BITRATE_BPS),
                ..desired
            },
            H264EncodeParams {
                width: ((desired.width / 2) & !1).max(2),
                height: ((desired.height / 2) & !1).max(2),
                target_bitrate_bps: MIN_H264_BITRATE_BPS,
                max_fps: desired.max_fps,
            },
            H264EncodeParams {
                width: ((desired.width / 4) & !1).max(2),
                height: ((desired.height / 4) & !1).max(2),
                target_bitrate_bps: MIN_H264_BITRATE_BPS,
                max_fps: desired.max_fps,
            },
        ];
        for plan in retry_plans {
            let mut candidate = Self::start_new(factory, next_stream_id, desired, plan)?;
            let retry_rgba = scale_rgba_for_h264(fb_dims, rgba, (plan.width, plan.height));
            let retry_frame = candidate
                .encoder
                .encode_rgba(&retry_rgba, plan.width, plan.height, true)?;
            if has_annex_b_start_code(&retry_frame.data) && retry_frame.data.len() <= MAX_DEVICE_FRAME_BYTES {
                candidate.record_emitted(retry_frame.key_frame);
                let stream_id = candidate.stream_id;
                *slot = Some(candidate);
                return Ok(Some(H264StreamOutput {
                    encoded_width: plan.width,
                    encoded_height: plan.height,
                    data: retry_frame.data,
                    key_frame: retry_frame.key_frame,
                    stream_id,
                }));
            }
        }
        // Drop the broken stream so the next tick starts cleanly; never emit an oversized frame.
        *slot = None;
        Ok(None)
    }

    fn start_new(
        factory: &dyn DeviceH264EncoderFactory,
        next_stream_id: &mut u64,
        requested: H264EncodeParams,
        params: H264EncodeParams,
    ) -> Result<Self, DeviceVideoError> {
        let encoder = factory.create(params)?;
        *next_stream_id = next_stream_id.saturating_add(1).max(1);
        Ok(Self {
            encoder,
            requested,
            params,
            stream_id: *next_stream_id,
            frames_since_key_frame: 0,
        })
    }

    fn record_emitted(&mut self, key_frame: bool) {
        if key_frame {
            self.frames_since_key_frame = 1;
        } else {
            self.frames_since_key_frame = self.frames_since_key_frame.saturating_add(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quality_to_bitrate_mapping_is_monotonic_and_matches_anchors() {
        assert_eq!(quality_to_bitrate_bps(10), 500_000);
        assert_eq!(quality_to_bitrate_bps(30), 500_000);
        assert_eq!(quality_to_bitrate_bps(50), 1_000_000);
        assert_eq!(quality_to_bitrate_bps(55), 1_250_000);
        assert_eq!(quality_to_bitrate_bps(70), 2_000_000);
        assert_eq!(quality_to_bitrate_bps(75), 2_500_000);
        assert_eq!(quality_to_bitrate_bps(90), 4_000_000);
        assert_eq!(quality_to_bitrate_bps(100), 4_000_000);

        let mut prev = 0;
        for q in 30..=90 {
            let bps = quality_to_bitrate_bps(q);
            assert!(bps >= prev, "bitrate decreased at q={q}");
            prev = bps;
        }
    }

    #[test]
    fn even_bounded_dimensions_never_upscales_and_returns_even_pairs() {
        assert_eq!(even_bounded_dimensions(1_280, 720, 1_920, 1_080), Some((1_280, 720)));
        assert_eq!(even_bounded_dimensions(1_281, 721, 1_920, 1_080), Some((1_280, 720)));
        assert_eq!(even_bounded_dimensions(2_560, 1_440, 1_280, 720), Some((1_280, 720)));
        assert_eq!(even_bounded_dimensions(1_920, 1_080, 1_920, 720), Some((1_280, 720)));
        assert_eq!(even_bounded_dimensions(1, 720, 1_280, 720), None);
    }

    #[test]
    #[ignore = "downloads the vendor library"]
    fn real_openh264_library_downloads_and_encodes_60_frames_at_720p() {
        use std::time::Instant;

        use horizon_sync_protocol::MAX_DEVICE_FRAME_BYTES;

        use super::super::library::ensure_current_target_library;

        let dir = tempfile::tempdir().expect("tempdir");
        let lib_path = ensure_current_target_library(dir.path()).expect("download and verify library");
        assert!(lib_path.exists());

        let (width, height) = (1_280u32, 720u32);
        let target_fps = 30u32;
        let mut encoder = OpenH264DeviceEncoder::new(
            &lib_path,
            H264EncodeParams {
                width,
                height,
                target_bitrate_bps: quality_to_bitrate_bps(70),
                max_fps: target_fps,
            },
        )
        .expect("init real OpenH264 encoder");

        let frame_count = 60u32;
        let mut rgba = vec![0u8; (width as usize) * (height as usize) * 4];
        let mut total_bytes = 0usize;
        let mut total_encode = std::time::Duration::ZERO;

        for idx in 0..frame_count {
            // Paint a synthetic desktop-like scrolling bar so deltas have real motion.
            let bar_y = ((idx * 11) % height) as usize;
            for y in 0..(height as usize) {
                let row = y * (width as usize) * 4;
                let (r, g, b) = if (bar_y..bar_y.saturating_add(24)).contains(&y) {
                    (40u8, 180u8, 240u8)
                } else {
                    (24u8, 28u8, 36u8)
                };
                for px in rgba[row..row + (width as usize) * 4].as_chunks_mut::<4>().0 {
                    px[0] = r;
                    px[1] = g;
                    px[2] = b;
                    px[3] = 255;
                }
            }
            let started = Instant::now();
            let access_unit = encoder
                .encode_rgba(&rgba, width, height, idx == 0)
                .expect("encode frame");
            total_encode += started.elapsed();
            assert!(has_annex_b_start_code(&access_unit.data), "frame {idx} missing Annex B");
            assert!(
                access_unit.data.len() <= MAX_DEVICE_FRAME_BYTES,
                "frame {idx} exceeded 512 KiB: {} bytes",
                access_unit.data.len()
            );
            if idx == 0 {
                assert!(access_unit.key_frame, "first frame must be a key frame");
            }
            total_bytes += access_unit.data.len();
        }

        let avg_ms = total_encode.as_secs_f64() * 1_000.0 / f64::from(frame_count);
        let duration_secs = f64::from(frame_count) / f64::from(target_fps);
        let total_bits = u32::try_from(total_bytes * 8).expect("small total");
        let bitrate_kbps = f64::from(total_bits) / (duration_secs * 1_000.0);
        eprintln!(
            "openh264 1280x720 x{frame_count}: avg={avg_ms:.2} ms/frame, total={total_bytes} bytes, bitrate={bitrate_kbps:.1} kbit/s"
        );
    }
}
