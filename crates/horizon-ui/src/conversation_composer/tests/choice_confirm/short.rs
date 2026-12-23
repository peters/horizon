//! A 320 × 220 panel leaves a narrow column for an open card. Measure the
//! choice after the note has wrapped, not just before the first key press.

use super::super::sample_mq_tab2_and_review;
use super::{Card, CardPanel, Key, choice_and_list, digit, key, press, tall_prompt};
use horizon_conversation::{ComposerAction, Question};

const BODY: f32 = 128.0;
// The split-panel fixture has 8 points of window margin on each side.
const AUTO: f32 = 258.0 + 16.0;
const LARGE: f32 = 214.0 + 16.0;

fn sample_question() -> Question {
    let (mut question, _) = sample_mq_tab2_and_review();
    question.options[0].label = "Local files (Recommended)".to_owned();
    question.options[0].description = Some("Embedded database with fast indexed reads and atomic writes.".to_owned());
    question
}

fn question() -> Card {
    Card::Question(sample_question())
}

fn short_panel(card: Card, width: f32, draft: bool) -> CardPanel {
    let mut panel = CardPanel::new(card, width, 15.0);
    if draft {
        panel.composer.draft.set_text("Map".to_owned()).expect("draft");
    }
    panel.settle(BODY);
    panel
}

fn assert_first_line_fits(panel: &CardPanel) {
    let measure = panel.composer.card_measure().expect("measured choice");
    let (choice, list) = choice_and_list(panel, 0);
    assert!(
        measure.label_shows(0),
        "choice {choice:?}, label {:?}, visible list {list:?}",
        measure.choice_rects[0].first_line
    );
}

#[test]
fn short_tabbed_question_keeps_a_readable_choice_with_a_draft_and_after_a_mark() {
    for width in [AUTO, LARGE] {
        let with_draft = short_panel(question(), width, true);
        assert_first_line_fits(&with_draft);
        let mut panel = short_panel(question(), width, false);
        assert_eq!(press(&mut panel, BODY, digit(1)), Vec::new());
        assert_first_line_fits(&panel);
        assert_eq!(
            press(&mut panel, BODY, digit(1)),
            vec![ComposerAction::AnswerQuestion { option: 0 }]
        );
    }
}

#[test]
fn short_permission_keeps_a_readable_label_beside_a_hidden_draft() {
    for width in [AUTO, LARGE] {
        let mut panel = short_panel(Card::Permission(tall_prompt()), width, true);
        assert_first_line_fits(&panel);
        assert_eq!(press(&mut panel, BODY, digit(1)), Vec::new());
        assert_eq!(press(&mut panel, BODY, vec![key(Key::Enter)]), Vec::new());
        assert_eq!(panel.composer.draft.text, "Map");
    }
}

#[test]
fn obscured_choice_never_answers_on_click_digit_enter_or_space() {
    use super::super::super::choice_confirm::{OptionKeyPlan, keep_readable_answers, plan_option_key};
    use horizon_conversation::ForwardedKey;
    for card in [question(), Card::Permission(tall_prompt())] {
        let panel = short_panel(card, LARGE, false);
        let mut visible = panel.composer.card_measure().expect("painted card").clone();
        let choice = visible.choice_rects[0];
        visible.selected = Some(0);
        visible.choices.viewport = Some(choice.outer);
        let mut edge = visible.clone();
        let mut clip = choice.outer;
        clip.max.y = choice.first_line.bottom() - 2.0;
        edge.choices.viewport = Some(clip);
        assert!(visible.label_shows(0));
        assert!(!edge.label_shows(0));
        assert!(matches!(
            plan_option_key(Some(choice), edge.choices.viewport, true),
            OptionKeyPlan::Mark { .. }
        ));

        let answers = [
            ComposerAction::AnswerQuestion { option: 0 },
            ComposerAction::AnswerPermission { option: 0 },
            ComposerAction::ForwardKey(ForwardedKey::Enter),
            ComposerAction::ForwardKey(ForwardedKey::Space),
        ];
        for (before, after) in [(&visible, &edge), (&edge, &visible), (&edge, &edge)] {
            let mut actions = answers.to_vec();
            actions.push(ComposerAction::ForwardKey(ForwardedKey::Esc));
            keep_readable_answers(&mut actions, Some(before), after);
            assert_eq!(actions, vec![ComposerAction::ForwardKey(ForwardedKey::Esc)]);
        }
        let mut stale_clicks = answers[..2].to_vec();
        keep_readable_answers(&mut stale_clicks, None, &visible);
        assert_eq!(stale_clicks, Vec::new());
        let mut actions = answers.to_vec();
        keep_readable_answers(&mut actions, Some(&visible), &visible);
        assert_eq!(actions, answers);
    }
}

#[test]
fn enter_submits_a_multi_select_without_a_ticked_option_and_space_waits_for_a_choice() {
    use super::super::super::choice_confirm::keep_readable_answers;
    use horizon_conversation::ForwardedKey;
    for multi_select in [true, false] {
        let mut open = sample_question();
        open.multi_select = multi_select;
        for option in &mut open.options {
            option.selected = false;
        }
        let panel = short_panel(Card::Question(open), LARGE, false);
        let measure = panel.composer.card_measure().expect("painted card").clone();
        let mut actions = vec![
            ComposerAction::ForwardKey(ForwardedKey::Enter),
            ComposerAction::ForwardKey(ForwardedKey::Space),
        ];
        keep_readable_answers(&mut actions, Some(&measure), &measure);
        let expected = if multi_select { &actions_enter()[..] } else { &[] };
        assert_eq!(actions, expected, "multi-select {multi_select}");
    }
}

fn actions_enter() -> [ComposerAction; 1] {
    [ComposerAction::ForwardKey(horizon_conversation::ForwardedKey::Enter)]
}

#[test]
fn same_question_after_a_quiet_close_needs_its_own_confirmation() {
    let mut panel = short_panel(question(), LARGE, false);
    let id = horizon_conversation::BlockId(17);
    panel.composer.set_question_block(Some(id), 1);
    panel.settle(BODY);
    assert_eq!(press(&mut panel, BODY, digit(1)), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), Some(0));

    panel.card = Card::Closed;
    panel.composer.set_question_block(None, 1);
    assert_eq!(press(&mut panel, BODY, Vec::new()), Vec::new());
    assert_eq!(panel.composer.marked_choice_index(), None);

    panel.card = question();
    panel.composer.set_question_block(Some(id), 2);
    panel.settle(BODY);
    assert_eq!(press(&mut panel, BODY, digit(1)), Vec::new());
    assert_first_line_fits(&panel);
    assert_eq!(
        press(&mut panel, BODY, vec![key(Key::Enter)]),
        vec![ComposerAction::AnswerQuestion { option: 0 }]
    );
}

#[test]
fn clicking_only_the_edge_does_nothing_then_a_readable_choice_answers_once() {
    use egui::{Event, Modifiers, PointerButton, Pos2};

    fn click(panel: &mut CardPanel, height: f32, pos: Pos2) -> Vec<ComposerAction> {
        let button = |pressed| Event::PointerButton {
            pos,
            pressed,
            button: PointerButton::Primary,
            modifiers: Modifiers::NONE,
        };
        let mut actions = panel
            .frame_with(height, vec![Event::PointerMoved(pos), button(true)])
            .output
            .actions;
        actions.extend(press(panel, height, vec![button(false)]));
        actions
    }

    for (card, expected) in [
        (question(), ComposerAction::AnswerQuestion { option: 0 }),
        (
            Card::Permission(tall_prompt()),
            ComposerAction::AnswerPermission { option: 0 },
        ),
    ] {
        let mut panel = short_panel(card, LARGE, true);
        // A shorter panel can reduce its frame spacing a second time.
        // Measure the edge again after it has given up that space.
        let mut height = BODY;
        for _ in 0..3 {
            let measure = panel.composer.card_measure().expect("painted card");
            let list = measure.choices.viewport.expect("visible choices");
            height += 5.0 - measure.body.shown - list.height();
            panel.settle(height);
        }
        let (choice, list) = choice_and_list(&panel, 0);
        let edge = choice.intersect(list);
        assert!(edge.is_positive() && edge.height() < 8.0, "edge {edge:?}");
        assert_eq!(click(&mut panel, height, edge.center()), Vec::new());
        assert_eq!(panel.composer.draft.text, "Map");

        panel.settle(BODY);
        assert_first_line_fits(&panel);
        let point = panel.composer.card_measure().expect("restored card").choice_rects[0]
            .first_line
            .center();
        assert_eq!(click(&mut panel, BODY, point), vec![expected]);
        assert_eq!(panel.composer.draft.text, "Map");
    }
}

// At 50% canvas zoom the two header rows grow from 76 to 114 points.
const WITH_BOOST: f32 = BODY - 38.0;

fn passive_tabs() -> Card {
    let mut question = sample_question();
    question.active_tab = None;
    Card::Question(question)
}

#[test]
fn boosted_head_keeps_the_first_choice_after_a_key_or_over_a_draft() {
    for width in [AUTO, LARGE] {
        let mut panel = short_panel(passive_tabs(), width, false);
        panel.settle(WITH_BOOST);
        assert_first_line_fits(&panel);
        assert_eq!(press(&mut panel, WITH_BOOST, digit(1)), Vec::new());
        assert_first_line_fits(&panel);
        assert_eq!(
            press(&mut panel, WITH_BOOST, digit(1)),
            vec![ComposerAction::AnswerQuestion { option: 0 }]
        );
        for card in [passive_tabs(), Card::Permission(tall_prompt())] {
            let mut panel = short_panel(card, width, true);
            for height in [WITH_BOOST, BODY, WITH_BOOST] {
                panel.settle(height);
                assert_first_line_fits(&panel);
                assert_eq!(press(&mut panel, height, digit(1)), Vec::new());
                assert_eq!(press(&mut panel, height, vec![key(Key::Enter)]), Vec::new());
                assert_eq!(panel.composer.draft.text, "Map");
            }
        }
    }
}

#[test]
fn short_permission_can_show_and_confirm_a_long_refusal_at_half_zoom() {
    for width in [AUTO, LARGE] {
        let mut panel = short_panel(Card::Permission(tall_prompt()), width, false);
        panel.settle(WITH_BOOST);
        assert_first_line_fits(&panel);
        assert_eq!(press(&mut panel, WITH_BOOST, digit(3)), Vec::new());
        assert!(panel.composer.card_measure().expect("marked prompt").label_shows(2));
        assert_eq!(
            press(&mut panel, WITH_BOOST, digit(3)),
            vec![ComposerAction::AnswerPermission { option: 2 }]
        );
    }
}

#[test]
fn choice_area_stays_still_at_each_spacing_boundary() {
    for width in [AUTO, LARGE] {
        let mut wrapped = sample_question();
        wrapped.active_tab = None;
        wrapped.tabs[1].title = "Weather during the next survey at the far end of the bay".to_owned();
        for card in [passive_tabs(), Card::Question(wrapped), Card::Permission(tall_prompt())] {
            let mut panel = short_panel(card, width, true);
            for points in 90_u8..=128 {
                let height = f32::from(points);
                panel.settle(height);
                assert_first_line_fits(&panel);
                let before = choice_and_list(&panel, 0);
                let again = panel.frame_with(height, Vec::new());
                assert_eq!(again.output.actions, Vec::new());
                assert_eq!(before, choice_and_list(&panel, 0), "width {width}, height {height}");
            }
        }
    }
}

#[test]
fn short_permission_can_show_and_confirm_a_single_line_refusal_at_half_zoom() {
    use super::super::prompt_card::sample_command_prompt;
    for width in [AUTO, LARGE] {
        let mut panel = short_panel(Card::Permission(sample_command_prompt()), width, false);
        panel.settle(WITH_BOOST);
        assert_eq!(press(&mut panel, WITH_BOOST, digit(3)), Vec::new());
        let m = panel.composer.card_measure().expect("marked prompt");
        assert!(m.label_shows(2));
        assert_eq!(panel.composer.marked_choice_index(), Some(2));
        assert_eq!(
            press(&mut panel, WITH_BOOST, vec![key(Key::Enter)]),
            vec![ComposerAction::AnswerPermission { option: 2 }]
        );
    }
}
