use std::sync::{Arc, Mutex};

use horizon_sync_protocol::{MAX_BROWSER_VIEWPORT_HEIGHT, MAX_BROWSER_VIEWPORT_WIDTH};
use proptest::prelude::*;

use super::DeviceVideoError;
use super::decoder::{
    DecodedRgbFrame, DeviceH264Decoder, DeviceH264DecoderFactory, H264AccessUnit, H264DecodeOutcome,
    H264PanelDecodeStream, OpenH264DecoderFactory, OpenH264DeviceDecoder,
};
use super::encoder::{
    DeviceH264Encoder as _, EncodedH264Frame, H264EncodeParams, OpenH264DeviceEncoder, browser_quality_to_bitrate_bps,
};
use super::library::ensure_current_target_library;

#[derive(Clone, Copy, Debug)]
enum StepReply {
    Frame(u8),
    NoPicture,
    DecodeError,
    FactoryError,
}

#[derive(Clone, Copy, Debug)]
enum RevChoice {
    Next,
    Zero,
    Repeat,
    Gap(u64),
    BackOne,
    Max,
    NearMax,
    Exact(u64),
}

#[derive(Clone, Copy, Debug)]
struct StreamStep {
    stream_id: u64,
    rev: RevChoice,
    key_frame: bool,
    reply: StepReply,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExpectedKind {
    Frame,
    NoPictureYet,
    NeedsKeyFrame,
    DecodeError,
}

struct StreamModel {
    stream_id: u64,
    awaiting_key_frame: bool,
    last_frame_rev: Option<u64>,
}

impl StreamModel {
    fn new() -> Self {
        Self {
            stream_id: 0,
            awaiting_key_frame: true,
            last_frame_rev: None,
        }
    }

    fn reset(&mut self, stream_id: u64) {
        self.stream_id = stream_id;
        self.awaiting_key_frame = true;
        self.last_frame_rev = None;
    }

    fn apply(&mut self, stream_id: u64, frame_rev: u64, key_frame: bool, reply: StepReply) -> ExpectedKind {
        if stream_id == 0 || frame_rev == 0 {
            self.reset(stream_id);
            return ExpectedKind::NeedsKeyFrame;
        }
        if key_frame {
            self.reset(stream_id);
            return match reply {
                StepReply::FactoryError | StepReply::DecodeError => ExpectedKind::DecodeError,
                StepReply::Frame(_) | StepReply::NoPicture => {
                    self.awaiting_key_frame = false;
                    self.last_frame_rev = Some(frame_rev);
                    if matches!(reply, StepReply::Frame(_)) {
                        ExpectedKind::Frame
                    } else {
                        ExpectedKind::NoPictureYet
                    }
                }
            };
        }
        if stream_id != self.stream_id
            || self.awaiting_key_frame
            || self.last_frame_rev.and_then(|p| p.checked_add(1)) != Some(frame_rev)
        {
            if stream_id != self.stream_id || !self.awaiting_key_frame {
                self.reset(stream_id);
            }
            return ExpectedKind::NeedsKeyFrame;
        }
        match reply {
            StepReply::Frame(_) => {
                self.last_frame_rev = Some(frame_rev);
                ExpectedKind::Frame
            }
            StepReply::NoPicture => {
                self.last_frame_rev = Some(frame_rev);
                ExpectedKind::NoPictureYet
            }
            StepReply::DecodeError | StepReply::FactoryError => {
                self.reset(stream_id);
                ExpectedKind::DecodeError
            }
        }
    }
}

struct StepFakeFactory(Arc<Mutex<StepReply>>);
struct StepFakeDecoder(Arc<Mutex<StepReply>>);

impl StepFakeFactory {
    fn new() -> Self {
        Self(Arc::new(Mutex::new(StepReply::Frame(1))))
    }
    fn set_reply(&self, reply: StepReply) {
        *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = reply;
    }
}

impl DeviceH264DecoderFactory for StepFakeFactory {
    fn create(&self) -> Result<Box<dyn DeviceH264Decoder>, DeviceVideoError> {
        if matches!(
            *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
            StepReply::FactoryError
        ) {
            return Err(DeviceVideoError::DecoderInit("synthetic factory error".into()));
        }
        Ok(Box::new(StepFakeDecoder(Arc::clone(&self.0))))
    }
}

impl DeviceH264Decoder for StepFakeDecoder {
    fn decode(&mut self, _access_unit: &[u8]) -> Result<Option<DecodedRgbFrame>, DeviceVideoError> {
        match *self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner) {
            StepReply::Frame(tag) => Ok(Some(DecodedRgbFrame {
                width: 4,
                height: 2,
                rgb: vec![tag; 24],
            })),
            StepReply::NoPicture => Ok(None),
            StepReply::DecodeError | StepReply::FactoryError => Err(DeviceVideoError::DecodeFailed("synthetic".into())),
        }
    }
}

fn arb_stream_step() -> impl Strategy<Value = StreamStep> {
    let stream_id = prop_oneof![Just(0u64), Just(1), Just(2), Just(3), Just(u64::MAX), any::<u64>()];
    let rev = prop_oneof![
        3 => Just(RevChoice::Next), 1 => Just(RevChoice::Zero), 1 => Just(RevChoice::Repeat),
        1 => (2u64..=5).prop_map(RevChoice::Gap), 1 => Just(RevChoice::BackOne),
        1 => Just(RevChoice::Max), 1 => Just(RevChoice::NearMax), 1 => any::<u64>().prop_map(RevChoice::Exact),
    ];
    let reply = prop_oneof![
        3 => any::<u8>().prop_map(StepReply::Frame), 2 => Just(StepReply::NoPicture),
        2 => Just(StepReply::DecodeError), 1 => Just(StepReply::FactoryError),
    ];
    (stream_id, rev, any::<bool>(), reply).prop_map(|(stream_id, rev, key_frame, reply)| StreamStep {
        stream_id,
        rev,
        key_frame,
        reply,
    })
}

fn resolve_rev(choice: RevChoice, prev: Option<u64>) -> u64 {
    match choice {
        RevChoice::Next => prev.map_or(1, |p| p.saturating_add(1)),
        RevChoice::Zero => 0,
        RevChoice::Repeat => prev.unwrap_or(1),
        RevChoice::Gap(gap) => prev.unwrap_or(1).saturating_add(gap),
        RevChoice::BackOne => prev.unwrap_or(1).saturating_sub(1),
        RevChoice::Max => u64::MAX,
        RevChoice::NearMax => u64::MAX - 1,
        RevChoice::Exact(v) => v,
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn h264_panel_decode_stream_property_invariants(steps in proptest::collection::vec(arb_stream_step(), 1..=64)) {
        static KEY_BYTES: [u8; 6] = [0x00, 0x00, 0x00, 0x01, 0x65, 0xAA];
        static DELTA_BYTES: [u8; 6] = [0x00, 0x00, 0x00, 0x01, 0x41, 0xBB];

        let factory = StepFakeFactory::new();
        let mut stream = H264PanelDecodeStream::new();
        let mut model = StreamModel::new();
        let mut blocked_until_key = true;

        for step in steps {
            let (prev_sid, prev_await, prev_rev) = (stream.stream_id(), stream.awaiting_key_frame(), stream.last_frame_rev());
            let frame_rev = resolve_rev(step.rev, prev_rev);
            factory.set_reply(step.reply);
            let au = H264AccessUnit {
                stream_id: step.stream_id, frame_rev, key_frame: step.key_frame,
                data: if step.key_frame { &KEY_BYTES } else { &DELTA_BYTES },
            };
            let actual = match stream.decode_frame(&factory, au) {
                H264DecodeOutcome::Frame(_) => ExpectedKind::Frame,
                H264DecodeOutcome::NoPictureYet => ExpectedKind::NoPictureYet,
                H264DecodeOutcome::NeedsKeyFrame => ExpectedKind::NeedsKeyFrame,
                H264DecodeOutcome::DecodeError(_) => ExpectedKind::DecodeError,
            };
            prop_assert_eq!(actual, model.apply(step.stream_id, frame_rev, step.key_frame, step.reply));
            if actual == ExpectedKind::Frame {
                prop_assert!(step.stream_id != 0 && frame_rev != 0);
                if !step.key_frame {
                    prop_assert!(!prev_await && step.stream_id == prev_sid);
                    prop_assert_eq!(prev_rev.and_then(|r| r.checked_add(1)), Some(frame_rev));
                }
            }
            if !step.key_frame && blocked_until_key {
                prop_assert_ne!(actual, ExpectedKind::Frame);
            }
            match actual {
                ExpectedKind::NeedsKeyFrame | ExpectedKind::DecodeError => blocked_until_key = true,
                ExpectedKind::Frame | ExpectedKind::NoPictureYet if step.key_frame => blocked_until_key = false,
                ExpectedKind::Frame | ExpectedKind::NoPictureYet => {}
            }
            prop_assert_eq!(stream.stream_id(), model.stream_id);
            prop_assert_eq!(stream.awaiting_key_frame(), model.awaiting_key_frame);
            prop_assert_eq!(stream.last_frame_rev(), model.last_frame_rev);
        }
    }
}

struct SplitMix64(u64);

impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_usize(&mut self, bound: usize) -> usize {
        if bound <= 1 {
            return 0;
        }
        usize::try_from(self.next_u64() % u64::try_from(bound).expect("usize fits u64")).unwrap_or(0)
    }

    fn next_u8(&mut self) -> u8 {
        u8::try_from(self.next_u64() & 0xFF).expect("masked u8")
    }
}

struct BitWriter {
    bytes: Vec<u8>,
    cur: u8,
    bits: u8,
}

impl BitWriter {
    fn write_bit(&mut self, bit: u8) {
        self.cur = (self.cur << 1) | (bit & 1);
        self.bits += 1;
        if self.bits == 8 {
            self.bytes.push(self.cur);
            self.cur = 0;
            self.bits = 0;
        }
    }

    fn write_ue(&mut self, value: u32) {
        let code = u64::from(value) + 1;
        let len = 64 - code.leading_zeros();
        for _ in 0..(len - 1) {
            self.write_bit(0);
        }
        for s in (0..len).rev() {
            self.write_bit(u8::try_from((code >> s) & 1).expect("bit"));
        }
    }

    fn finish_rbsp(mut self) -> Vec<u8> {
        self.write_bit(1);
        while self.bits != 0 {
            self.write_bit(0);
        }
        self.bytes
    }
}

fn build_oversized_sps_nal(width_mbs: u32, height_mbs: u32) -> Vec<u8> {
    let mut bw = BitWriter {
        bytes: Vec::new(),
        cur: 0,
        bits: 0,
    };
    for v in [0, 0, 2, 1] {
        bw.write_ue(v);
    }
    bw.write_bit(0);
    bw.write_ue(width_mbs.saturating_sub(1));
    bw.write_ue(height_mbs.saturating_sub(1));
    for bit in [1, 1, 0, 0] {
        bw.write_bit(bit);
    }
    let mut payload = vec![66u8, 0xC0, 52u8];
    payload.extend_from_slice(&bw.finish_rbsp());
    let mut out = vec![0x00, 0x00, 0x00, 0x01, 0x67];
    let mut zeros = 0u8;
    for byte in payload {
        if zeros == 2 && byte <= 3 {
            out.push(0x03);
            zeros = 0;
        }
        out.push(byte);
        zeros = if byte == 0 { zeros.saturating_add(1) } else { 0 };
    }
    out
}

fn split_annex_b_nals(data: &[u8]) -> Vec<Vec<u8>> {
    let mut starts = Vec::new();
    let mut i = 0;
    while i + 3 <= data.len() {
        if data[i..].starts_with(&[0, 0, 1]) {
            starts.push(i);
            i += 3;
        } else if data[i..].starts_with(&[0, 0, 0, 1]) {
            starts.push(i);
            i += 4;
        } else {
            i += 1;
        }
    }
    if starts.is_empty() {
        return vec![data.to_vec()];
    }
    (0..starts.len())
        .map(|k| data[starts[k]..starts.get(k + 1).copied().unwrap_or(data.len())].to_vec())
        .collect()
}

fn extract_sps_pps(data: &[u8]) -> Vec<u8> {
    split_annex_b_nals(data)
        .into_iter()
        .filter(|nal| {
            let off = if nal.starts_with(&[0, 0, 0, 1]) { 4 } else { 3 };
            nal.get(off).is_some_and(|b| matches!(b & 0x1F, 7 | 8))
        })
        .flatten()
        .collect()
}

fn paint_test_rgb(width: u32, height: u32, idx: u32) -> Vec<u8> {
    let mut rgb = vec![0u8; (width as usize) * (height as usize) * 3];
    let shift = (idx * 13) as usize;
    for y in 0..(height as usize) {
        let row = y * (width as usize) * 3;
        let px_rgb = if (y + shift) % 32 < 10 {
            [40u8, 120, 210]
        } else {
            [236u8, 240, 244]
        };
        for px in rgb[row..row + (width as usize) * 3].as_chunks_mut::<3>().0 {
            *px = px_rgb;
        }
    }
    rgb
}

fn mean_abs_diff(expected: &[u8], actual: &[u8]) -> [f64; 3] {
    assert_eq!(expected.len(), actual.len());
    let mut sums = [0u64; 3];
    for (e, a) in expected.as_chunks::<3>().0.iter().zip(actual.as_chunks::<3>().0) {
        for ch in 0..3 {
            sums[ch] += u64::from(e[ch].abs_diff(a[ch]));
        }
    }
    let denom = f64::from(u32::try_from(expected.len() / 3).expect("pixels fit u32"));
    sums.map(|s| f64::from(u32::try_from(s).expect("sum fits u32")) / denom)
}

fn encode_real_stream(
    lib_path: &std::path::Path,
    width: u32,
    height: u32,
    count: u32,
) -> (Vec<u8>, Vec<EncodedH264Frame>) {
    let mut enc = OpenH264DeviceEncoder::new(
        lib_path,
        H264EncodeParams {
            width,
            height,
            target_bitrate_bps: browser_quality_to_bitrate_bps(70),
            max_fps: 20,
        },
    )
    .expect("init real OpenH264 encoder");
    let first_rgb = paint_test_rgb(width, height, 0);
    let frames = (0..count)
        .map(|idx| {
            let rgb = if idx == 0 {
                first_rgb.clone()
            } else {
                paint_test_rgb(width, height, idx)
            };
            enc.encode_rgb(&rgb, width, height, idx == 0).expect("encode frame")
        })
        .collect();
    (first_rgb, frames)
}

#[derive(Default)]
struct HostileCounts {
    inputs_with_start_code: usize,
    direct_frame: usize,
    direct_none: usize,
    direct_library_err: usize,
    direct_refused_before_library: usize,
    stream_frame: usize,
    stream_none: usize,
    stream_needs_key: usize,
    stream_library_err: usize,
    stream_refused_before_library: usize,
}

struct ReachedLibraryCounts {
    direct: usize,
    stream: usize,
}

fn assert_decoded_bounds(frame: &DecodedRgbFrame) {
    assert!((1..=MAX_BROWSER_VIEWPORT_WIDTH).contains(&frame.width));
    assert!((1..=MAX_BROWSER_VIEWPORT_HEIGHT).contains(&frame.height));
    assert_eq!(frame.rgb.len(), (frame.width as usize) * (frame.height as usize) * 3);
}

fn feed_hostile_input(
    decoder: &mut OpenH264DeviceDecoder,
    factory: &OpenH264DecoderFactory,
    stream: &mut H264PanelDecodeStream,
    counts: &mut HostileCounts,
    data: &[u8],
    step_idx: usize,
) {
    const STREAM_ID: u64 = 1;

    let has_start_code = data.starts_with(&[0, 0, 1]) || data.starts_with(&[0, 0, 0, 1]);
    if has_start_code {
        counts.inputs_with_start_code += 1;
    }

    match decoder.decode(data) {
        Ok(Some(pic)) => {
            assert!(has_start_code, "input without Annex B start code decoded to a picture");
            assert_decoded_bounds(&pic);
            counts.direct_frame += 1;
        }
        Ok(None) => {
            assert!(has_start_code, "input without Annex B start code reached OpenH264");
            counts.direct_none += 1;
        }
        Err(DeviceVideoError::InvalidBitstream) => {
            assert!(
                !has_start_code,
                "non-empty input with Annex B start code was refused before OpenH264"
            );
            counts.direct_refused_before_library += 1;
        }
        Err(_) => {
            assert!(
                has_start_code,
                "input without Annex B start code should be refused with InvalidBitstream"
            );
            counts.direct_library_err += 1;
        }
    }
    let next_rev = stream.last_frame_rev().map_or(1, |r| r.saturating_add(1));
    let au = if step_idx > 0 && step_idx.is_multiple_of(50) {
        if (step_idx / 50).is_multiple_of(2) {
            H264AccessUnit {
                stream_id: STREAM_ID + 1,
                frame_rev: next_rev,
                key_frame: false,
                data,
            }
        } else {
            H264AccessUnit {
                stream_id: STREAM_ID,
                frame_rev: next_rev.saturating_add(1),
                key_frame: false,
                data,
            }
        }
    } else {
        H264AccessUnit {
            stream_id: STREAM_ID,
            frame_rev: next_rev,
            key_frame: stream.awaiting_key_frame() || step_idx.is_multiple_of(8),
            data,
        }
    };
    match stream.decode_frame(factory, au) {
        H264DecodeOutcome::Frame(pic) => {
            assert_decoded_bounds(&pic);
            counts.stream_frame += 1;
        }
        H264DecodeOutcome::NoPictureYet => counts.stream_none += 1,
        H264DecodeOutcome::NeedsKeyFrame => counts.stream_needs_key += 1,
        H264DecodeOutcome::DecodeError(DeviceVideoError::InvalidBitstream) => {
            counts.stream_refused_before_library += 1;
        }
        H264DecodeOutcome::DecodeError(_) => counts.stream_library_err += 1,
    }
}

fn mutate_access_unit(
    rng: &mut SplitMix64,
    corpus: &[&[u8]],
    large_sps_pps: &[u8],
    small_sps_pps: &[u8],
    huge_sps_list: &[Vec<u8>],
) -> Vec<u8> {
    let base_idx = rng.next_usize(corpus.len());
    let base = corpus[base_idx];
    match rng.next_usize(8) {
        0 => {
            let mut out = base.to_vec();
            for _ in 0..=rng.next_usize(16) {
                if !out.is_empty() {
                    let p = rng.next_usize(out.len());
                    out[p] ^= 1u8 << rng.next_usize(8);
                }
            }
            out
        }
        1 => {
            let mut out = base.to_vec();
            for _ in 0..=rng.next_usize(32) {
                if !out.is_empty() {
                    let p = rng.next_usize(out.len());
                    out[p] = rng.next_u8();
                }
            }
            out
        }
        2 => base[..rng.next_usize(base.len().saturating_add(1))].to_vec(),
        3 => {
            let mut nals = split_annex_b_nals(base);
            for i in (1..nals.len()).rev() {
                let j = rng.next_usize(i + 1);
                nals.swap(i, j);
            }
            nals.into_iter().flatten().collect()
        }
        4 => {
            let mut nals = split_annex_b_nals(base);
            if nals.len() > 1 && rng.next_usize(2) == 0 {
                nals.remove(rng.next_usize(nals.len()));
            } else if !nals.is_empty() {
                let k = rng.next_usize(nals.len());
                let d = nals[k].clone();
                nals.insert(k, d);
            }
            nals.into_iter().flatten().collect()
        }
        5 => [if base_idx < 15 { small_sps_pps } else { large_sps_pps }, base].concat(),
        6 => {
            let len = rng.next_usize(2_048);
            let mut out = if rng.next_usize(2) == 0 {
                vec![0, 0, 1]
            } else {
                vec![0, 0, 0, 1]
            };
            out.extend((0..len).map(|_| rng.next_u8()));
            out
        }
        _ => [huge_sps_list[rng.next_usize(huge_sps_list.len())].as_slice(), base].concat(),
    }
}

fn parse_hostile_input_seed() -> u64 {
    const DEFAULT_SEED: u64 = 0x5EED_4264_2026_1208;
    std::env::var("HORIZON_H264_HOSTILE_INPUT_SEED")
        .ok()
        .and_then(|s| {
            let t = s.trim();
            t.strip_prefix("0x")
                .or_else(|| t.strip_prefix("0X"))
                .map_or_else(|| t.parse::<u64>().ok(), |hex| u64::from_str_radix(hex, 16).ok())
        })
        .unwrap_or(DEFAULT_SEED)
}

fn assert_recovery_mad(expected: &[u8], decoded: &DecodedRgbFrame, dims: (u32, u32), label: &str) -> [f64; 3] {
    assert_eq!((decoded.width, decoded.height), dims);
    let mad = mean_abs_diff(expected, &decoded.rgb);
    for (ch, &val) in mad.iter().enumerate() {
        assert!(val <= 12.0, "{label} recovery channel {ch} MAD {val:.2} > 12.0");
    }
    mad
}

const DIRECT_MIN_REACHED_PERCENT: usize = 90;
const STREAM_MIN_REACHED_PERCENT: usize = 85;

fn assert_hostile_counts(counts: &HostileCounts, total_inputs: usize) -> ReachedLibraryCounts {
    let direct_reached_library = counts.direct_frame + counts.direct_none + counts.direct_library_err;
    assert_eq!(
        counts.direct_refused_before_library + direct_reached_library,
        total_inputs
    );
    assert_eq!(
        direct_reached_library, counts.inputs_with_start_code,
        "every non-empty input with an Annex B start code must reach OpenH264 directly"
    );
    assert!(
        counts.direct_refused_before_library > 0,
        "expected pre-library refusal path in OpenH264DeviceDecoder to be exercised"
    );
    assert!(
        direct_reached_library * 100 >= total_inputs * DIRECT_MIN_REACHED_PERCENT,
        "expected at least {DIRECT_MIN_REACHED_PERCENT}% of all hostile inputs to reach OpenH264 directly, got {direct_reached_library}/{total_inputs}"
    );
    let stream_reached_library = counts.stream_frame + counts.stream_none + counts.stream_library_err;
    assert_eq!(
        counts.stream_refused_before_library + stream_reached_library + counts.stream_needs_key,
        total_inputs
    );
    assert!(
        stream_reached_library * 100 >= total_inputs * STREAM_MIN_REACHED_PERCENT,
        "expected at least {STREAM_MIN_REACHED_PERCENT}% of all hostile inputs to reach OpenH264 through H264PanelDecodeStream, got {stream_reached_library}/{total_inputs}"
    );
    assert!(
        counts.stream_needs_key > 0,
        "expected refusal path in H264PanelDecodeStream to be exercised"
    );
    assert!(
        counts.stream_refused_before_library > 0,
        "expected pre-library refusal path through H264PanelDecodeStream to be exercised"
    );
    ReachedLibraryCounts {
        direct: direct_reached_library,
        stream: stream_reached_library,
    }
}

fn verify_clean_recovery(
    decoder: &mut OpenH264DeviceDecoder,
    factory: &OpenH264DecoderFactory,
    stream: &mut H264PanelDecodeStream,
    large: (&[u8], &[u8]),
    small: (&[u8], &[u8]),
) -> ([f64; 3], [f64; 3]) {
    let rec_large = decoder.decode(large.1).expect("direct 720p").expect("pic 720p");
    let large_mad = assert_recovery_mad(large.0, &rec_large, (1_280, 720), "direct 1280x720");
    let rec_small = decoder.decode(small.1).expect("direct 170x98").expect("pic 170x98");
    let small_mad = assert_recovery_mad(small.0, &rec_small, (170, 98), "direct 170x98");
    let H264DecodeOutcome::Frame(rec_stream) = stream.decode_frame(
        factory,
        H264AccessUnit {
            stream_id: 99,
            frame_rev: 1,
            key_frame: true,
            data: large.1,
        },
    ) else {
        panic!("H264PanelDecodeStream failed to recover on clean key frame");
    };
    let _ = assert_recovery_mad(large.0, &rec_stream, (1_280, 720), "stream 1280x720");
    (large_mad, small_mad)
}

#[test]
#[ignore = "downloads the vendor library"]
fn real_openh264_library_survives_20000_hostile_inputs_and_recovers() {
    const RANDOM_MUTATIONS: usize = 20_000;
    let seed = parse_hostile_input_seed();
    eprintln!("openh264 hostile-input test starting: seed={seed:#018x}");

    let dir = tempfile::tempdir().expect("tempdir");
    let lib_path = ensure_current_target_library(dir.path()).expect("download and verify library");
    let (large_rgb, large_frames) = encode_real_stream(&lib_path, 1_280, 720, 15);
    let (small_rgb, small_frames) = encode_real_stream(&lib_path, 170, 98, 15);
    assert_eq!(large_frames.len() + small_frames.len(), 30);

    let (large_sps_pps, small_sps_pps) = (
        extract_sps_pps(&large_frames[0].data),
        extract_sps_pps(&small_frames[0].data),
    );
    assert!(!large_sps_pps.is_empty() && !small_sps_pps.is_empty());
    let huge_sps_list = vec![
        build_oversized_sps_nal(128, 80),
        build_oversized_sps_nal(256, 144),
        build_oversized_sps_nal(512, 288),
        build_oversized_sps_nal(4096, 4096),
    ];
    let corpus: Vec<&[u8]> = large_frames
        .iter()
        .chain(&small_frames)
        .map(|f| f.data.as_slice())
        .collect();
    let factory = OpenH264DecoderFactory::new_browser(lib_path.clone());
    let mut decoder = OpenH264DeviceDecoder::new(&lib_path, MAX_BROWSER_VIEWPORT_WIDTH, MAX_BROWSER_VIEWPORT_HEIGHT)
        .expect("init OpenH264DeviceDecoder");
    let mut stream = H264PanelDecodeStream::new();
    let mut counts = HostileCounts::default();
    let mut total_inputs = 0usize;

    for frame_bytes in &corpus {
        let mut offset = 0usize;
        for nal in split_annex_b_nals(frame_bytes) {
            for cut in [offset, offset.saturating_add(3), offset.saturating_add(nal.len() / 2)] {
                feed_hostile_input(
                    &mut decoder,
                    &factory,
                    &mut stream,
                    &mut counts,
                    &frame_bytes[..cut.min(frame_bytes.len())],
                    total_inputs,
                );
                total_inputs += 1;
            }
            offset += nal.len();
        }
    }
    for sps in &huge_sps_list {
        feed_hostile_input(&mut decoder, &factory, &mut stream, &mut counts, sps, total_inputs);
        total_inputs += 1;
    }
    let mut rng = SplitMix64(seed);
    for _ in 0..RANDOM_MUTATIONS {
        let mutated = mutate_access_unit(&mut rng, &corpus, &large_sps_pps, &small_sps_pps, &huge_sps_list);
        feed_hostile_input(&mut decoder, &factory, &mut stream, &mut counts, &mutated, total_inputs);
        total_inputs += 1;
    }

    let (large_mad, small_mad) = verify_clean_recovery(
        &mut decoder,
        &factory,
        &mut stream,
        (&large_rgb, &large_frames[0].data),
        (&small_rgb, &small_frames[0].data),
    );
    let reached = assert_hostile_counts(&counts, total_inputs);

    eprintln!(
        "openh264 hostile-input summary: seed={seed:#018x}, inputs={total_inputs}, direct(frame={}, none={}, library_err={}, refused_before_library={}, reached_library={}), stream(frame={}, none={}, needs_key={}, library_err={}, refused_before_library={}, reached_library={}), recovery_mad_720p=[{:.2}, {:.2}, {:.2}], recovery_mad_170x98=[{:.2}, {:.2}, {:.2}]",
        counts.direct_frame,
        counts.direct_none,
        counts.direct_library_err,
        counts.direct_refused_before_library,
        reached.direct,
        counts.stream_frame,
        counts.stream_none,
        counts.stream_needs_key,
        counts.stream_library_err,
        counts.stream_refused_before_library,
        reached.stream,
        large_mad[0],
        large_mad[1],
        large_mad[2],
        small_mad[0],
        small_mad[1],
        small_mad[2],
    );
}
