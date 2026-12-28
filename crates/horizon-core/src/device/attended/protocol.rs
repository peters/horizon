//! Length-delimited JPEG records and bounded input on the private SSH stdio stream.
use std::io::{self, BufRead, Read, Write};

use horizon_sync_protocol::{
    MAX_DEVICE_FRAMEBUFFER_HEIGHT, MAX_DEVICE_FRAMEBUFFER_WIDTH, MAX_DEVICE_SCROLL_DELTA, MAX_DEVICE_TEXT_BYTES,
};
use turbojpeg::{Decompressor, Image, PixelFormat};

use super::{Command, DesktopTarget, DeviceInputCommand};

const MAX_JPEG: u32 = 16 * 1024 * 1024;

pub(super) enum Event {
    Frame { width: u32, height: u32, rgba: Vec<u8> },
    Paused,
}

pub(super) fn invalid() -> io::Error {
    io::ErrorKind::InvalidData.into()
}

fn line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    if reader.take(64).read_line(&mut line)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if line.pop() != Some('\n') {
        return Err(invalid());
    }
    Ok(line)
}

pub(super) fn handshake(reader: &mut impl BufRead, target: &DesktopTarget, control: bool) -> io::Result<()> {
    let expected = match (target, control) {
        (DesktopTarget::Attended(_), false) => "READY view",
        (DesktopTarget::Attended(_), true) => "READY control",
        (DesktopTarget::Managed(_), false) => "READY managed-v1 view",
        (DesktopTarget::Managed(_), true) => "READY managed-v1 control",
    };
    if line(reader)? != expected {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) struct Decoder {
    decoder: Decompressor,
    jpeg: Vec<u8>,
}

impl Decoder {
    pub(crate) fn new() -> io::Result<Self> {
        let mut decoder = Decompressor::new().map_err(io::Error::other)?;
        decoder
            .set_max_memory(Some(64 * 1024 * 1024))
            .map_err(io::Error::other)?;
        decoder.set_scan_limit(32).map_err(io::Error::other)?;
        Ok(Self {
            decoder,
            jpeg: Vec::new(),
        })
    }

    pub(super) fn read(&mut self, reader: &mut impl BufRead) -> io::Result<Event> {
        let header = line(reader)?;
        if header == "PAUSED" {
            return Ok(Event::Paused);
        }
        let mut fields = header.split(' ');
        if fields.next() != Some("JPEG") {
            return Err(invalid());
        }
        let mut number = |max| {
            fields
                .next()
                .filter(|s| s.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|s| s.parse::<u32>().ok())
                .filter(|n| (1..=max).contains(n))
                .ok_or_else(invalid)
        };
        let width = number(MAX_DEVICE_FRAMEBUFFER_WIDTH)?;
        let height = number(MAX_DEVICE_FRAMEBUFFER_HEIGHT)?;
        let len = number(MAX_JPEG)?;
        if fields.next().is_some() {
            return Err(invalid());
        }
        self.jpeg.resize(len as usize, 0);
        reader.read_exact(&mut self.jpeg)?;
        let rgba = decode_rgba(&mut self.decoder, width, height, &self.jpeg)?;
        Ok(Event::Frame { width, height, rgba })
    }

    pub(crate) fn decode(&mut self, width: u32, height: u32, bytes: &[u8]) -> io::Result<Vec<u8>> {
        decode_rgba(&mut self.decoder, width, height, bytes)
    }
}

fn decode_rgba(decoder: &mut Decompressor, width: u32, height: u32, bytes: &[u8]) -> io::Result<Vec<u8>> {
    if !(1..=MAX_DEVICE_FRAMEBUFFER_WIDTH).contains(&width)
        || !(1..=MAX_DEVICE_FRAMEBUFFER_HEIGHT).contains(&height)
        || bytes.is_empty()
        || bytes.len() > MAX_JPEG as usize
    {
        return Err(invalid());
    }
    // Both independently supplied sizes must agree before allocating the decoded pixels.
    let actual = decoder.read_header(bytes).map_err(|_| invalid())?;
    if actual.width != width as usize || actual.height != height as usize {
        return Err(invalid());
    }
    let mut rgba = vec![0; actual.width * actual.height * 4];
    decoder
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

pub(super) fn encode(out: &mut Vec<u8>, command: &Command) -> io::Result<()> {
    let input = match command {
        Command::Rate(fps) => return writeln!(out, "rate {fps}"),
        Command::Input(input) => input,
    };
    encode_input(out, input)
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
