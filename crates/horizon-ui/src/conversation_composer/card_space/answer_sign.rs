//! What an away device knows about the answers that it sent to a question card
//! of another device. The person must see an answer that got lost, and the card
//! must not take a second answer while the first one can still arrive.

use std::time::{Duration, Instant};

use egui::{Color32, Context};
use horizon_conversation::Question;
use horizon_core::sync::{SyncAnswerResult, SyncInputDispatch, SyncInputReceipt};

use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_composer::delivery::{Target, refusal_text};
use crate::theme;

/// A slow link gives most results in less time than this.
const QUIET_WAIT: Duration = Duration::from_secs(5);
/// The sign of an answer stays this long without an open question. A new
/// connection can show the page without its question for a moment.
const KEEP_WITHOUT_QUESTION: Duration = Duration::from_secs(10);
/// An answer expires without a message, so its result is read this often after `QUIET_WAIT`.
const RESULT_CHECK: Duration = Duration::from_secs(1);
/// Each answer has a result before this time. A panel that showed its terminal
/// until then must not put the sign of an old answer on a later question.
const TOO_LATE: Duration = Duration::from_secs(40);

#[derive(Clone, Debug, Eq, PartialEq)]
enum CardSign {
    /// No result after `QUIET_WAIT`.
    Waiting,
    /// The link or the home went away after the press.
    Offline,
    NotSent,
    Refused(String),
    Changed,
    /// The answer can have arrived. `compared`: the home compares it with its own question.
    Lost {
        compared: bool,
    },
}

impl CardSign {
    const fn badge(&self) -> &'static str {
        match self {
            Self::Waiting => "Still sending",
            Self::Offline => "Waiting for network",
            Self::NotSent => "Not sent",
            Self::Refused(_) | Self::Changed => "Not accepted",
            Self::Lost { .. } => "No result",
        }
    }

    fn line(&self) -> String {
        match self {
            Self::Waiting => "No answer from the other device yet.",
            Self::Offline => "The answer is sent if the link comes back soon.",
            Self::NotSent => "Answer not sent. Try again.",
            Self::Refused(reason) => return format!("Answer not accepted: {reason}"),
            Self::Changed => "The question changed. Read it before you answer.",
            Self::Lost { compared: true } => "The answer may be lost. Check the card, then answer again.",
            Self::Lost { compared: false } => "The answer may be lost. Check the terminal before you answer again.",
        }
        .to_owned()
    }

    fn badge_color(&self) -> Color32 {
        if self.blocks_card() {
            theme::FG_SOFT()
        } else {
            theme::PALETTE_YELLOW()
        }
    }

    fn line_color(&self) -> Color32 {
        if self.blocks_card() {
            theme::FG_SOFT()
        } else {
            theme::PALETTE_RED()
        }
    }

    /// The answer can still arrive, so the card takes no other one.
    const fn blocks_card(&self) -> bool {
        matches!(self, Self::Waiting | Self::Offline)
    }
}

/// `question_open`: the newest page of the home still shows the question of this answer.
fn sign_of(
    result: SyncAnswerResult,
    age: Duration,
    online: bool,
    question_open: bool,
    compared: bool,
) -> Option<CardSign> {
    match result {
        SyncAnswerResult::Delivered => None,
        SyncAnswerResult::Pending if !online => Some(CardSign::Offline),
        SyncAnswerResult::Pending => (age >= QUIET_WAIT).then_some(CardSign::Waiting),
        SyncAnswerResult::Stale(_) if !question_open => Some(CardSign::Changed),
        SyncAnswerResult::Stale(reason) | SyncAnswerResult::Refused(reason) => {
            Some(CardSign::Refused(refusal_text(&reason)))
        }
        SyncAnswerResult::Unknown => Some(CardSign::Lost { compared }),
    }
}

/// The parts of a question that no tick and no cursor changes.
#[derive(Clone, Debug, Eq, PartialEq)]
struct AskedQuestion {
    title: String,
    active_tab: Option<usize>,
    options: Vec<String>,
}

impl From<&Question> for AskedQuestion {
    fn from(question: &Question) -> Self {
        Self {
            title: question.title.clone(),
            active_tab: question.active_tab,
            options: question.options.iter().map(|option| option.label.clone()).collect(),
        }
    }
}

/// Where the keys of an answer went.
#[derive(Clone)]
pub(crate) enum AnswerKeys {
    /// `compared`: the home compares the answer with its own question before it types.
    Queued { receipt: SyncInputReceipt, compared: bool },
    /// This device did not queue them.
    NotQueued,
    /// The painted card did not show the newest question, so no key was sent.
    OtherQuestion,
}

/// The Enter of an answer whose first key only moves the cursor to the Submit row.
#[derive(Clone, Copy, Eq, PartialEq)]
enum LaterEnter {
    /// `AnswerKeys` holds the last key of the answer.
    None,
    /// It goes out when this device sees the Submit row.
    Waits,
    /// This device gave up. The home did not get the answer.
    NeverSent,
}

#[derive(Clone)]
struct SentAnswer {
    asked: AskedQuestion,
    keys: AnswerKeys,
    enter: LaterEnter,
    completes: bool,
    since: Instant,
    settled: bool,
    /// The question that took the place of `asked` when the answer was too late for it.
    replaced_by: Option<AskedQuestion>,
    without_question_since: Option<Instant>,
}

enum Verdict {
    Drop,
    Keep,
    Show(CardSign),
}

impl SentAnswer {
    fn verdict(
        &mut self,
        now: Instant,
        newest: Option<&AskedQuestion>,
        online: bool,
        result: impl FnOnce(&SyncInputReceipt) -> SyncAnswerResult,
    ) -> Verdict {
        let open = newest == Some(&self.asked);
        let sign = match &self.keys {
            AnswerKeys::NotQueued => Some(CardSign::NotSent),
            AnswerKeys::OtherQuestion => Some(CardSign::Changed),
            AnswerKeys::Queued { receipt, compared } => {
                let result = result(receipt);
                self.settled = result != SyncAnswerResult::Pending;
                match (self.enter, result) {
                    (LaterEnter::Waits, SyncAnswerResult::Delivered) => {
                        self.settled = false;
                        None
                    }
                    (
                        LaterEnter::NeverSent,
                        SyncAnswerResult::Pending | SyncAnswerResult::Delivered | SyncAnswerResult::Unknown,
                    ) => {
                        self.settled = true;
                        Some(CardSign::NotSent)
                    }
                    (_, result) => {
                        let age = now.saturating_duration_since(self.since);
                        sign_of(result, age, online, open, *compared)
                    }
                }
            }
        };
        let Some(sign) = sign else {
            return if self.settled { Verdict::Drop } else { Verdict::Keep };
        };
        let first_look = self.replaced_by.is_none() && self.without_question_since.is_none();
        if self.settled && !open && first_look && now.saturating_duration_since(self.since) >= TOO_LATE {
            return Verdict::Drop;
        }
        if newest.is_some() {
            self.without_question_since = None;
        } else if self.settled {
            let since = *self.without_question_since.get_or_insert(now);
            if now.saturating_duration_since(since) >= KEEP_WITHOUT_QUESTION {
                return Verdict::Drop;
            }
            return if sign == CardSign::Changed {
                Verdict::Show(sign)
            } else {
                Verdict::Keep
            };
        }
        if open {
            return Verdict::Show(sign);
        }
        if !self.settled {
            return Verdict::Keep;
        }
        if sign == CardSign::Changed
            && let Some(newest) = newest
            && !matches!(self.keys, AnswerKeys::OtherQuestion)
            && *self.replaced_by.get_or_insert_with(|| newest.clone()) == *newest
        {
            return Verdict::Show(sign);
        }
        Verdict::Drop
    }
}

#[derive(Clone)]
struct ShownSign {
    sign: CardSign,
    line: String,
}

/// The answers of this panel without a good result, oldest first. The outbox
/// limits the answers that wait, and each press removes the settled ones.
#[derive(Clone, Default)]
pub(in crate::conversation_composer) struct CardAnswers {
    sent: Vec<SentAnswer>,
    shown: Option<ShownSign>,
}

impl CardAnswers {
    pub(in crate::conversation_composer) const fn new() -> Self {
        Self {
            sent: Vec::new(),
            shown: None,
        }
    }

    pub(in crate::conversation_composer) fn note(
        &mut self,
        now: Instant,
        question: &Question,
        keys: AnswerKeys,
        completes: bool,
    ) {
        self.shown = None;
        self.sent.retain(|answer| !answer.settled);
        self.sent.push(SentAnswer {
            asked: question.into(),
            settled: !matches!(keys, AnswerKeys::Queued { .. }),
            keys,
            enter: LaterEnter::None,
            completes,
            since: now,
            replaced_by: None,
            without_question_since: None,
        });
    }

    /// The answer of this press is complete only with an Enter that goes out later.
    pub(in crate::conversation_composer) fn expect_enter(&mut self, now: Instant) {
        if let Some(answer) = self.sent.last_mut().filter(|answer| answer.since == now) {
            answer.enter = LaterEnter::Waits;
        }
    }

    /// The Enter decides from now on what became of its answer. False: no answer waits for an Enter.
    pub(in crate::conversation_composer) fn send_enter(&mut self, write: impl FnOnce() -> SyncInputDispatch) -> bool {
        let Some(index) = self.sent.iter().position(|answer| answer.enter == LaterEnter::Waits) else {
            return false;
        };
        let keys = match write() {
            SyncInputDispatch::Tracked(receipt) => AnswerKeys::Queued {
                receipt,
                compared: false,
            },
            SyncInputDispatch::Refused => AnswerKeys::NotQueued,
            SyncInputDispatch::Untracked => {
                self.sent.remove(index);
                return true;
            }
        };
        let answer = &mut self.sent[index];
        answer.settled = matches!(keys, AnswerKeys::NotQueued);
        (answer.keys, answer.enter) = (keys, LaterEnter::None);
        true
    }

    /// No Enter waits in the panel, so an answer that still expects one never gets it.
    pub(in crate::conversation_composer) fn give_up_enter(&mut self) {
        for answer in &mut self.sent {
            if answer.enter == LaterEnter::Waits {
                answer.enter = LaterEnter::NeverSent;
                // The sign has to appear again in place of the reason that the composer shows.
                self.shown = None;
            }
        }
    }

    /// The person sends an own answer or stops the agent in place of the Enter.
    pub(in crate::conversation_composer) fn forget_enter(&mut self) {
        self.sent.retain(|answer| answer.enter == LaterEnter::None);
    }

    /// Read the results again. Returns true when a new sign appears.
    pub(in crate::conversation_composer) fn refresh(
        &mut self,
        now: Instant,
        question: Option<&Question>,
        online: bool,
        result: impl Fn(&SyncInputReceipt) -> SyncAnswerResult,
    ) -> bool {
        let newest = question.map(AskedQuestion::from);
        let (mut waiting, mut failed) = (None, None);
        let mut answer_can_arrive = false;
        self.sent.retain_mut(|answer| {
            let verdict = answer.verdict(now, newest.as_ref(), online, &result);
            answer_can_arrive |= answer.completes && !answer.settled && newest.as_ref() == Some(&answer.asked);
            match verdict {
                Verdict::Drop => return false,
                Verdict::Keep => {}
                Verdict::Show(sign) if sign.blocks_card() => {
                    waiting.get_or_insert(sign);
                }
                Verdict::Show(sign) => {
                    failed.get_or_insert(sign);
                }
            }
            true
        });
        // A second answer could reach the home beside the one that still waits, so a lost tick is not shown then.
        let sign = waiting.or_else(|| failed.filter(|_| !answer_can_arrive));
        if sign.as_ref() == self.shown.as_ref().map(|shown| &shown.sign) {
            return false;
        }
        self.shown = sign.map(|sign| ShownSign {
            line: sign.line(),
            sign,
        });
        self.shown.is_some()
    }

    /// The time to the next change that no message of the home announces.
    fn next_change(&self, now: Instant) -> Option<Duration> {
        self.sent
            .iter()
            .filter(|answer| !answer.settled || answer.without_question_since.is_some())
            .map(|answer| {
                QUIET_WAIT
                    .checked_sub(now.saturating_duration_since(answer.since))
                    .filter(|left| !left.is_zero())
                    .unwrap_or(RESULT_CHECK)
            })
            .min()
    }

    pub(in crate::conversation_composer) fn blocks_card(&self) -> bool {
        self.shown.as_ref().is_some_and(|shown| shown.sign.blocks_card())
    }

    pub(in crate::conversation_composer) fn badge(&self) -> Option<(&'static str, Color32)> {
        self.shown
            .as_ref()
            .map(|shown| (shown.sign.badge(), shown.sign.badge_color()))
    }

    /// The sentence that the composer shows below its field. The panel shows
    /// already that its link is down, and the card must not move then.
    pub(in crate::conversation_composer) fn field_line(&self) -> Option<(&str, Color32)> {
        let offline = self.shown.as_ref().is_some_and(|shown| shown.sign == CardSign::Offline);
        self.line().filter(|_| !offline)
    }

    /// The sentence of the sign and its colour.
    pub(in crate::conversation_composer) fn line(&self) -> Option<(&str, Color32)> {
        self.shown
            .as_ref()
            .map(|shown| (shown.line.as_str(), shown.sign.line_color()))
    }
}

impl ComposerWidgetState {
    /// The keys of `question` left the card, or this device did not send them.
    pub(crate) fn note_mirrored_answer(
        &mut self,
        now: Instant,
        question: &Question,
        keys: AnswerKeys,
        completes: bool,
    ) {
        self.deliveries.card_answers.note(now, question, keys, completes);
        self.clear_submit_error();
    }

    /// The keys of the answer of this press do not hold its Enter.
    pub(crate) fn expect_answer_enter(&mut self, now: Instant) {
        self.deliveries.card_answers.expect_enter(now);
    }

    /// Send the Enter of an answer to a mirrored card. False: no answer waits for it, and `write` did not run.
    pub(crate) fn send_answer_enter(&mut self, write: impl FnOnce() -> SyncInputDispatch) -> bool {
        self.deliveries.card_answers.send_enter(write)
    }

    /// Show what became of the answers that this device sent to the home. `question` is the newest one of the home.
    pub(super) fn refresh_answer_sign(
        &mut self,
        ctx: &Context,
        now: Instant,
        question: Option<&Question>,
        target: Option<Target<'_>>,
    ) {
        let home_offline = self.home_offline();
        let enter_waits = self.submit_pending;
        let answers = &mut self.deliveries.card_answers;
        if answers.sent.is_empty() && answers.shown.is_none() {
            return;
        }
        if !enter_waits {
            answers.give_up_enter();
        }
        let Some((sub, node, panel)) = target else {
            *answers = CardAnswers::new();
            return;
        };
        let appeared = answers.refresh(now, question, sub.is_online() && !home_offline, |receipt| {
            sub.answer_result(receipt, node, panel)
        });
        if let Some(wait) = answers.next_change(now) {
            ctx.request_repaint_after(wait);
        }
        if answers.shown.is_some() && !answers.blocks_card() {
            self.deliveries.answered = None;
        }
        if appeared {
            self.clear_submit_error();
        }
    }
}
