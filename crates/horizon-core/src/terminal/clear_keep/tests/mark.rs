//! Which rows of a terminal count as the row that Horizon writes at a clear.

use horizon_conversation::reader::TerminalLine;

use crate::terminal::{ClearMark, Terminal};
use crate::{ConversationScrollTracker, extract_grid_snapshot};

fn linked(link: &str, text: &str) -> String {
    format!("\x1b]8;;{link}\x1b\\{text}\x1b]8;;\x1b\\\r\n")
}

fn lines_of(terminal: &Terminal) -> Vec<TerminalLine> {
    extract_grid_snapshot(terminal, &mut ConversationScrollTracker::default())
        .into_terminal_lines()
        .lines
}

#[test]
fn only_the_row_with_the_link_of_this_terminal_is_a_clear() {
    let terminal = Terminal::new_static(12, 60, 100, true, b"", false);
    let own = terminal.clear_mark.link().to_owned();
    let other = Terminal::new_static(12, 60, 100, true, b"", false);
    let rows = [
        linked(&own, ClearMark::TEXT),
        format!("{}\r\n", ClearMark::TEXT),
        linked(other.clear_mark.link(), ClearMark::TEXT),
        linked("https://example.com/", ClearMark::TEXT),
        linked(&own, "Conversation cleared again"),
        format!("  {}", linked(&own, ClearMark::TEXT)),
        format!("{}{}", &ClearMark::TEXT[..4], linked(&own, &ClearMark::TEXT[4..])),
    ];
    for row in &rows {
        terminal.feed_static_bytes(row.as_bytes());
    }

    let clears: Vec<bool> = lines_of(&terminal)
        .iter()
        .take(rows.len())
        .map(TerminalLine::is_clear_mark)
        .collect();

    assert_eq!(clears, [true, false, false, false, false, false, false]);
}

#[test]
fn each_terminal_has_its_own_link() {
    let one = Terminal::new_static(4, 20, 10, true, b"", false);
    let two = Terminal::new_static(4, 20, 10, true, b"", false);

    assert_ne!(one.clear_mark.link(), two.clear_mark.link());
}
