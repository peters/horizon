#[cfg(test)]
use std::borrow::Cow;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    MAX_BROWSER_QUALITY, MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_QUALITY,
    MIN_BROWSER_QUALITY, MIN_DEVICE_FRAMEBUFFER_HEIGHT, MIN_DEVICE_FRAMEBUFFER_WIDTH, MIN_DEVICE_QUALITY,
};
use openh264::encoder::{
    BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, Profile, QpRange,
    SpsPpsStrategy, UsageType,
};
use openh264::formats::{RgbSliceU8, RgbaSliceU8, YUVBuffer};

use super::DeviceVideoError;
use super::library::{current_target_library, load_verified_api};

/// Maximum number of frames between H.264 key frames so the hub's 120-frame group cap is not hit.
pub const H264_KEY_FRAME_INTERVAL: u32 = 90;

/// Minimum encoder target bitrate when stepping down for oversized frames (250 kbit/s).
pub const MIN_H264_BITRATE_BPS: u32 = 250_000;

/// Lower quantizer bound preventing near-lossless QP bloat on static screen regions.
pub const H264_MIN_QP: u8 = 18;

/// Upper quantizer bound preventing severe QP 39–51 blockiness on screen text.
pub const H264_MAX_QP: u8 = 38;

/// Number of encoded frames before a degraded post-oversized stream retries target parameters.
pub const H264_FALLBACK_RECOVERY_FRAMES: u32 = 15;

/// Elapsed time before a degraded post-oversized stream retries target parameters.
pub const H264_FALLBACK_RECOVERY_DURATION: Duration = Duration::from_secs(2);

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

    /// Encode one RGB frame of `width` x `height` (even dimensions) into one Annex B access unit.
    ///
    /// The default implementation expands RGB to RGBA and delegates to [`Self::encode_rgba`];
    /// real encoders override this to feed RGB8 directly into YUV conversion without an extra copy.
    ///
    /// # Errors
    /// Returns [`DeviceVideoError`] on invalid input geometry or encoder failure.
    fn encode_rgb(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        force_key_frame: bool,
    ) -> Result<EncodedH264Frame, DeviceVideoError> {
        let expected = (width as usize).saturating_mul(height as usize).saturating_mul(3);
        if rgb.len() != expected {
            return Err(DeviceVideoError::InvalidRgbLength {
                expected,
                actual: rgb.len(),
            });
        }
        let mut rgba = Vec::with_capacity((width as usize).saturating_mul(height as usize).saturating_mul(4));
        for &[r, g, b] in rgb.as_chunks::<3>().0 {
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
        self.encode_rgba(&rgba, width, height, force_key_frame)
    }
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

const BROWSER_H264_LOW_KNEE: u32 = 50;
const BROWSER_H264_HIGH_KNEE: u32 = 75;

/// Map browser watcher `quality` (30..=85) to target H.264 bitrate in bits per second.
///
/// Piecewise linear anchor points (strictly bounded at or below [`quality_to_bitrate_bps`]):
/// - `30` -> `400_000` bps (0.40 Mbit/s)
/// - `50` -> `900_000` bps (0.90 Mbit/s)
/// - `75` -> `2_000_000` bps (2.00 Mbit/s, Balanced focused)
/// - `85` -> `3_000_000` bps (3.00 Mbit/s, Sharp focused)
#[must_use]
pub fn browser_quality_to_bitrate_bps(quality: u32) -> u32 {
    let q = quality.clamp(MIN_BROWSER_QUALITY, MAX_BROWSER_QUALITY);
    if q <= BROWSER_H264_LOW_KNEE {
        400_000 + (q - MIN_BROWSER_QUALITY) * 25_000
    } else if q <= BROWSER_H264_HIGH_KNEE {
        900_000 + (q - BROWSER_H264_LOW_KNEE) * 44_000
    } else {
        2_000_000 + (q - BROWSER_H264_HIGH_KNEE) * 100_000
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

/// Precomputed horizontal bilinear tap for zero-allocation downscaling.
#[derive(Clone, Copy, Debug)]
struct ScaleTap {
    off0: usize,
    off1: usize,
    w0: u32,
    w1: u32,
}

/// Downscale packed pixel buffers (`BPP` bytes per pixel) into a reusable destination buffer
/// using 8-bit fixed-point bilinear filtering and a precomputed horizontal tap table to avoid
/// per-pixel divisions and per-frame heap allocations while keeping small text crisp.
fn scale_pixels_into<const BPP: usize>(
    src_dims: (u32, u32),
    pixels: &[u8],
    dst_dims: (u32, u32),
    x_map_dims: &mut (u32, u32),
    x_map: &mut Vec<ScaleTap>,
    out: &mut Vec<u8>,
) {
    let (sw, sh, dw, dh) = (
        src_dims.0 as usize,
        src_dims.1 as usize,
        dst_dims.0 as usize,
        dst_dims.1 as usize,
    );
    let out_len = dw.saturating_mul(dh).saturating_mul(BPP);
    if out.len() != out_len {
        out.resize(out_len, 0);
    }
    if sw == 0 || sh == 0 || dw == 0 || dh == 0 {
        return;
    }
    let src_row_bytes = sw.saturating_mul(BPP);
    let Some(expected_src) = src_row_bytes.checked_mul(sh) else {
        return;
    };
    if pixels.len() < expected_src {
        return;
    }
    if *x_map_dims != (src_dims.0, dst_dims.0) || x_map.len() != dw {
        x_map.clear();
        x_map.reserve(dw);
        let max_sx = sw.saturating_sub(1);
        for x in 0..dw {
            let num = (2 * x + 1).saturating_mul(sw).saturating_sub(dw);
            let pos_fp = (num * 128) / dw;
            let sx0 = (pos_fp >> 8).min(max_sx);
            let sx1 = (sx0 + 1).min(max_sx);
            #[allow(clippy::cast_possible_truncation)]
            let w1 = if sx0 == sx1 { 0 } else { (pos_fp & 0xFF) as u32 };
            x_map.push(ScaleTap {
                off0: sx0 * BPP,
                off1: sx1 * BPP,
                w0: 256 - w1,
                w1,
            });
        }
        *x_map_dims = (src_dims.0, dst_dims.0);
    }
    let dst_row_bytes = dw * BPP;
    let max_sy = sh.saturating_sub(1);
    for (y, dst_row) in out.chunks_exact_mut(dst_row_bytes).enumerate() {
        let num = (2 * y + 1).saturating_mul(sh).saturating_sub(dh);
        let pos_fp = (num * 128) / dh;
        let sy0 = (pos_fp >> 8).min(max_sy);
        let sy1 = (sy0 + 1).min(max_sy);
        #[allow(clippy::cast_possible_truncation)]
        let wy1 = if sy0 == sy1 { 0 } else { (pos_fp & 0xFF) as u32 };
        let wy0 = 256 - wy1;
        let row0 = &pixels[sy0 * src_row_bytes..][..src_row_bytes];
        let row1 = &pixels[sy1 * src_row_bytes..][..src_row_bytes];
        for (dst_px, tap) in dst_row.as_chunks_mut::<BPP>().0.iter_mut().zip(x_map.iter()) {
            let p00 = &row0[tap.off0..tap.off0 + BPP];
            let p01 = &row0[tap.off1..tap.off1 + BPP];
            let p10 = &row1[tap.off0..tap.off0 + BPP];
            let p11 = &row1[tap.off1..tap.off1 + BPP];
            for ch in 0..BPP {
                let top = u32::from(p00[ch]) * tap.w0 + u32::from(p01[ch]) * tap.w1;
                let bot = u32::from(p10[ch]) * tap.w0 + u32::from(p11[ch]) * tap.w1;
                #[allow(clippy::cast_possible_truncation)]
                {
                    dst_px[ch] = ((top * wy0 + bot * wy1 + 32_768) >> 16) as u8;
                }
            }
        }
    }
}

/// Downscale packed pixel buffers (`BPP` bytes per pixel) to `(dst_w, dst_h)` using
/// 8-bit fixed-point bilinear filtering when dimensions differ, or borrow without copying when unchanged.
#[cfg(test)]
#[must_use]
fn scale_pixels_for_h264<const BPP: usize>(src_dims: (u32, u32), pixels: &[u8], dst_dims: (u32, u32)) -> Cow<'_, [u8]> {
    if src_dims == dst_dims {
        return Cow::Borrowed(pixels);
    }
    let mut x_map_dims = (0, 0);
    let mut x_map = Vec::new();
    let mut out = Vec::new();
    scale_pixels_into::<BPP>(src_dims, pixels, dst_dims, &mut x_map_dims, &mut x_map, &mut out);
    Cow::Owned(out)
}

/// Downscale RGB pixels to `(dst_w, dst_h)` using 8-bit fixed-point bilinear filtering when dimensions differ.
#[cfg(test)]
#[must_use]
pub fn scale_rgb_for_h264(src_dims: (u32, u32), rgb: &[u8], dst_dims: (u32, u32)) -> Cow<'_, [u8]> {
    scale_pixels_for_h264::<3>(src_dims, rgb, dst_dims)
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
            .complexity(Complexity::Low)
            .num_threads(1)
            .profile(Profile::Baseline)
            .rate_control_mode(openh264::encoder::RateControlMode::Bitrate)
            .bitrate(BitRate::from_bps(params.target_bitrate_bps.max(MIN_H264_BITRATE_BPS)))
            .qp(QpRange::new(H264_MIN_QP, H264_MAX_QP))
            .max_frame_rate(FrameRate::from_hz(max_fps_hz))
            .skip_frames(false)
            .adaptive_quantization(true)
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

impl OpenH264DeviceEncoder {
    fn finish_encode(&mut self, force_key_frame: bool) -> Result<EncodedH264Frame, DeviceVideoError> {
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
        self.finish_encode(force_key_frame)
    }

    fn encode_rgb(
        &mut self,
        rgb: &[u8],
        width: u32,
        height: u32,
        force_key_frame: bool,
    ) -> Result<EncodedH264Frame, DeviceVideoError> {
        if width != self.width || height != self.height {
            return Err(DeviceVideoError::InvalidGeometry { width, height });
        }
        let expected = (width as usize).saturating_mul(height as usize).saturating_mul(3);
        if rgb.len() != expected {
            return Err(DeviceVideoError::InvalidRgbLength {
                expected,
                actual: rgb.len(),
            });
        }
        self.yuv
            .read_rgb8(RgbSliceU8::new(rgb, (width as usize, height as usize)));
        self.finish_encode(force_key_frame)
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
    /// Per-frame scale + YUV + encode wall time, excluding one-time library verification/load.
    pub(crate) encode_duration: Duration,
    /// True on the first frame emitted by a newly created or restarted encoder instance.
    pub(crate) encoder_initialized: bool,
}

/// Packed pixel layout of an input buffer passed to [`H264PanelStream::encode_bounded`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum H264PixelLayout {
    Rgba,
    Rgb,
}

/// One frame for [`H264PanelStream::encode_bounded`].
pub(crate) struct H264FrameRequest<'a> {
    pub(crate) fb_dims: (u32, u32),
    pub(crate) pixels: &'a [u8],
    pub(crate) layout: H264PixelLayout,
    pub(crate) bounds: (u32, u32),
    pub(crate) target_bitrate_bps: u32,
    /// The frame rate that the watchers asked for. It must not follow the encode budget:
    /// a change of the encoder parameters starts a new stream with a key frame.
    pub(crate) max_fps: u32,
    pub(crate) force_key_frame: bool,
    pub(crate) max_frame_bytes: usize,
    pub(crate) now: Instant,
}

/// Stateful per-panel H.264 stream managing encoder lifetime, key frame cadence (at least every
/// [`H264_KEY_FRAME_INTERVAL`] frames), `stream_id` bumps on restart or dimension changes, and
/// bounded retries so no frame ever exceeds `request.max_frame_bytes`.
pub(crate) struct H264PanelStream {
    encoder: Box<dyn DeviceH264Encoder>,
    /// The parameters that the demand asked for.
    requested: H264EncodeParams,
    /// The parameters of the encoder. They are smaller than `requested` after an oversized frame.
    params: H264EncodeParams,
    /// Timestamp when this stream stepped down from `requested` after an oversized frame.
    degraded_since: Option<Instant>,
    stream_id: u64,
    frames_since_key_frame: u32,
    scale_buf: Vec<u8>,
    scale_x_map: Vec<ScaleTap>,
    scale_x_dims: (u32, u32),
}

/// Build a graduated retry ladder for an oversized H.264 access unit:
/// step bitrate down smoothly at full target dimensions before halving dimensions,
/// preserve moderate bitrate on the first half-resolution retry, and fall back to
/// quarter-resolution floor bitrate before dropping the frame.
fn oversized_retry_plans(desired: H264EncodeParams, current_params: H264EncodeParams) -> Vec<H264EncodeParams> {
    let half_w = ((desired.width / 2) & !1).max(2);
    let half_h = ((desired.height / 2) & !1).max(2);
    let quarter_w = ((desired.width / 4) & !1).max(2);
    let quarter_h = ((desired.height / 4) & !1).max(2);
    let bps_60 = u32::try_from((u64::from(desired.target_bitrate_bps) * 3) / 5)
        .unwrap_or(u32::MAX)
        .max(MIN_H264_BITRATE_BPS);
    let bps_35 = u32::try_from((u64::from(desired.target_bitrate_bps) * 7) / 20)
        .unwrap_or(u32::MAX)
        .max(MIN_H264_BITRATE_BPS);
    let bps_50 = (desired.target_bitrate_bps / 2).max(MIN_H264_BITRATE_BPS);
    let candidates = [
        H264EncodeParams {
            target_bitrate_bps: bps_60,
            ..desired
        },
        H264EncodeParams {
            target_bitrate_bps: bps_35,
            ..desired
        },
        H264EncodeParams {
            target_bitrate_bps: MIN_H264_BITRATE_BPS,
            ..desired
        },
        H264EncodeParams {
            width: half_w,
            height: half_h,
            target_bitrate_bps: bps_50,
            max_fps: desired.max_fps,
        },
        H264EncodeParams {
            width: half_w,
            height: half_h,
            target_bitrate_bps: MIN_H264_BITRATE_BPS,
            max_fps: desired.max_fps,
        },
        H264EncodeParams {
            width: quarter_w,
            height: quarter_h,
            target_bitrate_bps: MIN_H264_BITRATE_BPS,
            max_fps: desired.max_fps,
        },
    ];
    let mut plans = Vec::with_capacity(candidates.len());
    for plan in candidates {
        if plan != desired && plan != current_params && !plans.contains(&plan) {
            plans.push(plan);
        }
    }
    plans
}

impl H264PanelStream {
    /// Encode one frame into a bounded Annex B H.264 access unit, creating or restarting the
    /// encoder as needed. Never returns a frame above `request.max_frame_bytes`.
    ///
    /// A stream that stepped down after an oversized frame retries the requested target
    /// parameters once [`H264_FALLBACK_RECOVERY_FRAMES`] frames have elapsed or
    /// [`H264_FALLBACK_RECOVERY_DURATION`] has passed.
    pub(crate) fn encode_bounded(
        slot: &mut Option<Self>,
        factory: &dyn DeviceH264EncoderFactory,
        next_stream_id: &mut u64,
        request: &H264FrameRequest<'_>,
    ) -> Result<Option<H264StreamOutput>, DeviceVideoError> {
        let fb_dims = request.fb_dims;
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
        let needs_restart = slot
            .as_ref()
            .is_none_or(|active| active.requested != desired || active.should_recover_degraded(desired, request.now));
        if needs_restart {
            *slot = Some(Self::start_new(factory, next_stream_id, desired, desired, None)?);
        }
        let Some(active) = slot.as_mut() else {
            return Ok(None);
        };
        let must_key = request.force_key_frame
            || active.frames_since_key_frame == 0
            || active.frames_since_key_frame >= H264_KEY_FRAME_INTERVAL;
        let cur_params = active.params;
        let (cur_w, cur_h) = (cur_params.width, cur_params.height);
        let encode_started = Instant::now();
        let frame = active.encode_scaled(request, (cur_w, cur_h), must_key)?;
        let encode_duration = encode_started.elapsed();
        if has_annex_b_start_code(&frame.data) && frame.data.len() <= request.max_frame_bytes {
            active.record_emitted(frame.key_frame);
            return Ok(Some(H264StreamOutput {
                encoded_width: cur_w,
                encoded_height: cur_h,
                data: frame.data,
                key_frame: frame.key_frame,
                stream_id: active.stream_id,
                encode_duration,
                encoder_initialized: needs_restart,
            }));
        }

        for plan in oversized_retry_plans(desired, cur_params) {
            let mut candidate = Self::start_new(factory, next_stream_id, desired, plan, Some(request.now))?;
            let retry_started = Instant::now();
            let retry_frame = candidate.encode_scaled(request, (plan.width, plan.height), true)?;
            let retry_duration = retry_started.elapsed();
            if has_annex_b_start_code(&retry_frame.data) && retry_frame.data.len() <= request.max_frame_bytes {
                candidate.record_emitted(retry_frame.key_frame);
                let stream_id = candidate.stream_id;
                *slot = Some(candidate);
                return Ok(Some(H264StreamOutput {
                    encoded_width: plan.width,
                    encoded_height: plan.height,
                    data: retry_frame.data,
                    key_frame: retry_frame.key_frame,
                    stream_id,
                    encode_duration: retry_duration,
                    encoder_initialized: true,
                }));
            }
        }
        // Drop the broken stream so the next tick starts cleanly; never emit an oversized frame.
        *slot = None;
        Ok(None)
    }

    fn should_recover_degraded(&self, desired: H264EncodeParams, now: Instant) -> bool {
        if self.params == desired {
            return false;
        }
        self.frames_since_key_frame >= H264_FALLBACK_RECOVERY_FRAMES
            || self
                .degraded_since
                .is_some_and(|since| now.saturating_duration_since(since) >= H264_FALLBACK_RECOVERY_DURATION)
    }

    fn encode_scaled(
        &mut self,
        request: &H264FrameRequest<'_>,
        dst_dims: (u32, u32),
        must_key: bool,
    ) -> Result<EncodedH264Frame, DeviceVideoError> {
        match request.layout {
            H264PixelLayout::Rgba => {
                if request.fb_dims == dst_dims {
                    return self
                        .encoder
                        .encode_rgba(request.pixels, dst_dims.0, dst_dims.1, must_key);
                }
                scale_pixels_into::<4>(
                    request.fb_dims,
                    request.pixels,
                    dst_dims,
                    &mut self.scale_x_dims,
                    &mut self.scale_x_map,
                    &mut self.scale_buf,
                );
                self.encoder
                    .encode_rgba(&self.scale_buf, dst_dims.0, dst_dims.1, must_key)
            }
            H264PixelLayout::Rgb => {
                if request.fb_dims == dst_dims {
                    return self
                        .encoder
                        .encode_rgb(request.pixels, dst_dims.0, dst_dims.1, must_key);
                }
                scale_pixels_into::<3>(
                    request.fb_dims,
                    request.pixels,
                    dst_dims,
                    &mut self.scale_x_dims,
                    &mut self.scale_x_map,
                    &mut self.scale_buf,
                );
                self.encoder
                    .encode_rgb(&self.scale_buf, dst_dims.0, dst_dims.1, must_key)
            }
        }
    }

    fn start_new(
        factory: &dyn DeviceH264EncoderFactory,
        next_stream_id: &mut u64,
        requested: H264EncodeParams,
        params: H264EncodeParams,
        degraded_since: Option<Instant>,
    ) -> Result<Self, DeviceVideoError> {
        let encoder = factory.create(params)?;
        *next_stream_id = next_stream_id.saturating_add(1).max(1);
        Ok(Self {
            encoder,
            requested,
            params,
            degraded_since,
            stream_id: *next_stream_id,
            frames_since_key_frame: 0,
            scale_buf: Vec::new(),
            scale_x_map: Vec::new(),
            scale_x_dims: (0, 0),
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

    #[test]
    fn browser_quality_to_bitrate_maps_presets_clamps_and_stays_bounded() {
        use crate::sync::mirror_quality::MirrorPictureQuality;

        for preset in MirrorPictureQuality::ALL {
            for focused in [false, true] {
                let expected = match (preset, focused) {
                    (MirrorPictureQuality::DataSaver, false) => 525_000,
                    (MirrorPictureQuality::DataSaver, true) => 650_000,
                    (MirrorPictureQuality::Balanced, false) => 1_120_000,
                    (MirrorPictureQuality::Balanced, true) => 2_000_000,
                    (MirrorPictureQuality::Sharp, false) => 1_780_000,
                    (MirrorPictureQuality::Sharp, true) => 3_000_000,
                };
                let rates = preset.watch_rates(focused);
                assert_eq!(
                    browser_quality_to_bitrate_bps(rates.quality),
                    expected,
                    "unexpected bitrate for {preset:?} focused={focused} (quality={})",
                    rates.quality
                );
            }
        }

        let min_bps = browser_quality_to_bitrate_bps(MIN_BROWSER_QUALITY);
        let max_bps = browser_quality_to_bitrate_bps(MAX_BROWSER_QUALITY);
        assert_eq!(min_bps, 400_000);
        assert_eq!(max_bps, 3_000_000);

        let mut prev = 0;
        for q in 0..=100 {
            let bps = browser_quality_to_bitrate_bps(q);
            if q < MIN_BROWSER_QUALITY {
                assert_eq!(bps, min_bps, "quality {q} did not clamp to min");
            }
            if q > MAX_BROWSER_QUALITY {
                assert_eq!(bps, max_bps, "quality {q} did not clamp to max");
            }
            assert!(bps >= prev, "browser bitrate decreased at q={q}");
            assert!(bps >= MIN_H264_BITRATE_BPS, "browser bitrate below floor at q={q}");
            assert!(
                bps <= quality_to_bitrate_bps(q),
                "browser bitrate exceeded device curve at q={q}"
            );
            prev = bps;
        }
    }

    #[test]
    fn scale_rgb_for_h264_borrows_unchanged_and_scales_when_needed() {
        let rgb = vec![10u8, 20, 30, 40, 50, 60, 70, 80, 90, 100, 110, 120];
        let borrowed = scale_rgb_for_h264((2, 2), &rgb, (2, 2));
        assert!(matches!(borrowed, Cow::Borrowed(_)));
        assert_eq!(borrowed.as_ref(), rgb.as_slice());

        let large = vec![42u8; 4 * 2 * 3];
        let scaled = scale_rgb_for_h264((4, 2), &large, (2, 2));
        assert!(matches!(scaled, Cow::Owned(_)));
        assert_eq!(scaled.len(), 2 * 2 * 3);
        assert!(scaled.iter().all(|&b| b == 42));

        // 2:1 horizontal downscale blends adjacent black/white pixels (bilinear) instead of dropping thin strokes.
        let mut stripe = vec![0u8; 4 * 2 * 3];
        for y in 0..2 {
            for x in [1usize, 3] {
                let off = (y * 4 + x) * 3;
                stripe[off..off + 3].copy_from_slice(&[200, 200, 200]);
            }
        }
        let filtered = scale_rgb_for_h264((4, 2), &stripe, (2, 2));
        assert!(
            filtered.iter().all(|&b| (98..=102).contains(&b)),
            "bilinear downscale must blend alternating strokes rather than aliasing: {filtered:?}"
        );

        // 2:1 RGBA downscale preserves alpha and blends adjacent pixels without dropping strokes.
        let mut rgba_stripe = vec![0u8; 4 * 4 * 4];
        for y in 0..4 {
            for x in 0..4 {
                let off = (y * 4 + x) * 4;
                let v = if (x + y) % 2 == 0 { 240 } else { 0 };
                rgba_stripe[off..off + 4].copy_from_slice(&[v, v, v, 255]);
            }
        }
        let rgba_scaled = scale_pixels_for_h264::<4>((4, 4), &rgba_stripe, (2, 2));
        assert_eq!(rgba_scaled.len(), 2 * 2 * 4);
        for px in rgba_scaled.as_chunks::<4>().0 {
            assert!((118..=122).contains(&px[0]), "unexpected RGBA bilinear luma: {px:?}");
            assert_eq!(px[3], 255, "opaque alpha must stay 255");
        }
    }

    #[test]
    fn oversized_retry_ladder_steps_bitrate_smoothly_before_halving_dimensions() {
        let desired = H264EncodeParams {
            width: 1_920,
            height: 1_080,
            target_bitrate_bps: 2_500_000,
            max_fps: 30,
        };
        let plans = oversized_retry_plans(desired, desired);
        assert_eq!(
            plans,
            vec![
                H264EncodeParams {
                    width: 1_920,
                    height: 1_080,
                    target_bitrate_bps: 1_500_000,
                    max_fps: 30,
                },
                H264EncodeParams {
                    width: 1_920,
                    height: 1_080,
                    target_bitrate_bps: 875_000,
                    max_fps: 30,
                },
                H264EncodeParams {
                    width: 1_920,
                    height: 1_080,
                    target_bitrate_bps: MIN_H264_BITRATE_BPS,
                    max_fps: 30,
                },
                H264EncodeParams {
                    width: 960,
                    height: 540,
                    target_bitrate_bps: 1_250_000,
                    max_fps: 30,
                },
                H264EncodeParams {
                    width: 960,
                    height: 540,
                    target_bitrate_bps: MIN_H264_BITRATE_BPS,
                    max_fps: 30,
                },
                H264EncodeParams {
                    width: 480,
                    height: 270,
                    target_bitrate_bps: MIN_H264_BITRATE_BPS,
                    max_fps: 30,
                },
            ]
        );
    }

    struct ControlledFactory {
        recorded: std::sync::Arc<std::sync::Mutex<Vec<H264EncodeParams>>>,
        oversized_full_res: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    struct ControlledEncoder {
        params: H264EncodeParams,
        oversized_full_res: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }

    impl DeviceH264EncoderFactory for ControlledFactory {
        fn create(&self, params: H264EncodeParams) -> Result<Box<dyn DeviceH264Encoder>, DeviceVideoError> {
            self.recorded.lock().expect("lock").push(params);
            Ok(Box::new(ControlledEncoder {
                params,
                oversized_full_res: std::sync::Arc::clone(&self.oversized_full_res),
            }))
        }
    }

    impl DeviceH264Encoder for ControlledEncoder {
        fn encode_rgba(
            &mut self,
            _rgba: &[u8],
            _width: u32,
            _height: u32,
            force_key_frame: bool,
        ) -> Result<EncodedH264Frame, DeviceVideoError> {
            let too_big = self.oversized_full_res.load(std::sync::atomic::Ordering::Acquire) && self.params.width > 320;
            let mut data = vec![0x00, 0x00, 0x00, 0x01, if force_key_frame { 0x65 } else { 0x41 }];
            data.resize(if too_big { 2_048 } else { 64 }, 0x33);
            Ok(EncodedH264Frame {
                data,
                key_frame: force_key_frame,
            })
        }
    }

    #[test]
    fn degraded_stream_recovers_after_recovery_duration_or_frame_count() {
        use std::sync::atomic::{AtomicBool, Ordering};
        use std::sync::{Arc, Mutex};

        let rgba = vec![120u8; 640 * 360 * 4];
        let req = |now: Instant| H264FrameRequest {
            fb_dims: (640, 360),
            pixels: &rgba,
            layout: H264PixelLayout::Rgba,
            bounds: (640, 360),
            target_bitrate_bps: 2_500_000,
            max_fps: 30,
            force_key_frame: false,
            max_frame_bytes: 512,
            now,
        };

        // Case 1: time-based recovery after H264_FALLBACK_RECOVERY_DURATION (2 s) on a slow desktop.
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let oversized = Arc::new(AtomicBool::new(true));
        let factory = ControlledFactory {
            recorded: Arc::clone(&recorded),
            oversized_full_res: Arc::clone(&oversized),
        };
        let mut slot = None;
        let mut next_id = 0u64;
        let t0 = Instant::now();
        let f1 = H264PanelStream::encode_bounded(&mut slot, &factory, &mut next_id, &req(t0))
            .expect("encode 1")
            .expect("frame 1");
        assert_eq!((f1.encoded_width, f1.encoded_height), (320, 180));
        assert_eq!(
            recorded.lock().expect("lock").last().expect("plan").target_bitrate_bps,
            1_250_000
        );

        oversized.store(false, Ordering::Release);
        let f2 = H264PanelStream::encode_bounded(&mut slot, &factory, &mut next_id, &req(t0 + Duration::from_secs(1)))
            .expect("encode 2")
            .expect("frame 2");
        assert_eq!(
            (f2.stream_id, f2.encoded_width, f2.encoded_height),
            (f1.stream_id, 320, 180)
        );

        let f3 = H264PanelStream::encode_bounded(
            &mut slot,
            &factory,
            &mut next_id,
            &req(t0 + H264_FALLBACK_RECOVERY_DURATION),
        )
        .expect("encode 3")
        .expect("frame 3");
        assert_ne!(f3.stream_id, f1.stream_id);
        assert!(f3.key_frame);
        assert_eq!((f3.encoded_width, f3.encoded_height), (640, 360));
        assert_eq!(
            recorded.lock().expect("lock").last().expect("plan").target_bitrate_bps,
            2_500_000
        );

        // Case 2: frame-count recovery after H264_FALLBACK_RECOVERY_FRAMES (15 frames) within < 2 s.
        oversized.store(true, Ordering::Release);
        let mut slot2 = None;
        let first = H264PanelStream::encode_bounded(&mut slot2, &factory, &mut next_id, &req(t0))
            .expect("encode")
            .expect("frame");
        assert_eq!((first.encoded_width, first.encoded_height), (320, 180));
        oversized.store(false, Ordering::Release);
        for i in 1..H264_FALLBACK_RECOVERY_FRAMES {
            let out = H264PanelStream::encode_bounded(
                &mut slot2,
                &factory,
                &mut next_id,
                &req(t0 + Duration::from_millis(u64::from(i) * 33)),
            )
            .expect("delta")
            .expect("frame");
            assert_eq!(out.stream_id, first.stream_id);
        }
        let recovered = H264PanelStream::encode_bounded(
            &mut slot2,
            &factory,
            &mut next_id,
            &req(t0 + Duration::from_millis(u64::from(H264_FALLBACK_RECOVERY_FRAMES) * 33)),
        )
        .expect("recovered")
        .expect("frame");
        assert_ne!(recovered.stream_id, first.stream_id);
        assert!(recovered.key_frame);
        assert_eq!((recovered.encoded_width, recovered.encoded_height), (640, 360));
    }

    #[test]
    fn qp_bounds_stay_within_h264_range_and_avoid_extremes() {
        const {
            assert!(H264_MIN_QP >= 12);
            assert!(H264_MAX_QP <= 42);
            assert!(H264_MIN_QP < H264_MAX_QP);
        }
        let _ = QpRange::new(H264_MIN_QP, H264_MAX_QP);
    }

    #[test]
    #[ignore = "downloads the vendor library"]
    fn real_openh264_library_downloads_and_encodes_60_rgb_browser_frames_at_720p() {
        use std::time::Instant;

        use horizon_sync_protocol::MAX_BROWSER_FRAME_BYTES;

        use super::super::library::ensure_current_target_library;

        let dir = tempfile::tempdir().expect("tempdir");
        let lib_path = ensure_current_target_library(dir.path()).expect("download and verify library");
        assert!(lib_path.exists());

        let (width, height) = (1_280u32, 720u32);
        let target_fps = 20u32;
        let mut encoder = OpenH264DeviceEncoder::new(
            &lib_path,
            H264EncodeParams {
                width,
                height,
                target_bitrate_bps: browser_quality_to_bitrate_bps(70),
                max_fps: target_fps,
            },
        )
        .expect("init real OpenH264 encoder");

        let frame_count = 60u32;
        let mut rgb = vec![0u8; (width as usize) * (height as usize) * 3];
        let mut total_bytes = 0usize;
        let mut key_bytes = 0usize;
        let mut delta_bytes = 0usize;
        let mut total_encode = std::time::Duration::ZERO;

        for idx in 0..frame_count {
            // Paint a synthetic scrolling web page: light background, fixed header, and scrolling text-like bands.
            let scroll = (idx * 16) as usize;
            for y in 0..(height as usize) {
                let row = y * (width as usize) * 3;
                let (r, g, b) = if y < 48 {
                    (32u8, 40u8, 56u8)
                } else if (y + scroll) % 44 < 12 {
                    (28u8, 32u8, 40u8)
                } else {
                    (244u8, 246u8, 250u8)
                };
                for px in rgb[row..row + (width as usize) * 3].as_chunks_mut::<3>().0 {
                    px[0] = r;
                    px[1] = g;
                    px[2] = b;
                }
            }
            let started = Instant::now();
            let access_unit = encoder
                .encode_rgb(&rgb, width, height, idx == 0)
                .expect("encode RGB browser frame");
            total_encode += started.elapsed();
            assert!(has_annex_b_start_code(&access_unit.data), "frame {idx} missing Annex B");
            assert!(
                access_unit.data.len() <= MAX_BROWSER_FRAME_BYTES,
                "frame {idx} exceeded 512 KiB: {} bytes",
                access_unit.data.len()
            );
            if idx == 0 {
                assert!(access_unit.key_frame, "first frame must be a key frame");
                key_bytes = access_unit.data.len();
            } else {
                delta_bytes += access_unit.data.len();
            }
            total_bytes += access_unit.data.len();
        }

        let avg_ms = total_encode.as_secs_f64() * 1_000.0 / f64::from(frame_count);
        let avg_bytes = total_bytes / (frame_count as usize);
        let avg_delta_bytes = delta_bytes / ((frame_count - 1) as usize);
        let duration_secs = f64::from(frame_count) / f64::from(target_fps);
        let total_bits = u32::try_from(total_bytes * 8).expect("small total");
        let bitrate_kbps = f64::from(total_bits) / (duration_secs * 1_000.0);
        eprintln!(
            "openh264 rgb browser 1280x720 x{frame_count}@{target_fps}fps: avg={avg_ms:.2} ms/frame, avg_bytes={avg_bytes} B/frame (key={key_bytes} B, avg_delta={avg_delta_bytes} B), total={total_bytes} bytes, bitrate={bitrate_kbps:.1} kbit/s"
        );
    }
}
