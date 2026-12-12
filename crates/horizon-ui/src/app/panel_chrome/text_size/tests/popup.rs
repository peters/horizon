use egui::{
    CentralPanel, Context, Event, FullOutput, Key, Modifiers, MouseWheelSource, MouseWheelUnit, Popup, RawInput, Rect,
    Shape, TouchPhase, pos2, vec2,
};
use horizon_core::{ConversationTextSize, PanelId};

use super::super::{OpenTextSizeMenu, TextSizeToolInput, show_text_size_tool};

struct Menu {
    ctx: Context,
    window: Rect,
    tool: TextSizeToolInput,
    open: Option<OpenTextSizeMenu>,
}

impl Menu {
    fn new(panel_rect: Rect, rect: Rect) -> Self {
        Self {
            ctx: Context::default(),
            window: Rect::from_min_size(pos2(0.0, 0.0), vec2(1400.0, 1000.0)),
            tool: TextSizeToolInput {
                panel_id: PanelId(42),
                rect,
                panel_rect,
                view_width: panel_rect.width() - 16.0,
                show_word: panel_rect.width() >= 420.0,
                current: ConversationTextSize::AUTO,
                boost: 1.0,
                interactive: true,
            },
            open: None,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> (Option<Rect>, FullOutput) {
        let input = RawInput {
            screen_rect: Some(self.window),
            events,
            ..Default::default()
        };
        let mut rect = None;
        let mut output = self.ctx.run_ui(input, |ui| {
            CentralPanel::default().show(ui, |ui| {
                let id = ui.make_persistent_id(("panel_text_size_menu", self.tool.panel_id.0));
                if self.open.is_none() {
                    Popup::open_id(ui.ctx(), id);
                }
                let _ = show_text_size_tool(ui, self.tool, &mut self.open);
                rect = ui.ctx().memory(|memory| memory.area_rect(id));
            });
        });
        output.textures_delta.clear();
        (rect, output)
    }

    fn show(&mut self) -> (Rect, FullOutput) {
        let _ = self.frame(vec![]); // Initial sizing pass.
        let (rect, output) = self.frame(vec![]);
        (rect.expect("open text size menu"), output)
    }
}

pub(super) fn render_open_menu_outer_rect(panel: Rect, tool: Rect) -> Rect {
    Menu::new(panel, tool).show().0
}

fn text_in_view(output: &FullOutput, menu: Rect, label: &str) -> bool {
    output.shapes.iter().any(|clipped| {
        let Shape::Text(text) = &clipped.shape else {
            return false;
        };
        text.galley.text() == label
            && menu
                .intersect(clipped.clip_rect)
                .contains_rect(text.visual_bounding_rect())
    })
}

#[test]
fn text_size_menu_fits_below_then_above_with_window_margins() {
    let panel = Rect::from_min_size(pos2(-220.0, 70.0), vec2(520.0, 220.0));
    let tool = Rect::from_min_size(pos2(50.0, 120.0), vec2(56.0, 24.0));
    let below = render_open_menu_outer_rect(panel, tool);
    assert_eq!(below.left_top(), pos2(8.0, tool.bottom() + 4.0));
    let shift = vec2(1300.0, 690.0);
    let above = render_open_menu_outer_rect(panel.translate(shift), tool.translate(shift));
    assert_eq!(above.size(), below.size());
    assert_eq!(above.right_bottom(), pos2(1392.0, tool.top() + shift.y - 4.0));
}

#[test]
fn text_size_menu_counts_wrapped_help_at_the_exact_fit_boundary() {
    let tool = Rect::from_min_size(pos2(370.0, 480.0), vec2(30.0, 24.0));
    let panel = Rect::from_min_size(pos2(250.0, 430.0), vec2(160.0, 110.0));
    let full = render_open_menu_outer_rect(panel, tool);
    let mut menu = Menu::new(panel, tool);
    menu.window.max.y = tool.bottom() + 4.0 + full.height() + 8.0;
    let (exact, output) = menu.show();
    assert_eq!(exact, full);
    assert!(text_in_view(&output, exact, super::super::MENU_HELP_TEXT));

    menu.window.max.y -= 1.0;
    let (above, output) = menu.show();
    assert_eq!(above.size(), full.size());
    assert_eq!(above.bottom(), tool.top() - 4.0);
    assert!(text_in_view(&output, above, super::super::MENU_HELP_TEXT));
}

#[test]
fn short_text_size_menu_scrolls_on_the_larger_side() {
    for (tool_y, top, bottom) in [(144.0, 172.0, 392.0), (232.0, 8.0, 228.0)] {
        let panel = Rect::from_min_size(pos2(80.0, tool_y - 50.0), vec2(520.0, 220.0));
        let tool = Rect::from_min_size(pos2(400.0, tool_y), vec2(56.0, 24.0));
        let mut menu = Menu::new(panel, tool);
        menu.window.max.y = 400.0;
        menu.tool.current = ConversationTextSize::from_percent(200);
        let (rect, output) = menu.show();
        assert_eq!(rect.y_range(), egui::Rangef::new(top, bottom));
        assert!(text_in_view(&output, rect, "200 %"));
        assert!(!text_in_view(&output, rect, "80 %"));
        let _ = menu.frame(vec![
            Event::PointerMoved(rect.center()),
            Event::MouseWheel {
                source: MouseWheelSource::Unknown,
                unit: MouseWheelUnit::Point,
                delta: vec2(0.0, 240.0),
                phase: TouchPhase::Move,
                modifiers: Modifiers::NONE,
            },
        ]);
        let (after, output) = menu.show();
        assert_eq!(rect, after);
        assert!(text_in_view(&output, after, "80 %"));
        assert!(!text_in_view(&output, after, "200 %"));

        // A previous scroll offset must not hide the current choice on reopen.
        let _ = menu.frame(vec![
            Event::PointerMoved(tool.center()),
            Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Modifiers::NONE,
            },
        ]);
        assert!(menu.open.is_none());
        let (reopened, output) = menu.show();
        assert!(text_in_view(&output, reopened, "200 %"));
    }
}
