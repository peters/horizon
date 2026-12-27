//! A marker in the output of a program, on its way to the grid.

use std::thread;
use std::time::Duration;

use alacritty_terminal::event::Event;

use super::{
    BOUND, Grid, HISTORY, OWNER, Program, assert_same_grid, clear_marker, launch_of, marker, options, plain, texts,
    wait_for_text, wait_until,
};
use crate::terminal::{Terminal, TerminalSpawnOptions};

const ROWS: u16 = 6;
const COLS: u16 = 40;
/// A conversation that is longer than the screen, with a status row that has no end of line.
const TALK: &str = "one\r\ntwo\r\nthree\r\n\x1b[31mfour\x1b[0m\r\nfive\r\nsix\r\nseven\r\nstatus";
/// What Claude Code prints for a clear, up to a row that shows that all of it is there.
const NEW_SCREEN: &str = "\x1b[H\x1b[Jnew talk\r\nthe end";

/// The grid of a terminal that kept its rows between `before` and `after`.
fn cleared(before: &str, after: &str) -> Grid {
    let terminal = plain(ROWS, COLS);
    terminal.feed_static_bytes(before.as_bytes());
    terminal.clear_for_test();
    terminal.feed_static_bytes(after.as_bytes());
    Grid::of(&terminal)
}

/// The grid of a terminal that kept nothing.
fn uncleared(output: &str) -> Grid {
    let terminal = plain(ROWS, COLS);
    terminal.feed_static_bytes(output.as_bytes());
    Grid::of(&terminal)
}

fn attach(saved: &str) -> (Program, Terminal) {
    Program::attach(options(ROWS, COLS, launch_of(OWNER)), saved.as_bytes())
}

#[test]
fn bytes_on_both_sides_of_the_marker_in_one_read_go_to_both_sides_of_the_clear() {
    let (mut program, terminal) = attach("");

    program.print(format!("{TALK}{}{NEW_SCREEN}", marker()));
    wait_for_text(&terminal, "the end");

    let grid = Grid::of(&terminal);
    assert_same_grid(&grid, &cleared(TALK, NEW_SCREEN), "a clear in one read");
    let history = texts(&grid.history);
    assert_eq!(history.last().map(String::as_str), Some("Conversation cleared"));
    assert_eq!(
        &history[history.len() - 4..history.len() - 1],
        ["six", "seven", "status"]
    );
}

#[test]
fn a_marker_in_two_reads_is_one_clear() {
    let wanted = cleared(TALK, NEW_SCREEN);
    let marker = marker();
    for at in 1..marker.len() {
        let (mut program, terminal) = attach("");

        program.print(format!("{TALK}{}", &marker[..at]));
        wait_for_text(&terminal, "status");
        program.print(format!("{}{NEW_SCREEN}", &marker[at..]));
        wait_for_text(&terminal, "the end");

        assert_same_grid(
            &Grid::of(&terminal),
            &wanted,
            &format!("a marker in two parts at byte {at}"),
        );
    }
}

#[test]
fn a_clear_shows_its_mark_before_the_program_prints_more() {
    let (mut program, terminal) = attach("");

    program.print(TALK);
    wait_for_text(&terminal, "status");
    terminal.event_rx.try_iter().for_each(drop);
    program.print(marker());
    wait_until(&terminal, "the mark", |grid| grid.marks() == 1);

    assert_same_grid(
        &Grid::of(&terminal),
        &cleared(TALK, ""),
        "a clear at the end of the output",
    );
    // The parser asks for a frame after the marker, when the grid has no mark yet. The clear asks for another one.
    let mut frames = 0;
    wait_until(&terminal, "a frame with the mark", |_| {
        frames += terminal
            .event_rx
            .try_iter()
            .filter(|event| matches!(event, Event::Wakeup))
            .count();
        frames >= 2
    });
}

#[test]
fn a_reader_that_holds_the_grid_only_delays_the_clear() {
    let (mut program, terminal) = attach("");
    program.print(TALK);
    wait_for_text(&terminal, "status");

    let held = terminal.term.lock();
    program.print(format!("{}{NEW_SCREEN}", marker()));
    thread::sleep(Duration::from_millis(60));
    drop(held);
    wait_for_text(&terminal, "the end");

    assert_same_grid(
        &Grid::of(&terminal),
        &cleared(TALK, NEW_SCREEN),
        "a grid that was in use",
    );
}

#[test]
fn many_readers_of_the_grid_lose_no_byte_and_no_clear() {
    const CLEARS: usize = 40;
    let (mut program, terminal) = attach("");
    let grid = std::sync::Arc::clone(&terminal.term);
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reader = thread::spawn({
        let stop = std::sync::Arc::clone(&stop);
        move || {
            while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                drop(grid.lock());
            }
        }
    });

    let wanted = plain(ROWS, COLS);
    for clear in 0..CLEARS {
        let talk = format!("{TALK} {clear}");
        program.print(format!("{talk}{}{NEW_SCREEN}", marker()));
        wanted.feed_static_bytes(talk.as_bytes());
        wanted.clear_for_test();
        wanted.feed_static_bytes(NEW_SCREEN.as_bytes());
    }
    program.print("\r\nafter all");
    wanted.feed_static_bytes(b"\r\nafter all");
    wait_for_text(&terminal, "after all");
    stop.store(true, std::sync::atomic::Ordering::Relaxed);
    reader.join().expect("the reader ends");

    assert_same_grid(&Grid::of(&terminal), &Grid::of(&wanted), "clears with a second reader");
}

#[test]
fn the_end_of_the_program_right_after_the_marker_keeps_the_rows() {
    for after in ["", NEW_SCREEN] {
        let (program, mut terminal) = attach("");

        program.end_with(format!("{TALK}{}{after}", marker()));
        wait_for_end(&mut terminal);

        assert_same_grid(
            &Grid::of(&terminal),
            &cleared(TALK, after),
            "the last output of a program",
        );
    }
}

fn wait_for_end(terminal: &mut Terminal) {
    let deadline = std::time::Instant::now() + BOUND;
    while !terminal.child_exited() {
        terminal.process_events();
        assert!(
            std::time::Instant::now() < deadline,
            "the terminal ends with its program"
        );
        thread::sleep(Duration::from_millis(2));
    }
}

#[test]
fn output_without_the_marker_of_this_launch_gives_no_clear() {
    let other = clear_marker("other").expect("the owner is a name");
    let cases = [
        ("no marker", String::new()),
        ("the marker of another launch", other),
        ("a longer title", format!("\x1b]2;HORIZON_CLEAR:{OWNER}2\x07")),
        ("text around the title", format!("\x1b]2;~ HORIZON_CLEAR:{OWNER}\x07")),
        ("the icon title", format!("\x1b]0;HORIZON_CLEAR:{OWNER}\x07")),
        ("the text of a marker", format!("\r\n]2;HORIZON_CLEAR:{OWNER}")),
        (
            "a link that names the marker",
            format!("\x1b]8;;HORIZON_CLEAR:{OWNER}\x1b\\link\x1b]8;;\x1b\\"),
        ),
    ];
    for (what, bytes) in cases {
        let output = format!("{TALK}{bytes}{NEW_SCREEN}");
        let (mut program, terminal) = attach("");

        program.print(&output);
        wait_for_text(&terminal, "the end");

        assert_same_grid(&Grid::of(&terminal), &uncleared(&output), what);
    }
}

#[test]
fn a_program_of_another_kind_gets_no_clear() {
    let output = format!("{TALK}{}{NEW_SCREEN}", marker());
    let mut codex = launch_of(OWNER);
    codex.insert(crate::agent_work::WORK_KIND_ENV.to_owned(), "codex".to_owned());
    for env in [std::collections::HashMap::new(), codex] {
        let (mut program, terminal) = Program::attach(options(ROWS, COLS, env), b"");

        program.print(&output);
        wait_for_text(&terminal, "the end");

        assert_same_grid(&Grid::of(&terminal), &uncleared(&output), "another program");
    }
}

#[test]
fn a_marker_on_the_alternate_screen_gives_no_clear() {
    let output = format!("{TALK}\x1b[?1049h\x1b[Hmenu{}\x1b[?1049l{NEW_SCREEN}", marker());
    let (mut program, terminal) = attach("");

    program.print(&output);
    wait_for_text(&terminal, "the end");

    assert_same_grid(&Grid::of(&terminal), &uncleared(&output), "a menu");
}

#[test]
fn a_marker_in_a_synchronized_update_goes_through_without_a_clear() {
    let output = format!("{TALK}\x1b[?2026h more{}{NEW_SCREEN}\x1b[?2026l", marker());
    let (mut program, terminal) = attach("");

    program.print(&output);
    wait_for_text(&terminal, "the end");
    assert_same_grid(&Grid::of(&terminal), &uncleared(&output), "a synchronized update");

    // The title of that marker came late. It is not the title of the next marker.
    program.print(format!("\r\n{TALK}{}{NEW_SCREEN} again", marker()));
    wait_for_text(&terminal, "the end again");
    assert_eq!(Grid::of(&terminal).marks(), 1);
}

#[test]
fn an_update_that_the_program_never_ends_still_shows_its_text() {
    let (mut program, terminal) = attach("");

    program.print(format!("{TALK}\x1b[?2026h more{}{NEW_SCREEN}", marker()));

    wait_for_text(&terminal, "the end");
}

#[test]
fn the_saved_output_of_a_program_gives_the_grid_of_its_live_output() {
    let twice = format!("{TALK}{}{NEW_SCREEN}\r\nmore{}{NEW_SCREEN}", marker(), marker());
    let held_back = format!("{TALK}\x1b[?2026h more{}{NEW_SCREEN}\x1b[?2026l", marker());
    let menu = format!("{TALK}\x1b[?1049h\x1b[Hmenu{}\x1b[?1049l{NEW_SCREEN}", marker());
    for output in [twice, held_back, menu] {
        let (mut program, live) = attach("");
        program.print(&output);
        wait_for_text(&live, "the end");

        let (_program, replayed) = attach(&output);

        assert_same_grid(&Grid::of(&replayed), &Grid::of(&live), "a replay");
    }
}

#[test]
fn a_replay_keeps_the_marker_of_its_own_program_only() {
    let other = clear_marker("other").expect("the owner is a name");
    let output = format!("{TALK}{other}{NEW_SCREEN}");

    let (_program, replayed) = attach(&output);

    assert_same_grid(
        &Grid::of(&replayed),
        &uncleared(&output),
        "the marker of a launch before",
    );
}

#[test]
fn a_replay_that_ends_in_an_update_leaves_no_marker_open() {
    let (mut program, terminal) = attach(&format!("one\x1b[?2026h more{}", marker()));

    program.print(format!("{TALK}{}{NEW_SCREEN}", marker()));
    wait_for_text(&terminal, "the end");

    assert_eq!(Grid::of(&terminal).marks(), 1, "the first clear after the replay");
}

const TITLE: &str = "\x1b]2;A tide pool\x07";

/// The title of `terminal` after the program printed `output` and the row `last`, which it did not print before.
fn title_after(program: &mut Program, terminal: &mut Terminal, output: &str, last: &str) -> String {
    program.print(format!("{output}\r\n{last}"));
    wait_for_text(terminal, last);
    terminal.process_events();
    terminal.title().to_owned()
}

#[test]
fn the_panel_shows_no_title_of_a_marker() {
    let update = format!("\x1b[?2026h{}\x1b[?2026l", marker());
    for marker in [marker(), update] {
        let (mut program, mut terminal) = attach(&format!("{TITLE}{marker}"));
        terminal.process_events();
        assert_eq!(terminal.title(), "A tide pool", "after a replay");

        let title = title_after(&mut program, &mut terminal, &marker, "the end");
        assert_eq!(title, "A tide pool", "after live output");

        program.end_with(format!("{marker}{marker}"));
        wait_for_end(&mut terminal);
        assert_eq!(terminal.title(), "A tide pool", "after the last output");
    }
}

#[test]
fn a_title_with_the_words_of_a_marker_is_a_title() {
    let own = format!("HORIZON_CLEAR:{OWNER}");
    // A person can give a conversation this name, and Claude Code puts it into an `OSC 0` title.
    let cases = [
        (format!("\x1b]0;{own}\x07"), own.clone()),
        (format!("\x1b]0;{own} and more\x07"), format!("{own} and more")),
        (format!("\x1b]2;{own}\x1b\\"), own.clone()),
        (format!("\x1b]2;~ {own}\x07"), format!("~ {own}")),
        (
            clear_marker("other").expect("the owner is a name"),
            "HORIZON_CLEAR:other".to_owned(),
        ),
    ];
    for (output, wanted) in cases {
        let (mut program, mut terminal) = attach(&format!("{TITLE}{output}"));
        terminal.process_events();
        assert_eq!(terminal.title(), wanted, "after a replay of {output:?}");

        title_after(&mut program, &mut terminal, TITLE, "the other title");
        let title = title_after(&mut program, &mut terminal, &output, "the end");
        assert_eq!(title, wanted, "after a live {output:?}");
        assert_eq!(Grid::of(&terminal).marks(), 0, "{output:?} is no clear");
    }
}

#[test]
fn a_program_of_another_kind_keeps_each_title() {
    let mut codex = launch_of(OWNER);
    codex.insert(crate::agent_work::WORK_KIND_ENV.to_owned(), "codex".to_owned());
    for env in [std::collections::HashMap::new(), codex] {
        let (mut program, mut terminal) = Program::attach(options(ROWS, COLS, env), TITLE.as_bytes());

        let title = title_after(&mut program, &mut terminal, &marker(), "the end");

        assert_eq!(title, format!("HORIZON_CLEAR:{OWNER}"));
    }
}

/// Start `script` in a real PTY, whose kernel translates no byte.
fn shell(script: &str, owner: Option<&str>) -> Terminal {
    Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), format!("stty raw -echo; {script}")],
        ..options(ROWS, COLS, owner.map(launch_of).unwrap_or_default())
    })
    .expect("a terminal starts")
}

fn printf(output: &str) -> String {
    format!(
        "printf '%b' '{}'",
        output
            .replace('\x1b', "\\033")
            .replace('\x07', "\\007")
            .replace("\r\n", "\\r\\n")
    )
}

#[test]
fn a_program_in_the_pty_of_this_process_keeps_its_rows() {
    let output = format!("{TALK}{}{NEW_SCREEN}", marker());
    let terminal = shell(&format!("{}; exec cat", printf(&output)), Some(OWNER));

    wait_for_text(&terminal, "the end");

    assert_same_grid(&Grid::of(&terminal), &cleared(TALK, NEW_SCREEN), "a local program");
}

#[test]
fn a_program_that_ends_with_its_marker_loses_no_output() {
    for _ in 0..10 {
        let output = format!("{TALK}{}{NEW_SCREEN}", marker());
        let mut terminal = shell(&printf(&output), Some(OWNER));

        wait_for_end(&mut terminal);

        // The kernel can report the end before the event loop read the marker. Then the rows go as without a clear.
        let grid = Grid::of(&terminal);
        let wanted = if grid.marks() == 0 {
            uncleared(&output)
        } else {
            cleared(TALK, NEW_SCREEN)
        };
        assert_same_grid(&grid, &wanted, "the last output of a local program");
    }
}

#[test]
fn a_long_output_arrives_whole_with_markers_in_it() {
    const ROUNDS: usize = 6;
    const ROWS_IN_ROUND: usize = 30_000;
    let owner = OWNER;
    let script = format!(
        "i=0; while [ $i -lt {ROUNDS} ]; do seq -f 'line %.0f\r' {ROWS_IN_ROUND}; printf '\\033]2;HORIZON_CLEAR:{owner}\\007'; \
         i=$((i+1)); done; printf 'the end'; exec cat"
    );
    let terminal = shell(&script, Some(owner));

    wait_for_text(&terminal, "the end");

    // The history holds the end of the last round with the mark in it.
    let grid = Grid::of(&terminal);
    let rows = texts(&grid.history);
    let mark = rows
        .iter()
        .position(|row| row == "Conversation cleared")
        .expect("the last mark");
    assert_eq!(grid.marks(), 1);
    let numbers: Vec<usize> = rows[..mark]
        .iter()
        .filter_map(|row| row.strip_prefix("line ")?.parse().ok())
        .collect();
    assert_eq!(numbers.len(), mark, "each row above the mark is a line: {rows:?}");
    assert!(
        numbers.windows(2).all(|pair| pair[1] == pair[0] % ROWS_IN_ROUND + 1),
        "no line is lost"
    );
    assert_eq!(numbers.last(), Some(&ROWS_IN_ROUND));
    assert!(mark + usize::from(ROWS) >= HISTORY - 1);
}
