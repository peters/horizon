//! Key-class classifier for the Stop guard: which outgoing panel actions are
//! interrupt-like, and on which [`InterruptPath`] they travel.

use horizon_conversation::{AgentKind, ComposerAction, ForwardedKey};

use super::InterruptPath;
use crate::panel::conversation::composer::PanelAgentState;
use crate::terminal::is_lone_escape;

/// Outgoing panel action evaluated by [`classify_interrupt_like_action`] before
/// bytes are written to a panel's PTY.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutgoingPanelAction<'a> {
    /// Action produced by the conversation composer (Stop control click or
    /// composer keyboard dispatch) in `effective_state`. `status_active`
    /// tells whether the document shows an active work status.
    Composer {
        action: &'a ComposerAction,
        effective_state: PanelAgentState,
        status_active: bool,
    },
    /// Raw bytes produced by the panel terminal keyboard handler (Conversation
    /// view when the composer does not hold focus, or Terminal view).
    TerminalBytes {
        bytes: &'a [u8],
        card_or_overlay_open: bool,
    },
}

/// Classify an outgoing panel action as an [`InterruptPath`] when it is
/// interrupt-like (`Esc` in every encoding, `Ctrl+C`, or the Stop control),
/// independent of [`horizon_conversation::AgentKind`].
///
/// The result names the path only. Every interrupt-like key class maps to the
/// same path value, so [`super::decide_interrupt`] cannot treat `Esc`,
/// `Ctrl+C`, and the Stop control differently.
///
/// Returns `None` for non-interrupt actions so normal typing, arrows, `Enter`,
/// `Shift+Tab`, option answers, `SkipQuestion`, and `Submit` are never
/// swallowed by the interrupt gate.
#[must_use]
pub fn classify_interrupt_like_action(outgoing: OutgoingPanelAction<'_>) -> Option<InterruptPath> {
    match outgoing {
        OutgoingPanelAction::Composer {
            action,
            effective_state,
            status_active,
        } => match action {
            ComposerAction::Interrupt | ComposerAction::ForwardKey(ForwardedKey::Esc | ForwardedKey::CtrlC) => {
                Some(InterruptPath::for_composer(effective_state, status_active))
            }
            ComposerAction::Submit { .. }
            | ComposerAction::ForwardKey(
                ForwardedKey::Tab
                | ForwardedKey::ShiftTab
                | ForwardedKey::Enter
                | ForwardedKey::Space
                | ForwardedKey::ArrowUp
                | ForwardedKey::ArrowDown
                | ForwardedKey::ArrowLeft
                | ForwardedKey::ArrowRight,
            )
            | ComposerAction::InsertNewline
            | ComposerAction::AttachImage(_)
            | ComposerAction::RemoveAttachment { .. }
            | ComposerAction::HistoryPrev
            | ComposerAction::HistoryNext
            | ComposerAction::OpenQueuedQuestions
            | ComposerAction::AnswerQuestion { .. }
            | ComposerAction::AnswerPermission { .. }
            | ComposerAction::SwitchToTerminal
            | ComposerAction::OpenModelPicker
            | ComposerAction::SelectModel { .. }
            | ComposerAction::ClearContext
            | ComposerAction::SubmitQuestion
            | ComposerAction::SkipQuestion
            | ComposerAction::SwitchQuestionTab { .. } => None,
        },
        OutgoingPanelAction::TerminalBytes {
            bytes,
            card_or_overlay_open,
        } => is_interrupt_like_terminal_bytes(bytes).then(|| InterruptPath::for_terminal_handler(card_or_overlay_open)),
    }
}

/// Return `true` when `bytes` is a non-empty sequence of interrupt-like
/// terminal encodings (`Esc` in legacy, Kitty CSI-u, or xterm modifyOtherKeys
/// form, or plain `Ctrl+C` in legacy, Kitty CSI-u, or xterm modifyOtherKeys
/// form).
#[must_use]
pub fn is_interrupt_like_terminal_bytes(mut bytes: &[u8]) -> bool {
    if bytes.is_empty() {
        return false;
    }
    while !bytes.is_empty() {
        let Some(consumed) = parse_interrupt_like_prefix(bytes) else {
            return false;
        };
        bytes = &bytes[consumed..];
    }
    true
}

/// Whether `bytes` are a key that ends the open turn of an agent of `kind`. Esc closes only a view of Grok, and Ctrl+C
/// clears only the message field of Pi.
#[must_use]
pub fn stops_agent(kind: AgentKind, bytes: &[u8]) -> bool {
    is_interrupt_like_terminal_bytes(bytes)
        && match kind {
            AgentKind::Grok => !is_lone_escape(bytes),
            AgentKind::Pi => is_lone_escape(bytes),
            AgentKind::Claude | AgentKind::Codex | AgentKind::OpenCode | AgentKind::Agy | AgentKind::KiloCode => true,
        }
}

fn parse_interrupt_like_prefix(bytes: &[u8]) -> Option<usize> {
    match *bytes.first()? {
        0x03 => Some(1),
        0x1b => match bytes.get(1).copied() {
            None | Some(0x03 | 0x1b) => Some(1),
            Some(b'[') => parse_csi_interrupt_sequence(bytes),
            Some(_) => None,
        },
        _ => None,
    }
}

fn parse_csi_interrupt_sequence(bytes: &[u8]) -> Option<usize> {
    let mut idx = 2;
    while idx < bytes.len() && matches!(bytes[idx], b'0'..=b'9' | b':' | b';') {
        idx += 1;
    }
    let final_byte = *bytes.get(idx)?;
    let params = &bytes[2..idx];
    let matched = match final_byte {
        b'u' => is_kitty_esc_or_ctrl_c(params),
        b'~' => params == b"27;1;27" || params == b"27;5;99",
        _ => false,
    };
    matched.then_some(idx + 1)
}

fn is_kitty_esc_or_ctrl_c(params: &[u8]) -> bool {
    const NON_LOCK_MOD_MASK: u32 = 0x3F;
    const CTRL_BIT: u32 = 0x04;

    let mut fields = params.split(|&b| b == b';');
    let Some(key_field) = fields.next() else {
        return false;
    };
    let Some(codepoint) = key_field.split(|&b| b == b':').next().and_then(parse_ascii_u32) else {
        return false;
    };
    let mods = match fields.next() {
        None => 1,
        Some(mod_field) => match mod_field.split(|&b| b == b':').next() {
            None | Some(b"") => 1,
            Some(raw) => match parse_ascii_u32(raw) {
                Some(v) => v,
                None => return false,
            },
        },
    };
    let Some(mod_bits) = mods.checked_sub(1) else {
        return false;
    };
    let non_lock_mods = mod_bits & NON_LOCK_MOD_MASK;
    (codepoint == 27 && non_lock_mods == 0) || (codepoint == 99 && non_lock_mods == CTRL_BIT)
}

fn parse_ascii_u32(bytes: &[u8]) -> Option<u32> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0_u32;
    for &byte in bytes {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))?;
    }
    Some(value)
}
