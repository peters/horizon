use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use horizon_conversation::reader::input_field::AgentModeLabel;

use super::super::paging::step_update_and_settle;
use super::super::{feed_lines, make_mirror_terminal};
use super::{ConversationSource, ConversationWorker, PanelId, PanelKind};
use crate::terminal::Terminal;

const AUTO: &str = "  \x1b[38;2;255;193;7m⏵⏵ auto mode on\x1b[38;2;153;153;153m (shift+tab to cycle)\x1b[0m";
const PLAN: &str = "  \x1b[38;2;72;150;140m⏸ plan mode on\x1b[38;2;153;153;153m (shift+tab to cycle)\x1b[0m";

fn draw(terminal: &Terminal, footer: &str) {
    let border = format!("\x1b[38;2;136;136;136m{}\x1b[0m", "─".repeat(80));
    feed_lines(
        terminal,
        &[
            "❯ Read.",
            "",
            "⏺ High tide.",
            "",
            &border,
            "\x1b[38;2;153;153;153m❯\u{a0}\x1b[0mUnsent note\x1b[7m \x1b[0m",
            &border,
            footer,
        ],
    );
}

#[test]
fn a_mode_change_alone_repaints_and_leaves_the_message_and_draft_untouched() {
    let worker = ConversationWorker::new();
    let terminal = make_mirror_terminal(24, 80, 256);
    let count = Arc::new(AtomicUsize::new(0));
    let calls = Arc::clone(&count);
    let mut source = ConversationSource::new(PanelId(183), PanelKind::Claude).with_repaint_hook(Arc::new(move || {
        calls.fetch_add(1, Ordering::Relaxed);
    }));
    let mut clock = Instant::now();
    draw(&terminal, AUTO);
    step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
    assert_eq!(source.observed_mode_label(&terminal), Some(AgentModeLabel::Auto));
    let initial = source.current().expect("message");
    for (row, mode) in [(PLAN, Some(AgentModeLabel::Plan)), ("  ⏸ plan mode o", None)] {
        let before = count.load(Ordering::Relaxed);
        terminal.feed_test_bytes(format!("\r\x1b[2K{row}").as_bytes());
        assert_eq!(source.observed_mode_label(&terminal), None);
        source.update_at(&terminal, &worker, true, true, clock);
        assert_eq!(source.observed_mode_label(&terminal), None);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        assert_eq!(source.observed_mode_label(&terminal), mode);
        assert_eq!(source.input_field().text(), Some("Unsent note"));
        assert_eq!(source.current().as_deref(), Some(initial.as_ref()));
        assert!(count.load(Ordering::Relaxed) > before);
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}

#[test]
fn labels_do_not_cross_the_live_screen_or_the_lifetime_of_a_session() {
    let worker = ConversationWorker::new();
    let mut source = ConversationSource::new(PanelId(184), PanelKind::Claude);
    let mut clock = Instant::now();
    for transition in ["scroll", "alternate", "restart", "close"] {
        let terminal = make_mirror_terminal(24, 80, 256);
        draw(&terminal, AUTO);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        assert_eq!(source.observed_mode_label(&terminal), Some(AgentModeLabel::Auto));
        // Two terminals can have the same generation after the first redraw.
        let other = make_mirror_terminal(24, 80, 256);
        draw(&other, PLAN);
        assert_eq!(other.content_generation(), terminal.content_generation());
        assert_eq!(source.observed_mode_label(&other), None);
        match transition {
            "scroll" => {
                terminal.feed_test_bytes("\r\n".repeat(30).as_bytes());
                step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
                assert!(source.current().is_some());
            }
            "alternate" => {
                terminal.feed_test_bytes(b"\x1b[?1049h");
                step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
            }
            "restart" => source.reset_generation_tracking(),
            _ => source.close(&worker),
        }
        assert_eq!(source.observed_mode_label(&terminal), None, "{transition}");
        source.reset(Some(&worker));
        let next = make_mirror_terminal(24, 80, 256);
        draw(&next, "  Mode unavailable");
        step_update_and_settle(&mut source, &next, &worker, &mut clock);
        assert_eq!(source.observed_mode_label(&next), None, "{transition}");
        source.reset(Some(&worker));
    }
    assert!(worker.shutdown_and_wait(Duration::from_secs(2)));
}
