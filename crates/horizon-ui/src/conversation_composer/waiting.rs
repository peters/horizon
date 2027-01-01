//! The messages of a panel that did not go to its agent yet, and what the person does with them (CONV-356).

use std::sync::Arc;
use std::time::{Duration, Instant};

use horizon_conversation::ComposerDraft;
use horizon_core::queued_message_preview;
use horizon_core::sync::{SyncPanelMessageQueue, SyncQueuedPanelMessage};

const NOTICE_TIME: Duration = Duration::from_secs(5);

/// A new message can stand in the conversation of its home a moment before it stands in the summary of its panel.
const PREVIEW_SETTLE_TIME: Duration = Duration::from_secs(1);

/// Whether the summary has the whole message. A file of the home is not in it.
pub(crate) const fn is_complete(message: &SyncQueuedPanelMessage) -> bool {
    !message.text_cut && message.file_count == 0
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum WaitingAction {
    Edit(u64),
    Delete(u64),
    /// Send all messages now. The ID is the newest message that the person saw.
    SendNow(u64),
}

impl WaitingAction {
    pub(crate) const fn message_id(self) -> u64 {
        match self {
            Self::Edit(id) | Self::Delete(id) | Self::SendNow(id) => id,
        }
    }
}

/// An action that went to the home of a mirrored panel and has no result yet.
#[derive(Clone, Debug)]
pub(crate) struct WaitingRequest {
    pub(crate) input_seq: u64,
    pub(crate) action: WaitingAction,
    /// The message for the field of this device, after the home gave it up.
    pub(crate) edit: Option<ComposerDraft>,
}

#[derive(Clone, Debug)]
pub(crate) struct WaitingMessages {
    queue: Option<Arc<SyncPanelMessageQueue>>,
    pub(crate) clicked: Option<WaitingAction>,
    pub(crate) requests: Vec<WaitingRequest>,
    /// Messages that left the queue, until the summary of the home says the same.
    gone: Vec<u64>,
    notice: Option<(String, Instant)>,
    /// Previews of messages of the home. The conversation can still have them after they left the queue.
    known_previews: Vec<String>,
    other_previews_since: Option<Instant>,
}

impl WaitingMessages {
    pub(super) const fn new() -> Self {
        Self {
            queue: None,
            clicked: None,
            requests: Vec::new(),
            gone: Vec::new(),
            notice: None,
            known_previews: Vec::new(),
            other_previews_since: None,
        }
    }

    pub(crate) fn update(&mut self, queue: Option<Arc<SyncPanelMessageQueue>>) {
        if !self.gone.is_empty() {
            let messages = queue.as_ref().map_or(&[][..], |queue| &queue.messages);
            self.gone
                .retain(|gone| messages.iter().any(|message| message.message_id == *gone));
        }
        self.queue = queue;
    }

    /// The queue for this frame, without the messages that the person took out of it.
    pub(crate) fn shown(&self) -> Option<Arc<SyncPanelMessageQueue>> {
        let queue = self.queue.as_ref()?;
        if self.gone.is_empty() {
            return Some(Arc::clone(queue));
        }
        let messages = queue
            .messages
            .iter()
            .filter(|message| !self.gone.contains(&message.message_id));
        let messages: Vec<_> = messages.cloned().collect();
        let between_steps = queue.between_steps;
        (!messages.is_empty()).then(|| {
            Arc::new(SyncPanelMessageQueue {
                messages,
                between_steps,
            })
        })
    }

    pub(crate) fn stands_in_queue(&self, message_id: u64) -> bool {
        self.message(message_id).is_some()
    }

    fn message(&self, message_id: u64) -> Option<&SyncQueuedPanelMessage> {
        let messages = &self.queue.as_ref()?.messages;
        messages.iter().find(|message| message.message_id == message_id)
    }

    /// The message as a draft for the field, when this device has all of it.
    pub(crate) fn draft_of(&self, message_id: u64) -> Option<ComposerDraft> {
        let message = self.message(message_id).filter(|message| is_complete(message))?;
        let mut draft = ComposerDraft::new();
        draft.set_text(message.text.clone()).ok()?;
        Some(draft)
    }

    pub(crate) fn hide(&mut self, message_id: u64) {
        self.gone.push(message_id);
    }

    pub(crate) fn tell(&mut self, notice: impl Into<String>, now: Instant) {
        self.notice = Some((notice.into(), now + NOTICE_TIME));
    }

    /// What the person must know about the last action, and how long it stays.
    pub(crate) fn notice(&mut self, now: Instant) -> Option<(&str, Duration)> {
        if self.notice.as_ref().is_some_and(|(_, until)| *until <= now) {
            self.notice = None;
        }
        let (text, until) = self.notice.as_ref()?;
        Some((text, until.saturating_duration_since(now)))
    }

    /// How many of `previews` are messages in the own queue of the agent. They stand before the messages of the home.
    /// The time says when to look again.
    pub(crate) fn previews_of_agent(&mut self, previews: &[String], now: Instant) -> (usize, Option<Duration>) {
        self.known_previews.retain(|known| previews.contains(known));
        if let Some(queue) = &self.queue {
            for message in &queue.messages {
                let files = usize::try_from(message.file_count).unwrap_or(usize::MAX);
                let preview = queued_message_preview(&message.text, files).unwrap_or_default();
                if !self.known_previews.contains(&preview) {
                    self.known_previews.push(preview);
                }
            }
        }
        let of_home = previews
            .iter()
            .rev()
            .take_while(|row| self.known_previews.contains(row));
        let of_agent = previews.len() - of_home.count();
        if of_agent == 0 {
            self.other_previews_since = None;
            return (0, None);
        }
        let since = *self.other_previews_since.get_or_insert(now);
        let settle = PREVIEW_SETTLE_TIME.saturating_sub(now.saturating_duration_since(since));
        if settle.is_zero() {
            (of_agent, None)
        } else {
            (0, Some(settle))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn queue(messages: &[(u64, &str)]) -> Arc<SyncPanelMessageQueue> {
        let messages = messages.iter().map(|(message_id, text)| SyncQueuedPanelMessage {
            message_id: *message_id,
            text: (*text).to_owned(),
            ..SyncQueuedPanelMessage::default()
        });
        Arc::new(SyncPanelMessageQueue {
            messages: messages.collect(),
            between_steps: false,
        })
    }

    fn ids(waiting: &WaitingMessages) -> Vec<u64> {
        let shown = waiting.shown();
        shown.map_or_else(Vec::new, |queue| {
            queue.messages.iter().map(|message| message.message_id).collect()
        })
    }

    #[test]
    fn a_message_that_left_the_queue_stays_hidden_until_the_home_says_the_same() {
        let mut waiting = WaitingMessages::new();
        waiting.update(Some(queue(&[(7, "Use blue"), (8, "Only the locks")])));
        waiting.hide(7);
        assert_eq!(ids(&waiting), [8]);
        waiting.update(Some(queue(&[(7, "Use blue"), (8, "Only the locks")])));
        assert_eq!(ids(&waiting), [8], "an older summary");
        waiting.update(Some(queue(&[(8, "Only the locks")])));
        assert!(waiting.gone.is_empty());
        waiting.hide(8);
        assert_eq!(waiting.shown(), None);
    }

    #[test]
    fn rows_of_the_agent_stay_apart_from_messages_of_the_home_in_each_order_of_the_updates() {
        let now = Instant::now();
        let rows = |texts: &[&str]| texts.iter().map(|text| (*text).to_owned()).collect::<Vec<_>>();
        let mut waiting = WaitingMessages::new();
        waiting.update(Some(queue(&[(7, "Use blue\nhere")])));
        assert_eq!(waiting.previews_of_agent(&rows(&["Use blue here"]), now), (0, None));

        // The message left the summary first, and the conversation has it a moment longer.
        waiting.update(None);
        assert_eq!(waiting.previews_of_agent(&rows(&["Use blue here"]), now), (0, None));

        // The next message is in the conversation first.
        let both = rows(&["Typed in the terminal", "Only the locks"]);
        let (count, wait) = waiting.previews_of_agent(&both, now);
        assert_eq!((count, wait), (0, Some(PREVIEW_SETTLE_TIME)));
        waiting.update(Some(queue(&[(8, "Only the locks")])));
        let later = now + PREVIEW_SETTLE_TIME;
        assert_eq!(
            waiting.previews_of_agent(&both, later),
            (1, None),
            "the row of the agent"
        );
        assert_eq!(waiting.previews_of_agent(&[], later), (0, None));
    }

    #[test]
    fn a_notice_ends_by_itself() {
        let now = Instant::now();
        let mut waiting = WaitingMessages::new();
        waiting.tell("busy", now);
        assert_eq!(waiting.notice(now), Some(("busy", NOTICE_TIME)));
        assert_eq!(waiting.notice(now + NOTICE_TIME), None);
    }
}
