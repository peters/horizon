//! An open card in a short panel. While the body holds the smallest card
//! and the smallest composer, the card body and the choices become smaller
//! in the space order and scroll inside the card, and the composer stays in
//! the body. In a body that is smaller than that, the card has the body
//! alone and the composer is not shown.

use egui::{Event, Key, Modifiers};
use horizon_conversation::{AgentState, ComposerAction, PermissionPrompt, Question, QuestionOption};

use super::super::{ComposerProps, ComposerWidgetState, FieldText};
use super::focus_height::{SplitFrameResult, input_with_size, run_split_frame_with, synthetic_doc};
use super::option_wrap::{long_question, long_scope_prompt};
use crate::conversation_view::ConversationView;

/// Margin of the test window around the panel body, top and bottom together.
const WINDOW_MARGIN: f32 = 16.0;
/// Body of a Conversation panel with the smallest panel height (220 points),
/// measured in the real window.
pub(super) const SMALLEST_BODY: f32 = 138.0;
/// A body that holds the smallest card and the smallest composer together.
pub(super) const SHORT_BODY: f32 = 420.0;
const TALL_BODY: f32 = 900.0;
const WIDTHS: [f32; 3] = [380.0, 440.0, 520.0];
/// Body text size at 100 percent and at 200 percent.
const BODY_SIZES: [f32; 2] = [14.0, 28.0];

pub(super) enum Card {
    Permission(PermissionPrompt),
    Question(Question),
    /// The card closed: the agent has no question for the person.
    Closed,
}

pub(super) struct CardPanel {
    pub(super) ctx: egui::Context,
    doc: horizon_conversation::ConversationDocument,
    view: ConversationView,
    pub(super) composer: ComposerWidgetState,
    pub(super) card: Card,
    width: f32,
    body_size: f32,
}

impl CardPanel {
    pub(super) fn new(card: Card, width: f32, body_size: f32) -> Self {
        Self {
            ctx: egui::Context::default(),
            doc: synthetic_doc(12),
            view: ConversationView::new(92),
            composer: ComposerWidgetState::new(),
            card,
            width,
            body_size,
        }
    }

    pub(super) fn frame_with(&mut self, body_height: f32, events: Vec<Event>) -> SplitFrameResult {
        let mut props = ComposerProps::new("card_space");
        props.active = true;
        props.field_text = FieldText::for_body_size(self.body_size, 1.0);
        match &self.card {
            Card::Permission(prompt) => props.permission_prompt = Some(prompt),
            Card::Question(question) => {
                props.agent_state = AgentState::Asking;
                props.question = Some(question);
            }
            Card::Closed => {}
        }
        run_split_frame_with(
            &self.ctx,
            input_with_size([self.width, body_height + WINDOW_MARGIN], events),
            &self.doc,
            &mut self.composer,
            &mut self.view,
            &mut props,
        )
    }

    pub(super) fn settle(&mut self, body_height: f32) -> SplitFrameResult {
        let mut last = self.frame_with(body_height, Vec::new());
        for _ in 0..5 {
            last = self.frame_with(body_height, Vec::new());
        }
        last
    }

    pub(super) fn what(&self) -> String {
        format!("{} pt wide, body text {}", self.width, self.body_size)
    }

    fn assert_surface_inside(&self, res: &SplitFrameResult) {
        let what = self.what();
        assert!(
            (res.body_rect.height() - res.body_rect.height().round()).abs() < 0.01,
            "{what}: body {:?}",
            res.body_rect
        );
        assert!(
            res.comp_rect.min.y >= res.body_rect.min.y - 0.5 && res.comp_rect.max.y <= res.body_rect.max.y + 0.5,
            "{what}: the card and the composer {:?} must be inside the body {:?}",
            res.comp_rect,
            res.body_rect
        );
    }

    fn assert_composer_inside(&self, res: &SplitFrameResult) {
        let what = self.what();
        self.assert_surface_inside(res);
        assert!(!res.planned.card_owns_body, "{what}: the body holds the composer");
        let row = self.composer.last_action_row_rect().expect("action row");
        assert!(
            row.min.y >= res.body_rect.min.y - 0.5 && row.max.y <= res.body_rect.max.y + 0.5,
            "{what}: the action row {row:?} must be inside the body {:?}",
            res.body_rect
        );
        let send = self.composer.last_send_button_rect().expect("Send button");
        assert!(
            res.body_rect.expand(0.5).contains_rect(send),
            "{what}: Send {send:?} must be inside the body {:?}",
            res.body_rect
        );
    }

    /// The card has the body alone: no part of the composer shows, and the
    /// choices show in the card.
    fn assert_card_alone(&self, res: &SplitFrameResult) {
        let what = self.what();
        self.assert_surface_inside(res);
        assert!(res.planned.card_owns_body, "{what}: the card must have the body alone");
        assert_eq!(self.composer.last_action_row_rect(), None, "{what}: no action row");
        assert_eq!(self.composer.last_send_button_rect(), None, "{what}: no Send button");
        assert_eq!(res.output.field_rect, None, "{what}: no draft field");
        let measure = self.composer.card_measure().expect("card measure");
        let viewport = measure.choices.viewport.expect("choices viewport");
        assert!(
            res.body_rect.expand(0.5).contains_rect(viewport) && viewport.height() >= 12.0,
            "{what}: the choices {viewport:?} must show inside the body {:?}",
            res.body_rect
        );
        assert!(
            (res.reserved_h - res.actual_reserved).abs() <= 0.5,
            "{what}: reserved {} and painted {} must agree",
            res.reserved_h,
            res.actual_reserved
        );
    }
}

/// A command of twelve lines and two long choices.
pub(super) fn tall_prompt() -> PermissionPrompt {
    let mut prompt = long_scope_prompt();
    let code = prompt.code.as_mut().expect("command preview");
    code.text = (1..=12)
        .map(|line| format!("count-mussels --transect {line} --tide low"))
        .collect::<Vec<_>>()
        .join(" && \\\n");
    prompt
}

/// A question text of many lines and six choices.
pub(super) fn tall_question() -> Question {
    let mut question = long_question();
    question.prompt = Some(
        "The survey can cover the whole shore or only a part of it. A larger part takes more low tides. \
         Select the part that the report must show."
            .to_owned(),
    );
    for name in ["North end", "South end", "Tide pools"] {
        question.options.push(QuestionOption {
            label: name.to_owned(),
            description: Some("Only this part of the shore".to_owned()),
            selected: false,
        });
    }
    question
}

/// The same question when the program has more choices than its panel can show.
fn shortened_question() -> Question {
    let mut question = tall_question();
    question.prompt = Some("More choices are in Terminal view.".to_owned());
    assert!(question.has_hidden_options());
    question
}

fn each_panel(body_height: f32, card: impl Fn() -> Card, check: impl Fn(&mut CardPanel, &SplitFrameResult)) {
    for width in WIDTHS {
        for body_size in BODY_SIZES {
            let mut panel = CardPanel::new(card(), width, body_size);
            let res = panel.settle(body_height);
            check(&mut panel, &res);
        }
    }
}

pub(super) fn key(key: Key) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    }
}

#[test]
fn permission_card_and_action_row_stay_inside_a_short_body() {
    each_panel(
        SHORT_BODY,
        || Card::Permission(tall_prompt()),
        |panel, res| panel.assert_composer_inside(res),
    );
}

#[test]
fn question_card_and_action_row_stay_inside_a_short_body() {
    each_panel(
        SHORT_BODY,
        || Card::Question(tall_question()),
        |panel, res| panel.assert_composer_inside(res),
    );
}

/// The button for the terminal is one more row below the choices.
#[test]
fn shortened_question_card_stays_inside_each_body() {
    each_panel(
        SHORT_BODY,
        || Card::Question(shortened_question()),
        |panel, res| panel.assert_composer_inside(res),
    );
    each_panel(
        SMALLEST_BODY,
        || Card::Question(shortened_question()),
        |panel, res| panel.assert_card_alone(res),
    );
}

#[test]
fn permission_card_has_the_smallest_body_alone() {
    each_panel(
        SMALLEST_BODY,
        || Card::Permission(tall_prompt()),
        |panel, res| panel.assert_card_alone(res),
    );
}

#[test]
fn question_card_has_the_smallest_body_alone() {
    each_panel(
        SMALLEST_BODY,
        || Card::Question(tall_question()),
        |panel, res| panel.assert_card_alone(res),
    );
}

#[test]
fn card_never_leaves_the_body_at_any_height() {
    // From below the smallest body of a real panel to a body that holds the
    // composer.
    for body in (120..=460_u16).step_by(10) {
        each_panel(
            f32::from(body),
            || Card::Question(tall_question()),
            |panel, res| {
                if res.planned.card_owns_body {
                    panel.assert_surface_inside(res);
                } else {
                    panel.assert_composer_inside(res);
                }
            },
        );
    }
}

#[test]
fn composer_returns_with_its_draft_when_the_body_is_tall_again() {
    for card in [
        Card::Permission(tall_prompt()),
        Card::Question(tall_question()),
        Card::Question(shortened_question()),
    ] {
        let mut panel = CardPanel::new(card, 440.0, 14.0);
        panel
            .composer
            .draft
            .set_text("count the limpets".to_owned())
            .expect("draft");
        let res = panel.settle(SMALLEST_BODY);
        panel.assert_card_alone(&res);
        assert_eq!(panel.composer.draft.text, "count the limpets");
        let res = panel.settle(TALL_BODY);
        panel.assert_composer_inside(&res);
        assert_eq!(panel.composer.draft.text, "count the limpets");
        assert!(res.output.has_focus, "the draft field has the focus again");
    }
}

#[test]
fn composer_returns_in_the_frame_in_which_the_card_closes() {
    for card in [
        Card::Permission(tall_prompt()),
        Card::Question(tall_question()),
        Card::Question(shortened_question()),
    ] {
        let mut panel = CardPanel::new(card, 440.0, 14.0);
        panel
            .composer
            .draft
            .set_text("count the limpets".to_owned())
            .expect("draft");
        let res = panel.settle(SMALLEST_BODY);
        panel.assert_card_alone(&res);

        // The first frame without the card shows the composer, and a key of
        // that frame goes to the draft.
        panel.card = Card::Closed;
        let res = panel.frame_with(SMALLEST_BODY, vec![key(Key::Enter)]);
        panel.assert_composer_inside(&res);
        assert!(
            matches!(res.output.actions.as_slice(), [ComposerAction::Submit { text, .. }] if text == "count the limpets"),
            "Enter sends the draft in the frame in which the card closes: {:?}",
            res.output.actions
        );
    }
}

#[test]
fn option_key_answers_a_card_that_has_the_body_alone() {
    let mut panel = CardPanel::new(Card::Permission(tall_prompt()), 440.0, 14.0);
    let res = panel.settle(SMALLEST_BODY);
    panel.assert_card_alone(&res);
    let res = panel.frame_with(SMALLEST_BODY, vec![key(Key::Num1), Event::Text("1".to_owned())]);
    assert_eq!(
        res.output.actions,
        vec![ComposerAction::AnswerPermission { option: 0 }],
        "the option key acts while the composer is not shown"
    );
    assert_eq!(panel.composer.draft.text, "", "the key is not text of the draft");
}

#[test]
fn hidden_draft_is_not_sent_and_does_not_change() {
    let mut panel = CardPanel::new(Card::Question(tall_question()), 440.0, 14.0);
    panel
        .composer
        .draft
        .set_text("count the limpets".to_owned())
        .expect("draft");
    let res = panel.settle(SMALLEST_BODY);
    panel.assert_card_alone(&res);
    let typed = vec![
        Event::Text("x".to_owned()),
        key(Key::Enter),
        key(Key::ArrowUp),
        key(Key::Backspace),
    ];
    let res = panel.frame_with(SMALLEST_BODY, typed);
    assert_eq!(
        res.output.actions,
        Vec::new(),
        "no key sends the draft: {:?}",
        res.output.actions
    );
    assert!(!res.output.user_edited_text);
    assert_eq!(panel.composer.draft.text, "count the limpets");
    let res = panel.settle(SMALLEST_BODY);
    assert_eq!(res.output.actions, Vec::new());
    assert_eq!(panel.composer.draft.text, "count the limpets");
}

#[test]
fn card_body_gives_up_height_before_the_choices_and_both_scroll_inside() {
    each_panel(
        SHORT_BODY,
        || Card::Permission(tall_prompt()),
        |panel, _| {
            let what = panel.what();
            let measure = panel.composer.card_measure().expect("card measure");
            assert!(
                measure.body.shown < measure.body.want,
                "{what}: the card body must scroll: {:?}",
                measure.body
            );
            assert!(
                measure.choices.shown >= measure.choice_least.min(measure.choices.want) - 0.5,
                "{what}: one whole choice must stay visible: {:?}, one choice {}",
                measure.choices,
                measure.choice_least
            );
            if measure.choices.shown < measure.choices.want - 0.5 {
                assert!(
                    measure.body.shown <= measure.body_least() + 0.5,
                    "{what}: the choices scroll only after the body is one line: {:?}",
                    measure.body
                );
            }
        },
    );
}

#[test]
fn selected_choice_is_in_view_when_the_choices_scroll() {
    for body_height in [SMALLEST_BODY, SHORT_BODY] {
        each_panel(
            body_height,
            || {
                let mut prompt = tall_prompt();
                for option in &mut prompt.options {
                    option.is_default = false;
                }
                prompt.options[2].is_default = true;
                prompt.default_option = Some(2);
                Card::Permission(prompt)
            },
            |panel, _| {
                let what = panel.what();
                let measure = panel.composer.card_measure().expect("card measure");
                let viewport = measure.choices.viewport.expect("choices viewport");
                let selected = measure.choice_rects[2].outer;
                assert_eq!(measure.selected, Some(2), "{what}");
                assert!(
                    viewport.expand(0.5).contains_rect(selected) || selected.height() > viewport.height(),
                    "{what}: the selected choice {selected:?} must be in the choices viewport {viewport:?}"
                );
                assert!(
                    viewport.intersects(selected),
                    "{what}: the selected choice {selected:?} must show in {viewport:?}"
                );
            },
        );
    }
}

#[test]
fn selected_choice_stays_in_view_when_the_card_width_changes() {
    let mut prompt = tall_prompt();
    for option in &mut prompt.options {
        option.is_default = false;
    }
    prompt.options[2].is_default = true;
    prompt.default_option = Some(2);
    let mut panel = CardPanel::new(Card::Permission(prompt), 520.0, 14.0);
    panel.settle(SMALLEST_BODY);
    for width in [380.0, 520.0, 440.0] {
        panel.width = width;
        panel.settle(SMALLEST_BODY);
        let measure = panel.composer.card_measure().expect("card measure");
        let viewport = measure.choices.viewport.expect("choices viewport");
        let selected = measure.choice_rects[2].outer;
        assert!(
            viewport.expand(0.5).contains_rect(selected)
                || (selected.height() > viewport.height() && (selected.min.y - viewport.min.y).abs() <= 1.0),
            "{width} pt wide: the selected choice {selected:?} must start in the choices viewport {viewport:?}"
        );
    }
}

#[test]
fn card_shows_its_full_content_in_a_tall_body() {
    for card in [
        Card::Permission(tall_prompt()),
        Card::Question(tall_question()),
        Card::Question(shortened_question()),
    ] {
        let mut panel = CardPanel::new(card, 520.0, 14.0);
        let res = panel.settle(TALL_BODY);
        panel.assert_composer_inside(&res);
        let measure = panel.composer.card_measure().expect("card measure");
        assert!(
            (measure.body.shown - measure.body.want).abs() <= 0.5,
            "the card body must not scroll: {:?}",
            measure.body
        );
        assert!(
            (measure.choices.shown - measure.choices.want).abs() <= 0.5,
            "the choices must not scroll: {:?}",
            measure.choices
        );
    }
}

#[test]
fn card_height_is_stable_after_it_settles() {
    for body_height in [SMALLEST_BODY, SHORT_BODY] {
        each_panel(
            body_height,
            || Card::Permission(tall_prompt()),
            |panel, res| {
                let what = panel.what();
                let again = panel.frame_with(body_height, Vec::new());
                assert_eq!(
                    again.planned.card_owns_body, res.planned.card_owns_body,
                    "{what}: the form of the surface must not change between frames"
                );
                assert!(
                    (again.reserved_h - again.actual_reserved).abs() <= 0.5,
                    "{what}: reserved {} and painted {} must agree",
                    again.reserved_h,
                    again.actual_reserved
                );
            },
        );
    }
}

/// Large text in a panel of 320 points. A card that grows as much as the text would cut its
/// choices and take the lines of the message field.
#[test]
fn narrow_panel_with_large_text_keeps_the_choices_and_the_message_field() {
    let mut panel = CardPanel::new(Card::Question(long_question()), 275.0, 22.5);
    let res = panel.settle(560.0);
    panel.assert_composer_inside(&res);
    let field = res.output.field_rect.expect("the message field must show");
    assert!(field.height() > 60.0, "the message field has one line: {field:?}");
    let choices = panel.composer.card_measure().expect("card measure").choices;
    assert!(choices.shown >= choices.want - 0.5, "the choices are cut: {choices:?}");
}
