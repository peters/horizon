use super::*;

#[test]
fn show_row_renders_quietly_before_lane_row_copies_drawn_text_and_keeps_invalid_raw() {
    let _guard = with_theme(ResolvedTheme::Dark);
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(740.0, 500.0);
    let opts = ConversationViewOptions::default();

    let raw_show = "[show demo] Login walkthrough | film: demo.mp4 | says: Ready.";
    let raw_lane = "[lane demo] working | 1 done";
    let bad_show = "[show demo] Broken | film: a.mp4 | pictures";
    let expected = "Shows Login walkthrough film";

    let doc = make_doc(
        vec![agent_para_block(1, &["Recorded clip.", raw_show, bad_show, raw_lane])],
        1,
    );
    let mut view = ConversationView::new(4130);
    let (full, _) = run_events_frame(&ctx, &mut clock, size, Vec::new(), &mut view, &doc, opts);

    let row_rect = find_text_rect(&full.shapes, expected).expect("painted show row rect");
    assert!(
        find_text_rect(&full.shapes, raw_show).is_none(),
        "raw show syntax must not be painted when lane_rows is enabled"
    );
    assert!(
        find_text_rect(&full.shapes, bad_show).is_some(),
        "invalid show line with two kinds stays normal text"
    );

    // Drag-selecting across the show row copies its drawn text.
    let y = row_rect.center().y;
    let start = pos2(row_rect.min.x + 1.0, y);
    let end = pos2(row_rect.max.x - 1.0, y);
    let _ = run_events_frame(
        &ctx,
        &mut clock,
        size,
        vec![egui::Event::PointerMoved(start), primary_button(start, true)],
        &mut view,
        &doc,
        opts,
    );
    let _ = run_events_frame(
        &ctx,
        &mut clock,
        size,
        vec![egui::Event::PointerMoved(end)],
        &mut view,
        &doc,
        opts,
    );
    let _ = run_events_frame(
        &ctx,
        &mut clock,
        size,
        vec![primary_button(end, false)],
        &mut view,
        &doc,
        opts,
    );
    let (copy_out, _) = run_events_frame(&ctx, &mut clock, size, vec![egui::Event::Copy], &mut view, &doc, opts);
    let copied: Vec<String> = copy_out
        .platform_output
        .commands
        .into_iter()
        .filter_map(|cmd| match cmd {
            egui::OutputCommand::CopyText(text) => Some(text),
            _ => None,
        })
        .collect();
    assert_eq!(copied, vec![expected.to_owned()]);
}
