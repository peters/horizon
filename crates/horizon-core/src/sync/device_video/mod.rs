//! H.264 encoder and decoder, pinned runtime library loader, and encode CPU budget controller
//! for mirrored device and browser panels.

pub(crate) mod budget;
pub(crate) mod decoder;
#[cfg(test)]
mod decoder_hostile_input_tests;
pub(crate) mod encoder;
pub(crate) mod library;

pub use self::decoder::{
    DecodedRgbFrame, DeviceH264Decoder, DeviceH264DecoderFactory, H264AccessUnit, H264DecodeOutcome,
    H264PanelDecodeStream, OpenH264DecoderFactory, OpenH264DeviceDecoder,
};
pub use self::encoder::{
    DeviceH264Encoder, DeviceH264EncoderFactory, EncodedH264Frame, H264_KEY_FRAME_INTERVAL, H264EncodeParams,
    OpenH264DeviceEncoder, OpenH264EncoderFactory, browser_quality_to_bitrate_bps, even_bounded_dimensions,
    quality_to_bitrate_bps,
};
pub use self::library::{
    DeviceVideoLibraryManager, DeviceVideoLibraryState, OPENH264_LIBRARY_VERSION, OPENH264_VENDOR_HOST,
    OpenH264LibraryError, PINNED_LIBRARIES, PinnedOpenH264Library, ensure_current_target_library,
};
use thiserror::Error;

/// Home-side H.264 capabilities advertised in node `Hello`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct VideoCapabilities {
    pub(crate) device_video: bool,
    pub(crate) browser_video: bool,
}

/// True when either advertised H.264 capability no longer matches the current encoder state.
pub(crate) fn video_capabilities_are_stale(advertised: VideoCapabilities, current: VideoCapabilities) -> bool {
    super::device::device_video_advert_is_stale(advertised.device_video, current.device_video)
        || super::device::device_video_advert_is_stale(advertised.browser_video, current.browser_video)
}

/// Typed errors produced by the H.264 device and browser video pipeline.
#[derive(Debug, Error)]
pub enum DeviceVideoError {
    #[error(transparent)]
    Library(#[from] OpenH264LibraryError),
    #[error("invalid H.264 frame geometry {width}x{height}")]
    InvalidGeometry { width: u32, height: u32 },
    #[error("invalid RGBA input buffer length: expected {expected} bytes, got {actual}")]
    InvalidRgbaLength { expected: usize, actual: usize },
    #[error("invalid RGB input buffer length: expected {expected} bytes, got {actual}")]
    InvalidRgbLength { expected: usize, actual: usize },
    #[error("H.264 encoder initialization failed: {0}")]
    EncoderInit(String),
    #[error("H.264 encode failed: {0}")]
    EncodeFailed(String),
    #[error("H.264 decoder initialization failed: {0}")]
    DecoderInit(String),
    #[error("H.264 decode failed: {0}")]
    DecodeFailed(String),
    #[error("H.264 encoder produced an empty or non-Annex-B access unit")]
    InvalidBitstream,
}
