use egui::{Event, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Pos2, Rect, Shape, TouchPhase, vec2};
use horizon_core::ConversationTextSize;

use super::{
    HorizonApp, PanelId, add_agent_panel, click_pos, long_claude_transcript, press_and_release, quiet_app,
    settle_startup_background_work, step_frame,
};
use crate::app::PANEL_MIN_SIZE;
use crate::conversation_composer::ComposerWidgetState;
use crate::conversation_view::why_strip::{WHY_STRIP_HEIGHT, WhyStripState};

struct SheetPanel {
    _temp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    id: PanelId,
    time: f64,
}

impl SheetPanel {
    fn new(width: f32, height: f32) -> Self {
        let (temp, ctx, mut app) = quiet_app(true);
        let id = add_agent_panel(&mut app, long_claude_transcript().as_bytes());
        app.board.panel_mut(id).expect("panel").layout.size = [width, height];
        let mut time = 1.0;
        settle_startup_background_work(&mut app, &[id], |app| {
            step_frame(&ctx, app, &mut time, Vec::new());
        });
        app.panel_render_caches
            .conversation_composers
            .get_mut(&id)
            .expect("composer")
            .request_focus();
        step_frame(&ctx, &mut app, &mut time, vec![Event::Text("harbor".into())]);
        Self {
            _temp: temp,
            ctx,
            app,
            id,
            time,
        }
    }

    fn why(&self) -> &WhyStripState {
        self.app.panel_render_caches.conversation_views[&self.id].why_strip()
    }

    fn composer(&self) -> &ComposerWidgetState {
        &self.app.panel_render_caches.conversation_composers[&self.id]
    }

    fn click(&mut self, pos: Pos2) {
        click_pos(&self.ctx, &mut self.app, &mut self.time, pos);
    }

    fn step(&mut self, events: Vec<Event>) -> egui::FullOutput {
        step_frame(&self.ctx, &mut self.app, &mut self.time, events)
    }

    fn open(&mut self) -> egui::FullOutput {
        self.click(self.why().last_strip_screen_rect().expect("strip").center());
        let output = self.step(Vec::new());
        assert!(self.why().is_open());
        output
    }

    fn last_row(&self) -> Rect {
        self.why().last_earlier_rows().last().expect("earlier message").1
    }

    fn scroll(&mut self, pos: Pos2, lines: f32) {
        self.step(vec![Event::PointerMoved(pos)]);
        self.step(vec![Event::MouseWheel {
            source: MouseWheelSource::Wheel,
            unit: MouseWheelUnit::Line,
            delta: vec2(0.0, lines),
            phase: TouchPhase::Move,
            modifiers: Modifiers::NONE,
        }]);
        for _ in 0..10 {
            self.step(Vec::new());
        }
    }
}

#[test]
fn why_sheet_covers_the_composer_at_minimum_height() {
    for width in [380.0, 936.0] {
        let mut panel = SheetPanel::new(width, PANEL_MIN_SIZE[1]);
        let field = panel.composer().last_field_screen_rect().expect("draft field");
        let output = panel.open();
        let strip = panel.why().last_strip_screen_rect().expect("strip");
        // Check the final paint order at a point shared by the sheet and the field.
        let point = field.center_top() + vec2(0.0, 2.0);
        let surface = output
            .shapes
            .iter()
            .rev()
            .find_map(|clipped| match &clipped.shape {
                Shape::Rect(r) if r.fill.is_opaque() && r.rect.contains(point) && clipped.clip_rect.contains(point) => {
                    Some(r.rect)
                }
                _ => None,
            })
            .expect("opaque surface over the draft");
        assert!(
            (surface.top() - strip.bottom()).abs() < 1.0,
            "width {width}, strip {strip:?}, surface {surface:?}"
        );
        assert!((surface.width() - strip.width()).abs() < 1.0);
        assert!(surface.bottom() <= panel.app.panel_screen_rects[&panel.id].bottom());
        assert!(panel.why().last_sheet_needs_scroll());
    }
}

#[test]
fn a_click_in_the_why_sheet_cannot_send_the_draft() {
    let mut panel = SheetPanel::new(380.0, PANEL_MIN_SIZE[1]);
    let send = panel.composer().last_send_button_screen_rect().expect("Send");
    let local_send = panel.composer().last_send_button_rect().expect("Send");
    panel.open();
    let sheet = panel.why().last_sheet_rect().expect("open sheet");
    assert!(sheet.contains(local_send.center()));
    panel.click(send.center());
    assert!(panel.why().is_open());
    assert_eq!(panel.composer().draft.text, "harbor");

    // The sheet cuts through the action row. Its exposed edge must not be a target.
    assert!(local_send.bottom() - 2.0 > sheet.bottom());
    panel.click(send.center_bottom() - vec2(0.0, 2.0));
    assert!(!panel.why().is_open());
    assert_eq!(panel.composer().draft.text, "harbor");
}

#[test]
fn opening_find_from_the_why_sheet_keeps_focus_in_find() {
    let mut panel = SheetPanel::new(936.0, 640.0);
    panel.open();
    panel.step(vec![Event::Key {
        key: Key::F,
        physical_key: Some(Key::F),
        pressed: true,
        repeat: false,
        modifiers: Modifiers::CTRL,
    }]);
    assert!(!panel.why().is_open());
    panel.step(vec![Event::Text("tide".into())]);
    assert_eq!(
        panel.app.panel_render_caches.conversation_finds[&panel.id].query(),
        "tide"
    );
    assert_eq!(panel.composer().draft.text, "harbor");
}

#[test]
fn why_sheet_scrolls_inside_the_body_and_returns_focus_on_close() {
    for (height, escape) in [(PANEL_MIN_SIZE[1], false), (260.0, false), (640.0, true)] {
        let mut panel = SheetPanel::new(380.0, height);
        panel
            .app
            .panel_render_caches
            .conversation_composers
            .get_mut(&panel.id)
            .expect("composer")
            .release_focus(&panel.ctx);
        panel.step(Vec::new());
        panel.open();
        let transcript = panel.app.panel_render_caches.conversation_views[&panel.id].scroll_offset_y();
        let strip = panel.why().last_strip_rect().expect("strip");
        let arrow = panel.why().last_chevron_rect().expect("up arrow");
        let sheet = panel.why().last_sheet_rect().expect("sheet");
        let offset = panel.why().last_strip_screen_rect().expect("strip").min - strip.min;
        assert!(sheet.contains_rect(panel.why().last_quote_box_rect().expect("short quote")));
        assert!(panel.last_row().bottom() > sheet.bottom());
        panel.scroll(sheet.center() + offset, -24.0);
        assert!(
            sheet.contains_rect(panel.last_row()),
            "height {height}, sheet {sheet:?}, row {:?}",
            panel.last_row()
        );
        assert_eq!(panel.why().last_chevron_rect(), Some(arrow));
        assert!(strip.contains_rect(arrow) && arrow.bottom() <= sheet.top());
        let after = panel.app.panel_render_caches.conversation_views[&panel.id].scroll_offset_y();
        assert!((after - transcript).abs() < 0.5);
        if escape {
            press_and_release(&panel.ctx, &mut panel.app, &mut panel.time, Key::Escape);
        } else {
            panel.click(arrow.center() + offset);
        }
        assert!(!panel.why().is_open());
        panel.step(vec![Event::Text(" lights".into())]);
        assert_eq!(panel.composer().draft.text, "harbor lights");
        assert!(panel.composer().has_focus(&panel.ctx));
    }
}

#[test]
fn a_scrolling_draft_cannot_take_the_wheel_or_hide_the_close_control() {
    let mut panel = SheetPanel::new(380.0, PANEL_MIN_SIZE[1]);
    panel
        .app
        .board
        .panel_mut(panel.id)
        .expect("panel")
        .set_conversation_text_size(ConversationTextSize::from_percent(200));
    panel.step(vec![Event::Paste("\nlights\nat\ndawn".into())]);
    panel.step(Vec::new());
    panel.open();
    let strip = panel.why().last_strip_rect().expect("strip");
    assert!((strip.height() - WHY_STRIP_HEIGHT).abs() < 0.5);
    let arrow = panel.why().last_chevron_rect().expect("close control");
    let offset = panel.why().last_strip_screen_rect().expect("strip").min - strip.min;
    let field = panel.composer().last_field_screen_rect().expect("field").center();
    let sheet = panel.why().last_sheet_rect().expect("sheet");
    assert!(sheet.translate(offset).contains(field));
    panel.scroll(field, -24.0);
    assert!(sheet.contains_rect(panel.last_row()));
    let bottom = panel.last_row().bottom();
    panel.scroll(field, 1.0);
    assert!(panel.last_row().bottom() > bottom);
    assert_eq!(panel.why().last_chevron_rect(), Some(arrow));
    panel.click(arrow.center() + offset);
    assert!(!panel.why().is_open());
    assert_eq!(panel.composer().draft.text, "harbor\nlights\nat\ndawn");
}
