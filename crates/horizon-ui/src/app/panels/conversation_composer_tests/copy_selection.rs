//! The copy shortcut and a transcript selection while the composer field has
//! keyboard focus (CONV-20, CONV-29, CONV-257).

mod drag_past_edge;
mod scrolled_away;

use egui::{Event, Modifiers, PointerButton, Pos2};
use horizon_core::{PanelKind, PanelView};

use super::{
    IDLE_CLAUDE_TRANSCRIPT, add_capturing_panel, app_with_flag, find_text_rect, frame, take_writes, wait_for_doc,
};
use crate::conversation_composer::copy_event_forwards_ctrl_c;
use crate::conversation_view::selection::has_selected_text;

fn platform_copy_events(ctx: &egui::Context) -> Vec<Event> {
    let modifiers = if copy_event_forwards_ctrl_c(ctx.os()) {
        Modifiers::CTRL
    } else {
        Modifiers::MAC_CMD | Modifiers::COMMAND
    };
    vec![Event::ModifiersChanged(modifiers), Event::Copy]
}

fn pointer_button(pos: Pos2, pressed: bool) -> Event {
    Event::PointerButton {
        pos,
        button: PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    }
}

/// The rectangle of a painted text and its clip rectangle, both on the screen.
fn find_clipped_text(output: &egui::FullOutput, needle: &str) -> Option<(egui::Rect, egui::Rect)> {
    output.shapes.iter().find_map(|clipped| match &clipped.shape {
        egui::Shape::Text(text) if text.galley.text().contains(needle) => {
            Some((text.visual_bounding_rect(), clipped.clip_rect))
        }
        _ => None,
    })
}

/// The text that a frame gives to the clipboard.
fn copied_text(output: &egui::FullOutput) -> String {
    let commands = output.platform_output.commands.iter();
    commands
        .filter_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[test]
fn copy_shortcut_copies_transcript_selection_and_writes_nothing_while_composer_has_focus() {
    let (_tmp, ctx, mut app) = app_with_flag(true);
    app.minimap_visible = false;
    let (panel_id, writes) = add_capturing_panel(
        &mut app,
        PanelKind::Claude,
        IDLE_CLAUDE_TRANSCRIPT,
        [40.0, 40.0],
        [820.0, 560.0],
    );
    let _ = wait_for_doc(&ctx, &mut app, panel_id);
    app.sync_composer_focus_for_view(&ctx, panel_id, PanelView::Conversation);
    let _ = frame(&ctx, &mut app, Vec::new());
    let output = frame(&ctx, &mut app, Vec::new());
    let _ = take_writes(&writes);
    assert!(
        app.panel_render_caches.conversation_composers[&panel_id].has_focus(&ctx),
        "the empty composer field must hold keyboard focus before the drag"
    );

    // Drag across the agent answer without a click in the transcript first.
    let prose = find_text_rect(&output, "Oslo tide table").expect("agent answer is painted");
    let start = Pos2::new(prose.left() + 4.0, prose.center().y);
    let end = Pos2::new(prose.right() - 4.0, prose.center().y);
    let _ = frame(
        &ctx,
        &mut app,
        vec![Event::PointerMoved(start), pointer_button(start, true)],
    );
    let _ = frame(&ctx, &mut app, vec![Event::PointerMoved(end)]);
    let _ = frame(&ctx, &mut app, vec![pointer_button(end, false)]);
    assert!(has_selected_text(&ctx), "the drag must select transcript text");
    assert!(
        app.panel_render_caches.conversation_composers[&panel_id].has_focus(&ctx),
        "the drag must leave keyboard focus in the composer field"
    );
    let _ = take_writes(&writes);

    let copy_events = platform_copy_events(&ctx);
    let copy_output = frame(&ctx, &mut app, copy_events);
    let written = take_writes(&writes);
    let copied = copied_text(&copy_output);
    assert!(
        written.is_empty(),
        "copy with a transcript selection must write 0 bytes to the agent, wrote {written:?}"
    );
    assert!(
        copied.contains("tide table"),
        "copy with a transcript selection must copy the selected text, copied {copied:?}"
    );
}
