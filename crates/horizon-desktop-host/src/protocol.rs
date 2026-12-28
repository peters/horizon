//! Validate both sides of the stream before forwarding any part of a record.
use std::io::{self, BufRead, Read};

use horizon_desktop::{MAX_FPS, MAX_HEIGHT, MAX_WIDTH};
use turbojpeg::{Compressor, Image, OwnedBuf, PixelFormat, Subsamp};

pub const COMMAND_LIMIT: usize = 5 + 4096 * 2;
pub const MAX_JPEG: usize = 16 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    Rate(u32),
    Pointer(u8),
    Key(u32, bool),
    Scroll,
    Text,
    Stop,
}

pub const MAX_ACCESS_UNIT: usize = 512 * 1024;

pub enum Event {
    Video {
        width: usize,
        height: usize,
        data: Vec<u8>,
    },
    Frame {
        width: usize,
        height: usize,
        unchanged: bool,
    },
    Paused,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid desktop record")
}

fn decimal(value: &str) -> io::Result<u32> {
    if value.len() > 10 || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    value.parse().map_err(|_| invalid())
}

fn step(value: &str) -> bool {
    decimal(value.strip_prefix('-').unwrap_or(value)).is_ok_and(|v| v <= 32)
}

fn valid_text(hex: &str) -> bool {
    if hex.is_empty() || !hex.len().is_multiple_of(2) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return false;
    }
    let bytes: Result<Vec<_>, _> = (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16))
        .collect();
    bytes.is_ok_and(|data| {
        str::from_utf8(&data).is_ok_and(|text| {
            text.chars()
                .all(|ch| !ch.is_control() || matches!(ch, '\t' | '\r' | '\n'))
        })
    })
}

pub fn parse(line: &[u8]) -> io::Result<Command> {
    if line.len() > COMMAND_LIMIT {
        return Err(invalid());
    }
    let words: Vec<_> = str::from_utf8(line).map_err(|_| invalid())?.splitn(6, ' ').collect();
    let position = |x, y| decimal(x).is_ok_and(|v| v < MAX_WIDTH) && decimal(y).is_ok_and(|v| v < MAX_HEIGHT);
    match words.as_slice() {
        ["stop"] => Ok(Command::Stop),
        ["rate", n] if n.len() <= 2 && decimal(n)? <= MAX_FPS => Ok(Command::Rate(decimal(n)?)),
        ["pointer", x, y, mask] if position(x, y) && decimal(mask)? < 128 => {
            Ok(Command::Pointer(mask.parse().map_err(|_| invalid())?))
        }
        ["scroll", x, y, dx, dy] if position(x, y) && step(dx) && step(dy) => Ok(Command::Scroll),
        ["key", symbol, down @ ("0" | "1")] if (1..=0x7fff_ffff).contains(&decimal(symbol)?) => {
            Ok(Command::Key(decimal(symbol)?, *down == "1"))
        }
        ["text", hex] if valid_text(hex) => Ok(Command::Text),
        _ => Err(invalid()),
    }
}

fn line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    reader.take(64).read_line(&mut line)?;
    if line.pop() != Some('\n') {
        return Err(invalid());
    }
    Ok(line)
}

pub fn handshake(reader: &mut impl BufRead, control: bool) -> io::Result<&'static [u8]> {
    let (expected, ready): (_, &[u8]) = if control {
        ("READY control", b"READY control\n")
    } else {
        ("READY view", b"READY view\n")
    };
    (line(reader)? == expected).then_some(ready).ok_or_else(invalid)
}

pub fn read_event(reader: &mut impl BufRead, pixels: &mut Vec<u8>) -> io::Result<Event> {
    let header = line(reader)?;
    if header == "PAUSED" {
        return Ok(Event::Paused);
    }
    let mut fields = header.split(' ');
    let video = match fields.next() {
        Some("FRAME") => false,
        Some("H264") => true,
        _ => return Err(invalid()),
    };
    let width = decimal(fields.next().ok_or_else(invalid)?)?;
    let height = decimal(fields.next().ok_or_else(invalid)?)?;
    if !(1..=MAX_WIDTH).contains(&width) || !(1..=MAX_HEIGHT).contains(&height) {
        return Err(invalid());
    }
    if video {
        let length = decimal(fields.next().ok_or_else(invalid)?)? as usize;
        if fields.next().is_some() || !(1..=MAX_ACCESS_UNIT).contains(&length) || (width | height) & 1 != 0 {
            return Err(invalid());
        }
        let mut data = vec![0; length];
        reader.read_exact(&mut data)?;
        if !data.starts_with(&[0, 0, 1]) && !data.starts_with(&[0, 0, 0, 1]) {
            return Err(invalid());
        }
        pixels.clear();
        return Ok(Event::Video {
            width: width as usize,
            height: height as usize,
            data,
        });
    }
    if fields.next().is_some() {
        return Err(invalid());
    }
    let len = (width * height * 4) as usize;
    let unchanged = if pixels.len() == len {
        read_over_previous(reader, pixels)?
    } else {
        pixels.resize(len, 0);
        reader.read_exact(pixels)?;
        false
    };
    Ok(Event::Frame {
        width: width as usize,
        height: height as usize,
        unchanged,
    })
}

// Equal prefixes already occupy the right place in the previous frame. At the first
// difference, use a bulk read for the rest. Never consume part of the next record.
fn read_over_previous(reader: &mut impl BufRead, mut pixels: &mut [u8]) -> io::Result<bool> {
    while !pixels.is_empty() {
        let input = match reader.fill_buf() {
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            result => result?,
        };
        let len = input.len().min(pixels.len());
        if len == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if input[..len] != pixels[..len] {
            reader.read_exact(pixels)?;
            return Ok(false);
        }
        reader.consume(len);
        pixels = &mut pixels[len..];
    }
    Ok(true)
}

pub fn compressor() -> io::Result<Compressor> {
    let mut encoder = Compressor::new().map_err(io::Error::other)?;
    encoder.set_subsamp(Subsamp::None).map_err(io::Error::other)?;
    encoder.set_quality(85).map_err(io::Error::other)?;
    Ok(encoder)
}

pub fn encode(encoder: &mut Compressor, pixels: &[u8], width: usize, height: usize) -> io::Result<OwnedBuf> {
    let jpeg = encoder
        .compress_to_owned(Image {
            pixels,
            width,
            height,
            pitch: width * 4,
            format: PixelFormat::RGBA,
        })
        .map_err(io::Error::other)?;
    if !(1..=MAX_JPEG).contains(&jpeg.len()) {
        return Err(invalid());
    }
    Ok(jpeg)
}
