//! Worker-thread state machine for `stories.sqlite` writes, in-memory live
//! panel facts, and wire-ready [`StorySnapshot`] publication.

use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender};
use std::time::Instant;

use horizon_sync_protocol::MAX_STORY_ROWS;

use crate::{BackgroundWork, PeriodicGate, WorkTicket, current_unix_millis};

use super::action_bridge::StoryActionHandle;
use super::feed::{FilmKeyMap, RevisionCounter, STORY_SNAPSHOT_INTERVAL, StoryFeedWriter, StorySnapshot};
use super::model::{LivePanelFacts, StoryEvent, StoryStoreError};
use super::snapshot::build_story_snapshot_with_keys;
use super::store::StoryStore;
use super::work::{KnownPullRequest, MAX_CACHED_WORK_PANELS, PullRequestListSlot, SessionWorkFacts};
use super::worker_actions::{WorkerActionState, commit_note_sent_in_store, process_pending_actions};

pub(super) enum WorkerMsg {
    Event {
        event: StoryEvent,
        ticket: WorkTicket,
    },
    RefreshSnapshot,
    ProcessActions,
    CommitNoteSent {
        panel: String,
        now_ms: i64,
        reply_tx: SyncSender<bool>,
    },
    #[cfg(test)]
    Hold {
        held: SyncSender<()>,
        release: Receiver<()>,
    },
}

pub(super) enum WorkerStore {
    Unopened,
    Open(StoryStore),
    Disabled,
}

/// Worker-owned state across events: the open store handle, the bounded
/// in-memory `SessionWorkFacts` cache (at most 256 panels), the latest known
/// GitHub pull request snapshot, in-memory live panel facts, and snapshot
/// publication state.
pub(super) struct WorkerState {
    pub(super) store: WorkerStore,
    pub(super) write_error_logged: bool,
    work_cache: HashMap<String, (u64, SessionWorkFacts)>,
    work_seq: u64,
    known_prs: Arc<Vec<KnownPullRequest>>,
    live_panels: Vec<LivePanelFacts>,
    pub(super) snapshot_dirty: bool,
    snapshot_gate: PeriodicGate,
    revisions: RevisionCounter,
    film_keys: FilmKeyMap,
    last_snapshot: Option<Arc<StorySnapshot>>,
    pub(super) actions: WorkerActionState,
}

impl Default for WorkerState {
    fn default() -> Self {
        Self::with_revisions(RevisionCounter::new())
    }
}

impl WorkerState {
    pub(super) fn with_revisions(revisions: RevisionCounter) -> Self {
        Self {
            store: WorkerStore::Unopened,
            write_error_logged: false,
            work_cache: HashMap::new(),
            work_seq: 0,
            known_prs: Arc::new(Vec::new()),
            live_panels: Vec::new(),
            snapshot_dirty: false,
            snapshot_gate: PeriodicGate::new(),
            revisions,
            film_keys: FilmKeyMap::new(),
            last_snapshot: None,
            actions: WorkerActionState::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn cached_work_len(&self) -> usize {
        self.work_cache.len()
    }

    #[cfg(test)]
    pub(super) fn store_write_count(&self) -> u64 {
        match &self.store {
            WorkerStore::Open(store) => store.write_count(),
            WorkerStore::Unopened | WorkerStore::Disabled => 0,
        }
    }

    fn cache_work(&mut self, facts: SessionWorkFacts) {
        self.work_seq = self.work_seq.wrapping_add(1);
        let seq = self.work_seq;
        if !self.work_cache.contains_key(&facts.panel)
            && self.work_cache.len() >= MAX_CACHED_WORK_PANELS
            && let Some(oldest_panel) = self
                .work_cache
                .iter()
                .min_by_key(|(_, (entry_seq, _))| *entry_seq)
                .map(|(panel, _)| panel.clone())
        {
            self.work_cache.remove(&oldest_panel);
        }
        self.work_cache.insert(facts.panel.clone(), (seq, facts));
    }

    /// Keeps the newest GitHub list and says if it differs from the list before it.
    ///
    /// A snapshot also shows facts of the list that the store does not keep.
    fn take_known_prs(&mut self, next: Arc<Vec<KnownPullRequest>>) -> bool {
        let changed = self.known_prs != next;
        self.known_prs = next;
        changed
    }

    pub(super) fn ensure_open(
        &mut self,
        path: &Path,
        max_stories: usize,
        feed_writer: Option<&StoryFeedWriter>,
        actions: Option<&StoryActionHandle>,
    ) -> bool {
        if matches!(self.store, WorkerStore::Disabled) {
            if let Some(writer) = feed_writer {
                writer.publish_off();
            }
            return false;
        }
        if matches!(self.store, WorkerStore::Unopened) {
            match StoryStore::open_with_max_stories(path, max_stories) {
                Ok(opened) => self.store = WorkerStore::Open(opened),
                Err(StoryStoreError::NewerSchemaVersion { found, supported }) => {
                    tracing::warn!(
                        schema_version = found,
                        supported_version = supported,
                        "stories store has a newer schema version; recording disabled"
                    );
                    self.store = WorkerStore::Disabled;
                    if let Some(writer) = feed_writer {
                        writer.publish_off();
                    }
                    return false;
                }
                Err(_) => {
                    tracing::warn!("could not open stories store; recording disabled");
                    self.store = WorkerStore::Disabled;
                    if let Some(writer) = feed_writer {
                        writer.publish_off();
                    }
                    return false;
                }
            }
        }
        if let (WorkerStore::Open(opened), Some(bridge)) = (&self.store, actions) {
            self.actions.seed_from_store(opened, bridge, current_unix_millis());
        }
        matches!(self.store, WorkerStore::Open(_))
    }

    fn log_write_result(&mut self, result: &Result<bool, StoryStoreError>) -> bool {
        if let Ok(changed) = result {
            self.write_error_logged = false;
            *changed
        } else {
            if !self.write_error_logged {
                tracing::warn!("failed to write story update");
                self.write_error_logged = true;
            }
            false
        }
    }

    fn has_deferred_snapshot(&self, feed_writer: &StoryFeedWriter) -> bool {
        self.snapshot_dirty && feed_writer.has_reader() && !matches!(self.store, WorkerStore::Disabled)
    }
}

pub(super) struct WorkerContext<'a> {
    pub(super) path: &'a Path,
    pub(super) max_stories: usize,
    pub(super) pr_slot: &'a PullRequestListSlot,
    pub(super) feed_writer: &'a StoryFeedWriter,
    pub(super) actions: &'a StoryActionHandle,
    pub(super) background: &'a BackgroundWork,
}

pub(super) fn run_worker(ctx: &WorkerContext<'_>, revisions: RevisionCounter, rx: &Receiver<WorkerMsg>) {
    let mut state = WorkerState::with_revisions(revisions);

    loop {
        let next = if state.has_deferred_snapshot(ctx.feed_writer) {
            match rx.recv_timeout(STORY_SNAPSHOT_INTERVAL) {
                Ok(msg) => Some(msg),
                Err(RecvTimeoutError::Timeout) => {
                    publish_snapshot_if_due(ctx, &mut state, Instant::now());
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => {
                    publish_snapshot_if_due(ctx, &mut state, Instant::now());
                    None
                }
            }
        } else {
            rx.recv().ok()
        };

        let Some(msg) = next else {
            break;
        };

        match msg {
            WorkerMsg::Event { event, ticket } => {
                handle_worker_event_with_feed(ctx, &mut state, &event, Instant::now());
                ticket.finish_quiet();
            }
            WorkerMsg::RefreshSnapshot => {
                publish_snapshot_if_due(ctx, &mut state, Instant::now());
            }
            WorkerMsg::ProcessActions => {
                process_pending_actions(ctx, &mut state);
                publish_snapshot_if_due(ctx, &mut state, Instant::now());
            }
            WorkerMsg::CommitNoteSent {
                panel,
                now_ms,
                reply_tx,
            } => {
                let committed = commit_note_sent_in_store(ctx, &mut state, &panel, now_ms);
                let _ = reply_tx.send(committed);
                publish_snapshot_if_due(ctx, &mut state, Instant::now());
            }
            #[cfg(test)]
            WorkerMsg::Hold { held, release } => {
                let _ = held.send(());
                let _ = release.recv();
            }
        }

        // A full queue can lose the wake of an action, but not the action.
        if ctx.actions.has_worker_items() {
            process_pending_actions(ctx, &mut state);
        }
    }
}

#[cfg(test)]
pub(super) fn handle_worker_event(
    path: &Path,
    max_stories: usize,
    pr_slot: &PullRequestListSlot,
    state: &mut WorkerState,
    event: &StoryEvent,
) {
    let _ = apply_worker_event(path, max_stories, pr_slot, None, state, event);
}

pub(super) fn handle_worker_event_with_feed(
    ctx: &WorkerContext<'_>,
    state: &mut WorkerState,
    event: &StoryEvent,
    now: Instant,
) {
    let changed = apply_worker_event(
        ctx.path,
        ctx.max_stories,
        ctx.pr_slot,
        Some(ctx.feed_writer),
        state,
        event,
    );
    if changed {
        state.snapshot_dirty = true;
    }
    publish_snapshot_if_due(ctx, state, now);
}

fn apply_worker_event(
    path: &Path,
    max_stories: usize,
    pr_slot: &PullRequestListSlot,
    feed_writer: Option<&StoryFeedWriter>,
    state: &mut WorkerState,
    event: &StoryEvent,
) -> bool {
    if let StoryEvent::LivePanels(panels) = event {
        if state.live_panels != *panels {
            state.live_panels.clone_from(panels);
            return true;
        }
        return false;
    }

    if !state.ensure_open(path, max_stories, feed_writer, None) {
        return false;
    }

    let mut wrote = false;
    // Pull any newly published GitHub list before handling the event so
    // `SessionWork` and `PanelObserved` immediately see the newest list.
    let mut slot_applied = false;
    if let Some(next_prs) = pr_slot.take_if_newer() {
        wrote |= state.take_known_prs(next_prs);
        wrote |= apply_known_prs_to_state(state, event_time_ms(event));
        slot_applied = true;
    }

    wrote |= match event {
        StoryEvent::PanelObserved(facts) => apply_panel_observed(state, facts),
        StoryEvent::SessionWork(facts) => apply_session_work(state, facts),
        StoryEvent::PullRequestsUpdated => {
            !slot_applied && !state.known_prs.is_empty() && apply_known_prs_to_state(state, current_unix_millis())
        }
        StoryEvent::SessionEnded {
            panel,
            agent,
            session_id,
            ended_ms,
        } => {
            let res = match &mut state.store {
                WorkerStore::Open(opened) => opened.record_session_ended(panel, agent, session_id, *ended_ms),
                _ => return wrote,
            };
            state.log_write_result(&res)
        }
        StoryEvent::PanelClosed { panel, ended_ms } => {
            state.work_cache.remove(panel);
            let res = match &mut state.store {
                WorkerStore::Open(opened) => opened.record_panel_closed(panel, *ended_ms),
                _ => return wrote,
            };
            state.log_write_result(&res)
        }
        StoryEvent::LivePanels(_) => false,
    };

    // If a new PR list arrived while handling the event (for example after a
    // full-channel wake was dropped), pick it up before going back to sleep.
    if let Some(next_prs) = pr_slot.take_if_newer() {
        wrote |= state.take_known_prs(next_prs);
        wrote |= apply_known_prs_to_state(state, current_unix_millis());
    }

    wrote
}

fn apply_panel_observed(state: &mut WorkerState, facts: &super::model::PanelStoryFacts) -> bool {
    let mut wrote = {
        let res = match &mut state.store {
            WorkerStore::Open(opened) => opened.record_panel_observed(facts),
            _ => return false,
        };
        state.log_write_result(&res)
    };
    if wrote
        && let Some((_, cached)) = state.work_cache.get(&facts.panel).cloned()
        && cached.agent == facts.agent
        && cached.session_id == facts.session_id
    {
        let others: Vec<&SessionWorkFacts> = state.work_cache.values().map(|(_, f)| f).collect();
        let known = Arc::clone(&state.known_prs);
        let res = match &mut state.store {
            WorkerStore::Open(opened) => {
                opened.record_session_work_with_context(&cached, &known, &others, Some(facts.now_ms))
            }
            _ => return wrote,
        };
        wrote |= state.log_write_result(&res);
    }
    wrote
}

fn apply_session_work(state: &mut WorkerState, facts: &SessionWorkFacts) -> bool {
    state.cache_work(facts.clone());
    let others: Vec<&SessionWorkFacts> = state.work_cache.values().map(|(_, f)| f).collect();
    let known = Arc::clone(&state.known_prs);
    let res = match &mut state.store {
        WorkerStore::Open(opened) => opened.record_session_work_with_context(facts, &known, &others, None),
        _ => return false,
    };
    state.log_write_result(&res)
}

pub(super) fn publish_snapshot_if_due(ctx: &WorkerContext<'_>, state: &mut WorkerState, now: Instant) {
    if !ctx.feed_writer.has_reader() {
        return;
    }

    let requested = ctx.feed_writer.take_refresh_requested();
    let feed_ready = ctx.feed_writer.is_ready();

    if !requested && !state.snapshot_dirty {
        return;
    }

    if !state.ensure_open(ctx.path, ctx.max_stories, Some(ctx.feed_writer), Some(ctx.actions)) {
        state.snapshot_dirty = false;
        return;
    }

    // Build immediately when the feed is still Loading and either a request
    // arrived or new data is ready; throttle subsequent rebuilds to at most
    // once per second.
    let immediate = !feed_ready && (requested || state.snapshot_dirty);
    if !immediate && !state.snapshot_gate.is_due(ctx.background, now, STORY_SNAPSHOT_INTERVAL) {
        return;
    }

    let WorkerStore::Open(opened) = &state.store else {
        return;
    };
    let Ok(stories) = opened.recent(MAX_STORY_ROWS) else {
        if !state.write_error_logged {
            tracing::warn!("failed to read recent stories for snapshot");
            state.write_error_logged = true;
        }
        return;
    };

    let built = build_story_snapshot_with_keys(&stories, &state.live_panels, &state.known_prs, &mut state.film_keys);
    let unchanged = state.last_snapshot.as_ref().is_some_and(|prev| {
        prev.rows == built.rows
            && prev.loose == built.loose
            && prev.film_sources == built.film_sources
            && prev.film_fallbacks == built.film_fallbacks
            && prev.story_prs == built.story_prs
    });

    if unchanged {
        if !feed_ready && let Some(prev) = &state.last_snapshot {
            ctx.feed_writer.publish_ready(Arc::clone(prev));
        }
    } else {
        let revision = state.revisions.next_revision();
        let snapshot = Arc::new(StorySnapshot {
            revision,
            rows: built.rows,
            loose: built.loose,
            film_sources: built.film_sources,
            film_fallbacks: built.film_fallbacks,
            story_prs: built.story_prs,
        });
        state.last_snapshot = Some(Arc::clone(&snapshot));
        ctx.feed_writer.publish_ready(snapshot);
    }

    state.snapshot_dirty = false;
    state.snapshot_gate.record(ctx.background, now);
}

fn apply_known_prs_to_state(state: &mut WorkerState, now_ms: i64) -> bool {
    let cached: Vec<&SessionWorkFacts> = state.work_cache.values().map(|(_, f)| f).collect();
    let known = Arc::clone(&state.known_prs);
    let res = match &mut state.store {
        WorkerStore::Open(opened) => opened.apply_known_pull_requests(&known, &cached, now_ms),
        _ => return false,
    };
    state.log_write_result(&res)
}

fn event_time_ms(event: &StoryEvent) -> i64 {
    match event {
        StoryEvent::PanelObserved(facts) => facts.now_ms,
        StoryEvent::SessionWork(facts) => facts.now_ms,
        StoryEvent::SessionEnded { ended_ms, .. } | StoryEvent::PanelClosed { ended_ms, .. } => *ended_ms,
        StoryEvent::LivePanels(_) | StoryEvent::PullRequestsUpdated => current_unix_millis(),
    }
}
