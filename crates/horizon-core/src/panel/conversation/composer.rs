//! Pure composer state derivation, terminal write planning, and delayed-Enter
//! scheduling for agent panels in Conversation view.
//!
//! This module has no UI dependencies and performs no I/O: callers feed it
//! panel conversation state and [`ComposerAction`]s and apply the returned
//! [`TerminalWritePlan`] bytes to the panel's PTY.

use std::time::{Duration, Instant};

use horizon_conversation::{
    AgentKind, AgentState, AssetRef, BRACKETED_PASTE_END, BRACKETED_PASTE_START, BlockBody, ComposerAction,
    ComposerError, ConversationDocument, DelayedWrite, Question, TerminalWritePlan, plan_submit_bytes,
};

use crate::panel::PanelId;

/// Derived runtime state of an agent panel for composer rules and chrome.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PanelAgentState {
    /// The agent is alive and waiting for a new prompt.
    WaitingForInput,
    /// The agent is actively running a turn.
    Working,
    /// The agent is presenting an interactive question or review card.
    QuestionOpen,
    /// The agent process has exited.
    Exited,
    /// A full-screen program is using the terminal's alternate screen buffer.
    AlternateScreen,
}

impl PanelAgentState {
    /// Map this panel state to the composer widget's [`AgentState`].
    #[must_use]
    pub const fn composer_agent_state(self) -> AgentState {
        match self {
            Self::Working => AgentState::Working,
            Self::QuestionOpen => AgentState::Asking,
            Self::WaitingForInput | Self::Exited | Self::AlternateScreen => AgentState::Idle,
        }
    }

    /// Whether the underlying agent process is still running.
    #[must_use]
    pub const fn is_live(self) -> bool {
        !matches!(self, Self::Exited)
    }

    /// Whether a composer prompt submission is allowed in this state.
    #[must_use]
    pub const fn can_send(self) -> bool {
        matches!(self, Self::WaitingForInput | Self::QuestionOpen)
    }

    /// Human-readable reason shown when sending is disabled in this state.
    #[must_use]
    pub const fn send_blocked_reason(self) -> Option<&'static str> {
        match self {
            Self::Working => Some("Wait for the agent to finish or press Stop before sending."),
            Self::Exited => Some("This agent ended."),
            Self::AlternateScreen => Some("A full-screen program is active in the terminal."),
            Self::WaitingForInput | Self::QuestionOpen => None,
        }
    }

    /// Fallback status label used when the document carries no status line of its own.
    #[must_use]
    pub const fn status_label(self) -> Option<&'static str> {
        match self {
            Self::Exited => Some("This agent ended."),
            Self::QuestionOpen => Some("Waiting for your answer"),
            Self::Working => Some("Working…"),
            Self::WaitingForInput | Self::AlternateScreen => None,
        }
    }
}

/// Return the trailing active [`Question`] block from `doc`, if one is open.
#[must_use]
pub fn active_question(doc: Option<&ConversationDocument>) -> Option<&Question> {
    match doc?.blocks.last()?.body {
        BlockBody::Question(ref question) => Some(question),
        _ => None,
    }
}

/// Derive the panel's [`PanelAgentState`] from its conversation document and
/// terminal lifecycle flags.
///
/// Precedence:
/// 1. Exited process -> [`PanelAgentState::Exited`]
/// 2. Alternate screen active -> [`PanelAgentState::AlternateScreen`]
/// 3. Trailing [`BlockBody::Question`] block -> [`PanelAgentState::QuestionOpen`]
/// 4. Active status line on the document -> [`PanelAgentState::Working`]
/// 5. Otherwise -> [`PanelAgentState::WaitingForInput`]
#[must_use]
pub fn derive_agent_state(
    doc: Option<&ConversationDocument>,
    process_alive: bool,
    alternate_screen: bool,
) -> PanelAgentState {
    if !process_alive {
        return PanelAgentState::Exited;
    }
    if alternate_screen {
        return PanelAgentState::AlternateScreen;
    }
    if active_question(doc).is_some() {
        return PanelAgentState::QuestionOpen;
    }
    if doc.is_some_and(|d| d.status.is_some()) {
        return PanelAgentState::Working;
    }
    PanelAgentState::WaitingForInput
}

/// Exact interrupt bytes to send when the user clicks Stop for `kind` in `state`.
#[must_use]
pub const fn interrupt_bytes_for_agent(kind: AgentKind, state: PanelAgentState) -> &'static [u8] {
    match state {
        PanelAgentState::Exited | PanelAgentState::AlternateScreen => b"",
        PanelAgentState::Working | PanelAgentState::QuestionOpen => match kind {
            AgentKind::Claude
            | AgentKind::Codex
            | AgentKind::OpenCode
            | AgentKind::Agy
            | AgentKind::KiloCode
            | AgentKind::Pi => b"\x1b",
            AgentKind::Grok => b"\x03",
        },
        PanelAgentState::WaitingForInput => b"\x03",
    }
}

/// Plan the exact terminal writes for a composer prompt submission.
///
/// Uses [`plan_submit_bytes`] for sanitization, attachment-path formatting, and
/// `PROMPT_SUBMIT_ENTER_DELAY`, strips the outer bracketed-paste delimiters
/// when the terminal does not currently have bracketed-paste mode enabled, and
/// prepends the `"Type something"` option digit when answering a free-text
/// question card.
///
/// # Errors
///
/// Returns [`ComposerError::AgentExited`] or [`ComposerError::AgentBusy`] when
/// `state` does not permit sending, or any validation error from
/// [`plan_submit_bytes`].
pub fn plan_panel_submit(
    text: &str,
    attachments: &[AssetRef],
    state: PanelAgentState,
    bracketed_paste_enabled: bool,
    question: Option<&Question>,
) -> Result<TerminalWritePlan, ComposerError> {
    match state {
        PanelAgentState::Exited => return Err(ComposerError::AgentExited),
        PanelAgentState::Working | PanelAgentState::AlternateScreen => return Err(ComposerError::AgentBusy),
        PanelAgentState::WaitingForInput | PanelAgentState::QuestionOpen => {}
    }

    let mut plan = plan_submit_bytes(text, attachments)?;
    if !bracketed_paste_enabled {
        plan.initial = strip_bracketed_paste(&plan.initial);
    }

    if state == PanelAgentState::QuestionOpen
        && let Some(q) = question
        && q.allow_free_text
    {
        let other_number = q.options.len() + 1;
        if let Ok(digit_offset) = u8::try_from(other_number)
            && (1..=9).contains(&digit_offset)
        {
            let mut prefixed = Vec::with_capacity(1 + plan.initial.len());
            prefixed.push(b'0' + digit_offset);
            prefixed.extend_from_slice(&plan.initial);
            plan.initial = prefixed;
        }
    }

    Ok(plan)
}

fn strip_bracketed_paste(bytes: &[u8]) -> Vec<u8> {
    let inner = bytes
        .strip_prefix(BRACKETED_PASTE_START)
        .and_then(|rest| rest.strip_suffix(BRACKETED_PASTE_END))
        .unwrap_or(bytes);
    inner.to_vec()
}

/// Plan the terminal bytes for selecting or toggling zero-based `option` on an
/// active [`Question`] card.
#[must_use]
pub fn plan_question_option_bytes(question: &Question, option: usize) -> Option<TerminalWritePlan> {
    if option >= question.options.len() || option >= 9 {
        return None;
    }
    let digit = b'1' + u8::try_from(option).ok()?;
    Some(TerminalWritePlan {
        initial: vec![digit],
        follow_up: None,
    })
}

/// Plan the terminal bytes for clicking **Submit** on a multi-select question card.
#[must_use]
pub fn plan_question_submit_bytes(question: &Question) -> Option<TerminalWritePlan> {
    if !question.multi_select {
        return None;
    }
    Some(TerminalWritePlan {
        initial: b"\r".to_vec(),
        follow_up: None,
    })
}

/// Plan the terminal bytes for clicking **Skip** on a multi-select question card.
#[must_use]
pub fn plan_question_skip_bytes(question: &Question) -> Option<TerminalWritePlan> {
    if !question.multi_select {
        return None;
    }
    let bytes = if question.tabs.len() > 1 {
        b"\t".to_vec()
    } else {
        b"\x1b".to_vec()
    };
    Some(TerminalWritePlan {
        initial: bytes,
        follow_up: None,
    })
}

/// Outcome of translating one [`ComposerAction`] into terminal bytes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ComposerWriteOutcome {
    /// Write these bytes (and schedule any delayed follow-up) to the panel PTY.
    Write(TerminalWritePlan),
    /// The action was refused by the current state; keep the draft and display the reason.
    Refused(ComposerError),
    /// The action requires no PTY write (for example local UI or attachment handling).
    NoWrite,
}

/// Translate a [`ComposerAction`] into terminal bytes for an agent panel.
#[must_use]
pub fn plan_composer_action(
    action: &ComposerAction,
    kind: AgentKind,
    state: PanelAgentState,
    bracketed_paste_enabled: bool,
    question: Option<&Question>,
) -> ComposerWriteOutcome {
    match action {
        ComposerAction::Submit { text, attachments } => {
            match plan_panel_submit(text, attachments, state, bracketed_paste_enabled, question) {
                Ok(plan) => ComposerWriteOutcome::Write(plan),
                Err(err) => ComposerWriteOutcome::Refused(err),
            }
        }
        ComposerAction::Interrupt => {
            let bytes = interrupt_bytes_for_agent(kind, state);
            if bytes.is_empty() {
                ComposerWriteOutcome::NoWrite
            } else {
                ComposerWriteOutcome::Write(TerminalWritePlan {
                    initial: bytes.to_vec(),
                    follow_up: None,
                })
            }
        }
        ComposerAction::ForwardKey(key) => {
            if !state.is_live() || state == PanelAgentState::AlternateScreen {
                ComposerWriteOutcome::NoWrite
            } else {
                ComposerWriteOutcome::Write(TerminalWritePlan {
                    initial: key.terminal_bytes().to_vec(),
                    follow_up: None,
                })
            }
        }
        ComposerAction::AnswerQuestion { option } => {
            let Some(q) = question else {
                return ComposerWriteOutcome::NoWrite;
            };
            match plan_question_option_bytes(q, *option) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            }
        }
        ComposerAction::SubmitQuestion => {
            let Some(q) = question else {
                return ComposerWriteOutcome::NoWrite;
            };
            match plan_question_submit_bytes(q) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            }
        }
        ComposerAction::SkipQuestion => {
            let Some(q) = question else {
                return ComposerWriteOutcome::NoWrite;
            };
            match plan_question_skip_bytes(q) {
                Some(plan) => ComposerWriteOutcome::Write(plan),
                None => ComposerWriteOutcome::NoWrite,
            }
        }
        ComposerAction::InsertNewline
        | ComposerAction::AttachImage(_)
        | ComposerAction::RemoveAttachment { .. }
        | ComposerAction::HistoryPrev
        | ComposerAction::HistoryNext => ComposerWriteOutcome::NoWrite,
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct ScheduledWrite {
    panel_id: PanelId,
    due_at: Instant,
    bytes: Vec<u8>,
}

/// Non-blocking, cancellable queue of delayed terminal writes (such as the
/// trailing Enter after `PROMPT_SUBMIT_ENTER_DELAY`).
///
/// Uses an injected [`Instant`] clock so tests verify exact byte order,
/// timing, and cancellation on panel close without sleeping.
#[derive(Clone, Debug, Default)]
pub struct DelayedTerminalWrites {
    entries: Vec<ScheduledWrite>,
}

impl DelayedTerminalWrites {
    /// Create an empty delayed-write queue.
    #[must_use]
    pub const fn new() -> Self {
        Self { entries: Vec::new() }
    }

    /// Whether there are no pending delayed writes.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Schedule `write` for `panel_id` relative to `now`.
    pub fn schedule(&mut self, panel_id: PanelId, now: Instant, write: DelayedWrite) {
        if write.bytes.is_empty() {
            return;
        }
        self.entries.push(ScheduledWrite {
            panel_id,
            due_at: now + write.delay,
            bytes: write.bytes,
        });
    }

    /// Cancel all pending delayed writes belonging to `panel_id` (for example
    /// when the panel closes or restarts).
    pub fn cancel_panel(&mut self, panel_id: PanelId) {
        self.entries.retain(|entry| entry.panel_id != panel_id);
    }

    /// Drain and return every write whose deadline is at or before `now`,
    /// preserving insertion order.
    pub fn poll_due(&mut self, now: Instant) -> Vec<(PanelId, Vec<u8>)> {
        if self.entries.is_empty() {
            return Vec::new();
        }
        let mut due = Vec::new();
        let mut remaining = Vec::with_capacity(self.entries.len());
        for entry in self.entries.drain(..) {
            if now >= entry.due_at {
                due.push((entry.panel_id, entry.bytes));
            } else {
                remaining.push(entry);
            }
        }
        self.entries = remaining;
        due
    }

    /// Remaining duration until the earliest pending write is due, or `None`
    /// when the queue is empty (so an idle window requests no repaint).
    #[must_use]
    pub fn next_due_delay(&self, now: Instant) -> Option<Duration> {
        self.entries
            .iter()
            .map(|entry| entry.due_at)
            .min()
            .map(|earliest| earliest.saturating_duration_since(now))
    }
}

#[cfg(test)]
mod tests {
    use horizon_conversation::{
        Block, BlockId, ForwardedKey, PROMPT_SUBMIT_ENTER_DELAY, QuestionOption, QuestionReviewAnswer, QuestionTab,
        StatusLine,
    };

    use super::*;

    fn doc_with(blocks: Vec<Block>, status: Option<&str>) -> ConversationDocument {
        ConversationDocument {
            has_conversation_form: true,
            blocks,
            status: status.map(|text| StatusLine { text: text.to_owned() }),
            revision: 1,
        }
    }

    fn single_select_question(allow_free_text: bool) -> Question {
        Question {
            title: "Which storage backend?".to_owned(),
            prompt: None,
            options: vec![
                QuestionOption {
                    label: "SQLite".to_owned(),
                    description: Some("Fast local DB".to_owned()),
                    selected: true,
                },
                QuestionOption {
                    label: "JSON".to_owned(),
                    description: None,
                    selected: false,
                },
            ],
            multi_select: false,
            tabs: vec![
                QuestionTab {
                    title: "Storage".to_owned(),
                    answered: false,
                },
                QuestionTab {
                    title: "Sync".to_owned(),
                    answered: false,
                },
            ],
            review: Vec::new(),
            allow_free_text,
        }
    }

    fn multi_select_question(tab_count: usize) -> Question {
        Question {
            title: "Which folders can go?".to_owned(),
            prompt: None,
            options: vec![
                QuestionOption {
                    label: "Old inputs".to_owned(),
                    description: None,
                    selected: true,
                },
                QuestionOption {
                    label: "Merged worktrees".to_owned(),
                    description: None,
                    selected: false,
                },
            ],
            multi_select: true,
            tabs: (0..tab_count)
                .map(|i| QuestionTab {
                    title: format!("Tab {i}"),
                    answered: false,
                })
                .collect(),
            review: Vec::new(),
            allow_free_text: true,
        }
    }

    fn review_question() -> Question {
        Question {
            title: "Review your answers".to_owned(),
            prompt: None,
            options: vec![
                QuestionOption {
                    label: "Submit answers".to_owned(),
                    description: None,
                    selected: true,
                },
                QuestionOption {
                    label: "Cancel".to_owned(),
                    description: None,
                    selected: false,
                },
            ],
            multi_select: false,
            tabs: vec![QuestionTab {
                title: "Color".to_owned(),
                answered: true,
            }],
            review: vec![QuestionReviewAnswer {
                question: "Which color?".to_owned(),
                answer: "Blue".to_owned(),
            }],
            allow_free_text: false,
        }
    }

    #[test]
    fn derive_agent_state_covers_all_five_states_and_precedence() {
        let idle_doc = doc_with(Vec::new(), None);
        let working_doc = doc_with(Vec::new(), Some("Running workspace tests…"));
        let question_doc = doc_with(
            vec![Block {
                id: BlockId::new(10),
                body: BlockBody::Question(single_select_question(true)),
            }],
            Some("Waiting"),
        );

        assert_eq!(
            derive_agent_state(Some(&idle_doc), true, false),
            PanelAgentState::WaitingForInput
        );
        assert_eq!(
            derive_agent_state(Some(&working_doc), true, false),
            PanelAgentState::Working
        );
        // Question takes precedence over a status line.
        assert_eq!(
            derive_agent_state(Some(&question_doc), true, false),
            PanelAgentState::QuestionOpen
        );
        // Alternate screen takes precedence over question and working.
        assert_eq!(
            derive_agent_state(Some(&question_doc), true, true),
            PanelAgentState::AlternateScreen
        );
        // Exited takes precedence over everything.
        assert_eq!(
            derive_agent_state(Some(&question_doc), false, true),
            PanelAgentState::Exited
        );
        assert_eq!(derive_agent_state(None, false, false), PanelAgentState::Exited);
        assert_eq!(derive_agent_state(None, true, false), PanelAgentState::WaitingForInput);
    }

    #[test]
    fn submit_plan_respects_bracketed_paste_mode_and_control_byte_sanitization() {
        let with_bp = plan_panel_submit(
            "line 1\x1b[201~\x03\nline 2",
            &[AssetRef::new("/home/demo/chart.png")],
            PanelAgentState::WaitingForInput,
            true,
            None,
        )
        .expect("plan with bracketed paste");
        assert_eq!(
            with_bp.initial,
            b"\x1b[200~/home/demo/chart.png line 1[201~\nline 2\x1b[201~"
        );
        assert_eq!(
            with_bp.follow_up,
            Some(DelayedWrite {
                delay: PROMPT_SUBMIT_ENTER_DELAY,
                bytes: b"\r".to_vec(),
            })
        );

        let without_bp = plan_panel_submit("hello world", &[], PanelAgentState::WaitingForInput, false, None)
            .expect("plan without bracketed paste");
        assert_eq!(without_bp.initial, b"hello world");
        assert_eq!(
            without_bp.follow_up,
            Some(DelayedWrite {
                delay: PROMPT_SUBMIT_ENTER_DELAY,
                bytes: b"\r".to_vec(),
            })
        );
    }

    #[test]
    fn submit_plan_refuses_working_exited_and_alternate_screen() {
        assert_eq!(
            plan_panel_submit("hi", &[], PanelAgentState::Working, true, None),
            Err(ComposerError::AgentBusy)
        );
        assert_eq!(
            plan_panel_submit("hi", &[], PanelAgentState::Exited, true, None),
            Err(ComposerError::AgentExited)
        );
        assert_eq!(
            plan_panel_submit("hi", &[], PanelAgentState::AlternateScreen, true, None),
            Err(ComposerError::AgentBusy)
        );
    }

    #[test]
    fn free_text_question_prefixes_type_something_option_digit() {
        let q = single_select_question(true);
        let plan = plan_panel_submit("Use DuckDB instead", &[], PanelAgentState::QuestionOpen, true, Some(&q))
            .expect("free text plan");
        assert_eq!(plan.initial, b"3\x1b[200~Use DuckDB instead\x1b[201~");
        assert_eq!(
            plan.follow_up,
            Some(DelayedWrite {
                delay: PROMPT_SUBMIT_ENTER_DELAY,
                bytes: b"\r".to_vec(),
            })
        );
    }

    #[test]
    fn question_card_planners_cover_single_multi_review_and_tabs() {
        let single = single_select_question(true);
        assert_eq!(
            plan_question_option_bytes(&single, 0).map(|p| p.initial),
            Some(b"1".to_vec())
        );
        assert_eq!(
            plan_question_option_bytes(&single, 1).map(|p| p.initial),
            Some(b"2".to_vec())
        );
        assert_eq!(plan_question_option_bytes(&single, 2), None);
        assert_eq!(plan_question_submit_bytes(&single), None);
        assert_eq!(plan_question_skip_bytes(&single), None);

        let multi_single_tab = multi_select_question(1);
        assert_eq!(
            plan_question_option_bytes(&multi_single_tab, 1).map(|p| p.initial),
            Some(b"2".to_vec())
        );
        assert_eq!(
            plan_question_submit_bytes(&multi_single_tab).map(|p| p.initial),
            Some(b"\r".to_vec())
        );
        assert_eq!(
            plan_question_skip_bytes(&multi_single_tab).map(|p| p.initial),
            Some(b"\x1b".to_vec())
        );

        let multi_two_tabs = multi_select_question(2);
        assert_eq!(
            plan_question_skip_bytes(&multi_two_tabs).map(|p| p.initial),
            Some(b"\t".to_vec())
        );

        let review = review_question();
        assert_eq!(
            plan_question_option_bytes(&review, 0).map(|p| p.initial),
            Some(b"1".to_vec())
        );
        assert_eq!(
            plan_question_option_bytes(&review, 1).map(|p| p.initial),
            Some(b"2".to_vec())
        );
    }

    #[test]
    fn interrupt_bytes_match_agent_kind_and_state() {
        for kind in [
            AgentKind::Claude,
            AgentKind::Codex,
            AgentKind::OpenCode,
            AgentKind::Agy,
            AgentKind::KiloCode,
            AgentKind::Pi,
        ] {
            assert_eq!(interrupt_bytes_for_agent(kind, PanelAgentState::Working), b"\x1b");
            assert_eq!(interrupt_bytes_for_agent(kind, PanelAgentState::QuestionOpen), b"\x1b");
            assert_eq!(interrupt_bytes_for_agent(kind, PanelAgentState::Exited), b"");
        }
        assert_eq!(
            interrupt_bytes_for_agent(AgentKind::Grok, PanelAgentState::Working),
            b"\x03"
        );
        assert_eq!(
            interrupt_bytes_for_agent(AgentKind::Claude, PanelAgentState::WaitingForInput),
            b"\x03"
        );
    }

    #[test]
    fn forwarded_keys_are_ignored_when_exited_and_written_when_live() {
        assert_eq!(
            plan_composer_action(
                &ComposerAction::ForwardKey(ForwardedKey::ShiftTab),
                AgentKind::Claude,
                PanelAgentState::WaitingForInput,
                true,
                None,
            ),
            ComposerWriteOutcome::Write(TerminalWritePlan {
                initial: b"\x1b[Z".to_vec(),
                follow_up: None,
            })
        );
        assert_eq!(
            plan_composer_action(
                &ComposerAction::ForwardKey(ForwardedKey::CtrlC),
                AgentKind::Claude,
                PanelAgentState::Exited,
                true,
                None,
            ),
            ComposerWriteOutcome::NoWrite
        );
    }

    #[test]
    fn delayed_terminal_writes_fire_in_order_and_cancel_on_panel_close() {
        let mut queue = DelayedTerminalWrites::new();
        let t0 = Instant::now();
        assert!(queue.is_empty());
        assert_eq!(queue.next_due_delay(t0), None);

        queue.schedule(
            PanelId(1),
            t0,
            DelayedWrite {
                delay: PROMPT_SUBMIT_ENTER_DELAY,
                bytes: b"\r".to_vec(),
            },
        );
        queue.schedule(
            PanelId(2),
            t0,
            DelayedWrite {
                delay: PROMPT_SUBMIT_ENTER_DELAY,
                bytes: b"\r".to_vec(),
            },
        );

        assert_eq!(queue.next_due_delay(t0), Some(PROMPT_SUBMIT_ENTER_DELAY));
        assert!(queue.poll_due(t0 + Duration::from_millis(100)).is_empty());

        // Closing panel 2 cancels its pending Enter.
        queue.cancel_panel(PanelId(2));

        let due = queue.poll_due(t0 + PROMPT_SUBMIT_ENTER_DELAY);
        assert_eq!(due, vec![(PanelId(1), b"\r".to_vec())]);
        assert!(queue.is_empty());
        assert_eq!(queue.next_due_delay(t0 + PROMPT_SUBMIT_ENTER_DELAY), None);
    }
}
