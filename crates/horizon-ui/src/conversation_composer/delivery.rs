//! Per-composer status for the two classified writes of a mirrored prompt.
//! Never synthesize input from a delivery result or match prompts by their text.

mod one_input;

use std::collections::VecDeque;
use std::fmt;
use std::time::{Duration, Instant};

use horizon_conversation::ComposerDraft;
use horizon_core::sync::{SyncDeviceRole, SyncInputDelivery, SyncInputDispatch, SyncInputReceipt, SyncSubscriber};

pub(crate) use self::one_input::OneInputMessage;

const MAX_MESSAGES: usize = 64;
const MAX_REASON_CHARS: usize = 200;
const WARN_AFTER: Duration = Duration::from_secs(15);
const CONFIRM_FOR: Duration = Duration::from_secs(2);
const KEEP_WARNING: Duration = Duration::from_secs(15);

#[derive(Clone)]
pub(crate) struct SendingNotice {
    pub label: &'static str,
    pub count: usize,
    pub files: usize,
    pub text: String,
}

impl SendingNotice {
    pub(crate) fn local(draft: &ComposerDraft) -> Self {
        Self {
            label: "Sending",
            count: 1,
            files: draft.attachments.len(),
            text: draft.sending_preview(),
        }
    }

    fn result(label: &'static str) -> Self {
        Self {
            label,
            count: 1,
            files: 0,
            text: String::new(),
        }
    }
}

/// A message that the home refused.
pub(crate) struct RefusedMessage {
    /// The message, if the home wrote no byte of it. `None` when only the final Enter was refused: the text then
    /// stands in the terminal, and a second copy in the field could send it twice.
    pub draft: Option<ComposerDraft>,
    pub reason: String,
}

#[derive(Clone)]
struct Message {
    notice: SendingNotice,
    draft: ComposerDraft,
    since: Instant,
    paste: SyncInputReceipt,
    enter: SyncInputReceipt,
}

#[derive(Clone, Default)]
pub(crate) struct Deliveries {
    // At most one delayed submit per panel. Once its Enter is dispatched
    // other prompts may start before their predecessors have settled.
    waiting: Option<(SyncInputReceipt, ComposerDraft)>,
    terminal: Option<u64>,
    messages: VecDeque<Message>,
    one_input: VecDeque<OneInputMessage>,
    warning_until: Option<Instant>,
    confirmed_until: Option<Instant>,
    /// The answer of the open card, on this device or another one.
    pub(super) answered: Option<super::card_space::AnsweredCard>,
    pub(super) card_answers: super::card_space::CardAnswers,
}

impl fmt::Debug for Deliveries {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Deliveries")
            .field("pending", &self.outstanding())
            .finish_non_exhaustive()
    }
}

/// The reason comes from another computer. Show one bounded line of it.
pub(crate) fn refusal_text(reason: &str) -> String {
    let line: String = reason
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_REASON_CHARS)
        .collect();
    if line.trim().is_empty() {
        "The other device did not accept the message.".to_owned()
    } else {
        line
    }
}

pub(crate) type Target<'a> = (&'a SyncSubscriber, &'a str, &'a str);

impl Deliveries {
    pub(crate) const fn new() -> Self {
        Self {
            waiting: None,
            terminal: None,
            messages: VecDeque::new(),
            one_input: VecDeque::new(),
            warning_until: None,
            confirmed_until: None,
            answered: None,
            card_answers: super::card_space::CardAnswers::new(),
        }
    }

    pub(crate) fn begin(&mut self, terminal: u64, paste: SyncInputReceipt, draft: &ComposerDraft) {
        self.use_terminal(terminal);
        self.waiting = Some((paste, draft.clone()));
    }

    fn use_terminal(&mut self, terminal: u64) {
        if self.terminal != Some(terminal) {
            *self = Self {
                terminal: Some(terminal),
                one_input: std::mem::take(&mut self.one_input),
                ..Self::default()
            };
        }
    }

    pub(crate) fn cancel(&mut self) {
        self.waiting = None;
    }

    /// No answer of this panel expects its Enter after this.
    pub(crate) fn forget_answer_enter(&mut self) {
        self.card_answers.forget_enter();
    }

    pub(crate) fn waiting(&self) -> bool {
        self.waiting.is_some()
    }

    /// Check that the paste still belongs to this exact writable panel before
    /// consuming the delayed Enter. An outbox reset cannot authorize a key.
    pub(crate) fn can_finish(&self, terminal: u64, target: Option<Target<'_>>) -> bool {
        let (Some((paste, _)), Some((sub, node, panel))) = (&self.waiting, target) else {
            return false;
        };
        self.terminal == Some(terminal)
            && sub.role() == SyncDeviceRole::Full
            && matches!(
                sub.input_delivery(paste, node, panel),
                SyncInputDelivery::Pending | SyncInputDelivery::Delivered
            )
    }

    /// Why the home refused the paste of the message whose Enter still waits.
    pub(crate) fn waiting_refusal(&self, target: Option<Target<'_>>) -> Option<String> {
        let ((paste, _), (sub, node, panel)) = (self.waiting.as_ref()?, target?);
        sub.input_refusal(paste, node, panel)
            .map(|reason| refusal_text(&reason))
    }

    /// Messages that can still come back to the field.
    pub(crate) fn outstanding(&self) -> usize {
        self.messages.len() + self.one_input.len()
    }

    /// Take the messages that the home refused after their Enter was sent. Every other result stays with
    /// [`Self::notice`].
    pub(crate) fn take_refused(&mut self, target: Option<Target<'_>>) -> Vec<RefusedMessage> {
        let Some((sub, node, panel)) = target.filter(|_| !self.messages.is_empty()) else {
            return Vec::new();
        };
        self.split_refused(
            |input| sub.input_delivery(input, node, panel),
            |input| sub.input_refusal(input, node, panel),
        )
    }

    pub(crate) fn split_refused(
        &mut self,
        status: impl Fn(&SyncInputReceipt) -> SyncInputDelivery,
        refusal: impl Fn(&SyncInputReceipt) -> Option<String>,
    ) -> Vec<RefusedMessage> {
        let mut refused = Vec::new();
        self.messages.retain_mut(|message| {
            let (draft, reason) = if let Some(reason) = refusal(&message.paste) {
                (Some(std::mem::take(&mut message.draft)), reason)
            } else if status(&message.paste) == SyncInputDelivery::Delivered
                && let Some(reason) = refusal(&message.enter)
            {
                (None, reason)
            } else {
                return true;
            };
            refused.push(RefusedMessage {
                draft,
                reason: refusal_text(&reason),
            });
            false
        });
        refused
    }

    pub(crate) fn finish(&mut self, enter: SyncInputDispatch, now: Instant) -> bool {
        let (Some((paste, draft)), SyncInputDispatch::Tracked(enter)) = (self.waiting.take(), enter) else {
            return false;
        };
        if self.messages.len() == MAX_MESSAGES {
            self.messages.pop_front();
            self.warning_until = Some(now + KEEP_WARNING);
        }
        self.messages.push_back(Message {
            paste,
            enter,
            notice: SendingNotice::local(&draft),
            draft,
            since: now,
        });
        true
    }

    /// Return the latest bounded preview and the next time its wording can change.
    /// The normal subscriber wakeup covers receipt updates, including late results.
    pub(crate) fn notice(
        &mut self,
        terminal: Option<u64>,
        target: Option<Target<'_>>,
        posting: Option<&ComposerDraft>,
        now: Instant,
    ) -> (Option<SendingNotice>, Option<Instant>) {
        let local = posting.map(SendingNotice::local);
        if self.outstanding() == 0 && self.warning_until.is_none() && self.confirmed_until.is_none() {
            return (local, None);
        }
        let Some((sub, node, panel)) =
            target.filter(|(sub, _, _)| self.terminal == terminal && sub.role() == SyncDeviceRole::Full)
        else {
            self.messages.clear();
            self.warning_until = None;
            self.confirmed_until = None;
            return (
                local.or_else(|| self.one_input.back().map(OneInputMessage::notice)),
                None,
            );
        };
        self.resolve(local, sub.is_online(), now, |receipt| {
            sub.input_delivery(receipt, node, panel)
        })
    }

    pub(crate) fn resolve(
        &mut self,
        local: Option<SendingNotice>,
        online: bool,
        now: Instant,
        mut status: impl FnMut(&SyncInputReceipt) -> SyncInputDelivery,
    ) -> (Option<SendingNotice>, Option<Instant>) {
        use SyncInputDelivery::{Delivered, Failed, Pending, Unknown};

        self.messages
            .retain(|message| match (status(&message.paste), status(&message.enter)) {
                (Delivered, Delivered) => {
                    self.confirmed_until = Some(now + CONFIRM_FOR);
                    false
                }
                (Unknown | Failed, _) | (_, Unknown | Failed) => {
                    self.warning_until = Some(now + KEEP_WARNING);
                    false
                }
                (Pending, _) | (_, Pending) => true,
            });
        self.warning_until = self.warning_until.filter(|until| *until > now);
        self.confirmed_until = self.confirmed_until.filter(|until| *until > now);
        self.current(local, online, now)
    }

    fn current(
        &self,
        local: Option<SendingNotice>,
        online: bool,
        now: Instant,
    ) -> (Option<SendingNotice>, Option<Instant>) {
        let first = [
            self.messages.front().map(|message| message.since),
            self.oldest_one_input(),
        ];
        let first = first.into_iter().flatten().min().map(|since| since + WARN_AFTER);
        let slow = first.is_some_and(|deadline| deadline <= now);
        let deadline = self.warning_until.into_iter().chain(first.filter(|_| !slow)).min();
        let count = self.outstanding() + usize::from(local.is_some());
        let Some(mut notice) = local.or_else(|| self.latest()) else {
            let result = if self.warning_until.is_some() {
                Some(SendingNotice::result("Delivery unknown · Check terminal"))
            } else {
                self.confirmed_until.map(|_| SendingNotice::result("Sent to terminal"))
            };
            return (result, self.warning_until.or(self.confirmed_until));
        };
        notice.count = count;
        if self.warning_until.is_some() {
            notice.label = "Check terminal · Sending";
        } else if !online {
            notice.label = "Waiting for network";
        } else if slow {
            notice.label = "Delivery unknown";
        }
        (Some(notice), deadline)
    }

    fn latest(&self) -> Option<SendingNotice> {
        match (self.messages.back(), self.one_input.back()) {
            (Some(two), Some(one)) if one.since < two.since => Some(two.notice.clone()),
            (two, one) => one
                .map(OneInputMessage::notice)
                .or_else(|| two.map(|message| message.notice.clone())),
        }
    }
}
