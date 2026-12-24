//! A keystroke in a long draft must not shape the whole draft.

use std::fmt::Write as _;

use egui::{Event, Pos2, RawInput, Rect, vec2};

use super::super::{ComposerProps, ComposerWidgetState, show};
use crate::test_egui::{DiscardTextures as _, with_theme};
use crate::theme::ResolvedTheme;

#[expect(
    clippy::redundant_closure_for_method_calls,
    reason = "the method path does not compile: `FontsView` has a lifetime"
)]
fn layouts_in_cache(ctx: &egui::Context) -> usize {
    ctx.fonts(|fonts| fonts.num_galleys_in_cache())
}

/// Text layouts that epaint had to shape in this frame.
fn shaped_layouts(
    ctx: &egui::Context,
    time: f64,
    events: Vec<Event>,
    state: &mut ComposerWidgetState,
    props: &ComposerProps<'_>,
) -> usize {
    let mut shaped = 0;
    let _ = ctx
        .run_ui(
            RawInput {
                time: Some(time),
                focused: true,
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 800.0))),
                events,
                ..RawInput::default()
            },
            |ui| {
                let before = layouts_in_cache(ui.ctx());
                egui::CentralPanel::default().show(ui, |ui| {
                    let _ = show(ui, state, props);
                });
                shaped += layouts_in_cache(ui.ctx()) - before;
            },
        )
        .discard_textures();
    shaped
}

#[test]
fn a_keystroke_in_a_long_draft_shapes_only_the_changed_line() {
    let _theme = with_theme(ResolvedTheme::Dark);
    let ctx = egui::Context::default();
    let mut state = ComposerWidgetState::new();
    let mut draft = String::new();
    for line in 0..500 {
        let _ = writeln!(
            draft,
            "Line {line:03}: compare the levels of the outer harbour with the table of the last year"
        );
    }
    state.draft.set_text(&draft).expect("a valid draft");
    let mut props = ComposerProps::new("frame_cost_draft");
    props.panel_height = Some(800.0);
    state.request_focus();
    let mut time = 0.0;
    for _ in 0..5 {
        time += 0.25;
        let _ = shaped_layouts(&ctx, time, Vec::new(), &mut state, &props);
    }
    let measured = state.line_measure_count();

    let shaped = shaped_layouts(&ctx, time + 0.1, vec![Event::Text("x".to_owned())], &mut state, &props);
    assert!(
        state.draft.text.contains('x') && state.draft.text.len() == draft.len() + 1,
        "the key reached the draft"
    );
    assert!(
        shaped <= 32,
        "one key in a draft of 500 lines shaped {shaped} text layouts ({} line measures)",
        state.line_measure_count() - measured
    );
}
