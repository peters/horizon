//! Strict, length-bounded records on private pipes to the native picker.
use std::io::{self, BufRead, Read, Write};

use horizon_core::DeviceInputCommand;
use horizon_desktop::{Frame, MAX_HEIGHT, MAX_WIDTH};

const HEADER_LIMIT: u64 = 64;
const MAX_TEXT: usize = 4096;

pub enum Event {
    Frame(Frame),
    Paused,
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid desktop adapter record")
}

fn line(reader: &mut impl BufRead) -> io::Result<String> {
    let mut line = String::new();
    reader.take(HEADER_LIMIT).read_line(&mut line)?;
    if line.pop() != Some('\n') {
        return Err(invalid());
    }
    Ok(line)
}

pub fn handshake(reader: &mut impl BufRead, control: bool) -> io::Result<()> {
    let expected = if control { "READY control" } else { "READY view" };
    if line(reader)? != expected {
        return Err(invalid());
    }
    Ok(())
}

pub fn read_event(reader: &mut impl BufRead) -> io::Result<Event> {
    let header = line(reader)?;
    if header == "PAUSED" {
        return Ok(Event::Paused);
    }
    let mut fields = header.split(' ');
    if fields.next() != Some("FRAME") {
        return Err(invalid());
    }
    let mut number = || fields.next().and_then(|v| v.parse::<u32>().ok()).ok_or_else(invalid);
    let width = number()?;
    let height = number()?;
    if fields.next().is_some() || !(1..=MAX_WIDTH).contains(&width) || !(1..=MAX_HEIGHT).contains(&height) {
        return Err(invalid());
    }
    let mut pixels = vec![0; (width * height * 4) as usize];
    reader.read_exact(&mut pixels)?;
    Frame::new(width, height, pixels).map(Event::Frame).ok_or_else(invalid)
}

pub fn write_input(out: &mut impl Write, input: &DeviceInputCommand) -> io::Result<()> {
    match input {
        DeviceInputCommand::Pointer { x, y, button_mask } => writeln!(out, "pointer {x} {y} {button_mask}"),
        DeviceInputCommand::Scroll { x, y, delta_x, delta_y } => writeln!(out, "scroll {x} {y} {delta_x} {delta_y}"),
        DeviceInputCommand::Key { keysym, down } => writeln!(out, "key {keysym} {}", u8::from(*down)),
        DeviceInputCommand::Text(text) if !text.is_empty() && text.len() <= MAX_TEXT => {
            write!(out, "text ")?;
            for byte in text.as_bytes() {
                write!(out, "{byte:02x}")?;
            }
            writeln!(out)
        }
        DeviceInputCommand::Text(_) => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_consent_and_bounded_frames() {
        assert!(handshake(&mut &b"READY view\n"[..], true).is_err());
        assert!(handshake(&mut &b"READY control\n"[..], false).is_err());
        assert!(handshake(&mut &b"READY control\n"[..], true).is_ok());
        let mut reader = &b"FRAME 1 1\n\x01\x02\n\x04PAUSED\n"[..];
        assert!(matches!(read_event(&mut reader),Ok(Event::Frame(f)) if f.rgba==[1,2,10,4]));
        assert!(matches!(read_event(&mut reader), Ok(Event::Paused)));
        for data in [
            "FRAME 0 1\n",
            "FRAME 1 1\na",
            "FRAME 9999999 1\n",
            "FRAME 1 9999999\n",
            "PAUSED",
            "FRAME 1 1 1\n",
            &"x".repeat(66),
        ] {
            assert!(read_event(&mut data.as_bytes()).is_err());
        }
    }

    #[test]
    fn text_cannot_create_a_second_command() {
        let mut out = Vec::new();
        write_input(&mut out, &DeviceInputCommand::Text("ø\nstop".into())).expect("command");
        assert_eq!(out, b"text c3b80a73746f70\n");
    }
}
