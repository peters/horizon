use super::{COLS, Program, ROWS, Resize, all_rows, lost_and_doubled, numbered, plain};
use crate::terminal::clear_keep::ClearMark;

/// A program that cleared its context and then wrote `talk` rows, and all rows that the terminal must keep.
fn after_clear(talk: usize) -> (Program, Vec<String>) {
    let old = numbered(100..140);
    let terminal = plain(ROWS, COLS);
    terminal.feed_static_bytes(old.join("\r\n").as_bytes());
    terminal.clear_for_test();
    let erase = "\x1b[2K\x1b[1B".repeat(ROWS.into());
    terminal.feed_static_bytes(format!("\x1b[H{erase}\x1b[H").as_bytes());
    let program = Program {
        terminal,
        talk: numbered(0..talk),
        menu: Vec::new(),
    };
    program
        .terminal
        .feed_static_bytes(program.frame().join("\r\n").as_bytes());
    program.go_to_prompt();
    let wanted = [old, vec![ClearMark::TEXT.to_owned()], numbered(0..talk)].concat();
    (program, wanted)
}

#[test]
fn a_lower_terminal_after_a_clear_keeps_the_mark_and_the_rows_below_it() {
    let drags: [&[u16]; 6] = [&[11], &[10], &[8], &[10, 12], &[8, 12], &[10, 12, 10, 12]];
    for talk in [2, 5, 8, 30] {
        for with_menu in [false, true] {
            for rows_of_drag in drags {
                let (mut program, wanted) = after_clear(talk);
                if with_menu {
                    program.open_menu(3);
                }
                for rows in rows_of_drag {
                    Resize::Keeping.apply(&mut program.terminal, *rows, COLS);
                    program.draw_again();
                }
                program.menu.clear();
                program.draw_again();
                let rows = all_rows(&program.terminal);
                let marks = rows.iter().filter(|row| *row == ClearMark::TEXT).count();
                let (lost, _) = lost_and_doubled(&rows, &wanted);
                assert_eq!((marks, lost), (1, 0), "{talk} rows, menu {with_menu}, {rows_of_drag:?}");
            }
        }
    }
}
