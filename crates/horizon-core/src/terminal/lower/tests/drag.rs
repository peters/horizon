//! A person drags the lower edge of a panel up and back, when the first rows of the screen are a message of the person.

use super::readers::conversation;
use super::{Program, Resize, all_rows, numbered};

const TOP: u16 = 33;
const LOW: u16 = 30;
const MESSAGE: &str = "\u{276f} count the boats";

/// A screen of [`TOP`] rows that starts with a blank row and [`MESSAGE`].
fn talk() -> Program {
    let blank = String::new;
    let mut talk = vec!["\u{276f} hello".to_owned(), blank(), "\u{25cf} Hello.".to_owned()];
    talk.extend([blank(), MESSAGE.to_owned(), blank()]);
    talk.extend(numbered(10..34).iter().enumerate().map(|(at, row)| {
        let start = if at == 0 { "\u{25cf}" } else { " " };
        format!("{start} {row}")
    }));
    talk.push(blank());
    let program = Program::new(TOP, 60, talk);
    let (_, screen) = super::rows_of(&program.terminal);
    assert_eq!(screen[1], MESSAGE);
    program
}

/// The terminal gets each size of the drag. The program draws at each size, or only when the drag rests.
fn drag(program: &mut Program, draws_each: bool) {
    for rows in [32, 31, LOW, 31, 32, TOP] {
        program.terminal.resize_test_grid(rows, 60);
        if draws_each || rows == LOW || rows == TOP {
            program.draw_again();
        }
    }
}

#[test]
fn a_drag_of_the_panel_keeps_a_message_of_the_person() {
    for draws_each in [true, false] {
        let mut program = talk();
        let before = all_rows(&program.terminal);
        for _ in 0..3 {
            drag(&mut program, draws_each);
            assert_eq!(all_rows(&program.terminal), before, "draws at each size: {draws_each}");
        }
        let shown = conversation(&program.terminal);
        assert_eq!(shown.matches("count the boats").count(), 1, "{shown}");
    }
}

/// The stand-in program draws the message again when the panel gets higher, and then lacks earlier rows. The real
/// program does not: see `the_library_alone_loses_the_message_in_a_real_drag`.
#[test]
fn the_library_alone_loses_the_message_when_the_panel_gets_lower() {
    let mut program = talk();
    program.resize(Resize::Library, LOW, 60);
    let after = all_rows(&program.terminal);
    assert!(!after.iter().any(|row| row == MESSAGE), "{after:?}");
    assert!(!conversation(&program.terminal).contains("count the boats"));
}
