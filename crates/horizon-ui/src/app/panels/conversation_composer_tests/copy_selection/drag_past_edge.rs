//! A selection drag past the edge of the transcript scrolls it (CONV-261).

use std::fmt::Write as _;

use egui::{Event, Pos2};
use horizon_core::{PanelId, PanelKind};

use super::super::{HorizonApp, add_capturing_panel, app_with_flag, frame, wait_for_doc};
use super::{copied_text, find_clipped_text, has_selected_text, platform_copy_events, pointer_button};

const PARAGRAPHS: usize = 60;
const START: f32 = 900.0;

fn paragraph(n: usize) -> String {
    format!("Paragraph {n:03} names buoy {n:03} of the harbour.")
}

struct Drag {
    _tmp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    panel_id: PanelId,
    /// Paragraph below the press.
    first: usize,
    clip: egui::Rect,
    pointer: Pos2,
}

impl Drag {
    /// A press on a paragraph in the middle of the view and a drag to a place near the edge.
    fn new() -> Self {
        let (tmp, ctx, mut app) = app_with_flag(true);
        app.minimap_visible = false;
        let mut replay = "\u{276f} List the harbour buoys.\r\n\r\n\u{23fa} The list follows.\r\n\r\n".to_owned();
        for n in 1..=PARAGRAPHS {
            let _ = write!(replay, "  {}\r\n\r\n", paragraph(n));
        }
        let (panel_id, _writes) = add_capturing_panel(
            &mut app,
            PanelKind::Claude,
            replay.as_bytes(),
            [40.0, 40.0],
            [820.0, 560.0],
        );
        let _ = wait_for_doc(&ctx, &mut app, panel_id);
        app.panel_render_caches
            .conversation_views
            .get_mut(&panel_id)
            .expect("view")
            .set_scroll_offset_y(START);
        let _ = frame(&ctx, &mut app, Vec::new());
        let output = frame(&ctx, &mut app, Vec::new());
        let (first, row, clip) = (1..=PARAGRAPHS)
            .filter_map(|n| find_clipped_text(&output, &paragraph(n)).map(|(rect, clip)| (n, rect, clip)))
            .find(|(_, rect, clip)| rect.top() > clip.center().y - 40.0)
            .expect("a paragraph in the middle");
        let from = Pos2::new(row.left() + 4.0, row.center().y);
        let press = vec![Event::PointerMoved(from), pointer_button(from, true)];
        let _ = frame(&ctx, &mut app, press);
        let mut drag = Self {
            _tmp: tmp,
            ctx,
            app,
            panel_id,
            first,
            clip,
            pointer: from,
        };
        drag.move_to(row.center().y + 1.0, 40.0);
        drag
    }

    fn move_to(&mut self, y: f32, dx: f32) {
        self.pointer = Pos2::new(self.pointer.x + dx, y);
        let _ = frame(&self.ctx, &mut self.app, vec![Event::PointerMoved(self.pointer)]);
    }

    fn hold(&mut self, frames: usize) -> egui::FullOutput {
        for _ in 1..frames {
            let _ = frame(&self.ctx, &mut self.app, Vec::new());
        }
        frame(&self.ctx, &mut self.app, Vec::new())
    }

    fn offset(&self) -> f32 {
        self.app.panel_render_caches.conversation_views[&self.panel_id].scroll_offset_y()
    }

    fn release_and_copy(&mut self) -> String {
        let release = vec![pointer_button(self.pointer, false)];
        let _ = frame(&self.ctx, &mut self.app, release);
        let copy = platform_copy_events(&self.ctx);
        copied_text(&frame(&self.ctx, &mut self.app, copy))
    }
}

#[test]
fn a_drag_below_the_transcript_scrolls_down_and_selects_what_it_passes() {
    let mut drag = Drag::new();
    drag.move_to(drag.clip.bottom() + 30.0, 0.0);
    assert!(has_selected_text(&drag.ctx), "the drag selects transcript text");
    let before = drag.offset();
    let _ = drag.hold(20);
    let moved = drag.offset() - before;
    assert!(moved > 100.0, "the transcript moved {moved} points");

    let copied = drag.release_and_copy();
    assert!(!copied.contains(&paragraph(drag.first - 1)), "{copied}");
    let whole = (drag.first + 1..=drag.first + 8)
        .map(paragraph)
        .collect::<Vec<_>>()
        .join("\n\n");
    assert!(copied.contains(&whole), "{copied}");
}

#[test]
fn a_drag_above_the_transcript_scrolls_up_to_the_start_and_rests_there() {
    let mut drag = Drag::new();
    drag.move_to(drag.clip.top() - 30.0, 0.0);
    let before = drag.offset();
    let _ = drag.hold(5);
    assert!(drag.offset() < before - 40.0, "{} to {}", before, drag.offset());
    let _ = drag.hold(120);
    assert!(drag.offset() <= 1.0, "the start is in view");

    let copied = drag.release_and_copy();
    let whole = (1..drag.first).map(paragraph).collect::<Vec<_>>().join("\n\n");
    assert!(copied.contains(&whole), "{copied}");
}

#[test]
fn a_pointer_further_from_the_edge_scrolls_faster_up_to_a_limit() {
    let moved = |distance: f32| {
        let mut drag = Drag::new();
        drag.move_to(drag.clip.top() - distance, 0.0);
        let before = drag.offset();
        let _ = drag.hold(3);
        before - drag.offset()
    };
    let (near, far, limit) = (moved(4.0), moved(60.0), moved(4000.0));
    assert!(near > 20.0 && far > near * 2.0, "{near} and {far}");
    assert!(limit <= near * 5.0 + 3.0, "{near} and {limit}");
}

#[test]
fn a_drag_that_comes_back_into_the_transcript_stops_the_scroll() {
    let mut drag = Drag::new();
    drag.move_to(drag.clip.bottom() + 30.0, 0.0);
    let _ = drag.hold(5);
    drag.move_to(drag.clip.center().y, 0.0);
    let _ = drag.hold(2);
    let before = drag.offset();
    let _ = drag.hold(10);
    assert!((drag.offset() - before).abs() < 0.01);
}

#[test]
fn a_drag_below_the_end_shows_the_new_text_and_rests_there() {
    let mut drag = Drag::new();
    drag.move_to(drag.clip.bottom() + 90.0, 0.0);
    let _ = drag.hold(240);
    let end = drag.offset();
    let output = drag.hold(10);
    assert!((drag.offset() - end).abs() < 0.01);
    assert!(find_clipped_text(&output, &paragraph(PARAGRAPHS)).is_some());

    let copied = drag.release_and_copy();
    let whole = (drag.first + 1..PARAGRAPHS)
        .map(paragraph)
        .collect::<Vec<_>>()
        .join("\n\n");
    assert!(copied.contains(&whole), "{copied}");
}
