//! A long option of a permission card or a question card wraps inside the
//! card. No part of an approval scope is cut, and no text goes below a key
//! badge.

use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, pos2, vec2};
use horizon_conversation::{AgentState, ComposerAction, PermissionPrompt, Question, QuestionOption};

use super::prompt_card::sample_command_prompt;
use super::{ComposerProps, ComposerWidgetState, show};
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
}

fn collect(shape: &egui::Shape, clip: Rect, out: &mut Vec<PaintedText>) {
    match shape {
        egui::Shape::Text(text) => out.push(PaintedText {
            text: text.galley.job.text.clone(),
            rect: text.galley.rect.translate(text.pos.to_vec2()),
            clip,
            rows: text.galley.rows.len(),
            elided: text.galley.elided,
        }),
        egui::Shape::Vec(shapes) => shapes.iter().for_each(|child| collect(child, clip, out)),
        _ => {}
    }
}

fn frame(
    ctx: &egui::Context,
    width: f32,
    events: Vec<Event>,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> (Vec<ComposerAction>, Vec<PaintedText>) {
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
    let mut texts = Vec::new();
    for clipped in &full.shapes {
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
