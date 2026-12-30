mod held;

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    BoardSummary, ConversationDelta, ConversationFallback, ConversationFileChunk, ConversationFull,
    ConversationHistoryPage, ConversationPictureChunk, ConversationResync, ConversationSubscribe,
    ConversationUnsubscribe, EnvelopePayload, MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE, PanelRef,
    conversation_history_usable_on_connection, conversation_usable_on_connection, validate_sync_id,
};

use self::held::HeldConversations;
use super::conversation_file_client::{
    ConversationFileFetchError, ConversationFileFetchHandle, ConversationFileFetchRequest, ConversationFileWake,
};
use super::conversation_files::ConversationFileSubState;
use super::conversation_history::ConversationHistorySubState;
use super::conversation_pictures::{
    ConversationPictureDelivery, ConversationPictureFetchRequest, ConversationPictureRequestRefusal,
    ConversationPictureSubState,
};
use super::{PanelKey, SubRun, SyncSubscriber, send_payload};
use crate::panel::conversation::RepaintHook;
use crate::sync::conversation::{DeltaApplyOutcome, RemoteConversationSnapshot, RemoteConversationState};

/// Initial backoff before retrying an unanswered `ConversationResync` for a panel.
pub const CONVERSATION_RESYNC_INITIAL_BACKOFF: Duration = Duration::from_secs(1);

/// Maximum backoff between retries of an unanswered `ConversationResync` for a panel.
pub const CONVERSATION_RESYNC_MAX_BACKOFF: Duration = Duration::from_secs(30);

/// Maximum total `ConversationResync` attempts sent per gap episode before waiting for a
/// fresh full document, fallback, or reconnect.
pub const CONVERSATION_RESYNC_MAX_RETRIES: u32 = 5;

#[derive(Clone, Copy, Debug)]
struct ResyncWaitState {
    stream_epoch: u64,
    last_revision: u64,
    attempts: u32,
    next_retry_at: Instant,
}

fn resync_backoff_for_attempt(attempt: u32) -> Duration {
    let shift = attempt.saturating_sub(1).min(16);
    CONVERSATION_RESYNC_INITIAL_BACKOFF
        .saturating_mul(1u32 << shift)
        .min(CONVERSATION_RESYNC_MAX_BACKOFF)
}

fn merge_resync_base(existing: (u64, u64), incoming: (u64, u64)) -> (u64, u64) {
    if existing.0 == 0 || incoming.0 == 0 || existing.0 != incoming.0 {
        (0, 0)
    } else {
        (existing.0, existing.1.min(incoming.1))
    }
}

#[derive(Default)]
pub(super) struct ConversationSubState {
    hub_supported: bool,
    desired: Vec<PanelRef>,
    sent: HashSet<PanelKey>,
    dirty: bool,
    /// States of the panels in `desired`. The state of a panel that left it goes to `held`.
    states: HashMap<PanelKey, RemoteConversationState>,
    held: HeldConversations,
    pub(super) waiting_groups: HashMap<PanelKey, super::queued_questions::WaitingGroup>,
    /// Deduplicated per-panel resync queue (`key -> (stream_epoch, last_revision)`), strictly
    /// bounded by `MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE` so one noisy panel can never evict another.
    pending_resyncs: HashMap<PanelKey, (u64, u64)>,
    resync_order: VecDeque<PanelKey>,
    /// Per-panel in-flight resync backoff tracker so each gap asks ONCE and waits.
    in_flight_resyncs: HashMap<PanelKey, ResyncWaitState>,
    history: ConversationHistorySubState,
    pictures: ConversationPictureSubState,
    files: ConversationFileSubState,
}

impl ConversationSubState {
    pub(super) fn hub_supported(&self) -> bool {
        self.hub_supported
    }

    pub(super) fn history_supported(&self) -> bool {
        self.history.supported()
    }

    pub(super) fn pictures_supported(&self) -> bool {
        self.pictures.supported()
    }

    pub(super) fn files_supported(&self) -> bool {
        self.files.supported()
    }

    pub(super) fn enqueue_file(
        &mut self,
        req: ConversationFileFetchRequest,
        wake_io: Option<ConversationFileWake>,
    ) -> Result<ConversationFileFetchHandle, ConversationFileFetchError> {
        self.files.enqueue(req, wake_io)
    }

    pub(super) fn apply_file_chunk(&mut self, chunk: ConversationFileChunk, now: Instant) {
        self.files.apply_chunk(chunk, now);
    }

    pub(super) fn pictures_session_epoch(&self) -> u64 {
        self.pictures.session_epoch()
    }

    pub(super) fn try_request_picture(
        &mut self,
        req: ConversationPictureFetchRequest,
        correlation_id: u64,
        reply_tx: Sender<ConversationPictureDelivery>,
        wake: Option<RepaintHook>,
        now: Instant,
    ) -> Result<u64, ConversationPictureRequestRefusal> {
        self.pictures.try_request(req, correlation_id, reply_tx, wake, now)
    }

    pub(super) fn cancel_picture(&mut self, request_id: u64) -> bool {
        self.pictures.cancel(request_id)
    }

    pub(super) fn apply_picture_chunk(&mut self, chunk: &ConversationPictureChunk, now: Instant) {
        self.pictures.apply_chunk(chunk, now);
    }

    pub(super) fn has_pending_outbound(&self, now: Instant) -> bool {
        (self.hub_supported
            && (self.dirty
                || !self.resync_order.is_empty()
                || self.history.has_pending_outbound(now)
                || self
                    .in_flight_resyncs
                    .values()
                    .any(|w| w.attempts < CONVERSATION_RESYNC_MAX_RETRIES && now >= w.next_retry_at)))
            || self.pictures.has_pending_work(now)
            || self.files.has_pending_outbound(now)
    }

    pub(super) fn next_resync_wait(&self, now: Instant) -> Option<Duration> {
        let resync_wait = if self.hub_supported {
            self.in_flight_resyncs
                .values()
                .filter(|w| w.attempts < CONVERSATION_RESYNC_MAX_RETRIES)
                .map(|w| w.next_retry_at.saturating_duration_since(now))
                .min()
        } else {
            None
        };
        let pic_wait = self.pictures.next_timeout_wait(now);
        let file_wait = self.files.next_timeout_wait(now);
        let history_wait = if self.hub_supported {
            self.history.next_wait(now)
        } else {
            None
        };
        [resync_wait, history_wait, pic_wait, file_wait]
            .into_iter()
            .flatten()
            .min()
    }

    pub(super) fn connected(&mut self, local_enabled: bool, caps: &[String], store_changed: bool) {
        self.hub_supported = conversation_usable_on_connection(local_enabled, caps);
        self.waiting_groups.clear();
        self.pictures.connected(local_enabled, caps);
        self.files.connected(local_enabled, caps);
        self.sent.clear();
        self.clear_pending_resyncs();
        self.history.reset(
            conversation_history_usable_on_connection(local_enabled, caps),
            &mut self.states,
        );
        self.held.clear();
        if store_changed {
            self.states.clear();
        } else {
            for state in self.states.values_mut() {
                state.reset_connection();
            }
        }
        self.dirty = self.hub_supported && !self.desired.is_empty();
    }

    pub(super) fn disconnected(&mut self) {
        self.hub_supported = false;
        self.waiting_groups.clear();
        self.pictures.disconnected();
        self.files.disconnected();
        self.sent.clear();
        self.clear_pending_resyncs();
        self.history.reset(false, &mut self.states);
        self.held.clear();
        for state in self.states.values_mut() {
            state.reset_connection();
        }
    }

    pub(super) fn set_desired(&mut self, clean: Vec<PanelRef>) -> bool {
        if self.desired == clean {
            return false;
        }
        let wanted: HashSet<PanelKey> = clean.iter().map(|r| (r.node_id.clone(), r.panel_id.clone())).collect();
        let now = Instant::now();
        for r in std::mem::replace(&mut self.desired, clean) {
            let key = (r.node_id, r.panel_id);
            if !wanted.contains(&key) {
                self.pictures.on_panel_unsubscribed(&key.0, &key.1);
                self.files.on_panel_unsubscribed(&key.0, &key.1);
                self.hold_state(key, now);
            }
        }
        for key in &wanted {
            if !self.states.contains_key(key) {
                // A panel can come back before its unsubscribe goes out. Messages of the old
                // subscription can be lost, so the panel needs a new one with its cursor.
                self.sent.remove(key);
                if let Some(state) = self.held.take(key, now) {
                    self.states.insert(key.clone(), state);
                }
            }
        }
        self.waiting_groups.retain(|k, _| wanted.contains(k));
        self.pending_resyncs.retain(|k, _| wanted.contains(k));
        self.resync_order.retain(|k| wanted.contains(k));
        self.in_flight_resyncs.retain(|k, _| wanted.contains(k));
        self.history.retain_panels(&wanted);
        self.dirty = true;
        true
    }

    /// Keep the state of a panel that left the screen for a return on this connection.
    fn hold_state(&mut self, key: PanelKey, now: Instant) {
        let had_request = self.history.cancel_panel(&key);
        let Some(mut state) = self.states.remove(&key) else {
            return;
        };
        if had_request {
            state.note_history_request_dropped();
        }
        if self.hub_supported {
            self.held.hold(key, state, now);
        }
    }

    /// Drop the held state of each panel that is not live on the board.
    pub(super) fn retain_live_held(&mut self, board: &BoardSummary) {
        self.held.retain_live(board, Instant::now());
    }

    pub(super) fn take_outbound(&mut self, now: Instant) -> Vec<EnvelopePayload> {
        if !self.hub_supported {
            self.dirty = false;
            self.clear_pending_resyncs();
            return Vec::new();
        }
        let mut out = Vec::new();
        if std::mem::take(&mut self.dirty) {
            let wanted: HashSet<PanelKey> = self
                .desired
                .iter()
                .map(|r| (r.node_id.clone(), r.panel_id.clone()))
                .collect();
            let removed: Vec<PanelKey> = self.sent.iter().filter(|k| !wanted.contains(*k)).cloned().collect();
            for key in removed {
                self.sent.remove(&key);
                self.clear_panel_resync(&key);
                self.pictures.on_panel_unsubscribed(&key.0, &key.1);
                self.files.on_panel_unsubscribed(&key.0, &key.1);
                out.push(EnvelopePayload::ConversationUnsubscribe(ConversationUnsubscribe {
                    node_id: key.0,
                    panel_id: key.1,
                    subscriber_id: 0,
                }));
            }
            for r in &self.desired {
                let key = (r.node_id.clone(), r.panel_id.clone());
                if self.sent.insert(key.clone()) {
                    let state = self.states.entry(key).or_default();
                    let (stream_epoch, last_revision) = state.subscription_base();
                    out.push(EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
                        node_id: r.node_id.clone(),
                        panel_id: r.panel_id.clone(),
                        last_revision,
                        subscriber_id: 0,
                        stream_epoch,
                        tail: None,
                    }));
                }
            }
        }
        self.promote_due_resync_retries(now);
        while let Some(key) = self.resync_order.pop_front() {
            if let Some((stream_epoch, last_revision)) = self.pending_resyncs.remove(&key) {
                out.push(EnvelopePayload::ConversationResync(ConversationResync {
                    node_id: key.0,
                    panel_id: key.1,
                    last_revision,
                    subscriber_id: 0,
                    stream_epoch,
                }));
            }
        }
        self.history.take_outbound(&mut self.states, &self.sent, now, &mut out);
        self.pictures.expire_timed_out(now);
        out.extend(self.pictures.take_outbound());
        out.extend(self.files.take_outbound(now));
        out
    }

    fn promote_due_resync_retries(&mut self, now: Instant) {
        let mut due_keys: Vec<PanelKey> = self
            .in_flight_resyncs
            .iter()
            .filter_map(|(k, w)| {
                (w.attempts < CONVERSATION_RESYNC_MAX_RETRIES
                    && now >= w.next_retry_at
                    && !self.pending_resyncs.contains_key(k))
                .then_some(k.clone())
            })
            .collect();
        due_keys.sort();
        for key in due_keys {
            if self.pending_resyncs.len() >= MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE {
                break;
            }
            if let Some(wait) = self.in_flight_resyncs.get_mut(&key) {
                wait.attempts = wait.attempts.saturating_add(1);
                wait.next_retry_at = now + resync_backoff_for_attempt(wait.attempts);
                self.pending_resyncs
                    .insert(key.clone(), (wait.stream_epoch, wait.last_revision));
                self.resync_order.push_back(key);
            }
        }
    }

    fn clear_pending_resyncs(&mut self) {
        self.pending_resyncs.clear();
        self.resync_order.clear();
        self.in_flight_resyncs.clear();
    }

    fn clear_panel_resync(&mut self, key: &PanelKey) {
        if self.pending_resyncs.remove(key).is_some() {
            self.resync_order.retain(|k| k != key);
        }
        self.in_flight_resyncs.remove(key);
    }

    fn queue_resync(&mut self, key: PanelKey, stream_epoch: u64, last_revision: u64, now: Instant) {
        self.waiting_groups.remove(&key);
        let incoming = (stream_epoch, last_revision);
        if let Some(existing) = self.pending_resyncs.get_mut(&key) {
            *existing = merge_resync_base(*existing, incoming);
            if let Some(wait) = self.in_flight_resyncs.get_mut(&key) {
                (wait.stream_epoch, wait.last_revision) = *existing;
            }
            return;
        }
        if let Some(wait) = self.in_flight_resyncs.get_mut(&key) {
            if wait.attempts < CONVERSATION_RESYNC_MAX_RETRIES || now < wait.next_retry_at {
                let merged = merge_resync_base((wait.stream_epoch, wait.last_revision), incoming);
                wait.stream_epoch = merged.0;
                wait.last_revision = merged.1;
                return;
            }
            // Each attempt had its time without an answer. The home still sends changes, so this
            // gap starts again with the first attempt.
            self.in_flight_resyncs.remove(&key);
        }
        if self.pending_resyncs.len() >= MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE
            || self.in_flight_resyncs.len() >= MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE
        {
            return;
        }
        self.in_flight_resyncs.insert(
            key.clone(),
            ResyncWaitState {
                stream_epoch,
                last_revision,
                attempts: 1,
                next_retry_at: now + resync_backoff_for_attempt(1),
            },
        );
        self.pending_resyncs.insert(key.clone(), incoming);
        self.resync_order.push_back(key);
    }

    pub(super) fn apply_full(&mut self, msg: ConversationFull, now: Instant) {
        let key = (msg.node_id.clone(), msg.panel_id.clone());
        if !self.sent.contains(&key) {
            return;
        }
        let Some(entry) = self.states.get_mut(&key) else {
            return;
        };
        let prev_epoch = entry.stream_epoch();
        match entry.apply_full(msg) {
            Ok(true) => {
                entry.note_applied(now);
                super::queued_questions::observe(&mut self.waiting_groups, &key, entry, prev_epoch);
                let new_epoch = entry.stream_epoch();
                let ends_history_request = new_epoch != prev_epoch || entry.tail_ends_history();
                if new_epoch != prev_epoch {
                    self.pictures.on_panel_epoch_changed(&key.0, &key.1, new_epoch);
                }
                if ends_history_request {
                    let _ = self.history.cancel_panel(&key);
                } else {
                    self.history.full_applied(&key, now);
                }
                self.clear_panel_resync(&key);
            }
            Ok(false) => {}
            Err(_) => {
                self.queue_resync(key, 0, 0, now);
            }
        }
    }

    pub(super) fn apply_delta(&mut self, msg: ConversationDelta, now: Instant) {
        let key = (msg.node_id.clone(), msg.panel_id.clone());
        if !self.sent.contains(&key) {
            return;
        }
        let Some(entry) = self.states.get_mut(&key) else {
            return;
        };
        let prev_epoch = entry.stream_epoch();
        match entry.apply_delta(msg) {
            Ok(DeltaApplyOutcome::NeedsResync {
                stream_epoch,
                last_revision,
            }) => {
                self.queue_resync(key, stream_epoch, last_revision, now);
            }
            Err(_) => {
                self.queue_resync(key, 0, 0, now);
            }
            Ok(DeltaApplyOutcome::Applied) => {
                entry.note_applied(now);
                super::queued_questions::observe(&mut self.waiting_groups, &key, entry, prev_epoch);
                let new_epoch = entry.stream_epoch();
                // The home said that no history is above the tail (an older home at a
                // `/clear`). An open request asks for lines that the home does not serve, so it
                // ends here, as on a new stream epoch.
                let ends_history_request = new_epoch != prev_epoch || entry.tail_ends_history();
                if new_epoch != prev_epoch {
                    self.pictures.on_panel_epoch_changed(&key.0, &key.1, new_epoch);
                }
                if ends_history_request {
                    let _ = self.history.cancel_panel(&key);
                }
                self.clear_panel_resync(&key);
            }
            Ok(DeltaApplyOutcome::Duplicate) => {}
        }
    }

    pub(super) fn apply_fallback(&mut self, msg: &ConversationFallback) {
        let key = (msg.node_id.clone(), msg.panel_id.clone());
        if !self.sent.contains(&key) {
            return;
        }
        let Some(state) = self.states.get_mut(&key) else {
            return;
        };
        state.apply_wire_fallback(msg);
        self.waiting_groups.remove(&key);
        self.pictures.on_panel_fallback(&key.0, &key.1);
        let _ = self.history.cancel_panel(&key);
        self.clear_panel_resync(&key);
    }

    pub(super) fn request_older_page(&mut self, node_id: &str, panel_id: &str, now: Instant) -> bool {
        let key = (node_id.to_owned(), panel_id.to_owned());
        self.history.request(&key, &mut self.states, now)
    }

    pub(super) fn release_older_pages(&mut self, node_id: &str, panel_id: &str) -> bool {
        let key = (node_id.to_owned(), panel_id.to_owned());
        let had_request = self.history.cancel_panel(&key);
        let Some(state) = self.states.get_mut(&key) else {
            return false;
        };
        let released = state.release_older_pages();
        if had_request && !released {
            // The view asked for this position already. Without a new generation it does not
            // ask again when the person scrolls up again.
            state.note_history_request_dropped();
        }
        released || had_request
    }

    pub(super) fn apply_history_page(&mut self, msg: ConversationHistoryPage, now: Instant) {
        if self.sent.contains(&(msg.node_id.clone(), msg.panel_id.clone())) {
            self.history.apply_page(msg, &mut self.states, now);
        }
    }

    pub(super) fn snapshot(&self, node_id: &str, panel_id: &str) -> Option<RemoteConversationSnapshot> {
        let key = (node_id.to_owned(), panel_id.to_owned());
        let loading_older = self.history.is_loading(&key);
        self.states
            .get(&key)
            .map(|state| state.snapshot_with_loading(loading_older))
    }

    pub(super) fn mark_observed(&mut self, node_id: &str, panel_id: &str, stream_epoch: u64, revision: u64) {
        if let Some(state) = self.states.get_mut(&(node_id.to_owned(), panel_id.to_owned())) {
            state.mark_observed(stream_epoch, revision);
        }
    }
}

impl SyncSubscriber {
    /// Whether conversation streaming is usable on the current connection (local feature enabled and
    /// the hub advertised both `conversation-v1` and `conversation-epoch-v1` in `Welcome`).
    #[must_use]
    pub fn hub_supports_conversation(&self) -> bool {
        self.0.lock().conversation.hub_supported()
    }

    /// Whether older conversation history paging is usable on the current connection.
    #[must_use]
    pub fn hub_supports_conversation_history(&self) -> bool {
        self.0.lock().conversation.history_supported()
    }

    /// Request one older conversation history page from the home for `(node_id, panel_id)`.
    #[must_use]
    pub fn request_older_conversation_page(&self, node_id: &str, panel_id: &str) -> bool {
        let mut st = self.0.lock();
        if st.conversation.request_older_page(node_id, panel_id, Instant::now()) {
            self.0.wake(st);
            true
        } else {
            false
        }
    }

    /// Release loaded older conversation history pages for `(node_id, panel_id)` (for example at live bottom).
    #[must_use]
    pub fn release_older_conversation_pages(&self, node_id: &str, panel_id: &str) -> bool {
        self.0.lock().conversation.release_older_pages(node_id, panel_id)
    }

    /// Replace the active set of remote panels subscribed for `conversation-v1` updates.
    pub fn set_conversation_subscriptions(&self, panels: Vec<PanelRef>) {
        let cap = MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE;
        let (mut seen, mut clean) = (HashSet::with_capacity(panels.len().min(cap)), Vec::new());
        for r in panels {
            if clean.len() >= cap {
                break;
            }
            let valid = validate_sync_id(&r.node_id, "id").is_ok() && validate_sync_id(&r.panel_id, "id").is_ok();
            if valid && seen.insert((r.node_id.clone(), r.panel_id.clone())) {
                clean.push(r);
            }
        }
        let mut st = self.0.lock();
        if st.conversation.set_desired(clean) {
            self.0.wake(st);
        }
    }

    /// Snapshot of the synchronized conversation state for `(node_id, panel_id)`, if subscribed.
    #[must_use]
    pub fn remote_conversation(&self, node_id: &str, panel_id: &str) -> Option<RemoteConversationSnapshot> {
        self.0.lock().conversation.snapshot(node_id, panel_id)
    }

    /// Mark `(stream_epoch, revision)` of `(node_id, panel_id)` as observed by the view.
    pub fn mark_conversation_observed(&self, node_id: &str, panel_id: &str, stream_epoch: u64, revision: u64) {
        self.0
            .lock()
            .conversation
            .mark_observed(node_id, panel_id, stream_epoch, revision);
    }
}

pub(super) fn flush_conversation_outbound(ctx: &mut SubRun<'_>) -> (bool, bool) {
    let payloads = ctx.2.lock().conversation.take_outbound(Instant::now());
    if payloads.is_empty() {
        return (true, false);
    }
    for payload in payloads {
        if send_payload(ctx.0, payload).is_err() {
            return (false, true);
        }
    }
    (true, true)
}

pub(super) fn apply_conversation_full(ctx: &mut SubRun<'_>, msg: ConversationFull) -> bool {
    ctx.2.lock().conversation.apply_full(msg, Instant::now());
    true
}

pub(super) fn apply_conversation_delta(ctx: &mut SubRun<'_>, msg: ConversationDelta) -> bool {
    ctx.2.lock().conversation.apply_delta(msg, Instant::now());
    true
}

pub(super) fn apply_conversation_fallback(ctx: &mut SubRun<'_>, msg: &ConversationFallback) -> bool {
    ctx.2.lock().conversation.apply_fallback(msg);
    true
}

pub(super) fn apply_conversation_picture_chunk(ctx: &mut SubRun<'_>, msg: &ConversationPictureChunk) -> bool {
    ctx.2.lock().conversation.apply_picture_chunk(msg, Instant::now());
    true
}

pub(super) fn apply_conversation_history_page(ctx: &mut SubRun<'_>, msg: ConversationHistoryPage) -> bool {
    ctx.2.lock().conversation.apply_history_page(msg, Instant::now());
    true
}

#[cfg(test)]
mod tests {
    mod off_screen;
    mod offline;
    mod slow_history;

    use horizon_sync_protocol::{CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1};

    use horizon_sync_protocol::{
        CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS, ConversationFallbackReason, ConversationHistoryOutcome,
        ConversationHistoryRequest,
    };

    use super::super::conversation_history::{
        CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF, CONVERSATION_HISTORY_RETRY_MAX_BACKOFF,
    };
    use super::*;

    #[test]
    fn old_hub_without_capability_never_emits_conversation_frames() {
        let now = Instant::now();
        let mut st = ConversationSubState::default();
        assert!(st.set_desired(vec![PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        }]));

        // 1. Hub omits both conversation tokens.
        st.connected(true, &["line_log_v2".into(), "paged_scrollback_v2".into()], false);
        assert!(!st.hub_supported());
        assert!(!st.has_pending_outbound(now));
        assert!(st.take_outbound(now).is_empty());

        // 2. Deployed pre-epoch hub advertises only `conversation-v1` (no `conversation-epoch-v1`).
        st.disconnected();
        st.connected(true, &[CAPABILITY_CONVERSATION_V1.into()], false);
        assert!(!st.hub_supported());
        assert!(!st.has_pending_outbound(now));
        assert!(st.take_outbound(now).is_empty());

        // 3. Hub has both tokens, but local peer has conversation disabled.
        st.disconnected();
        st.connected(
            false,
            &[
                CAPABILITY_CONVERSATION_V1.into(),
                CAPABILITY_CONVERSATION_EPOCH_V1.into(),
            ],
            false,
        );
        assert!(!st.hub_supported());
        assert!(!st.has_pending_outbound(now));
        assert!(st.take_outbound(now).is_empty());

        // 4. Reconnect to an upgraded hub advertising BOTH tokens with local peer enabled: subscribe is emitted.
        st.disconnected();
        st.connected(
            true,
            &[
                CAPABILITY_CONVERSATION_V1.into(),
                CAPABILITY_CONVERSATION_EPOCH_V1.into(),
            ],
            false,
        );
        assert!(st.hub_supported());
        assert!(st.has_pending_outbound(now));
        let out = st.take_outbound(now);
        assert_eq!(out.len(), 1);
        assert!(matches!(
            &out[0],
            EnvelopePayload::ConversationSubscribe(sub)
                if sub.node_id == "node-home"
                    && sub.panel_id == "pa-1"
                    && sub.stream_epoch == 0
                    && sub.last_revision == 0
        ));
    }

    #[test]
    fn noisy_panel_resyncs_deduplicate_and_never_evict_other_panels() {
        let mut now = Instant::now();
        let mut st = ConversationSubState::default();
        st.connected(
            true,
            &[
                CAPABILITY_CONVERSATION_V1.into(),
                CAPABILITY_CONVERSATION_EPOCH_V1.into(),
            ],
            false,
        );
        assert!(st.set_desired(vec![
            PanelRef {
                node_id: "node-home".into(),
                panel_id: "quiet".into(),
            },
            PanelRef {
                node_id: "node-home".into(),
                panel_id: "noisy".into(),
            },
        ]));
        let _ = st.take_outbound(now);

        let gap_delta = |panel_id: &str, base_revision: u64, revision: u64| ConversationDelta {
            node_id: "node-home".into(),
            panel_id: panel_id.into(),
            subscriber_id: 0,
            base_revision,
            revision,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 10,
            agent_sent_files: None,
            ..Default::default()
        };

        // Trigger one resync on quiet panel, then 200 gap deltas on noisy panel.
        st.apply_delta(gap_delta("quiet", 5, 6), now);
        for rev in 1..=200u64 {
            st.apply_delta(gap_delta("noisy", rev, rev + 1), now);
        }

        let out = st.take_outbound(now);
        assert_eq!(out.len(), 2, "each panel gets exactly one deduplicated resync");
        assert!(out.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationResync(r) if r.panel_id == "quiet"
        )));
        assert!(out.iter().any(|p| matches!(
            p,
            EnvelopePayload::ConversationResync(r) if r.panel_id == "noisy"
        )));

        // Further gap deltas while waiting for the resync reply must NOT emit another resync immediately.
        st.apply_delta(gap_delta("noisy", 300, 301), now);
        assert!(
            st.take_outbound(now).is_empty(),
            "receiver must ask ONCE and wait before retrying"
        );

        // Bounded retry with exponential backoff up to CONVERSATION_RESYNC_MAX_RETRIES, then silent.
        let mut total_sent = 1u32;
        for attempt in 2..=CONVERSATION_RESYNC_MAX_RETRIES + 3 {
            let step = resync_backoff_for_attempt(attempt - 1);
            now += step;
            let retry_out = st.take_outbound(now);
            let noisy_retries = retry_out
                .iter()
                .filter(|p| matches!(p, EnvelopePayload::ConversationResync(r) if r.panel_id == "noisy"))
                .count();
            if attempt <= CONVERSATION_RESYNC_MAX_RETRIES {
                assert_eq!(noisy_retries, 1, "attempt {attempt} must emit one backoff retry");
                total_sent += 1;
            } else {
                assert_eq!(
                    noisy_retries, 0,
                    "retries must stop after CONVERSATION_RESYNC_MAX_RETRIES"
                );
            }
        }
        assert_eq!(total_sent, CONVERSATION_RESYNC_MAX_RETRIES);
    }

    #[test]
    fn sync_a_later_gap_asks_again_after_unanswered_resyncs() {
        let t0 = Instant::now();
        let mut st = history_ready_state(t0);
        let gap = |base_revision| ConversationDelta {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
            base_revision,
            revision: base_revision + 1,
            stream_epoch: 10,
            ..Default::default()
        };
        // Count the requests of one minute. A gap comes at the start and then every `period`.
        let mut minute = |start: u64, period: u64| {
            (start..start + 60)
                .map(|secs| {
                    let now = t0 + Duration::from_secs(secs);
                    if (secs - start).is_multiple_of(period) {
                        st.apply_delta(gap(secs + 5), now);
                    }
                    st.take_outbound(now)
                        .iter()
                        .filter(|p| matches!(p, EnvelopePayload::ConversationResync(_)))
                        .count()
                })
                .sum::<usize>()
        };
        let attempts = CONVERSATION_RESYNC_MAX_RETRIES as usize;
        assert_eq!(minute(0, 60), attempts, "one gap uses its attempts and is then silent");
        assert_eq!(minute(60, 60), attempts, "a later gap asks again");
        // The attempts of one round need 31 seconds, so frequent gaps start two rounds in a minute.
        assert_eq!(minute(120, 1), 2 * attempts, "frequent gaps do not ask more");
    }

    fn make_multi_chunk_doc(rev: u64, marker: char) -> horizon_conversation::ConversationDocument {
        use horizon_conversation::{
            Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node, StatusLine,
        };

        let chunk_text = marker.to_string().repeat(120_000);
        ConversationDocument {
            has_conversation_form: true,
            blocks: (1..=10u64)
                .map(|id| Block {
                    id: BlockId::new(id),
                    body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                        text: chunk_text.clone(),
                        style: InlineStyle::NONE,
                        link: None,
                    }])]),
                })
                .collect(),
            status: Some(StatusLine {
                text: format!("Rev {rev}"),
            }),
            revision: rev,
            ..ConversationDocument::default()
        }
    }

    fn conversation_caps() -> Vec<String> {
        vec![
            CAPABILITY_CONVERSATION_V1.to_owned(),
            CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
        ]
    }

    #[test]
    fn pending_previews_wait_for_the_whole_reply_on_reconnect() {
        use horizon_sync_protocol::conversation_full_chunks_from_document;

        let mut doc = make_multi_chunk_doc(7, 'n');
        doc.queued_previews = vec!["The upper path".into(), "The upper path".into()];
        let full = conversation_full_chunks_from_document("node-home", "pa-1", 0, 42, &doc).expect("full");
        assert!(full.len() > 1);
        let caps = conversation_caps();
        let now = Instant::now();
        let mut st = ConversationSubState::default();
        st.connected(true, &caps, false);
        assert!(st.set_desired(vec![PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        }]));
        let _ = st.take_outbound(now);
        for chunk in full.iter().cloned() {
            st.apply_full(chunk, now);
        }
        let snapshot = |s: &ConversationSubState| s.snapshot("node-home", "pa-1").expect("held tail");
        let held = snapshot(&st);
        assert!(!held.needs_resync);

        for explicit_disconnect in [true, false] {
            if explicit_disconnect {
                st.disconnected();
            }
            st.connected(true, &caps, false);
            let waiting = snapshot(&st);
            assert!(
                waiting.needs_resync,
                "the previous connection cannot confirm the pending list"
            );
            assert_eq!(waiting.status, held.status);
            assert!(matches!(st.take_outbound(now).as_slice(),
                [EnvelopePayload::ConversationSubscribe(sub)] if sub.last_revision == 0 && sub.stream_epoch == 0));
            for chunk in full.iter().cloned() {
                assert!(snapshot(&st).needs_resync);
                st.apply_full(chunk, now);
            }
            let confirmed = snapshot(&st);
            assert!(!confirmed.needs_resync);
            assert_eq!(confirmed.status, held.status);
            assert!(st.take_outbound(now).is_empty());
        }

        doc.queued_previews.clear();
        doc.revision += 1;
        for chunk in conversation_full_chunks_from_document("node-home", "pa-1", 0, 42, &doc).expect("updated") {
            st.apply_full(chunk, now);
        }
        st.disconnected();
        st.connected(true, &caps, false);
        assert!(!snapshot(&st).needs_resync);
        assert!(matches!(st.take_outbound(now).as_slice(),
            [EnvelopePayload::ConversationSubscribe(sub)] if sub.last_revision == 8 && sub.stream_epoch == 42));
    }

    #[test]
    fn reconnect_mid_three_chunk_full_converges_without_resync_storm() {
        use horizon_sync_protocol::conversation_full_chunks_from_document;

        let caps = conversation_caps();
        let now = Instant::now();
        let mut st = ConversationSubState::default();
        st.connected(true, &caps, false);
        assert!(st.set_desired(vec![PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        }]));
        let _ = st.take_outbound(now);

        let doc = make_multi_chunk_doc(7, 'm');
        let chunks = conversation_full_chunks_from_document("node-home", "pa-1", 0, 42, &doc).expect("chunks");
        assert!(chunks.len() >= 3, "expected at least 3 chunks, got {}", chunks.len());
        let key = ("node-home".to_owned(), "pa-1".to_owned());

        // Receive chunk 0 of the 3-chunk full, then disconnect and reconnect to the same store.
        st.apply_full(chunks[0].clone(), now);
        assert_eq!(
            st.states.get(&key).map(RemoteConversationState::buffered_chunks),
            Some(1)
        );
        st.disconnected();
        assert_eq!(
            st.states.get(&key).map(RemoteConversationState::buffered_chunks),
            Some(0)
        );

        st.connected(true, &caps, false);
        let sub_out = st.take_outbound(now);
        assert_eq!(sub_out.len(), 1);
        assert!(matches!(
            &sub_out[0],
            EnvelopePayload::ConversationSubscribe(sub)
                if sub.node_id == "node-home"
                    && sub.panel_id == "pa-1"
                    && sub.stream_epoch == 0
                    && sub.last_revision == 0
        ));

        // Home resends the complete 3-chunk full for the SAME (stream_epoch, revision).
        for chunk in chunks.iter().cloned() {
            st.apply_full(chunk, now);
            assert!(st.take_outbound(now).is_empty(), "complete resend must not resync");
        }

        let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
        assert_eq!(snap.stream_epoch, 42);
        assert!(!snap.needs_resync);
        assert_eq!(
            snap.status,
            crate::sync::conversation::RemoteConversationStatus::Document(std::sync::Arc::new(doc))
        );

        // Reconnect (same store without prior disconnect), fallback, and unsubscribe clear partial state.
        st.apply_full(chunks[0].clone(), now);
        st.connected(true, &caps, false);
        assert_eq!(
            st.states.get(&key).map(RemoteConversationState::buffered_chunks),
            Some(0)
        );
        let _ = st.take_outbound(now);

        st.apply_full(chunks[0].clone(), now);
        st.apply_fallback(&ConversationFallback {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
            subscriber_id: 0,
            reason: ConversationFallbackReason::AlternateScreen as i32,
            stream_epoch: 0,
            approval_open: false,
            start_page: false,
        });
        assert_eq!(
            st.states.get(&key).map(RemoteConversationState::buffered_chunks),
            Some(0)
        );
        assert_eq!(
            st.snapshot("node-home", "pa-1").map(|snap| snap.approval_open),
            Some(false)
        );

        // An open approval at the home: the snapshot carries the flag, and a later fallback
        // without the flag clears it.
        let mut approval = ConversationFallback {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
            subscriber_id: 0,
            reason: ConversationFallbackReason::Unavailable as i32,
            stream_epoch: 0,
            approval_open: true,
            start_page: false,
        };
        st.apply_fallback(&approval);
        assert_eq!(
            st.snapshot("node-home", "pa-1").map(|snap| snap.approval_open),
            Some(true)
        );
        approval.approval_open = false;
        st.apply_fallback(&approval);
        assert_eq!(
            st.snapshot("node-home", "pa-1").map(|snap| snap.approval_open),
            Some(false)
        );

        st.apply_full(chunks[0].clone(), now);
        assert!(st.set_desired(Vec::new()));
        assert!(!st.states.contains_key(&key), "unsubscribe must drop partial state");
    }

    struct TestRng(u64);

    impl TestRng {
        fn next_u64(&mut self) -> u64 {
            self.0 ^= self.0 >> 12;
            self.0 ^= self.0 << 25;
            self.0 ^= self.0 >> 27;
            self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
        }

        fn gen_range(&mut self, upper: usize) -> usize {
            usize::try_from(self.next_u64() % (upper as u64)).unwrap_or(0)
        }
    }

    struct InterleaveScenario<'a> {
        initial_chunks: Option<&'a [ConversationFull]>,
        ep_a: u64,
        chunks_a: Vec<ConversationFull>,
        ep_b: u64,
        doc_b: &'a horizon_conversation::ConversationDocument,
        chunks_b: Vec<ConversationFull>,
    }

    fn step_expected_partial(expected: &mut Option<(u64, u64, u32, u32)>, chunk: &ConversationFull) -> bool {
        if chunk.chunk_index == 0 {
            *expected = (chunk.chunk_count > 1).then_some((chunk.stream_epoch, chunk.revision, chunk.chunk_count, 1));
            false
        } else if let Some((ep, rev, cnt, next_idx)) = *expected
            && ep == chunk.stream_epoch
            && rev == chunk.revision
            && cnt == chunk.chunk_count
            && next_idx == chunk.chunk_index
        {
            *expected = (next_idx + 1 < cnt).then_some((ep, rev, cnt, next_idx + 1));
            false
        } else {
            *expected = None;
            true
        }
    }

    fn run_interleave_trial(
        scenario_idx: usize,
        trial: usize,
        scenario: &InterleaveScenario<'_>,
        rng: &mut TestRng,
        caps: &[String],
        base_now: Instant,
    ) {
        use std::sync::Arc;

        use horizon_conversation::DocumentLimits;
        use horizon_sync_protocol::{MAX_CONVERSATION_FULL_BYTES, MAX_CONVERSATION_FULL_CHUNKS};

        use crate::sync::conversation::RemoteConversationStatus;

        let key = ("node-home".to_owned(), "pa-1".to_owned());
        let mut now = base_now;
        let mut st = ConversationSubState::default();
        st.connected(true, caps, false);
        assert!(st.set_desired(vec![PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        }]));
        let _ = st.take_outbound(now);

        if let Some(init) = scenario.initial_chunks {
            for chunk in init {
                st.apply_full(chunk.clone(), now);
            }
            assert!(st.take_outbound(now).is_empty());
        }

        let mut expected_partial: Option<(u64, u64, u32, u32)> = None;
        let (mut faults, mut resyncs, mut idx_a, mut idx_b) = (0usize, 0usize, 0usize, 0usize);
        let steps = 16 + rng.gen_range(16);

        for _ in 0..steps {
            now += Duration::from_millis(10);
            let chunk = match rng.gen_range(10) {
                0..=3 => {
                    let i = idx_a % scenario.chunks_a.len();
                    idx_a = idx_a.wrapping_add(1);
                    scenario.chunks_a[i].clone()
                }
                4..=7 => {
                    let i = idx_b % scenario.chunks_b.len();
                    idx_b = idx_b.wrapping_add(1);
                    scenario.chunks_b[i].clone()
                }
                8 if rng.gen_range(2) == 0 => scenario.chunks_a[rng.gen_range(scenario.chunks_a.len())].clone(),
                8 => scenario.chunks_b[rng.gen_range(scenario.chunks_b.len())].clone(),
                _ => {
                    st.disconnected();
                    st.connected(true, caps, false);
                    let _ = st.take_outbound(now);
                    expected_partial = None;
                    continue;
                }
            };

            if step_expected_partial(&mut expected_partial, &chunk) {
                faults += 1;
            }
            st.apply_full(chunk, now);
            let step_resyncs = st
                .take_outbound(now)
                .iter()
                .filter(|p| matches!(p, EnvelopePayload::ConversationResync(_)))
                .count();
            assert!(
                step_resyncs <= 1,
                "scenario {scenario_idx} trial {trial}: <= 1 resync/step"
            );
            resyncs += step_resyncs;

            if let Some(panel_state) = st.states.get(&key) {
                assert!(panel_state.buffered_chunks() <= MAX_CONVERSATION_FULL_CHUNKS);
                assert!(panel_state.buffered_bytes() <= MAX_CONVERSATION_FULL_BYTES);
                assert!(panel_state.buffered_blocks() <= DocumentLimits::MAX_BLOCKS);
            }
        }

        assert!(
            resyncs <= faults,
            "scenario {scenario_idx} trial {trial} (ep_a={}, ep_b={}): resyncs={resyncs} > faults={faults}",
            scenario.ep_a,
            scenario.ep_b
        );

        for chunk in &scenario.chunks_b {
            now += Duration::from_millis(10);
            st.apply_full(chunk.clone(), now);
            assert!(
                st.take_outbound(now).is_empty(),
                "final delivery must emit zero resyncs"
            );
        }

        let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
        assert_eq!(snap.stream_epoch, scenario.ep_b);
        assert!(!snap.needs_resync);
        assert_eq!(
            snap.status,
            RemoteConversationStatus::Document(Arc::new(scenario.doc_b.clone()))
        );
        let panel_state = st.states.get(&key).expect("panel state");
        assert_eq!(panel_state.buffered_chunks(), 0);
        assert_eq!(panel_state.buffered_bytes(), 0);
        assert_eq!(panel_state.buffered_blocks(), 0);
    }

    #[test]
    fn property_random_chunk_interleavings_converge_with_bounded_memory_and_resyncs() {
        use horizon_sync_protocol::conversation_full_chunks_from_document;

        let caps = conversation_caps();
        let doc_base = make_multi_chunk_doc(3, 'z');
        let doc_a_same = make_multi_chunk_doc(5, 'a');
        let doc_a_old = make_multi_chunk_doc(4, 'b');
        let doc_b_new = make_multi_chunk_doc(6, 'c');
        let doc_b_ep2 = make_multi_chunk_doc(2, 'd');

        let chunks_base = conversation_full_chunks_from_document("node-home", "pa-1", 0, 100, &doc_base).expect("base");
        let scenarios = [
            InterleaveScenario {
                initial_chunks: None,
                ep_a: 100,
                chunks_a: conversation_full_chunks_from_document("node-home", "pa-1", 0, 100, &doc_a_same)
                    .expect("same a"),
                ep_b: 100,
                doc_b: &doc_a_same,
                chunks_b: conversation_full_chunks_from_document("node-home", "pa-1", 0, 100, &doc_a_same)
                    .expect("same b"),
            },
            InterleaveScenario {
                initial_chunks: None,
                ep_a: 100,
                chunks_a: conversation_full_chunks_from_document("node-home", "pa-1", 0, 100, &doc_a_old).expect("old"),
                ep_b: 100,
                doc_b: &doc_b_new,
                chunks_b: conversation_full_chunks_from_document("node-home", "pa-1", 0, 100, &doc_b_new).expect("new"),
            },
            InterleaveScenario {
                initial_chunks: Some(&chunks_base),
                ep_a: 100,
                chunks_a: conversation_full_chunks_from_document("node-home", "pa-1", 0, 100, &doc_b_new).expect("ep1"),
                ep_b: 200,
                doc_b: &doc_b_ep2,
                chunks_b: conversation_full_chunks_from_document("node-home", "pa-1", 0, 200, &doc_b_ep2).expect("ep2"),
            },
            InterleaveScenario {
                initial_chunks: Some(&chunks_base),
                ep_a: 100,
                chunks_a: conversation_full_chunks_from_document("node-home", "pa-1", 0, 100, &doc_a_old)
                    .expect("old2"),
                ep_b: 100,
                doc_b: &doc_b_new,
                chunks_b: conversation_full_chunks_from_document("node-home", "pa-1", 0, 100, &doc_b_new)
                    .expect("new2"),
            },
        ];

        let mut rng = TestRng(0xC0DE_5EED_CAFE_BABE);
        let base_now = Instant::now();
        for (scenario_idx, scenario) in scenarios.iter().enumerate() {
            assert!(scenario.chunks_a.len() >= 3);
            assert!(scenario.chunks_b.len() >= 3);
            for trial in 0..40usize {
                run_interleave_trial(scenario_idx, trial, scenario, &mut rng, &caps, base_now);
            }
        }
    }

    fn make_history_doc(rev: u64, first_line: u64) -> horizon_conversation::ConversationDocument {
        use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocument, Inline, InlineStyle, Node};
        ConversationDocument {
            has_conversation_form: true,
            blocks: vec![Block {
                id: BlockId::new(first_line),
                body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                    text: format!("Tail line {first_line}"),
                    style: InlineStyle::NONE,
                    link: None,
                }])]),
            }],
            revision: rev,
            ..ConversationDocument::default()
        }
    }

    fn make_older_page(
        req_id: u64,
        epoch: u64,
        before_line: u64,
        block_line: u64,
        has_more_above: bool,
    ) -> ConversationHistoryPage {
        use horizon_conversation::{Block, BlockBody, BlockId, Inline, InlineStyle, Node};
        use horizon_sync_protocol::conversation_history_page_chunks_from_blocks;
        let block = Block {
            id: BlockId::new(block_line),
            body: BlockBody::Agent(vec![Node::Paragraph(vec![Inline {
                text: format!("Older line {block_line}"),
                style: InlineStyle::NONE,
                link: None,
            }])]),
        };
        conversation_history_page_chunks_from_blocks(
            "node-home",
            "pa-1",
            0,
            req_id,
            epoch,
            before_line,
            &[block],
            has_more_above,
            if has_more_above { 500 } else { 0 },
            100,
        )
        .expect("page chunk")
        .pop()
        .expect("one chunk")
    }

    #[test]
    fn away_history_bounds_drops_unsolicited_duplicate_and_clears_pending_on_lifecycle() {
        use horizon_conversation::MAX_LOADED_HISTORY_PAGES;
        use horizon_sync_protocol::{CAPABILITY_CONVERSATION_HISTORY_V1, conversation_full_chunks_from_document};

        let mut caps = conversation_caps();
        caps.push(CAPABILITY_CONVERSATION_HISTORY_V1.to_owned());
        let now = Instant::now();
        let mut st = ConversationSubState::default();
        st.connected(true, &caps, false);
        assert!(st.set_desired(vec![PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        }]));
        let _ = st.take_outbound(now);

        let mut full = conversation_full_chunks_from_document("node-home", "pa-1", 0, 10, &make_history_doc(1, 50_000))
            .expect("full")
            .pop()
            .expect("one");
        full.has_more_above = true;
        full.unloaded_older_rows = 40_000;
        full.loaded_history_rows = 200;
        st.apply_full(full, now);
        let snap_before = st.snapshot("node-home", "pa-1").expect("snap");

        // 1. Unsolicited page (no in-flight request) is dropped with zero state change.
        st.apply_history_page(make_older_page(999, 10, 50_000, 49_000, true), now);
        assert_eq!(st.snapshot("node-home", "pa-1").expect("snap"), snap_before);

        // 2. Request page -> wrong request_id, out-of-order chunk, and malformed page leave state unchanged.
        assert!(st.request_older_page("node-home", "pa-1", now));
        let out = st.take_outbound(now);
        let EnvelopePayload::ConversationHistoryRequest(req1) = &out[0] else {
            panic!("expected history request");
        };
        let req1_id = req1.request_id;
        let snap_loading = st.snapshot("node-home", "pa-1").expect("loading snap");
        assert!(snap_loading.loading_older);

        st.apply_history_page(make_older_page(req1_id + 1, 10, 50_000, 49_000, true), now);
        assert_eq!(st.snapshot("node-home", "pa-1").expect("snap"), snap_loading);

        let mut bad_chunk = make_older_page(req1_id, 10, 50_000, 49_000, true);
        bad_chunk.chunk_count = 2;
        bad_chunk.chunk_index = 1;
        st.apply_history_page(bad_chunk, now);
        assert_eq!(st.snapshot("node-home", "pa-1").expect("snap"), snap_loading);

        // 3. Valid pages up to MAX_LOADED_HISTORY_PAGES + 2 stay capped at MAX_LOADED_HISTORY_PAGES
        //    (plus the tail block and one hole mark), and a duplicate page after completion is
        //    dropped with zero state change. The first request is the retry of the malformed page,
        //    which the subscriber sends by itself when the backoff ends.
        let mut cursor = 50_000u64;
        for step in 0..(MAX_LOADED_HISTORY_PAGES + 2) {
            let outbound = if step == 0 {
                assert!(!st.request_older_page("node-home", "pa-1", now));
                st.take_outbound(now + CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF)
            } else {
                assert!(st.request_older_page("node-home", "pa-1", now));
                st.take_outbound(now)
            };
            let EnvelopePayload::ConversationHistoryRequest(r) = &outbound[0] else {
                panic!("expected req");
            };
            assert_eq!(r.before_line, cursor);
            let line = cursor - 100;
            let page = make_older_page(r.request_id, 10, cursor, line, true);
            st.apply_history_page(page.clone(), now);
            let snap_after = st.snapshot("node-home", "pa-1").expect("snap");
            assert!(!snap_after.loading_older);
            // Duplicate of the just-completed page must be ignored with zero state change.
            st.apply_history_page(page, now);
            assert_eq!(st.snapshot("node-home", "pa-1").expect("snap"), snap_after);
            cursor = line;
            let block_count = snap_after.history_document.expect("history doc").blocks.len();
            assert!(block_count <= MAX_LOADED_HISTORY_PAGES + 2, "step {step} exceeded cap");
        }

        // 4. Pending request cleared on reconnect, on new stream epoch, and on panel close.
        assert!(st.request_older_page("node-home", "pa-1", now));
        st.disconnected();
        assert!(!st.snapshot("node-home", "pa-1").expect("snap").loading_older);
        st.connected(true, &caps, false);
        let _ = st.take_outbound(now);

        assert!(st.request_older_page("node-home", "pa-1", now));
        assert!(st.snapshot("node-home", "pa-1").expect("snap").loading_older);
        let new_epoch_full =
            conversation_full_chunks_from_document("node-home", "pa-1", 0, 20, &make_history_doc(1, 50_000))
                .expect("epoch 20")
                .pop()
                .expect("one");
        st.apply_full(new_epoch_full, now);
        let snap_ep20 = st.snapshot("node-home", "pa-1").expect("ep20");
        assert!(!snap_ep20.loading_older);
        assert!(snap_ep20.history_document.is_none());

        assert!(st.set_desired(Vec::new()));
        assert!(st.snapshot("node-home", "pa-1").is_none());
    }

    #[test]
    fn away_history_receiver_drops_superseded_ended_and_stale_epoch_pages() {
        use horizon_sync_protocol::{CAPABILITY_CONVERSATION_HISTORY_V1, conversation_full_chunks_from_document};

        let mut caps = conversation_caps();
        caps.push(CAPABILITY_CONVERSATION_HISTORY_V1.to_owned());
        let t0 = Instant::now();
        let mut st = ConversationSubState::default();
        st.connected(true, &caps, false);
        assert!(st.set_desired(vec![PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        }]));
        let _ = st.take_outbound(t0);

        let mut full = conversation_full_chunks_from_document("node-home", "pa-1", 0, 10, &make_history_doc(1, 50_000))
            .expect("full")
            .pop()
            .expect("one");
        full.has_more_above = true;
        full.unloaded_older_rows = 40_000;
        full.loaded_history_rows = 200;
        st.apply_full(full, t0);

        // 1. New request while a page is pending: always rejected; after the timeout and the first
        //    backoff the subscriber itself sends req2, which supersedes req1.
        assert!(st.request_older_page("node-home", "pa-1", t0));
        let out1 = st.take_outbound(t0);
        let EnvelopePayload::ConversationHistoryRequest(req1) = &out1[0] else {
            panic!("expected req1");
        };
        let req1_id = req1.request_id;
        assert!(!st.request_older_page("node-home", "pa-1", t0 + Duration::from_secs(1)));

        let t_timeout = t0
            + Duration::from_secs(CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS)
            + CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF;
        assert!(!st.request_older_page("node-home", "pa-1", t_timeout));
        let out2 = st.take_outbound(t_timeout);
        let EnvelopePayload::ConversationHistoryRequest(req2) = &out2[0] else {
            panic!("expected req2");
        };
        let req2_id = req2.request_id;
        assert_ne!(req1_id, req2_id);

        let snap_waiting_req2 = st.snapshot("node-home", "pa-1").expect("waiting req2");
        assert!(snap_waiting_req2.loading_older);

        // Late page for superseded req1 must be dropped without touching req2's pending slot.
        st.apply_history_page(make_older_page(req1_id, 10, 50_000, 49_500, true), t_timeout);
        assert_eq!(
            st.snapshot("node-home", "pa-1").expect("still waiting"),
            snap_waiting_req2
        );

        // Matching page for req2 completes normally.
        let page2 = make_older_page(req2_id, 10, 50_000, 49_000, true);
        st.apply_history_page(page2.clone(), t_timeout);
        let snap_after_req2 = st.snapshot("node-home", "pa-1").expect("after req2");
        assert!(!snap_after_req2.loading_older);
        assert_eq!(
            snap_after_req2.history_document.as_ref().expect("history doc").blocks[0]
                .id
                .0,
            49_000
        );

        // 2. Stale page after req2 already ended must be dropped with zero state change.
        st.apply_history_page(page2, t_timeout);
        assert_eq!(st.snapshot("node-home", "pa-1").expect("after stale"), snap_after_req2);

        // 3. Stale page after stream_epoch rotates must be dropped (both when idle and when a new request is pending).
        assert!(st.request_older_page("node-home", "pa-1", t_timeout));
        let out3 = st.take_outbound(t_timeout);
        let EnvelopePayload::ConversationHistoryRequest(req3) = &out3[0] else {
            panic!("expected req3");
        };
        let req3_id = req3.request_id;

        let mut full_ep11 =
            conversation_full_chunks_from_document("node-home", "pa-1", 0, 11, &make_history_doc(1, 50_000))
                .expect("full ep11")
                .pop()
                .expect("one");
        full_ep11.has_more_above = true;
        full_ep11.unloaded_older_rows = 40_000;
        full_ep11.loaded_history_rows = 200;
        st.apply_full(full_ep11, t_timeout);
        let snap_ep11 = st.snapshot("node-home", "pa-1").expect("ep11");
        assert!(!snap_ep11.loading_older);
        assert!(snap_ep11.history_document.is_none());

        // Stale page from old epoch 10 / req3 dropped.
        st.apply_history_page(make_older_page(req3_id, 10, 49_000, 48_000, true), t_timeout);
        assert_eq!(st.snapshot("node-home", "pa-1").expect("ep11 unchanged"), snap_ep11);

        // New request on epoch 11 also rejects a stale-epoch page even with matching request_id.
        assert!(st.request_older_page("node-home", "pa-1", t_timeout));
        let out4 = st.take_outbound(t_timeout);
        let EnvelopePayload::ConversationHistoryRequest(req4) = &out4[0] else {
            panic!("expected req4");
        };
        let snap_waiting_req4 = st.snapshot("node-home", "pa-1").expect("waiting req4");
        st.apply_history_page(make_older_page(req4.request_id, 10, 50_000, 49_000, true), t_timeout);
        assert_eq!(
            st.snapshot("node-home", "pa-1").expect("still waiting req4"),
            snap_waiting_req4
        );
    }

    fn history_ready_state(t0: Instant) -> ConversationSubState {
        use horizon_sync_protocol::{CAPABILITY_CONVERSATION_HISTORY_V1, conversation_full_chunks_from_document};

        let mut caps = conversation_caps();
        caps.push(CAPABILITY_CONVERSATION_HISTORY_V1.to_owned());
        let mut st = ConversationSubState::default();
        st.connected(true, &caps, false);
        assert!(st.set_desired(vec![PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        }]));
        let _ = st.take_outbound(t0);
        let mut full = conversation_full_chunks_from_document("node-home", "pa-1", 0, 10, &make_history_doc(1, 50_000))
            .expect("full")
            .pop()
            .expect("one");
        full.has_more_above = true;
        full.unloaded_older_rows = 40_000;
        full.loaded_history_rows = 200;
        st.apply_full(full, t0);
        st
    }

    fn history_requests(out: &[EnvelopePayload]) -> Vec<ConversationHistoryRequest> {
        out.iter()
            .filter_map(|payload| match payload {
                EnvelopePayload::ConversationHistoryRequest(req) => Some(req.clone()),
                _ => None,
            })
            .collect()
    }

    fn history_failure(
        req: &ConversationHistoryRequest,
        outcome: ConversationHistoryOutcome,
    ) -> ConversationHistoryPage {
        horizon_sync_protocol::conversation_history_error_page(
            "node-home",
            "pa-1",
            0,
            req.request_id,
            req.stream_epoch,
            req.before_line,
            outcome,
        )
    }

    #[test]
    fn away_history_retries_with_bounded_backoff_after_unavailable_and_stale_epoch() {
        let t0 = Instant::now();
        let mut st = history_ready_state(t0);
        assert!(st.request_older_page("node-home", "pa-1", t0));
        let req1 = history_requests(&st.take_outbound(t0)).pop().expect("req1");

        // 1. A temporary `Unavailable` keeps the request alive: the panel still shows as loading,
        //    and no number of UI asks before the backoff ends sends a request.
        st.apply_history_page(history_failure(&req1, ConversationHistoryOutcome::Unavailable), t0);
        assert!(st.snapshot("node-home", "pa-1").expect("snap").loading_older);
        let early = t0 + Duration::from_millis(500);
        for _ in 0..100 {
            assert!(!st.request_older_page("node-home", "pa-1", early));
        }
        assert!(!st.has_pending_outbound(early));
        assert!(history_requests(&st.take_outbound(early)).is_empty());
        assert_eq!(
            st.next_resync_wait(t0),
            Some(CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF)
        );

        // 2. When the backoff ends the subscriber asks again by itself, exactly one time.
        let t1 = t0 + CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF;
        assert!(st.has_pending_outbound(t1));
        let retries = history_requests(&st.take_outbound(t1));
        assert_eq!(retries.len(), 1);
        let req2 = retries[0].clone();
        assert_ne!(req2.request_id, req1.request_id);
        assert_eq!((req2.stream_epoch, req2.before_line), (10, 50_000));
        assert!(!st.has_pending_outbound(t1));
        assert!(history_requests(&st.take_outbound(t1)).is_empty());

        // 3. A late copy of the failed answer changes nothing, and `StaleEpoch` doubles the wait.
        st.apply_history_page(history_failure(&req1, ConversationHistoryOutcome::Unavailable), t1);
        st.apply_history_page(history_failure(&req2, ConversationHistoryOutcome::StaleEpoch), t1);
        assert_eq!(
            st.next_resync_wait(t1),
            Some(CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF * 2)
        );
        let just_before_t2 =
            t1 + (CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF * 2).saturating_sub(Duration::from_millis(1));
        let t2 = just_before_t2 + Duration::from_millis(1);
        assert!(history_requests(&st.take_outbound(just_before_t2)).is_empty());
        let req3 = history_requests(&st.take_outbound(t2)).pop().expect("req3");

        // 4. The page that arrives ends the episode: older content is loaded and no retry remains.
        st.apply_history_page(make_older_page(req3.request_id, 10, 50_000, 49_000, true), t2);
        let snap = st.snapshot("node-home", "pa-1").expect("snap");
        assert!(!snap.loading_older);
        assert_eq!(snap.history_document.expect("history doc").blocks[0].id.0, 49_000);
        assert_eq!(st.next_resync_wait(t2), None);
        assert!(!st.has_pending_outbound(t2 + CONVERSATION_HISTORY_RETRY_MAX_BACKOFF * 4));

        // 5. The wait never exceeds the maximum, and the retries never stop while the cause stays.
        assert!(st.request_older_page("node-home", "pa-1", t2));
        let mut now = t2;
        let mut req = history_requests(&st.take_outbound(now)).pop().expect("req4");
        for _ in 0..12 {
            st.apply_history_page(history_failure(&req, ConversationHistoryOutcome::Unavailable), now);
            let wait = st.next_resync_wait(now).expect("retry wait");
            assert!(wait <= CONVERSATION_HISTORY_RETRY_MAX_BACKOFF);
            now += wait;
            req = history_requests(&st.take_outbound(now)).pop().expect("retry");
        }
        assert_eq!(
            st.next_resync_wait(now),
            Some(
                Duration::from_secs(CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS) + CONVERSATION_HISTORY_RETRY_MAX_BACKOFF
            ),
            "a sent request has its answer timeout and the backoff after it"
        );
    }

    #[test]
    fn away_history_retry_ends_on_state_change_and_resends_an_unanswered_request() {
        use horizon_sync_protocol::{CAPABILITY_CONVERSATION_HISTORY_V1, conversation_full_chunks_from_document};

        let t0 = Instant::now();
        let mut st = history_ready_state(t0);

        // 1. A new stream epoch ends the backoff, and the next UI ask is accepted at once.
        assert!(st.request_older_page("node-home", "pa-1", t0));
        let req1 = history_requests(&st.take_outbound(t0)).pop().expect("req1");
        st.apply_history_page(history_failure(&req1, ConversationHistoryOutcome::StaleEpoch), t0);
        assert!(!st.request_older_page("node-home", "pa-1", t0));
        let mut full_ep11 =
            conversation_full_chunks_from_document("node-home", "pa-1", 0, 11, &make_history_doc(1, 70_000))
                .expect("full ep11")
                .pop()
                .expect("one");
        full_ep11.has_more_above = true;
        full_ep11.unloaded_older_rows = 60_000;
        full_ep11.loaded_history_rows = 200;
        st.apply_full(full_ep11, t0);
        assert!(!st.snapshot("node-home", "pa-1").expect("snap").loading_older);
        assert_eq!(st.next_resync_wait(t0), None);
        assert!(st.request_older_page("node-home", "pa-1", t0));
        let req2 = history_requests(&st.take_outbound(t0)).pop().expect("req2");
        assert_eq!((req2.stream_epoch, req2.before_line), (11, 70_000));

        // 2. A new full document of the same epoch makes a waiting retry due at once.
        st.apply_history_page(history_failure(&req2, ConversationHistoryOutcome::Unavailable), t0);
        assert!(!st.has_pending_outbound(t0));
        let mut full_rev2 =
            conversation_full_chunks_from_document("node-home", "pa-1", 0, 11, &make_history_doc(2, 70_000))
                .expect("full rev2")
                .pop()
                .expect("one");
        full_rev2.has_more_above = true;
        full_rev2.unloaded_older_rows = 60_000;
        full_rev2.loaded_history_rows = 200;
        st.apply_full(full_rev2, t0);
        assert!(st.has_pending_outbound(t0));
        let req3 = history_requests(&st.take_outbound(t0)).pop().expect("req3");

        // 3. A reconnect ends the backoff, and the new history generation lets the view ask again.
        st.apply_history_page(history_failure(&req3, ConversationHistoryOutcome::Unavailable), t0);
        let generation_before = st.snapshot("node-home", "pa-1").expect("snap").history_generation;
        st.disconnected();
        assert_ne!(
            st.snapshot("node-home", "pa-1").expect("snap").history_generation,
            generation_before
        );
        let mut caps = conversation_caps();
        caps.push(CAPABILITY_CONVERSATION_HISTORY_V1.to_owned());
        st.connected(true, &caps, false);
        let _ = st.take_outbound(t0);
        assert!(!st.snapshot("node-home", "pa-1").expect("snap").loading_older);
        assert!(st.request_older_page("node-home", "pa-1", t0));
        let req4 = history_requests(&st.take_outbound(t0)).pop().expect("req4");

        // 4. A request without an answer is sent again by the subscriber after the timeout and
        //    the backoff.
        let t_timeout = t0
            + Duration::from_secs(CONVERSATION_HISTORY_REQUEST_TIMEOUT_SECS)
            + CONVERSATION_HISTORY_RETRY_INITIAL_BACKOFF;
        assert!(!st.has_pending_outbound(t_timeout.checked_sub(Duration::from_millis(1)).expect("time")));
        assert!(st.has_pending_outbound(t_timeout));
        let req5 = history_requests(&st.take_outbound(t_timeout)).pop().expect("req5");
        assert_ne!(req5.request_id, req4.request_id);
        assert!(st.snapshot("node-home", "pa-1").expect("snap").loading_older);

        // 5. A release of the older pages and a panel close end the retry.
        st.apply_history_page(
            history_failure(&req5, ConversationHistoryOutcome::Unavailable),
            t_timeout,
        );
        let generation_before = st.snapshot("node-home", "pa-1").expect("snap").history_generation;
        assert!(
            st.release_older_pages("node-home", "pa-1"),
            "a release that ends a request reports a change, so the view asks again later"
        );
        assert_ne!(
            st.snapshot("node-home", "pa-1").expect("snap").history_generation,
            generation_before
        );
        assert!(!st.release_older_pages("node-home", "pa-1"));
        assert_eq!(st.next_resync_wait(t_timeout), None);
        assert!(!st.snapshot("node-home", "pa-1").expect("snap").loading_older);
        assert!(st.request_older_page("node-home", "pa-1", t_timeout));
        let req6 = history_requests(&st.take_outbound(t_timeout)).pop().expect("req6");
        st.apply_history_page(
            history_failure(&req6, ConversationHistoryOutcome::Unavailable),
            t_timeout,
        );
        assert!(st.set_desired(Vec::new()));
        assert_eq!(st.next_resync_wait(t_timeout), None);
        let late = t_timeout + CONVERSATION_HISTORY_RETRY_MAX_BACKOFF;
        assert!(history_requests(&st.take_outbound(late)).is_empty());
    }

    mod clear_divider;

    #[test]
    fn subscriber_notes_applied_timestamps_and_clears_only_on_matching_mark_observed() {
        use horizon_sync_protocol::conversation_full_chunks_from_document;

        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(3);
        let t2 = t0 + Duration::from_secs(5);
        let caps = conversation_caps();
        let mut st = ConversationSubState::default();
        st.connected(true, &caps, false);
        assert!(st.set_desired(vec![PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        }]));
        let _ = st.take_outbound(t0);

        let doc = horizon_conversation::ConversationDocument {
            has_conversation_form: true,
            blocks: Vec::new(),
            revision: 1,
            ..horizon_conversation::ConversationDocument::default()
        };
        let chunks = conversation_full_chunks_from_document("node-home", "pa-1", 0, 50, &doc).expect("chunks");
        st.apply_full(chunks[0].clone(), t0);
        let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
        assert_ne!(snap.full_generation, 0);
        assert_eq!(snap.unobserved_since, Some(t0));

        let delta2 = ConversationDelta {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
            subscriber_id: 0,
            base_revision: 1,
            revision: 2,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 50,
            agent_sent_files: None,
            ..Default::default()
        };
        st.apply_delta(delta2, t1);
        let snap = st.snapshot("node-home", "pa-1").expect("snapshot");
        assert_eq!(snap.unobserved_since, Some(t0));

        // Stale mark_observed (revision 1 while revision 2 is held) leaves unobserved_since intact.
        st.mark_observed("node-home", "pa-1", 50, 1);
        assert_eq!(
            st.snapshot("node-home", "pa-1").expect("snapshot").unobserved_since,
            Some(t0)
        );

        // Matching mark_observed clears it.
        st.mark_observed("node-home", "pa-1", 50, 2);
        assert_eq!(
            st.snapshot("node-home", "pa-1").expect("snapshot").unobserved_since,
            None
        );

        // Subsequent delta records its own timestamp.
        let delta3 = ConversationDelta {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
            subscriber_id: 0,
            base_revision: 2,
            revision: 3,
            removed_block_ids: Vec::new(),
            upsert_blocks: Vec::new(),
            status: None,
            stream_epoch: 50,
            agent_sent_files: None,
            ..Default::default()
        };
        st.apply_delta(delta3, t2);
        assert_eq!(
            st.snapshot("node-home", "pa-1").expect("snapshot").unobserved_since,
            Some(t2)
        );
    }

    #[test]
    fn resubscribed_panel_gets_a_new_full_generation_for_the_same_stream_epoch() {
        use horizon_sync_protocol::conversation_full_chunks_from_document;

        let t0 = Instant::now();
        let t1 = t0 + Duration::from_secs(120);
        let caps = conversation_caps();
        let panel = || PanelRef {
            node_id: "node-home".into(),
            panel_id: "pa-1".into(),
        };
        let full = |revision: u64| {
            let doc = horizon_conversation::ConversationDocument {
                has_conversation_form: true,
                blocks: Vec::new(),
                revision,
                ..horizon_conversation::ConversationDocument::default()
            };
            conversation_full_chunks_from_document("node-home", "pa-1", 0, 50, &doc).expect("chunks")[0].clone()
        };

        let mut st = ConversationSubState::default();
        st.connected(true, &caps, false);
        assert!(st.set_desired(vec![panel()]));
        let _ = st.take_outbound(t0);
        st.apply_full(full(10), t0);
        let before = st.snapshot("node-home", "pa-1").expect("snapshot");
        st.mark_observed("node-home", "pa-1", 50, 10);

        // The panel leaves the subscription set (for example, it is not drawn) and comes back.
        assert!(st.set_desired(Vec::new()));
        let _ = st.take_outbound(t0);
        assert!(st.snapshot("node-home", "pa-1").is_none());
        assert!(st.set_desired(vec![panel()]));
        let _ = st.take_outbound(t1);

        // The home keeps stream epoch 50. It can answer the held cursor with a full document, for
        // example after its own limit. `off_screen.rs` has the answer with a delta.
        st.apply_full(full(15), t1);
        let after = st.snapshot("node-home", "pa-1").expect("snapshot");
        assert_eq!(after.stream_epoch, before.stream_epoch);
        assert_ne!(after.full_generation, 0);
        assert_ne!(after.full_generation, before.full_generation);

        // A store change also drops the state; the next full document is again a new generation.
        st.connected(true, &caps, true);
        let _ = st.take_outbound(t1);
        st.apply_full(full(15), t1);
        let reconnected = st.snapshot("node-home", "pa-1").expect("snapshot");
        assert_ne!(reconnected.full_generation, after.full_generation);
        assert_ne!(reconnected.full_generation, before.full_generation);
    }
}
