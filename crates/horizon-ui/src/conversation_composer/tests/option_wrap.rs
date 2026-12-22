//! A long option of a permission card or a question card wraps inside the
//! card. No part of an approval scope is cut, and no text goes below a key
//! badge.

use egui::{Event, Key, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use horizon_conversation::{
    AgentKind, AgentState, ComposerAction, PermissionPrompt, Question, QuestionFocus, QuestionOption, QuestionTab,
};

use super::prompt_card::sample_command_prompt;
use super::{ComposerProps, ComposerWidgetState, show};
use crate::conversation_composer::prompt_card::show_prompt_button;
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

const PERSISTENT_SCOPE: &str =
    "Yes, and don't ask again for commands that read files in /home/demo/tide-pool-survey from this project";
const LONG_REFUSAL: &str = "No, and tell the agent what to do differently for you";
const LONG_DESCRIPTION: &str =
    "Count every mussel area again next to the sea stars and write the totals for each transect to the report";
const PANEL_HEIGHT: f32 = 620.0;

struct PaintedText {
    text: String,
    rect: Rect,
    clip: Rect,
    rows: usize,
    elided: bool,
    size: f32,
}

fn collect(shape: &egui::Shape, clip: Rect, out: &mut Vec<PaintedText>) {
    match shape {
        egui::Shape::Text(text) => out.push(PaintedText {
            text: text.galley.job.text.clone(),
            rect: text.galley.rect.translate(text.pos.to_vec2()),
            clip,
            rows: text.galley.rows.len(),
            elided: text.galley.elided,
            size: text.galley.job.sections.first().map_or(0.0, |s| s.format.font_id.size),
        }),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|child| collect(child, clip, out)),
        _ => {}
    }
}

fn run(
    ctx: &egui::Context,
    width: f32,
    events: Vec<Event>,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (Vec<ComposerAction>, Vec<egui::epaint::ClippedShape>) {
    let mut actions = Vec::new();
    let full = ctx
        .run_ui(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, PANEL_HEIGHT))),
                events,
                ..Default::default()
            },
            |ui| {
                egui::CentralPanel::default().show(ui, |ui| {
                    actions = show(ui, state, props).actions;
                });
            },
        )
        .discard_textures();
    (actions, full.shapes)
}

fn frame(
    ctx: &egui::Context,
    width: f32,
    events: Vec<Event>,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (Vec<ComposerAction>, Vec<PaintedText>) {
    let (actions, shapes) = run(ctx, width, events, state, props);
    let mut texts = Vec::new();
    for clipped in &shapes {
        collect(&clipped.shape, clipped.clip_rect, &mut texts);
    }
    (actions, texts)
}

fn settled(
    width: f32,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (egui::Context, Vec<PaintedText>) {
    let ctx = egui::Context::default();
    let _ = frame(&ctx, width, Vec::new(), state, props);
    let (_, texts) = frame(&ctx, width, Vec::new(), state, props);
    (ctx, texts)
}

fn only<'a>(texts: &'a [PaintedText], needle: &str) -> &'a PaintedText {
    let mut found = texts.iter().filter(|text| text.text == needle);
    let first = found.next().unwrap_or_else(|| panic!("{needle:?} is not painted"));
    assert!(found.next().is_none(), "{needle:?} is painted more than once");
    first
}

fn assert_whole_and_inside(text: &PaintedText, width: f32) {
    let panel = Rect::from_min_size(Pos2::ZERO, vec2(width, PANEL_HEIGHT));
    assert!(!text.elided, "{:?} is elided", text.text);
    assert!(
        panel.expand(0.5).contains_rect(text.rect),
        "{:?} at {:?} leaves the {width} pt panel",
        text.text,
        text.rect
    );
    assert!(
        text.clip.expand(0.5).contains_rect(text.rect),
        "{:?} at {:?} is cut by the clip {:?}",
        text.text,
        text.rect,
        text.clip
    );
}

pub(super) fn long_scope_prompt() -> PermissionPrompt {
    let mut prompt = sample_command_prompt();
    prompt.options[1].label = PERSISTENT_SCOPE.to_owned();
    prompt.options[2].label = LONG_REFUSAL.to_owned();
    prompt
}

pub(super) fn long_question() -> Question {
    let option = |label: &str, description: &str| QuestionOption {
        label: label.to_owned(),
        description: Some(description.to_owned()),
        selected: false,
    };
    Question {
        title: "How much of the shore must the survey cover?".to_owned(),
        prompt: None,
        options: vec![
            option("High", "Every transect"),
            option("Mid", LONG_DESCRIPTION),
            option(
                "Low, only the two transects that changed after the last storm at the north end",
                LONG_DESCRIPTION,
            ),
        ],
        multi_select: false,
        tabs: Vec::new(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    }
}

#[test]
fn long_permission_option_wraps_whole_inside_narrow_card_in_dark_and_light() {
    let prompt = long_scope_prompt();
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        for width in [380.0_f32, 520.0] {
            let mut state = ComposerWidgetState::new();
            let mut props = ComposerProps::new("option_wrap_permission");
            props.agent_state = AgentState::Asking;
            props.permission_prompt = Some(&prompt);
            let (_ctx, texts) = settled(width, &mut state, &props);

            let scope = only(&texts, PERSISTENT_SCOPE);
            assert_whole_and_inside(scope, width);
            assert!(scope.rows > 1, "the scope must wrap at {width} pt ({resolved:?})");
            assert_whole_and_inside(only(&texts, LONG_REFUSAL), width);
            assert_whole_and_inside(only(&texts, "Yes"), width);

            // The key chip of the wrapped option has its own column.
            let chip = only(&texts, "2");
            assert!(
                !chip.rect.intersects(scope.rect),
                "the key chip {:?} covers the label {:?} at {width} pt",
                chip.rect,
                scope.rect
            );
        }
    }
}

#[test]
fn wrapped_permission_option_answers_on_click_in_second_line() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let prompt = long_scope_prompt();
    let width = 380.0;
    let mut state = ComposerWidgetState::new();
    let mut props = ComposerProps::new("option_wrap_click");
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);
    let (ctx, texts) = settled(width, &mut state, &props);
    let scope = only(&texts, PERSISTENT_SCOPE);
    assert!(scope.rows > 1);
    let target = pos2(scope.rect.left() + 12.0, scope.rect.bottom() - 4.0);

    let _ = frame(&ctx, width, vec![Event::PointerMoved(target)], &mut state, &props);
    let button = |pressed| Event::PointerButton {
        pos: target,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = frame(&ctx, width, vec![button(true)], &mut state, &props);
    let (actions, _) = frame(&ctx, width, vec![button(false)], &mut state, &props);
    assert_eq!(actions, vec![ComposerAction::AnswerPermission { option: 1 }]);
}

#[test]
fn question_option_text_wraps_beside_badge_inside_card_in_dark_and_light() {
    let question = long_question();
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        for width in [380.0_f32, 520.0] {
            let mut state = ComposerWidgetState::new();
            let mut props = ComposerProps::new("option_wrap_question");
            props.agent_state = AgentState::Asking;
            props.question = Some(&question);
            let (_ctx, texts) = settled(width, &mut state, &props);

            let descriptions: Vec<&PaintedText> = texts.iter().filter(|text| text.text == LONG_DESCRIPTION).collect();
            assert_eq!(descriptions.len(), 2);
            let labels: Vec<&PaintedText> = texts
                .iter()
                .filter(|text| question.options.iter().any(|option| option.label == text.text))
                .collect();
            assert_eq!(labels.len(), 3);
            for text in descriptions.iter().chain(&labels) {
                assert_whole_and_inside(text, width);
            }
            assert!(descriptions.iter().all(|text| text.rows > 1));

            for (badge, label) in ["1", "2", "3"].into_iter().zip(&labels) {
                let badge = only(&texts, badge);
                for text in descriptions.iter().chain(&labels) {
                    assert!(
                        !badge.rect.intersects(text.rect),
                        "badge {:?} covers {:?} at {width} pt ({resolved:?})",
                        badge.rect,
                        text.text
                    );
                    assert!(
                        text.rect.right() <= badge.rect.left(),
                        "text runs past the badge column"
                    );
                }
                // The badge is level with the first label line.
                assert!(badge.rect.center().y < label.rect.top() + 20.0);
                assert!(badge.rect.center().y > label.rect.top());
            }

            // Options do not overlap after they grow.
            for pair in labels.windows(2) {
                assert!(pair[0].rect.bottom() < pair[1].rect.top());
            }
        }
    }
}

const LONG_TITLE: &str = "The new map changes the border of the two outer transects by up to four metres. \
     How must the change reach the teams that count mussels at the north end this week?";

/// The title is what the person answers. A tall panel shows all of it.
#[test]
fn long_question_title_wraps_and_is_cut_only_in_a_short_panel() {
    let mut question = long_question();
    question.title = LONG_TITLE.to_owned();
    for width in [380.0, 520.0, 900.0] {
        let mut state = ComposerWidgetState::new();
        let mut props = ComposerProps::new("long_title");
        props.agent_state = AgentState::Asking;
        props.question = Some(&question);
        let (_, texts) = settled(width, &mut state, &props);
        let title = only(&texts, LONG_TITLE);
        assert!(title.rows > 1, "{width} pt: {} line", title.rows);
        assert_whole_and_inside(title, width);
    }
    for (body_height, whole) in [(super::card_space::SMALLEST_BODY, false), (900.0, true)] {
        let mut panel =
            super::card_space::CardPanel::new(super::card_space::Card::Question(question.clone()), 520.0, 14.0);
        let res = panel.settle(body_height);
        let mut texts = Vec::new();
        for clipped in &res.full.shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        let title = only(&texts, LONG_TITLE);
        assert_eq!(title.elided, !whole, "body {body_height}");
        assert_eq!(title.rows > 1, whole, "body {body_height}: {} lines", title.rows);
    }
}

/// egui gives the scroll area of the command the space down to the largest
/// box height. The fade of a command with one line must not use that space.
#[test]
fn fade_of_a_long_command_stays_inside_the_command_box() {
    let mut prompt = long_scope_prompt();
    let code = prompt.code.as_mut().expect("the sample has a command");
    code.text = "count ".repeat(80).trim().to_owned();
    let command = code.text.clone();
    let mut props = ComposerProps::new("command_fade");
    props.permission_prompt = Some(&prompt);
    let mut state = ComposerWidgetState::new();
    let ctx = egui::Context::default();
    let mut shapes = Vec::new();
    for _ in 0..3 {
        shapes = run(&ctx, 520.0, Vec::new(), &mut state, &props).1;
    }
    let mut texts = Vec::new();
    let mut fades = Vec::new();
    for clipped in &shapes {
        collect(&clipped.shape, clipped.clip_rect, &mut texts);
        if let egui::Shape::Rect(shape) = &clipped.shape
            && shape.rect.width() < 7.0
            && shape.fill.a() > 0
            && shape.fill.a() < 255
        {
            fades.push(shape.rect);
        }
    }
    let line = only(&texts, &command).rect;
    assert_eq!(fades.len(), 4, "{fades:?}");
    for fade in fades {
        assert!(
            fade.top() >= line.top() - 1.0 && fade.bottom() <= line.bottom() + 1.0,
            "fade {fade:?} leaves the command line {line:?}"
        );
    }
}

/// The card is a part of the conversation. Its text must not stay small when
/// the person makes the conversation text larger.
#[test]
fn card_text_and_its_boxes_grow_with_the_conversation_text() {
    let prompt = long_scope_prompt();
    let question = long_question();
    let first = question.options[0].label.clone();
    let paint = |card: (Option<&PermissionPrompt>, Option<&Question>), body_size: f32| {
        let mut state = ComposerWidgetState::new();
        let mut props = ComposerProps::new("card_text_size");
        props.agent_state = AgentState::Asking;
        props.permission_prompt = card.0;
        props.question = card.1;
        props.field_text = super::super::FieldText::for_body_size(body_size, 1.0);
        settled(900.0, &mut state, &props).1
    };
    for (card, needles) in [
        ((Some(&prompt), None), ["Yes", LONG_REFUSAL, "1"]),
        ((None, Some(&question)), [question.title.as_str(), first.as_str(), "1"]),
    ] {
        let regular = paint(card, 15.0);
        let large = paint(card, 24.0);
        for needle in needles {
            let (before, after) = (only(&regular, needle), only(&large, needle));
            assert!(
                (after.size - 1.6 * before.size).abs() < 0.01,
                "{needle:?}: {} pt beside 15 pt text, {} pt beside 24 pt text",
                before.size,
                after.size
            );
            assert_whole_and_inside(after, 900.0);
        }
    }
}

#[test]
fn question_tabs_show_a_check_mark_only_for_an_answered_question() {
    let mut question = long_question();
    question.tabs = [("Survey area", true), ("Report", false)]
        .map(|(title, answered)| horizon_conversation::QuestionTab {
            title: title.to_owned(),
            answered,
        })
        .into();
    for active in [None, Some(1)] {
        question.active_tab = active;
        let mut state = ComposerWidgetState::new();
        let mut props = ComposerProps::new("question_tabs");
        props.agent_state = AgentState::Asking;
        props.question = Some(&question);
        let (_, texts) = settled(520.0, &mut state, &props);
        let line: String = texts
            .iter()
            .map(|text| text.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            line.contains("\u{2713} Survey area") && line.contains("Report"),
            "{line}"
        );
        assert!(!line.contains("[ ]") && !line.contains("[x]"), "{line}");
    }
}

fn queued_question() -> Question {
    Question {
        title: "The agent asks 2 questions".to_owned(),
        prompt: Some("19s remaining".to_owned()),
        options: Vec::new(),
        multi_select: false,
        tabs: [
            "Which color?",
            "Which shape would you put on the small round badge for the annual garden fair?",
        ]
        .map(|text| horizon_conversation::QuestionTab {
            title: text.to_owned(),
            answered: false,
        })
        .into(),
        active_tab: None,
        review: Vec::new(),
        allow_free_text: false,
        focus: QuestionFocus::Choice,
        cursor: None,
    }
}

fn click_answer(
    ctx: &egui::Context,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
    target: Pos2,
) -> Vec<ComposerAction> {
    let button = |pressed| Event::PointerButton {
        pos: target,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = frame(
        ctx,
        380.0,
        vec![Event::PointerMoved(target), button(true)],
        state,
        props,
    );
    frame(ctx, 380.0, vec![button(false)], state, props).0
}

#[test]
fn queued_card_shows_one_button_and_keeps_the_draft() {
    let question = queued_question();
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        let mut props = ComposerProps::new("queued_question");
        props.agent_kind = Some(horizon_conversation::AgentKind::Codex);
        props.agent_state = AgentState::Asking;
        props.question = Some(&question);
        let mut state = ComposerWidgetState::new();
        state.draft.set_text("Keep my draft").expect("valid");
        let (ctx, texts) = settled(380.0, &mut state, &props);
        for label in [
            &question.title,
            &question.tabs[0].title,
            &question.tabs[1].title,
            "19s remaining",
            "Answer",
        ] {
            assert_whole_and_inside(only(&texts, label), 380.0);
        }
        assert!(only(&texts, &question.tabs[1].title).rows > 1);
        assert!(
            !texts
                .iter()
                .any(|t| matches!(t.text.as_str(), "Open terminal view" | "Submit" | "Skip" | "1" | "2"))
        );
        let target = only(&texts, "Answer").rect.center();
        assert_eq!(
            click_answer(&ctx, &mut state, &props, target),
            [ComposerAction::OpenQueuedQuestions]
        );
        assert_eq!(state.draft.text, "Keep my draft");

        state.note_question_open_result(false, std::time::Instant::now());
        let (_, blocked) = frame(&ctx, 380.0, Vec::new(), &mut state, &props);
        assert_whole_and_inside(only(&blocked, "Check the connection and pending input."), 380.0);
        assert_eq!(only(&blocked, "Answer").rect.center(), target);
        for (pending, read_only) in [(true, false), (false, true)] {
            props.model_change_pending = pending;
            props.model_read_only = read_only;
            let (ctx, texts) = settled(380.0, &mut state, &props);
            let target = only(&texts, "Answer").rect.center();
            assert_eq!(click_answer(&ctx, &mut state, &props, target), []);
        }
    }
}

#[test]
fn queued_card_keeps_digits_and_enter_in_the_message_field() {
    let mut question = queued_question();
    question.prompt = None;
    let mut props = ComposerProps::new("queued_message");
    props.agent_kind = Some(horizon_conversation::AgentKind::Codex);
    props.agent_state = AgentState::Asking;
    props.question = Some(&question);
    let mut state = ComposerWidgetState::new();
    let (ctx, texts) = settled(380.0, &mut state, &props);
    assert!(!texts.iter().any(|t| t.text.contains("remaining")));
    only(&texts, "Message the agent");
    let key = |k| super::key_event(k, Modifiers::NONE);
    let events = vec![key(egui::Key::Num2), Event::Text("2".to_owned())];
    assert_eq!(frame(&ctx, 380.0, events, &mut state, &props).0, []);
    assert_eq!(state.draft.text, "2");
    let actions = frame(&ctx, 380.0, vec![key(egui::Key::Enter)], &mut state, &props).0;
    assert_eq!(
        actions,
        [ComposerAction::Submit {
            text: "2".to_owned(),
            attachments: Vec::new()
        }]
    );
}

#[test]
fn queued_card_drops_a_press_that_finishes_on_another_group() {
    let question = queued_question();
    let mut next = question.clone();
    next.tabs[0].title = "Which fruit?".to_owned();
    for (replace_text, block, epoch) in [(true, 10, 1), (false, 11, 1), (false, 10, 2)] {
        let mut props = ComposerProps::new("queued_change");
        props.agent_kind = Some(horizon_conversation::AgentKind::Codex);
        props.agent_state = AgentState::Asking;
        props.question = Some(&question);
        let mut state = ComposerWidgetState::new();
        state.set_question_block(Some(horizon_conversation::BlockId(10)), 1);
        let (ctx, texts) = settled(380.0, &mut state, &props);
        let pos = only(&texts, "Answer").rect.center();
        let press = |pressed| Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: Modifiers::NONE,
        };
        let _ = frame(
            &ctx,
            380.0,
            vec![Event::PointerMoved(pos), press(true)],
            &mut state,
            &props,
        );
        if replace_text {
            props.question = Some(&next);
        }
        state.set_question_block(Some(horizon_conversation::BlockId(block)), epoch);
        let (actions, texts) = frame(&ctx, 380.0, vec![press(false)], &mut state, &props);
        assert!(actions.is_empty(), "old click retargeted to {actions:?}");
        assert_eq!(only(&texts, "Answer").rect.center(), pos);

        // A terminal fallback for the opened form can return to the same group.
        state.note_question_open_result(true, std::time::Instant::now());
        state.set_question_block(None, 0);
        state.set_question_block(Some(horizon_conversation::BlockId(block)), epoch);
        assert_eq!(
            click_answer(&ctx, &mut state, &props, pos),
            [ComposerAction::OpenQueuedQuestions]
        );
    }
}

#[test]
fn queued_card_scrolls_long_text_without_losing_the_action() {
    let mut question = queued_question();
    question.title = "The agent asks 3 questions".to_owned();
    question.tabs.push(question.tabs[0].clone());
    for (i, tab) in question.tabs.iter_mut().enumerate() {
        tab.title = format!("Question {i} {}", LONG_DESCRIPTION.repeat(4));
    }
    let mut props = ComposerProps::new("queued_scroll");
    props.agent_kind = Some(horizon_conversation::AgentKind::Codex);
    props.agent_state = AgentState::Asking;
    props.panel_height = Some(280.0);
    props.question = Some(&question);
    let mut state = ComposerWidgetState::new();
    let (ctx, _) = settled(380.0, &mut state, &props);
    let (_, texts) = frame(&ctx, 380.0, Vec::new(), &mut state, &props);
    let card = state.card_measure().expect("visible");
    assert!(card.body.want > card.body.shown);
    let key = card.key;
    let answer = only(&texts, "Answer").rect;
    assert!(answer.bottom() <= 280.0 && answer.top() >= card.body.viewport.expect("scroll area").bottom());
    let mut tick = question.clone();
    tick.prompt = Some("18s remaining".to_owned());
    props.question = Some(&tick);
    let (_, texts) = frame(&ctx, 380.0, Vec::new(), &mut state, &props);
    assert_eq!(state.card_measure().expect("same card").key, key);
    assert_eq!(only(&texts, "Answer").rect, answer);
    assert_eq!(
        click_answer(&ctx, &mut state, &props, answer.center()),
        [ComposerAction::OpenQueuedQuestions]
    );
}

/// `Space` changes the tick of the option under the terminal cursor. The
/// person must see that option, with a tick and without one.
#[test]
fn the_cursor_row_of_a_multi_select_question_shows_with_and_without_a_tick() {
    let mut question = long_question();
    question.multi_select = true;
    question.options[1].selected = true;
    question.options[2].selected = true;
    let fill_of = |question: &Question, row: usize| {
        let mut props = ComposerProps::new("cursor_row");
        props.agent_state = AgentState::Asking;
        props.question = Some(question);
        let mut state = ComposerWidgetState::new();
        let ctx = egui::Context::default();
        let _ = run(&ctx, 520.0, Vec::new(), &mut state, &props);
        let shapes = run(&ctx, 520.0, Vec::new(), &mut state, &props).1;
        let mut texts = Vec::new();
        for clipped in &shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        let label = only(&texts, &question.options[row].label).rect;
        // The option box is the smallest filled box around the label.
        shapes
            .iter()
            .filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.rect.contains_rect(label) => Some((shape.rect.area(), shape.fill)),
                _ => None,
            })
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .expect("the option has a box")
            .1
    };
    for resolved in [ResolvedTheme::Dark, ResolvedTheme::Light] {
        let _guard = with_theme(resolved);
        for row in 0..3 {
            question.cursor = None;
            let plain = fill_of(&question, row);
            question.cursor = Some(row);
            assert_ne!(fill_of(&question, row), plain, "row {row} ({resolved:?})");
        }
        // The mark does not hide the tick.
        question.cursor = Some(0);
        let unticked = fill_of(&question, 0);
        question.cursor = Some(1);
        assert_ne!(fill_of(&question, 1), unticked, "{resolved:?}");
    }
}

/// The scroll bar of a command or a file change belongs to the edge of its
/// box. A bar at the end of the longest line stands in the middle of the box.
#[test]
fn the_scroll_bar_of_a_tall_command_is_at_the_right_edge_of_its_box() {
    let mut prompt = long_scope_prompt();
    let code = prompt.code.as_mut().expect("the sample has a command");
    code.text = "count mussels\n".repeat(60);
    let command = code.text.clone();
    let mut props = ComposerProps::new("command_bar");
    props.permission_prompt = Some(&prompt);
    for width in [380.0, 900.0] {
        let mut state = ComposerWidgetState::new();
        let ctx = egui::Context::default();
        let mut shapes = Vec::new();
        // The bar opens with a short animation.
        for _ in 0..20 {
            shapes = run(&ctx, width, Vec::new(), &mut state, &props).1;
        }
        let mut texts = Vec::new();
        for clipped in &shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut texts);
        }
        let text = texts
            .iter()
            .find(|text| text.text.trim_end() == command.trim_end())
            .expect("the command is painted");
        let rects = || {
            shapes.iter().filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) => Some(shape.rect),
                _ => None,
            })
        };
        let bar = rects()
            .filter(|rect| (rect.width() - 6.0).abs() < 0.5 && rect.height() >= 24.0)
            .max_by(|a, b| a.right().total_cmp(&b.right()))
            .expect("a tall command has a scroll bar");
        let code_box = rects()
            .filter(|rect| {
                rect.left() < text.rect.left() && rect.right() > bar.right() && rect.top() <= text.clip.top()
            })
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .expect("the command has a box");
        let gap = code_box.right() - bar.right();
        assert!(gap <= 12.0, "{width} pt: the bar is {gap} pt from the edge of its box");
    }
}

fn collect_boxes(shape: &egui::Shape, out: &mut Vec<Rect>) {
    match shape {
        egui::Shape::Rect(shape) => out.push(shape.rect),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|child| collect_boxes(child, out)),
        _ => {}
    }
}

#[test]
fn a_short_option_follows_a_wrapped_option_without_an_empty_gap() {
    const LAST: &str = "No, cancel";
    let mut prompt = long_scope_prompt();
    prompt.options[2].label = LAST.to_owned();
    let mut props = ComposerProps::new("option_wrap_gap");
    props.agent_state = AgentState::Asking;
    props.permission_prompt = Some(&prompt);
    for width in [320.0, 380.0, 520.0] {
        let mut state = ComposerWidgetState::new();
        let ctx = egui::Context::default();
        let _ = run(&ctx, width, Vec::new(), &mut state, &props);
        let (_, shapes) = run(&ctx, width, Vec::new(), &mut state, &props);
        let (mut texts, mut boxes) = (Vec::new(), Vec::new());
        for clipped in &shapes {
            collect(&clipped.shape, clipped.clip_rect, &mut texts);
            collect_boxes(&clipped.shape, &mut boxes);
        }
        let around = |label: &str| {
            let text = only(&texts, label).rect;
            let holds = boxes.iter().filter(|outer| outer.contains_rect(text));
            *holds
                .min_by(|a, b| a.area().total_cmp(&b.area()))
                .unwrap_or_else(|| panic!("{label:?} has no box"))
        };
        assert!(only(&texts, PERSISTENT_SCOPE).rows > 1, "the option wraps at {width}");
        let (wrapped, last) = (around(PERSISTENT_SCOPE), around(LAST));
        let gap = last.top() - wrapped.bottom();
        assert!((gap - 6.0).abs() < 0.6, "gap {gap} below the wrapped option at {width}");
        let card = boxes
            .iter()
            .filter(|outer| outer.contains_rect(wrapped.expand(2.0)) && outer.contains_rect(last.expand(2.0)))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .unwrap_or_else(|| panic!("no card box"));
        let below = card.bottom() - last.bottom();
        assert!(below < 16.0, "{below} empty points below the last option at {width}");
    }
}

#[test]
fn second_click_of_a_double_click_does_not_answer_the_next_card() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let first = long_question();
    let mut second = long_question();
    second.title = "Which shape?".to_owned();
    let command = long_scope_prompt();
    let mut props = ComposerProps::new("double_click");
    props.agent_state = AgentState::Asking;
    props.question = Some(&first);

    let mut state = ComposerWidgetState::new();
    let (ctx, texts) = settled(380.0, &mut state, &props);
    let target = only(&texts, &first.options[1].label).rect.center();
    let answer = [ComposerAction::AnswerQuestion { option: 1 }];
    assert_eq!(click_answer(&ctx, &mut state, &props, target), answer);

    props.question = Some(&second);
    assert_eq!(click_answer(&ctx, &mut state, &props, target), []);
    // Each frame has 1/60 s. After the double click time, a click answers.
    for _ in 0..40 {
        let _ = frame(&ctx, 380.0, Vec::new(), &mut state, &props);
    }
    assert_eq!(click_answer(&ctx, &mut state, &props, target), answer);

    // The same rule holds when a permission card follows.
    props.question = None;
    props.permission_prompt = Some(&command);
    let _ = frame(&ctx, 380.0, Vec::new(), &mut state, &props);
    let (_, texts) = frame(&ctx, 380.0, Vec::new(), &mut state, &props);
    let allow = only(&texts, PERSISTENT_SCOPE).rect.center();
    for _ in 0..40 {
        let _ = frame(&ctx, 380.0, Vec::new(), &mut state, &props);
    }
    let allowed = [ComposerAction::AnswerPermission { option: 1 }];
    assert_eq!(click_answer(&ctx, &mut state, &props, allow), allowed);
    assert_eq!(click_answer(&ctx, &mut state, &props, allow), []);
}

/// agy takes a submit without a tick as an empty answer, and its key to the
/// next question keeps the ticks. The away device shows the same card.
#[test]
fn submit_and_skip_are_off_when_their_keys_would_give_a_wrong_answer() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let tab = |title: &str| QuestionTab {
        title: title.to_owned(),
        answered: false,
    };
    let submit = [ComposerAction::SubmitQuestion];
    let skip = [ComposerAction::SkipQuestion];
    for (kind, has_tick, tabs, submits, skips) in [
        (AgentKind::Agy, false, 0, false, true),
        (AgentKind::Agy, true, 0, true, true),
        (AgentKind::Agy, false, 2, false, true),
        (AgentKind::Agy, true, 2, true, false),
        (AgentKind::Claude, false, 2, true, true),
        (AgentKind::Claude, true, 2, true, false),
        (AgentKind::Claude, true, 0, true, true),
    ] {
        let mut question = long_question();
        question.multi_select = true;
        question.options[1].selected = has_tick;
        if tabs > 0 {
            question.tabs = vec![tab("Shore"), tab("Tools")];
            question.active_tab = Some(0);
        }
        let mut props = ComposerProps::new("submit_and_skip");
        props.agent_state = AgentState::Asking;
        props.agent_kind = Some(kind);
        props.question = Some(&question);
        for (label, action, is_on) in [("Submit", &submit, submits), ("Skip", &skip, skips)] {
            let mut state = ComposerWidgetState::new();
            let (ctx, texts) = settled(380.0, &mut state, &props);
            let target = only(&texts, label).rect.center();
            let clicked = click_answer(&ctx, &mut state, &props, target);
            let expected = if is_on { action.as_slice() } else { &[] };
            assert_eq!(clicked, expected, "{label} {kind:?} tick {has_tick} tabs {tabs}");
        }
    }
}

/// A permission needs a pointer click. A key press on an option that has the
/// keyboard focus must not approve it.
#[test]
fn a_key_on_a_focused_permission_option_does_not_answer() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = egui::Context::default();
    let option = |events| {
        let mut answered = false;
        let _ = ctx
            .run_ui(
                RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(380.0, PANEL_HEIGHT))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default().show(ui, |ui| {
                        answered = show_prompt_button(ui, "Allow", Some("1"), true, true, 340.0);
                    });
                },
            )
            .discard_textures();
        answered
    };
    let key = |key| Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: Modifiers::NONE,
    };
    let _ = option(Vec::new());
    let _ = option(vec![key(Key::Tab)]);
    let _ = option(Vec::new());
    let focused = ctx.memory(egui::Memory::focused).expect("the option has the focus");
    let target = ctx.read_response(focused).expect("painted option").rect.center();
    for press in [Key::Space, Key::Enter] {
        assert!(!option(vec![key(press)]), "{press:?} answered the permission");
    }

    let button = |pressed| Event::PointerButton {
        pos: target,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    let _ = option(vec![Event::PointerMoved(target), button(true)]);
    assert!(option(vec![button(false)]), "a pointer click answers");
}
