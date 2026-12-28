//! Bounded JPEG decoding and input records on the direct viewer connection.
use std::io::{self, Write};

use horizon_sync_protocol::{
    MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_TEXT_BYTES,
};
use turbojpeg::{Decompressor, Image, PixelFormat};

use super::DeviceInputCommand;

const MAX_JPEG: usize = 16 * 1024 * 1024;

fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

pub(crate) struct Decoder(Decompressor);

impl Decoder {
    pub(crate) fn new() -> io::Result<Self> {
        let mut decoder = Decompressor::new().map_err(io::Error::other)?;
        decoder
            .set_max_memory(Some(64 * 1024 * 1024))
            .map_err(io::Error::other)?;
        decoder.set_scan_limit(32).map_err(io::Error::other)?;
        Ok(Self(decoder))
    }

    pub(crate) fn decode(&mut self, width: u32, height: u32, bytes: &[u8]) -> io::Result<Vec<u8>> {
        if !(1..=MAX_DEVICE_FRAMEBUFFER_WIDTH).contains(&width)
            || !(1..=MAX_DEVICE_FRAMEBUFFER_HEIGHT).contains(&height)
            || bytes.is_empty()
            || bytes.len() > MAX_JPEG
        {
            return Err(invalid());
        }
        // Both independently supplied sizes must agree before allocating the decoded pixels.
        let actual = self.0.read_header(bytes).map_err(|_| invalid())?;
        if actual.width != width as usize || actual.height != height as usize {
            return Err(invalid());
        }
        let mut rgba = vec![0; actual.width * actual.height * 4];
        self.0
            .decompress(
                bytes,
                Image {
                    pixels: rgba.as_mut_slice(),
                    width: actual.width,
                    height: actual.height,
                    pitch: actual.width * 4,
                    format: PixelFormat::RGBA,
                },
            )
            .map_err(|_| invalid())?;
        Ok(rgba)
    }
}

pub(crate) fn valid(command: &DeviceInputCommand, (width, height): (u32, u32)) -> bool {
    let inside = |x: u16, y: u16| u32::from(x) < width && u32::from(y) < height;
    match command {
        DeviceInputCommand::Pointer { x, y, button_mask } => inside(*x, *y) && *button_mask < 128,
        DeviceInputCommand::Scroll { x, y, delta_x, delta_y } => {
            let range = -MAX_DEVICE_SCROLL_DELTA..=MAX_DEVICE_SCROLL_DELTA;
            inside(*x, *y) && range.contains(delta_x) && range.contains(delta_y) && (*delta_x != 0 || *delta_y != 0)
        }
        DeviceInputCommand::Key { keysym, .. } => (1..=0x7fff_ffff).contains(keysym),
        DeviceInputCommand::Text(text) => {
            (1..=MAX_DEVICE_TEXT_BYTES).contains(&text.len())
                && text.chars().all(|c| !c.is_control() || matches!(c, '\r' | '\n' | '\t'))
        }
    }
}

pub(crate) fn encode_input(out: &mut Vec<u8>, input: &DeviceInputCommand) -> io::Result<()> {
    match input {
        DeviceInputCommand::Pointer { x, y, button_mask } => writeln!(out, "pointer {x} {y} {button_mask}"),
        DeviceInputCommand::Scroll { x, y, delta_x, delta_y } => writeln!(out, "scroll {x} {y} {delta_x} {delta_y}"),
        DeviceInputCommand::Key { keysym, down } => writeln!(out, "key {keysym} {}", u8::from(*down)),
        DeviceInputCommand::Text(text) => {
            write!(out, "text ")?;
            for byte in text.as_bytes() {
                write!(out, "{byte:02x}")?;
            }
            writeln!(out)
        }
    }
}
