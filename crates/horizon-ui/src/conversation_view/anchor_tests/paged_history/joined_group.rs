use super::{
    Block, BlockBody, BlockId, ConversationView, ConversationViewOptions, HistoryExtentInput, SteppedClock, Vec2,
    assert_exact_y, capture_default, find_text_y, make_doc, make_uniform_blocks, marker, test_ctx,
};
use horizon_conversation::ToolCall;

fn group(first_line: u64, calls: usize) -> Block {
    Block {
        id: BlockId::new(first_line),
        body: BlockBody::ToolRun(
            (0..calls)
                .map(|index| ToolCall {
                    name: "Read".to_owned(),
                    argument: format!("pier-{index}.txt"),
                    preview: Vec::new(),
                })
                .collect(),
        ),
    }
}

#[test]
fn older_page_completing_a_clipped_group_keeps_the_next_answer_at_its_pixel() {
    for more_above in [false, true] {
        check_page_join(more_above, false);
    }
}

#[test]
fn older_page_with_a_changed_next_answer_keeps_the_eviction_fallback() {
    check_page_join(false, true);
}

fn check_page_join(more_above: bool, change_answer: bool) {
    let ctx = test_ctx();
    let mut clock = SteppedClock::new();
    let size = Vec2::new(860.0, 620.0);
    let mut view = ConversationView::new(513);
    let mut blocks = vec![group(500, 38)];
    blocks.extend(make_uniform_blocks(538, 8, 1));
    let tail = make_doc(blocks, 1);
    let mut options = ConversationViewOptions {
        history_paging_supported: true,
        history: HistoryExtentInput {
            loaded_rows: 90,
            unloaded_older_rows: 500,
            has_more_above: true,
            loading_older: true,
            ..HistoryExtentInput::default()
        },
        ..ConversationViewOptions::default()
    };
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail, options);
    view.set_scroll_offset_y(view.top_reserve_height() - 112.0);
    let _ = capture_default(&ctx, &mut clock, size, &mut view, &tail, options);
    let before = capture_default(&ctx, &mut clock, size, &mut view, &tail, options);
    assert_eq!(before.output.first_visible_block, Some(BlockId::new(500)));
    assert!(before.output.request_older_history);
    let answer = marker(538);
    let y = find_text_y(&before.shapes, &answer).expect("answer after the partial group");
    let mut older = make_uniform_blocks(350, 91, 1);
    older.push(group(441, 97));
    if change_answer {
        older.extend(make_uniform_blocks(538, 1, 2));
    } else {
        older.push(tail.blocks[1].clone());
    }
    older.extend_from_slice(&tail.blocks[2..]);
    let complete = make_doc(older, 1);
    options.history = HistoryExtentInput {
        history_generation: 1,
        loaded_rows: 240,
        unloaded_older_rows: if more_above { 350 } else { 0 },
        has_more_above: more_above,
        loading_older: false,
    };
    for _ in 0..3 {
        let frame = capture_default(&ctx, &mut clock, size, &mut view, &complete, options);
        if change_answer {
            assert_eq!(frame.output.first_visible_block, Some(BlockId::new(350)));
        } else {
            let current = find_text_y(&frame.shapes, &answer).expect("visible answer after completing the group");
            assert_exact_y(current, y, "page completed the first group");
        }
    }
}
