//! Full-window `HorizonApp` regression tests for composer focus-height sizing:
//! 1 line when unfocused and empty, at least 3 lines when focused or holding a
//! draft, and growing with draft lines up to the panel-clamped maximum.

use std::fmt::Write as _;

use egui::{FullOutput, Pos2, Rect};
use horizon_core::{PanelId, PanelKind};

use super::focus_height::{
    assert_list_flush_above_composer, panel_field_text, pointer_step, quiet_conversation_app, wait_for_panels_settled,
};
use super::{HorizonApp, add_capturing_panel, find_text_rect, frame};

const COMPOSER_BOTTOM_MARGIN: f32 = 12.0;
const LAST_ROW: &str = "Turn 12 verified";
const PLACEHOLDER: &str = "Message the agent";

fn long_claude_transcript() -> String {
    let mut out = String::from("\x1b[?2004h");
    for idx in 1..=12 {
        let _ = write!(
            out,
            "\u{276f} Question turn {idx}: check the harbour tide table offset for Oslo.\r\n\r\n\
             \u{23fa} Turn {idx} verified: the Oslo tide table shifts by one hour on 25 October.\r\n\r\n"
        );
    }
    out.push_str(
        "────────────────────────────────────────────────────\r\n\
         ❯ \r\n\
         ────────────────────────────────────────────────────\r\n",
    );
    out
}

fn rect_eq(a: Rect, b: Rect) -> bool {
    (a.min.x - b.min.x).abs() < 0.01
        && (a.min.y - b.min.y).abs() < 0.01
        && (a.max.x - b.max.x).abs() < 0.01
        && (a.max.y - b.max.y).abs() < 0.01
}

/// The layout that one frame drew: the field height, the composer rect, the
/// transcript scroll rect and the place of the last transcript row.
#[derive(Clone, Copy, Debug)]
struct DrawnLayout {
    field_height: f32,
    composer: Rect,
    transcript: Rect,
    last_row: Rect,
    placeholder: Option<Rect>,
}

fn drawn_layout(app: &HorizonApp, panel_id: PanelId, out: &FullOutput, label: &str) -> DrawnLayout {
    let composer = &app.panel_render_caches.conversation_composers[&panel_id];
    DrawnLayout {
        field_height: composer.last_rendered_field_height(),
        composer: composer
            .last_drop_rect()
            .unwrap_or_else(|| panic!("{label}: composer rect")),
        transcript: app.panel_render_caches.conversation_views[&panel_id].last_scroll_rect(),
        last_row: find_text_rect(out, LAST_ROW).unwrap_or_else(|| panic!("{label}: last transcript row visible")),
        placeholder: find_text_rect(out, PLACEHOLDER),
    }
}

fn assert_layout_unchanged(now: DrawnLayout, rest: DrawnLayout, label: &str) {
    assert!(
        (now.field_height - rest.field_height).abs() < 0.01,
        "{label}: field height changed {} -> {}",
        rest.field_height,
        now.field_height
    );
    assert!(
        rect_eq(now.composer, rest.composer),
        "{label}: composer rect changed {:?} -> {:?}",
        rest.composer,
        now.composer
    );
    assert!(
        rect_eq(now.transcript, rest.transcript),
        "{label}: transcript scroll rect changed {:?} -> {:?}",
        rest.transcript,
        now.transcript
    );
    assert!(
        rect_eq(now.last_row, rest.last_row),
        "{label}: transcript moved {:?} -> {:?}",
        rest.last_row,
        now.last_row
    );
}

fn settled_long_panel(ctx: &egui::Context, app: &mut HorizonApp) -> PanelId {
    let transcript = long_claude_transcript();
    let (panel_id, _) = add_capturing_panel(
        app,
        PanelKind::Claude,
        transcript.as_bytes(),
        [40.0, 40.0],
        [760.0, 560.0],
    );
    wait_for_panels_settled(ctx, app, &[panel_id]);
    panel_id
}

fn set_draft_and_focus(ctx: &egui::Context, app: &mut HorizonApp, panel_id: PanelId, text: &str, focused: bool) {
    let comp = app
        .panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer");
    if text.is_empty() {
        comp.draft.text.clear();
    } else {
        comp.draft.set_text(text).expect("valid draft");
    }
    if focused {
        comp.request_focus();
    } else {
        comp.release_focus(ctx);
    }
    for _ in 0..3 {
        let _ = frame(ctx, app, Vec::new());
    }
}

#[test]
fn focus_in_and_out_of_an_empty_composer_grows_to_three_lines_and_collapses_cleanly() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let panel_id = settled_long_panel(&ctx, &mut app);
    let (shell_id, _) = add_capturing_panel(&mut app, PanelKind::Shell, b"$ ", [840.0, 40.0], [320.0, 220.0]);
    app.focus_panel_and_sync_composer(panel_id);
    set_draft_and_focus(&ctx, &mut app, panel_id, "", false);

    let rest_out = frame(&ctx, &mut app, Vec::new());
    let rest = drawn_layout(&app, panel_id, &rest_out, "rest");
    let line_h = panel_field_text(&ctx, &app, panel_id).line_height;
    let focused_min_h = 3.0 * line_h;
    assert!(
        (rest.field_height - line_h).abs() < 0.01,
        "rest field is 1 line ({line_h}), got {}",
        rest.field_height
    );
    let field_pos = find_text_rect(&rest_out, PLACEHOLDER).expect("placeholder").center();
    let transcript_pos = Pos2::new(rest.transcript.center().x, rest.transcript.min.y + 24.0);

    let assert_field_lines = |app: &HorizonApp, out: &FullOutput, expected_h: f32, label: &str| {
        let now = drawn_layout(app, panel_id, out, label);
        assert!(
            (now.field_height - expected_h).abs() < 0.01,
            "{label}: expected field height {expected_h}, got {}",
            now.field_height
        );
        assert_list_flush_above_composer(app, panel_id, label);
        let placeholder = now.placeholder.expect("placeholder visible");
        assert!(
            now.last_row.max.y <= placeholder.min.y,
            "{label}: last transcript row {:?} must stay above composer placeholder {:?}",
            now.last_row,
            placeholder
        );
        now
    };

    // Click into the empty field -> grows to 3 lines while keeping the last row visible.
    let _ = frame(&ctx, &mut app, pointer_step(field_pos, true));
    let _ = frame(&ctx, &mut app, pointer_step(field_pos, false));
    let focused_out = frame(&ctx, &mut app, Vec::new());
    assert!(app.panel_render_caches.conversation_composers[&panel_id].has_focus(&ctx));
    let focused_layout = assert_field_lines(&app, &focused_out, focused_min_h, "focused empty field");
    assert!(focused_layout.composer.height() > rest.composer.height() + 30.0);

    // Click on the transcript -> focus leaves and the empty field returns to 1 line.
    let _ = frame(&ctx, &mut app, pointer_step(transcript_pos, true));
    let _ = frame(&ctx, &mut app, pointer_step(transcript_pos, false));
    let blurred_out = frame(&ctx, &mut app, Vec::new());
    assert!(!app.panel_render_caches.conversation_composers[&panel_id].has_focus(&ctx));
    let blurred_layout = assert_field_lines(&app, &blurred_out, line_h, "blurred empty field");
    assert_layout_unchanged(blurred_layout, rest, "blur returns to exact rest layout");

    // Programmatic focus request grows immediately on the same frame.
    app.panel_render_caches
        .conversation_composers
        .get_mut(&panel_id)
        .expect("composer")
        .request_focus();
    let req_out = frame(&ctx, &mut app, Vec::new());
    assert!(app.panel_render_caches.conversation_composers[&panel_id].has_focus(&ctx));
    assert_field_lines(&app, &req_out, focused_min_h, "programmatic focus request");

    // Switching panel focus away collapses to 1 line, and returning grows back to 3 lines.
    app.focus_panel_and_sync_composer(shell_id);
    let away_out = frame(&ctx, &mut app, Vec::new());
    assert_field_lines(&app, &away_out, line_h, "panel focus moved away");
    app.focus_panel_and_sync_composer(panel_id);
    let back_out = frame(&ctx, &mut app, Vec::new());
    assert_field_lines(&app, &back_out, focused_min_h, "panel focus returned");
}

#[test]
fn draft_keeps_minimum_three_lines_with_and_without_focus() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let panel_id = settled_long_panel(&ctx, &mut app);
    let line_h = panel_field_text(&ctx, &app, panel_id).line_height;

    for (label, text, lines) in [
        ("1-line draft", "Check the tide table", 3.0_f32),
        ("2-line draft", "Check the tide table\nand the harbour log", 3.0),
        ("3-line draft", "Line one\nLine two\nLine three", 3.0),
        ("4-line draft", "Line one\nLine two\nLine three\nLine four", 4.0),
    ] {
        let mut drawn = Vec::new();
        for focused in [true, false, true] {
            set_draft_and_focus(&ctx, &mut app, panel_id, text, focused);
            let out = frame(&ctx, &mut app, Vec::new());
            let composer = &app.panel_render_caches.conversation_composers[&panel_id];
            assert_eq!(
                composer.has_focus(&ctx),
                focused,
                "{label}: keyboard focus state (focused={focused})"
            );
            let layout = drawn_layout(&app, panel_id, &out, label);
            assert!(
                (layout.field_height - lines * line_h).abs() < 0.01,
                "{label} focused={focused}: expected {lines} line(s) = {}, got {}",
                lines * line_h,
                layout.field_height
            );
            assert_list_flush_above_composer(&app, panel_id, label);
            drawn.push(layout);
        }
        for layout in &drawn[1..] {
            assert_layout_unchanged(*layout, drawn[0], label);
        }
    }
}

#[test]
fn long_draft_stops_at_the_same_cap_with_and_without_focus() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let panel_id = settled_long_panel(&ctx, &mut app);
    let line_h = panel_field_text(&ctx, &app, panel_id).line_height;

    let view = &app.panel_render_caches.conversation_views[&panel_id];
    let body_top = view.why_strip().last_strip_rect().map_or_else(
        || view.last_scroll_rect().min.y,
        |rect| rect.min.y + crate::app::PANEL_PADDING,
    );
    let composer_bottom = app.panel_render_caches.conversation_composers[&panel_id]
        .last_drop_rect()
        .expect("composer rect")
        .max
        .y;
    let body_height = (composer_bottom + COMPOSER_BOTTOM_MARGIN) - body_top;
    let cap = (body_height * 0.30).min(8.0 * line_h).max(line_h);

    let twenty_lines = (1..=20)
        .map(|n| format!("Draft line {n}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut heights = Vec::new();
    for focused in [true, false] {
        set_draft_and_focus(&ctx, &mut app, panel_id, &twenty_lines, focused);
        let _ = frame(&ctx, &mut app, Vec::new());
        let height = app.panel_render_caches.conversation_composers[&panel_id].last_rendered_field_height();
        assert!(
            (height - cap).abs() < 0.5,
            "focused={focused}: a 20-line draft stops at the cap {cap}, got {height}"
        );
        assert_list_flush_above_composer(&app, panel_id, "20-line draft");
        heights.push(height);
    }
    assert!(
        (heights[0] - heights[1]).abs() < 0.01,
        "the cap does not depend on focus"
    );
}
