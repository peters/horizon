use std::path::{Path, PathBuf};

use horizon_sync_protocol::{MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH};
use openh264::decoder::{Decoder, DecoderConfig, Flush};
use openh264::formats::YUVSource as _;

use super::DeviceVideoError;
use super::encoder::has_annex_b_start_code;
use super::library::{current_target_library, load_verified_api};

/// One decoded packed RGB8 picture with `rgb.len() == width * height * 3`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedRgbFrame {
    pub width: u32,
    pub height: u32,
    pub rgb: Vec<u8>,
}

/// One Annex B H.264 access unit delivered to [`H264PanelDecodeStream::decode_frame`].
#[derive(Clone, Copy, Debug)]
pub struct H264AccessUnit<'a> {
    pub stream_id: u64,
    pub frame_rev: u64,
    pub key_frame: bool,
    pub data: &'a [u8],
}

/// Outcome of decoding one H.264 access unit for a panel stream.
#[derive(Debug)]
pub enum H264DecodeOutcome {
    /// A picture was decoded and is ready to display.
    Frame(DecodedRgbFrame),
    /// The decoder accepted the access unit without error but has no picture yet.
    NoPictureYet,
    /// A key frame is needed before decoding can continue (delta before key frame,
    /// `frame_rev` gap, or new `stream_id` starting with a delta). No picture was produced.
    NeedsKeyFrame,
    /// The decoder or factory failed; the stream was reset to wait for a key frame.
    DecodeError(DeviceVideoError),
}

/// Per-panel H.264 decoder abstraction so unit tests can inject a deterministic fake decoder.
pub trait DeviceH264Decoder: Send {
    /// Decode one Annex B H.264 access unit into an RGB8 picture.
    ///
    /// Returns `Ok(None)` when the decoder accepted the input without error but has no picture yet.
    ///
    /// # Errors
    /// Returns [`DeviceVideoError`] on invalid input, out-of-bounds geometry, or decoder failure.
    fn decode(&mut self, access_unit: &[u8]) -> Result<Option<DecodedRgbFrame>, DeviceVideoError>;
}

/// Factory creating fresh per-panel [`DeviceH264Decoder`] instances.
pub trait DeviceH264DecoderFactory: Send + Sync {
    /// Create a fresh decoder instance.
    ///
    /// # Errors
    /// Returns [`DeviceVideoError`] if the runtime library cannot be verified/loaded or init fails.
    fn create(&self) -> Result<Box<dyn DeviceH264Decoder>, DeviceVideoError>;
}

/// Real `OpenH264` decoder factory that re-verifies the pinned SHA-256 on every load.
pub struct OpenH264DecoderFactory {
    library_path: PathBuf,
    max_width: u32,
    max_height: u32,
}

impl OpenH264DecoderFactory {
    /// Create a decoder factory bounded to browser viewport limits
    /// (`1..=MAX_BROWSER_VIEWPORT_WIDTH` by `1..=MAX_BROWSER_VIEWPORT_HEIGHT`).
    #[must_use]
    pub fn new_browser(library_path: PathBuf) -> Self {
        Self {
            library_path,
            max_width: MAX_BROWSER_VIEWPORT_WIDTH,
            max_height: MAX_BROWSER_VIEWPORT_HEIGHT,
        }
    }
}

impl DeviceH264DecoderFactory for OpenH264DecoderFactory {
    fn create(&self) -> Result<Box<dyn DeviceH264Decoder>, DeviceVideoError> {
        let decoder = OpenH264DeviceDecoder::new(&self.library_path, self.max_width, self.max_height)?;
        Ok(Box::new(decoder))
    }
}

/// One per-panel `OpenH264` software decoder for untrusted Annex B H.264 access units.
pub struct OpenH264DeviceDecoder {
    decoder: Decoder,
    max_width: u32,
    max_height: u32,
}

impl OpenH264DeviceDecoder {
    /// Verify and load the pinned library, then initialize an `OpenH264` decoder bounded to
    /// `1..=max_width` by `1..=max_height`.
    ///
    /// # Errors
    /// Returns [`DeviceVideoError`] if bounds are zero, library verification fails, or init fails.
    pub fn new(library_path: &Path, max_width: u32, max_height: u32) -> Result<Self, DeviceVideoError> {
        if max_width == 0 || max_height == 0 {
            return Err(DeviceVideoError::InvalidGeometry {
                width: max_width,
                height: max_height,
            });
        }
        let entry = current_target_library().ok_or(super::OpenH264LibraryError::UnsupportedTarget {
            os: std::env::consts::OS,
            arch: std::env::consts::ARCH,
        })?;
        let api = load_verified_api(library_path, entry)?;
        let config = DecoderConfig::new().debug(false).flush_after_decode(Flush::NoFlush);
        let decoder =
            Decoder::with_api_config(api, config).map_err(|err| DeviceVideoError::DecoderInit(err.to_string()))?;
        Ok(Self {
            decoder,
            max_width,
            max_height,
        })
    }
}

/// Validate decoded dimensions against `1..=max_width` and `1..=max_height` before allocating RGB8.
fn checked_rgb_len(
    raw_w: i32,
    raw_h: i32,
    max_width: u32,
    max_height: u32,
) -> Result<(u32, u32, usize), DeviceVideoError> {
    let Ok(width) = u32::try_from(raw_w) else {
        return Err(DeviceVideoError::InvalidGeometry { width: 0, height: 0 });
    };
    let Ok(height) = u32::try_from(raw_h) else {
        return Err(DeviceVideoError::InvalidGeometry { width, height: 0 });
    };
    if width == 0 || height == 0 || width > max_width || height > max_height {
        return Err(DeviceVideoError::InvalidGeometry { width, height });
    }
    let rgb_len = (width as usize)
        .checked_mul(height as usize)
        .and_then(|px| px.checked_mul(3))
        .ok_or(DeviceVideoError::InvalidGeometry { width, height })?;
    Ok((width, height, rgb_len))
}

impl DeviceH264Decoder for OpenH264DeviceDecoder {
    fn decode(&mut self, access_unit: &[u8]) -> Result<Option<DecodedRgbFrame>, DeviceVideoError> {
        if access_unit.is_empty() || i32::try_from(access_unit.len()).is_err() || !has_annex_b_start_code(access_unit) {
            return Err(DeviceVideoError::InvalidBitstream);
        }
        let Some(yuv) = self
            .decoder
            .decode(access_unit)
            .map_err(|err| DeviceVideoError::DecodeFailed(err.to_string()))?
        else {
            return Ok(None);
        };
        let (raw_w, raw_h) = yuv.dimensions_i32();
        let (width, height, rgb_len) = checked_rgb_len(raw_w, raw_h, self.max_width, self.max_height)?;
        let mut rgb = vec![0u8; rgb_len];
        yuv.write_rgb8(&mut rgb);
        Ok(Some(DecodedRgbFrame { width, height, rgb }))
    }
}

/// Stateful per-panel H.264 decode stream tracking `stream_id`, key-frame synchronization,
/// monotonic `frame_rev`, and decoder instance lifetime.
pub struct H264PanelDecodeStream {
    decoder: Option<Box<dyn DeviceH264Decoder>>,
    stream_id: u64,
    awaiting_key_frame: bool,
    last_frame_rev: Option<u64>,
}

impl Default for H264PanelDecodeStream {
    fn default() -> Self {
        Self::new()
    }
}

impl H264PanelDecodeStream {
    #[must_use]
    pub fn new() -> Self {
        Self {
            decoder: None,
            stream_id: 0,
            awaiting_key_frame: true,
            last_frame_rev: None,
        }
    }

    #[must_use]
    pub fn stream_id(&self) -> u64 {
        self.stream_id
    }

    #[must_use]
    pub fn awaiting_key_frame(&self) -> bool {
        self.awaiting_key_frame
    }

    #[must_use]
    pub fn last_frame_rev(&self) -> Option<u64> {
        self.last_frame_rev
    }

    /// Decode one inbound H.264 access unit.
    ///
    /// Rules:
    /// - A key frame (`key_frame == true`) starts a fresh decoder for `stream_id`.
    /// - A delta frame for a new `stream_id`, a delta frame while awaiting a key frame,
    ///   a delta whose `frame_rev` is not `last_frame_rev + 1`, or a decode error resets the
    ///   stream to wait for a key frame and produces no picture.
    /// - `Ok(None)` from the decoder is not an error and advances `last_frame_rev`.
    pub fn decode_frame(
        &mut self,
        factory: &dyn DeviceH264DecoderFactory,
        au: H264AccessUnit<'_>,
    ) -> H264DecodeOutcome {
        if au.stream_id == 0 || au.frame_rev == 0 {
            self.reset_to_await_key_frame(au.stream_id);
            return H264DecodeOutcome::NeedsKeyFrame;
        }
        if au.key_frame {
            self.decoder = None;
            self.stream_id = au.stream_id;
            self.awaiting_key_frame = true;
            self.last_frame_rev = None;
            let mut fresh = match factory.create() {
                Ok(dec) => dec,
                Err(err) => return H264DecodeOutcome::DecodeError(err),
            };
            return match fresh.decode(au.data) {
                Ok(Some(frame)) => {
                    self.decoder = Some(fresh);
                    self.awaiting_key_frame = false;
                    self.last_frame_rev = Some(au.frame_rev);
                    H264DecodeOutcome::Frame(frame)
                }
                Ok(None) => {
                    self.decoder = Some(fresh);
                    self.awaiting_key_frame = false;
                    self.last_frame_rev = Some(au.frame_rev);
                    H264DecodeOutcome::NoPictureYet
                }
                Err(err) => {
                    self.reset_to_await_key_frame(au.stream_id);
                    H264DecodeOutcome::DecodeError(err)
                }
            };
        }

        if au.stream_id != self.stream_id {
            self.reset_to_await_key_frame(au.stream_id);
            return H264DecodeOutcome::NeedsKeyFrame;
        }
        if self.awaiting_key_frame {
            return H264DecodeOutcome::NeedsKeyFrame;
        }
        let expected_rev = self.last_frame_rev.and_then(|prev| prev.checked_add(1));
        if expected_rev != Some(au.frame_rev) {
            self.reset_to_await_key_frame(au.stream_id);
            return H264DecodeOutcome::NeedsKeyFrame;
        }
        let Some(decoder) = self.decoder.as_mut() else {
            self.reset_to_await_key_frame(au.stream_id);
            return H264DecodeOutcome::NeedsKeyFrame;
        };
        match decoder.decode(au.data) {
            Ok(Some(frame)) => {
                self.last_frame_rev = Some(au.frame_rev);
                H264DecodeOutcome::Frame(frame)
            }
            Ok(None) => {
                self.last_frame_rev = Some(au.frame_rev);
                H264DecodeOutcome::NoPictureYet
            }
            Err(err) => {
                self.reset_to_await_key_frame(au.stream_id);
                H264DecodeOutcome::DecodeError(err)
            }
        }
    }

    fn reset_to_await_key_frame(&mut self, stream_id: u64) {
        self.decoder = None;
        self.stream_id = stream_id;
        self.awaiting_key_frame = true;
        self.last_frame_rev = None;
    }
}

#[cfg(test)]
mod tests {
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use super::*;

    enum FakeReply {
        Frame(u8),
        NoPicture,
        Error,
    }

    struct FakeDecoderFactory {
        created: Arc<AtomicUsize>,
        replies: Arc<Mutex<VecDeque<FakeReply>>>,
        fail_create: bool,
    }

    impl FakeDecoderFactory {
        fn new(replies: impl IntoIterator<Item = FakeReply>) -> Self {
            Self {
                created: Arc::new(AtomicUsize::new(0)),
                replies: Arc::new(Mutex::new(replies.into_iter().collect())),
                fail_create: false,
            }
        }

        fn created_count(&self) -> usize {
            self.created.load(Ordering::SeqCst)
        }
    }

    struct FakeDecoder {
        replies: Arc<Mutex<VecDeque<FakeReply>>>,
    }

    impl DeviceH264DecoderFactory for FakeDecoderFactory {
        fn create(&self) -> Result<Box<dyn DeviceH264Decoder>, DeviceVideoError> {
            self.created.fetch_add(1, Ordering::SeqCst);
            if self.fail_create {
                return Err(DeviceVideoError::DecoderInit("synthetic init failure".into()));
            }
            Ok(Box::new(FakeDecoder {
                replies: Arc::clone(&self.replies),
            }))
        }
    }

    impl DeviceH264Decoder for FakeDecoder {
        fn decode(&mut self, _access_unit: &[u8]) -> Result<Option<DecodedRgbFrame>, DeviceVideoError> {
            let reply = self
                .replies
                .lock()
                .expect("lock")
                .pop_front()
                .unwrap_or(FakeReply::Frame(1));
            match reply {
                FakeReply::Frame(tag) => Ok(Some(DecodedRgbFrame {
                    width: 4,
                    height: 2,
                    rgb: vec![tag; 4 * 2 * 3],
                })),
                FakeReply::NoPicture => Ok(None),
                FakeReply::Error => Err(DeviceVideoError::DecodeFailed("synthetic decode error".into())),
            }
        }
    }

    fn au(stream_id: u64, frame_rev: u64, key_frame: bool) -> H264AccessUnit<'static> {
        static KEY_BYTES: [u8; 6] = [0x00, 0x00, 0x00, 0x01, 0x65, 0xAA];
        static DELTA_BYTES: [u8; 6] = [0x00, 0x00, 0x00, 0x01, 0x41, 0xBB];
        H264AccessUnit {
            stream_id,
            frame_rev,
            key_frame,
            data: if key_frame { &KEY_BYTES } else { &DELTA_BYTES },
        }
    }

    #[test]
    fn checked_rgb_len_enforces_viewport_bounds_before_allocation() {
        assert!(checked_rgb_len(0, 720, MAX_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_HEIGHT).is_err());
        assert!(checked_rgb_len(-16, 720, MAX_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_HEIGHT).is_err());
        assert!(checked_rgb_len(1_280, -4, MAX_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_HEIGHT).is_err());
        assert!(
            checked_rgb_len(
                i32::try_from(MAX_BROWSER_VIEWPORT_WIDTH + 1).expect("fits"),
                720,
                MAX_BROWSER_VIEWPORT_WIDTH,
                MAX_BROWSER_VIEWPORT_HEIGHT
            )
            .is_err()
        );
        assert!(
            checked_rgb_len(
                1_280,
                i32::try_from(MAX_BROWSER_VIEWPORT_HEIGHT + 1).expect("fits"),
                MAX_BROWSER_VIEWPORT_WIDTH,
                MAX_BROWSER_VIEWPORT_HEIGHT
            )
            .is_err()
        );
        assert_eq!(
            checked_rgb_len(1_280, 720, MAX_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_HEIGHT).expect("valid"),
            (1_280, 720, 1_280 * 720 * 3)
        );
    }

    #[test]
    fn stream_requires_key_frame_before_deltas_and_starts_fresh_on_key_or_new_stream() {
        let factory = FakeDecoderFactory::new([
            FakeReply::Frame(10),
            FakeReply::Frame(11),
            FakeReply::Frame(20),
            FakeReply::Frame(30),
        ]);
        let mut stream = H264PanelDecodeStream::new();
        assert!(stream.awaiting_key_frame());

        // Delta before any key frame reports NeedsKeyFrame and allocates no decoder.
        assert!(matches!(
            stream.decode_frame(&factory, au(1, 1, false)),
            H264DecodeOutcome::NeedsKeyFrame
        ));
        assert_eq!(factory.created_count(), 0);
        assert!(stream.awaiting_key_frame());

        // Key frame creates a fresh decoder and yields a picture.
        let H264DecodeOutcome::Frame(f1) = stream.decode_frame(&factory, au(1, 2, true)) else {
            panic!("expected key frame picture");
        };
        assert_eq!(f1.rgb[0], 10);
        assert_eq!(factory.created_count(), 1);
        assert!(!stream.awaiting_key_frame());
        assert_eq!(stream.last_frame_rev(), Some(2));

        // Sequential delta reuses the same decoder.
        let H264DecodeOutcome::Frame(f2) = stream.decode_frame(&factory, au(1, 3, false)) else {
            panic!("expected delta picture");
        };
        assert_eq!(f2.rgb[0], 11);
        assert_eq!(factory.created_count(), 1);
        assert_eq!(stream.last_frame_rev(), Some(3));

        // Another key frame on the same stream_id starts a fresh decoder.
        let H264DecodeOutcome::Frame(f3) = stream.decode_frame(&factory, au(1, 4, true)) else {
            panic!("expected second key frame");
        };
        assert_eq!(f3.rgb[0], 20);
        assert_eq!(factory.created_count(), 2);

        // Delta with a new stream_id resets to awaiting key frame without creating a decoder.
        assert!(matches!(
            stream.decode_frame(&factory, au(2, 5, false)),
            H264DecodeOutcome::NeedsKeyFrame
        ));
        assert!(stream.awaiting_key_frame());
        assert_eq!(stream.stream_id(), 2);
        assert_eq!(factory.created_count(), 2);

        // Key frame for the new stream_id starts a fresh decoder.
        let H264DecodeOutcome::Frame(f4) = stream.decode_frame(&factory, au(2, 6, true)) else {
            panic!("expected new stream key frame");
        };
        assert_eq!(f4.rgb[0], 30);
        assert_eq!(factory.created_count(), 3);
    }

    #[test]
    fn stream_resets_on_frame_rev_gap_or_decode_error_and_accepts_no_picture_yet() {
        let factory = FakeDecoderFactory::new([
            FakeReply::NoPicture,
            FakeReply::Frame(42),
            FakeReply::Frame(50),
            FakeReply::Error,
            FakeReply::Frame(60),
        ]);
        let mut stream = H264PanelDecodeStream::new();

        // Ok(None) on key frame is not an error; next delta rev+1 succeeds on the same decoder.
        assert!(matches!(
            stream.decode_frame(&factory, au(1, 1, true)),
            H264DecodeOutcome::NoPictureYet
        ));
        assert!(!stream.awaiting_key_frame());
        assert_eq!(stream.last_frame_rev(), Some(1));
        let H264DecodeOutcome::Frame(f2) = stream.decode_frame(&factory, au(1, 2, false)) else {
            panic!("expected frame after Ok(None)");
        };
        assert_eq!(f2.rgb[0], 42);
        assert_eq!(factory.created_count(), 1);

        // frame_rev gap (2 -> 4) drops decoder and requires key frame.
        assert!(matches!(
            stream.decode_frame(&factory, au(1, 4, false)),
            H264DecodeOutcome::NeedsKeyFrame
        ));
        assert!(stream.awaiting_key_frame());
        assert_eq!(stream.last_frame_rev(), None);

        // Subsequent delta while awaiting key frame still needs key frame.
        assert!(matches!(
            stream.decode_frame(&factory, au(1, 5, false)),
            H264DecodeOutcome::NeedsKeyFrame
        ));

        // Key frame recovers, then a decode error resets to awaiting key frame.
        assert!(matches!(
            stream.decode_frame(&factory, au(1, 6, true)),
            H264DecodeOutcome::Frame(f) if f.rgb[0] == 50
        ));
        assert!(matches!(
            stream.decode_frame(&factory, au(1, 7, false)),
            H264DecodeOutcome::DecodeError(_)
        ));
        assert!(stream.awaiting_key_frame());
        assert_eq!(stream.last_frame_rev(), None);

        // Next key frame recovers cleanly.
        assert!(matches!(
            stream.decode_frame(&factory, au(1, 8, true)),
            H264DecodeOutcome::Frame(f) if f.rgb[0] == 60
        ));
        assert!(!stream.awaiting_key_frame());
    }

    #[test]
    fn stream_reports_decode_error_when_factory_create_fails() {
        let mut factory = FakeDecoderFactory::new([]);
        factory.fail_create = true;
        let mut stream = H264PanelDecodeStream::new();
        assert!(matches!(
            stream.decode_frame(&factory, au(1, 1, true)),
            H264DecodeOutcome::DecodeError(DeviceVideoError::DecoderInit(_))
        ));
        assert!(stream.awaiting_key_frame());
    }

    fn paint_scrolling_page_rgb(width: u32, height: u32, idx: u32) -> Vec<u8> {
        let mut rgb = vec![0u8; (width as usize) * (height as usize) * 3];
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
        rgb
    }

    fn channel_mean_abs_diff(expected: &[u8], actual: &[u8]) -> [f64; 3] {
        assert_eq!(expected.len(), actual.len());
        let mut sums = [0u64; 3];
        let pixels = expected.len() / 3;
        for (e, a) in expected.as_chunks::<3>().0.iter().zip(actual.as_chunks::<3>().0) {
            for ch in 0..3 {
                sums[ch] += u64::from(e[ch].abs_diff(a[ch]));
            }
        }
        let denom = f64::from(u32::try_from(pixels).expect("pixel count fits u32"));
        [
            f64::from(u32::try_from(sums[0]).expect("sum fits u32")) / denom,
            f64::from(u32::try_from(sums[1]).expect("sum fits u32")) / denom,
            f64::from(u32::try_from(sums[2]).expect("sum fits u32")) / denom,
        ]
    }

    fn assert_dropped_delta_recovers_on_key_frame(
        encoder: &mut super::super::encoder::OpenH264DeviceEncoder,
        decoder_factory: &OpenH264DecoderFactory,
        stream: &mut H264PanelDecodeStream,
        width: u32,
        height: u32,
        frame_count: u32,
    ) -> [f64; 3] {
        use super::super::encoder::DeviceH264Encoder as _;

        let skipped_rgb = paint_scrolling_page_rgb(width, height, frame_count);
        let _dropped = encoder
            .encode_rgb(&skipped_rgb, width, height, false)
            .expect("encode dropped delta");
        let after_gap_rgb = paint_scrolling_page_rgb(width, height, frame_count + 1);
        let after_gap = encoder
            .encode_rgb(&after_gap_rgb, width, height, false)
            .expect("encode post-gap delta");
        assert!(matches!(
            stream.decode_frame(
                decoder_factory,
                H264AccessUnit {
                    stream_id: 1,
                    frame_rev: u64::from(frame_count) + 2,
                    key_frame: after_gap.key_frame,
                    data: &after_gap.data,
                },
            ),
            H264DecodeOutcome::NeedsKeyFrame
        ));
        assert!(stream.awaiting_key_frame());

        let recovery_rgb = paint_scrolling_page_rgb(width, height, frame_count + 2);
        let recovery = encoder
            .encode_rgb(&recovery_rgb, width, height, true)
            .expect("encode recovery key frame");
        assert!(recovery.key_frame);
        let H264DecodeOutcome::Frame(recovered) = stream.decode_frame(
            decoder_factory,
            H264AccessUnit {
                stream_id: 1,
                frame_rev: u64::from(frame_count) + 3,
                key_frame: recovery.key_frame,
                data: &recovery.data,
            },
        ) else {
            panic!("recovery key frame did not decode");
        };
        let recovery_mad = channel_mean_abs_diff(&recovery_rgb, &recovered.rgb);
        for (ch, &val) in recovery_mad.iter().enumerate() {
            assert!(
                val <= 12.0,
                "recovery frame channel {ch} MAD {val:.2} exceeded tolerance"
            );
        }
        recovery_mad
    }

    #[test]
    #[ignore = "downloads the vendor library"]
    fn real_openh264_library_round_trips_60_browser_frames_and_recovers_after_dropped_delta() {
        use std::time::{Duration, Instant};

        use super::super::encoder::{
            DeviceH264Encoder as _, H264EncodeParams, OpenH264DeviceEncoder, browser_quality_to_bitrate_bps,
        };
        use super::super::library::ensure_current_target_library;

        let dir = tempfile::tempdir().expect("tempdir");
        let lib_path = ensure_current_target_library(dir.path()).expect("download and verify library");

        let (width, height) = (1_280u32, 720u32);
        let frame_count = 60u32;
        let mut encoder = OpenH264DeviceEncoder::new(
            &lib_path,
            H264EncodeParams {
                width,
                height,
                target_bitrate_bps: browser_quality_to_bitrate_bps(70),
                max_fps: 20,
            },
        )
        .expect("init real OpenH264 encoder");
        let decoder_factory = OpenH264DecoderFactory::new_browser(lib_path);
        let mut stream = H264PanelDecodeStream::new();

        let mut sources = Vec::with_capacity(frame_count as usize);
        let mut packets = Vec::with_capacity(frame_count as usize);
        for idx in 0..frame_count {
            let rgb = paint_scrolling_page_rgb(width, height, idx);
            let au = encoder.encode_rgb(&rgb, width, height, idx == 0).expect("encode frame");
            sources.push(rgb);
            packets.push(au);
        }

        let mut total_decode = Duration::ZERO;
        let mut max_decode = Duration::ZERO;
        let mut worst_mad = [0.0f64; 3];
        for (idx, (src, enc)) in sources.iter().zip(packets.iter()).enumerate() {
            let rev = u64::try_from(idx + 1).expect("rev");
            let started = Instant::now();
            let outcome = stream.decode_frame(
                &decoder_factory,
                H264AccessUnit {
                    stream_id: 1,
                    frame_rev: rev,
                    key_frame: enc.key_frame,
                    data: &enc.data,
                },
            );
            let elapsed = started.elapsed();
            total_decode += elapsed;
            max_decode = max_decode.max(elapsed);

            let H264DecodeOutcome::Frame(decoded) = outcome else {
                panic!("frame {idx} did not decode to a picture: {outcome:?}");
            };
            assert_eq!((decoded.width, decoded.height), (width, height));
            assert_eq!(decoded.rgb.len(), (width as usize) * (height as usize) * 3);
            let mad = channel_mean_abs_diff(src, &decoded.rgb);
            for ch in 0..3 {
                worst_mad[ch] = worst_mad[ch].max(mad[ch]);
                assert!(
                    mad[ch] <= 12.0,
                    "frame {idx} channel {ch} MAD {:.2} exceeded tolerance",
                    mad[ch]
                );
            }
        }

        let recovery_mad = assert_dropped_delta_recovers_on_key_frame(
            &mut encoder,
            &decoder_factory,
            &mut stream,
            width,
            height,
            frame_count,
        );

        let avg_ms = total_decode.as_secs_f64() * 1_000.0 / f64::from(frame_count);
        let max_ms = max_decode.as_secs_f64() * 1_000.0;
        eprintln!(
            "openh264 decode 1280x720 x{frame_count}: avg={avg_ms:.2} ms/frame, max={max_ms:.2} ms/frame, worst_mad=[{:.2}, {:.2}, {:.2}], recovery_mad=[{:.2}, {:.2}, {:.2}]",
            worst_mad[0], worst_mad[1], worst_mad[2], recovery_mad[0], recovery_mad[1], recovery_mad[2],
        );
    }
}
