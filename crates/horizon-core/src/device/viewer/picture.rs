//! Decode one bounded record at a time. Never feed an incomplete picture to
//! either decoder, or acknowledge input dimensions supplied by the header alone.
use std::io;
use std::path::Path;

use super::{invalid, protocol};
use crate::device::DeviceFrameSlot;
use crate::sync::device_video::{DeviceH264Decoder, OpenH264DeviceDecoder};
use horizon_sync_protocol::{MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH};

const MAX_HEADER: usize = 64;
const JPEG: usize = 16 * 1024 * 1024;
const H264: usize = 512 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Header {
    video: bool,
    width: u32,
    height: u32,
    length: usize,
    seq: u64,
}

fn number(field: Option<&str>, max: u64) -> io::Result<u64> {
    let n = field
        .filter(|s| !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|s| s.parse::<u64>().ok())
        .filter(|n| (1..=max).contains(n));
    n.ok_or_else(invalid)
}

impl Header {
    fn parse(line: &[u8], expected: u64) -> io::Result<Self> {
        let mut fields = str::from_utf8(line).map_err(|_| invalid())?.split(' ');
        let video = match fields.next() {
            Some("H264") => true,
            Some("JPEG") => false,
            _ => return Err(invalid()),
        };
        let width =
            u32::try_from(number(fields.next(), u64::from(MAX_DEVICE_FRAMEBUFFER_WIDTH))?).map_err(|_| invalid())?;
        let height =
            u32::try_from(number(fields.next(), u64::from(MAX_DEVICE_FRAMEBUFFER_HEIGHT))?).map_err(|_| invalid())?;
        let limit = if video { H264 } else { JPEG };
        let length = usize::try_from(number(fields.next(), limit as u64)?).map_err(|_| invalid())?;
        let seq = number(fields.next(), u64::MAX)?;
        if fields.next().is_some() || seq != expected || (video && (width % 2 != 0 || height % 2 != 0)) {
            return Err(invalid());
        }
        Ok(Self {
            video,
            width,
            height,
            length,
            seq,
        })
    }
}

pub(super) struct Picture {
    pub seq: u64,
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

pub(super) struct Pictures {
    ready: bool,
    control: bool,
    jpeg: protocol::Decoder,
    h264: Option<OpenH264DeviceDecoder>,
    header: Option<Header>,
    next: u64,
    partial: Vec<u8>,
    last_video: Option<(u32, u32)>,
}

impl Pictures {
    pub fn new(control: bool, path: Option<&Path>) -> io::Result<Self> {
        let h264 = path.and_then(|path| {
            OpenH264DeviceDecoder::new(path, MAX_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_FRAMEBUFFER_HEIGHT).ok()
        });
        Ok(Self {
            control,
            ready: false,
            jpeg: protocol::Decoder::new()?,
            h264,
            header: None,
            next: 1,
            partial: Vec::new(),
            last_video: None,
        })
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn has_video(&self) -> bool {
        self.h264.is_some()
    }

    pub fn incomplete(&self) -> bool {
        self.header.is_some() || !self.partial.is_empty()
    }

    pub fn read(&mut self, data: &mut &[u8]) -> io::Result<Option<Picture>> {
        if self.header.is_none() {
            let count = data.iter().position(|b| *b == b'\n').unwrap_or(data.len());
            if count + self.partial.len() > MAX_HEADER {
                return Err(invalid());
            }
            self.partial.extend_from_slice(&data[..count]);
            *data = &data[count..];
            if data.is_empty() {
                return Ok(None);
            }
            *data = &data[1..];
            if self.ready {
                let header = Header::parse(&self.partial, self.next)?;
                if header.video && self.h264.is_none() {
                    return Err(invalid());
                }
                self.header = Some(header);
            } else {
                let mode: &[u8] = if self.control { b"READY control" } else { b"READY view" };
                if self.partial != mode {
                    return Err(invalid());
                }
                self.ready = true;
            }
            self.partial.clear();
            return Ok(None);
        }
        let h = self.header.ok_or_else(invalid)?;
        let n = data.len().min(h.length - self.partial.len());
        self.partial.extend_from_slice(&data[..n]);
        *data = &data[n..];
        if self.partial.len() < h.length {
            return Ok(None);
        }
        let pixels = if h.video {
            let size = (h.width, h.height);
            if self.last_video != Some(size) && !starts_sequence(&self.partial) {
                return Err(invalid());
            }
            let rgb = self
                .h264
                .as_mut()
                .ok_or_else(invalid)?
                .decode(&self.partial)
                .map_err(|_| invalid())?
                .ok_or_else(invalid)?;
            if (rgb.width, rgb.height) != size {
                return Err(invalid());
            }
            self.last_video = Some(size);
            DeviceFrameSlot::rgba_from_rgb(h.width, h.height, &rgb.rgb).ok_or_else(invalid)?
        } else {
            self.last_video = None;
            self.jpeg.decode(h.width, h.height, &self.partial)?
        };
        self.next = self.next.checked_add(1).ok_or_else(invalid)?;
        self.header = None;
        self.partial.clear();
        Ok(Some(Picture {
            width: h.width,
            height: h.height,
            seq: h.seq,
            pixels,
        }))
    }
}

fn starts_sequence(data: &[u8]) -> bool {
    let mut sequence_parameters = false;
    let mut picture_parameters = false;
    for nal in data.windows(4).filter(|n| n[..3] == [0, 0, 1]) {
        match nal[3] & 31 {
            7 => sequence_parameters = true,
            8 => picture_parameters = sequence_parameters,
            5 => return picture_parameters,
            1..=4 => return false,
            _ => {}
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sync_direct_desktop_headers_require_the_next_complete_bounded_picture() {
        assert!(Header::parse(b"H264 1920 1080 524288 1", 1).is_ok());
        for line in [
            "H264 2 2 524289 1",
            "JPEG 2 2 16777217 1",
            "JPEG 4096 2 1 1",
            "JPEG 2 2 3 2",
            "JPEG 2 0 2 1",
            "H264 3 2 2 1",
            "JPEG 2 2 +1 1",
            "JPEG 2 2 1 1 ",
            "READY view",
        ] {
            assert!(Header::parse(line.as_bytes(), 1).is_err());
        }
        assert!(starts_sequence(b"\0\0\0\x01\x67a\0\0\x01\x68b\0\0\x01\x65c"));
        assert!(!starts_sequence(b"\0\0\x01\x41\0\0\x01\x65c"));
    }
}
