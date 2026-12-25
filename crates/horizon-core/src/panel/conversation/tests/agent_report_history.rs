//! The report of a teammate agent after its rows scrolled into the history (`CONV-195`).
//!
//! The rows go through the terminal grid with the cursor moves and the paint of
//! the two renderers of Claude Code. Names and texts are synthetic.

use std::time::Instant;

use horizon_conversation::ConversationDocument;
use horizon_conversation::document::agent_report_tool_call;

use super::super::{ConversationSource, ConversationWorker, PageRequestStatus};
use super::make_mirror_terminal;
use super::paging::{assert_contiguous_matches_one_shot, feed_synthetic_claude_turns, settle, step_update_and_settle};
use crate::panel::{PANEL_SCROLLBACK_LIMIT, PanelId, PanelKind};

const SPACE_IN_THE_NAME: &str = "@buoy-reader \x1b[mfinished";
const CURSOR_OVER_THE_SPACE: &str = "@buoy-reader\x1b[m\x1b[1Cfinished";

fn reports(doc: &ConversationDocument) -> Vec<(String, Vec<String>)> {
    doc.blocks
        .iter()
        .filter_map(|block| agent_report_tool_call(&block.body))
        .map(|call| (call.argument, call.preview))
        .collect()
}

#[test]
fn a_report_in_the_history_is_an_event_for_both_renderers() {
    let expected = [("@buoy-reader".to_owned(), vec!["All buoys answer.".to_owned()])];
    for name_and_outcome in [SPACE_IN_THE_NAME, CURSOR_OVER_THE_SPACE] {
        let mut terminal = make_mirror_terminal(24, 120, PANEL_SCROLLBACK_LIMIT);
        let worker = ConversationWorker::new();
        let mut source = ConversationSource::new(PanelId(195), PanelKind::Claude);
        source.set_test_paging_limits(64, 32, 8);
        let mut clock = Instant::now();

        feed_synthetic_claude_turns(&terminal, "before", 0, 10);
        let header = "\r\n\x1b[38;2;78;186;101m● \x1b[3G\x1b[mTeammate \x1b[38;2;106;155;204;1m";
        let report = "\r\r\n  \x1b[38;2;168;168;168mAll buoys answer.\x1b[m\x1b[K\r\r\n\x1b[K";
        terminal.feed_test_bytes(format!("{header}{name_and_outcome}{report}").as_bytes());
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        let on_screen = source.current().expect("document");
        assert_eq!(reports(&on_screen), expected, "on the screen: {name_and_outcome:?}");

        feed_synthetic_claude_turns(&terminal, "after", 0, 40);
        step_update_and_settle(&mut source, &terminal, &worker, &mut clock);
        let tail = source.current().expect("document");
        assert_eq!(reports(&tail), [], "the report is above the live tail");

        // The position of the terminal view does not change what the source reads.
        terminal.set_scrollback(usize::MAX);
        assert!(terminal.scrollback() > 0);
        while source.has_more_history_above() {
            assert_eq!(
                source.request_older_page(&terminal, &worker),
                PageRequestStatus::Scheduled
            );
            settle(&mut source, &worker);
        }
        let history = source.history_view().expect("history");
        assert_eq!(
            reports(&history.document),
            expected,
            "in the history: {name_and_outcome:?}"
        );
        assert_contiguous_matches_one_shot("report", horizon_conversation::AgentKind::Claude, &terminal, &source);
    }
}
