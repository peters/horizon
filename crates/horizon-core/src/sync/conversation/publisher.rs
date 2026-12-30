mod deferred;
mod fallback;
mod files;
mod history;
mod parts;
mod pictures;
mod pieces;
mod resume;
mod revisions;
mod tail;
#[cfg(test)]
mod test_support;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use horizon_conversation::{AgentKind, ConversationDocument};
use horizon_sync_protocol::{
    Attention as SyncAttention, CONVERSATION_MIN_UPDATE_INTERVAL_MS, ConversationFallbackReason, ConversationResync,
    ConversationSubscribe, ConversationUnsubscribe, EnvelopePayload, MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE,
    PanelKind as SyncPanelKind,
};

use self::deferred::DeferredSubscribes;
use self::fallback::{SentFallback, fallback_payload};
use self::files::HomeFileAccess;
#[cfg(test)]
pub(crate) use self::files::tests::sent_file_fixture;
use self::history::{PanelHistoryState, TailHistoryExtent, build_delta, build_full_payloads, generate_stream_epoch};
use self::parts::DividedChange;
use self::pictures::PictureStampInput;
use self::pieces::PublishedDocument;
use self::revisions::RevisionHistory;
use self::tail::TailWindow;
#[cfg(test)]
pub(crate) use self::test_support::SyntheticPanelState;
use super::files::{ConversationFilePolicy, ConversationFileService};
use super::pictures::{ConversationPictureService, PanelPictureStamps, without_unfound_guesses};
use crate::conversation_assets::PanelConversationAssetSource;
use crate::panel::PanelId;
use crate::panel::conversation::{
    BuildOutcome, BuildRequest, CONVERSATION_MIN_BUILD_INTERVAL, ConversationScrollTracker, ConversationWorker,
    RepaintHook,
};
use crate::sync::{PanelFilePolicy, SyncPanelRegistration};

/// Most recent [`ConversationDocument`]s retained per subscribed panel so reconnecting away devices
/// can resume with a delta instead of a full resend. The base of a change in parts also counts, so
/// the history can have fewer changes than this.
pub const MAX_CONVERSATION_REVISION_HISTORY: usize = 16;

/// Minimum interval between conversation messages sent to one `(panel, subscriber)`.
pub const CONVERSATION_MIN_UPDATE_INTERVAL: Duration = Duration::from_millis(CONVERSATION_MIN_UPDATE_INTERVAL_MS);

/// Maximum concurrent away subscriber sessions tracked for one panel on the home workstation.
pub const MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL: usize = 64;

/// Maximum concurrent subscribed panels tracked for one away subscriber session on the home workstation.
pub const MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER: usize = MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE;

pub(crate) fn agent_kind_from_sync_panel(kind: i32) -> Option<AgentKind> {
    match SyncPanelKind::try_from(kind).ok()? {
        SyncPanelKind::Claude => Some(AgentKind::Claude),
        SyncPanelKind::Codex => Some(AgentKind::Codex),
        SyncPanelKind::OpenCode => Some(AgentKind::OpenCode),
        SyncPanelKind::Agy => Some(AgentKind::Agy),
        SyncPanelKind::KiloCode => Some(AgentKind::KiloCode),
        SyncPanelKind::Pi => Some(AgentKind::Pi),
        SyncPanelKind::Grok => Some(AgentKind::Grok),
        SyncPanelKind::Unspecified
        | SyncPanelKind::Shell
        | SyncPanelKind::Ssh
        | SyncPanelKind::Command
        | SyncPanelKind::Browser
        | SyncPanelKind::Device => None,
    }
}

fn blocks_are_strictly_ascending(doc: &ConversationDocument) -> bool {
    doc.blocks.windows(2).all(|w| w[0].id < w[1].id)
}

#[derive(Default)]
struct SubscriberSendState {
    last_sent_revision: u64,
    history_bases: VecDeque<u64>,
    last_sent_fallback: Option<SentFallback>,
    needs_full: bool,
    force_reply: bool,
    resume_base: Option<(u64, u64)>,
    last_sent_at: Option<Instant>,
    window: TailWindow,
}

struct PanelConversationState {
    worker_id: PanelId,
    agent_kind: AgentKind,
    term_id: u64,
    stream_epoch: u64,
    /// Sole monotonic published revision sequence for `stream_epoch`.
    ///
    /// Invariants per `(panel_id, stream_epoch)`:
    /// - `published_revision` is strictly increasing (`>= 1` once a document has been
    ///   published, reset to `0` on epoch rotation).
    /// - One `(stream_epoch, revision)` pair never names two different documents:
    ///   committed entries in `current_doc` and `history` are never mutated in place.
    /// - A change of picture stamps between worker outputs gets the next revision from this
    ///   owner (`publish_due_picture_stamps`). There is no second revision counter.
    published_revision: u64,
    /// Last raw source revision accepted from the conversation worker in `stream_epoch`.
    /// Compared only against subsequent source outputs, so a revision that the publisher made
    /// for picture stamps never looks like a source reset and never collides with the next
    /// worker revision.
    last_source_revision: Option<u64>,
    /// Dimension stamps of the pictures in the newest worker document. They live and die with
    /// this panel state.
    pictures: PanelPictureStamps,
    /// A job result changed a stamp, and `current_doc` does not have that change yet.
    stamps_unpublished: bool,
    /// Publisher time of the last revision that was made only for picture stamps.
    last_stamp_revision_at: Option<Instant>,
    scroll_tracker: ConversationScrollTracker,
    last_submitted_gen: Option<u64>,
    last_build_submitted_at: Option<Instant>,
    next_request_seq: u64,
    last_applied_seq: u64,
    alternate_screen: bool,
    current_doc: Option<PublishedDocument>,
    /// Newest worker document with its stamps and all guessed pictures. `current_doc` has only
    /// the guesses that were found, and its long tool runs are in pieces.
    source_doc: Option<Arc<ConversationDocument>>,
    prompt_suggestion: Option<String>,
    start_page: bool,
    history: RevisionHistory,
    reply_tx: Sender<BuildOutcome>,
    reply_rx: Receiver<BuildOutcome>,
    subscribers: HashMap<u64, SubscriberSendState>,
    tail_extent: TailHistoryExtent,
    older_history: PanelHistoryState,
}

impl PanelConversationState {
    fn new(worker_id: PanelId, agent_kind: AgentKind, term_id: u64) -> Self {
        let (reply_tx, reply_rx) = mpsc::channel();
        Self {
            worker_id,
            agent_kind,
            term_id,
            stream_epoch: generate_stream_epoch(None),
            published_revision: 0,
            last_source_revision: None,
            pictures: PanelPictureStamps::default(),
            stamps_unpublished: false,
            last_stamp_revision_at: None,
            scroll_tracker: ConversationScrollTracker::default(),
            last_submitted_gen: None,
            last_build_submitted_at: None,
            next_request_seq: 0,
            last_applied_seq: 0,
            alternate_screen: false,
            current_doc: None,
            source_doc: None,
            prompt_suggestion: None,
            start_page: false,
            history: RevisionHistory::default(),
            reply_tx,
            reply_rx,
            subscribers: HashMap::new(),
            tail_extent: TailHistoryExtent::default(),
            older_history: PanelHistoryState::default(),
        }
    }

    fn rotate_epoch(&mut self) {
        self.stream_epoch = generate_stream_epoch(Some(self.stream_epoch));
        self.published_revision = 0;
        self.last_source_revision = None;
        self.prompt_suggestion = None;
        self.history.clear();
        self.tail_extent = TailHistoryExtent::default();
        self.older_history.end_epoch();
        for sub in self.subscribers.values_mut() {
            sub.last_sent_revision = 0;
            sub.history_bases.clear();
            sub.needs_full = true;
            sub.force_reply = false;
            sub.resume_base = None;
            sub.window.restart();
        }
    }

    fn reset_terminal(&mut self, term_id: u64, agent_kind: AgentKind, worker: Option<&ConversationWorker>) {
        self.term_id = term_id;
        self.agent_kind = agent_kind;
        self.scroll_tracker.reset();
        self.last_submitted_gen = None;
        self.last_build_submitted_at = None;
        self.alternate_screen = false;
        // A new terminal is a new conversation: its pictures start without a stamp.
        self.pictures = PanelPictureStamps::default();
        self.stamps_unpublished = false;
        self.last_stamp_revision_at = None;
        self.restart_line_space();
        if let Some(worker) = worker {
            history::cancel_panel_workers(worker, self.worker_id);
        }
    }

    /// The tracker restarted its block lines: drop each build of the old line space and start
    /// a new stream epoch, so no line of the old space is valid in a later request.
    fn restart_line_space(&mut self) {
        self.current_doc = None;
        self.source_doc = None;
        (self.reply_tx, self.reply_rx) = mpsc::channel();
        self.rotate_epoch();
    }

    fn commit_published_document(&mut self, mut doc: PublishedDocument, min_revision: u64) {
        let next_revision = if let Some(min_next) = self.published_revision.checked_add(1) {
            min_revision.max(min_next)
        } else {
            self.rotate_epoch();
            1
        };
        doc.set_revision(next_revision);
        debug_assert!(next_revision > self.published_revision);
        self.published_revision = next_revision;
        if !self.has_older_pages() {
            self.clear_history_access();
        }
        self.history.push(doc.clone());
        self.current_doc = Some(doc);
    }

    /// Give the current document the revision of the last part, so that each part of its change
    /// from `base` has a revision of its own. `false` when the change cannot go in parts.
    fn commit_in_parts(&mut self, base: PublishedDocument, cuts: Vec<u64>) -> bool {
        let Some(change) = DividedChange::after(self.published_revision, base, cuts) else {
            return false;
        };
        let Some(mut doc) = self.current_doc.take() else {
            return false;
        };
        self.published_revision = change.last_revision();
        doc.set_revision(self.published_revision);
        self.history.push_divided(doc.clone(), change);
        self.current_doc = Some(doc);
        true
    }

    /// Commit a new worker output as the next published revision.
    ///
    /// With `pictures`, the picture stamps are first made equal to the pictures of `doc` and
    /// written into it, so the published document carries each stamp that is known at this time.
    /// A picture that is only a guess is published when it has a stamp.
    pub(super) fn record_source_document(
        &mut self,
        mut doc: Arc<ConversationDocument>,
        pictures: Option<PictureStampInput<'_>>,
        prompt_suggestion: Option<String>,
    ) {
        let source_revision = doc.revision;
        if let Some(prev_source) = self.last_source_revision {
            if source_revision < prev_source {
                // Upstream source revision reset: start a new epoch so no peer compares old and new chains.
                self.rotate_epoch();
            } else if source_revision == prev_source {
                if self.prompt_suggestion != prompt_suggestion {
                    self.prompt_suggestion = prompt_suggestion;
                    if let Some(current) = self.current_doc.clone() {
                        self.commit_published_document(current, 0);
                    }
                }
                return;
            }
        }
        if let Some(input) = pictures {
            let roots = input.source.roots_for_document(&doc);
            self.pictures.sync_roots(roots, input.issued_seq, input.now);
            self.pictures.sync_document(&doc, input.issued_seq, input.now);
            self.pictures.stamp_document(&mut doc);
            self.stamps_unpublished = false;
        }
        self.prompt_suggestion = prompt_suggestion;
        self.last_source_revision = Some(source_revision);
        let published = PublishedDocument::with_runs_in_pieces(without_unfound_guesses(&doc));
        self.source_doc = Some(doc);
        self.commit_published_document(published, source_revision);
    }

    /// Publish the current picture stamps as the next revision if they differ from the current
    /// document. Returns `true` if a revision was published.
    fn publish_picture_stamps(&mut self) -> bool {
        let (Some(_), Some(source)) = (&self.current_doc, &mut self.source_doc) else {
            return false;
        };
        if !self.pictures.stamp_document(source) {
            return false;
        }
        let published = PublishedDocument::with_runs_in_pieces(without_unfound_guesses(source));
        self.commit_published_document(published, 0);
        true
    }

    /// Publish the stamp changes that `current_doc` does not have, as one new revision.
    ///
    /// Makes at most one such revision in each [`CONVERSATION_MIN_UPDATE_INTERVAL`]. A
    /// subscriber gets a document at most that often, so more revisions would only use places
    /// in the revision history. A change that must wait sets `next_wake`.
    fn publish_due_picture_stamps(&mut self, now: Instant, next_wake: &mut Option<Instant>) {
        if !self.stamps_unpublished {
            return;
        }
        if let Some(due) = self
            .last_stamp_revision_at
            .map(|at| at + CONVERSATION_MIN_UPDATE_INTERVAL)
            && now < due
        {
            *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
            return;
        }
        self.stamps_unpublished = false;
        if self.publish_picture_stamps() {
            self.last_stamp_revision_at = Some(now);
        }
    }

    fn poll_worker_results(&mut self, source: &PanelConversationAssetSource, issued_seq: u64, now: Instant) {
        while let Ok(outcome) = self.reply_rx.try_recv() {
            if outcome.request_seq >= self.last_applied_seq {
                self.last_applied_seq = outcome.request_seq;
                self.start_page = outcome.controls.start_screen.is_open();
                let suggestion =
                    history::effective_prompt_suggestion(&outcome.document, outcome.controls.prompt_suggestion);
                self.record_source_document(
                    outcome.document,
                    Some(PictureStampInput {
                        source,
                        issued_seq,
                        now,
                    }),
                    suggestion,
                );
            }
        }
    }
}

/// Home-side conversation publisher shared by the desktop application and the headless home.
///
/// Runs off the UI thread inside `SyncPublisher` and delegates all terminal-to-document
/// parsing to one lazily started [`ConversationWorker`].
#[derive(Default)]
pub(crate) struct ConversationPublisher {
    worker: Option<ConversationWorker>,
    next_worker_id: u64,
    panels: HashMap<String, PanelConversationState>,
    panel_order: VecDeque<String>,
    subscriptions_per_subscriber: HashMap<u64, usize>,
    deferred: DeferredSubscribes,
    held: resume::HeldPanels,
    pictures: ConversationPictureService,
    files: ConversationFileService,
    file_access: HomeFileAccess,
}

impl ConversationPublisher {
    pub(crate) fn set_upload_policy(&mut self, policy: PanelFilePolicy) {
        self.files
            .set_policy(ConversationFilePolicy::from_panel_file_policy(&policy));
        self.file_access.set_policy(policy);
    }

    fn ensure_worker(&mut self) -> &ConversationWorker {
        self.worker.get_or_insert_with(ConversationWorker::new)
    }

    fn alloc_worker_id(&mut self) -> PanelId {
        self.next_worker_id = self.next_worker_id.saturating_add(1);
        PanelId(self.next_worker_id)
    }

    pub(crate) fn has_active_subscriptions(&self) -> bool {
        !self.panels.is_empty() || self.pictures.has_pending_work() || self.files.has_pending_work()
    }

    fn record_sub(&mut self, subscriber_id: u64) {
        let count = self.subscriptions_per_subscriber.entry(subscriber_id).or_insert(0);
        *count = count.saturating_add(1);
    }

    fn release_sub(&mut self, subscriber_id: u64) {
        if let Some(count) = self.subscriptions_per_subscriber.get_mut(&subscriber_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.subscriptions_per_subscriber.remove(&subscriber_id);
            }
        }
    }

    fn shutdown_worker_if_idle(&mut self) {
        if self.panels.is_empty()
            && let Some(worker) = self.worker.take()
        {
            worker.shutdown();
        }
    }

    fn remove_panel_and_notify(&mut self, node_id: &str, pid: &str, out: &mut Vec<EnvelopePayload>) {
        if let Some(removed) = self.panels.remove(pid) {
            self.panel_order.retain(|id| id != pid);
            self.pictures.cancel_panel(pid);
            self.files.cancel_panel(pid);
            if let Some(worker) = &self.worker {
                history::cancel_panel_workers(worker, removed.worker_id);
            }
            for &subscriber_id in removed.subscribers.keys() {
                self.release_sub(subscriber_id);
                out.push(fallback_payload(
                    node_id,
                    pid,
                    subscriber_id,
                    removed.stream_epoch,
                    ConversationFallbackReason::PanelClosed,
                ));
            }
        }
    }

    pub(crate) fn reset(&mut self) {
        if let Some(worker) = self.worker.take() {
            worker.shutdown();
        }
        self.panels.clear();
        self.panel_order.clear();
        self.subscriptions_per_subscriber.clear();
        self.deferred.clear();
        self.held.clear();
        self.pictures.reset();
        self.files.reset();
    }

    pub(crate) fn handle_subscribe(
        &mut self,
        node_id: &str,
        sub: &ConversationSubscribe,
        panels: &[&SyncPanelRegistration],
    ) -> Vec<EnvelopePayload> {
        if sub.node_id != node_id || sub.subscriber_id == 0 {
            return Vec::new();
        }
        let Some(reg) = panels.iter().find(|p| p.summary.panel_id == sub.panel_id) else {
            self.held.forget(&sub.panel_id);
            return vec![fallback_payload(
                node_id,
                &sub.panel_id,
                sub.subscriber_id,
                0,
                ConversationFallbackReason::PanelClosed,
            )];
        };
        let Some(agent_kind) = agent_kind_from_sync_panel(reg.summary.kind) else {
            return vec![fallback_payload(
                node_id,
                &sub.panel_id,
                sub.subscriber_id,
                0,
                ConversationFallbackReason::NotAnAgent,
            )];
        };
        let Some(term) = &reg.terminal else {
            return vec![fallback_payload(
                node_id,
                &sub.panel_id,
                sub.subscriber_id,
                0,
                ConversationFallbackReason::NotAnAgent,
            )];
        };

        let is_existing = self
            .panels
            .get(&sub.panel_id)
            .is_some_and(|st| st.subscribers.contains_key(&sub.subscriber_id));
        if !is_existing {
            let sub_count = self
                .subscriptions_per_subscriber
                .get(&sub.subscriber_id)
                .copied()
                .unwrap_or(0);
            if sub_count >= MAX_CONVERSATION_SUBSCRIPTIONS_PER_SUBSCRIBER {
                return vec![fallback_payload(
                    node_id,
                    &sub.panel_id,
                    sub.subscriber_id,
                    0,
                    ConversationFallbackReason::Unavailable,
                )];
            }
            if let Some(st) = self.panels.get(&sub.panel_id)
                && st.subscribers.len() >= MAX_CONVERSATION_SUBSCRIBERS_PER_PANEL
            {
                return vec![fallback_payload(
                    node_id,
                    &sub.panel_id,
                    sub.subscriber_id,
                    0,
                    ConversationFallbackReason::Unavailable,
                )];
            }
        }

        let term_id = term.output_wake.instance_id();
        if !self.panels.contains_key(&sub.panel_id) {
            self.open_panel(sub, agent_kind, term_id, |held| held.rows_match(term));
        }
        if !is_existing {
            self.record_sub(sub.subscriber_id);
        }
        if let Some(state) = self.panels.get_mut(&sub.panel_id) {
            if is_existing {
                state.older_history.remove_subscriber(sub.subscriber_id);
            }
            let prev_sent_at = state.subscribers.get(&sub.subscriber_id).and_then(|s| s.last_sent_at);
            let resume_base =
                (sub.stream_epoch > 0 && sub.last_revision > 0).then_some((sub.stream_epoch, sub.last_revision));
            state.subscribers.insert(
                sub.subscriber_id,
                SubscriberSendState {
                    needs_full: resume_base.is_none(),
                    resume_base,
                    last_sent_at: prev_sent_at,
                    window: TailWindow::requested(sub),
                    ..SubscriberSendState::default()
                },
            );
        }
        Vec::new()
    }

    pub(crate) fn handle_unsubscribe(&mut self, node_id: &str, unsub: &ConversationUnsubscribe) {
        if unsub.node_id != node_id || unsub.subscriber_id == 0 {
            return;
        }
        self.deferred.remove(unsub.subscriber_id, &unsub.panel_id);
        self.pictures
            .cancel_subscriber_panel(unsub.subscriber_id, &unsub.panel_id);
        self.files.cancel_subscriber_panel(unsub.subscriber_id, &unsub.panel_id);
        let (removed_sub, remove_panel) = if let Some(state) = self.panels.get_mut(&unsub.panel_id) {
            state.older_history.remove_subscriber(unsub.subscriber_id);
            let removed_sub = state.subscribers.remove(&unsub.subscriber_id).is_some();
            (removed_sub, state.subscribers.is_empty())
        } else {
            (false, false)
        };
        if removed_sub {
            self.release_sub(unsub.subscriber_id);
        }
        if remove_panel && let Some(removed) = self.panels.remove(&unsub.panel_id) {
            self.panel_order.retain(|id| id != &unsub.panel_id);
            if let Some(worker) = &self.worker {
                history::cancel_panel_workers(worker, removed.worker_id);
            }
            self.held.hold(&unsub.panel_id, removed, Instant::now());
            self.shutdown_worker_if_idle();
        }
    }

    pub(crate) fn handle_resync(&mut self, node_id: &str, resync: &ConversationResync) {
        if resync.node_id != node_id || resync.subscriber_id == 0 {
            return;
        }
        let Some(state) = self.panels.get_mut(&resync.panel_id) else {
            return;
        };
        let Some(sub) = state.subscribers.get_mut(&resync.subscriber_id) else {
            return;
        };
        // Preserve `last_sent_at` so resync replies are always rate limited like every other send path.
        sub.force_reply = true;
        if resync.stream_epoch > 0 && resync.last_revision > 0 {
            sub.needs_full = false;
            sub.resume_base = Some((resync.stream_epoch, resync.last_revision));
        } else {
            sub.needs_full = true;
            sub.resume_base = None;
        }
    }

    pub(crate) fn prune_missing(&mut self, node_id: &str, live: &HashSet<&str>) -> Vec<EnvelopePayload> {
        let missing: Vec<String> = self
            .panels
            .keys()
            .filter(|pid| !live.contains(pid.as_str()))
            .cloned()
            .collect();
        let mut out = Vec::new();
        for pid in missing {
            self.remove_panel_and_notify(node_id, &pid, &mut out);
        }
        self.held.prune(live, Instant::now());
        self.shutdown_worker_if_idle();
        out
    }

    pub(crate) fn step(
        &mut self,
        node_id: &str,
        panels: &[&SyncPanelRegistration],
        wake: &RepaintHook,
        now: Instant,
    ) -> (Vec<EnvelopePayload>, Option<Instant>) {
        if self.panels.is_empty() && !self.pictures.has_pending_work() && !self.files.has_pending_work() {
            return (Vec::new(), None);
        }
        let panel_map: HashMap<&str, &SyncPanelRegistration> =
            panels.iter().map(|p| (p.summary.panel_id.as_str(), *p)).collect();
        let mut picture_out = self.poll_picture_results(node_id, &panel_map, now);
        let mut file_out = self.files.poll(now);
        let mut next_wake: Option<Instant> = self.files.next_deadline();
        if self.panels.is_empty() {
            picture_out.append(&mut file_out);
            return (picture_out, next_wake);
        }
        let _ = self.ensure_worker();

        // Rotate round-robin order by one panel per step so one busy panel cannot starve another.
        if let Some(first) = self.panel_order.pop_front() {
            self.panel_order.push_back(first);
        }
        let order: Vec<String> = self.panel_order.iter().cloned().collect();

        let mut fallbacks_out = Vec::new();
        let mut data_out = Vec::new();
        let mut closed_panels = Vec::new();

        for pid in &order {
            let Some(state) = self.panels.get_mut(pid) else {
                continue;
            };
            let Some(&reg) = panel_map.get(pid.as_str()) else {
                closed_panels.push(pid.clone());
                continue;
            };
            let asset_source = self.file_access.asset_source(node_id, reg);
            step_panel(
                node_id,
                pid,
                state,
                reg,
                &asset_source,
                self.worker.as_ref(),
                &mut self.pictures,
                wake,
                now,
                &mut fallbacks_out,
                &mut data_out,
                &mut next_wake,
            );
            let current_epoch = state.stream_epoch;
            self.files.cancel_panel_stale_epoch(pid, current_epoch);
        }

        for pid in closed_panels {
            self.remove_panel_and_notify(node_id, &pid, &mut fallbacks_out);
        }
        self.shutdown_worker_if_idle();

        if let Some(file_due) = self.files.next_deadline() {
            next_wake = Some(next_wake.map_or(file_due, |prev| prev.min(file_due)));
        }
        // Emit terminal fallbacks (including PanelClosed) ahead of data frames and file/picture chunks.
        fallbacks_out.extend(data_out);
        fallbacks_out.append(&mut picture_out);
        self.files.note_sent_messages(&fallbacks_out);
        fallbacks_out.append(&mut file_out);
        (fallbacks_out, next_wake)
    }
}

#[allow(clippy::too_many_arguments)]
fn step_panel(
    node_id: &str,
    pid: &str,
    state: &mut PanelConversationState,
    reg: &SyncPanelRegistration,
    asset_source: &PanelConversationAssetSource,
    worker: Option<&ConversationWorker>,
    pictures: &mut ConversationPictureService,
    wake: &RepaintHook,
    now: Instant,
    fallbacks_out: &mut Vec<EnvelopePayload>,
    data_out: &mut Vec<EnvelopePayload>,
    next_wake: &mut Option<Instant>,
) {
    let Some(agent_kind) = agent_kind_from_sync_panel(reg.summary.kind) else {
        emit_fallback_to_all(
            node_id,
            pid,
            state,
            ConversationFallbackReason::NotAnAgent,
            now,
            fallbacks_out,
            next_wake,
        );
        return;
    };
    let Some(term) = &reg.terminal else {
        emit_fallback_to_all(
            node_id,
            pid,
            state,
            ConversationFallbackReason::NotAnAgent,
            now,
            fallbacks_out,
            next_wake,
        );
        return;
    };
    let term_id = term.output_wake.instance_id();
    if state.term_id != term_id || state.agent_kind != agent_kind {
        state.reset_terminal(term_id, agent_kind, worker);
    }
    match term.process_life() {
        crate::AgentProcessLife::NotStarted => {
            emit_fallback_to_all(
                node_id,
                pid,
                state,
                ConversationFallbackReason::Unavailable,
                now,
                fallbacks_out,
                next_wake,
            );
            return;
        }
        crate::AgentProcessLife::Ended => {
            emit_fallback_to_all(
                node_id,
                pid,
                state,
                ConversationFallbackReason::AgentExited,
                now,
                fallbacks_out,
                next_wake,
            );
            return;
        }
        crate::AgentProcessLife::Alive => {}
    }
    if reg.summary.attention == SyncAttention::Exited as i32 {
        emit_fallback_to_all(
            node_id,
            pid,
            state,
            ConversationFallbackReason::AgentExited,
            now,
            fallbacks_out,
            next_wake,
        );
        return;
    }

    state.poll_worker_results(asset_source, pictures.issued_seq(), now);
    (state.scroll_tracker).set_sent_pictures(asset_source.sent_pictures.as_ref());
    submit_panel_build_if_due(state, term, worker, wake, now, next_wake);

    if state.alternate_screen {
        emit_fallback_to_all(
            node_id,
            pid,
            state,
            ConversationFallbackReason::AlternateScreen,
            now,
            fallbacks_out,
            next_wake,
        );
        return;
    }

    state.queue_picture_observations(pictures, pid, wake, now, next_wake);
    state.publish_due_picture_stamps(now, next_wake);
    state.answer_current_cursor(now);
    let Some(doc) = state.current_doc.clone() else {
        return;
    };
    emit_panel_document(node_id, pid, state, &doc, now, fallbacks_out, data_out, next_wake);
    if state.older_history.has_pending()
        && let Some(worker) = worker
    {
        history::step_older_history(node_id, pid, state, &doc, term, worker, now, data_out, next_wake);
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_panel_document(
    node_id: &str,
    pid: &str,
    state: &mut PanelConversationState,
    doc: &ConversationDocument,
    now: Instant,
    fallbacks_out: &mut Vec<EnvelopePayload>,
    data_out: &mut Vec<EnvelopePayload>,
    next_wake: &mut Option<Instant>,
) {
    if let Some(fallback) = SentFallback::for_document(doc, state.start_page) {
        emit_fallback_to_all(node_id, pid, state, fallback, now, fallbacks_out, next_wake);
        return;
    }
    emit_document_updates(node_id, pid, state, now, fallbacks_out, data_out, next_wake);
}

fn submit_panel_build_if_due(
    state: &mut PanelConversationState,
    term: &crate::terminal::SyncTerminalHandle,
    worker: Option<&ConversationWorker>,
    wake: &RepaintHook,
    now: Instant,
    next_wake: &mut Option<Instant>,
) {
    let cur_gen = term.output_wake.generation();
    let unchanged = state.last_submitted_gen == Some(cur_gen) && !state.scroll_tracker.has_new_sent_pictures();
    if unchanged && !state.older_history.needs_tail_seed() {
        return;
    }
    let build_due = state
        .last_build_submitted_at
        .map(|last| last + CONVERSATION_MIN_BUILD_INTERVAL);
    if let Some(due) = build_due
        && now < due
    {
        *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
        return;
    }
    // The only extraction of this panel: the live tail and the history pages share its lines.
    let snapshot = term.extract_conversation_snapshot(&mut state.scroll_tracker);
    let restarted = history::restarts_line_space(snapshot.transition());
    if restarted {
        state.restart_line_space();
    }
    state.tail_extent = TailHistoryExtent::from_snapshot(&snapshot);
    state.alternate_screen = snapshot.is_alternate_screen();
    if state.alternate_screen {
        state.prompt_suggestion = None;
    }
    state.last_submitted_gen = Some(cur_gen);
    let (id, kind, life) = (state.worker_id, state.agent_kind, term.process_life());
    state
        .older_history
        .observe_snapshot(&snapshot, id, kind, life, worker, wake, now);
    if state.alternate_screen || (unchanged && !restarted) {
        return;
    }
    let Some(worker) = worker else {
        return;
    };
    state.next_request_seq = state.next_request_seq.saturating_add(1);
    let req = BuildRequest {
        panel_id: state.worker_id,
        request_seq: state.next_request_seq,
        agent_kind: state.agent_kind,
        snapshot,
        reply_tx: state.reply_tx.clone(),
        repaint: Some(Arc::clone(wake)),
    };
    if worker.submit(req) {
        state.last_build_submitted_at = Some(now);
    } else {
        state.last_submitted_gen = None;
        let retry = now + CONVERSATION_MIN_BUILD_INTERVAL;
        *next_wake = Some(next_wake.map_or(retry, |prev| prev.min(retry)));
    }
}

fn emit_fallback_to_all(
    node_id: &str,
    panel_id: &str,
    state: &mut PanelConversationState,
    fallback: impl Into<SentFallback>,
    now: Instant,
    out: &mut Vec<EnvelopePayload>,
    next_wake: &mut Option<Instant>,
) {
    let fallback = fallback.into();
    state.drop_unconfirmed_revisions();
    state.older_history.served = resume::ServedPages::None;
    state.clear_history_access();
    let stream_epoch = state.stream_epoch;
    for (&subscriber_id, sub) in &mut state.subscribers {
        let state_changed = sub.last_sent_fallback != Some(fallback);
        if !state_changed && !sub.force_reply {
            continue;
        }
        if let Some(last_at) = sub.last_sent_at {
            let due = last_at + CONVERSATION_MIN_UPDATE_INTERVAL;
            if now < due {
                *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
                continue;
            }
        }
        out.push(fallback_payload(
            node_id,
            panel_id,
            subscriber_id,
            stream_epoch,
            fallback,
        ));
        sub.last_sent_fallback = Some(fallback);
        sub.last_sent_revision = 0;
        sub.needs_full = true;
        sub.force_reply = false;
        sub.resume_base = None;
        sub.last_sent_at = Some(now);
    }
}

fn emit_document_updates(
    node_id: &str,
    panel_id: &str,
    state: &mut PanelConversationState,
    now: Instant,
    fallbacks_out: &mut Vec<EnvelopePayload>,
    data_out: &mut Vec<EnvelopePayload>,
    next_wake: &mut Option<Instant>,
) {
    let mut sub_ids: Vec<u64> = state.subscribers.keys().copied().collect();
    sub_ids.sort_unstable();
    for subscriber_id in sub_ids {
        let (Some(sub), Some(doc)) = (state.subscribers.get(&subscriber_id), &state.current_doc) else {
            continue;
        };
        let needs_send = sub.needs_full
            || sub.force_reply
            || sub.last_sent_fallback.is_some()
            || sub.resume_base.is_some()
            || sub.last_sent_revision != doc.revision;
        if !needs_send {
            continue;
        }
        if let Some(last_at) = sub.last_sent_at {
            let due = last_at + CONVERSATION_MIN_UPDATE_INTERVAL;
            if now < due {
                *next_wake = Some(next_wake.map_or(due, |prev| prev.min(due)));
                continue;
            }
        }

        let force_reply = sub.force_reply;
        let base_rev = if sub.needs_full || sub.last_sent_fallback.is_some() {
            None
        } else {
            sub.resume_base
                .or_else(|| (sub.last_sent_revision > 0).then_some((state.stream_epoch, sub.last_sent_revision)))
        };

        let sent = build_delta(node_id, panel_id, subscriber_id, base_rev, force_reply, state)
            .or_else(|| build_full_payloads(node_id, panel_id, subscriber_id, state));

        if let Some(payloads) = sent {
            let emitted = !payloads.is_empty();
            data_out.extend(payloads);
            state.history.mark_newest_sent();
            // A change that went in parts gave the document a new revision.
            if let (Some(sub_mut), Some(doc)) = (state.subscribers.get_mut(&subscriber_id), &state.current_doc) {
                sub_mut.last_sent_revision = doc.revision;
                sub_mut.last_sent_fallback = None;
                sub_mut.needs_full = false;
                sub_mut.force_reply = false;
                sub_mut.resume_base = None;
                if emitted {
                    if state.tail_extent.has_more_above {
                        sub_mut.record_history_base(doc.revision);
                    }
                    sub_mut.last_sent_at = Some(now);
                }
            }
        } else if let Some(sub_mut) = state.subscribers.get_mut(&subscriber_id)
            && (sub_mut.last_sent_fallback != Some(ConversationFallbackReason::Unavailable.into())
                || sub_mut.force_reply)
        {
            fallbacks_out.push(fallback_payload(
                node_id,
                panel_id,
                subscriber_id,
                state.stream_epoch,
                ConversationFallbackReason::Unavailable,
            ));
            state.older_history.forget_sent_files(subscriber_id);
            sub_mut.history_bases.clear();
            sub_mut.last_sent_fallback = Some(ConversationFallbackReason::Unavailable.into());
            sub_mut.last_sent_revision = 0;
            sub_mut.needs_full = true;
            sub_mut.force_reply = false;
            sub_mut.resume_base = None;
            sub_mut.last_sent_at = Some(now);
        }
    }
}
