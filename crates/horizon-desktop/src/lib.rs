//! Demand-driven desktop pixels. The caller owns authorization, encoding and transport.
#![forbid(unsafe_code)]

#[cfg(target_os = "linux")]
mod stream;
#[cfg(target_os = "linux")]
mod wayland;
#[cfg(target_os = "linux")]
pub use stream::{CaptureLease, Stream};

pub const MAX_WIDTH: u32 = 3840;
pub const MAX_HEIGHT: u32 = 2160;
pub const MAX_FPS: u32 = 60;

/// One complete top-down RGBA8 image. Ownership can move into a latest-frame slot.
#[derive(Debug)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

impl Frame {
    /// Reject empty, truncated, padded or oversize images before delivery.
    #[must_use]
    pub fn new(width: u32, height: u32, rgba: Vec<u8>) -> Option<Self> {
        if !(1..=MAX_WIDTH).contains(&width) || !(1..=MAX_HEIGHT).contains(&height) {
            return None;
        }
        let bytes = usize::try_from(width * height * 4).ok()?;
        (rgba.len() == bytes).then_some(Self { width, height, rgba })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_exactly_packed_bounded_frames_are_accepted() {
        for (width, height, bytes) in [
            (0, 1, 0),
            (1, 0, 0),
            (2, 1, 7),
            (2, 1, 9),
            (MAX_WIDTH + 1, 1, 4),
            (1, MAX_HEIGHT + 1, 4),
            (u32::MAX, u32::MAX, 4),
        ] {
            assert!(Frame::new(width, height, vec![0; bytes]).is_none());
        }
        let data = vec![1; 8];
        let ptr = data.as_ptr();
        let image = Frame::new(2, 1, data).unwrap();
        assert_eq!(image.rgba.as_ptr(), ptr);
    }
}
