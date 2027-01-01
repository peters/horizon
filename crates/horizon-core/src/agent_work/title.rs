//! The state that an agent writes into the title of its own terminal.
//!
//! Codex writes a braille spinner frame while it works, an `Action Required`
//! prefix while it waits for the person (an approval or a question form), and
//! a plain title at rest. The prefix leaves the cause unknown.
//! Those states enter a per-launch [`TurnLedger`] through [`TitleClaim`], using
//! the same turn lifecycle as hook events without storing any text from the
//! title.

use crate::PanelKind;

use super::{HookEvent, TurnLedger, TurnState};

/// The state that the title of a panel claims.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TitleState {
    /// The title names no state, so the screen of the panel decides until a
    /// working or waiting title arrives.
    #[default]
    Plain,
    /// The program works on a turn.
    Working,
    /// The program waits for an answer from the person.
    NeedsYou,
}

/// The longest title that still counts as the state claim of a program, in
/// bytes. A longer title claims nothing.
pub const MAX_STATE_TITLE_BYTES: usize = 512;

/// How long a plain title must stand before it ends an open turn, in
/// milliseconds, so a brief plain title between two steps of one turn does not
/// close and reopen the turn.
pub const TITLE_SETTLE_MILLIS: i64 = 400;

const CODEX_APPROVAL: [&str; 2] = ["[ . ] Action Required", "[ ! ] Action Required"];
/// The first field of a Grok title while Grok waits for the person, and what separates the fields.
const GROK_APPROVAL: &str = "\u{26A0} Action required";
const GROK_FIELD_SEPARATOR: &str = " - ";
const CLAUDE_IDLE_SIGN: char = '\u{2733}';
const TITLE_FIELD_SEPARATOR: &str = " | ";

fn codex_title_state(title: &str) -> TitleState {
    if starts_with_spinner(title, is_braille_spinner_frame) {
        return TitleState::Working;
    }
    if approval_line(title).is_some() {
        return TitleState::NeedsYou;
    }
    TitleState::Plain
}

/// What the first field of a Grok title says. A person can choose the fields, and then the title can say nothing.
///
/// The hook events of Grok decide the turn. The title only says when the person answered a request, so
/// [`title_state`] does not use this rule.
pub(crate) fn grok_title_state(title: &str) -> TitleState {
    if title.len() > MAX_STATE_TITLE_BYTES {
        return TitleState::Plain;
    }
    if starts_with_spinner(title, is_braille_spinner_frame) {
        return TitleState::Working;
    }
    match title.strip_prefix(GROK_APPROVAL) {
        Some(rest) if rest.is_empty() || rest.starts_with(GROK_FIELD_SEPARATOR) => TitleState::NeedsYou,
        _ => TitleState::Plain,
    }
}

fn claude_title_working_spinner(title: &str) -> bool {
    starts_with_spinner(title, is_claude_spinner_frame)
}

/// What Claude Code writes before the text of its title.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ClaudeTitleMark {
    /// One frame of the working spinner.
    Spinning(char),
    /// The sign of a program at rest.
    Idle,
    /// Neither: no title, or a title that something else wrote.
    None,
}

pub(crate) fn claude_title_mark(title: &str) -> ClaudeTitleMark {
    if title.len() > MAX_STATE_TITLE_BYTES {
        return ClaudeTitleMark::None;
    }
    match title.chars().next() {
        Some(frame) if claude_title_working_spinner(title) => ClaudeTitleMark::Spinning(frame),
        Some(_) if starts_with_spinner(title, |sign| sign == CLAUDE_IDLE_SIGN) => ClaudeTitleMark::Idle,
        _ => ClaudeTitleMark::None,
    }
}

fn starts_with_spinner(title: &str, is_spinner: fn(char) -> bool) -> bool {
    let mut characters = title.chars();
    characters.next().is_some_and(is_spinner) && characters.next().is_none_or(|next| next == ' ')
}

fn approval_line(title: &str) -> Option<&str> {
    CODEX_APPROVAL.iter().find_map(|frame| {
        title
            .strip_prefix(frame)
            .filter(|rest| rest.is_empty() || rest.starts_with(TITLE_FIELD_SEPARATOR))
    })
}

const fn is_braille_spinner_frame(character: char) -> bool {
    character >= '\u{2800}' && character <= '\u{28FF}'
}

const fn is_claude_spinner_frame(character: char) -> bool {
    is_braille_spinner_frame(character) || matches!(character, '\u{25D0}'..='\u{25D3}')
}

fn title_rule(kind: PanelKind) -> Option<fn(&str) -> TitleState> {
    match kind {
        PanelKind::Codex => Some(codex_title_state),
        _ => None,
    }
}

/// Whether the agent of `kind` writes its turn state into its terminal title.
#[must_use]
pub fn title_reports_state(kind: PanelKind) -> bool {
    title_rule(kind).is_some()
}

/// The state that `title` claims for a panel of `kind`.
#[must_use]
pub fn title_state(kind: PanelKind, title: &str) -> TitleState {
    let Some(rule) = title_rule(kind) else {
        return TitleState::Plain;
    };
    if title.is_empty() || title.len() > MAX_STATE_TITLE_BYTES {
        return TitleState::Plain;
    }
    rule(title)
}

/// Whether `title` currently carries a live working spinner for `kind`.
///
/// Shares the [`MAX_STATE_TITLE_BYTES`] bound and spinner prefix rules with
/// [`title_state`]. Covers both `Codex` (braille spinner frames) and `Claude`
/// (braille and half-circle `◐◑◒◓` spinner frames; Claude's idle `✳` prefix
/// returns `false`).
#[must_use]
pub fn title_shows_working_spinner(kind: PanelKind, title: &str) -> bool {
    if title.is_empty() || title.len() > MAX_STATE_TITLE_BYTES {
        return false;
    }
    match kind {
        PanelKind::Codex => codex_title_state(title) == TitleState::Working,
        PanelKind::Claude => claude_title_working_spinner(title),
        _ => false,
    }
}

/// The stable panel name extracted from a state title of `kind`, without the
/// spinner or approval prefix, so the sidebar row text stays steady across
/// frames.
#[must_use]
pub fn title_name(kind: PanelKind, title: &str) -> Option<&str> {
    match title_state(kind, title) {
        TitleState::Plain => None,
        TitleState::Working => {
            let rest = title.char_indices().nth(1).map_or("", |(index, _)| &title[index..]);
            Some(rest.strip_prefix(' ').unwrap_or(rest))
        }
        TitleState::NeedsYou => Some(
            approval_line(title)
                .unwrap_or_default()
                .rsplit(TITLE_FIELD_SEPARATOR)
                .next()
                .unwrap_or_default(),
        ),
    }
}

/// The titles of one launch of a program, and the turn that they claim.
#[derive(Clone, Debug, Default)]
pub struct TitleClaim {
    ledger: TurnLedger,
    turn: u32,
    heard: Option<TitleState>,
    plain_since_millis: Option<i64>,
    ready: bool,
}

impl TitleClaim {
    /// Whether the titles of this launch answer for the panel.
    #[must_use]
    pub fn answers(&self) -> bool {
        self.heard.is_some() && self.ledger.heard_an_event()
    }

    /// Whether an open turn is waiting for [`TITLE_SETTLE_MILLIS`] of plain
    /// title before closing.
    #[must_use]
    pub const fn pending_settle(&self) -> bool {
        self.plain_since_millis.is_some()
    }

    /// The ledger driven by the title transitions of this launch.
    #[must_use]
    pub const fn ledger(&self) -> &TurnLedger {
        &self.ledger
    }

    // A verified menu may be the first frame of a launch. The next plain
    // title must settle this wait instead of resetting it as startup.
    pub(crate) const fn confirm_visible_permission(&mut self) {
        self.ready = true;
    }

    /// Records one title state of this launch. Repeated frames of the same
    /// state do no work.
    pub fn hear(&mut self, state: TitleState, now_millis: i64) {
        if self.heard == Some(state) {
            return;
        }
        if state == TitleState::Working && !self.ready {
            // Startup spinner frames before the first ready plain title claim no
            // turn of the person.
            return;
        }
        self.heard = Some(state);
        match state {
            TitleState::Working => self.open_turn(now_millis),
            TitleState::NeedsYou => self.wait(now_millis),
            TitleState::Plain => {
                self.become_ready(now_millis);
                if self.open() {
                    self.plain_since_millis = Some(now_millis);
                }
            }
        }
    }

    /// Closes an open turn once a plain title has stood for
    /// [`TITLE_SETTLE_MILLIS`].
    pub fn settle(&mut self, now_millis: i64) -> bool {
        let Some(since) = self.plain_since_millis else {
            return false;
        };
        if now_millis.saturating_sub(since) < TITLE_SETTLE_MILLIS {
            return false;
        }
        self.plain_since_millis = None;
        if !self.open() {
            return false;
        }
        let state = if self.ledger.state == TurnState::Blocked {
            TurnState::Interrupted
        } else {
            TurnState::Finished
        };
        self.end(state, now_millis);
        true
    }

    /// Clears any pending plain-title settle timer and closes an open turn as
    /// [`TurnState::Interrupted`] when the child process exits.
    pub fn close_on_exit(&mut self, now_millis: i64) -> bool {
        let had_pending = self.plain_since_millis.take().is_some();
        if !self.open() {
            return had_pending;
        }
        self.end(TurnState::Interrupted, now_millis);
        true
    }

    fn become_ready(&mut self, now_millis: i64) {
        if self.ready {
            return;
        }
        self.ready = true;
        if self.open() {
            self.ledger.apply(&Self::event("SessionStart", None, None), now_millis);
        }
    }

    fn open_turn(&mut self, now_millis: i64) {
        self.plain_since_millis = None;
        if self.ledger.state == TurnState::Blocked {
            let prompt = self.ledger.prompt_id.clone();
            let wait = self.wait_id();
            self.ledger
                .apply(&Self::event("PostToolUse", prompt, Some(wait)), now_millis);
            return;
        }
        if self.open() {
            return;
        }
        let prompt = self.next_prompt();
        self.ledger
            .apply(&Self::event("UserPromptSubmit", Some(prompt), None), now_millis);
    }

    fn wait(&mut self, now_millis: i64) {
        self.plain_since_millis = None;
        let prompt = self.next_prompt();
        if !self.open() {
            self.ledger
                .apply(&Self::event("UserPromptSubmit", Some(prompt.clone()), None), now_millis);
        }
        let wait = self.wait_id();
        self.ledger
            .apply(&Self::event("PermissionRequest", Some(prompt), Some(wait)), now_millis);
    }

    fn end(&mut self, state: TurnState, now_millis: i64) {
        if !self.open() {
            return;
        }
        let prompt = self.ledger.prompt_id.clone();
        if self.ledger.state == TurnState::Blocked {
            let wait = self.wait_id();
            self.ledger
                .apply(&Self::event("PostToolUse", prompt.clone(), Some(wait)), now_millis);
        }
        let name = match state {
            TurnState::Failed => "StopFailure",
            TurnState::Interrupted => "Interrupt",
            _ => "Stop",
        };
        self.ledger.apply(&Self::event(name, prompt, None), now_millis);
    }

    fn next_prompt(&mut self) -> String {
        if self.open()
            && let Some(prompt) = self.ledger.prompt_id.clone()
        {
            return prompt;
        }
        self.turn = self.turn.saturating_add(1);
        format!("title-{}", self.turn)
    }

    fn wait_id(&self) -> String {
        format!("title-wait-{}", self.turn)
    }

    fn open(&self) -> bool {
        matches!(self.ledger.state, TurnState::Working | TurnState::Blocked) && !self.ledger.turn_closed
    }

    fn event(name: &str, prompt: Option<String>, tool: Option<String>) -> HookEvent {
        HookEvent {
            session_id: "title".to_owned(),
            prompt_id: prompt,
            hook_event_name: name.to_owned(),
            tool_use_id: tool,
            ..HookEvent::default()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        MAX_STATE_TITLE_BYTES, TITLE_SETTLE_MILLIS, TitleClaim, TitleState, title_name, title_reports_state,
        title_shows_working_spinner, title_state,
    };
    use crate::PanelKind;
    use crate::agent_work::TurnState;

    const SPINNER: char = '\u{280b}';

    fn spinner_title(folder: &str) -> String {
        format!("{SPINNER} {folder}")
    }

    fn ready_claim() -> TitleClaim {
        let mut claim = TitleClaim::default();
        claim.hear(TitleState::Plain, 0);
        claim
    }

    #[test]
    fn braille_spinner_and_action_required_titles_classify_cleanly() {
        for title in [
            spinner_title("work"),
            spinner_title("a folder with spaces"),
            spinner_title("[a folder in brackets]"),
            SPINNER.to_string(),
        ] {
            assert_eq!(title_state(PanelKind::Codex, &title), TitleState::Working, "{title:?}");
        }
        for title in [
            "[ . ] Action Required | Create probe file | work",
            "[ ! ] Action Required | Create a file | [work]",
            "[ ! ] Action Required",
            "[ . ] Action Required | ",
        ] {
            assert_eq!(title_state(PanelKind::Codex, title), TitleState::NeedsYou, "{title:?}");
        }
        for title in [
            "\u{2733} work",
            "work",
            "Action Required",
            "[x] Action Required | work",
            "[ . ] Action Required is what I wrote",
            "",
        ] {
            assert_eq!(title_state(PanelKind::Codex, title), TitleState::Plain, "{title:?}");
        }
    }

    #[test]
    fn title_name_extracts_steady_folder_label_and_enforces_bounds() {
        assert_eq!(title_name(PanelKind::Codex, "\u{280b} work"), Some("work"));
        assert_eq!(title_name(PanelKind::Codex, "\u{280b}"), Some(""));
        assert_eq!(
            title_name(PanelKind::Codex, "[ ! ] Action Required | Create a file | work"),
            Some("work")
        );
        assert_eq!(title_name(PanelKind::Codex, "work"), None);
        assert_eq!(title_name(PanelKind::Claude, "\u{280b} work"), None);

        let longest = format!("{SPINNER} {}", "x".repeat(MAX_STATE_TITLE_BYTES - 4));
        assert_eq!(title_state(PanelKind::Codex, &longest), TitleState::Working);
        let longer = format!("{longest} y");
        assert_eq!(title_state(PanelKind::Codex, &longer), TitleState::Plain);

        assert!(title_reports_state(PanelKind::Codex));
        for kind in [
            PanelKind::Shell,
            PanelKind::Claude,
            PanelKind::Pi,
            PanelKind::Grok,
            PanelKind::OpenCode,
            PanelKind::Agy,
            PanelKind::KiloCode,
            PanelKind::Browser,
        ] {
            assert!(!title_reports_state(kind), "{kind:?}");
        }
    }

    #[test]
    fn claim_ignores_startup_spinners_deduplicates_frames_and_settles_turns() {
        let mut startup = TitleClaim::default();
        startup.hear(TitleState::Working, 100);
        assert!(!startup.answers());
        startup.hear(TitleState::Plain, 200);
        assert!(!startup.answers());

        let mut claim = ready_claim();
        claim.hear(TitleState::Working, 10);
        let snapshot = claim.ledger().clone();
        for frame in 0..100 {
            claim.hear(TitleState::Working, 11 + frame);
            assert!(!claim.settle(11 + frame));
        }
        assert_eq!(*claim.ledger(), snapshot);

        claim.hear(TitleState::NeedsYou, 200);
        assert_eq!(claim.ledger().state, TurnState::Blocked);
        claim.hear(TitleState::Working, 250);
        assert_eq!(claim.ledger().state, TurnState::Working);

        // Brief plain title cancelled before settle window keeps the same turn open.
        claim.hear(TitleState::Plain, 300);
        assert!(claim.pending_settle());
        claim.hear(TitleState::Working, 400);
        assert!(!claim.pending_settle());
        assert!(!claim.settle(400 + TITLE_SETTLE_MILLIS));
        assert_eq!(claim.ledger().state, TurnState::Working);

        claim.hear(TitleState::Plain, 500);
        assert!(!claim.settle(500 + TITLE_SETTLE_MILLIS - 1));
        assert!(claim.settle(500 + TITLE_SETTLE_MILLIS));
        assert_eq!(claim.ledger().state, TurnState::Finished);
    }

    #[test]
    fn plain_title_after_approval_closes_turn_as_interrupted() {
        let mut claim = ready_claim();
        claim.hear(TitleState::Working, 10);
        claim.hear(TitleState::NeedsYou, 20);
        claim.hear(TitleState::Plain, 30);
        assert!(claim.settle(30 + TITLE_SETTLE_MILLIS));
        assert_eq!(claim.ledger().state, TurnState::Interrupted);
    }

    #[test]
    fn title_working_spinner_detects_claude_and_codex_spinners_without_idle_star() {
        for title in [
            "\u{25D0} Ready status check",
            "\u{25D1} Ready status check",
            "\u{25D2} Ready status check",
            "\u{25D3} Ready status check",
            "\u{280b} Ready status check",
            "\u{25D0}",
        ] {
            assert!(
                title_shows_working_spinner(PanelKind::Claude, title),
                "expected Claude spinner for {title:?}"
            );
        }
        for title in [
            "\u{2733} Ready status check",
            "Ready status check",
            "\u{25D0}nospace",
            "",
        ] {
            assert!(
                !title_shows_working_spinner(PanelKind::Claude, title),
                "expected non-spinner Claude title for {title:?}"
            );
        }
        assert!(title_shows_working_spinner(PanelKind::Codex, "\u{280b} work"));
        assert!(!title_shows_working_spinner(PanelKind::Codex, "\u{25D0} work"));
        assert!(!title_shows_working_spinner(PanelKind::Codex, "work"));
        assert!(!title_shows_working_spinner(PanelKind::Shell, "\u{25D0} work"));

        let oversized = format!("\u{25D0} {}", "x".repeat(MAX_STATE_TITLE_BYTES));
        assert!(!title_shows_working_spinner(PanelKind::Claude, &oversized));
    }
}
