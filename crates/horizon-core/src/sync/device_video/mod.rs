//! Home-side H.264 encoder, pinned runtime library loader, and encode CPU budget controller
//! for mirrored VNC device panels.

pub(crate) mod budget;
pub(crate) mod encoder;
pub(crate) mod library;

pub use self::encoder::{
    DeviceH264Encoder, DeviceH264EncoderFactory, EncodedH264Frame, H264_KEY_FRAME_INTERVAL, H264EncodeParams,
    OpenH264DeviceEncoder, OpenH264EncoderFactory, even_bounded_dimensions, quality_to_bitrate_bps,
};
pub use self::library::{
    DeviceVideoLibraryManager, DeviceVideoLibraryState, OPENH264_LIBRARY_VERSION, OPENH264_VENDOR_HOST,
    OpenH264LibraryError, PINNED_LIBRARIES, PinnedOpenH264Library, ensure_current_target_library,
};
use thiserror::Error;

/// Typed errors produced by the home-side H.264 device video encoder pipeline.
#[derive(Debug, Error)]
pub enum DeviceVideoError {
    #[error(transparent)]
    Library(#[from] OpenH264LibraryError),
    #[error("invalid H.264 frame geometry {width}x{height}")]
    InvalidGeometry { width: u32, height: u32 },
    #[error("invalid RGBA input buffer length: expected {expected} bytes, got {actual}")]
    InvalidRgbaLength { expected: usize, actual: usize },
    #[error("H.264 encoder initialization failed: {0}")]
    EncoderInit(String),
    #[error("H.264 encode failed: {0}")]
    EncodeFailed(String),
    #[error("H.264 encoder produced an empty or non-Annex-B access unit")]
    InvalidBitstream,
}
