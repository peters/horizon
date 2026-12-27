//! The grid waits for the frame of the last size before it gets lower again.

use std::time::{Duration, Instant};

use super::recordings::Recording;
use super::{Program, all_rows, lost_and_doubled, numbered};
use crate::terminal::Terminal;

/// A drag of one row at a time, two times down and one time up. The file has the sizes that the program got, 90 to 100
/// ms apart, and it drew each frame 4 to 8 ms after its size.
const DRAG: Recording = Recording {
    name: "a person drags the panel two rows lower, back, and lower",
    bytes: include_bytes!("recordings/fast-drag-113.pty"),
    sizes: &[
        (0, 38, 110),
        (1_380, 40, 113),
        (8_823, 39, 113),
        (11_626, 38, 113),
        (14_238, 37, 113),
        (16_797, 38, 113),
        (19_409, 39, 113),
        (22_074, 38, 113),
        (24_686, 37, 113),
    ],
};
/// The sizes after which the panel already had the next size before the frame came.
const NEXT_SIZE_COMES_FIRST: [usize; 3] = [3, 5, 7];

/// The number of lost and of doubled rows of the answer after each size of [`DRAG`].
fn play(next_size: fn(&mut Terminal, u16, u16)) -> Vec<(usize, usize)> {
    let numbers: Vec<String> = (1..=60).map(|number| format!("number {number:03}")).collect();
    let mut terminal = super::plain(DRAG.sizes[0].1, DRAG.sizes[0].2);
    let mut tally = Vec::new();
    for (step, (start, rows, cols)) in DRAG.sizes.iter().enumerate() {
        let after = DRAG.sizes.get(step + 1);
        if (terminal.rows, terminal.cols) != (*rows, *cols) {
            terminal.resize_test_grid(*rows, *cols);
        }
        if let Some((_, rows, cols)) = after.filter(|_| NEXT_SIZE_COMES_FIRST.contains(&step)) {
            next_size(&mut terminal, *rows, *cols);
        }
        terminal.feed_static_bytes(&DRAG.bytes[*start..after.map_or(DRAG.bytes.len(), |size| size.0)]);
        time_is_over(&mut terminal);
        let rows: Vec<String> = all_rows(&terminal)
            .iter()
            .map(|row| row.trim_matches(['\u{25cf}', ' ']).to_owned())
            .collect();
        tally.push(lost_and_doubled(&rows, &numbers));
    }
    // The first size is that of the start screen.
    tally.split_off(1)
}

/// The program got a size just now. The time does not end before [`time_is_over`], also on a slow computer.
fn program_gets_a_size(terminal: &mut Terminal) {
    terminal.pty_resizes.last = Some(Instant::now() + Duration::from_secs(3_600));
}

fn time_is_over(terminal: &mut Terminal) {
    terminal.pty_resizes.last = None;
    terminal.process_events();
}

fn resize(terminal: &mut Terminal, rows: u16, cols: u16) {
    let (width, height) = (terminal.cell_width, terminal.cell_height);
    terminal.resize(rows, cols, width, height);
}

fn answer() -> Program {
    Program::new(12, 40, numbered(0..30))
}

#[test]
fn a_real_fast_drag_loses_and_doubles_no_row() {
    let tally = play(|terminal, rows, cols| {
        program_gets_a_size(terminal);
        let lower = rows < terminal.rows;
        resize(terminal, rows, cols);
        assert_eq!(terminal.lower_grid_waits(), lower);
    });
    let mut expected = vec![(0, 0); DRAG.sizes.len() - 1];
    // A higher terminal does not wait. The frame for 38 rows then covers the row that came back from the history, and
    // the frame for 39 rows, 0.1 seconds later, shows it again.
    expected[4] = (1, 0);
    assert_eq!(tally, expected);
}

/// Each of the two drags doubles one row, so the recording has the fault.
#[test]
fn a_frame_that_is_higher_than_the_grid_doubles_a_row_of_a_real_drag() {
    let tally = play(Terminal::resize_test_grid);
    assert!(tally.iter().all(|(lost, _)| *lost == 0), "{tally:?}");
    assert_eq!(tally.last(), Some(&(0, 2)), "{tally:?}");
}

#[test]
fn a_lower_grid_waits_and_then_gets_its_size() {
    let mut program = answer();
    let before = all_rows(&program.terminal);
    program_gets_a_size(&mut program.terminal);
    resize(&mut program.terminal, 10, 40);
    program.terminal.process_events();
    assert!(program.terminal.lower_grid_waits());
    assert_eq!(program.terminal.rows, 12);
    program.draw_again();
    assert_eq!(all_rows(&program.terminal), before);

    time_is_over(&mut program.terminal);
    assert!(!program.terminal.lower_grid_waits());
    assert_eq!(program.terminal.rows, 10);
    program.draw_again();
    assert_eq!(all_rows(&program.terminal), before);
}

#[test]
fn only_the_newest_size_counts() {
    let mut program = answer();
    program_gets_a_size(&mut program.terminal);
    resize(&mut program.terminal, 10, 40);
    resize(&mut program.terminal, 9, 40);
    time_is_over(&mut program.terminal);
    assert_eq!(program.terminal.rows, 9);

    // The panel is back at the size of the grid, or higher.
    for rows in [9, 11] {
        program_gets_a_size(&mut program.terminal);
        resize(&mut program.terminal, 8, 40);
        resize(&mut program.terminal, rows, 40);
        assert!(!program.terminal.lower_grid_waits());
        time_is_over(&mut program.terminal);
        assert_eq!(program.terminal.rows, rows);
    }
}

/// The end of a drag sends its size at once, and not after the time of a drag.
#[test]
fn a_size_that_waited_goes_to_the_program_as_it_was_asked() {
    for immediate in [false, true] {
        let mut program = answer();
        let terminal = &mut program.terminal;
        let (width, height) = (terminal.cell_width, terminal.cell_height);
        program_gets_a_size(terminal);
        if immediate {
            terminal.resize_immediately(10, 40, width, height);
        }
        // Each picture asks for the size again.
        terminal.resize(10, 40, width, height);
        assert!(terminal.lower_grid_waits());
        assert_eq!(terminal.pty_resize_count(), 0);
        terminal.pty_resizes.last = Instant::now().checked_sub(Duration::from_secs(1));
        terminal.process_events();
        assert_eq!(terminal.rows, 10);
        assert_eq!(terminal.pty_resize_count(), u64::from(immediate));
    }
}

#[test]
fn no_other_size_waits() {
    let changes_at_once = |terminal: &mut Terminal, rows, cols| {
        program_gets_a_size(terminal);
        resize(terminal, rows, cols);
        assert_eq!((terminal.rows, terminal.cols), (rows, cols));
        assert!(!terminal.lower_grid_waits());
    };
    // Higher, and not as wide.
    changes_at_once(&mut answer().terminal, 13, 40);
    changes_at_once(&mut answer().terminal, 12, 38);
    // No text below the cursor.
    let mut shell = super::plain(12, 40);
    shell.feed_static_bytes(numbered(0..30).join("\r\n").as_bytes());
    changes_at_once(&mut shell, 10, 40);
    // The alternate screen.
    let mut program = answer();
    program
        .terminal
        .feed_static_bytes(b"\x1b[?1049h\x1b[Htop\r\nlast\x1b[H");
    changes_at_once(&mut program.terminal, 10, 40);
}
