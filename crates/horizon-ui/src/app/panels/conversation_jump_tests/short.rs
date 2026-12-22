//! The loaded text is shorter than the panel, but the agent wrote more before it.

use horizon_core::PanelKind;

use super::agent::{self, Agent};
use super::rig::{Rig, Setup};
use super::{crossed_matrix, matrix, reply_rows, stream_turn};

/// Tool calls that fill the first read and more than one older page. The view
/// folds them into one row.
const TOOL_CALLS: usize = 900;

/// An agent whose last read holds one folded tool group and a short reply.
fn start_short(setup: Setup, turns: usize, tool_calls: usize) -> (Agent, Rig) {
    let mut agent = Agent::with_turns(turns);
    agent.transcript.push_str(&agent::tools(9000, tool_calls));
    agent.transcript.push_str(&reply_rows(4));
    let payload = agent.start("");
    let rig = Rig::high(PanelKind::Claude, setup, payload.as_bytes());
    (agent, rig)
}

#[test]
fn older_history_fills_a_high_panel_and_does_not_move_the_last_reply() {
    matrix("short last page", |setup| {
        let (_agent, mut rig) = start_short(setup, 80, TOOL_CALLS);
        assert!(rig.view().is_following_tail());
        assert!(
            rig.panel().conversation().older_page_count() > 0,
            "{setup:?}: an older page loads"
        );
        assert!(!rig.view().has_room_above(None), "{setup:?}: the text fills the panel");
        let pages = rig.panel().conversation().older_page_count();
        rig.run_frames(60);
        assert_eq!(
            rig.panel().conversation().older_page_count(),
            pages,
            "{setup:?}: the pages stay"
        );
        rig
    });
}

#[test]
fn a_reply_that_streams_below_older_history_keeps_the_end_in_view() {
    crossed_matrix("short last page, reply at the end", |setup| {
        let (mut agent, mut rig) = start_short(setup, 80, TOOL_CALLS);
        stream_turn(&mut agent, &mut rig, 81);
        assert!(rig.view().is_following_tail());
        assert!(!rig.view().has_room_above(None), "{setup:?}: the text fills the panel");
        rig
    });
}

/// All older rows together are shorter than the space above the last reply.
#[test]
fn a_short_history_loads_completely_and_does_not_move_the_last_reply() {
    crossed_matrix("short history", |setup| {
        let (_agent, rig) = start_short(setup, 4, TOOL_CALLS);
        assert!(rig.view().is_following_tail());
        assert!(
            !rig.panel().conversation().has_more_history_above(),
            "{setup:?}: all rows are loaded"
        );
        rig
    });
}

/// The space for the few older rows is lower than the panel, so the short text
/// starts at the top of the view until the older rows come in.
#[test]
fn a_few_older_rows_load_and_do_not_move_the_last_reply() {
    matrix("few older rows", |setup| {
        // The terminal of a wide panel has more columns, and the first read fewer rows.
        let tool_calls = if setup.width < 1000.0 { 272 } else { 162 };
        let (_agent, mut rig) = start_short(setup, 4, tool_calls);
        assert!(rig.view().is_following_tail());
        assert!(
            !rig.panel().conversation().has_more_history_above(),
            "{setup:?}: all rows are loaded"
        );
        // The space below the reply goes away in one eased move.
        rig.run_frames(60);
        let end = rig.last_sample();
        let (_, last_row) = end.rows.last().expect("a row of the reply");
        let below = end.viewport.bottom() - last_row;
        assert!(
            below <= end.viewport.height() * 0.3,
            "{setup:?}: {below} pt below the last row"
        );
        rig
    });
}
