use std::sync::Arc;

use egui::{Context, Event, PointerButton, RawInput, vec2};

use super::*;

fn current() -> ConversationDocument {
    ConversationDocument {
        has_conversation_form: true,
        revision: 1,
        queued_previews: vec![
            "Keep the chart.".into(),
            "Keep the chart.".into(),
            "Mark the gate.".into(),
        ],
        ..ConversationDocument::default()
    }
}

#[test]
fn pending_queue_uses_only_the_current_tail() {
    let tail = Arc::new(current());
    let older = Arc::new(ConversationDocument {
        queued_previews: vec!["Old text".into()],
        ..current()
    });
    let mut snapshot = RemoteConversationSnapshot {
        status: RemoteConversationStatus::Document(Arc::clone(&tail)),
        stream_epoch: 7,
        needs_resync: false,
        history_document: Some(Arc::clone(&older)),
        history_generation: 1,
        history_gap_start: None,
        has_more_above: true,
        unloaded_older_rows: 10,
        loaded_history_rows: 3,
        loading_older: true,
        full_generation: 1,
        approval_open: false,
        prompt_suggestion: None,
        unobserved_since: None,
    };
    let expected = ["Keep the chart.", "Keep the chart.", "Mark the gate."];
    assert_eq!(live_previews(&tail, true, false, None, 0), expected);
    assert_eq!(live_previews(&tail, true, true, Some(&snapshot), 7), expected);
    assert!(live_previews(&tail, false, false, None, 0).is_empty());
    assert!(live_previews(&tail, true, true, None, 7).is_empty());
    assert!(live_previews(&tail, true, true, Some(&snapshot), 8).is_empty());
    assert!(live_previews(&older, true, true, Some(&snapshot), 7).is_empty());
    snapshot.needs_resync = true;
    assert!(live_previews(&tail, true, true, Some(&snapshot), 7).is_empty());
    snapshot.needs_resync = false;
    snapshot.status = RemoteConversationStatus::Loading;
    assert!(live_previews(&tail, true, true, Some(&snapshot), 7).is_empty());
}

#[test]
fn pending_queue_clicks_stay_in_the_panel_and_release_space_when_empty() {
    for width in [190.0, 420.0, 1420.0] {
        let ctx = Context::default();
        let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(width, 420.0));
        let columns = ViewColumns::for_view(width, 1.0);
        let x = columns.column_left + 40.0;
        let y = screen.bottom() - 12.0;
        let frame = |items: &[String], interactive: bool, press: Option<bool>| {
            let mut input = RawInput {
                screen_rect: Some(screen),
                ..RawInput::default()
            };
            if let Some(pressed) = press {
                let pos = pos2(x, y);
                input.events.push(Event::PointerMoved(pos));
                input.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                });
            }
            let mut remaining = screen;
            let mut out = ctx.run_ui(input, |ui| {
                remaining = show(ui, Id::unique("one_panel"), screen, &columns, items, interactive);
            });
            out.textures_delta.clear();
            assert!(out.platform_output.commands.is_empty());
            remaining
        };
        let items = current().queued_previews;
        let closed = frame(&items, true, None);
        assert!(closed.bottom() < screen.bottom());
        assert_eq!(closed.width(), screen.width());
        for active in [false, true] {
            frame(&items, active, None);
            frame(&items, active, Some(true));
            frame(&items, active, Some(false));
            let list = frame(&items, active, None);
            assert_eq!(list.bottom() < closed.bottom(), active);
        }
        let many = vec!["https://example.invalid/shore ".repeat(20); 32];
        frame(&many, true, None);
        let bounded = frame(&many, true, None);
        assert!(bounded.height() >= screen.height() / 2.0);
        assert_eq!(frame(&[], true, None), screen);
        assert_eq!(frame(&items, true, None), closed);
    }
}

fn run_clamped_pending_frame(
    ctx: &Context,
    screen: Rect,
    columns: &ViewColumns,
    items: &[String],
    removable_ids: &[Option<u64>],
    events: Vec<Event>,
) -> (egui::FullOutput, Option<u64>) {
    let mut removed = None;
    let mut out = ctx.run_ui(
        RawInput {
            screen_rect: Some(screen),
            events,
            ..RawInput::default()
        },
        |ui| {
            let _ = show_with_remove(
                ui,
                Id::unique("clamped_panel"),
                screen,
                columns,
                items,
                true,
                removable_ids,
                &mut removed,
            );
        },
    );
    out.textures_delta.clear();
    (out, removed)
}

fn primary_click_events(pos: egui::Pos2, pressed: bool) -> Vec<Event> {
    vec![
        Event::PointerMoved(pos),
        Event::PointerButton {
            pos,
            button: PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        },
    ]
}

#[test]
fn clamped_terminal_and_home_rows_never_put_remove_button_on_terminal_rows() {
    let ctx = Context::default();
    let screen = Rect::from_min_size(egui::Pos2::ZERO, vec2(820.0, 560.0));
    let columns = ViewColumns::for_view(820.0, 1.0);
    let items: Vec<String> = std::iter::once("T1 terminal steering".to_owned())
        .chain((1..=15).map(|n| format!("H{n} home queued")))
        .collect();
    let removable_ids: Vec<Option<u64>> = std::iter::once(None).chain((101..=115).map(Some)).collect();

    let header_pos = pos2(columns.column_left + 40.0, screen.bottom() - 12.0);
    for events in [
        vec![],
        primary_click_events(header_pos, true),
        primary_click_events(header_pos, false),
    ] {
        let _ = run_clamped_pending_frame(&ctx, screen, &columns, &items, &removable_ids, events);
    }

    let (expanded, _) = run_clamped_pending_frame(&ctx, screen, &columns, &items, &removable_ids, vec![]);
    let mut t1_y = None;
    let mut h1_y = None;
    let mut cross_rects = Vec::new();
    for clipped in &expanded.shapes {
        if let egui::Shape::Text(t) = &clipped.shape {
            let s = t.galley.text();
            if s.contains("T1 terminal steering") {
                t1_y = Some(t.visual_bounding_rect().center().y);
            } else if s.contains("H1 home queued") {
                h1_y = Some(t.visual_bounding_rect().center().y);
            } else if s == "×" {
                cross_rects.push(t.visual_bounding_rect());
            }
        }
    }
    let t1_y = t1_y.expect("T1 row drawn");
    let h1_y = h1_y.expect("H1 row drawn");
    assert!(
        !cross_rects.iter().any(|r| (r.center().y - t1_y).abs() < 6.0),
        "terminal row T1 must not have a × button: {cross_rects:?}"
    );
    let first_cross = cross_rects
        .iter()
        .find(|r| (r.center().y - h1_y).abs() < 6.0)
        .expect("H1 row must have a × button")
        .center();

    let _ = run_clamped_pending_frame(
        &ctx,
        screen,
        &columns,
        &items,
        &removable_ids,
        primary_click_events(first_cross, true),
    );
    let (_, click_removed) = run_clamped_pending_frame(
        &ctx,
        screen,
        &columns,
        &items,
        &removable_ids,
        primary_click_events(first_cross, false),
    );
    assert_eq!(click_removed, Some(101), "first × must remove H1 (id 101), never T1");
}
