//! The terminal title reports a wait. Only the live screen can identify its choices.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use horizon_conversation::{PermissionPrompt, PermissionPromptKind, PermissionPromptOption, join_codex_option_rows};
use sha2::{Digest, Sha256};

use super::{AttentionBoard, LedgerOutcome, ledger_outcome};
use crate::agent_work::{TitleClaim, TitleState, TurnState, title_state};
use crate::terminal::{PromptLook, PromptScreen};
use crate::{Panel, PanelAgentState, PanelKind, SyncTerminalHandle, Terminal, derive_agent_state};

/// Look again after this time, when a look did not settle.
const LOOK_AGAIN: Duration = Duration::from_millis(16);
/// How long a permission stays open while no look can settle. The reader holds the grid only while it parses, so
/// this is a stop for a home that cannot read its own screen, not a usual end.
const UNSETTLED_LIMIT: Duration = Duration::from_millis(500);
/// An answer from an away device waits at most this long for the grid, on the thread of the publisher.
const AWAY_LOOK_LIMIT: Duration = Duration::from_millis(50);
/// After an input at the computer, the answered menu can stay on the screen for a moment. A permission that is proved
/// on it could pass to an equal menu that comes next.
const AFTER_INPUT: Duration = Duration::from_millis(400);

#[derive(Clone, Debug, Default)]
pub(super) struct TitleSource {
    pub(super) claim: TitleClaim,
    pub(super) launch_millis: Option<i64>,
    permission: Option<TitlePermission>,
    answered: Option<[u8; 32]>,
    observed_generation: Option<(u64, u64)>,
    occupied_generation: Option<(u64, u64)>,
    /// The first look at new output that did not settle. A settled look clears it.
    unsettled_since: Option<Instant>,
    /// No new permission before this time, see [`AFTER_INPUT`].
    quiet_until: Option<Instant>,
    look_wait: Option<Duration>,
}

/// One home-owned permission. All copies, including older catalog snapshots
/// and local buttons, compete for the same single decision.
#[derive(Clone, Debug)]
pub struct TitlePermission {
    terminal_id: u64,
    /// The counted inputs of the process when its menu was proved. Each answer to a menu is a counted input, so a
    /// later count can belong to a later menu.
    inputs: u64,
    screen: [u8; 32],
    pub(crate) refusal: u8,
    id: Arc<str>,
    fingerprint: [u8; 32],
    taken: Arc<AtomicBool>,
}

/// What the home did with an answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TitleAnswer {
    Sent,
    /// The request is over, or the home could not see that it is still open. No key went out.
    Stale,
    /// The process takes no input.
    NoProcess,
}

/// The menu of one settled look.
#[derive(Clone, Copy, Debug)]
pub(super) struct Proof {
    refusal: u8,
    fingerprint: [u8; 32],
    inputs: u64,
    screen: [u8; 32],
}

#[cfg(test)]
impl Proof {
    pub(super) fn for_test(fingerprint: [u8; 32]) -> Self {
        Self {
            refusal: b'3',
            fingerprint,
            inputs: 0,
            screen: [0; 32],
        }
    }
}

impl TitlePermission {
    /// A permission for the menu that `terminal` shows now.
    #[cfg(test)]
    pub(crate) fn on_screen(terminal: &Terminal, refusal: u8) -> Self {
        let PromptLook::Shown(screen) = terminal.prompt_look() else {
            panic!("no rows");
        };
        let (id, inputs) = terminal.prompt_inputs();
        let proof = Proof {
            refusal,
            fingerprint: [0; 32],
            inputs,
            screen: digest(&screen).expect("the title waits"),
        };
        Self::new(id, proof)
    }

    pub(crate) const PREFIX: &'static str = "screen:";

    fn new(terminal_id: u64, proof: Proof) -> Self {
        Self {
            terminal_id,
            inputs: proof.inputs,
            screen: proof.screen,
            refusal: proof.refusal,
            id: format!("{}{}", Self::PREFIX, uuid::Uuid::new_v4().simple()).into(),
            fingerprint: proof.fingerprint,
            taken: Arc::default(),
        }
    }

    /// The ID travels instead of the decision keys or screen text.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// Whether the request can still take an answer. The screen can have new output that the home did not look at:
    /// each answer looks for itself.
    #[must_use]
    pub fn is_current(&self, terminal: &Terminal) -> bool {
        self.is_open(terminal.prompt_inputs())
    }

    pub(crate) fn is_open(&self, inputs: (u64, u64)) -> bool {
        self.has_inputs(inputs) && !self.taken.load(Ordering::Acquire)
    }

    fn has_inputs(&self, inputs: (u64, u64)) -> bool {
        (self.terminal_id, self.inputs) == inputs
    }

    pub(super) fn take(&self, id: &str) -> bool {
        self.id() == id && !self.taken.swap(true, Ordering::AcqRel)
    }

    /// Send the single key of a choice that a person made at this computer. Returns whether the key went out.
    /// The window calls this, so it looks one time and never waits for the grid. A miss leaves the request open.
    #[must_use]
    pub fn answer_local(&self, id: &str, key: u8, terminal: &Terminal) -> bool {
        self.answer(id, &terminal.sync_handle(), Duration::ZERO, |inputs| {
            send_local(terminal, inputs, key)
        }) == TitleAnswer::Sent
    }

    /// Send the single key of a choice that arrived from an away device.
    pub(crate) fn answer_remote(&self, id: &str, key: u8, terminal: &SyncTerminalHandle) -> TitleAnswer {
        self.answer(id, terminal, AWAY_LOOK_LIMIT, |inputs| {
            terminal.write_input_if_untouched(inputs, &[key]).is_some()
        })
    }

    /// Look at the live screen and send the key only when it still shows the proved menu. `send` writes only while the
    /// process has the given count of inputs, so no other input can go between the look and the key.
    fn answer(
        &self,
        id: &str,
        terminal: &SyncTerminalHandle,
        limit: Duration,
        send: impl FnOnce(u64) -> bool,
    ) -> TitleAnswer {
        if self.id() != id || !self.is_open(terminal.prompt_inputs()) {
            return TitleAnswer::Stale;
        }
        let PromptLook::Shown(screen) = terminal.prompt_look(limit) else {
            return TitleAnswer::Stale;
        };
        if digest(&screen) != Some(self.screen) || !self.take(id) {
            return TitleAnswer::Stale;
        }
        if send(self.inputs) {
            return TitleAnswer::Sent;
        }
        if self.has_inputs(terminal.prompt_inputs()) {
            return TitleAnswer::NoProcess;
        }
        // Another input was faster. This request took no answer, so an equal menu that follows is a new request.
        self.taken.store(false, Ordering::Release);
        TitleAnswer::Stale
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
        self.unsettled_since = None;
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
        self.quiet_until = None;
        self.look_wait = None;
    }

    fn observe_departure(&mut self, terminal: &Terminal) {
        let generation = terminal.prompt_generation();
        if self.occupied_generation == Some(generation) {
            return;
        }
        let PromptLook::Shown(screen) = terminal.prompt_look() else {
            return;
        };
        if generation != terminal.prompt_generation() {
            return;
        }
        if screen
            .rows
            .iter()
            .any(|row| [COMMAND, EDIT, CONFIRM, FOOTER].iter().any(|part| row.contains(part)))
        {
            self.occupied_generation = Some(generation);
        } else {
            self.answered = None;
            self.occupied_generation = None;
        }
    }

    pub(super) fn observe(&mut self, generation: (u64, u64), proof: Option<Proof>) -> bool {
        let changed = self.withdraw();
        self.observed_generation = Some(generation);
        let Some(proof) = proof else {
            return changed;
        };
        self.claim.confirm_visible_permission();
        // Redrawing the title, cursor or same command cannot grant a second
        // answer while the previous menu remains on the screen.
        if self.answered == Some(proof.fingerprint) {
            return changed;
        }
        self.permission = Some(TitlePermission::new(generation.0, proof));
        true
    }

    /// End a request that the computer answered itself. A new permission needs new output after a short time.
    fn end_by_input(&mut self, generation: (u64, u64), now: Instant) {
        self.withdraw();
        self.observed_generation = Some(generation);
        self.quiet_until = Some(now + AFTER_INPUT);
    }

    /// Look at new output while a permission is open. Returns whether the permission is over, or `None` when this look
    /// must prove the screen again.
    ///
    /// Codex blinks its title each second and can draw the same menu again. Each answer to a menu is an input to the
    /// process, so the same text on the same grid without an input is the same request. A second request with the same
    /// command comes only after an input, and that gives a new ID.
    fn look_at_open(&mut self, terminal: &Terminal, generation: (u64, u64), now: Instant) -> Option<bool> {
        let permission = self.permission.as_ref()?;
        if permission.taken.load(Ordering::Acquire) {
            return None;
        }
        // First the inputs: they also end a request on a screen that nobody can read now.
        if !permission.has_inputs(terminal.prompt_inputs()) {
            self.end_by_input(generation, now);
            return Some(true);
        }
        if self.observed_generation == Some(generation) {
            return Some(false);
        }
        let look = terminal.prompt_look();
        // An answer always goes out before the menu that follows it, so the rows of this look can be the next menu.
        let over = self.settle(&look, terminal.prompt_inputs(), generation, now)?;
        if !over && generation != terminal.prompt_generation() {
            self.look_wait = Some(LOOK_AGAIN);
        }
        Some(over)
    }

    /// Use one look at the open permission. `inputs` was read after the look, and `generation` before it.
    fn settle(&mut self, look: &PromptLook, inputs: (u64, u64), generation: (u64, u64), now: Instant) -> Option<bool> {
        let permission = self.permission.as_ref()?;
        if !permission.has_inputs(inputs) {
            self.end_by_input(generation, now);
            return Some(true);
        }
        match look {
            PromptLook::Busy => {
                self.look_wait = Some(LOOK_AGAIN);
                let since = *self.unsettled_since.get_or_insert(now);
                Some(now.saturating_duration_since(since) >= UNSETTLED_LIMIT && self.withdraw())
            }
            PromptLook::Shown(screen) if digest(screen) == Some(permission.screen) => {
                self.unsettled_since = None;
                self.observed_generation = Some(generation);
                Some(false)
            }
            PromptLook::Unreadable | PromptLook::Shown(_) => None,
        }
    }

    /// Look for the menu of `prompt`, which the reader recognized, on the live screen. `generation` was read before.
    fn prove(&mut self, terminal: &Terminal, generation: (u64, u64), prompt: Option<&PermissionPrompt>) -> bool {
        let mut proof = None;
        // Read before the rows, so an answer to the menu in these rows is always a later input.
        let (_, inputs) = terminal.prompt_inputs();
        if let Some(prompt) = prompt
            && let Some((refusal, fingerprint)) = menu(prompt)
        {
            let screen = match terminal.prompt_look() {
                PromptLook::Shown(screen) => screen,
                PromptLook::Busy => {
                    self.look_wait = Some(LOOK_AGAIN);
                    return self.withdraw();
                }
                PromptLook::Unreadable => return self.withdraw(),
            };
            if shows(prompt, &screen) {
                proof = digest(&screen).map(|screen| Proof {
                    refusal,
                    fingerprint,
                    inputs,
                    screen,
                });
            }
        }
        if generation != terminal.prompt_generation() {
            self.look_wait = Some(LOOK_AGAIN);
            return self.withdraw();
        }
        self.observe(generation, proof)
    }

    /// Whether the process had an input a moment ago. Asks for a look at the end of that time.
    fn waits_after_input(&mut self, now: Instant) -> bool {
        let left = self
            .quiet_until
            .map(|until| until.saturating_duration_since(now))
            .filter(|left| !left.is_zero());
        if left.is_none() {
            self.quiet_until = None;
        } else {
            self.look_wait = left;
        }
        left.is_some()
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

/// The key of a click at the home. It goes out only if no other input was counted after `inputs`.
fn send_local(terminal: &Terminal, inputs: u64, key: u8) -> bool {
    terminal.write_input_if_untouched(inputs, &[key])
}

/// One menu on one grid. The first characters of the title blink. No digest when the title does not wait for a person.
fn digest(screen: &PromptScreen) -> Option<[u8; 32]> {
    if title_state(PanelKind::Codex, &screen.title) != TitleState::NeedsYou {
        return None;
    }
    let mut hash = Sha256::new();
    hash.update(screen.rows.len().to_be_bytes());
    hash.update(screen.columns.to_be_bytes());
    hash.update(screen.title.get(5..)?.as_bytes());
    for row in &screen.rows {
        hash.update([0]);
        hash.update(row.as_bytes());
    }
    Some(hash.finalize().into())
}

/// Whether the menu of `prompt` ends the live screen, and the screen shows its whole command.
///
/// The reader can recognize a permission in a longer tail. The options and the footer must be the last rows here, and
/// the rows of an option that Codex cut must give exactly the label of the reader.
fn shows(prompt: &PermissionPrompt, screen: &PromptScreen) -> bool {
    let mut rows = screen.rows.iter().rev().map(|row| row.trim_end());
    let command = prompt.code.as_ref().map_or("", |code| code.text.as_str());
    if rows.find(|row| !row.is_empty()).map(str::trim) != Some(FOOTER)
        || !prompt
            .options
            .iter()
            .rev()
            .all(|option| shows_option(option, &mut rows, screen.columns, command))
    {
        return false;
    }
    let mut lines = rows.map(str::trim).filter(|line| !line.is_empty());
    let mut body = false;
    while let Some(line) = lines.next() {
        if line == prompt.title {
            // A second heading above can belong to the same command. The reader saw only one of the two.
            return body && lines.all(|line| line != prompt.title);
        }
        // Codex puts this row in place of the end of a command that has no room.
        if line.starts_with("[… ") && line.contains(" lines]") {
            return false;
        }
        body |= match prompt.kind {
            PermissionPromptKind::Command => line.starts_with("$ "),
            PermissionPromptKind::Edit => line.starts_with(['+', '-']) || line.starts_with("@@ "),
            _ => return false,
        };
    }
    false
}

/// Whether the next rows, from the bottom to the top, are `option`. Takes these rows from `rows`.
fn shows_option<'a>(
    option: &PermissionPromptOption,
    rows: &mut impl Iterator<Item = &'a str>,
    columns: usize,
    command: &str,
) -> bool {
    let mut cut: Vec<&str> = rows.find(|row| !row.is_empty()).into_iter().collect();
    // Only a later row of an option starts with this many spaces. It stands directly below the row before it.
    while cut.last().is_some_and(|row| row.starts_with("     ")) {
        let Some(above) = rows.next() else {
            return false;
        };
        cut.push(above);
    }
    cut.reverse();
    join_codex_option_rows(&cut, columns, command).is_some_and(|text| {
        text.trim_start()
            .trim_start_matches(['›', '❯'])
            .trim_start()
            .split_once(". ")
            == Some((option.key.as_str(), option.label.as_str()))
    })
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

    /// After which time the open wait of `panel` needs a new look at its screen, because the last one did not settle.
    #[must_use]
    pub fn title_look_wait(&self, panel: &str) -> Option<Duration> {
        self.panels.get(panel)?.title.look_wait
    }

    /// Reconcile the title with the existing off-thread reader. Output can
    /// change during this function, so both delivery paths look again.
    pub fn reconcile_title_screen(&mut self, panel: &Panel, now: Instant) -> bool {
        let waits = self.waits_on_title(&panel.local_id);
        let Some(held) = self.panels.get_mut(&panel.local_id) else {
            return false;
        };
        let title = &mut held.title;
        title.look_wait = None;
        if !waits {
            return false;
        }
        let Some(terminal) = panel.terminal() else {
            return title.withdraw();
        };
        let generation = terminal.prompt_generation();
        let source = panel.conversation();
        if title_state(panel.kind, &panel.terminal_title) != TitleState::NeedsYou || title.claim.pending_settle() {
            return title.withdraw();
        }
        if let Some(over) = title.look_at_open(terminal, generation, now) {
            return over;
        }
        if title.observed_generation == Some(generation) {
            return false;
        }
        if title.waits_after_input(now) || !source.is_settled(terminal) {
            return title.withdraw();
        }
        let doc = source.current();
        let open = matches!(
            derive_agent_state(doc.as_deref(), source.process_life(), source.is_alternate_screen()),
            PanelAgentState::PermissionOpen(_)
        );
        let prompt = doc.as_ref().and_then(|doc| doc.permission_prompt.as_ref());
        title.prove(terminal, generation, prompt.filter(|_| open))
    }
}

#[cfg(test)]
mod tests;
