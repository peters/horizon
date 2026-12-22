//! An option key for a choice that is not in full view: the first press
//! sends nothing and marks the choice, the second press or `Enter` answers.

use egui::{Event, Key, Modifiers, PointerButton, Rect, pos2, vec2};
use horizon_conversation::ComposerAction;

use super::super::card_space::ChoiceRect;
use super::super::choice_confirm::{OptionKeyPlan, plan_option_key};
use super::card_space::{Card, CardPanel, SHORT_BODY, SMALLEST_BODY, key, tall_prompt, tall_question};

mod short;

fn digit(number: u8) -> Vec<Event> {
    let key_code = match number {
        1 => Key::Num1,
        2 => Key::Num2,
        3 => Key::Num3,
        4 => Key::Num4,
        5 => Key::Num5,
        _ => Key::Num6,
    };
    vec![key(key_code), Event::Text(number.to_string()), release(key_code)]
}

fn release(code: Key) -> Event {
    let mut event = key(code);
    if let Event::Key { pressed, .. } = &mut event {
        *pressed = false;
    }
    event
}

fn question_panel(body_height: f32) -> CardPanel {
    let mut panel = CardPanel::new(Card::Question(tall_question()), 440.0, 14.0);
    panel.settle(body_height);
    panel
}

fn choice_and_list(panel: &CardPanel, index: usize) -> (Rect, Rect) {
    let measure = panel.composer.card_measure().expect("card measure");
    (
        measure.choice_rects[index].outer,
        measure.choices.viewport.expect("choices viewport"),
    )
}

/// The hint for the choice `number`: a choice that is higher than the list
/// has the longer hint.
fn hint_for(panel: &CardPanel, number: usize) -> String {
    let (choice, list) = choice_and_list(panel, number - 1);
    if choice.height() > list.height() + 0.5 {
        format!("Press {number} again to confirm. Scroll to read the whole choice.")
    } else {
        format!("Press {number} again to confirm")
    }
}

/// True when the choice shows: all of it, or its start at the top of the list
/// when it is higher than the list.
fn shows_after_the_mark(panel: &CardPanel, index: usize) -> bool {
    let (choice, list) = choice_and_list(panel, index);
    if choice.height() > list.height() + 0.5 {
        let gap = choice.min.y - list.min.y;
        (-0.5..=0.5).contains(&gap)
    } else {
        list.expand(0.5).contains_rect(choice)
    }
}

fn in_full_view(panel: &CardPanel, index: usize) -> bool {
    let (choice, list) = choice_and_list(panel, index);
    list.expand(0.5).contains_rect(choice)
}

/// Push the key of the choice `number` and let the surface settle. Returns
/// the actions of all these frames.
fn press(panel: &mut CardPanel, body_height: f32, events: Vec<Event>) -> Vec<ComposerAction> {
    let mut actions = panel.frame_with(body_height, events).output.actions;
    for _ in 0..10 {
        actions.extend(panel.frame_with(body_height, Vec::new()).output.actions);
    }
    actions
}

#[test]
fn option_key_rule_table() {
    let list = Rect::from_min_size(pos2(10.0, 100.0), vec2(300.0, 60.0));
    let at = |top: f32, height: f32| Some(Rect::from_min_size(pos2(10.0, top), vec2(300.0, height)));
    let mark = OptionKeyPlan::Mark { taller: false };
    let cases = [
        (
            "whole choice in the list",
            at(100.0, 40.0),
            Some(list),
            false,
            OptionKeyPlan::Answer,
        ),
        (
            "choice fills the list exactly",
            at(100.0, 60.0),
            Some(list),
            false,
            OptionKeyPlan::Answer,
        ),
        ("last line below the list", at(130.0, 40.0), Some(list), false, mark),
        ("first line above the list", at(90.0, 40.0), Some(list), false, mark),
        ("choice below the list", at(200.0, 40.0), Some(list), false, mark),
        ("choice above the list", at(20.0, 40.0), Some(list), false, mark),
        (
            "choice higher than the list",
            at(100.0, 90.0),
            Some(list),
            false,
            OptionKeyPlan::Mark { taller: true },
        ),
        ("marked choice out of view", at(200.0, 40.0), Some(list), true, mark),
        (
            "marked choice higher than the list",
            at(100.0, 90.0),
            Some(list),
            true,
            OptionKeyPlan::Answer,
        ),
        ("card without a measure", None, None, false, mark),
        ("card without a list", at(100.0, 40.0), None, false, mark),
    ];
    for (name, choice, list, marked, expected) in cases {
        let measured = choice.map(|outer| ChoiceRect {
            outer,
            first_line: Rect::from_min_size(outer.min + vec2(8.0, 8.0), vec2(120.0, 15.0)),
        });
        assert_eq!(plan_option_key(measured, list, marked), expected, "{name}");
    }
}

#[test]
fn first_key_for_a_choice_out_of_view_sends_nothing_and_marks_it() {
    for body_height in [SMALLEST_BODY, SHORT_BODY] {
        let mut panel = question_panel(body_height);
        assert!(
            !in_full_view(&panel, 5),
            "body {body_height}: choice 6 starts out of view"
        );

        let actions = press(&mut panel, body_height, digit(6));
        assert_eq!(actions, Vec::new(), "body {body_height}: the first press sends nothing");
        assert_eq!(panel.composer.marked_choice_index(), Some(5), "body {body_height}");
        assert_eq!(
            panel.composer.marked_choice_hint_text(),
            Some(hint_for(&panel, 6)),
            "body {body_height}"
        );
        assert!(
            shows_after_the_mark(&panel, 5),
            "body {body_height}: choice 6 shows: {:?}",
            choice_and_list(&panel, 5)
        );
        assert!(
            panel.composer.card_measure().expect("measure").note > 0.0,
            "the hint shows"
        );
        assert_eq!(panel.composer.draft.text, "", "the key is not text of the draft");

        let actions = press(&mut panel, body_height, digit(6));
        assert_eq!(
            actions,
            vec![ComposerAction::AnswerQuestion { option: 5 }],
            "body {body_height}: the second press answers"
        );
        assert_eq!(panel.composer.marked_choice_index(), None);
    }
}

#[test]
fn choice_that_the_list_holds_has_the_short_hint() {
    let mut panel = question_panel(SHORT_BODY);
    let (choice, list) = choice_and_list(&panel, 5);
    assert!(choice.height() <= list.height(), "choice {choice:?}, list {list:?}");
    assert_eq!(press(&mut panel, SHORT_BODY, digit(6)), Vec::new());
    assert_eq!(
        panel.composer.marked_choice_hint_text().as_deref(),
        Some("Press 6 again to confirm")
    );
    assert!(in_full_view(&panel, 5), "choice 6 is in full view");
}

#[test]
fn first_key_for_a_permission_choice_out_of_view_sends_nothing() {
    for (width, body_size) in [(380.0, 14.0), (380.0, 28.0), (520.0, 28.0)] {
        let mut panel = CardPanel::new(Card::Permission(tall_prompt()), width, body_size);
        panel.settle(SMALLEST_BODY);
        let what = panel.what();
        assert!(!in_full_view(&panel, 2), "{what}: choice 3 starts out of view");

        let actions = press(&mut panel, SMALLEST_BODY, digit(3));
        assert_eq!(actions, Vec::new(), "{what}: the first press sends nothing");
        assert_eq!(panel.composer.marked_choice_index(), Some(2), "{what}");
        let (choice, list) = choice_and_list(&panel, 2);
        assert!(list.intersects(choice), "{what}: choice 3 {choice:?} shows in {list:?}");

        let actions = press(&mut panel, SMALLEST_BODY, digit(3));
        assert_eq!(actions, vec![ComposerAction::AnswerPermission { option: 2 }], "{what}");
    }
}

#[test]
fn key_for_a_choice_in_full_view_answers_at_once() {
    let mut panel = question_panel(SHORT_BODY);
    assert!(in_full_view(&panel, 0));
    let actions = press(&mut panel, SHORT_BODY, digit(1));
    assert_eq!(actions, vec![ComposerAction::AnswerQuestion { option: 0 }]);
    assert_eq!(panel.composer.marked_choice_index(), None);
}

#[test]
fn enter_answers_with_the_marked_choice() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    let actions = press(&mut panel, SMALLEST_BODY, vec![key(Key::Enter)]);
    assert_eq!(actions, vec![ComposerAction::AnswerQuestion { option: 5 }]);
    assert_eq!(panel.composer.marked_choice_index(), None);
}

#[test]
fn single_reply_taking_focus_clears_the_mark() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), Some(5));
    panel.composer.yield_to_prompt(&panel.ctx);
    assert_eq!(panel.composer.marked_choice_index(), None);
    assert!(!panel.composer.has_focus(&panel.ctx));
    assert!(panel.composer.last_drop_rect().is_none());
}

#[test]
fn escape_only_clears_the_mark() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    let actions = press(&mut panel, SMALLEST_BODY, vec![key(Key::Escape)]);
    assert_eq!(actions, Vec::new(), "Escape does not go to the agent on this press");
    assert_eq!(panel.composer.marked_choice_index(), None);
    assert_eq!(panel.composer.marked_choice_hint_text(), None);

    let actions = press(&mut panel, SMALLEST_BODY, vec![key(Key::Escape)]);
    assert_eq!(actions.len(), 1, "the next Escape acts as before: {actions:?}");
}

#[test]
fn a_different_key_clears_the_mark_and_starts_over() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());

    // An arrow key goes to the agent as before and clears the mark.
    let actions = press(&mut panel, SMALLEST_BODY, vec![key(Key::ArrowDown)]);
    assert_eq!(actions.len(), 1, "{actions:?}");
    assert!(matches!(actions[0], ComposerAction::ForwardKey(_)), "{actions:?}");
    assert_eq!(panel.composer.marked_choice_index(), None);

    // The key of a different choice that is not in view moves the mark.
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    assert!(!in_full_view(&panel, 0), "choice 1 is out of view now");
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(1)), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), Some(0));
    assert_eq!(panel.composer.marked_choice_hint_text(), Some(hint_for(&panel, 1)));
    // The first key does not answer after the mark moved.
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), Some(5));
}

#[test]
fn a_click_clears_the_mark() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    let outside = pos2(2.0, 2.0);
    let click = vec![
        Event::PointerMoved(outside),
        Event::PointerButton {
            pos: outside,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
    ];
    let res = panel.frame_with(SMALLEST_BODY, click);
    assert_eq!(res.output.actions, Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), None);
}

#[test]
fn a_scroll_that_moves_the_marked_choice_out_of_view_clears_the_mark() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    let (_, list) = choice_and_list(&panel, 5);
    let wheel = vec![
        Event::PointerMoved(list.center()),
        Event::MouseWheel {
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Move,
            unit: egui::MouseWheelUnit::Point,
            delta: vec2(0.0, 400.0),
            modifiers: Modifiers::NONE,
        },
    ];
    let actions = press(&mut panel, SMALLEST_BODY, wheel);
    assert_eq!(actions, Vec::new());
    assert!(!in_full_view(&panel, 5), "the list scrolled away from choice 6");
    assert_eq!(panel.composer.marked_choice_index(), None);
}

#[test]
fn different_card_content_clears_the_mark() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    let mut next = tall_question();
    next.title = "Which transect comes first?".to_owned();
    panel.card = Card::Question(next);
    let actions = press(&mut panel, SMALLEST_BODY, Vec::new());
    assert_eq!(actions, Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), None);
    // The new card needs its own first press.
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), Some(5));
}

#[test]
fn loss_of_keyboard_focus_clears_the_mark() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    panel.composer.release_focus(&panel.ctx);
    let actions = press(&mut panel, SMALLEST_BODY, Vec::new());
    assert_eq!(actions, Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), None);
}

#[test]
fn choice_higher_than_the_list_shows_its_start_and_a_longer_hint() {
    // At 200 percent in the smallest body, the long third choice of the
    // question is higher than the list.
    let mut panel = CardPanel::new(Card::Question(tall_question()), 380.0, 28.0);
    panel.settle(SMALLEST_BODY);
    let (choice, list) = choice_and_list(&panel, 2);
    assert!(choice.height() > list.height(), "choice {choice:?}, list {list:?}");

    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(3)), Vec::new());
    assert_eq!(
        panel.composer.marked_choice_hint_text().as_deref(),
        Some("Press 3 again to confirm. Scroll to read the whole choice.")
    );
    let (choice, list) = choice_and_list(&panel, 2);
    assert!(
        shows_after_the_mark(&panel, 2),
        "the start of the choice {choice:?} is at the top of the list {list:?}"
    );
    let actions = press(&mut panel, SMALLEST_BODY, digit(3));
    assert_eq!(actions, vec![ComposerAction::AnswerQuestion { option: 2 }]);
}

#[test]
fn a_marked_choice_shows_before_its_second_press() {
    // The hint line can make the list smaller than the marked choice, also
    // for the last choice of the list. The mark stays only when the choice
    // shows: all of it, or its start when it is higher than the list.
    let question: fn() -> Card = || Card::Question(tall_question());
    let permission: fn() -> Card = || Card::Permission(tall_prompt());
    let cards = [
        (question, tall_question().options.len()),
        (permission, tall_prompt().options.len()),
    ];
    for (card, choices) in cards {
        for width in [380.0, 520.0] {
            for body_size in [14.0, 28.0] {
                for number in 1..=choices {
                    let mut panel = CardPanel::new(card(), width, body_size);
                    panel.settle(SMALLEST_BODY);
                    let what = format!("choice {number}, {}", panel.what());
                    let actions = press(
                        &mut panel,
                        SMALLEST_BODY,
                        digit(u8::try_from(number).expect("choice number")),
                    );
                    if !actions.is_empty() {
                        continue;
                    }
                    assert_eq!(panel.composer.marked_choice_index(), Some(number - 1), "{what}");
                    let (choice, list) = choice_and_list(&panel, number - 1);
                    assert!(
                        shows_after_the_mark(&panel, number - 1),
                        "{what}: choice {choice:?}, list {list:?}"
                    );
                    assert_eq!(
                        panel.composer.marked_choice_hint_text(),
                        Some(hint_for(&panel, number)),
                        "{what}"
                    );
                    assert_eq!(
                        press(
                            &mut panel,
                            SMALLEST_BODY,
                            digit(u8::try_from(number).expect("choice number"))
                        )
                        .len(),
                        1,
                        "{what}"
                    );
                }
            }
        }
    }
}

#[test]
fn held_digit_never_confirms_its_own_mark() {
    for card in [Card::Question(tall_question()), Card::Permission(tall_prompt())] {
        let number = if matches!(card, Card::Question(_)) { 6 } else { 3 };
        let code = if number == 6 { Key::Num6 } else { Key::Num3 };
        let mut panel = CardPanel::new(card, 380.0, 14.0);
        panel.settle(SMALLEST_BODY);
        for _ in 0..3 {
            let down = vec![key(code), Event::Text(number.to_string())];
            assert_eq!(press(&mut panel, SMALLEST_BODY, down), Vec::new());
            assert_eq!(panel.composer.marked_choice_index(), Some(usize::from(number - 1)));
            assert!(panel.composer.draft.text.is_empty());
        }
        let mut again = digit(number);
        again.insert(0, release(code));
        assert_eq!(press(&mut panel, SMALLEST_BODY, again).len(), 1);
    }
}

#[test]
fn a_second_press_before_the_first_paint_cannot_confirm_a_hidden_choice() {
    for next in [digit(6), vec![key(Key::Enter)]] {
        let mut panel = question_panel(SMALLEST_BODY);
        let mut batch = digit(6);
        batch.extend(next);
        assert_eq!(press(&mut panel, SMALLEST_BODY, batch), Vec::new());
        assert_eq!(panel.composer.marked_choice_index(), Some(5));
        assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)).len(), 1);
    }
}

#[test]
fn a_changed_description_invalidates_the_mark_even_before_the_new_card_is_painted() {
    let mut panel = question_panel(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    let mut replacement = tall_question();
    replacement.options[5].description = Some("Different tide window".to_owned());
    panel.card = Card::Question(replacement);
    assert_eq!(press(&mut panel, SMALLEST_BODY, vec![key(Key::Enter)]), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), None);
}

#[test]
fn a_changed_action_invalidates_a_permission_mark_with_the_same_labels() {
    let mut panel = CardPanel::new(Card::Permission(tall_prompt()), 380.0, 14.0);
    panel.settle(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(3)), Vec::new());
    let mut replacement = tall_prompt();
    replacement.environment = Some("Other project".to_owned());
    panel.card = Card::Permission(replacement);
    assert_eq!(press(&mut panel, SMALLEST_BODY, vec![key(Key::Enter)]), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), None);
}

#[test]
fn missing_geometry_does_not_authorize_an_answer() {
    let mut panel = question_panel(SMALLEST_BODY);
    panel.composer.card_measure = None;
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
}

#[test]
fn auto_repeat_of_enter_is_not_a_second_press() {
    let mut panel = question_panel(SMALLEST_BODY);
    // egui infers a repeat from consecutive presses without a release.
    // The first Enter lands before the choice can be painted.
    let mut initial = digit(6);
    initial.push(key(Key::Enter));
    assert_eq!(press(&mut panel, SMALLEST_BODY, initial), Vec::new());
    assert_eq!(press(&mut panel, SMALLEST_BODY, vec![key(Key::Enter)]), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), Some(5));
    let fresh = vec![release(Key::Enter), key(Key::Enter)];
    assert_eq!(
        press(&mut panel, SMALLEST_BODY, fresh),
        vec![ComposerAction::AnswerQuestion { option: 5 }]
    );
}

#[test]
fn a_new_block_needs_its_own_first_press_even_with_identical_text() {
    let mut panel = question_panel(SMALLEST_BODY);
    let id = horizon_conversation::BlockId(10);
    panel.composer.set_question_block(Some(id), 1);
    panel.settle(SMALLEST_BODY);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
    panel.composer.set_question_block(Some(id), 2);
    assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
}

#[test]
fn new_keys_or_bytes_for_the_same_permission_need_a_new_mark() {
    let current = tall_prompt();
    let original = super::super::card_space::card_key(Some(&current), None, None);
    let mut changed = current.clone();
    changed.options[0].key = "y".to_owned();
    assert_ne!(original, super::super::card_space::card_key(Some(&changed), None, None));
    let mut changed = current;
    changed.options[0].send_bytes = b"y".to_vec();
    assert_ne!(original, super::super::card_space::card_key(Some(&changed), None, None));
}

#[test]
fn a_pointer_press_in_the_confirmation_frame_cancels_the_mark() {
    for confirm in [vec![key(Key::Enter)], digit(6)] {
        let mut panel = question_panel(SMALLEST_BODY);
        assert_eq!(press(&mut panel, SMALLEST_BODY, digit(6)), Vec::new());
        let outside = pos2(2.0, 2.0);
        let mut events = vec![
            Event::PointerMoved(outside),
            Event::PointerButton {
                pos: outside,
                button: PointerButton::Primary,
                pressed: true,
                modifiers: Modifiers::NONE,
            },
        ];
        events.extend(confirm);
        let actions = press(&mut panel, SMALLEST_BODY, events);
        assert_eq!(actions, Vec::new());
        assert_eq!(panel.composer.marked_choice_index(), None);
        assert!(panel.composer.draft.text.is_empty());
    }
}

/// Nothing is checked at first on a multi-select card. `Enter` sends the card
/// and `Space` toggles the choice at the cursor, so neither key may wait for a
/// checked choice.
#[test]
fn multi_select_enter_sends_and_space_toggles_the_choice_at_the_cursor() {
    use horizon_conversation::{ForwardedKey, QuestionFocus};

    let mut question = tall_question();
    question.multi_select = true;
    question.allow_free_text = true;
    for option in &mut question.options {
        option.selected = false;
    }
    let enter = ComposerAction::ForwardKey(ForwardedKey::Enter);
    let space = ComposerAction::ForwardKey(ForwardedKey::Space);
    let roomy = 900.0;
    for (focus, cursor, toggles) in [
        (QuestionFocus::Choice, Some(0), true),
        (QuestionFocus::Choice, Some(1), true),
        (QuestionFocus::OwnAnswer, None, false),
        (QuestionFocus::Submit, None, false),
    ] {
        question.focus = focus;
        question.cursor = cursor;
        let mut panel = CardPanel::new(Card::Question(question.clone()), 440.0, 14.0);
        panel.settle(roomy);
        assert_eq!(
            press(&mut panel, roomy, vec![key(Key::Enter)]),
            vec![enter.clone()],
            "{focus:?} {cursor:?}"
        );
        let expected = if toggles { vec![space.clone()] } else { Vec::new() };
        assert_eq!(
            press(&mut panel, roomy, vec![key(Key::Space), Event::Text(" ".to_owned())]),
            expected,
            "{focus:?} {cursor:?}"
        );
    }
}

/// A card without a proved cursor refuses the forwarded key. The refused key
/// leaves the list of actions while the card is drawn.
#[test]
fn a_refused_key_on_a_card_without_a_cursor_does_nothing() {
    let mut question = tall_question();
    for option in &mut question.options {
        option.selected = false;
    }
    for multi_select in [false, true] {
        question.multi_select = multi_select;
        let mut panel = CardPanel::new(Card::Question(question.clone()), 440.0, 14.0);
        panel.settle(900.0);
        // Enter on a multi-select sends the ticked options and chooses none.
        let sent = if multi_select {
            vec![ComposerAction::ForwardKey(horizon_conversation::ForwardedKey::Enter)]
        } else {
            Vec::new()
        };
        assert_eq!(press(&mut panel, 900.0, vec![key(Key::Enter)]), sent);
        assert_eq!(press(&mut panel, 900.0, vec![key(Key::Space)]), Vec::new());
    }
}
