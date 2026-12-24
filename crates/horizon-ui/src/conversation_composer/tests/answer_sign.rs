//! What a mirrored question card shows about an answer that has no good result.

use std::cell::RefCell;
use std::time::{Duration, Instant};

use egui::{Color32, Event};
use horizon_conversation::Question;
use horizon_core::sync::{SyncAnswerResult, SyncInputDispatch, SyncInputReceipt};

use super::super::card_space::CardAnswers;
use super::super::card_space::answer_sign::AnswerKeys;
use super::card_space::{Card, CardPanel, SHORT_BODY, SMALLEST_BODY};
use super::focus_height::{SplitFrameResult, find_shape_text_rect};
use super::sample_question;
use crate::theme;

const SECOND: Duration = Duration::from_secs(1);
const LOST: &str = "The answer may be lost. Check the card, then answer again.";
const CHANGED: &str = "The question changed. Read it before you answer.";

fn queued() -> AnswerKeys {
    AnswerKeys::Queued {
        receipt: SyncInputReceipt::default(),
        compared: true,
    }
}

fn next_question() -> Question {
    let mut question = sample_question();
    question.title = "Which season is it?".to_owned();
    question
}

/// The answers of one card at a time that the test chooses.
struct Sent {
    answers: CardAnswers,
    start: Instant,
    now: Instant,
    online: bool,
    newest: Option<Question>,
}

impl Sent {
    fn one(keys: AnswerKeys) -> Self {
        let mut answers = CardAnswers::new();
        let start = Instant::now();
        answers.note(start, &sample_question(), keys, true);
        Self {
            answers,
            start,
            now: start,
            online: true,
            newest: Some(sample_question()),
        }
    }

    fn at(&mut self, age: Duration) -> &mut Self {
        self.now = self.start + age;
        self
    }

    /// `results` has one result for each answer, oldest first.
    fn refresh(&mut self, results: &[SyncAnswerResult]) -> Option<(&'static str, String)> {
        let left = RefCell::new(results.iter());
        self.answers.refresh(self.now, self.newest.as_ref(), self.online, |_| {
            left.borrow_mut().next().expect("a result for each answer").clone()
        });
        assert_eq!(left.borrow().len(), 0, "each queued answer is still known");
        self.shown()
    }

    fn shown(&self) -> Option<(&'static str, String)> {
        let badge = self.answers.badge().map(|(badge, _)| badge);
        badge.zip(self.answers.line().map(|(line, _)| line.to_owned()))
    }

    fn colors(&self) -> Option<(Color32, Color32)> {
        let badge = self.answers.badge().map(|(_, color)| color);
        badge.zip(self.answers.line().map(|(_, color)| color))
    }

    fn assert_waits(&self, shown: Option<&(&str, String)>, badge: &str, line: &str) {
        assert_eq!(shown, Some(&(badge, line.to_owned())));
        assert_eq!(self.colors(), Some((theme::FG_SOFT(), theme::FG_SOFT())), "{badge}");
        assert!(self.answers.blocks_card(), "{badge}: a second answer could arrive too");
    }

    fn assert_failed(&self, shown: Option<&(&str, String)>, badge: &str, line: &str) {
        assert_eq!(shown, Some(&(badge, line.to_owned())));
        assert_eq!(
            self.colors(),
            Some((theme::PALETTE_YELLOW(), theme::PALETTE_RED())),
            "{badge}"
        );
        assert!(!self.answers.blocks_card(), "{badge}: the card is usable at once");
    }
}

fn tracked() -> SyncInputDispatch {
    SyncInputDispatch::Tracked(SyncInputReceipt::default())
}

fn refused(reason: &str) -> SyncAnswerResult {
    SyncAnswerResult::Refused(reason.to_owned())
}

fn stale(reason: &str) -> SyncAnswerResult {
    SyncAnswerResult::Stale(reason.to_owned())
}

#[test]
fn an_answer_on_its_way_has_a_sign_only_after_five_seconds() {
    let mut sent = Sent::one(queued());
    assert_eq!(sent.refresh(&[SyncAnswerResult::Pending]), None);
    assert_eq!(
        sent.at(Duration::from_millis(4_999))
            .refresh(&[SyncAnswerResult::Pending]),
        None
    );
    let shown = sent.at(5 * SECOND).refresh(&[SyncAnswerResult::Pending]);
    sent.assert_waits(shown.as_ref(), "Still sending", "No answer from the other device yet.");
}

#[test]
fn a_delivered_answer_has_no_sign_and_is_forgotten() {
    let mut sent = Sent::one(queued());
    let _ = sent.at(6 * SECOND).refresh(&[SyncAnswerResult::Pending]);
    assert_eq!(sent.refresh(&[SyncAnswerResult::Delivered]), None);
    assert_eq!(sent.refresh(&[]), None);
}

#[test]
fn a_link_that_goes_down_after_the_press_has_a_sign_at_once() {
    let mut sent = Sent::one(queued());
    sent.online = false;
    let shown = sent.at(SECOND).refresh(&[SyncAnswerResult::Pending]);
    sent.assert_waits(
        shown.as_ref(),
        "Waiting for network",
        "The answer is sent if the link comes back soon.",
    );
    sent.online = true;
    assert_eq!(sent.refresh(&[SyncAnswerResult::Pending]), None);
}

#[test]
fn an_answer_that_expires_while_the_link_is_down_is_lost_and_the_card_is_usable() {
    let mut sent = Sent::one(queued());
    sent.online = false;
    let _ = sent.at(29 * SECOND).refresh(&[SyncAnswerResult::Pending]);
    assert!(sent.answers.blocks_card());
    let shown = sent.at(30 * SECOND).refresh(&[SyncAnswerResult::Unknown]);
    sent.assert_failed(shown.as_ref(), "No result", LOST);
}

#[test]
fn an_answer_that_the_home_does_not_compare_sends_the_person_to_the_terminal() {
    let mut sent = Sent::one(AnswerKeys::Queued {
        receipt: SyncInputReceipt::default(),
        compared: false,
    });
    let shown = sent.at(30 * SECOND).refresh(&[SyncAnswerResult::Unknown]);
    sent.assert_failed(
        shown.as_ref(),
        "No result",
        "The answer may be lost. Check the terminal before you answer again.",
    );
}

#[test]
fn a_late_result_replaces_the_sign_of_a_lost_answer() {
    for (result, expected) in [
        (SyncAnswerResult::Delivered, None),
        (
            refused("wait"),
            Some(("Not accepted", "Answer not accepted: wait".to_owned())),
        ),
    ] {
        let mut sent = Sent::one(queued());
        assert!(sent.at(30 * SECOND).refresh(&[SyncAnswerResult::Unknown]).is_some());
        assert_eq!(sent.at(31 * SECOND).refresh(&[result]), expected);
    }
}

#[test]
fn an_answer_that_did_not_enter_the_outbox_was_not_sent() {
    let mut sent = Sent::one(AnswerKeys::NotQueued);
    let shown = sent.refresh(&[]);
    sent.assert_failed(shown.as_ref(), "Not sent", "Answer not sent. Try again.");
}

/// The key to the `Submit` row of a multi-select card. Its Enter goes out later.
fn first_of_two_keys() -> Sent {
    let mut sent = Sent::one(AnswerKeys::Queued {
        receipt: SyncInputReceipt::default(),
        compared: false,
    });
    sent.answers.expect_enter(sent.start);
    sent
}

#[test]
fn the_first_key_of_an_answer_does_not_decide_for_the_enter() {
    for (dispatch, results, expected) in [
        (tracked(), vec![SyncAnswerResult::Delivered], None),
        (
            tracked(),
            vec![refused("wait")],
            Some(("Not accepted", "Answer not accepted: wait".to_owned())),
        ),
        (
            tracked(),
            vec![SyncAnswerResult::Unknown],
            Some((
                "No result",
                "The answer may be lost. Check the terminal before you answer again.".to_owned(),
            )),
        ),
        (
            SyncInputDispatch::Refused,
            vec![],
            Some(("Not sent", "Answer not sent. Try again.".to_owned())),
        ),
    ] {
        let mut sent = first_of_two_keys();
        assert_eq!(sent.at(SECOND).refresh(&[SyncAnswerResult::Delivered]), None);
        assert!(sent.answers.send_enter(|| dispatch));
        assert_eq!(sent.at(2 * SECOND).refresh(&results), expected);
        assert!(
            !sent.answers.send_enter(|| unreachable!("no answer waits for this key")),
            "one Enter for each answer"
        );
    }
}

#[test]
fn an_answer_that_never_gets_its_enter_was_not_sent() {
    for first in [
        SyncAnswerResult::Pending,
        SyncAnswerResult::Delivered,
        SyncAnswerResult::Unknown,
    ] {
        let mut sent = first_of_two_keys();
        let _ = sent.refresh(&[SyncAnswerResult::Delivered]);
        sent.answers.give_up_enter();
        let shown = sent.at(3 * SECOND).refresh(&[first]);
        sent.assert_failed(shown.as_ref(), "Not sent", "Answer not sent. Try again.");
    }
    // The reason of the home says more.
    let mut sent = first_of_two_keys();
    sent.answers.give_up_enter();
    let shown = sent.refresh(&[refused("wait")]);
    sent.assert_failed(shown.as_ref(), "Not accepted", "Answer not accepted: wait");
}

#[test]
fn an_answer_that_the_person_stops_before_its_enter_has_no_sign() {
    let mut sent = first_of_two_keys();
    sent.answers.forget_enter();
    sent.answers.give_up_enter();
    assert_eq!(sent.at(3 * SECOND).refresh(&[]), None);
}

/// Only the press that has a later Enter waits for one.
#[test]
fn an_enter_belongs_only_to_the_answer_of_the_same_press() {
    let mut sent = Sent::one(queued());
    sent.answers.expect_enter(sent.start + SECOND);
    assert_eq!(sent.refresh(&[SyncAnswerResult::Delivered]), None);
    assert_eq!(sent.refresh(&[]), None, "the answer is complete and forgotten");
}

/// A stale answer has two meanings. The newest page decides, and not the text of the home.
#[test]
fn a_stale_answer_says_that_the_question_changed_only_when_it_did() {
    let reason = "this question changed or closed; nothing was typed";
    let mut sent = Sent::one(queued());
    let shown = sent.refresh(&[stale(reason)]);
    sent.assert_failed(
        shown.as_ref(),
        "Not accepted",
        &format!("Answer not accepted: {reason}"),
    );

    let reason = "somebody typed in this terminal before the answer; the answer was not typed";
    for newest in [Some(next_question()), None] {
        let mut sent = Sent::one(queued());
        sent.newest = newest;
        let shown = sent.refresh(&[stale(reason)]);
        sent.assert_failed(shown.as_ref(), "Not accepted", CHANGED);
    }

    let mut sent = Sent::one(AnswerKeys::OtherQuestion);
    let shown = sent.refresh(&[]);
    sent.assert_failed(shown.as_ref(), "Not accepted", CHANGED);
}

#[test]
fn a_question_with_other_ticks_or_another_cursor_is_the_same_question() {
    let mut sent = Sent::one(queued());
    let mut newest = sample_question();
    newest.options[0].selected = false;
    newest.options[1].selected = true;
    newest.cursor = Some(1);
    sent.newest = Some(newest);
    assert_eq!(
        sent.refresh(&[stale("why")]),
        Some(("Not accepted", "Answer not accepted: why".to_owned()))
    );
}

#[test]
fn the_reason_of_the_home_is_one_bounded_line_of_plain_text() {
    for (reason, line) in [
        ("another text\n\u{1b}[31mis on its way".to_owned(), "another text"),
        (String::new(), "The other device did not accept the message."),
        ("\n\t \u{7}".to_owned(), "The other device did not accept the message."),
        ("\u{e5}".repeat(5_000), "\u{e5}\u{e5}"),
    ] {
        let mut sent = Sent::one(queued());
        let (_, shown) = sent.refresh(&[refused(&reason)]).expect("a sign");
        let text = shown
            .strip_prefix("Answer not accepted: ")
            .expect("the words of a refusal");
        assert!(text.starts_with(line), "{text:?}");
        assert!(!text.chars().any(char::is_control), "{text:?}");
        assert!(text.chars().count() <= 201, "{} characters", text.chars().count());
    }
}

#[test]
fn a_failed_answer_keeps_its_sign_until_the_next_press() {
    let mut sent = Sent::one(queued());
    for age in [1, 60, 3_600] {
        let shown = sent.at(age * SECOND).refresh(&[refused("wait")]);
        assert!(shown.is_some(), "after {age} s");
    }
    sent.answers.note(sent.now, &sample_question(), queued(), true);
    assert_eq!(sent.shown(), None);
    assert_eq!(sent.refresh(&[SyncAnswerResult::Pending]), None);
}

#[test]
fn another_painted_card_ends_the_sign() {
    for result in [refused("wait"), SyncAnswerResult::Unknown, SyncAnswerResult::Pending] {
        let mut sent = Sent::one(queued());
        assert!(sent.at(6 * SECOND).refresh(std::slice::from_ref(&result)).is_some());
        sent.newest = Some(next_question());
        assert_eq!(sent.refresh(std::slice::from_ref(&result)), None, "{result:?}");
    }
    let mut sent = Sent::one(queued());
    sent.newest = Some(next_question());
    assert!(sent.refresh(&[stale("why")]).is_some());
    let mut third = next_question();
    third.title.push_str(" And why?");
    sent.newest = Some(third);
    assert_eq!(sent.refresh(&[stale("why")]), None);
}

/// A new connection can show the page without its question for a moment.
#[test]
fn a_sign_comes_back_with_its_question_but_not_after_ten_seconds() {
    for (away, comes_back) in [(9, true), (10, false)] {
        let mut sent = Sent::one(queued());
        assert!(sent.at(SECOND).refresh(&[refused("wait")]).is_some());
        sent.newest = None;
        assert_eq!(sent.refresh(&[refused("wait")]), None);
        let _ = sent.at((1 + away) * SECOND).refresh(&[refused("wait")]);
        sent.newest = Some(sample_question());
        let still_known: &[_] = if comes_back { &[refused("wait")] } else { &[] };
        assert_eq!(sent.refresh(still_known).is_some(), comes_back, "{away} s");
    }
}

/// The lost tick asks for another press. The card must not ask for it while the later answer can arrive.
#[test]
fn an_old_result_that_was_not_read_in_time_has_no_sign_on_a_later_question() {
    for (seconds, sign) in [(39, Some(CHANGED)), (40, None)] {
        let mut sent = Sent::one(queued());
        sent.newest = Some(next_question());
        let shown = sent.at(seconds * SECOND).refresh(&[stale("this question changed")]);
        assert_eq!(shown.as_ref().map(|(_, line)| line.as_str()), sign, "{seconds} s");
    }
}

#[test]
fn a_lost_tick_has_no_sign_while_a_later_answer_can_arrive() {
    let mut sent = Sent::one(queued());
    sent.answers = CardAnswers::new();
    sent.answers.note(sent.start, &sample_question(), queued(), false);
    sent.answers
        .note(sent.start + 28 * SECOND, &sample_question(), queued(), true);
    let lost = SyncAnswerResult::Unknown;
    assert_eq!(
        sent.at(30 * SECOND).refresh(&[lost.clone(), SyncAnswerResult::Pending]),
        None
    );
    let shown = sent.at(33 * SECOND).refresh(&[lost.clone(), SyncAnswerResult::Pending]);
    sent.assert_waits(shown.as_ref(), "Still sending", "No answer from the other device yet.");
    let shown = sent.refresh(&[lost, SyncAnswerResult::Delivered]);
    sent.assert_failed(shown.as_ref(), "No result", LOST);
}

/// A card that shows `sign`, which is the badge of its answer.
fn panel_with(sign: &str, width: f32, body_height: f32) -> (CardPanel, SplitFrameResult) {
    let mut panel = CardPanel::new(Card::Question(sample_question()), width, 14.0);
    let _ = panel.settle(body_height);
    let (result, age, online) = match sign {
        "Still sending" => (SyncAnswerResult::Pending, 6, true),
        "Waiting for network" => (SyncAnswerResult::Pending, 1, false),
        "Not accepted" => (refused("another text is on its way"), 1, true),
        "No result" => (SyncAnswerResult::Unknown, 30, true),
        _ => (SyncAnswerResult::Pending, 1, true),
    };
    let start = Instant::now();
    let answers = &mut panel.composer.deliveries.card_answers;
    if sign == "Not sent" {
        answers.note(start, &sample_question(), AnswerKeys::NotQueued, true);
    } else if !sign.is_empty() {
        answers.note(start, &sample_question(), queued(), true);
    }
    answers.refresh(start + age * SECOND, Some(&sample_question()), online, |_| {
        result.clone()
    });
    let shown = panel.settle(body_height);
    (panel, shown)
}

const SIGNS: [&str; 5] = [
    "Still sending",
    "Waiting for network",
    "Not sent",
    "Not accepted",
    "No result",
];

fn text_color(output: &SplitFrameResult, needle: &str) -> Color32 {
    fn walk(shape: &egui::Shape, needle: &str) -> Option<Color32> {
        match shape {
            egui::Shape::Text(text) if text.galley.text().contains(needle) => {
                Some(text.galley.job.sections[0].format.color)
            }
            egui::Shape::Vec(inner) => inner.iter().find_map(|shape| walk(shape, needle)),
            _ => None,
        }
    }
    let shapes = &output.full.shapes;
    let color = shapes.iter().find_map(|clipped| walk(&clipped.shape, needle));
    color.unwrap_or_else(|| panic!("{needle} is not painted"))
}

fn has_text(output: &SplitFrameResult, needle: &str) -> bool {
    find_shape_text_rect(&output.full.shapes, needle).is_some()
}

#[test]
fn the_card_has_one_height_in_each_state_and_the_badge_is_above_the_first_option() {
    for width in [380.0, 520.0, 900.0] {
        let (plain, _) = panel_with("", width, 900.0);
        let height = plain.composer.card_measure().expect("the card").height;
        for sign in SIGNS {
            let (panel, output) = panel_with(sign, width, 900.0);
            let measure = panel.composer.card_measure().expect("the card");
            assert!(
                (measure.height - height).abs() < 0.5,
                "{sign}, {width}: {height}, now {}",
                measure.height
            );
            let badge = find_shape_text_rect(&output.full.shapes, sign).expect("the badge");
            let first = measure.choice_rects[0].outer;
            assert!(
                badge.max.y <= first.min.y,
                "{sign}, {width}: {badge:?} covers {first:?}"
            );
        }
    }
}

#[test]
fn the_options_are_dimmed_only_while_the_answer_can_still_arrive() {
    let label = "Alphabetical";
    let (_, plain) = panel_with("", 520.0, 900.0);
    assert_eq!(text_color(&plain, label), theme::FG());
    for (index, sign) in SIGNS.into_iter().enumerate() {
        let (_, output) = panel_with(sign, 520.0, 900.0);
        let expected = if index < 2 { theme::FG_DIM() } else { theme::FG() };
        assert_eq!(text_color(&output, label), expected, "{sign}");
    }
}

#[test]
fn the_sign_of_a_link_that_is_down_does_not_move_the_card() {
    let label = "Alphabetical";
    let (_, plain) = panel_with("", 520.0, 900.0);
    let (panel, offline) = panel_with("Waiting for network", 520.0, 900.0);
    let place = |output: &SplitFrameResult| find_shape_text_rect(&output.full.shapes, label);
    assert_eq!(place(&offline), place(&plain));
    assert!(panel.composer.inline_notice().is_none(), "the panel says it already");
}

#[test]
fn a_short_panel_has_the_sentence_as_the_hover_text_of_the_badge() {
    for sign in SIGNS {
        let (mut panel, output) = panel_with(sign, 520.0, SMALLEST_BODY);
        assert!(output.planned.card_owns_body, "the card has the body alone");
        let (line, _) = panel.composer.deliveries.card_answers.line().expect("the sentence");
        let line = line.to_owned();
        assert!(!has_text(&output, &line), "{sign}: no room for the sentence");
        let badge = find_shape_text_rect(&output.full.shapes, sign).expect("the badge");
        assert!(output.body_rect.contains_rect(badge), "{sign}: {badge:?}");
        panel.ctx.all_styles_mut(|style| {
            style.interaction.tooltip_delay = 0.0;
            style.interaction.show_tooltips_only_when_still = false;
        });
        let _ = panel.frame_with(SMALLEST_BODY, vec![Event::PointerMoved(badge.center())]);
        let hovered = panel.settle(SMALLEST_BODY);
        assert!(has_text(&hovered, &line), "{sign}: {line}");
    }
    let (panel, output) = panel_with("No result", 520.0, SHORT_BODY);
    assert!(!output.planned.card_owns_body);
    let (line, _) = panel.composer.inline_notice().expect("the sentence");
    assert!(has_text(&output, line), "the composer shows the sentence");
}
