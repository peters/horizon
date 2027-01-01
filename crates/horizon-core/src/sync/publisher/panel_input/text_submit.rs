//! A message and its Enter in one input (SYNC-183).
//!
//! A device that sends a text and its Enter as two inputs can lose the link between them. The text then stands in the
//! input field of the agent and nothing submits it. With one input that carries both, the home types the text, waits
//! until the field shows it, and writes the Enter itself.
//!
//! A wrong Enter can approve an action of the agent. So the Enter goes out only when the home knows all of this
//! directly before the write:
//!
//! - the input field shows exactly the text that this input typed, or the one [`placeholder`] that stands for it;
//! - no prompt, question or overlay opened since;
//! - the same program still runs in the same terminal;
//! - nobody else wrote to the terminal since.
//!
//! When one of these is not known, no Enter goes out and the result says that the text stands in the field. The home
//! leaves that text there, because the person reads it again and can send it.
//!
//! Some messages cannot give this proof, for example a long line that the agent folds into a placeholder without a count.
//! For these the home types nothing and answers [`InputOutcome::SubmitUnavailable`], and the device sends two inputs.
//! The one command with a proof is the one that clears the context of the agent (CONV-335). Its Enter goes out only while
//! the agent waits, because a busy agent can keep the command for later. In a field, this command would join the next
//! message, so the home removes it when it writes no Enter ([`TakeBack`]).
//! Some panels never give it. Each question costs the device the wait for an answer, so
//! [`InputOutcome::SubmitUnsupported`] tells it not to ask again for this panel.

use std::time::{Duration, Instant};

use horizon_conversation::composer::{
    BRACKETED_PASTE_END, BRACKETED_PASTE_START, PROMPT_SUBMIT_ENTER_DELAY, SUBMIT_ENTER_BYTES,
};
use horizon_conversation::reader::input_field::AgentInputField;
use horizon_conversation::{AgentKind, QuestionCardForm, clear_command_for_agent};
use horizon_sync_protocol::{ClientInput, ClientInputPayload, InputOutcome, effective_client_input_ttl_ms};

use super::delayed_enter::{DelayedEnter, LIST_FULL_DETAIL, Look};
use super::{HeldPanelInputs, PanelInputEvaluation, message_guard, placeholder, plain_question};
use crate::panel::conversation::take_back::{TakeBack, TakeBackLook};
use crate::sync::SyncPanelRegistration;
use crate::sync::conversation::agent_kind_from_sync_panel;
use crate::{PanelAgentState, SYNC_PROMPT_LABEL_INPUT, SyncTerminalHandle, field_text_matches_sent};

/// Time between two looks at a field that does not show the text yet.
pub(super) const LOOK_INTERVAL: Duration = Duration::from_millis(50);
/// An agent shows an input within this time. Until then its field can look empty with a text of somebody in it.
pub(super) const DRAW_TIME: Duration = Duration::from_secs(1);
/// An agent reads a picture before it shows it, so this takes longer.
const PICTURE_LOAD_TIME: Duration = Duration::from_secs(10);
/// A field that does not show a paste after this time shows something else.
const FIELD_SHOW_TIME: Duration = Duration::from_secs(5);
/// Time for the result on its way. An Enter at the very end of the life of an input would submit a message that its
/// sender already reads as expired.
const EXPIRY_MARGIN: Duration = Duration::from_secs(2);
/// With less time than this, the text would go out and the Enter would come too late.
const SHORTEST_WAIT: Duration = Duration::from_millis(500);

const NOT_ONE_PASTE: &str = "a message with its Enter must be one complete paste";
pub(super) const OTHER_TEXT: &str = "another text is on its way to this input field; send again in a moment";
const SAME_MOMENT: &str = "somebody typed in this terminal at the same moment; send again";
const LAST_MESSAGE_SHOWN: &str = "the input field still shows the last message; send again in a moment";

const NO_FIELD: &str = "the home cannot read a message in the input field of this program; nothing was typed";
const NO_PROOF_SCREEN: &str = "the home cannot read the input field of this program now; nothing was typed";
const NO_PROOF_TEXT: &str = "the home cannot compare this text with the input field; nothing was typed";
const PROMPT_ACTIVE: &str = "a prompt waits for an answer; nothing was typed";
const AGENT_ASKS: &str = "the agent waits for an answer; answer it first";

const ALREADY_TYPED: &str = "this text already stands in the input field without its Enter";
const AGENT_ENDED: &str = "the agent ended before the Enter";
const SOMEBODY_TYPED: &str = "somebody typed in this terminal before the Enter; the text stands in the input field";
const PROMPT_OPENED: &str = "a prompt opened before the Enter; the text stands in the input field";
const NOT_SHOWN: &str = "the input field did not show exactly this text in time; it stands there without its Enter";
const COMMAND_REMOVED: &str = "the input field did not show only the command in time, so the home removed it";
const COMMAND_LEFT: &str = "the input field did not show only the command in time; the command can still stand there";

/// A message whose text went out, with everything that must still be true for its Enter.
pub(super) struct TypedMessage {
    terminal: SyncTerminalHandle,
    kind: AgentKind,
    text: String,
    /// Nothing stood in the field directly before this text, so a placeholder there can only be this text.
    was_empty: bool,
    /// The number of inputs of the terminal with this text as the last one.
    typed: u64,
    /// The notice of an agent that waits for a message. Any other prompt opened after the text.
    prompt_id: Option<String>,
    /// The text is the command that clears the context, so its Enter waits for an idle agent.
    clears_context: bool,
    /// The command gets no Enter and goes out of the field again.
    take_back: Option<TakeBack>,
    /// The questions of Codex waited beside its input field when the text went out.
    questions_waited: bool,
    not_before: Instant,
    until: Instant,
    /// The output of the terminal at the last look that found another text. Without new output the field is the same.
    seen: Option<u64>,
}

/// Why no text went out.
struct Untyped {
    outcome: InputOutcome,
    detail: Option<String>,
}

impl Untyped {
    fn refused(detail: impl Into<String>) -> Self {
        Self {
            outcome: InputOutcome::Refused,
            detail: Some(detail.into()),
        }
    }

    /// Not this message, or not now.
    fn unavailable(detail: &str) -> Self {
        Self {
            outcome: InputOutcome::SubmitUnavailable,
            detail: Some(detail.to_owned()),
        }
    }

    /// No message of this panel, in no state.
    fn unsupported() -> Self {
        Self {
            outcome: InputOutcome::SubmitUnsupported,
            detail: Some(NO_FIELD.to_owned()),
        }
    }

    const fn bare(outcome: InputOutcome) -> Self {
        Self { outcome, detail: None }
    }
}

/// Whether `start` types an ordinary submitted message or a reply to a plain-text question.
#[derive(Clone, Copy)]
pub(super) enum SubmitPurpose<'a> {
    Message,
    QuestionReply { question_id: &'a str, text: &'a str },
}

/// Type the text of `input` and let its Enter wait, or say why nothing was typed.
pub(super) fn type_message(
    input: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
    held: &mut HeldPanelInputs,
    now: Instant,
) -> PanelInputEvaluation {
    type_submitted(input, SubmitPurpose::Message, panel, now_ms, held, now)
}

/// Type the text of a submitted message or a plain-text question reply and let its Enter wait.
pub(super) fn type_submitted(
    input: &ClientInput,
    purpose: SubmitPurpose<'_>,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
    held: &mut HeldPanelInputs,
    now: Instant,
) -> PanelInputEvaluation {
    if matches!(purpose, SubmitPurpose::Message)
        && let Some(queued_eval) = try_enqueue_working_message(input, panel, now_ms, held, now)
    {
        return queued_eval;
    }
    let started = start(input, purpose, panel, now_ms, held, now, None);
    evaluation(input, started, now)
}

fn try_enqueue_working_message(
    input: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
    held: &mut HeldPanelInputs,
    now: Instant,
) -> Option<PanelInputEvaluation> {
    let (_, text) = pasted_text(input)?;
    let panel = panel?;
    let terminal = panel.terminal.as_ref()?;
    let (kind, screen) = message_guard::live_agent(panel, terminal)?;
    let effective_state = message_guard::state_for_message(panel, terminal, &screen);
    let asks = screen.state == PanelAgentState::AlternateScreen && effective_state == PanelAgentState::OverlayOpen;
    if asks && !input.direct_terminal_input {
        return Some(evaluation(input, Err(Untyped::refused(AGENT_ASKS)), now));
    }
    let should_queue = effective_state == PanelAgentState::Working
        || (terminal.message_queue().has_waiting() && effective_state == PanelAgentState::WaitingForInput);
    if !should_queue {
        return None;
    }
    if time_left(input, now_ms).is_zero() {
        return Some(evaluation(input, Err(Untyped::bare(InputOutcome::Expired)), now));
    }
    held.purge_expired_pastes(now);
    if held.active_pastes.contains_key(&input.target_panel_id) {
        return Some(evaluation(input, Err(Untyped::refused(OTHER_TEXT)), now));
    }
    if screen.shows_transcript_view {
        return Some(evaluation(
            input,
            Err(Untyped::refused(message_guard::TRANSCRIPT_VIEW_NOT_TYPED)),
            now,
        ));
    }
    if panel
        .current_prompt()
        .is_some_and(|prompt| prompt.label != SYNC_PROMPT_LABEL_INPUT)
    {
        return Some(evaluation(input, Err(Untyped::unavailable(PROMPT_ACTIVE)), now));
    }
    let guarded_field = if held.messages.field_can_be_old(&input.target_panel_id, now) {
        &AgentInputField::Unavailable
    } else {
        &screen.field
    };
    if let Some(refusal) = message_guard::message_refusal((kind, screen.state), guarded_field, now) {
        return Some(evaluation(input, Err(Untyped::refused(refusal)), now));
    }
    match terminal.message_queue().enqueue(text.to_owned(), Vec::new(), None) {
        Ok(_) => Some(PanelInputEvaluation {
            outcome: InputOutcome::Delivered,
            detail: None,
            delayed_submit: None,
        }),
        Err(err) => Some(evaluation(input, Err(Untyped::refused(err.detail())), now)),
    }
}

fn evaluation(input: &ClientInput, started: Result<TypedMessage, Untyped>, now: Instant) -> PanelInputEvaluation {
    match started {
        Ok(message) => PanelInputEvaluation {
            outcome: InputOutcome::Delivered,
            detail: None,
            delayed_submit: Some(DelayedEnter::for_message(input, message, now)),
        },
        Err(Untyped { outcome, detail }) => PanelInputEvaluation {
            outcome,
            detail,
            delayed_submit: None,
        },
    }
}

#[cfg(test)]
pub(super) fn type_submitted_at_count(
    input: &ClientInput,
    purpose: SubmitPurpose<'_>,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
    held: &mut HeldPanelInputs,
    now: Instant,
    count_override: u64,
) -> PanelInputEvaluation {
    let started = start(input, purpose, panel, now_ms, held, now, Some(count_override));
    evaluation(input, started, now)
}

enum ResolvedPaste<'a> {
    Borrowed(&'a [u8], &'a str),
    Owned(Vec<u8>, String),
}

impl ResolvedPaste<'_> {
    fn as_parts(&self) -> (&[u8], &str) {
        match self {
            Self::Borrowed(bytes, text) => (bytes, text),
            Self::Owned(bytes, text) => (bytes.as_slice(), text.as_str()),
        }
    }
}

fn resolve_paste<'a>(
    input: &'a ClientInput,
    purpose: SubmitPurpose<'a>,
    panel: Option<&'a SyncPanelRegistration>,
) -> Result<
    (
        &'a SyncPanelRegistration,
        &'a SyncTerminalHandle,
        UnfoldedPaste,
        ResolvedPaste<'a>,
    ),
    Untyped,
> {
    let raw_paste = match purpose {
        SubmitPurpose::Message => Some(pasted_text(input).ok_or_else(|| Untyped::refused(NOT_ONE_PASTE))?),
        SubmitPurpose::QuestionReply { text, .. } if text.trim().is_empty() || text.contains('\x1b') => {
            return Err(Untyped::refused(NOT_ONE_PASTE));
        }
        SubmitPurpose::QuestionReply { .. } => None,
    };
    let (panel, terminal) = panel
        .and_then(|panel| Some((panel, panel.terminal.as_ref()?)))
        .ok_or_else(|| Untyped::bare(InputOutcome::TargetMissing))?;
    let unfolded = agent_kind_from_sync_panel(panel.summary.kind)
        .and_then(unfolded_paste)
        .ok_or_else(Untyped::unsupported)?;
    let paste = match (raw_paste, purpose) {
        (Some((bytes, text)), _) => ResolvedPaste::Borrowed(bytes, text),
        (None, SubmitPurpose::QuestionReply { text, .. }) => {
            let (bytes, text) = plain_question::build_reply_paste(text, unfolded.characters, unfolded.line_breaks)
                .ok_or_else(|| Untyped::refused(NOT_ONE_PASTE))?;
            ResolvedPaste::Owned(bytes, text)
        }
        (None, SubmitPurpose::Message) => return Err(Untyped::refused(NOT_ONE_PASTE)),
    };
    Ok((panel, terminal, unfolded, paste))
}

fn start(
    input: &ClientInput,
    purpose: SubmitPurpose<'_>,
    panel: Option<&SyncPanelRegistration>,
    now_ms: u64,
    held: &mut HeldPanelInputs,
    now: Instant,
    count_override: Option<u64>,
) -> Result<TypedMessage, Untyped> {
    let (panel, terminal, unfolded, paste) = resolve_paste(input, purpose, panel)?;
    let (bytes, text) = paste.as_parts();
    let life = time_left(input, now_ms)
        .checked_sub(EXPIRY_MARGIN)
        .filter(|life| *life >= SHORTEST_WAIT)
        .ok_or_else(|| Untyped::bare(InputOutcome::Expired))?;
    if held.enters_full() {
        return Err(Untyped::refused(LIST_FULL_DETAIL));
    }
    held.purge_expired_pastes(now);
    if held.active_pastes.contains_key(&input.target_panel_id) {
        return Err(Untyped::refused(OTHER_TEXT));
    }

    // The count comes before the screen, so an input that the screen does not show yet stops the text.
    let count = count_override.unwrap_or_else(|| terminal.input_count());
    let (kind, screen) = message_guard::live_agent(panel, terminal).ok_or_else(Untyped::unsupported)?;
    let prompt = panel.current_prompt();
    if let SubmitPurpose::QuestionReply { question_id, .. } = purpose
        && !plain_question::screen_matches_question(&screen, prompt, question_id)
    {
        return Err(Untyped {
            outcome: InputOutcome::PromptStale,
            detail: Some(plain_question::QUESTION_STALE.to_owned()),
        });
    }
    let state = screen.state;
    let field = screen.field;
    let guarded_field = if held.messages.field_can_be_old(&input.target_panel_id, now) {
        &AgentInputField::Unavailable
    } else {
        &field
    };
    let refusal = message_guard::message_refusal((kind, state), guarded_field, now).map(Untyped::refused);
    if !takes_message(kind, state) {
        return Err(refusal.unwrap_or_else(|| Untyped::unavailable(NO_PROOF_SCREEN)));
    }
    if prompt.is_some_and(|prompt| prompt.label != SYNC_PROMPT_LABEL_INPUT) {
        return Err(Untyped::unavailable(PROMPT_ACTIVE));
    }
    if field == AgentInputField::Unavailable {
        return Err(Untyped::unavailable(NO_PROOF_SCREEN));
    }
    let is_reply = matches!(purpose, SubmitPurpose::QuestionReply { .. });
    let key = (input.target_panel_id.clone(), input.device_id.clone());
    // The command that clears the context goes only into an empty field, so the checks below refuse it.
    if shows(&field, text) && (is_reply || clear_command_for_agent(kind) != Some(text)) {
        if held.messages.field_can_be_old(&key.0, now) {
            return Err(Untyped::refused(LAST_MESSAGE_SHOWN));
        }
        // The person can send the Enter alone after this result. The guard then knows what it belongs to.
        held.messages.expect_enter(key, now);
        return Err(Untyped {
            outcome: InputOutcome::NotSubmitted,
            detail: Some(ALREADY_TYPED.to_owned()),
        });
    }
    let shown = expected_form(kind, text, unfolded, terminal.screen_size(), is_reply)
        .filter(|_| !text.contains('\n') || terminal.takes_bracketed_paste())
        .ok_or_else(|| Untyped::unavailable(NO_PROOF_TEXT))?;
    if let Some(refusal) = refusal {
        return Err(refusal);
    }
    let was_empty = *guarded_field == AgentInputField::Empty && is_drawn(terminal, now, shown.draw_time());
    if (shown != Shown::Text && !was_empty) || (shown == Shown::ClearCommand && !is_idle(state)) {
        return Err(Untyped::unavailable(NO_PROOF_TEXT));
    }
    let one_by_one = placeholder::one_paste_each(kind, text);
    let Some(typed) = terminal.write_input_if_untouched(count, one_by_one.as_deref().unwrap_or(bytes)) else {
        return Err(if terminal.is_live() {
            Untyped::refused(SAME_MOMENT)
        } else {
            Untyped::bare(InputOutcome::TargetMissing)
        });
    };
    // A later Enter alone from this device belongs to this text now, not to an older one.
    held.refused_pastes.remove(&key);
    held.messages.expect_enter(key, now);
    let clears_context = shown == Shown::ClearCommand;
    let life = if clears_context {
        life.saturating_sub(TakeBack::LONGEST)
    } else {
        life
    };
    Ok(TypedMessage {
        terminal: terminal.clone(),
        kind,
        text: text.to_owned(),
        was_empty,
        typed,
        prompt_id: prompt.map(|prompt| prompt.prompt_id.clone()),
        clears_context,
        take_back: None,
        questions_waited: matches!(state, PanelAgentState::QuestionOpen(_)),
        not_before: now + PROMPT_SUBMIT_ENTER_DELAY,
        until: now + life.min(shown.show_time()),
        seen: None,
    })
}

impl TypedMessage {
    pub(super) const fn clears_context(&self) -> bool {
        self.clears_context
    }

    /// Write the Enter when every condition holds, and end without it when one of them cannot hold any more.
    pub(super) fn look(&mut self, panel: Option<&SyncPanelRegistration>, now: Instant) -> Look {
        let Some(panel) = panel.filter(|panel| has_terminal(panel, &self.terminal)) else {
            return without_enter(AGENT_ENDED);
        };
        if let Some(take_back) = &mut self.take_back {
            return look_at_take_back(take_back, now);
        }
        if self.terminal.input_count() != self.typed {
            return without_enter(SOMEBODY_TYPED);
        }
        let prompt_id = panel.current_prompt().map(|prompt| &prompt.prompt_id);
        if prompt_id.is_some() && prompt_id != self.prompt_id.as_ref() {
            return without_enter(PROMPT_OPENED);
        }
        if now >= self.until {
            if !self.clears_context {
                return without_enter(NOT_SHOWN);
            }
            let take_back = TakeBack::new(self.kind, self.terminal.clone(), &self.text, self.typed, now);
            return look_at_take_back(self.take_back.insert(take_back), now);
        }
        let output = self.terminal.output_wake.generation();
        if self.seen == Some(output) {
            return self.look_again(now + LOOK_INTERVAL);
        }
        let Some((kind, screen)) = message_guard::live_agent(panel, &self.terminal) else {
            return without_enter(AGENT_ENDED);
        };
        let state = screen.state;
        if kind != self.kind || state == PanelAgentState::Exited {
            return without_enter(AGENT_ENDED);
        }
        if self.is_prompt_after_text(state) {
            return without_enter(PROMPT_OPENED);
        }
        let runs_clear = || is_idle(state) && screen.command_menu.runs(&self.text);
        let takes_text = takes_message(kind, state) && (!self.clears_context || runs_clear());
        if !takes_text || !self.stands_in(&screen.field) {
            self.seen = Some(output);
            return self.look_again(now + LOOK_INTERVAL);
        }
        if now < self.not_before {
            return self.look_again(self.not_before);
        }
        if self.terminal.output_wake.generation() != output {
            // The agent painted since this look, so the field can show something else already.
            return self.look_again(now + LOOK_INTERVAL);
        }
        match self.terminal.write_input_if_untouched(self.typed, SUBMIT_ENTER_BYTES) {
            Some(_) => Look::End(InputOutcome::Delivered, ""),
            None if self.terminal.is_live() => without_enter(SOMEBODY_TYPED),
            None => without_enter(AGENT_ENDED),
        }
    }

    fn stands_in(&self, field: &AgentInputField) -> bool {
        let is_folded_text = |shown: &str| placeholder::stands_for(self.kind, shown, &self.text);
        shows(field, &self.text) || (self.was_empty && field.text().is_some_and(is_folded_text))
    }

    /// Something that reads an Enter as an answer is open now. The questions of Codex that waited before the text leave
    /// its input field open.
    const fn is_prompt_after_text(&self, state: PanelAgentState) -> bool {
        match state {
            PanelAgentState::QuestionOpen(QuestionCardForm::Queued) => !self.questions_waited,
            PanelAgentState::QuestionOpen(_) | PanelAgentState::PermissionOpen(_) | PanelAgentState::OverlayOpen => {
                true
            }
            PanelAgentState::WaitingForInput
            | PanelAgentState::Working
            | PanelAgentState::Starting
            | PanelAgentState::Exited
            | PanelAgentState::AlternateScreen => false,
        }
    }

    fn look_again(&self, at: Instant) -> Look {
        Look::Again(at.min(self.until))
    }
}

fn look_at_take_back(take_back: &mut TakeBack, now: Instant) -> Look {
    match take_back.look(now) {
        TakeBackLook::Again => Look::Again(now + LOOK_INTERVAL),
        TakeBackLook::Removed => Look::End(InputOutcome::Refused, COMMAND_REMOVED),
        TakeBackLook::Unknown => without_enter(COMMAND_LEFT),
    }
}

/// Whether `terminal` runs and is still the terminal of `panel`.
pub(super) fn has_terminal(panel: &SyncPanelRegistration, terminal: &SyncTerminalHandle) -> bool {
    let is_same = |own: &SyncTerminalHandle| own.output_wake.instance_id() == terminal.output_wake.instance_id();
    panel.terminal.as_ref().is_some_and(is_same) && terminal.is_live()
}

const fn without_enter(detail: &'static str) -> Look {
    Look::End(InputOutcome::NotSubmitted, detail)
}

/// The bytes and the text of an input that is one complete bracketed paste.
fn pasted_text(input: &ClientInput) -> Option<(&[u8], &str)> {
    let Some(ClientInputPayload::RawBytes(bytes)) = &input.payload else {
        return None;
    };
    let inside = bytes
        .strip_prefix(BRACKETED_PASTE_START)?
        .strip_suffix(BRACKETED_PASTE_END)?;
    let text = std::str::from_utf8(inside).ok()?;
    (!text.trim().is_empty() && !text.contains('\x1b')).then_some((bytes, text))
}

/// The bytes of a message without its Enter that has nothing but pictures, for an agent that needs one paste for each.
/// The Terminal view types what the person pasted, so nothing changes there.
pub(super) fn one_paste_for_each_picture(
    input: &ClientInput,
    panel: Option<&SyncPanelRegistration>,
) -> Option<Vec<u8>> {
    let (_, text) = pasted_text(input).filter(|_| !input.direct_terminal_input)?;
    placeholder::one_paste_each(agent_kind_from_sync_panel(panel?.summary.kind)?, text)
}

pub(super) fn time_left(input: &ClientInput, now_ms: u64) -> Duration {
    let life = u64::from(effective_client_input_ttl_ms(input));
    Duration::from_millis(input.created_at_ms.saturating_add(life).saturating_sub(now_ms))
}

/// An agent of `kind` reads a text and an Enter in its input field as a message in `state`.
const fn takes_message(kind: AgentKind, state: PanelAgentState) -> bool {
    match state {
        PanelAgentState::WaitingForInput | PanelAgentState::QuestionOpen(QuestionCardForm::Queued) => true,
        PanelAgentState::Working => kind.accepts_message_while_working(),
        _ => false,
    }
}

const fn is_idle(state: PanelAgentState) -> bool {
    matches!(state, PanelAgentState::WaitingForInput)
}

fn shows(field: &AgentInputField, text: &str) -> bool {
    field.text().is_some_and(|shown| field_text_matches_sent(text, shown))
}

/// The screen shows every input that anybody sent before `now`.
fn is_drawn(terminal: &SyncTerminalHandle, now: Instant, draw_time: Duration) -> bool {
    now.saturating_duration_since(terminal.last_input_at()) >= draw_time
}

/// How an input field shows a paste.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shown {
    Text,
    /// The command that clears the context. It goes only into an empty field.
    ClearCommand,
    /// One [`placeholder`] with the count of a long text.
    Placeholder,
    /// One [`placeholder`] for each picture, or the text.
    Pictures,
}

impl Shown {
    /// The time without an input before the paste. After it, an empty field is empty.
    const fn draw_time(self) -> Duration {
        match self {
            Self::Text | Self::ClearCommand | Self::Placeholder => DRAW_TIME,
            Self::Pictures => PICTURE_LOAD_TIME,
        }
    }

    /// The longest wait until the field shows the paste.
    const fn show_time(self) -> Duration {
        match self {
            Self::Text | Self::ClearCommand | Self::Placeholder => FIELD_SHOW_TIME,
            Self::Pictures => PICTURE_LOAD_TIME,
        }
    }
}

/// The longest paste that an agent shows as it is.
#[derive(Clone, Copy)]
struct UnfoldedPaste {
    characters: usize,
    line_breaks: usize,
    /// The agent keeps the path of a picture as text when words stand behind it on the same line.
    keeps_paths_before_words: bool,
}

/// The longest paste that the input field of `kind` shows as it is. The agent folds a longer one into a [`placeholder`].
/// `None`: the home cannot read a text in the input field of this agent. Grok draws a frame around its field as soon as a
/// text stands in it.
const fn unfolded_paste(kind: AgentKind) -> Option<UnfoldedPaste> {
    let (characters, line_breaks, keeps_paths_before_words) = match kind {
        AgentKind::Codex => (1000, usize::MAX, true),
        AgentKind::Claude => (800, 2, true),
        AgentKind::Agy => (200, 0, false),
        AgentKind::OpenCode | AgentKind::KiloCode | AgentKind::Pi | AgentKind::Grok => return None,
    };
    Some(UnfoldedPaste {
        characters,
        line_breaks,
        keeps_paths_before_words,
    })
}

/// How the input field will show `text`. `None`: not in a form that proves the text.
///
/// Two wrong answers have a different price: a wrong `None` costs a second input, and a wrong form leaves a text without
/// its Enter. Neither one can cause a wrong Enter, because the look at the field decides about that. So a doubt gives
/// `None`.
fn expected_form(
    kind: AgentKind,
    text: &str,
    unfolded: UnfoldedPaste,
    (rows, columns): (usize, usize),
    is_reply: bool,
) -> Option<Shown> {
    if placeholder::one_paste_each(kind, text).is_some() {
        // The limits are those of one paste, so each path must keep them, and their sum has none.
        let is_picture = |path| expected_form(kind, path, unfolded, (rows, columns), is_reply) == Some(Shown::Pictures);
        return text.split(' ').all(is_picture).then_some(Shown::Pictures);
    }
    if !is_reply && clear_command_for_agent(kind) == Some(text) {
        return Some(Shown::ClearCommand);
    }
    let message = text.trim();
    let has_only_pictures = placeholder::pictures(kind, text).is_some();
    let words = if unfolded.keeps_paths_before_words {
        words_behind_files(message)
    } else {
        message
    };
    let own_meaning = if is_reply {
        starts_command_or_continuation(message)
    } else {
        has_own_meaning(message)
    };
    if own_meaning || (names_a_picture(words) && !has_only_pictures) {
        return None;
    }
    if text.chars().count() > unfolded.characters || text.matches('\n').count() > unfolded.line_breaks {
        // An agent can drop a control character before it counts.
        let is_plain = text.chars().all(|c| matches!(c, '\n' | '\t') || !c.is_control());
        let is_counted = text == message && is_plain && placeholder::count(kind, text).is_some();
        return (is_counted && !has_only_pictures).then_some(Shown::Placeholder);
    }
    let is_shown = text.chars().all(|c| c == '\n' || is_shown_alone(c)) && rows_of(text, columns * 3 / 4) <= rows / 3;
    is_shown.then_some(if has_only_pictures {
        Shown::Pictures
    } else {
        Shown::Text
    })
}

/// The agent reads a command, a mode, or a line continuation instead of plain text.
fn starts_command_or_continuation(text: &str) -> bool {
    text == "?" || text.starts_with(['/', '!', '#', '&']) || text.ends_with('\\')
}

/// The last word starts a completion list in the agent that can capture Enter.
pub(super) fn last_word_opens_list(text: &str) -> bool {
    let last_word = text.split_whitespace().next_back().unwrap_or_default();
    last_word.starts_with(['@', '/', '$', '#'])
}

/// The agent reads more than plain text in it: a command, a mode, the end of a line, or an open list of names or skills
/// that takes the Enter.
fn has_own_meaning(text: &str) -> bool {
    starts_command_or_continuation(text) || last_word_opens_list(text)
}

/// The agent can turn the path of a picture into the picture, and then its field does not show the path.
fn names_a_picture(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    placeholder::PICTURE_ENDINGS.iter().any(|ending| lower.contains(ending))
}

/// The words of a message with files. An away device writes the path of each file in single quotes before the words.
/// A text without words on the line of its paths comes back as it is.
fn words_behind_files(text: &str) -> &str {
    let mut words = text;
    while let Some((path, behind)) = words.strip_prefix("'/").and_then(|path| path.split_once("' ")) {
        if path.contains(['\'', '\n']) || behind.starts_with(char::is_whitespace) {
            return text;
        }
        words = behind;
    }
    if words.starts_with('\'') { text } else { words }
}

/// The rows that `text` can need in a field of `width` columns. A character outside ASCII counts as two columns.
fn rows_of(text: &str, width: usize) -> usize {
    text.split('\n')
        .map(|line| {
            let columns: usize = line.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
            columns.div_ceil(width.max(1)).max(1)
        })
        .sum()
}

/// A character that the agent and the terminal keep as one character of its own. Marks that join with a neighbor,
/// control characters, frames and scripts that need shaping are not in the list.
const fn is_shown_alone(c: char) -> bool {
    matches!(c,
        ' '..='~'
        | '\u{a1}'..='\u{ac}' | '\u{ae}'..='\u{24f}'
        | '\u{370}'..='\u{482}' | '\u{48a}'..='\u{52f}'
        | '\u{2010}'..='\u{2027}' | '\u{2030}'..='\u{205e}'
        | '\u{20a0}'..='\u{20bf}' | '\u{2190}'..='\u{22ff}'
        | '\u{3041}'..='\u{3096}' | '\u{30a1}'..='\u{30fa}'
        | '\u{4e00}'..='\u{9fff}' | '\u{ac00}'..='\u{d7a3}'
        | '\u{1f300}'..='\u{1f3fa}' | '\u{1f400}'..='\u{1faff}')
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: (usize, usize) = (60, 200);

    fn form_in(kind: AgentKind, text: &str, size: (usize, usize)) -> Option<Shown> {
        unfolded_paste(kind).and_then(|unfolded| expected_form(kind, text, unfolded, size, false))
    }

    fn is_provable_in(kind: AgentKind, text: &str, size: (usize, usize)) -> bool {
        form_in(kind, text, size).is_some()
    }

    #[test]
    fn sync_provable_text_is_plain_and_short_enough_for_the_field() {
        for text in [
            "Check the sample parcel",
            "Is it 3 > 2? Yes: 100 % (see page 4).",
            "Blåbær og rømme",
            "Проверь посылку",
            "荷物を確認して",
            "a, b\nc",
        ] {
            assert!(is_provable_in(AgentKind::Claude, text, SIZE), "{text:?}");
        }
        assert_eq!(form_in(AgentKind::Codex, &"a".repeat(1000), SIZE), Some(Shown::Text));
        for kind in [AgentKind::OpenCode, AgentKind::KiloCode, AgentKind::Pi, AgentKind::Grok] {
            assert!(!is_provable_in(kind, "Check the parcel", SIZE), "{kind:?}");
        }
    }

    #[test]
    fn sync_long_text_is_provable_only_when_its_placeholder_has_a_count() {
        let line = "parcel ".repeat(143);
        let long = line.trim_end();
        assert_eq!(long.len(), 1000);
        let two_lines = format!("{long}\nand its weight");
        for (kind, text) in [
            (AgentKind::Codex, format!("{long}s")),
            (AgentKind::Codex, two_lines.clone()),
            (AgentKind::Codex, format!("{long} \u{1f469}\u{200d}\u{1f680}")),
            (AgentKind::Codex, format!("{long}\twith a tab")),
            (AgentKind::Codex, format!("'/home/sample/first.png' {long}")),
            (AgentKind::Claude, two_lines.clone()),
            (AgentKind::Claude, "one\ntwo\n\nfour".to_owned()),
            (
                AgentKind::Claude,
                "'/home/sample/first.png' one\ntwo\nthree\nfour".to_owned(),
            ),
        ] {
            // The placeholder needs one row, so the size of the terminal has no part in it.
            for size in [SIZE, (10, 40)] {
                assert_eq!(
                    form_in(kind, &text, size),
                    Some(Shown::Placeholder),
                    "{kind:?} {text:?}"
                );
            }
        }
        for (kind, text) in [
            (AgentKind::Claude, long.to_owned()),
            (AgentKind::Agy, long.to_owned()),
            (AgentKind::Agy, two_lines.clone()),
            (AgentKind::Codex, format!("{two_lines}\n")),
            (AgentKind::Codex, format!(" {two_lines}")),
            (AgentKind::Codex, format!("{two_lines}\r")),
            (AgentKind::Codex, format!("{two_lines}\u{85}.")),
            (AgentKind::Codex, format!("/{two_lines}")),
            (AgentKind::Codex, format!("{two_lines} @parcels")),
            (AgentKind::Codex, format!("{two_lines} in /home/sample/first.png now")),
            (
                AgentKind::Claude,
                "'/home/sample/first.png'\none\ntwo\nthree".to_owned(),
            ),
        ] {
            assert_eq!(form_in(kind, &text, SIZE), None, "{kind:?} {text:?}");
        }
    }

    #[test]
    fn sync_path_of_a_picture_is_provable_before_words_or_without_other_text() {
        let one = "'/home/sample/inbox/first.png'";
        let two = "'/home/sample/inbox/second.JPG'";
        for text in [
            format!("{one} Check the picture"),
            format!("{one} {two} Compare the pictures"),
            format!("{one} Check the picture\nand the list\nof parcels"),
        ] {
            assert!(is_provable_in(AgentKind::Claude, &text, SIZE), "{text:?}");
            assert!(is_provable_in(AgentKind::Codex, &text, SIZE), "{text:?}");
            assert!(!is_provable_in(AgentKind::Agy, &text, SIZE), "{text:?}");
        }
        for text in [one.to_owned(), format!("{one} {two}")] {
            assert_eq!(
                form_in(AgentKind::Claude, &text, SIZE),
                Some(Shown::Pictures),
                "{text:?}"
            );
            assert_eq!(
                form_in(AgentKind::Codex, &text, SIZE),
                Some(Shown::Pictures),
                "{text:?}"
            );
            assert!(!is_provable_in(AgentKind::Agy, &text, SIZE), "{text:?}");
        }
        for text in [
            format!("{one} "),
            format!("{one} '/home/sample/inbox/list.pdf'"),
            format!("{one}\nCheck the picture"),
            format!("{one} \nCheck the picture"),
            format!("Check the picture {one}"),
            format!("Check the picture\n{one}"),
            format!("{one} Compare it with {two} now"),
            "/home/sample/inbox/first.png Check the picture".to_owned(),
            "'inbox/first.png' Check the picture".to_owned(),
            "'/home/sample/it'\\''s first.png' Check the picture".to_owned(),
        ] {
            assert!(!is_provable_in(AgentKind::Claude, &text, SIZE), "{text:?}");
            assert!(!is_provable_in(AgentKind::Codex, &text, SIZE), "{text:?}");
        }
    }

    /// Codex gets each path as a paste of its own and shows a short placeholder for it. So the limits of one paste are
    /// for each path, and not for their sum.
    #[test]
    fn sync_pictures_of_codex_are_provable_in_any_number_when_each_path_is() {
        let low = (24, 80);
        let path = |name: &str| format!("'/home/sample/{}/{name}.png'", "a".repeat(170));
        let ten = (0..10).map(|n| path(&n.to_string())).collect::<Vec<_>>().join(" ");
        assert_eq!(ten.len(), 1919, "each path has 191 characters");
        assert_eq!(form_in(AgentKind::Codex, &ten, low), Some(Shown::Pictures));
        assert_eq!(form_in(AgentKind::Claude, &ten, low), None);
        assert_eq!(form_in(AgentKind::Claude, &ten, SIZE), None);

        for one in [path(&"b".repeat(300)), path("\u{e000}")] {
            for text in [format!("{one} {ten}"), format!("{ten} {one}")] {
                assert_eq!(form_in(AgentKind::Codex, &one, low), None, "{one:?}");
                assert_eq!(form_in(AgentKind::Codex, &text, low), None, "with {one:?}");
            }
        }
    }

    /// A field in a low terminal shows a part of a high text, so the home would wait for the rest of it.
    #[test]
    fn sync_provable_text_fits_into_a_third_of_the_terminal() {
        let text = "a".repeat(600);
        assert!(is_provable_in(AgentKind::Codex, &text, (24, 100)));
        assert!(!is_provable_in(AgentKind::Codex, &text, (24, 99)));
        assert!(!is_provable_in(AgentKind::Codex, &text, (23, 100)));
        assert!(!is_provable_in(AgentKind::Codex, "a", (2, 100)));
        assert!(!is_provable_in(AgentKind::Codex, "a", (0, 0)));
    }

    #[test]
    fn sync_rows_of_a_text_count_wide_characters_twice() {
        assert_eq!(rows_of("abcd", 4), 1);
        assert_eq!(rows_of("abcde", 4), 2);
        assert_eq!(rows_of("荷物を", 4), 2);
        assert_eq!(rows_of("a\n\nb", 4), 3);
    }

    #[test]
    fn sync_submitted_message_ends_before_its_sender_reads_it_as_expired() {
        let input = |created_at_ms, ttl_ms| ClientInput {
            created_at_ms,
            ttl_ms,
            payload: Some(ClientInputPayload::RawBytes(Vec::new())),
            ..Default::default()
        };
        assert_eq!(time_left(&input(1_000, 10_000), 4_000), Duration::from_secs(7));
        assert_eq!(time_left(&input(1_000, 10_000), 11_000), Duration::ZERO);
        assert_eq!(time_left(&input(1_000, 10_000), 99_000), Duration::ZERO);
    }
}
