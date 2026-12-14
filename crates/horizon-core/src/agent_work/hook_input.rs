use std::io::{self, Read};

use serde::Deserialize;

use super::HookInput;
use crate::PanelKind;
use crate::picture::MAX_PICTURE_FILE_BYTES;

const IMAGE_PREFIX: &str = "data:application/octet-stream;base64,";
const MAX_ENCODED_BYTES: u64 = MAX_PICTURE_FILE_BYTES.div_ceil(3) * 4;

impl HookInput {
    /// Maximum lifecycle message size after removing inline picture data.
    pub const MAX_BYTES: u64 = 1024 * 1024;

    /// Read one event for the existing provider parser. Only the image bytes
    /// in a successful image-tool result have a separate allowance.
    ///
    /// # Errors
    ///
    /// Returns the input error if reading fails, or [`io::ErrorKind::InvalidData`]
    /// when the event exceeds the applicable size or format limits.
    pub fn read_bytes(kind: PanelKind, mut input: impl Read) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        input.by_ref().take(Self::MAX_BYTES + 1).read_to_end(&mut bytes)?;
        if bytes.len() as u64 <= Self::MAX_BYTES {
            return Ok(bytes);
        }
        let limit = || io::Error::new(io::ErrorKind::InvalidData, "hook input exceeds limit");
        if kind != PanelKind::Codex
            || !bytes
                .split(|&b| b == b'"')
                .any(|part| part.starts_with(IMAGE_PREFIX.as_bytes()))
        {
            return Err(limit());
        }
        input.take(MAX_ENCODED_BYTES).read_to_end(&mut bytes)?;
        if bytes.len() as u64 > Self::MAX_BYTES + MAX_ENCODED_BYTES {
            return Err(limit());
        }
        let data = image_data(&bytes).ok_or_else(limit)?;
        if (bytes.len() - data.len()) as u64 > Self::MAX_BYTES {
            return Err(limit());
        }
        // The borrowed string locates the exact field, even when other
        // fields contain identical text. Keep every other byte for validation.
        let start = data.as_ptr().addr() - bytes.as_ptr().addr();
        let end = start + data.len();
        bytes.drain(start..end);
        // Serde also accepts positional arrays for structs. Check the named
        // JSON path on the bounded envelope, after dropping the payload.
        let envelope: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| limit())?;
        if envelope
            .pointer("/tool_response/0/image_url")
            .and_then(serde_json::Value::as_str)
            != Some(IMAGE_PREFIX)
        {
            return Err(limit());
        }
        Ok(bytes)
    }
}

#[derive(Deserialize)]
struct ImageEvent<'a> {
    hook_event_name: &'a str,
    tool_name: &'a str,
    tool_use_id: &'a str,
    #[serde(borrow)]
    tool_response: [ImageItem<'a>; 1],
}

#[derive(Deserialize)]
struct ImageItem<'a> {
    #[serde(rename = "type")]
    kind: &'a str,
    image_url: &'a str,
}

fn image_data(bytes: &[u8]) -> Option<&str> {
    let event: ImageEvent<'_> = serde_json::from_slice(bytes).ok()?;
    let [item] = event.tool_response;
    if event.hook_event_name != "PostToolUse"
        || event.tool_name != "view_image"
        || event.tool_use_id.is_empty()
        || item.kind != "input_image"
    {
        return None;
    }
    let data = item.image_url.strip_prefix(IMAGE_PREFIX)?;
    let digits = data.trim_end_matches('=');
    let padding = data.len() - digits.len();
    (!digits.is_empty()
        && data.len().is_multiple_of(4)
        && padding <= 2
        && (data.len() / 4 * 3 - padding) as u64 <= MAX_PICTURE_FILE_BYTES
        && digits
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/')))
    .then_some(data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn limit() -> usize {
        usize::try_from(HookInput::MAX_BYTES).expect("1 MiB fits")
    }

    fn result(payload: &str) -> String {
        json!({
            "hook_event_name": "PostToolUse", "tool_name": "view_image", "tool_use_id": "t1",
            "tool_response": [{"type":"input_image", "image_url": format!("{IMAGE_PREFIX}{payload}")}],
            "tool_input":{"path":"/untouched.png"}, "turn_id":"turn-1"
        })
        .to_string()
    }

    fn read(event: &str) -> io::Result<Vec<u8>> {
        HookInput::read_bytes(PanelKind::Codex, event.as_bytes())
    }

    #[test]
    fn original_budget_is_inclusive_and_applies_to_every_other_byte() {
        let input = " ".repeat(limit());
        assert_eq!(read(&input).expect("at limit"), input.as_bytes());
        assert!(read(&(input + " ")).is_err());

        let data = "AQID".repeat(limit() / 4);
        let empty = result("");
        let padding = " ".repeat(limit() - empty.len());
        let exact = result(&data) + &padding;
        assert_eq!(read(&exact).expect("image only"), (empty + &padding).as_bytes());
        assert!(read(&(exact + " ")).is_err());
    }

    #[test]
    fn a_matching_value_in_another_field_keeps_its_bytes() {
        let image = "AQID".repeat(limit() / 8);
        let event = result(&image).replacen("/untouched.png", &format!("{IMAGE_PREFIX}{image}"), 1);
        let expected = result("").replacen("/untouched.png", &format!("{IMAGE_PREFIX}{image}"), 1);
        assert_eq!(read(&event).expect("discard only the response"), expected.as_bytes());
        assert!(read(&event.replace("tool_response", "another")).is_err());
    }

    #[test]
    fn allowance_only_covers_one_well_formed_image_result() {
        let event = result(&"AQID".repeat(limit() / 4));
        for kind in [PanelKind::Pi, PanelKind::Claude, PanelKind::Agy] {
            assert!(HookInput::read_bytes(kind, event.as_bytes()).is_err());
        }
        for (old, new) in [
            ("PostToolUse", "PreToolUse"),
            ("view_image", "other"),
            ("input_image", "input_text"),
            ("image_url", "caption"),
            ("t1", ""),
            ("base64,", "base64,!"),
            ("base64,", "base64,===="),
            ("base64,", "base64,AQ?D"),
            ("\"tool_response\":", "\"tool_response\":[],\"tool_response\":"),
        ] {
            assert!(read(&event.replacen(old, new, 1)).is_err(), "{old}");
        }
        let url = format!("{IMAGE_PREFIX}{}", "AQID".repeat(limit() / 4));
        let positional = json!({
            "hook_event_name":"PostToolUse", "tool_name":"view_image", "tool_use_id":"t1",
            "tool_response":[["input_image",url]]
        });
        assert!(read(&positional.to_string()).is_err());
        assert!(read(&event[..event.len() - 1]).is_err());
        assert!(read(&(event + "[]")).is_err());
    }
}
