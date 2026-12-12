//! Full-window `HorizonApp` regression tests for the rule that keyboard focus
//! never changes the composer height: only the visual lines of the draft do.

use std::fmt::Write as _;

use egui::{Event, FullOutput, Pos2, Rect};
use horizon_core::{PanelId, PanelKind};

use super::focus_height::{
    assert_list_flush_above_composer, panel_field_text, pointer_step, quiet_conversation_app, wait_for_panels_settled,
};
use super::{HorizonApp, add_capturing_panel, find_text_rect, frame};
use crate::conversation_composer::ComposerWidgetState;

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

struct Probe<'a> {
    ctx: &'a egui::Context,
    app: &'a mut HorizonApp,
    panel_id: PanelId,
    rest: DrawnLayout,
}

impl Probe<'_> {
    /// Run one frame and assert that it drew the rest layout.
    fn step(&mut self, events: Vec<Event>, label: &str) {
        let out = frame(self.ctx, self.app, events);
        let now = drawn_layout(self.app, self.panel_id, &out, label);
        assert_layout_unchanged(now, self.rest, label);
        assert_list_flush_above_composer(self.app, self.panel_id, label);
    }

    /// Press, hold and release the primary button at `pos`, one frame each,
    /// then two frames without input.
    fn click(&mut self, pos: Pos2, label: &str) {
        self.step(pointer_step(pos, true), &format!("{label}: press"));
        self.step(Vec::new(), &format!("{label}: hold"));
        self.step(pointer_step(pos, false), &format!("{label}: release"));
        self.step(Vec::new(), &format!("{label}: frame 1 after release"));
        self.step(Vec::new(), &format!("{label}: frame 2 after release"));
    }

    fn composer(&mut self) -> &mut ComposerWidgetState {
        self.app
            .panel_render_caches
            .conversation_composers
            .get_mut(&self.panel_id)
            .expect("composer")
    }

    fn has_focus(&self) -> bool {
        self.app.panel_render_caches.conversation_composers[&self.panel_id].has_focus(self.ctx)
    }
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
fn focus_in_and_out_of_an_empty_composer_keeps_every_frame_at_the_rest_layout() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let panel_id = settled_long_panel(&ctx, &mut app);
    let (shell_id, _) = add_capturing_panel(&mut app, PanelKind::Shell, b"$ ", [840.0, 40.0], [320.0, 220.0]);
    app.focus_panel_and_sync_composer(panel_id);
    set_draft_and_focus(&ctx, &mut app, panel_id, "", false);

    let rest_out = frame(&ctx, &mut app, Vec::new());
    let rest = drawn_layout(&app, panel_id, &rest_out, "rest");
    let line_h = panel_field_text(&ctx, &app, panel_id).line_height;
    assert!(
        (rest.field_height - line_h).abs() < 0.01,
        "rest field is 1 line ({line_h}), got {}",
        rest.field_height
    );
    let field_pos = find_text_rect(&rest_out, PLACEHOLDER).expect("placeholder").center();
    let transcript_pos = Pos2::new(rest.transcript.center().x, rest.transcript.min.y + 24.0);
    let band_pos = Pos2::new(rest.composer.center().x, rest.composer.min.y - 2.0);

    let mut probe = Probe {
        ctx: &ctx,
        app: &mut app,
        panel_id,
        rest,
    };
    assert!(!probe.has_focus(), "precondition: the composer starts without focus");

    // Pointer path: click in, click out, click in.
    probe.click(field_pos, "click into the empty field");
    assert!(probe.has_focus(), "a click into the field gives it keyboard focus");
    probe.click(transcript_pos, "click on the transcript");
    probe.composer().release_focus(&ctx);
    probe.step(Vec::new(), "focus released");
    probe.step(Vec::new(), "frame after focus released");
    assert!(!probe.has_focus(), "the composer lost keyboard focus");
    probe.click(field_pos, "second click into the empty field");
    assert!(probe.has_focus(), "the second click gives keyboard focus again");

    // A press on an action row button while the field has focus.
    let send_pos = probe
        .composer()
        .last_send_button_screen_rect()
        .map(|rect| rect.center());
    if let Some(send_pos) = send_pos {
        probe.click(send_pos, "click on Send with an empty draft");
    }

    // A press in the composer band outside the text field.
    probe.composer().release_focus(&ctx);
    probe.step(Vec::new(), "focus released before the band press");
    probe.click(band_pos, "click in the gap above the composer");

    // Programmatic focus request, as a why strip action or a view switch makes.
    probe.composer().release_focus(&ctx);
    probe.step(Vec::new(), "focus released before the focus request");
    probe.composer().request_focus();
    probe.step(Vec::new(), "focus requested");
    probe.step(Vec::new(), "frame after focus requested");
    assert!(probe.has_focus(), "the focus request gives keyboard focus");

    // Panel focus leaves for another panel and returns.
    probe.app.focus_panel_and_sync_composer(shell_id);
    probe.step(Vec::new(), "another panel focused");
    probe.step(Vec::new(), "frame after another panel focused");
    probe.app.focus_panel_and_sync_composer(panel_id);
    probe.step(Vec::new(), "panel focused again");
    probe.step(Vec::new(), "frame after panel focused again");
}

#[test]
fn draft_lines_alone_set_the_field_height_with_and_without_focus() {
    let (_temp, ctx, mut app) = quiet_conversation_app();
    let panel_id = settled_long_panel(&ctx, &mut app);
    let line_h = panel_field_text(&ctx, &app, panel_id).line_height;

    for (label, text, lines) in [
        ("empty draft", "", 1.0_f32),
        ("1-line draft", "Check the tide table", 1.0),
        ("2-line draft", "Check the tide table\nand the harbour log", 2.0),
        ("3-line draft", "Line one\nLine two\nLine three", 3.0),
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
