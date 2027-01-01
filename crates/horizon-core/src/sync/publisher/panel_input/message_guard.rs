//! The home check of a composer message from an away device (SYNC-172).
//!
//! A message and its Enter travel as separate raw inputs, and the away device decides from a screen that can
//! be old. The home therefore reads the live terminal before each part. An ordinary message must not reach an
//! open question, permission prompt or overlay, where its Enter chooses the option under the cursor. An own
//! answer must not reach another option, another prompt or the message field. A new message must not reach a
//! field that already holds text, because the agent would read both as one message. Shift+Tab must not reach an
//! open permission prompt, because Claude Code reads it as a yes to the file and to all later edits. Escape and Ctrl+C
//! must not reach an agent that clears its context, because the command would then stand in its field. One character
//! alone can be a key of a prompt, so it always passes, and the Enter behind it gets what a message would get. Terminal-view
//! input passes too, but an Enter without the mark of its text does not reach a prompt that opened (`marked_text.rs`).
//! No text and no Stop reach the detailed transcript view of an agent, which would lose them (`detailed_view.rs`).

use std::collections::HashMap;
use std::time::{Duration, Instant};

use horizon_conversation::composer::{BRACKETED_PASTE_START, SUBMIT_ENTER_BYTES};
use horizon_conversation::reader::input_field::AgentInputField;
use horizon_conversation::{AgentKind, ComposerError, ForwardedKey, QuestionCardForm, QuestionFocus};
use horizon_sync_protocol::{ClientInput, ClientInputPayload, PromptDecision};

use super::{HeldPanelInputs, InputTime, PasteEndKind, classify_paste_chunk_end, update_paste_tail};
use crate::panel::conversation::permission_decision::LiveAgentScreen;
use crate::panel::conversation::{clear_holds_interrupt, is_interrupt_like_terminal_bytes};
use crate::sync::SyncPanelRegistration;
use crate::{ComposerKeyClass, ComposerKeyWrite, PanelAgentState, plan_composer_key_rule};

/// How long an Enter from the same device still belongs to the message before it. A slow link can bring the
/// Enter much later than the text. The next other input of the device ends the pair at once.
const MESSAGE_ENTER_WINDOW: Duration = Duration::from_secs(60);
/// How long the screen can still show the option row after the keys of an own answer arrived.
const ROW_PAINT_TIME: Duration = Duration::from_secs(1);
/// How long the field can still show the last message after its Enter arrived.
const FIELD_CLEAR_TIME: Duration = Duration::from_secs(1);
const MAX_OPEN_MESSAGES: usize = 256;
const CLEARS_CONTEXT: &str = "the agent clears its context, so a stop has no effect now";
/// The key that goes from the own-answer row of a multi-select question to its Submit row.
pub(super) const SUBMIT_ROW_KEY: &[u8] = b"\t";

mod detailed_view;
pub(super) mod marked_text;
mod one_character;

pub(super) use self::detailed_view::NOT_TYPED as TRANSCRIPT_VIEW_NOT_TYPED;

type SenderKey = (String, String);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Stage {
    /// The key that opens the own-answer row arrived. The text comes next.
    OwnAnswerKey,
    InPaste,
    AwaitingEnter,
    /// One letter arrived while the cursor was on an option of a multi-select question. It can be a key of the
    /// prompt, or an own answer of one letter that did not reach its row.
    LetterOnOption,
    /// The Submit-row key arrived after the own answer to a multi-select question. The Enter submits the answers.
    AwaitingSubmit,
    /// One character arrived that can be a key or a message. `ticked` is the multi-select question in which it
    /// changed the tick of an option.
    OneCharacter {
        ticked: Option<QuestionCardForm>,
    },
    /// Another key followed the text of this device. The next Enter is a key again, and the next character joins
    /// the text.
    OwnText,
}

/// The question that an own answer belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OwnAnswer {
    question: QuestionCardForm,
    started_at: Instant,
}

#[derive(Clone, Debug)]
struct OpenMessage {
    stage: Stage,
    answer: Option<OwnAnswer>,
    /// Why the Enter directly after one character must not go out.
    enter_refusal: Option<&'static str>,
    expires_at: Instant,
    /// The last bytes of an open paste. A chunk can end inside the end mark.
    tail: Vec<u8>,
}

impl OpenMessage {
    fn new(stage: Stage, answer: Option<OwnAnswer>, now: Instant) -> Self {
        Self {
            stage,
            answer,
            enter_refusal: None,
            expires_at: now + MESSAGE_ENTER_WINDOW,
            tail: Vec::new(),
        }
    }

    fn is_one_character(&self) -> bool {
        self.enter_refusal.is_some() || matches!(self.stage, Stage::OneCharacter { .. })
    }

    /// Whether the input field holds only text of this device.
    fn is_line(&self) -> bool {
        self.answer.is_none()
            && self.enter_refusal.is_none()
            && matches!(
                self.stage,
                Stage::AwaitingEnter | Stage::OneCharacter { .. } | Stage::OwnText
            )
    }
}

/// The messages that wait for their next part, by panel and device.
#[derive(Default)]
pub(super) struct OpenMessages {
    open: HashMap<SenderKey, OpenMessage>,
    /// When the Enter of the last message went to each panel.
    entered: HashMap<String, Instant>,
    /// When the Enter of the last clear command went to each panel.
    cleared: HashMap<String, Instant>,
    /// The Terminal-view pastes that wait for their Enter.
    marked: marked_text::MarkedTexts,
}

/// One input as a part of a composer message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    /// The first bytes of a paste, after the own-answer key when `key` is set.
    PasteStart {
        key: Option<u8>,
    },
    PasteRest,
    /// Text without paste marks. A device can send a message of one line in this form.
    PlainText,
    /// One character outside an open own answer: a key of a prompt, or a message of one character.
    OneCharacter(char),
    /// The key to the Submit row, after the own answer to a multi-select question.
    SubmitRowKey,
    Enter,
}

impl OpenMessages {
    /// Take the message that `key` left open, and read `bytes` as its next part or as a new message.
    fn read(&mut self, key: &SenderKey, bytes: &[u8], now: Instant) -> Option<(Part, Option<OpenMessage>)> {
        let open = self.open.remove(key).filter(|open| now < open.expires_at);
        let in_multi_select = open
            .as_ref()
            .and_then(|open| open.answer)
            .is_some_and(|answer| matches!(answer.question, QuestionCardForm::MultiSelect { .. }));
        let is_enter = bytes == SUBMIT_ENTER_BYTES;
        let part = match open.as_ref().map(|open| open.stage) {
            Some(Stage::InPaste) => Some(Part::PasteRest),
            Some(Stage::AwaitingEnter | Stage::AwaitingSubmit) if is_enter => Some(Part::Enter),
            Some(_) if is_enter && open.as_ref().is_some_and(OpenMessage::is_one_character) => Some(Part::Enter),
            Some(Stage::AwaitingEnter | Stage::LetterOnOption) if in_multi_select && bytes == SUBMIT_ROW_KEY => {
                Some(Part::SubmitRowKey)
            }
            Some(Stage::LetterOnOption | Stage::AwaitingSubmit) => new_message(bytes, false),
            _ => new_message(bytes, open.as_ref().is_some_and(|open| open.answer.is_some())),
        };
        if part.is_none() && open.as_ref().is_some_and(OpenMessage::is_line) {
            if is_enter {
                // This Enter is a key, but it sends the text too. The field can still show the text for a moment.
                self.note_enter(&key.0, now);
            } else {
                // Another key ends the pair of text and Enter. The text stays in the field.
                self.keep(key.clone(), OpenMessage::new(Stage::OwnText, None, now), now);
            }
        }
        part.map(|part| (part, open))
    }

    fn keep(&mut self, key: SenderKey, message: OpenMessage, now: Instant) {
        self.open.retain(|_, open| now < open.expires_at);
        if self.open.len() < MAX_OPEN_MESSAGES {
            self.open.insert(key, message);
        }
    }

    pub(super) fn note_enter(&mut self, panel_id: &str, now: Instant) {
        self.entered.retain(|_, at| now < *at + FIELD_CLEAR_TIME);
        if self.entered.len() < MAX_OPEN_MESSAGES {
            self.entered.insert(panel_id.to_owned(), now);
        }
    }

    pub(super) fn note_clear(&mut self, panel_id: &str, now: Instant) {
        self.cleared.retain(|_, at| clear_holds_interrupt(None, Some(*at), now));
        if self.cleared.len() < MAX_OPEN_MESSAGES {
            self.cleared.insert(panel_id.to_owned(), now);
        }
    }

    /// Check the next Enter of this device: a message whose Enter did not go out stands in the input field.
    pub(super) fn expect_enter(&mut self, key: SenderKey, now: Instant) {
        self.keep(key, OpenMessage::new(Stage::AwaitingEnter, None, now), now);
    }

    /// Read the next input of this device as the own answer to `question`, because its key opened the row.
    pub(super) fn expect_own_answer(&mut self, key: SenderKey, question: QuestionCardForm, now: Instant) {
        let answer = Some(OwnAnswer {
            question,
            started_at: now,
        });
        self.keep(key, OpenMessage::new(Stage::OwnAnswerKey, answer, now), now);
    }

    /// Forget the message of `device_id` in `panel_id`, because its Enter or another answer went out.
    pub(super) fn close(&mut self, panel_id: &str, device_id: &str) {
        self.open.remove(&(panel_id.to_owned(), device_id.to_owned()));
    }

    pub(super) fn field_can_be_old(&self, panel_id: &str, now: Instant) -> bool {
        self.entered
            .get(panel_id)
            .is_some_and(|at| now < *at + FIELD_CLEAR_TIME)
    }
}

fn new_message(bytes: &[u8], in_answer: bool) -> Option<Part> {
    let (key, text) = match bytes {
        [digit @ b'1'..=b'9', rest @ ..] if rest.starts_with(BRACKETED_PASTE_START) => (Some(*digit), rest),
        _ => (None, bytes),
    };
    if text.starts_with(BRACKETED_PASTE_START) {
        return Some(Part::PasteStart { key });
    }
    let text = std::str::from_utf8(text).ok()?;
    if text.is_empty() || text.chars().any(char::is_control) {
        return None;
    }
    let mut characters = text.chars();
    match (characters.next(), characters.next()) {
        // One character alone can be a key of a prompt. An own answer can have one character. A message is never
        // one space.
        (Some(character), None) if !in_answer => (!character.is_whitespace()).then_some(Part::OneCharacter(character)),
        _ => Some(Part::PlainText),
    }
}

/// Return the reason when the home must not write `input` to `panel` now.
pub(super) fn refusal(
    input: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    terminal: Option<&crate::SyncTerminalHandle>,
    held: &mut HeldPanelInputs,
    now: Instant,
) -> Option<String> {
    let key = (input.target_panel_id.clone(), input.device_id.clone());
    let time = InputTime {
        arrived: now,
        sent_at_ms: input.created_at_ms,
    };
    let (part, open, bytes) = match &input.payload {
        Some(ClientInputPayload::RawBytes(_)) if input.direct_terminal_input => {
            held.messages.open.remove(&key);
            return None;
        }
        Some(ClientInputPayload::RawBytes(bytes)) => {
            if let Some(detail) = held.check_refused_paste_continuation(&key.0, &key.1, bytes, time) {
                held.messages.open.remove(&key);
                return Some(detail);
            }
            let read = held.messages.read(&key, bytes, now);
            let (part, open) = match read {
                Some(read) => read,
                None if held.is_composer_paste_input(&key.0, &key.1, bytes, now) => (Part::PasteRest, None),
                None if bytes == ForwardedKey::ShiftTab.terminal_bytes() => {
                    let (_, state, _) = live_screen(panel?, terminal?)?;
                    return shift_tab_refusal(state).map(|error| error.to_string());
                }
                None if is_interrupt_like_terminal_bytes(bytes) => {
                    let panel = panel?;
                    let (_, screen) = live_agent(panel, terminal?)?;
                    let cleared_at = held.messages.cleared.get(&key.0).copied();
                    return interrupt_refusal(&screen, cleared_at, now)
                        .or_else(|| detailed_view::interrupt_refusal(&screen, panel))
                        .map(str::to_owned);
                }
                None => return None,
            };
            (part, open, bytes.as_slice())
        }
        _ => return None,
    };
    let (kind, screen) = live_agent(panel?, terminal?)?;
    let shows_view = screen.shows_transcript_view;
    let LiveAgentScreen { state, field, .. } = screen;
    let starts_message = match part {
        Part::PasteStart { .. } => true,
        // A device can send one line in more than one input. Its own text is then in the field.
        Part::PlainText => open
            .as_ref()
            .is_none_or(|open| matches!(open.stage, Stage::OneCharacter { .. } | Stage::OwnText)),
        Part::OneCharacter(_) => open.as_ref().is_none_or(|open| !open.is_line()),
        Part::PasteRest | Part::SubmitRowKey | Part::Enter => false,
    };
    let field = if starts_message && !held.messages.field_can_be_old(&key.0, now) {
        field
    } else {
        AgentInputField::Unavailable
    };
    if let Part::OneCharacter(character) = part {
        let mut message = one_character::message(character, (kind, state), &field, now);
        if shows_view {
            message.enter_refusal = message.enter_refusal.or(Some(detailed_view::TOOK_CHARACTER));
        }
        held.messages.keep(key, message, now);
        return None;
    }
    let in_view = shows_view
        .then(|| detailed_view::refusal(part, starts_message))
        .flatten();
    let checked = check(part, open.as_ref(), (kind, state), &field, now);
    match checked.and_then(|answer| in_view.map_or(Ok(answer), |reason| Err(reason.to_owned()))) {
        Ok(answer) => {
            if part == Part::Enter {
                held.messages.note_enter(&key.0, now);
            }
            let tail = open.map_or_else(Vec::new, |open| open.tail);
            if let Some((stage, tail)) = next_stage(part, bytes, tail) {
                let message = OpenMessage {
                    tail,
                    ..OpenMessage::new(stage, answer, now)
                };
                held.messages.keep(key, message, now);
            }
            None
        }
        Err(detail) => {
            match part {
                // The Enter after a refused text or Submit-row key would submit or tick what the cursor is on.
                Part::PlainText | Part::SubmitRowKey => held.refuse_enter_of_plain_text(key, detail.clone(), time),
                Part::PasteStart { .. } | Part::PasteRest => {
                    held.record_refused_paste(&key.0, &key.1, bytes, detail.clone(), time);
                }
                // This Enter ends its message. The next input of the device is not a part of it.
                Part::Enter => held
                    .active_pastes
                    .retain(|panel, paste| *panel != key.0 || paste.device_id != key.1),
                Part::OneCharacter(_) => {}
            }
            Some(detail)
        }
    }
}

/// Whether `part`, the next part of `open`, may go to an agent of `kind` in `state`, or the reason when it must not.
/// Returns the own answer that it belongs to.
fn check(
    part: Part,
    open: Option<&OpenMessage>,
    (kind, state): (AgentKind, PanelAgentState),
    field: &AgentInputField,
    now: Instant,
) -> Result<Option<OwnAnswer>, String> {
    if part == Part::Enter
        && let Some(open) = open.filter(|open| open.is_one_character())
    {
        let passes = one_character::enter(open, (kind, state), now);
        return passes.map(|()| None).map_err(str::to_owned);
    }
    let checked = match (part, open.map(|open| open.stage), open.and_then(|open| open.answer)) {
        (Part::SubmitRowKey, Some(Stage::LetterOnOption), _) => Err(ComposerError::QuestionRequiresChoice),
        (Part::SubmitRowKey, _, Some(answer)) => submit_row_key(state, answer, now),
        (Part::Enter, Some(Stage::AwaitingSubmit), Some(answer)) => submit_enter(state, answer, now),
        (.., answer) => verdict(part, (kind, state), field, answer, now),
    };
    checked.map_err(|error| error.to_string())
}

/// What the message waits for after `part` went to the terminal, with the last bytes of an open paste.
fn next_stage(part: Part, bytes: &[u8], mut tail: Vec<u8>) -> Option<(Stage, Vec<u8>)> {
    match part {
        Part::PlainText => Some((Stage::AwaitingEnter, Vec::new())),
        Part::SubmitRowKey => Some((Stage::AwaitingSubmit, Vec::new())),
        Part::PasteStart { .. } | Part::PasteRest => match classify_paste_chunk_end(&tail, bytes) {
            PasteEndKind::EndsWithEnd => Some((Stage::AwaitingEnter, Vec::new())),
            PasteEndKind::ContainsEndWithTrailing => None,
            PasteEndKind::NotEnded => {
                update_paste_tail(&mut tail, bytes);
                Some((Stage::InPaste, tail))
            }
        },
        Part::Enter | Part::OneCharacter(_) => None,
    }
}

/// Return the reason when a new ordinary message must not go to an agent of `kind` in `state` with this input field.
pub(super) fn message_refusal(
    (kind, state): (AgentKind, PanelAgentState),
    field: &AgentInputField,
    now: Instant,
) -> Option<String> {
    let start = Part::PasteStart { key: None };
    let refused = verdict(start, (kind, state), field, None, now).err()?;
    Some(refused.to_string())
}

/// How the reply to a hook prompt goes to an agent.
pub(super) enum Reply {
    /// The key of the option that the reply names. No Enter follows it.
    OptionKey(u8),
    /// The text of the reply and an Enter.
    Text(ReplyText),
}

/// The text of a reply that waits for its Enter in a panel with an agent.
#[derive(Clone, Copy, Debug)]
pub(super) struct ReplyText {
    /// The question whose own-answer row took the text. Without it, the agent reads the text as a message.
    answer: Option<OwnAnswer>,
}

impl ReplyText {
    /// Whether the Enter still submits this text on the live screen, by the rule for the Enter of a message.
    pub(super) fn takes_enter(
        self,
        panel: &SyncPanelRegistration,
        terminal: &crate::SyncTerminalHandle,
        now: Instant,
    ) -> bool {
        live_screen(panel, terminal).is_some_and(|(kind, state, _)| {
            let field = &AgentInputField::Unavailable;
            verdict(Part::Enter, (kind, state), field, self.answer, now).is_ok()
        })
    }
}

/// How the text reply `input` goes to the agent, or the reason when it must not go out now. `None`: the input is
/// no text reply, or the panel has no agent.
pub(super) fn reply(
    input: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    terminal: Option<&crate::SyncTerminalHandle>,
    held: &HeldPanelInputs,
    now: Instant,
) -> Option<Result<Reply, String>> {
    let Some(ClientInputPayload::PromptAction(action)) = &input.payload else {
        return None;
    };
    if action.decision != PromptDecision::ReplyText as i32 {
        return None;
    }
    let (kind, screen) = live_agent(panel?, terminal?)?;
    if let Some(refusal) = screen.prompt_reply_refusal() {
        return Some(Err(refusal.to_owned()));
    }
    let LiveAgentScreen { state, field, .. } = screen;
    if let PanelAgentState::QuestionOpen(question) = state
        && question != QuestionCardForm::Queued
    {
        // There a number is text too.
        if row_takes_text(kind, question) {
            let answer = Some(OwnAnswer {
                question,
                started_at: now,
            });
            return Some(Ok(Reply::Text(ReplyText { answer })));
        }
        let key = option_key(&action.reply_text, question).map(Reply::OptionKey);
        return Some(key.ok_or_else(|| ComposerError::QuestionRequiresChoice.to_string()));
    }
    let field = if held.messages.field_can_be_old(&input.target_panel_id, now) {
        AgentInputField::Unavailable
    } else {
        field
    };
    let refusal = message_refusal((kind, state), &field, now);
    Some(refusal.map_or(Ok(Reply::Text(ReplyText { answer: None })), Err))
}

/// Whether `part` may go to an agent of `kind` in `state`. Returns the own answer that it belongs to.
fn verdict(
    part: Part,
    (kind, state): (AgentKind, PanelAgentState),
    field: &AgentInputField,
    answer: Option<OwnAnswer>,
    now: Instant,
) -> Result<Option<OwnAnswer>, ComposerError> {
    let submit = crate::RemoteTerminalInputKind::ComposerSubmit;
    crate::validate_remote_raw_bytes_with_input_field(state, submit, field, false)?;
    let question = match state {
        PanelAgentState::QuestionOpen(question) if question != QuestionCardForm::Queued => question,
        // The question of this own answer closed. The text would become a message to the agent.
        _ if answer.is_some() || matches!(part, Part::PasteStart { key: Some(_) }) => {
            return Err(ComposerError::SubmitStateChanged);
        }
        _ => return Ok(None),
    };
    let new_answer = Some(OwnAnswer {
        question,
        started_at: now,
    });
    match part {
        Part::PasteStart { key: Some(key) } if question.free_text_digit() == Some(key) => Ok(new_answer),
        Part::PasteStart { key: None } | Part::PlainText if answer.is_some() => Ok(answer),
        Part::PasteStart { key: None } | Part::PlainText if row_takes_text(kind, question) => Ok(new_answer),
        // The rest of a paste chooses nothing. Without its end mark the agent would read later keys as text.
        Part::PasteRest => Ok(answer),
        Part::Enter => match answer {
            Some(answer) if is_on_answer_row(answer, question, now) => Ok(None),
            Some(_) => Err(ComposerError::SubmitStateChanged),
            None => Err(ComposerError::QuestionRequiresChoice),
        },
        _ => Err(ComposerError::QuestionRequiresChoice),
    }
}

/// Whether the cursor is on an own-answer row that takes text. The row of Agy is only a button. Its number opens
/// the text field, and before that text is keys of the form.
pub(super) fn row_takes_text(kind: AgentKind, question: QuestionCardForm) -> bool {
    question.focus() == QuestionFocus::OwnAnswer && kind != AgentKind::Agy
}

/// Why Shift+Tab from the conversation must not reach an agent in `state`. In a file prompt of Claude Code the
/// key writes the file and accepts all later edits. The key table of the composer is the only list of states.
fn shift_tab_refusal(state: PanelAgentState) -> Option<ComposerError> {
    match plan_composer_key_rule(ComposerKeyClass::ShiftTab, state).terminal_write {
        ComposerKeyWrite::Write => None,
        ComposerKeyWrite::Refuse | ComposerKeyWrite::NoWrite => {
            Some(state.send_blocked_error().unwrap_or(ComposerError::SubmitStateChanged))
        }
    }
}

/// Why Escape or Ctrl+C must not reach an agent that clears its context. In a prompt or an overlay the key is an answer.
fn interrupt_refusal(screen: &LiveAgentScreen, cleared_at: Option<Instant>, now: Instant) -> Option<&'static str> {
    let is_answer = matches!(
        screen.state,
        PanelAgentState::PermissionOpen(_) | PanelAgentState::QuestionOpen(_) | PanelAgentState::OverlayOpen
    );
    (!is_answer && clear_holds_interrupt(screen.document.as_ref(), cleared_at, now)).then_some(CLEARS_CONTEXT)
}

/// Whether the key to the Submit row still goes to the multi-select question of `answer`.
fn submit_row_key(state: PanelAgentState, answer: OwnAnswer, now: Instant) -> Result<Option<OwnAnswer>, ComposerError> {
    match state {
        PanelAgentState::QuestionOpen(question) if answer.question.is_same_multi_select(question) => {
            Ok(Some(OwnAnswer {
                question,
                started_at: now,
            }))
        }
        _ => Err(ComposerError::SubmitStateChanged),
    }
}

/// Whether the Enter after the Submit-row key submits the multi-select question of `answer`. Directly after the key
/// the screen can still show the cursor on the own-answer row.
fn submit_enter(state: PanelAgentState, answer: OwnAnswer, now: Instant) -> Result<Option<OwnAnswer>, ComposerError> {
    let PanelAgentState::QuestionOpen(question) = state else {
        return Err(ComposerError::SubmitStateChanged);
    };
    let on_submit_row = match question.focus() {
        QuestionFocus::Submit => true,
        QuestionFocus::OwnAnswer => now.duration_since(answer.started_at) < ROW_PAINT_TIME,
        QuestionFocus::Choice => false,
    };
    if on_submit_row && answer.question.is_same_multi_select(question) {
        Ok(None)
    } else {
        Err(ComposerError::SubmitStateChanged)
    }
}

/// Whether the Enter of `answer` submits that answer. The program reads the keys in order, so directly after
/// them the cursor is on the own-answer row, also when the screen does not show it yet.
fn is_on_answer_row(answer: OwnAnswer, now_open: QuestionCardForm, now: Instant) -> bool {
    match now_open.focus() {
        QuestionFocus::OwnAnswer => true,
        // The text field of Agy hides its question, so the reader has no parsed form for it.
        _ if now_open == QuestionCardForm::Fallback => true,
        _ => now.duration_since(answer.started_at) < ROW_PAINT_TIME && answer.question.is_same_question(now_open),
    }
}

/// The key of the option that the reply names, in a form that has only this question. Claude Code, Codex and Agy
/// take this key without an Enter. An Enter after it would go to the next question or prompt.
fn option_key(reply: &str, form: QuestionCardForm) -> Option<u8> {
    let QuestionCardForm::SingleSelect {
        option_count,
        tab_count: 0 | 1,
        ..
    } = form
    else {
        return None;
    };
    let [digit] = reply.trim_ascii().as_bytes() else {
        return None;
    };
    (0..option_count)
        .any(|option| form.option_digit(option) == Some(*digit))
        .then_some(*digit)
}

/// The kind and the state of the agent and the text of its input field, from one copy of the live screen.
pub(super) fn live_screen(
    panel: &SyncPanelRegistration,
    terminal: &crate::SyncTerminalHandle,
) -> Option<(AgentKind, PanelAgentState, AgentInputField)> {
    let (kind, screen) = live_agent(panel, terminal)?;
    Some((kind, screen.state, screen.field))
}

pub(super) fn live_agent(
    panel: &SyncPanelRegistration,
    terminal: &crate::SyncTerminalHandle,
) -> Option<(AgentKind, LiveAgentScreen)> {
    let kind = crate::sync::conversation::agent_kind_from_sync_panel(panel.summary.kind)?;
    Some((kind, LiveAgentScreen::read(kind, terminal)))
}

/// The state of the agent for a message or a Stop. The home can know that an agent works while its screen looks idle,
/// and only the reports of a full-screen agent say what it does (`SYNC-252`).
pub(super) fn state_for_message(
    panel: &SyncPanelRegistration,
    terminal: &crate::SyncTerminalHandle,
    screen: &LiveAgentScreen,
) -> PanelAgentState {
    let works = panel.summary.attention == horizon_sync_protocol::Attention::Working as i32;
    let state = screen.state.with_reported_turn(terminal.reported_turn());
    if works && state == PanelAgentState::WaitingForInput {
        PanelAgentState::Working
    } else {
        state
    }
}

pub(super) fn live_agent_state(
    panel: &SyncPanelRegistration,
    terminal: &crate::SyncTerminalHandle,
) -> Option<(AgentKind, PanelAgentState)> {
    let (kind, screen) = live_agent(panel, terminal)?;
    Some((kind, state_for_message(panel, terminal, &screen)))
}

#[cfg(test)]
mod tests;
