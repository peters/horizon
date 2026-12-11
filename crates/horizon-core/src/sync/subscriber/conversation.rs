use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::Sender;
use std::time::{Duration, Instant};

use horizon_sync_protocol::{
    ConversationDelta, ConversationFallback, ConversationFallbackReason, ConversationFileChunk, ConversationFull,
    ConversationPictureChunk, ConversationResync, ConversationSubscribe, ConversationUnsubscribe, EnvelopePayload,
    MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE, PanelRef, conversation_usable_on_connection, validate_sync_id,
};

use super::conversation_file_client::{
    ConversationFileFetchError, ConversationFileFetchHandle, ConversationFileFetchRequest, ConversationFileWake,
};
use super::conversation_files::ConversationFileSubState;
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
    states: HashMap<PanelKey, RemoteConversationState>,
    /// Deduplicated per-panel resync queue (`key -> (stream_epoch, last_revision)`), strictly
    /// bounded by `MAX_CONVERSATION_SUBSCRIPTIONS_PER_DEVICE` so one noisy panel can never evict another.
    pending_resyncs: HashMap<PanelKey, (u64, u64)>,
    resync_order: VecDeque<PanelKey>,
    /// Per-panel in-flight resync backoff tracker so each gap asks ONCE and waits.
    in_flight_resyncs: HashMap<PanelKey, ResyncWaitState>,
    pictures: ConversationPictureSubState,
    files: ConversationFileSubState,
}

impl ConversationSubState {
    pub(super) fn hub_supported(&self) -> bool {
        self.hub_supported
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

    pub(super) fn apply_picture_chunk(&mut self, chunk: &ConversationPictureChunk) {
        self.pictures.apply_chunk(chunk);
    }

    pub(super) fn has_pending_outbound(&self, now: Instant) -> bool {
        (self.hub_supported
            && (self.dirty
                || !self.resync_order.is_empty()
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
        [resync_wait, pic_wait, file_wait].into_iter().flatten().min()
    }

    pub(super) fn connected(&mut self, local_enabled: bool, caps: &[String], store_changed: bool) {
        self.hub_supported = conversation_usable_on_connection(local_enabled, caps);
        self.pictures.connected(local_enabled, caps);
        self.files.connected(local_enabled, caps);
        self.sent.clear();
        self.clear_pending_resyncs();
        if store_changed {
            self.states.clear();
        } else {
            for state in self.states.values_mut() {
                state.clear_partial_full();
            }
        }
        self.dirty = self.hub_supported && !self.desired.is_empty();
    }

    pub(super) fn disconnected(&mut self) {
        self.hub_supported = false;
        self.pictures.disconnected();
        self.files.disconnected();
        self.sent.clear();
        self.clear_pending_resyncs();
        for state in self.states.values_mut() {
            state.clear_partial_full();
        }
    }

    pub(super) fn set_desired(&mut self, clean: Vec<PanelRef>) -> bool {
        if self.desired == clean {
            return false;
        }
        let wanted: HashSet<PanelKey> = clean.iter().map(|r| (r.node_id.clone(), r.panel_id.clone())).collect();
        for r in &self.desired {
            let key = (r.node_id.clone(), r.panel_id.clone());
            if !wanted.contains(&key) {
                self.pictures.on_panel_unsubscribed(&key.0, &key.1);
                self.files.on_panel_unsubscribed(&key.0, &key.1);
            }
        }
        self.states.retain(|k, _| wanted.contains(k));
        self.pending_resyncs.retain(|k, _| wanted.contains(k));
        self.resync_order.retain(|k| wanted.contains(k));
        self.in_flight_resyncs.retain(|k, _| wanted.contains(k));
        self.desired = clean;
        self.dirty = true;
        true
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
                    let stream_epoch = state.stream_epoch();
                    let last_revision = state.last_revision();
                    out.push(EnvelopePayload::ConversationSubscribe(ConversationSubscribe {
                        node_id: r.node_id.clone(),
                        panel_id: r.panel_id.clone(),
                        last_revision,
                        subscriber_id: 0,
                        stream_epoch,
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
        let incoming = (stream_epoch, last_revision);
        if let Some(existing) = self.pending_resyncs.get_mut(&key) {
            *existing = merge_resync_base(*existing, incoming);
            if let Some(wait) = self.in_flight_resyncs.get_mut(&key) {
                (wait.stream_epoch, wait.last_revision) = *existing;
            }
            return;
        }
        if let Some(wait) = self.in_flight_resyncs.get_mut(&key) {
            let merged = merge_resync_base((wait.stream_epoch, wait.last_revision), incoming);
            wait.stream_epoch = merged.0;
            wait.last_revision = merged.1;
            return;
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
        let entry = self.states.entry(key.clone()).or_default();
        let prev_epoch = entry.stream_epoch();
        match entry.apply_full(msg) {
            Ok(true) => {
                entry.note_applied(now);
                let new_epoch = entry.stream_epoch();
                if new_epoch != prev_epoch {
                    self.pictures.on_panel_epoch_changed(&key.0, &key.1, new_epoch);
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
        let entry = self.states.entry(key.clone()).or_default();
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
                let new_epoch = entry.stream_epoch();
                if new_epoch != prev_epoch {
                    self.pictures.on_panel_epoch_changed(&key.0, &key.1, new_epoch);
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
        let reason =
            ConversationFallbackReason::try_from(msg.reason).unwrap_or(ConversationFallbackReason::Unavailable);
        self.states.entry(key.clone()).or_default().apply_fallback(reason);
        self.pictures.on_panel_fallback(&key.0, &key.1);
        self.clear_panel_resync(&key);
    }

    pub(super) fn snapshot(&self, node_id: &str, panel_id: &str) -> Option<RemoteConversationSnapshot> {
        self.states
            .get(&(node_id.to_owned(), panel_id.to_owned()))
            .map(RemoteConversationState::snapshot)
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
    ctx.2.lock().conversation.apply_picture_chunk(msg);
    true
}

#[cfg(test)]
mod tests {
    use horizon_sync_protocol::{CAPABILITY_CONVERSATION_EPOCH_V1, CAPABILITY_CONVERSATION_V1};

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
            agent_sent_files: Vec::new(),
            permission_prompt: None,
        }
    }

    fn conversation_caps() -> Vec<String> {
        vec![
            CAPABILITY_CONVERSATION_V1.to_owned(),
            CAPABILITY_CONVERSATION_EPOCH_V1.to_owned(),
        ]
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
        });
        assert_eq!(
            st.states.get(&key).map(RemoteConversationState::buffered_chunks),
            Some(0)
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
            status: None,
            revision: 1,
            agent_sent_files: Vec::new(),
            permission_prompt: None,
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
                status: None,
                revision,
                agent_sent_files: Vec::new(),
                permission_prompt: None,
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

        // The home keeps stream epoch 50 and sends a full document with a later revision.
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
