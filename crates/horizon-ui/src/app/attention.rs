//! The attention state of each agent panel of the board.
//!
//! Work ledgers live in the Horizon home, so one ordered worker thread reads
//! and removes them: a frame reads only the value that the last completed read
//! published, and the screen working-indicator fallback reads only in-memory
//! terminal state. A read runs at most every [`INTERVAL`], and the worker asks
//! for a repaint only when its read differs from the previous one.

mod brief_source;
mod marks;
mod screen;
mod sent_pictures;
mod worker;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::LaneSummary;
use horizon_core::agent_work::{
    AgentBrief, AgentNotice, PanelGitFacts, PromptDetail, ReconciledPanelSession, SessionLinkedPullRequests,
    TITLE_SETTLE_MILLIS, TurnLedger, TurnState, WatchedAgentPanel, WatchedPanelGitTarget, title_reports_state,
    title_shows_working_spinner, watched_panel_git_targets,
};
use horizon_core::{Attention, AttentionBoard, AttentionTarget, PanelId, PanelKind, current_unix_millis};

use crate::theme;

pub(in crate::app) use self::brief_source::MirroredBrief;
use self::screen::{observe_claude_title, read_panel_screen, reconcile_panel_screen, screen_read_hook};
use self::worker::AttentionWorker;
use super::HorizonApp;
use super::panel_chrome::{ContextReadout, context_readouts};

/// How often the work ledgers of the agent panels are read at most.
pub(super) const INTERVAL: Duration = Duration::from_millis(500);

/// Maximum number of panels with a live hook or waiting title whose
/// conversation snapshots may be submitted to the background conversation
/// worker during one [`INTERVAL`] reconciliation poll.
const MAX_BACKGROUND_RECONCILE_PARSES_PER_POLL: usize = 8;

/// How long the quiet notice stays visible when no agent waits.
const NOTICE_DURATION: Duration = Duration::from_secs(4);

/// What the jump shortcut says when no agent panel waits for the person.
pub(in crate::app) const NOBODY_WAITS: &str = "No agent needs you.";

/// The ledgers of one read: panel id, persistent local id, and the stored
/// ledger when that launch registered one.
pub(in crate::app) type AttentionRead = Vec<(PanelId, String, Option<TurnLedger>)>;

pub(in crate::app) struct RestartSyncResult {
    pub generation: u64,
    pub target_ids: Vec<PanelId>,
    pub sessions: Vec<ReconciledPanelSession>,
    pub foreign_claude_sessions: HashSet<String>,
}

/// The attention states of the agent panels, the worker that reads their
/// ledgers, and the look of the person.
#[derive(Default)]
pub(in crate::app) struct AttentionState {
    states: AttentionBoard,
    worker: Option<AttentionWorker>,
    generation: u64,
    watched_panels: Vec<WatchedAgentPanel>,
    git_targets: Vec<WatchedPanelGitTarget>,
    git_facts: HashMap<String, PanelGitFacts>,
    linked_pull_requests: Arc<HashMap<String, SessionLinkedPullRequests>>,
    context_readouts: HashMap<String, ContextReadout>,
    briefs: HashMap<String, AgentBrief>,
    prompt_details: HashMap<String, PromptDetail>,
    agent_notices: HashMap<String, Arc<Vec<AgentNotice>>>,
    lanes: HashMap<String, Arc<LaneSummary>>,
    pending_restarts: HashSet<PanelId>,
    rebound_restarts: HashSet<PanelId>,
    indicator_checked_at: Option<Instant>,
    background_reconcile_checked_at: Option<Instant>,
    background_parses_remaining: usize,
    in_flight: bool,
    focused: Option<PanelId>,
    window_in_front: bool,
    known_panels: HashSet<String>,
    last_panel_count: usize,
    wake: Option<egui::Context>,
    version: u64,
    notice: Option<(String, Instant)>,
}

impl AttentionState {
    /// Starts tracking agent attention for `home` on one worker thread.
    pub(in crate::app) fn new(home: &Path) -> Self {
        Self {
            states: AttentionBoard::default(),
            worker: AttentionWorker::start(home),
            window_in_front: true,
            ..Self::default()
        }
    }

    /// Resets in-memory board tracking when the session/board is replaced,
    /// discarding any in-flight read from the previous board without deleting
    /// persistent work records on disk.
    pub(in crate::app) fn reset_board(&mut self) {
        self.states.retain(|_| false);
        self.states = AttentionBoard::default();
        self.generation = self.generation.wrapping_add(1);
        self.watched_panels.clear();
        self.git_targets.clear();
        self.git_facts.clear();
        self.linked_pull_requests = Arc::default();
        self.context_readouts.clear();
        self.briefs.clear();
        self.prompt_details.clear();
        self.agent_notices.clear();
        self.lanes.clear();
        self.pending_restarts.clear();
        self.rebound_restarts.clear();
        self.indicator_checked_at = None;
        self.background_reconcile_checked_at = None;
        self.in_flight = false;
        self.focused = None;
        self.known_panels.clear();
        self.last_panel_count = 0;
        self.notice = None;
        self.count_change();
        if let Some(worker) = &self.worker {
            worker.reset_cache();
        }
    }

    pub(in crate::app) fn has_pending_restart(&self, id: PanelId) -> bool {
        self.pending_restarts.contains(&id)
    }

    pub(in crate::app) fn cancel_restart(&mut self, id: PanelId) {
        self.pending_restarts.remove(&id);
        self.rebound_restarts.remove(&id);
    }

    pub(in crate::app) fn mark_rebound_restart(&mut self, id: PanelId) {
        self.pending_restarts.remove(&id);
        self.rebound_restarts.insert(id);
    }

    pub(in crate::app) fn take_rebound_restart(&mut self, id: PanelId) -> bool {
        self.rebound_restarts.remove(&id)
    }

    pub(in crate::app) fn take_still_pending_restart(&mut self, id: PanelId) -> bool {
        self.pending_restarts.remove(&id)
    }

    pub(in crate::app) fn prepare_restart(
        &mut self,
        target_ids: Vec<PanelId>,
        panels: Vec<WatchedAgentPanel>,
        wake: egui::Context,
    ) -> bool {
        let Some(worker) = &self.worker else {
            return false;
        };
        if !worker.prepare_restart(self.generation, target_ids.clone(), panels, wake) {
            return false;
        }
        self.pending_restarts.extend(target_ids);
        true
    }

    pub(in crate::app) fn take_prepared_restarts(&mut self) -> (Vec<RestartSyncResult>, Vec<PanelId>) {
        let Some(worker) = &self.worker else {
            return (Vec::new(), Vec::new());
        };
        let mut ready = Vec::new();
        loop {
            match worker.take_restart() {
                Ok(Some(result)) => {
                    if result.generation == self.generation {
                        ready.push(result);
                    }
                }
                Ok(None) => return (ready, Vec::new()),
                Err(()) => {
                    tracing::warn!("the attention worker ended while preparing a panel restart");
                    self.worker = None;
                    self.in_flight = false;
                    let fallback = self.pending_restarts.drain().collect();
                    return (ready, fallback);
                }
            }
        }
    }

    /// The current attention board snapshot across local agent panels.
    pub(in crate::app) fn board(&self) -> &AttentionBoard {
        &self.states
    }

    /// Cached worker-resolved Git branch and pull request for `panel`.
    pub(in crate::app) fn git_facts(&self, panel: &str) -> Option<&PanelGitFacts> {
        self.git_facts.get(panel)
    }

    /// Cached worker-resolved linked pull requests per open Claude panel `local_id`.
    pub(in crate::app) fn linked_pull_requests(&self) -> &Arc<HashMap<String, SessionLinkedPullRequests>> {
        &self.linked_pull_requests
    }

    #[cfg(test)]
    pub(in crate::app) fn set_linked_pull_requests_for_test(
        &mut self,
        links: HashMap<String, SessionLinkedPullRequests>,
    ) {
        self.linked_pull_requests = Arc::new(links);
    }

    /// The context readout of `panel`, when its transcript gives the context of its last request.
    pub(in crate::app) fn context_readout(&self, panel: &str) -> Option<&ContextReadout> {
        self.context_readouts.get(panel)
    }

    /// Cached worker-resolved in-memory agent brief for `panel`.
    pub(in crate::app) fn brief(&self, panel: &str) -> Option<&AgentBrief> {
        self.briefs.get(panel)
    }

    /// Cached worker-resolved in-memory prompt detail for `panel`.
    pub(in crate::app) fn prompt_detail(&self, panel: &str) -> Option<&PromptDetail> {
        self.prompt_details.get(panel)
    }

    /// The newest messages that the agent in `panel` sent to the person.
    pub(in crate::app) fn agent_notices(&self, panel: &str) -> Option<&[AgentNotice]> {
        self.agent_notices.get(panel).map(|sent| sent.as_slice())
    }

    /// The newest lane in the session log of the agent in `panel`.
    pub(in crate::app) fn logged_lane(&self, panel: &str) -> Option<&Arc<LaneSummary>> {
        self.lanes.get(panel)
    }

    /// The state of the agent panel whose local id is `panel`.
    pub(in crate::app) fn state(&self, panel: &str) -> Attention {
        self.states.state(panel)
    }

    /// When the turn of `panel` reached its state, oldest first.
    pub(in crate::app) fn since_millis(&self, panel: &str) -> i64 {
        self.states.since_millis(panel)
    }

    /// Monotonic counter incremented whenever any panel's attention changes.
    pub(in crate::app) fn version(&self) -> u64 {
        self.version
    }

    /// Whether a ledger read is currently running on the worker thread.
    pub(in crate::app) fn reads(&self) -> bool {
        self.in_flight
    }

    /// Active quiet notice text, if still before its expiry deadline.
    pub(in crate::app) fn active_notice(&self, now: Instant) -> Option<&str> {
        self.notice
            .as_ref()
            .and_then(|(text, until)| (now < *until).then_some(text.as_str()))
    }

    pub(in crate::app) fn set_notice(&mut self, message: String, until: Instant) {
        self.notice = Some((message, until));
    }

    pub(in crate::app) fn bump_version(&mut self) {
        self.count_change();
    }

    pub(in crate::app) fn wake_context(&self) -> Option<&egui::Context> {
        self.wake.as_ref()
    }

    fn count_change(&mut self) {
        self.version = self.version.wrapping_add(1);
    }
}

enum NextAttentionStep {
    Panel {
        panel: PanelId,
        attention: Attention,
        since_millis: i64,
    },
    RemoteSession {
        machine: String,
        session: String,
        attention: Attention,
        since_millis: i64,
    },
}

impl NextAttentionStep {
    const fn attention(&self) -> Attention {
        match self {
            Self::Panel { attention, .. } | Self::RemoteSession { attention, .. } => *attention,
        }
    }

    const fn since_millis(&self) -> i64 {
        match self {
            Self::Panel { since_millis, .. } | Self::RemoteSession { since_millis, .. } => *since_millis,
        }
    }

    fn order_key(&self) -> (u8, u64, &str, &str) {
        match self {
            Self::Panel { panel, .. } => (0, panel.0, "", ""),
            Self::RemoteSession { machine, session, .. } => (1, 0, machine.as_str(), session.as_str()),
        }
    }
}

impl HorizonApp {
    /// Refreshes the attention states of the agent panels on this board.
    pub(in crate::app) fn refresh_attention(&mut self, ctx: &egui::Context) {
        if self.attention.wake.is_none() {
            self.attention.wake = Some(ctx.clone());
        }
        self.apply_attention_reads(ctx);
        let now = Instant::now();
        if self.attention.notice.as_ref().is_some_and(|(_, until)| now >= *until) {
            self.attention.notice = None;
        }

        let now_millis = current_unix_millis();
        let (claims_changed, claim_moves) = self.observe_agent_claims(ctx, now_millis);
        if claims_changed {
            self.attention.count_change();
            ctx.request_repaint();
            self.note_changed_panels(claim_moves, ctx);
        }
        if self.attention.states.has_pending_settle() {
            ctx.request_repaint_after(Duration::from_millis(TITLE_SETTLE_MILLIS.cast_unsigned()));
        }

        let in_front = super::notify::window_in_front(ctx);
        let came_to_front = in_front && !self.attention.window_in_front;
        self.attention.window_in_front = in_front;
        let focus_changed = in_front && self.attention.focused != self.board.focused;
        if focus_changed {
            self.attention.focused = self.board.focused;
            if let Some(local_id) = self.focused_panel_local_id()
                && self.attention.states.note_look(&local_id, now_millis)
            {
                self.attention.count_change();
                ctx.request_repaint();
            }
        } else if came_to_front
            && let Some(local_id) = self.focused_panel_local_id()
            && self.attention.states.note_focused(&local_id, now_millis)
        {
            self.attention.count_change();
            ctx.request_repaint();
        }

        let (indicators_changed, indicator_moves) = self.observe_working_indicators(ctx, now_millis);
        if indicators_changed {
            self.attention.count_change();
            ctx.request_repaint();
            self.note_changed_panels(indicator_moves, ctx);
        }

        let (reconciled, reconciled_moves) = self.reconcile_terminal_attention(ctx, now, now_millis);
        if reconciled {
            self.attention.count_change();
            ctx.request_repaint();
            self.note_changed_panels(reconciled_moves, ctx);
        }

        let panel_count_changed = self.board.panels.len() != self.attention.last_panel_count;
        let prune_due = self
            .attention
            .indicator_checked_at
            .is_none_or(|checked| now.duration_since(checked) >= INTERVAL);
        if panel_count_changed || prune_due {
            self.attention.last_panel_count = self.board.panels.len();
            self.attention.indicator_checked_at = Some(now);
            if self.prune_closed_agent_panels() {
                self.attention.count_change();
                ctx.request_repaint();
            }
        }

        if self.attention.notice.is_some()
            && (!self.attention_targets().is_empty() || !self.unattached_waiting_machine_sessions().is_empty())
        {
            self.attention.notice = None;
        }

        self.step_first_ids(ctx);
        self.save_attention_marks();
        self.notifications.decide(self.board.workspaces.len() > 1, now, ctx);
        self.sync_attention_worker_targets(ctx);
        self.sync_push_alerts(ctx);
        self.sync_linked_pull_requests();
    }

    fn sync_attention_worker_targets(&mut self, ctx: &egui::Context) {
        let panels = self.board.watched_agent_panels();
        let git_targets = watched_panel_git_targets(&self.board);
        if panels == self.attention.watched_panels && git_targets == self.attention.git_targets {
            return;
        }
        self.attention.watched_panels.clone_from(&panels);
        self.attention.git_targets.clone_from(&git_targets);
        let mut cleared = false;
        if git_targets.is_empty()
            && (!self.attention.git_facts.is_empty()
                || !self.attention.linked_pull_requests.is_empty()
                || !self.attention.briefs.is_empty()
                || !self.attention.prompt_details.is_empty())
        {
            self.attention.git_facts.clear();
            self.attention.linked_pull_requests = Arc::default();
            self.attention.context_readouts.clear();
            self.attention.briefs.clear();
            self.attention.prompt_details.clear();
            cleared = true;
        }
        if cleared {
            self.attention.count_change();
            ctx.request_repaint();
        }
        let Some(worker) = &self.attention.worker else {
            return;
        };
        let has_targets = !panels.is_empty() || !git_targets.is_empty();
        if worker.watch(self.attention.generation, panels, git_targets, ctx.clone()) {
            self.attention.in_flight = has_targets;
        }
    }

    /// Whether any live agent panel without a hook ledger or title claim holds
    /// a screen working indicator that could expire if output stops.
    pub(in crate::app) fn has_unobserved_working_agent(&self) -> bool {
        self.board.panels.iter().any(|panel| {
            panel.kind.is_agent()
                && !self.sync.is_mirror_panel(panel.id)
                && !panel.child_exited()
                && panel.agent_status() == horizon_core::AgentStatus::Working
                && !self.attention.states.from_ledger(&panel.local_id)
                && !self.attention.states.from_title(&panel.local_id)
        })
    }

    /// Drains any completed worker read on the UI thread without blocking.
    pub(in crate::app) fn apply_attention_reads(&mut self, ctx: &egui::Context) {
        let Some(worker) = &self.attention.worker else {
            return;
        };
        let mut latest = None;
        let mut confirmed_seq: Option<u64> = None;
        loop {
            match worker.take() {
                Ok(Some(mut result)) => {
                    if result.generation == self.attention.generation {
                        self.attention.in_flight = false;
                        marks::restore_marks(&mut self.attention.states, std::mem::take(&mut result.marks));
                        if let Some(seq) = result.confirm_seq {
                            confirmed_seq = Some(confirmed_seq.map_or(seq, |prev| prev.max(seq)));
                        }
                        latest = Some(result);
                    }
                }
                Ok(None) => break,
                Err(()) => {
                    tracing::warn!("the attention worker ended; the agent panels keep the state they have");
                    self.attention.worker = None;
                    self.attention.in_flight = false;
                    break;
                }
            }
        }
        if let Some(result) = latest {
            self.apply_sent_pictures(&result.sent_pictures, ctx);
            self.attention.agent_notices = result.agent_notices;
            self.attention.lanes = result.lanes;
            if self
                .board
                .apply_polled_agent_sessions(&result.sessions, &result.foreign_claude_sessions)
            {
                self.mark_runtime_dirty();
            }
            let facts_changed = self.attention.git_facts != result.git_facts;
            if facts_changed {
                self.attention.context_readouts = context_readouts(&result.git_facts);
                self.attention.git_facts = result.git_facts;
            }
            let pr_links_changed = *self.attention.linked_pull_requests != result.linked_pull_requests;
            if pr_links_changed {
                self.attention.linked_pull_requests = Arc::new(result.linked_pull_requests);
            }
            let briefs_changed = self.attention.briefs != result.briefs;
            if briefs_changed {
                self.attention.briefs = result.briefs;
            }
            let prompt_details_changed = self.attention.prompt_details != result.prompt_details;
            if prompt_details_changed {
                self.attention.prompt_details = result.prompt_details;
            }
            let attention_changed = self.apply_attention_values(result.entries, ctx);
            if let Some(seq) = confirmed_seq {
                self.attention.states.finish_fresh_ledger_read(seq);
            }
            if facts_changed && !attention_changed {
                self.attention.count_change();
                ctx.request_repaint();
            } else if (pr_links_changed || briefs_changed || prompt_details_changed) && !attention_changed {
                ctx.request_repaint();
            }
        }
    }

    /// Applies one batch of ledger observations and requests a repaint only
    /// when at least one panel's attention state changed.
    pub(in crate::app) fn apply_attention_values(&mut self, read: AttentionRead, ctx: &egui::Context) -> bool {
        let now_millis = current_unix_millis();
        let focused = self.focused_panel_local_id_in_front(ctx);
        let mut changed = false;
        let mut moved = Vec::new();
        for (_, local_id, ledger) in read {
            let Some(ledger) = ledger else {
                continue;
            };
            let first_read = !self.attention.states.has_read_ledger(&local_id);
            let mut panel_changed = self.attention.states.observe_ledger(&local_id, &ledger, now_millis);
            if focused.as_deref() == Some(local_id.as_str()) {
                panel_changed |= self.attention.states.note_focused(&local_id, now_millis);
            }
            if panel_changed {
                changed = true;
                // A turn that ended before this run is no news; an open question is.
                if !first_read || self.attention.states.turn_state(&local_id) == TurnState::Blocked {
                    moved.push(local_id);
                }
            }
        }
        if changed {
            self.attention.count_change();
            ctx.request_repaint();
        }
        self.note_changed_panels(moved, ctx);
        changed
    }

    /// Queues desktop notifications for panels in `moved` whose visible
    /// attention state now waits while no Horizon window has desktop focus.
    fn note_changed_panels(&mut self, moved: Vec<String>, ctx: &egui::Context) {
        if moved.is_empty() {
            return;
        }
        let panels: Vec<(String, Attention)> = moved
            .into_iter()
            .filter_map(|local_id| {
                let panel = self.board.panels.iter().find(|panel| panel.local_id == local_id)?;
                let attention = self.panel_attention_of(panel);
                Some((local_id, attention))
            })
            .collect();
        self.note_attention_changes(panels, ctx);
    }

    fn observe_agent_claims(&mut self, ctx: &egui::Context, now_millis: i64) -> (bool, Vec<String>) {
        let focused = self.focused_panel_local_id_in_front(ctx);
        let mut changed = false;
        let mut moved = Vec::new();
        for panel in &self.board.panels {
            if !title_reports_state(panel.kind) || self.sync.is_mirror_panel(panel.id) {
                continue;
            }
            let is_focused = focused.as_deref() == Some(panel.local_id.as_str());
            if panel.child_exited() {
                if self
                    .attention
                    .states
                    .note_title_exit(&panel.local_id, is_focused, now_millis)
                {
                    changed = true;
                    moved.push(panel.local_id.clone());
                }
                continue;
            }
            if panel.terminal_title.is_empty() {
                if self
                    .attention
                    .states
                    .settle_title(&panel.local_id, is_focused, now_millis)
                {
                    changed = true;
                    moved.push(panel.local_id.clone());
                }
                continue;
            }
            let mut panel_changed = self.attention.states.observe_panel_title(panel, now_millis);
            if is_focused {
                panel_changed |= self.attention.states.note_focused(&panel.local_id, now_millis);
            }
            if panel_changed {
                changed = true;
                moved.push(panel.local_id.clone());
            }
        }
        (changed, moved)
    }

    fn observe_working_indicators(&mut self, ctx: &egui::Context, now_millis: i64) -> (bool, Vec<String>) {
        let focused = self.focused_panel_local_id_in_front(ctx);
        let mut changed = false;
        let mut moved = Vec::new();
        for panel in &self.board.panels {
            if !panel.kind.is_agent() || self.sync.is_mirror_panel(panel.id) {
                continue;
            }
            let is_focused = focused.as_deref() == Some(panel.local_id.as_str());
            let working = !panel.child_exited() && panel.agent_status() == horizon_core::AgentStatus::Working;
            if self
                .attention
                .states
                .observe_working(&panel.local_id, working, is_focused, now_millis)
            {
                changed = true;
                moved.push(panel.local_id.clone());
            }
        }
        (changed, moved)
    }

    fn reconcile_terminal_attention(
        &mut self,
        ctx: &egui::Context,
        now: Instant,
        now_millis: i64,
    ) -> (bool, Vec<String>) {
        let mut changed = false;
        let mut moved = Vec::new();
        let background_due = self
            .attention
            .background_reconcile_checked_at
            .is_none_or(|checked| now.duration_since(checked) >= INTERVAL);
        // A title blink is terminal output. Spend unused slots promptly so
        // repeated title-only redraws cannot outrun the background reader.
        let available = if background_due {
            MAX_BACKGROUND_RECONCILE_PARSES_PER_POLL
        } else {
            self.attention.background_parses_remaining
        };
        let mut background_parses = 0usize;
        let mut needs_background_wake = false;
        let mut read_retry = None;
        let clock = (now, now_millis);
        let mut repaint_hook = self.conversation_repaint_hook.clone();

        for panel in &mut self.board.panels {
            if !panel.kind.is_agent() || self.sync.is_mirror_panel(panel.id) || panel.child_exited() {
                continue;
            }
            let title_changed = observe_claude_title(&mut self.attention.states, panel, now_millis);
            if title_changed {
                changed = true;
                moved.push(panel.local_id.clone());
            }
            let title_wait = self.attention.states.waits_on_title(&panel.local_id);
            // Also after the screen closed the prompt: its menu can show again.
            let waits_for_permission = self.attention.states.waits_for_permission(&panel.local_id);
            if !(title_wait || self.attention.states.from_ledger(&panel.local_id))
                || !(waits_for_permission
                    || matches!(
                        self.attention.states.turn_state(&panel.local_id),
                        TurnState::Working | TurnState::Blocked
                    ))
            {
                continue;
            }
            if self.attention.states.waits_for_answer(&panel.local_id) {
                // A title that spins and the last row of a view change no document. Only this frame uses the read.
                panel.conversation().repaint_when_read();
            }
            let _ = panel.conversation_mut().poll();
            let title_working = title_shows_working_spinner(panel.kind, &panel.terminal_title);
            // The title of a working agent changes all the time. Only an open permission needs the screen then.
            let reads_screen = !title_working || waits_for_permission;
            if panel.kind.conversation_agent_kind().is_some() && !panel.conversation_is_settled() && reads_screen {
                let retries = waits_for_permission && panel.conversation().next_rebuild_delay(now).is_some();
                if (background_due || title_wait || retries) && background_parses < available {
                    let hook = repaint_hook.get_or_insert_with(|| screen_read_hook(ctx));
                    let retry = read_panel_screen(panel, &self.conversation_worker, hook, now);
                    read_retry = earliest(read_retry, retry.filter(|_| waits_for_permission));
                    background_parses += 1;
                } else {
                    needs_background_wake = true;
                }
            }
            if reconcile_panel_screen(&mut self.attention.states, panel, title_wait, title_working, clock)
                && !title_changed
            {
                changed = true;
                moved.push(panel.local_id.clone());
            }
            read_retry = earliest(read_retry, self.attention.states.title_look_wait(&panel.local_id));
        }
        if self.conversation_repaint_hook.is_none()
            && let Some(hook) = repaint_hook
        {
            self.conversation_repaint_hook = Some(hook);
        }
        if background_parses > 0 {
            if background_due {
                self.attention.background_reconcile_checked_at = Some(now);
            }
            self.attention.background_parses_remaining = available - background_parses;
        }
        if needs_background_wake {
            let remaining =
                self.attention
                    .background_reconcile_checked_at
                    .map_or(Duration::from_millis(50), |checked| {
                        INTERVAL
                            .saturating_sub(now.saturating_duration_since(checked))
                            .max(Duration::from_millis(50))
                    });
            ctx.request_repaint_after(remaining);
        }
        let states = &self.attention.states;
        let waits = [
            states.early_stop_wait(now_millis),
            states.open_prompt_wait(now_millis),
            read_retry,
        ];
        if let Some(wait) = waits.into_iter().flatten().min() {
            ctx.request_repaint_after(wait);
        }
        if let Some(worker) = &self.attention.worker
            && let Some(confirm_seq) = self.attention.states.begin_fresh_ledger_read()
        {
            let _ = worker.poll_now(self.attention.generation, confirm_seq);
        }
        (changed, moved)
    }

    fn prune_closed_agent_panels(&mut self) -> bool {
        let mut changed = false;
        let live_agents: HashSet<String> = self
            .board
            .panels
            .iter()
            .filter(|panel| panel.kind.is_agent())
            .map(|panel| panel.local_id.clone())
            .collect();
        for closed in self.attention.known_panels.difference(&live_agents) {
            if self.attention.state(closed) != Attention::Idle {
                changed = true;
            }
            self.attention.states.forget(closed);
            if let Some(worker) = &self.attention.worker {
                worker.forget(closed.clone());
            }
        }
        self.attention.known_panels = live_agents;
        self.attention
            .states
            .retain(|local_id| self.attention.known_panels.contains(local_id));
        let before_facts = self.attention.git_facts.len();
        self.attention
            .git_facts
            .retain(|local_id, _| self.attention.known_panels.contains(local_id));
        if self.attention.git_facts.len() != before_facts {
            changed = true;
        }
        changed
    }

    fn focused_panel_local_id_in_front(&self, ctx: &egui::Context) -> Option<String> {
        super::notify::window_in_front(ctx)
            .then(|| self.focused_panel_local_id())
            .flatten()
    }

    fn focused_panel_local_id(&self) -> Option<String> {
        self.board
            .focused
            .and_then(|panel| self.board.panel(panel))
            .map(|panel| panel.local_id.clone())
    }

    /// Records that the person explicitly looked at `local_id`.
    pub(in crate::app) fn note_attention_look(&mut self, local_id: &str) -> bool {
        let changed = self.attention.states.note_look(local_id, current_unix_millis());
        if changed {
            self.attention.count_change();
            if let Some(ctx) = &self.attention.wake {
                ctx.request_repaint();
            }
        }
        changed
    }

    /// Records that the person clicked or jumped to `panel`.
    pub(in crate::app) fn note_panel_attention_look(&mut self, panel: PanelId) {
        let Some(local_id) = self.board.panel(panel).map(|panel| panel.local_id.clone()) else {
            return;
        };
        let _ = self.note_attention_look(&local_id);
        let _ = self.mark_attached_panel_session_seen(panel);
    }

    /// Marks an idle agent panel unread.
    pub(in crate::app) fn mark_panel_unread(&mut self, panel: PanelId) {
        let Some(local_id) = self.board.panel(panel).map(|panel| panel.local_id.clone()) else {
            return;
        };
        if !self.attention.states.mark_unread(&local_id) {
            return;
        }
        self.attention.count_change();
        if let Some(ctx) = &self.attention.wake {
            ctx.request_repaint();
        }
    }

    /// The stored attention state of `local_id`.
    pub(in crate::app) fn panel_attention(&self, local_id: &str) -> Attention {
        self.attention.state(local_id)
    }

    /// The visible attention state of `panel`, including synced mirror panels
    /// and watched remote agent `tmux` sessions attached via `PanelKind::Ssh`.
    pub(in crate::app) fn panel_attention_of(&self, panel: &horizon_core::Panel) -> Attention {
        self.panel_attention_and_since(panel).0
    }

    /// Only a blocked turn can ask for input. A watched SSH session reports its wait outside the local ledger.
    pub(in crate::app) fn panel_waits_for_input(&self, panel: &horizon_core::Panel, attention: Attention) -> bool {
        attention == Attention::NeedsYou
            && (panel.kind == PanelKind::Ssh
                || self.attention.board().turn_state(&panel.local_id) == TurnState::Blocked)
    }

    pub(in crate::app) fn panel_attention_and_since(&self, panel: &horizon_core::Panel) -> (Attention, i64) {
        if let Some((attention, since_millis)) = self.sync.mirror_attention_and_since(panel.id) {
            return if panel.child_exited() {
                (Attention::Idle, 0)
            } else {
                (attention, since_millis)
            };
        }
        if panel.kind == PanelKind::Ssh {
            return self.watched_ssh_panel_attention(panel).unwrap_or((Attention::Idle, 0));
        }
        if !panel.kind.is_agent() || panel.child_exited() {
            return (Attention::Idle, 0);
        }
        (
            self.panel_attention(&panel.local_id),
            self.attention.since_millis(&panel.local_id),
        )
    }

    /// Waiting agent panels eligible for the jump shortcut.
    pub(in crate::app) fn attention_targets(&self) -> Vec<AttentionTarget> {
        self.board
            .panels
            .iter()
            .filter_map(|panel| {
                let (attention, since_millis) = self.panel_attention_and_since(panel);
                attention.waits().then_some(AttentionTarget {
                    panel: panel.id,
                    attention,
                    since_millis,
                })
            })
            .collect()
    }

    /// Jumps to the next waiting agent (`Needs you` before `Done`, oldest first)
    /// across open panels and unattached watched remote `tmux` sessions, or
    /// shows a quiet notice when no agent waits.
    pub(in crate::app) fn go_to_next_attention(&mut self, ctx: &egui::Context) {
        if self.attention.wake.is_none() {
            self.attention.wake = Some(ctx.clone());
        }
        let mut steps: Vec<NextAttentionStep> = self
            .attention_targets()
            .into_iter()
            .map(|target| NextAttentionStep::Panel {
                panel: target.panel,
                attention: target.attention,
                since_millis: target.since_millis,
            })
            .chain(self.unattached_waiting_machine_sessions().into_iter().map(|remote| {
                NextAttentionStep::RemoteSession {
                    machine: remote.machine,
                    session: remote.session,
                    attention: remote.attention,
                    since_millis: remote.since_millis,
                }
            }))
            .collect();

        if steps.is_empty() {
            self.attention.notice = Some((NOBODY_WAITS.to_owned(), Instant::now() + NOTICE_DURATION));
            ctx.request_repaint();
            ctx.request_repaint_after(NOTICE_DURATION);
            return;
        }

        steps.sort_by(|left, right| {
            right
                .attention()
                .rank()
                .cmp(&left.attention().rank())
                .then_with(|| left.since_millis().cmp(&right.since_millis()))
                .then_with(|| left.order_key().cmp(&right.order_key()))
        });

        let after = self
            .board
            .focused
            .and_then(|focused| {
                steps
                    .iter()
                    .position(|step| matches!(step, NextAttentionStep::Panel { panel, .. } if *panel == focused))
            })
            .map_or(0, |position| (position + 1) % steps.len().max(1));

        match &steps[after] {
            NextAttentionStep::Panel { panel, .. } => {
                let target = *panel;
                self.note_panel_attention_look(target);
                self.reveal_selected_panel(ctx, target);
            }
            NextAttentionStep::RemoteSession { machine, session, .. } => {
                let machine = machine.clone();
                let session = session.clone();
                if let Some(panel) = self.open_watched_machine_session(&machine, &session, ctx) {
                    self.note_panel_attention_look(panel);
                }
            }
        }
    }

    /// Renders a quiet status pill near the top of the canvas when the sidebar
    /// is hidden and [`Self::go_to_next_attention`] reported that no agent waits.
    pub(in crate::app) fn render_attention_notice_pill(&self, ctx: &egui::Context) {
        if self.sidebar_visible {
            return;
        }
        let Some(text) = self.attention.active_notice(Instant::now()) else {
            return;
        };
        let canvas = self.canvas_rect(ctx);
        let anchor = egui::pos2(canvas.center().x, canvas.min.y + 10.0);
        egui::Area::new(egui::Id::unique("attention_notice_pill"))
            .anchor(egui::Align2::CENTER_TOP, anchor.to_vec2())
            .interactable(false)
            .order(egui::Order::Tooltip)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(theme::PANEL_BG())
                    .stroke(egui::Stroke::new(1.0_f32, theme::BORDER_SUBTLE()))
                    .corner_radius(8)
                    .inner_margin(egui::Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.label(egui::RichText::new(text).size(12.5).color(theme::FG_SOFT()));
                    });
            });
    }
}

fn earliest(first: Option<Duration>, second: Option<Duration>) -> Option<Duration> {
    first.into_iter().chain(second).min()
}

#[cfg(test)]
pub(in crate::app) mod permission_tests;
#[cfg(test)]
mod prompt_wake_tests;
#[cfg(test)]
mod restart_tests;
#[cfg(test)]
mod test_helpers;
#[cfg(test)]
mod tests;
