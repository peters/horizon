//! Byte-sequence planning for submitting composer messages to an agent PTY.
//!
//! All submitted text is sanitized before wrapping in bracketed paste so
//! untrusted control bytes or escape sequences cannot break out of the paste
//! boundary. Enter (`\r`) is always scheduled as a distinct write after
//! [`PROMPT_SUBMIT_ENTER_DELAY`] so TUI agents with paste-burst detection
//! treat it as a real submit rather than pasted text.

use std::time::Duration;

use crate::AssetRef;

use super::{ComposerError, ComposerLimits};
use crate::DocumentLimits;

/// Delay between writing prompt text and the trailing Enter (`\r`) so TUI
/// agents with paste-burst detection treat the carriage return as a real
/// submit instead of pasted text.
pub const PROMPT_SUBMIT_ENTER_DELAY: Duration = Duration::from_millis(250);

/// Bracketed paste start escape sequence (`CSI 200 ~`).
pub const BRACKETED_PASTE_START: &[u8] = b"\x1b[200~";

/// Bracketed paste end escape sequence (`CSI 201 ~`).
pub const BRACKETED_PASTE_END: &[u8] = b"\x1b[201~";

/// Carriage return written as the distinct submit key after a paste.
pub const SUBMIT_ENTER_BYTES: &[u8] = b"\r";

/// A delayed write that follows the initial terminal write.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DelayedWrite {
    /// Wait duration before writing [`Self::bytes`].
    pub delay: Duration,
    /// Exact bytes to write to the terminal after [`Self::delay`].
    pub bytes: Vec<u8>,
}

/// Planned sequence of writes to send a composer submission to an agent PTY.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalWritePlan {
    /// Bytes written immediately (sanitized bracketed paste).
    pub initial: Vec<u8>,
    /// Optional follow-up write (Enter after [`PROMPT_SUBMIT_ENTER_DELAY`]).
    pub follow_up: Option<DelayedWrite>,
}

/// Remove control bytes that could break out of bracketed paste or inject
/// terminal escape sequences.
///
/// Normalizes `\r\n` and lone `\r` into `\n`, then keeps only ordinary
/// printable characters, `\n`, and `\t`. All other C0 (`0x00..=0x1F`), DEL
/// (`0x7F`), and C1 (`0x80..=0x9F`) control characters, including ESC
/// (`0x1B`), are stripped.
#[must_use]
pub fn sanitize_for_paste(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    let _ = chars.next();
                }
                out.push('\n');
            }
            '\n' | '\t' => out.push(ch),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Format an attachment reference path for placement before prompt text.
///
/// Control characters are stripped first. Paths containing whitespace or
/// shell-significant characters are wrapped in single quotes with embedded
/// single quotes escaped as `'\''`.
#[must_use]
pub fn format_attachment_ref(asset: &AssetRef) -> String {
    let clean: String = asset.as_str().chars().filter(|ch| !ch.is_control()).collect();
    if clean.is_empty() {
        return clean;
    }
    let needs_quoting = clean.chars().any(|ch| {
        ch.is_whitespace()
            || matches!(
                ch,
                '\'' | '"' | '\\' | '$' | '`' | '&' | '|' | ';' | '(' | ')' | '<' | '>' | '*' | '?' | '[' | ']' | '#'
            )
    });
    if !needs_quoting {
        return clean;
    }
    let mut quoted = String::with_capacity(clean.len() + 2);
    quoted.push('\'');
    for ch in clean.chars() {
        if ch == '\'' {
            quoted.push_str("'\\''");
        } else {
            quoted.push(ch);
        }
    }
    quoted.push('\'');
    quoted
}

/// Build the terminal byte-write plan for a composer submission.
///
/// Attachment references are placed before the message text, separated by a
/// single space. The combined payload is sanitized with [`sanitize_for_paste`]
/// and wrapped in bracketed paste (`\x1b[200~` ... `\x1b[201~`). A distinct
/// `\r` write is scheduled after [`PROMPT_SUBMIT_ENTER_DELAY`].
///
/// # Errors
///
/// Returns [`ComposerError`] if the draft text or attachment count exceeds
/// [`ComposerLimits`], or if the sanitized submission is empty.
pub fn plan_submit_bytes(text: &str, attachments: &[AssetRef]) -> Result<TerminalWritePlan, ComposerError> {
    if text.len() > ComposerLimits::MAX_DRAFT_BYTES {
        return Err(ComposerError::DraftTooLong {
            len: text.len(),
            max: ComposerLimits::MAX_DRAFT_BYTES,
        });
    }
    if attachments.len() > ComposerLimits::MAX_ATTACHMENTS {
        return Err(ComposerError::TooManyAttachments {
            count: attachments.len(),
            max: ComposerLimits::MAX_ATTACHMENTS,
        });
    }
    for asset in attachments {
        if asset.as_str().len() > DocumentLimits::MAX_ASSET_REF_BYTES {
            return Err(ComposerError::InvalidAttachmentRef {
                len: asset.as_str().len(),
                max: DocumentLimits::MAX_ASSET_REF_BYTES,
            });
        }
    }

    let mut attachment_prefix = String::new();
    for asset in attachments {
        let formatted = format_attachment_ref(asset);
        if formatted.is_empty() {
            continue;
        }
        if !attachment_prefix.is_empty() {
            attachment_prefix.push(' ');
        }
        attachment_prefix.push_str(&formatted);
    }

    let sanitized_text = sanitize_for_paste(text);
    let has_text = !sanitized_text.trim().is_empty();
    let payload = match (attachment_prefix.is_empty(), has_text) {
        (true, false) => return Err(ComposerError::EmptySubmission),
        (true, true) => sanitized_text,
        (false, false) => attachment_prefix,
        (false, true) => format!("{attachment_prefix} {sanitized_text}"),
    };

    let mut initial = Vec::with_capacity(BRACKETED_PASTE_START.len() + payload.len() + BRACKETED_PASTE_END.len());
    initial.extend_from_slice(BRACKETED_PASTE_START);
    initial.extend_from_slice(payload.as_bytes());
    initial.extend_from_slice(BRACKETED_PASTE_END);

    Ok(TerminalWritePlan {
        initial,
        follow_up: Some(DelayedWrite {
            delay: PROMPT_SUBMIT_ENTER_DELAY,
            bytes: SUBMIT_ENTER_BYTES.to_vec(),
        }),
    })
}
