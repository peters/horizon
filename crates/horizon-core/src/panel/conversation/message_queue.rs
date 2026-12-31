//! Shared per-panel message queue on the home workstation (`SYNC-247`).
//!
//! Holds ordinary submitted messages across all seven agent kinds while a panel
//! is actively working (or behind earlier queued messages), exposes single-line
//! previews in `ConversationDocument.queued_previews`, and drains one message
//! at a time in FIFO order once the panel returns to `WaitingForInput` with an
//! empty input field.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_conversation::{
    AssetRef, ComposerDraft, ConversationDocument, DocumentLimits, PROMPT_SUBMIT_ENTER_DELAY, format_queued_preview,
    is_slash_command, plan_submit_bytes,
};

use super::PanelAgentState;
use crate::panel::PanelId;

const QUEUE_NEXT_TURN_GRACE: Duration = Duration::from_millis(250);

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
}

#[derive(Default)]
struct QueueInner {
    next_id: u64,
    items: VecDeque<QueuedPanelMessage>,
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

    /// Monotonic counter incremented on every enqueue, dequeue, removal, or clear.
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision.load(Ordering::Acquire)
    }

    /// Whether no messages are currently queued for this panel.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .is_empty()
    }

    /// Number of messages currently queued for this panel.
    #[must_use]
    pub fn len(&self) -> usize {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner).items.len()
    }

    /// Snapshot of all queued entries in FIFO order.
    #[must_use]
    pub fn entries(&self) -> Vec<QueuedPanelMessage> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .iter()
            .cloned()
            .collect()
    }

    /// Single-line display previews of all queued entries in FIFO order.
    #[must_use]
    pub fn previews(&self) -> Vec<String> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .iter()
            .map(|item| item.preview.clone())
            .collect()
    }

    /// Atomic snapshot of `(id, preview)` pairs in FIFO order.
    #[must_use]
    pub fn id_preview_pairs(&self) -> Vec<(u64, String)> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .iter()
            .map(|item| (item.id, item.preview.clone()))
            .collect()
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
        let preview = build_item_preview(&text, &attachments).ok_or(QueueEnqueueError::InvalidMessage)?;
        let id = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.items.len() >= MAX_QUEUED_PANEL_MESSAGES {
                return Err(QueueEnqueueError::QueueFull);
            }
            guard.next_id = guard.next_id.saturating_add(1);
            let id = guard.next_id;
            guard.items.push_back(QueuedPanelMessage {
                id,
                text,
                attachments,
                preview,
                local_draft,
            });
            self.revision.fetch_add(1, Ordering::AcqRel);
            id
        };
        self.notify();
        Ok(id)
    }

    /// Inspect the oldest queued message without removing it.
    #[must_use]
    pub fn peek_front(&self) -> Option<QueuedPanelMessage> {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .front()
            .cloned()
    }

    /// Remove and return the oldest queued message only if its `id` matches `expected_id`.
    pub fn pop_front_if(&self, expected_id: u64) -> Option<QueuedPanelMessage> {
        let popped = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.items.front().map(|item| item.id) != Some(expected_id) {
                return None;
            }
            let item = guard.items.pop_front();
            if item.is_some() {
                self.revision.fetch_add(1, Ordering::AcqRel);
            }
            item
        };
        if popped.is_some() {
            self.notify();
        }
        popped
    }

    /// Remove and return the queued message at zero-based `index`, if still present.
    pub fn remove_at(&self, index: usize) -> Option<QueuedPanelMessage> {
        let removed = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let item = guard.items.remove(index);
            if item.is_some() {
                self.revision.fetch_add(1, Ordering::AcqRel);
            }
            item
        };
        if removed.is_some() {
            self.notify();
        }
        removed
    }

    /// Remove and return the queued message whose unique `id` matches `expected_id`.
    pub fn remove_by_id(&self, expected_id: u64) -> Option<QueuedPanelMessage> {
        let removed = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            let pos = guard.items.iter().position(|item| item.id == expected_id)?;
            let item = guard.items.remove(pos);
            if item.is_some() {
                self.revision.fetch_add(1, Ordering::AcqRel);
            }
            item
        };
        if removed.is_some() {
            self.notify();
        }
        removed
    }

    /// Drain and return all queued messages (for example when Stop interrupts a turn).
    pub fn take_all(&self) -> Vec<QueuedPanelMessage> {
        let drained: Vec<QueuedPanelMessage> = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.items.is_empty() {
                return Vec::new();
            }
            self.revision.fetch_add(1, Ordering::AcqRel);
            guard.items.drain(..).collect()
        };
        self.notify();
        drained
    }

    fn notify(&self) {
        if let Some(wake) = &self.wake {
            wake();
        }
    }
}

fn build_item_preview(text: &str, attachments: &[AssetRef]) -> Option<String> {
    if let Some(preview) = format_queued_preview(text) {
        if attachments.is_empty() {
            return Some(preview);
        }
        let suffix = attachment_count_label(attachments.len());
        return format_queued_preview(&format!("{preview} ({suffix})")).or(Some(preview));
    }
    (!attachments.is_empty()).then(|| attachment_count_label(attachments.len()))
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

/// Per-panel drain pacing state ensuring back-to-back queued messages never
/// fire into the same un-started turn before the agent processes the previous message.
#[derive(Default)]
pub struct HomeQueueDrainer {
    gates: HashMap<PanelId, QueueDrainGate>,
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

    /// Tracked panel IDs with active post-drain gates.
    #[must_use]
    pub fn gated_panels(&self) -> Vec<PanelId> {
        self.gates.keys().copied().collect()
    }

    /// Drop gates for panels that no longer exist on the board.
    pub fn retain_panels(&mut self, mut is_live: impl FnMut(PanelId) -> bool) {
        if !self.gates.is_empty() {
            self.gates.retain(|&panel_id, _| is_live(panel_id));
        }
    }

    /// Clear any active gate for `panel_id` (for example on Stop interrupt).
    pub fn remove(&mut self, panel_id: PanelId) {
        self.gates.remove(&panel_id);
    }

    /// Record that one queued message was just written to `panel_id`.
    pub fn record_sent(&mut self, panel_id: PanelId, generation_at_send: u64, now: Instant) {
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
    fn fifo_enqueue_peek_pop_and_wake_preserve_order_and_capacity() {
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

        assert_eq!(queue.pop_front_if(id2), None);
        let first = queue.pop_front_if(id1).expect("pop first");
        assert_eq!(first.text, "First queued message");
        assert_eq!(queue.peek_front().map(|m| m.id), Some(id2));
        let removed_second = queue.remove_by_id(id2).expect("remove by id after front pop");
        assert_eq!(removed_second.text, "Second\nline message");
        assert_eq!(queue.remove_by_id(id2), None);

        let _ = queue.take_all();
        assert!(queue.is_empty());

        for idx in 0..MAX_QUEUED_PANEL_MESSAGES {
            assert!(queue.enqueue(format!("msg {idx}"), Vec::new(), None).is_ok());
        }
        assert_eq!(
            queue.enqueue("overflow".into(), Vec::new(), None),
            Err(QueueEnqueueError::QueueFull)
        );
    }
}
