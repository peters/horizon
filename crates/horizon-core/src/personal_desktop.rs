//! Private messages between this computer's Settings window and its desktop helper.
//! The child owns all permissions, pairings and network connections.

use std::fmt::Write as _;

use horizon_sync_protocol::is_direct_desktop_ipv4;
use zeroize::Zeroizing;

use crate::sync::{PairingQrMatrix, pairing_link::is_bidi_control};

pub const MAX_DEVICES: usize = 16;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    View,
    Control,
}

impl Mode {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "view" => Some(Self::View),
            "control" => Some(Self::Control),
            _ => None,
        }
    }
}

#[must_use]
pub fn valid_name(name: &str) -> bool {
    (1..=48).contains(&name.len())
        && name.trim() == name
        && !name
            .chars()
            .any(|c| c.is_control() || is_bidi_control(c) || matches!(c, '\u{2028}' | '\u{2029}'))
}

fn lower_hex(text: &str) -> bool {
    text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn device_id(text: &str) -> bool {
    text.len() == 12 && lower_hex(text)
}

fn number(text: &str) -> bool {
    text.len() == 6 && text.bytes().all(|b| b.is_ascii_digit())
}

pub enum Command {
    Enable(Mode),
    Invite(String),
    Allow(Zeroizing<String>),
    Cancel,
    Revoke(String),
    Stop,
    Disable,
}

impl Command {
    /// Reject anything that could add a field or a second line to a command.
    #[must_use]
    pub fn encode(&self) -> Option<Zeroizing<String>> {
        let line = match self {
            Self::Enable(Mode::View) => "ENABLE view\n".into(),
            Self::Enable(Mode::Control) => "ENABLE control\n".into(),
            Self::Invite(name) if valid_name(name) => {
                let mut line = String::from("INVITE ");
                for byte in name.bytes() {
                    write!(line, "{byte:02x}").ok()?;
                }
                line.push('\n');
                line
            }
            Self::Allow(code) if number(code) => format!("ALLOW {}\n", code.as_str()),
            Self::Revoke(id) if device_id(id) => format!("REVOKE {id}\n"),
            Self::Cancel => "CANCEL\n".into(),
            Self::Stop => "STOP\n".into(),
            Self::Disable => "DISABLE\n".into(),
            _ => return None,
        };
        Some(Zeroizing::new(line))
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Network,
    Busy,
    Permission,
    Storage,
    Expired,
    Invalid,
    Unavailable,
    Full,
}

pub enum Reply {
    Off,
    On(Mode),
    Idle,
    Device(String),
    Removed(String),
    Active(String),
    Qr(Mode, PairingQrMatrix),
    Verify(Zeroizing<String>),
    Error(Failure),
}

impl Reply {
    /// Parse one bounded record without its LF. Never retain or display a raw reply.
    #[must_use]
    pub fn parse(line: &str) -> Option<Self> {
        let (tag, value) = line.split_once(' ').unwrap_or((line, ""));
        Some(match tag {
            "OFF" if line == tag => Self::Off,
            "ON" => Self::On(Mode::parse(value)?),
            "IDLE" if line == tag => Self::Idle,
            "DEVICE" if device_id(value) => Self::Device(value.to_owned()),
            "REMOVED" if device_id(value) => Self::Removed(value.to_owned()),
            "ACTIVE" if device_id(value) => Self::Active(value.to_owned()),
            "QR" => Self::Qr(invitation_mode(value)?, PairingQrMatrix::encode(value).ok()?),
            "VERIFY" if number(value) => Self::Verify(Zeroizing::new(value.to_owned())),
            "ERROR" => Self::Error(match value {
                "NETWORK" => Failure::Network,
                "BUSY" => Failure::Busy,
                "PERMISSION" => Failure::Permission,
                "STORAGE" => Failure::Storage,
                "EXPIRED" => Failure::Expired,
                "INVALID" => Failure::Invalid,
                "UNAVAILABLE" => Failure::Unavailable,
                "FULL" => Failure::Full,
                _ => return None,
            }),
            _ => return None,
        })
    }
}

fn invitation_mode(text: &str) -> Option<Mode> {
    let (ip, rest) = text.strip_prefix("horizon://desktop?v=1&ip=")?.split_once("&pin=")?;
    let (pin, rest) = rest.split_once("&invite=")?;
    let (proof, rest) = rest.split_once("&mode=")?;
    let (mode, name) = rest.split_once("&name=")?;
    if !is_direct_desktop_ipv4(ip.parse().ok()?)
        || pin.len() != 64
        || !lower_hex(pin)
        || proof.len() != 64
        || !lower_hex(proof)
        || !(2..=96).contains(&name.len())
        || !name.len().is_multiple_of(2)
        || !lower_hex(name)
    {
        return None;
    }
    let bytes = (0..name.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&name[index..index + 2], 16))
        .collect::<Result<Vec<_>, _>>()
        .ok()?;
    if !valid_name(str::from_utf8(&bytes).ok()?) {
        return None;
    }
    Mode::parse(mode)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn personal_desktop_only_sends_bounded_single_commands() {
        let wire = Command::Invite("Å".into()).encode().unwrap();
        assert_eq!(wire.as_str(), "INVITE c385\n");
        assert_eq!(Command::Enable(Mode::View).encode().unwrap().as_str(), "ENABLE view\n");
        assert!(Command::Revoke("abc\nSTOP".into()).encode().is_none());
        assert!(Command::Allow(Zeroizing::new("12345".into())).encode().is_none());
        for name in [
            "",
            " ",
            "name ",
            "x\ny",
            "a\u{202e}b",
            "a\u{2028}b",
            "a\u{2029}b",
            &"ø".repeat(25),
        ] {
            assert!(Command::Invite(name.into()).encode().is_none());
        }
    }

    #[test]
    fn personal_desktop_refuses_foreign_links_and_invalid_fields() {
        let qr = format!(
            "QR horizon://desktop?v=1&ip=100.64.0.4&pin={}&invite={}&mode=view&name=5043",
            "ab".repeat(32),
            "cd".repeat(32)
        );
        assert!(matches!(Reply::parse(&qr), Some(Reply::Qr(Mode::View, _))));
        for invalid in [
            qr.replace("100.64.0.4", "127.0.0.1"),
            qr.replace("desktop", "pair"),
            qr.replace("5043", "0a"),
            qr.replace("view", "other"),
            qr.replace("invite=", "invite=X"),
            format!("{qr}&mode=control"),
        ] {
            assert!(Reply::parse(&invalid).is_none());
        }
        for line in [
            "OFF ",
            "IDLE\r",
            "VERIFY 1234a6",
            "ACTIVE 0123456789AB",
            "ERROR unknown",
        ] {
            assert!(Reply::parse(line).is_none());
        }
    }
}
