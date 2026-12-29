//! The unmarked Enter behind a paste that has the mark of the Terminal view (SYNC-167).
//!
//! The mark says that a person sees the terminal, so the text passes as terminal input. An Enter without the mark says
//! only "send that text". A slow link can bring it after the agent opened a permission prompt or a question, and there
//! it chooses the marked option, which nobody chose. The home therefore reads the live screen before this Enter. An
//! Enter with the mark is a key that a person pressed at the terminal, so it always passes.

use std::collections::HashMap;
use std::time::Instant;

use horizon_conversation::composer::{BRACKETED_PASTE_START, SUBMIT_ENTER_BYTES};
use horizon_conversation::{AgentKind, ComposerError, QuestionCardForm};
use horizon_sync_protocol::{ClientInput, ClientInputPayload};

use super::{
    HeldPanelInputs, MAX_OPEN_MESSAGES, MESSAGE_ENTER_WINDOW, PasteEndKind, SenderKey, classify_paste_chunk_end,
    live_agent, update_paste_tail,
};
use crate::PanelAgentState;
use crate::panel::conversation::permission_decision::LiveAgentScreen;
use crate::sync::SyncPanelRegistration;

/// How much of a marked paste came.
enum Progress {
    /// The end mark did not come. A chunk can end inside that mark, so these are the last bytes.
    Open(Vec<u8>),
    Complete,
}

/// A marked paste that waits for its Enter.
struct MarkedText {
    /// The question that was open when the text came. The text can be the answer to it.
    question: Option<QuestionCardForm>,
    progress: Progress,
    expires_at: Instant,
}

/// The marked pastes that wait for their Enter, by panel and device.
#[derive(Default)]
pub(super) struct MarkedTexts(HashMap<SenderKey, MarkedText>);

impl MarkedTexts {
    fn take(&mut self, key: &SenderKey, now: Instant) -> Option<MarkedText> {
        self.0.remove(key).filter(|text| now < text.expires_at)
    }

    fn keep(&mut self, key: SenderKey, text: MarkedText, now: Instant) {
        self.0.retain(|_, text| now < text.expires_at);
        if self.0.len() < MAX_OPEN_MESSAGES {
            self.0.insert(key, text);
        }
    }
}

/// Return the reason when `input` is the Enter of a marked paste and must not go to `panel` now. Each input of the
/// device comes through here, because any other input ends the pair of text and Enter.
pub(in super::super) fn refusal(
    input: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    terminal: Option<&crate::SyncTerminalHandle>,
    held: &mut HeldPanelInputs,
    now: Instant,
) -> Option<String> {
    let key = (input.target_panel_id.clone(), input.device_id.clone());
    let text = held.messages.marked.take(&key, now);
    let Some(ClientInputPayload::RawBytes(bytes)) = &input.payload else {
        return None;
    };
    if input.direct_terminal_input {
        let started = if is_paste_start(bytes) {
            // The screen of a panel without an agent has no prompt, so nothing is kept for it.
            let (_, screen) = live_agent(panel?, terminal?)?;
            Some((open_question(screen.state), Vec::new()))
        } else {
            text.and_then(|text| match text.progress {
                Progress::Open(tail) => Some((text.question, tail)),
                Progress::Complete => None,
            })
        };
        let (question, tail) = started?;
        let text = MarkedText {
            question,
            progress: progress_after(tail, bytes)?,
            expires_at: now + MESSAGE_ENTER_WINDOW,
        };
        held.messages.marked.keep(key, text, now);
        return None;
    }
    let text = text.filter(|text| matches!(text.progress, Progress::Complete) && bytes == SUBMIT_ENTER_BYTES)?;
    let (kind, screen) = live_agent(panel?, terminal?)?;
    let reason = enter_refusal(kind, &screen, text.question)?;
    // The Enter that this paste waits for came, so a model change does not wait for it.
    held.active_pastes
        .retain(|panel, paste| *panel != key.0 || paste.device_id != key.1);
    Some(reason)
}

/// A paste can have the number of the own-answer row before it.
fn is_paste_start(bytes: &[u8]) -> bool {
    let paste = match bytes {
        [b'1'..=b'9', rest @ ..] => rest,
        _ => bytes,
    };
    paste.starts_with(BRACKETED_PASTE_START)
}

/// How much of the paste with this `tail` came after `bytes`. `None`: other bytes follow the end mark, so the next
/// Enter is not the Enter of this paste.
fn progress_after(mut tail: Vec<u8>, bytes: &[u8]) -> Option<Progress> {
    match classify_paste_chunk_end(&tail, bytes) {
        PasteEndKind::EndsWithEnd => Some(Progress::Complete),
        PasteEndKind::ContainsEndWithTrailing => None,
        PasteEndKind::NotEnded => {
            update_paste_tail(&mut tail, bytes);
            Some(Progress::Open(tail))
        }
    }
}

/// The question that an Enter answers. A question in the queue takes no key.
fn open_question(state: PanelAgentState) -> Option<QuestionCardForm> {
    match state {
        PanelAgentState::QuestionOpen(question) if question != QuestionCardForm::Queued => Some(question),
        _ => None,
    }
}

/// Why the Enter must not go to an agent of `kind` that shows `screen`. `at_text` is the question that was open when
/// the text came. An overlay passes, because a sign-in code goes into one, and so does a screen without a prompt.
fn enter_refusal(kind: AgentKind, screen: &LiveAgentScreen, at_text: Option<QuestionCardForm>) -> Option<String> {
    if let Some(reason) = screen.reply_refusal() {
        return Some(reason.to_owned());
    }
    if let PanelAgentState::PermissionOpen(_) = screen.state {
        return screen.state.send_blocked_error().map(|error| error.to_string());
    }
    let question = open_question(screen.state)?;
    let was_open = at_text.is_some_and(|before| was_open_before(kind, before, question));
    (!was_open).then(|| ComposerError::QuestionRequiresChoice.to_string())
}

/// Whether `now_open` can be the question `before`, after its answer went into the own-answer row.
fn was_open_before(kind: AgentKind, before: QuestionCardForm, now_open: QuestionCardForm) -> bool {
    match now_open {
        // The text field of Agy hides its question, so the reader has no parsed form for it. For the other agents
        // this form can also be a new prompt that the reader does not know.
        QuestionCardForm::Fallback => kind == AgentKind::Agy || before == QuestionCardForm::Fallback,
        _ => before == now_open || before.is_same_question(now_open),
    }
}
