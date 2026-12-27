//! The same words can arrive as an answer and then as a marked session boundary.

use std::time::{Duration, Instant};

use horizon_core::sync::RemoteConversationStatus;

use super::restart::{snapshot, step_until, view, wheel};
use super::{configure_fonts, raw_input, setup_away_with_replay, step_panels_only, text_shapes};

#[test]
fn sync_conversation_divider_renders_on_a_mirrored_panel() {
    let mut fx = setup_away_with_replay(
        "❯ Repeat the label\r\n\r\n● Conversation cleared\r\n\r\n"
            .as_bytes()
            .to_vec(),
    );
    fx.app.board.panel_mut(fx.mirror_id).expect("panel").layout.size = [1700.0, 620.0];
    let before = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let texts = text_shapes(&before);
    let answer = texts
        .iter()
        .find(|t| t.galley.text() == "Conversation cleared")
        .expect("ordinary answer");
    let column = fx.app.panel_render_caches.conversation_views[&fx.mirror_id]
        .last_layout()
        .column_rect
        .expect("column");
    assert!((answer.pos.x - column.left()).abs() < 1.0);

    // Horizon writes this row at a real clear. The same words of the agent have no mark.
    fx.src_term
        .write_input(format!("{}\r\n", fx.src_term.clear_row_for_test()).as_bytes());
    fx.src_term.write_input(
        concat!(
            "\x1b[38;5;209m ▐▛███▛█   Claude Code v2.1.99\r\n",
            "▝▜██████▀  Opus 5.5 · Claude Max\r\n",
            " ▝▝   ▝▝   Orchard\x1b[0m\r\n\r\n",
            "❯ Check\r\n\r\n● Ready\r\n",
        )
        .as_bytes(),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    let after = loop {
        let out = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        if text_shapes(&out).iter().any(|t| t.galley.text() == "Ready") {
            break out;
        }
        assert!(Instant::now() < deadline, "wait for the new answer on the mirror");
        std::thread::sleep(Duration::from_millis(15));
    };
    let snap = fx
        .app
        .sync
        .subscriber()
        .expect("subscriber")
        .remote_conversation("home-paging", "p-mirror-1")
        .expect("mirror");
    let RemoteConversationStatus::Document(doc) = snap.status else {
        panic!("missing document");
    };
    assert!(doc.has_clear_divider());
    assert!(!snap.has_more_above);

    let texts = text_shapes(&after);
    let labels: Vec<_> = texts
        .iter()
        .filter(|t| t.galley.text() == "Conversation cleared")
        .collect();
    assert_eq!(labels.len(), 2, "the old answer stays above the line");
    let (answer, label) = (labels[0], labels[1]);
    assert!((answer.pos.x - column.left()).abs() < 1.0);
    assert!(answer.pos.y < label.pos.y);
    let center = label.pos.x + label.galley.size().x * 0.5;
    assert!(
        (center - column.center().x).abs() < 1.0,
        "divider at {center}, column {column:?}"
    );
    assert!(label.galley.job.sections.iter().all(|s| !s.format.italics));
    assert!(texts.iter().any(|t| t.galley.text() == "Turns"));
    assert!(
        texts
            .iter()
            .any(|t| t.pos.x < column.left() && t.galley.text() == "Check")
    );
    assert!(
        texts
            .iter()
            .any(|t| t.pos.y < label.pos.y && t.galley.text().contains("Repeat the label")),
        "the turn above the line stays on the mirror"
    );
    assert!(answer.opacity_factor < 0.9, "the mirror dims the text above the line");
    assert!((label.opacity_factor - 1.0).abs() < f32::EPSILON);
    assert!(
        texts
            .iter()
            .any(|t| t.pos.y > label.pos.y && t.galley.text() == "The agent no longer sees the messages above")
    );
}

#[test]
fn sync_a_clear_on_the_home_does_not_move_a_reader_higher_up() {
    let replay = (1..=40)
        .map(|turn| format!("❯ Buoy question {turn:02}\r\n\r\n● Buoy answer {turn:02}\r\n\r\n"))
        .collect::<Vec<_>>()
        .concat();
    let mut fx = setup_away_with_replay(replay.into_bytes());
    let limit = Duration::from_secs(10);
    let _ = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    wheel(&mut fx, 300.0, 2);
    assert!(step_until(&mut fx, limit, |fx| {
        !fx.ctx.input(egui::InputState::is_scrolling) && !view(fx).is_following_tail()
    }));
    let before = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
    let middle = view(&fx).last_scroll_rect().center().y;
    let (words, y) = text_shapes(&before)
        .into_iter()
        .filter(|t| t.galley.text().starts_with("Buoy answer") && t.pos.y > middle)
        .map(|t| (t.galley.text().to_owned(), t.pos.y))
        .next()
        .expect("an answer in view");

    fx.src_term
        .write_input(format!("{}\r\n", fx.src_term.clear_row_for_test()).as_bytes());
    fx.src_term.write_input(
        concat!(
            "\x1b[38;5;209m ▐▛███▛█   Claude Code v2.1.99\r\n",
            "▝▜██████▀  Opus 5.5 · Claude Max\r\n",
            " ▝▝   ▝▝   Orchard\x1b[0m\r\n\r\n",
            "❯ Check\r\n\r\n● Ready\r\n",
        )
        .as_bytes(),
    );
    let deadline = Instant::now() + limit;
    let mut frames_after = 0;
    while frames_after < 10 {
        assert!(Instant::now() < deadline, "wait for the clear on the mirror");
        let frame = step_panels_only(&fx.ctx, &mut fx.app, &mut fx.clock, Vec::new());
        let texts = text_shapes(&frame);
        let answer = texts
            .iter()
            .find(|t| t.galley.text() == words)
            .expect("the same answer");
        assert!(
            (answer.pos.y - y).abs() < 0.01,
            "{words} moved from {y} to {}",
            answer.pos.y
        );
        assert!(!view(&fx).is_following_tail());
        if matches!(snapshot(&fx).status, RemoteConversationStatus::Document(doc) if doc.has_clear_divider()) {
            frames_after += usize::from(answer.opacity_factor < 0.9);
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
fn sync_conversation_divider_wraps_the_whole_label_at_the_byte_limit() {
    use crate::conversation_view::{ConversationView, ConversationViewOptions};
    use horizon_conversation::{Block, BlockBody, BlockId, ConversationDocumentBuilder, DocumentLimits};

    let label = "W".repeat(DocumentLimits::MAX_STATUS_BYTES);
    let mut document = ConversationDocumentBuilder::new(1);
    document
        .push_block(Block {
            id: BlockId::new(1),
            body: BlockBody::Divider(label.clone()),
        })
        .expect("maximum valid label");
    let doc = document.build();
    let ctx = egui::Context::default();
    ctx.set_fonts(configure_fonts());
    let mut view = ConversationView::new(1);
    let mut output = ctx.run_ui(raw_input([320.0, 480.0], None), |ui| {
        let _ = view.show(ui, &doc, ConversationViewOptions::default());
    });
    output.textures_delta.clear();
    let text = text_shapes(&output)
        .into_iter()
        .find(|t| t.galley.text() == label)
        .expect("complete label");
    assert!(text.galley.rows.len() > 1);
    assert!(!text.galley.elided);
    assert!(text.galley.size().x <= 320.0);
}
