//! The attention state of each agent panel of the board.
//!
//! Work ledgers live in the Horizon home, so one ordered worker thread reads
//! and removes them: a frame reads only the value that the last completed read
//! published, and the screen working-indicator fallback reads only in-memory
//! terminal state. A read runs at most every [`INTERVAL`], and the worker asks
//! for a repaint only when its read differs from the previous one.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, TryRecvError, channel};
use std::time::{Duration, Instant};

use horizon_core::agent_work::{
    ReconciledPanelSession, TITLE_SETTLE_MILLIS, TurnLedger, WatchedAgentPanel, WorkStore, poll_watched_agent_panels,
    title_reports_state, title_state, user_home_for_horizon_root,
};
use horizon_core::{Attention, AttentionBoard, AttentionTarget, PanelId, current_unix_millis};

use crate::theme;

use super::HorizonApp;

/// How often the work ledgers of the agent panels are read at most.
const INTERVAL: Duration = Duration::from_millis(500);

/// How long the quiet notice stays visible when no agent waits.
const NOTICE_DURATION: Duration = Duration::from_secs(4);

/// What the jump shortcut says when no agent panel waits for the person.
pub(in crate::app) const NOBODY_WAITS: &str = "No agent needs you.";

/// The ledgers of one read: panel id, persistent local id, and the stored
/// ledger when that launch registered one.
pub(in crate::app) type AttentionRead = Vec<(PanelId, String, Option<TurnLedger>)>;

enum AttentionJob {
    Watch {
        generation: u64,
        panels: Vec<WatchedAgentPanel>,
        wake: egui::Context,
    },
    PrepareRestart {
        generation: u64,
        target_ids: Vec<PanelId>,
        panels: Vec<WatchedAgentPanel>,
        wake: egui::Context,
    },
    Forget(String),
    ResetCache,
}

struct AttentionResult {
    generation: u64,
    entries: AttentionRead,
    sessions: Vec<ReconciledPanelSession>,
    foreign_claude_sessions: HashSet<String>,
}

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
    pending_restarts: HashSet<PanelId>,
    rebound_restarts: HashSet<PanelId>,
    indicator_checked_at: Option<Instant>,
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
        self.states = AttentionBoard::default();
        self.generation = self.generation.wrapping_add(1);
        self.watched_panels.clear();
        self.pending_restarts.clear();
        self.rebound_restarts.clear();
        self.indicator_checked_at = None;
        self.in_flight = false;
        self.focused = None;
        self.known_panels.clear();
        self.last_panel_count = 0;
        self.notice = None;
        self.count_change();
        if let Some(worker) = &self.worker {
            let _ = worker.jobs.send(AttentionJob::ResetCache);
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

    /// Whether any title-tracked panel currently has an unsettled plain title.
    #[cfg(test)]
    pub(in crate::app) fn has_pending_settle(&self) -> bool {
        self.states.has_pending_settle()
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

    fn count_change(&mut self) {
        self.version = self.version.wrapping_add(1);
    }
}

struct AttentionWorker {
    jobs: Sender<AttentionJob>,
    reads: Receiver<AttentionResult>,
    restarts: Receiver<RestartSyncResult>,
}

impl AttentionWorker {
    fn start(home: &Path) -> Option<Self> {
        let store = WorkStore::new(home);
        let user_home = user_home_for_horizon_root(home);
        let (jobs, received) = channel::<AttentionJob>();
        let (reads, read) = channel::<AttentionResult>();
        let (restart_tx, restarts) = channel::<RestartSyncResult>();
        let spawned = std::thread::Builder::new()
            .name("agent-attention".into())
            .spawn(move || run_worker(&store, user_home.as_deref(), &received, &reads, &restart_tx));
        match spawned {
            Ok(_) => Some(Self {
                jobs,
                reads: read,
                restarts,
            }),
            Err(error) => {
                tracing::warn!(%error, "the attention read of the agent panels runs on no worker");
                None
            }
        }
    }

    fn watch(&self, generation: u64, panels: Vec<WatchedAgentPanel>, wake: egui::Context) -> bool {
        self.jobs
            .send(AttentionJob::Watch {
                generation,
                panels,
                wake,
            })
            .is_ok()
    }

    fn prepare_restart(
        &self,
        generation: u64,
        target_ids: Vec<PanelId>,
        panels: Vec<WatchedAgentPanel>,
        wake: egui::Context,
    ) -> bool {
        self.jobs
            .send(AttentionJob::PrepareRestart {
                generation,
                target_ids,
                panels,
                wake,
            })
            .is_ok()
    }

    fn forget(&self, local_id: String) {
        let _ = self.jobs.send(AttentionJob::Forget(local_id));
    }

    fn take(&self) -> Result<Option<AttentionResult>, ()> {
        match self.reads.try_recv() {
            Ok(read) => Ok(Some(read)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        }
    }

    fn take_restart(&self) -> Result<Option<RestartSyncResult>, ()> {
        match self.restarts.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(TryRecvError::Disconnected) => Err(()),
        }
    }
}

struct WatchedBoard {
    generation: u64,
    panels: Vec<WatchedAgentPanel>,
    wake: egui::Context,
}

#[derive(Default)]
struct WorkerCache {
    ledgers: HashMap<String, Option<(String, TurnLedger)>>,
    session_ids: Vec<(String, String)>,
    foreign_claude_sessions: HashSet<String>,
}

fn poll_watched(
    store: &WorkStore,
    user_home: Option<&Path>,
    watched: &WatchedBoard,
    cache: &mut WorkerCache,
    reads: &Sender<AttentionResult>,
    force_reply: bool,
) -> bool {
    let poll = poll_watched_agent_panels(store, user_home, &watched.panels);
    let session_ids: Vec<(String, String)> = poll
        .sessions
        .iter()
        .map(|entry| (entry.local_id.clone(), entry.session_id.clone()))
        .collect();
    let differed = poll.raw_records.len() != cache.ledgers.len()
        || poll
            .raw_records
            .iter()
            .any(|(local_id, record)| cache.ledgers.get(local_id) != Some(record))
        || session_ids != cache.session_ids
        || poll.foreign_claude_sessions != cache.foreign_claude_sessions;
    cache.ledgers.clear();
    for (local_id, record) in poll.raw_records {
        cache.ledgers.insert(local_id, record);
    }
    cache.session_ids = session_ids;
    cache.foreign_claude_sessions.clone_from(&poll.foreign_claude_sessions);
    if differed || force_reply {
        if reads
            .send(AttentionResult {
                generation: watched.generation,
                entries: poll.entries,
                sessions: poll.sessions,
                foreign_claude_sessions: poll.foreign_claude_sessions,
            })
            .is_err()
        {
            return false;
        }
        if differed {
            watched.wake.request_repaint();
        }
    }
    true
}

fn handle_prepare_restart(
    store: &WorkStore,
    user_home: Option<&Path>,
    generation: u64,
    target_ids: Vec<PanelId>,
    panels: &[WatchedAgentPanel],
    wake: &egui::Context,
    restart_tx: &Sender<RestartSyncResult>,
) -> bool {
    let poll = poll_watched_agent_panels(store, user_home, panels);
    if restart_tx
        .send(RestartSyncResult {
            generation,
            target_ids,
            sessions: poll.sessions,
            foreign_claude_sessions: poll.foreign_claude_sessions,
        })
        .is_err()
    {
        return false;
    }
    wake.request_repaint();
    true
}

fn run_worker(
    store: &WorkStore,
    user_home: Option<&Path>,
    received: &Receiver<AttentionJob>,
    reads: &Sender<AttentionResult>,
    restart_tx: &Sender<RestartSyncResult>,
) {
    let user_home: Option<PathBuf> = user_home.map(Path::to_path_buf);
    let mut cache = WorkerCache::default();
    let mut watched: Option<WatchedBoard> = None;
    loop {
        let next_job = if watched.as_ref().is_some_and(|board| !board.panels.is_empty()) {
            match received.recv_timeout(INTERVAL) {
                Ok(job) => Some(job),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            let Ok(job) = received.recv() else {
                return;
            };
            Some(job)
        };

        match next_job {
            Some(AttentionJob::Watch {
                generation,
                panels,
                wake,
            }) => {
                let board = WatchedBoard {
                    generation,
                    panels,
                    wake,
                };
                if !board.panels.is_empty()
                    && !poll_watched(store, user_home.as_deref(), &board, &mut cache, reads, true)
                {
                    return;
                }
                watched = Some(board);
            }
            Some(AttentionJob::PrepareRestart {
                generation,
                target_ids,
                panels,
                wake,
            }) => {
                if !handle_prepare_restart(
                    store,
                    user_home.as_deref(),
                    generation,
                    target_ids,
                    &panels,
                    &wake,
                    restart_tx,
                ) {
                    return;
                }
            }
            Some(AttentionJob::Forget(local_id)) => {
                cache.ledgers.remove(&local_id);
                cache.session_ids.retain(|(id, _)| id != &local_id);
                if let Some(board) = &mut watched {
                    board.panels.retain(|panel| panel.local_id != local_id);
                }
                if let Err(error) = store.forget(&local_id) {
                    tracing::debug!(%error, "the work record of a closed panel stays");
                }
            }
            Some(AttentionJob::ResetCache) => {
                cache = WorkerCache::default();
                watched = None;
            }
            None => {
                if let Some(board) = &watched
                    && !board.panels.is_empty()
                    && !poll_watched(store, user_home.as_deref(), board, &mut cache, reads, false)
                {
                    return;
                }
            }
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

        if self.attention.notice.is_some() && !self.attention_targets().is_empty() {
            self.attention.notice = None;
        }

        self.notifications.decide(self.board.workspaces.len() > 1, now, ctx);

        let panels = self.board.watched_agent_panels();
        if panels == self.attention.watched_panels {
            return;
        }
        self.attention.watched_panels.clone_from(&panels);
        let Some(worker) = &self.attention.worker else {
            return;
        };
        let has_panels = !panels.is_empty();
        if worker.watch(self.attention.generation, panels, ctx.clone()) {
            self.attention.in_flight = has_panels;
        }
    }

    /// Whether any live agent panel without a hook ledger or title claim holds
    /// a screen working indicator that could expire if output stops.
    pub(in crate::app) fn has_unobserved_working_agent(&self) -> bool {
        self.board.panels.iter().any(|panel| {
            panel.kind.is_agent()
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
        loop {
            match worker.take() {
                Ok(Some(result)) => {
                    if result.generation == self.attention.generation {
                        self.attention.in_flight = false;
                        latest = Some((result.entries, result.sessions, result.foreign_claude_sessions));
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
        if let Some((read, sessions, foreign_claude_sessions)) = latest {
            if self
                .board
                .apply_polled_agent_sessions(&sessions, &foreign_claude_sessions)
            {
                self.mark_runtime_dirty();
            }
            let _ = self.apply_attention_values(read, ctx);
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
            let mut panel_changed = self.attention.states.observe_ledger(&local_id, &ledger, now_millis);
            if focused.as_deref() == Some(local_id.as_str()) {
                panel_changed |= self.attention.states.note_focused(&local_id, now_millis);
            }
            if panel_changed {
                changed = true;
                moved.push(local_id);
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
            if !title_reports_state(panel.kind) {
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
            let claimed = title_state(panel.kind, &panel.terminal_title);
            let mut panel_changed =
                self.attention
                    .states
                    .observe_title(&panel.local_id, panel.launched_at_millis, claimed, now_millis);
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
            if !panel.kind.is_agent() {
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
        self.note_attention_look(&local_id);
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

    /// The visible attention state of `panel`, treating non-agent or exited
    /// panels as [`Attention::Idle`].
    pub(in crate::app) fn panel_attention_of(&self, panel: &horizon_core::Panel) -> Attention {
        if !panel.kind.is_agent() || panel.child_exited() {
            return Attention::Idle;
        }
        self.panel_attention(&panel.local_id)
    }

    /// Waiting agent panels eligible for the jump shortcut.
    pub(in crate::app) fn attention_targets(&self) -> Vec<AttentionTarget> {
        self.board
            .panels
            .iter()
            .filter_map(|panel| {
                let attention = self.panel_attention_of(panel);
                attention.waits().then_some(AttentionTarget {
                    panel: panel.id,
                    attention,
                    since_millis: self.attention.since_millis(&panel.local_id),
                })
            })
            .collect()
    }

    /// Jumps to the agent panel that has waited longest in `Needs you` (or
    /// `Done` when none is `Needs you`), or shows a quiet notice when no agent
    /// waits.
    pub(in crate::app) fn go_to_next_attention(&mut self, ctx: &egui::Context) {
        if let Some(panel) = horizon_core::next_attention_target(&self.attention_targets(), self.board.focused) {
            self.note_panel_attention_look(panel);
            self.reveal_selected_panel(ctx, panel);
        } else {
            self.attention.notice = Some((NOBODY_WAITS.to_owned(), Instant::now() + NOTICE_DURATION));
            ctx.request_repaint();
            ctx.request_repaint_after(NOTICE_DURATION);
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
                        ui.label(egui::RichText::new(text).size(12.0).color(theme::FG_SOFT()));
                    });
            });
    }
}

#[cfg(test)]
mod tests;
