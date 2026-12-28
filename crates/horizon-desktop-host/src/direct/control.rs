//! Only grants cross SSH in direct mode. Do not mix this grammar with viewer input.
use std::io;

pub(super) const LINE_LIMIT: usize = 98;

#[derive(Clone, Copy)]
pub(super) enum Command {
    Open { id: u64, control: bool, digest: [u8; 32] },
    Renew(u64),
    Close(u64),
}

pub(super) fn mode(control: bool) -> &'static str {
    if control { "control" } else { "view" }
}

pub(super) fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid desktop protocol")
}

pub(super) fn number(value: &str) -> io::Result<u64> {
    if value.starts_with('0') || !value.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    value.parse().map_err(|_| invalid())
}

pub(super) fn parse(line: &[u8]) -> io::Result<Command> {
    if line.len() > LINE_LIMIT || !line.is_ascii() {
        return Err(invalid());
    }
    let mut fields = str::from_utf8(line).map_err(|_| invalid())?.split(' ');
    let verb = fields.next().ok_or_else(invalid)?;
    let id = number(fields.next().ok_or_else(invalid)?)?;
    let command = match verb {
        "OPEN" => {
            let control = match fields.next() {
                Some("view") => false,
                Some("control") => true,
                _ => return Err(invalid()),
            };
            let hex = fields.next().ok_or_else(invalid)?;
            if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Err(invalid());
            }
            let mut digest = [0; 32];
            for (i, b) in digest.iter_mut().enumerate() {
                *b = u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).map_err(|_| invalid())?;
            }
            Command::Open { id, control, digest }
        }
        "RENEW" => Command::Renew(id),
        "CLOSE" => Command::Close(id),
        _ => return Err(invalid()),
    };
    if fields.next().is_some() {
        return Err(invalid());
    }
    Ok(command)
}

pub(super) fn offer(id: u64, address: std::net::Ipv4Addr, fingerprint: [u8; 32], control: bool) -> String {
    use std::fmt::Write;
    let mut data = format!("OFFER {id} {address} {} ", mode(control));
    for byte in fingerprint {
        let _ = write!(data, "{byte:02x}");
    }
    data.push('\n');
    data
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ssh_accepts_only_session_authority_and_never_taps_or_frames() {
        let digest = "af".repeat(32);
        let line = format!("OPEN 18446744073709551615 control {digest}");
        let Command::Open {
            id,
            control,
            digest: parsed,
        } = parse(line.as_bytes()).unwrap()
        else {
            panic!()
        };
        assert_eq!((id, control, parsed), (u64::MAX, true, [0xaf; 32]));
        assert!(matches!(parse(b"RENEW 11"), Ok(Command::Renew(11))));
        assert!(matches!(parse(b"CLOSE 11"), Ok(Command::Close(11))));
        for bytes in [
            "RENEW +11",
            "RENEW 0",
            "RENEW 01",
            "CLOSE 1 ",
            "pointer 1 1 1",
            "rate 30",
            "JPEG 40 60 10",
            "key 92 1",
            "text 4142",
            "OPEN 1 view 01",
            &format!("OPEN 1 view {digest}0"),
            &format!("OPEN 1 admin {digest}"),
            &format!("OPEN 1 view {digest}\n"),
        ] {
            assert!(parse(bytes.as_bytes()).is_err());
        }
    }
}
