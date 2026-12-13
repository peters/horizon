//! The terminal title reports a wait. Only the live screen can identify its choices.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use horizon_conversation::{PermissionPrompt, PermissionPromptKind};
use sha2::{Digest, Sha256};

use super::{AttentionBoard, LedgerOutcome, ledger_outcome};
use crate::agent_work::{TitleClaim, TitleState, TurnState, title_state};
use crate::{Panel, PanelAgentState, Terminal, derive_agent_state};

#[derive(Clone, Debug, Default)]
pub(super) struct TitleSource {
    pub(super) claim: TitleClaim,
    pub(super) launch_millis: Option<i64>,
    permission: Option<TitlePermission>,
    answered: Option<[u8; 32]>,
    observed_generation: Option<(u64, u64)>,
    occupied_generation: Option<(u64, u64)>,
    screen: Option<Screen>,
}

/// One home-owned permission. All copies, including older catalog snapshots
/// and local buttons, compete for the same single decision.
#[derive(Clone, Debug)]
pub struct TitlePermission {
    terminal_id: u64,
    generation: Arc<AtomicU64>,
    pub(crate) refusal: u8,
    id: Arc<str>,
    fingerprint: [u8; 32],
    taken: Arc<AtomicBool>,
}

impl TitlePermission {
    pub(crate) const PREFIX: &'static str = "screen:";

    pub(crate) fn new((terminal_id, generation): (u64, u64), refusal: u8, fingerprint: [u8; 32]) -> Self {
        Self {
            terminal_id,
            generation: Arc::new(AtomicU64::new(generation)),
            refusal,
            id: format!("{}{}", Self::PREFIX, uuid::Uuid::new_v4().simple()).into(),
            fingerprint,
            taken: Arc::default(),
        }
    }

    /// The ID travels instead of the decision keys or screen text.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    #[must_use]
    pub fn is_current(&self, terminal: &Terminal) -> bool {
        self.matches(terminal.prompt_generation())
    }

    pub(crate) fn matches(&self, (terminal_id, generation): (u64, u64)) -> bool {
        self.terminal_id == terminal_id
            && self.generation.load(Ordering::Acquire) == generation
            && !self.taken.load(Ordering::Acquire)
    }

    /// Claim this decision immediately before writing its single digit.
    #[must_use]
    pub fn take_local(&self, id: &str, terminal: &Terminal) -> bool {
        self.take(id, terminal.prompt_generation())
    }

    pub(crate) fn take(&self, id: &str, generation: (u64, u64)) -> bool {
        self.id() == id && self.matches(generation) && !self.taken.swap(true, Ordering::AcqRel)
    }
}

impl TitleSource {
    pub(super) fn outcome(&self) -> LedgerOutcome {
        LedgerOutcome {
            blocked_cause: None,
            blocked_kind: None,
            ..ledger_outcome(self.claim.ledger())
        }
    }

    pub(super) fn withdraw(&mut self) -> bool {
        self.observed_generation = None;
        self.screen = None;
        let Some(old) = self.permission.take() else {
            return false;
        };
        if old.taken.swap(true, Ordering::AcqRel) {
            self.answered = Some(old.fingerprint);
        }
        true
    }

    pub(super) fn close(&mut self) {
        self.withdraw();
        self.answered = None;
        self.occupied_generation = None;
    }

    fn observe_departure(&mut self, terminal: &Terminal) {
        let generation = terminal.prompt_generation();
        if self.occupied_generation == Some(generation) {
            return;
        }
        let Some(rows) = terminal.try_prompt_rows() else {
            return;
        };
        if generation != terminal.prompt_generation() {
            return;
        }
        if rows
            .iter()
            .any(|row| [COMMAND, EDIT, CONFIRM, FOOTER].iter().any(|part| row.contains(part)))
        {
            self.occupied_generation = Some(generation);
        } else {
            self.answered = None;
            self.occupied_generation = None;
        }
    }

    pub(super) fn observe(&mut self, generation: (u64, u64), proof: Option<(u8, [u8; 32])>) -> bool {
        let changed = self.withdraw();
        self.observed_generation = Some(generation);
        let Some((refusal, fingerprint)) = proof else {
            return changed;
        };
        self.claim.confirm_visible_permission();
        // Redrawing the title, cursor or same command cannot grant a second
        // answer while the previous menu remains on the screen.
        if self.answered == Some(fingerprint) {
            return changed;
        }
        self.permission = Some(TitlePermission::new(generation, refusal, fingerprint));
        true
    }
}

const COMMAND: &str = "Would you like to run the following command?";
const EDIT: &str = "Would you like to make the following edits?";
const CONFIRM: &str = "Yes, proceed (y)";
const FOOTER: &str = "Press enter to confirm or esc to cancel";

fn menu(prompt: &PermissionPrompt) -> Option<(u8, [u8; 32])> {
    let code = prompt.code.as_ref()?;
    if code.truncated || code.text.trim().is_empty() {
        return None;
    }
    let heading = match prompt.kind {
        PermissionPromptKind::Command => COMMAND,
        PermissionPromptKind::Edit => EDIT,
        _ => return None,
    };
    let (first, last, refusal) = match prompt.options.as_slice() {
        [first, last] => (first, last, b'2'),
        [first, middle, last]
            if middle.key == "2"
                && middle.send_bytes == b"2"
                && middle.label.starts_with("Yes, and don't ask again ")
                && middle.label.ends_with(" (p)") =>
        {
            (first, last, b'3')
        }
        _ => return None,
    };
    if prompt.title != heading
        || first.label != CONFIRM
        || first.key != "1"
        || first.send_bytes != b"1"
        || last.label != "No, and tell Codex what to do differently (esc)"
        || last.key.as_bytes() != [refusal]
        || last.send_bytes != [refusal]
    {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(heading);
    hash.update(code.text.as_bytes());
    Some((refusal, hash.finalize().into()))
}

#[derive(Clone, Debug)]
struct Screen {
    blink: bool,
    digest: [u8; 32],
}

impl Screen {
    fn read(terminal: &Terminal, title: &str, rows: &[String]) -> Option<Self> {
        let mut hash = Sha256::new();
        hash.update(terminal.rows().to_be_bytes());
        hash.update(terminal.cols().to_be_bytes());
        hash.update(title.get(5..)?.as_bytes());
        for row in rows {
            hash.update([0]);
            hash.update(row.as_bytes());
        }
        Some(Self {
            blink: title.starts_with("[ . ]"),
            digest: hash.finalize().into(),
        })
    }

    // The reader can recognize a permission in a longer tail. Require the
    // options and footer to end the actual live screen without extra rows.
    fn shows(prompt: &PermissionPrompt, rows: &[String]) -> bool {
        let mut lines = rows.iter().rev().map(|line| line.trim()).filter(|s| !s.is_empty());
        if lines.next() != Some(FOOTER) {
            return false;
        }
        for option in prompt.options.iter().rev() {
            let Some(line) = lines.next() else {
                return false;
            };
            let actual = line.trim_start_matches(['›', '❯']).trim_start().split_once(". ");
            if actual != Some((option.key.as_str(), option.label.as_str())) {
                return false;
            }
        }
        let mut body = false;
        for line in lines {
            if line == prompt.title {
                return body;
            }
            body |= match prompt.kind {
                PermissionPromptKind::Command => line.starts_with("$ "),
                PermissionPromptKind::Edit => line.starts_with(['+', '-']) || line.starts_with("@@ "),
                _ => return false,
            };
        }
        false
    }
}

impl AttentionBoard {
    /// A change in the title alone never rearms an answered menu.
    pub fn observe_panel_title(&mut self, panel: &Panel, now_millis: i64) -> bool {
        let state = title_state(panel.kind, &panel.terminal_title);
        let changed = self.observe_title(&panel.local_id, panel.launched_at_millis, state, now_millis);
        if state != TitleState::NeedsYou
            && let Some(held) = self.panels.get_mut(&panel.local_id)
            && held.title.answered.is_some()
            && held.state != TurnState::Blocked
            && !held.title.claim.pending_settle()
            && let Some(terminal) = panel.terminal()
        {
            held.title.observe_departure(terminal);
        }
        changed
    }

    /// A title by itself has no reply or approval action.
    #[must_use]
    pub fn waits_on_title(&self, panel: &str) -> bool {
        self.panels
            .get(panel)
            .is_some_and(|held| !held.hooked && held.state == TurnState::Blocked && held.title.claim.answers())
    }

    /// The current unconsumed decision for an unhooked wait.
    #[must_use]
    pub fn title_permission(&self, panel: &str) -> Option<&TitlePermission> {
        let permission = self.panels.get(panel)?.title.permission.as_ref()?;
        (!permission.taken.load(Ordering::Acquire)).then_some(permission)
    }

    /// Reconcile the title with the existing off-thread reader. Output can
    /// change during this function, so both delivery paths check it again.
    pub fn reconcile_title_screen(&mut self, panel: &Panel) -> bool {
        if !self.waits_on_title(&panel.local_id) {
            return false;
        }
        let Some(held) = self.panels.get_mut(&panel.local_id) else {
            return false;
        };
        let title = &mut held.title;
        let Some(terminal) = panel.terminal() else {
            return title.withdraw();
        };
        let generation = terminal.prompt_generation();
        let source = panel.conversation();
        if title_state(panel.kind, &panel.terminal_title) != TitleState::NeedsYou || title.claim.pending_settle() {
            return title.withdraw();
        }
        if title.observed_generation == Some(generation) {
            return false;
        }
        // An OSC title blink wakes the PTY even when no cells changed.
        // Only a previously proved menu and an identical live grid can
        // keep its ID. A blink cannot create or rearm a decision.
        if let (Some(permission), Some(previous)) = (&title.permission, &mut title.screen)
            && permission.terminal_id == generation.0
            && !permission.taken.load(Ordering::Acquire)
            && previous.blink != panel.terminal_title.starts_with("[ . ]")
            && let Some(rows) = terminal.try_prompt_rows()
            && let Some(next) = Screen::read(terminal, &panel.terminal_title, &rows)
            && previous.digest == next.digest
            && generation == terminal.prompt_generation()
        {
            *previous = next;
            permission.generation.store(generation.1, Ordering::Release);
            title.observed_generation = Some(generation);
            return false;
        }
        if !source.is_settled(terminal) {
            return title.withdraw();
        }
        let doc = source.current();
        let mut screen = None;
        let mut proof = None;
        if let PanelAgentState::PermissionOpen(_) =
            derive_agent_state(doc.as_deref(), source.process_life(), source.is_alternate_screen())
            && let Some(prompt) = doc.as_ref().and_then(|d| d.permission_prompt.as_ref())
            && let Some(choices) = menu(prompt)
        {
            let Some(rows) = terminal.try_prompt_rows() else {
                return title.withdraw();
            };
            if Screen::shows(prompt, &rows) {
                screen = Screen::read(terminal, &panel.terminal_title, &rows);
                proof = Some(choices);
            }
        }
        if generation != terminal.prompt_generation() {
            return title.withdraw();
        }
        let changed = title.observe(generation, proof);
        title.screen = screen;
        changed
    }
}
