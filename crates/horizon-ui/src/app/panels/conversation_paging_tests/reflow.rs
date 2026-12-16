use super::*;
use horizon_conversation::BlockBody;
use horizon_core::ReadingTarget;

fn reading(panel: &Panel) -> ReadingTarget {
    let source = panel.conversation();
    let document = source
        .history_view()
        .map(|view| view.document)
        .or_else(|| source.current())
        .expect("rendered document");
    panel
        .conversation_reading_position()
        .and_then(|position| position.resolve(&document))
        .expect("visible message")
}

fn check_position(load_older_page: bool) {
    let (_temp, ctx, mut app, id) = setup_paged_app(300, 140);
    let mut clock = 1.0;
    app.board.panel_mut(id).expect("panel").layout.size = [1180.0, 620.0];
    settle_paged_app(&ctx, &mut app, id, &mut clock);
    if load_older_page {
        scroll_to_top_and_wait_for_all_pages(&ctx, &mut app, id, &mut clock, 1);
        settle_paged_app(&ctx, &mut app, id, &mut clock);
    }

    let source = app.board.panel(id).expect("panel").conversation();
    let tail = source.loaded_page_ranges().last().expect("tail");
    let document = source
        .history_view()
        .map(|view| view.document)
        .or_else(|| source.current())
        .expect("document");
    let block = document
        .blocks
        .iter()
        .find(|b| {
            let line = b.id.line();
            matches!(b.body, BlockBody::Agent(_))
                && if load_older_page {
                    line > 150 && line + 200 < tail.start_line
                } else {
                    line > tail.start_line + 100 && line + 100 < tail.end_line
                }
        })
        .expect("reply away from both ends")
        .id;
    app.panel_render_caches
        .conversation_views
        .get_mut(&id)
        .expect("view")
        .restore_reading_position(block, 0.45);
    settle_paged_app(&ctx, &mut app, id, &mut clock);
    let panel = app.board.panel(id).expect("panel");
    let before = reading(panel);
    assert_eq!(before.block_id, block);
    assert!((before.fraction - 0.45).abs() < 0.02, "{before:?}");

    let generation = panel.conversation().history_generation();
    app.board.panel_mut(id).expect("panel").layout.size = [1040.0, 620.0];
    let _ = step_app_frame(&ctx, &mut app, &mut clock, Vec::new());
    std::thread::sleep(CONVERSATION_MIN_BUILD_INTERVAL + Duration::from_millis(20));
    wait_for_preserved_reflow_restore(&ctx, &mut app, id, &mut clock, generation);
    settle_paged_app(&ctx, &mut app, id, &mut clock);
    let panel = app.board.panel(id).expect("panel");
    if load_older_page {
        assert!(panel.conversation().has_older_history_loaded());
    }
    let after = reading(panel);
    assert_eq!(before.block_id, after.block_id);
    assert!(
        (before.fraction - after.fraction).abs() < 0.02,
        "{before:?} -> {after:?}"
    );
}

#[test]
fn keep_part_of_reply_after_width_reflow() {
    check_position(false);
}

#[test]
fn keep_part_of_reply_after_width_reflow_reloads_older_page() {
    check_position(true);
}
