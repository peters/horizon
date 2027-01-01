//! Shared per-panel message queue on the home workstation (`SYNC-247`).
//!
//! Holds ordinary submitted messages across all agent kinds while a panel
//! is actively working (or behind earlier queued messages) and exposes single-line
//! previews in `ConversationDocument.queued_previews`. Once the panel returns to
//! `WaitingForInput` with an empty input field, the waiting messages go out
//! together as one text. A Stop keeps them: then they wait for the person.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_conversation::{
    AssetRef, ComposerDraft, ComposerLimits, ConversationDocument, DocumentLimits, PROMPT_SUBMIT_ENTER_DELAY,
    format_queued_preview, is_slash_command, plan_submit_bytes,
};

use super::{PanelAgentState, strip_bracketed_paste};
use crate::panel::PanelId;

const QUEUE_NEXT_TURN_GRACE: Duration = Duration::from_millis(250);

/// How long the home types no queued message after a device stopped the agent. An away device can clear a prompt that
/// the agent put back into its field, and it does that up to half a second after its Stop.
const AWAY_STOP_QUIET_TIME: Duration = Duration::from_secs(1);

/// How long "Send now" reads a text in the field of the agent as the prompt that its own Stop put back there.
const SEND_NOW_LIFE: Duration = Duration::from_secs(10);

/// Between two messages that go out together.
const MESSAGE_SEPARATOR: &str = "\n\n";

/// Maximum messages held per panel in the home message queue.
pub const MAX_QUEUED_PANEL_MESSAGES: usize = 16;

/// Why a message could not be added to [`PanelMessageQueueHandle`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueEnqueueError {
    /// Neither non-whitespace text nor attachments were provided, or paste validation failed.
    InvalidMessage,
    /// Slash commands are rejected while the agent is working.
    CommandWhileWorking,
    /// The panel already holds [`MAX_QUEUED_PANEL_MESSAGES`] queued messages.
    QueueFull,
}

impl QueueEnqueueError {
    /// Human-readable refusal detail for composer or Device Sync replies.
    #[must_use]
    pub const fn detail(self) -> &'static str {
        match self {
            Self::InvalidMessage => "the message is empty or invalid; nothing was queued",
            Self::CommandWhileWorking => "Wait for the agent to finish before running a command.",
            Self::QueueFull => "the message queue for this agent is full; wait for an earlier message to go out",
        }
    }
}

/// One FIFO message waiting on the home for an agent panel to become idle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedPanelMessage {
    pub id: u64,
    pub text: String,
    pub attachments: Vec<AssetRef>,
    pub preview: String,
    pub local_draft: Option<ComposerDraft>,
    /// The agent was stopped while this message waited. It goes out only when the person sends it.
    pub kept: bool,
}

impl QueuedPanelMessage {
    /// The message as the agent gets it, with its files in front of its text.
    fn paste_text(&self) -> String {
        if self.attachments.is_empty() {
            return self.text.clone();
        }
        plan_submit_bytes(&self.text, &self.attachments).map_or_else(
            |_| self.text.clone(),
            |plan| String::from_utf8_lossy(&strip_bracketed_paste(&plan.initial)).into_owned(),
        )
    }
}

/// The waiting messages that go out together as one text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QueuedBatch {
    pub ids: Vec<u64>,
    pub text: String,
    /// The draft of the message, when it is only one.
    pub local_draft: Option<ComposerDraft>,
}

#[derive(Default)]
struct QueueInner {
    last_id: u64,
    items: VecDeque<QueuedPanelMessage>,
    /// When a device last wrote a key that stops the agent.
    away_stop_at: Option<Instant>,
    /// The hook of the agent asked for messages at least one time.
    asks_between_steps: bool,
}

/// Cloneable, thread-safe handle to a panel's shared home message queue.
#[derive(Clone, Default)]
pub struct PanelMessageQueueHandle {
    inner: Arc<Mutex<QueueInner>>,
    revision: Arc<AtomicU64>,
    wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl std::fmt::Debug for PanelMessageQueueHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PanelMessageQueueHandle")
            .field("revision", &self.revision())
            .field("len", &self.len())
            .finish()
    }
}

impl PanelMessageQueueHandle {
    /// Create a fresh empty queue without a wake callback.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Create a fresh empty queue that invokes `wake` after every mutation.
    #[must_use]
    pub fn with_wake(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            inner: Arc::default(),
            revision: Arc::default(),
            wake: Some(wake),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, QueueInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Change the messages with `change`, and tell the readers when it returns a result.
    fn change<T>(&self, change: impl FnOnce(&mut QueueInner) -> Option<T>) -> Option<T> {
        let changed = {
            let mut inner = self.lock();
            let changed = change(&mut inner);
            if changed.is_some() {
                self.revision.fetch_add(1, Ordering::AcqRel);
            }
            changed
        };
        if changed.is_some()
            && let Some(wake) = &self.wake
        {
            wake();
        }
        changed
    }

    /// Monotonic counter incremented on every change of the messages.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Whether no messages are currently queued for this panel.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().items.is_empty()
    }

    /// Whether a message waits for the agent. A message that a Stop kept waits for the person instead.
    #[must_use]
    pub fn has_waiting(&self) -> bool {
        self.lock().items.iter().any(|item| !item.kept)
    }

    /// Number of messages currently queued for this panel.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().items.len()
    }

    /// Snapshot of all queued entries in FIFO order.
    #[must_use]
    pub fn entries(&self) -> Vec<QueuedPanelMessage> {
        self.lock().items.iter().cloned().collect()
    }

    /// Single-line display previews of all queued entries in FIFO order.
    #[must_use]
    pub fn previews(&self) -> Vec<String> {
        self.lock().items.iter().map(|item| item.preview.clone()).collect()
    }

    /// Enqueue a validated ordinary message in FIFO order.
    ///
    /// # Errors
    ///
    /// Returns [`QueueEnqueueError`] if `text` is a slash command without attachments,
    /// fails paste validation, or if the queue is already at capacity.
    pub fn enqueue(
        &self,
        text: String,
        attachments: Vec<AssetRef>,
        local_draft: Option<ComposerDraft>,
    ) -> Result<u64, QueueEnqueueError> {
        if attachments.is_empty() && is_slash_command(&text) {
            return Err(QueueEnqueueError::CommandWhileWorking);
        }
        if plan_submit_bytes(&text, &attachments).is_err() {
            return Err(QueueEnqueueError::InvalidMessage);
        }
        let preview = queued_message_preview(&text, attachments.len()).ok_or(QueueEnqueueError::InvalidMessage)?;
        self.change(|inner| {
            if inner.items.len() >= MAX_QUEUED_PANEL_MESSAGES {
                return None;
            }
            // A late request of a device must not name a message of this home from before its restart.
            inner.last_id = inner.last_id.saturating_add(1).max(unix_micros());
            inner.items.push_back(QueuedPanelMessage {
                id: inner.last_id,
                text,
                attachments,
                preview,
                local_draft,
                kept: false,
            });
            Some(inner.last_id)
        })
        .ok_or(QueueEnqueueError::QueueFull)
    }

    /// The messages that go out next as one text, oldest first. A text that gets too long for one message leaves the
    /// rest for the next turn.
    #[must_use]
    pub fn waiting_batch(&self) -> Option<QueuedBatch> {
        let inner = self.lock();
        let mut waiting = inner.items.iter().filter(|item| !item.kept);
        let first = waiting.next()?;
        let mut batch = QueuedBatch {
            ids: vec![first.id],
            text: first.paste_text(),
            local_draft: first.local_draft.clone(),
        };
        for item in waiting {
            let text = item.paste_text();
            if batch.text.len() + MESSAGE_SEPARATOR.len() + text.len() > ComposerLimits::MAX_DRAFT_BYTES {
                break;
            }
            batch.text.push_str(MESSAGE_SEPARATOR);
            batch.text.push_str(&text);
            batch.ids.push(item.id);
            batch.local_draft = None;
        }
        Some(batch)
    }

    /// Remove the messages of `ids`. Returns whether all of them were still there; if not, nothing changes.
    #[must_use]
    pub fn take_batch(&self, ids: &[u64]) -> bool {
        self.change(|inner| {
            let found = inner.items.iter().filter(|item| ids.contains(&item.id)).count();
            (found == ids.len()).then(|| inner.items.retain(|item| !ids.contains(&item.id)))
        })
        .is_some()
    }

    /// Remove and return the messages of `ids`. If one of them is gone, nothing changes.
    pub(crate) fn take_messages(&self, ids: &[u64]) -> Option<Vec<QueuedPanelMessage>> {
        self.change(|inner| {
            let found: Vec<_> = inner
                .items
                .iter()
                .filter(|item| ids.contains(&item.id))
                .cloned()
                .collect();
            (found.len() == ids.len()).then(|| {
                inner.items.retain(|item| !ids.contains(&item.id));
                found
            })
        })
    }

    /// Put messages that did not reach the agent back in front of the others.
    pub(crate) fn put_back(&self, messages: Vec<QueuedPanelMessage>) {
        let _ = self.change(|inner| {
            for message in messages.into_iter().rev() {
                inner.items.push_front(message);
            }
            Some(())
        });
    }

    /// Record that the agent asks for its messages between two steps of a turn.
    pub fn note_asked_between_steps(&self) {
        let _ = self.change(|inner| (!std::mem::replace(&mut inner.asks_between_steps, true)).then_some(()));
    }

    /// Whether a message goes to the agent at its next step, and not only when the agent is done.
    #[must_use]
    pub fn goes_between_steps(&self) -> bool {
        self.lock().asks_between_steps
    }

    /// Remove and return the queued message whose unique `id` matches `expected_id`.
    #[must_use]
    pub fn remove_by_id(&self, expected_id: u64) -> Option<QueuedPanelMessage> {
        self.change(|inner| {
            let position = inner.items.iter().position(|item| item.id == expected_id)?;
            inner.items.remove(position)
        })
    }

    /// Keep each message until the person sends it, because the agent was stopped.
    pub fn keep_all(&self) {
        self.set_kept(true);
    }

    /// Let each message go out as soon as the agent waits for input.
    pub fn release_all(&self) {
        self.set_kept(false);
    }

    fn set_kept(&self, kept: bool) {
        let _ = self.change(|inner| {
            let mut changed = None;
            for item in inner.items.iter_mut().filter(|item| item.kept != kept) {
                item.kept = kept;
                changed = Some(());
            }
            changed
        });
    }

    /// Keep each message, and record that a device wrote the key that stopped the agent.
    pub fn keep_all_after_away_stop(&self, now: Instant) {
        self.lock().away_stop_at = Some(now);
        self.keep_all();
    }

    /// How long the home still types nothing because a device stopped the agent a moment ago.
    #[must_use]
    pub fn away_stop_quiet_time(&self, now: Instant) -> Option<Duration> {
        let since = now.saturating_duration_since(self.lock().away_stop_at?);
        AWAY_STOP_QUIET_TIME.checked_sub(since).filter(|left| !left.is_zero())
    }
}

fn unix_micros() -> u64 {
    let since = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    since.map_or(0, |since| u64::try_from(since.as_micros()).unwrap_or(0))
}

/// The one-line preview of a message with `files` attached files, or `None` when it has no text and no file.
#[must_use]
pub fn queued_message_preview(text: &str, files: usize) -> Option<String> {
    if let Some(preview) = format_queued_preview(text) {
        if files == 0 {
            return Some(preview);
        }
        let suffix = attachment_count_label(files);
        return format_queued_preview(&format!("{preview} ({suffix})")).or(Some(preview));
    }
    (files > 0).then(|| attachment_count_label(files))
}

fn attachment_count_label(count: usize) -> String {
    if count == 1 {
        "1 file attached".to_owned()
    } else {
        format!("{count} files attached")
    }
}

/// Merge terminal-parsed `queued_previews` with home-held `home_previews`,
/// preserving order and clamping to [`DocumentLimits::MAX_QUEUED_PREVIEWS`].
#[must_use]
pub fn merge_queued_previews(terminal_previews: &[String], home_previews: &[String]) -> Vec<String> {
    if home_previews.is_empty() {
        return terminal_previews.to_vec();
    }
    if terminal_previews.is_empty() && home_previews.len() <= DocumentLimits::MAX_QUEUED_PREVIEWS {
        return home_previews.to_vec();
    }
    terminal_previews
        .iter()
        .chain(home_previews.iter())
        .take(DocumentLimits::MAX_QUEUED_PREVIEWS)
        .cloned()
        .collect()
}

/// Return a document with `home_previews` merged into `queued_previews` and an
/// optional `revision_override`, avoiding cloning when nothing changes.
#[must_use]
pub fn document_with_home_queue(
    doc: &Arc<ConversationDocument>,
    home_previews: &[String],
    revision_override: Option<u64>,
) -> Arc<ConversationDocument> {
    let merged = merge_queued_previews(&doc.queued_previews, home_previews);
    let target_rev = revision_override.unwrap_or(doc.revision);
    if merged == doc.queued_previews && target_rev == doc.revision && (doc.has_conversation_form || merged.is_empty()) {
        return Arc::clone(doc);
    }
    let mut cloned = (**doc).clone();
    if !merged.is_empty() {
        cloned.has_conversation_form = true;
    }
    cloned.queued_previews = merged;
    cloned.revision = target_rev;
    Arc::new(cloned)
}

struct QueueDrainGate {
    generation_at_send: u64,
    sent_at: Instant,
    saw_turn_start: bool,
}

/// Outcome of polling a panel's post-drain turn-boundary gate.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueueGateVerdict {
    /// Ready to drain the next queued message if the panel is idle.
    Open,
    /// Waiting for the previous message's turn to start or complete.
    Hold { repaint_after: Option<Duration> },
}

/// "Send now" stopped the agent, and the messages go out as soon as it waits for input.
struct SendNow {
    at: Instant,
    /// The inputs of the terminal directly after the key that stopped the agent.
    input_count: u64,
}

/// Per-panel drain pacing state ensuring back-to-back queued messages never
/// fire into the same un-started turn before the agent processes the previous message.
#[derive(Default)]
pub struct HomeQueueDrainer {
    gates: HashMap<PanelId, QueueDrainGate>,
    send_now: HashMap<PanelId, SendNow>,
}

impl HomeQueueDrainer {
    /// Create an empty home queue drainer.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether any post-drain gates are currently tracked.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.gates.is_empty()
    }

    /// Record that "Send now" stopped the agent of `panel_id`. Its field was empty before that.
    pub fn note_send_now(&mut self, panel_id: PanelId, input_count: u64, now: Instant) {
        self.send_now.insert(panel_id, SendNow { at: now, input_count });
    }

    /// Whether a text in the field of the agent is the stopped prompt that the agent put back itself: "Send now"
    /// stopped it a moment ago and nobody typed since. The queued messages then go behind this text.
    #[must_use]
    pub fn field_holds_stopped_prompt(&self, panel_id: PanelId, input_count: u64, now: Instant) -> bool {
        self.send_now.get(&panel_id).is_some_and(|stopped| {
            stopped.input_count == input_count && now.saturating_duration_since(stopped.at) < SEND_NOW_LIFE
        })
    }

    /// Whether "Send now" stopped the agent of `panel_id` a moment ago and its messages did not go out yet.
    #[must_use]
    pub fn is_sending_now(&self, panel_id: PanelId, now: Instant) -> bool {
        self.send_now
            .get(&panel_id)
            .is_some_and(|stopped| now.saturating_duration_since(stopped.at) < SEND_NOW_LIFE)
    }

    /// Tracked panel IDs with active post-drain gates.
    #[must_use]
    pub fn gated_panels(&self) -> Vec<PanelId> {
        self.gates.keys().copied().collect()
    }

    /// Drop gates for panels that no longer exist on the board.
    pub fn retain_panels(&mut self, mut is_live: impl FnMut(PanelId) -> bool) {
        self.gates.retain(|&panel_id, _| is_live(panel_id));
        self.send_now.retain(|&panel_id, _| is_live(panel_id));
    }

    /// Clear any active gate for `panel_id` (for example on Stop interrupt).
    pub fn remove(&mut self, panel_id: PanelId) {
        self.gates.remove(&panel_id);
        self.send_now.remove(&panel_id);
    }

    /// Record that queued messages were just written to `panel_id`.
    pub fn record_sent(&mut self, panel_id: PanelId, generation_at_send: u64, now: Instant) {
        self.send_now.remove(&panel_id);
        self.gates.insert(
            panel_id,
            QueueDrainGate {
                generation_at_send,
                sent_at: now,
                saw_turn_start: false,
            },
        );
    }

    /// Advance or retire a residual gate after `panel_id`'s queue is already empty.
    pub fn settle_empty_queue_gate(&mut self, panel_id: PanelId, live_state: Option<PanelAgentState>, now: Instant) {
        if live_state == Some(PanelAgentState::WaitingForInput) {
            let settled = self.gates.get(&panel_id).is_some_and(|gate| {
                gate.saw_turn_start
                    || now.saturating_duration_since(gate.sent_at) >= PROMPT_SUBMIT_ENTER_DELAY + QUEUE_NEXT_TURN_GRACE
            });
            if settled {
                self.gates.remove(&panel_id);
            }
        } else if let Some(gate) = self.gates.get_mut(&panel_id) {
            gate.saw_turn_start = true;
        }
    }

    /// Evaluate whether `panel_id` has crossed a turn boundary since its previous queued send.
    pub fn check_panel_gate(
        &mut self,
        panel_id: PanelId,
        live_state: Option<PanelAgentState>,
        current_generation: u64,
        now: Instant,
    ) -> QueueGateVerdict {
        let Some(gate) = self.gates.get_mut(&panel_id) else {
            return QueueGateVerdict::Open;
        };
        if live_state != Some(PanelAgentState::WaitingForInput) {
            gate.saw_turn_start = true;
            return QueueGateVerdict::Hold { repaint_after: None };
        }
        let turn_wait = PROMPT_SUBMIT_ENTER_DELAY + QUEUE_NEXT_TURN_GRACE;
        let elapsed = now.saturating_duration_since(gate.sent_at);
        if gate.saw_turn_start || (current_generation > gate.generation_at_send && elapsed >= turn_wait) {
            self.gates.remove(&panel_id);
            QueueGateVerdict::Open
        } else {
            let repaint_after = (current_generation > gate.generation_at_send)
                .then(|| turn_wait.saturating_sub(elapsed).max(Duration::from_millis(20)));
            QueueGateVerdict::Hold { repaint_after }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn messages_keep_their_order_and_their_limit_and_each_change_wakes_the_home() {
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_cb = Arc::clone(&wakes);
        let queue = PanelMessageQueueHandle::with_wake(Arc::new(move || {
            wakes_cb.fetch_add(1, Ordering::Relaxed);
        }));

        assert_eq!(
            queue.enqueue("/model foo".into(), Vec::new(), None),
            Err(QueueEnqueueError::CommandWhileWorking)
        );
        assert_eq!(
            queue.enqueue("   ".into(), Vec::new(), None),
            Err(QueueEnqueueError::InvalidMessage)
        );

        let id1 = queue
            .enqueue("First queued message".into(), Vec::new(), None)
            .expect("id1");
        let id2 = queue
            .enqueue("Second\nline message".into(), Vec::new(), None)
            .expect("id2");
        assert_eq!(queue.len(), 2);
        assert_eq!(
            queue.previews(),
            vec!["First queued message".to_owned(), "Second line message".to_owned()]
        );
        assert_eq!(wakes.load(Ordering::Relaxed), 2);

        let removed = queue.remove_by_id(id2).expect("the second message");
        assert_eq!(removed.text, "Second\nline message");
        assert_eq!(queue.remove_by_id(id2), None);
        assert!(!queue.take_batch(&[id1, id2]), "one of them is gone");
        assert!(queue.take_batch(&[id1]));
        assert!(queue.is_empty());

        for idx in 0..MAX_QUEUED_PANEL_MESSAGES {
            assert!(queue.enqueue(format!("msg {idx}"), Vec::new(), None).is_ok());
        }
        assert_eq!(
            queue.enqueue("overflow".into(), Vec::new(), None),
            Err(QueueEnqueueError::QueueFull)
        );
    }
    fn queue_of(texts: &[&str]) -> (PanelMessageQueueHandle, Vec<u64>) {
        let queue = PanelMessageQueueHandle::new();
        let ids = texts
            .iter()
            .map(|text| queue.enqueue((*text).to_owned(), Vec::new(), None).expect("enqueue"))
            .collect();
        (queue, ids)
    }

    #[test]
    fn waiting_messages_go_out_as_one_text_with_an_empty_line_between_them() {
        let (queue, ids) = queue_of(&["Count the gates.", "Use blue\nfor the locks."]);
        let batch = queue.waiting_batch().expect("two messages wait");
        assert_eq!(batch.ids, ids);
        assert_eq!(batch.text, "Count the gates.\n\nUse blue\nfor the locks.");

        let picture = AssetRef::new("/srv/gate.png");
        queue
            .enqueue("Like this.".into(), vec![picture], None)
            .expect("with a file");
        let text = queue.waiting_batch().expect("three messages wait").text;
        assert!(text.ends_with("for the locks.\n\n/srv/gate.png Like this."), "{text}");
    }

    #[test]
    fn a_text_over_the_limit_of_one_message_leaves_the_rest_for_the_next_turn() {
        let long = "a".repeat(ComposerLimits::MAX_DRAFT_BYTES - 10);
        let (queue, ids) = queue_of(&[&long, "This one waits."]);
        let batch = queue.waiting_batch().expect("the first");
        assert_eq!((batch.ids.as_slice(), batch.text.len()), (&ids[..1], long.len()));
        assert!(queue.take_batch(&batch.ids));
        assert_eq!(queue.waiting_batch().expect("the rest").text, "This one waits.");
    }

    #[test]
    fn a_stop_keeps_the_messages_and_a_later_one_goes_out_alone() {
        let (queue, ids) = queue_of(&["Count the gates.", "Use blue."]);
        let now = Instant::now();
        queue.keep_all_after_away_stop(now);
        assert!(!queue.has_waiting());
        assert_eq!(queue.waiting_batch(), None);
        assert_eq!(queue.entries().iter().map(|item| item.id).collect::<Vec<_>>(), ids);
        assert!(queue.away_stop_quiet_time(now + Duration::from_millis(900)).is_some());
        assert_eq!(queue.away_stop_quiet_time(now + AWAY_STOP_QUIET_TIME), None);

        let later = queue
            .enqueue("Only the red ones.".into(), Vec::new(), None)
            .expect("a new message");
        assert_eq!(queue.waiting_batch().expect("the new message").ids, [later]);

        queue.release_all();
        assert_eq!(
            queue.waiting_batch().expect("all messages").ids,
            [ids[0], ids[1], later]
        );
    }

    #[test]
    fn only_a_prompt_that_the_stop_of_send_now_put_back_may_stand_in_the_field() {
        let (panel, now) = (PanelId(7), Instant::now());
        let mut drains = HomeQueueDrainer::new();
        assert!(!drains.field_holds_stopped_prompt(panel, 4, now));
        drains.note_send_now(panel, 4, now);
        assert!(drains.field_holds_stopped_prompt(panel, 4, now));
        assert!(!drains.field_holds_stopped_prompt(panel, 5, now), "somebody typed");
        assert!(!drains.field_holds_stopped_prompt(panel, 4, now + SEND_NOW_LIFE));
        drains.record_sent(panel, 1, now);
        assert!(!drains.field_holds_stopped_prompt(panel, 4, now));
    }
}
