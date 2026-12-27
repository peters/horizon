//! Real output of Claude Code at new sizes. `recordings/README.md` tells how it was made.

use super::{Resize, all_rows, lost_and_doubled, plain};

pub(super) struct Recording {
    pub(super) name: &'static str,
    pub(super) bytes: &'static [u8],
    /// The rows and the cells that the terminal had from each byte on.
    pub(super) sizes: &'static [(usize, u16, u16)],
}

const RECORDINGS: [Recording; 2] = [
    Recording {
        name: "a panel gets two rows lower and higher again",
        bytes: include_bytes!("recordings/height-113.pty"),
        sizes: &[
            (0, 24, 113),
            (7_913, 22, 113),
            (9_903, 24, 113),
            (12_019, 22, 113),
            (14_073, 24, 113),
            (16_115, 22, 113),
        ],
    },
    Recording {
        name: "a person changes between two views",
        bytes: include_bytes!("recordings/view-120.pty"),
        sizes: &[
            (0, 30, 120),
            (8_059, 24, 113),
            (10_180, 30, 120),
            (12_723, 24, 113),
            (14_908, 30, 120),
            (17_375, 24, 113),
            (19_422, 30, 120),
        ],
    },
];

/// The first text on the screen at the start is `MESSAGE`.
const DRAG: Recording = Recording {
    name: "a person drags the panel three rows lower and back",
    bytes: include_bytes!("recordings/drag-120.pty"),
    sizes: &[
        (0, 33, 120),
        (10_603, 32, 120),
        (13_339, 31, 120),
        (15_962, 30, 120),
        (18_574, 31, 120),
        (21_197, 32, 120),
        (23_933, 33, 120),
    ],
};
const MESSAGE: &str = "\u{276f} tell me note one";

impl Recording {
    /// The rows of the terminal before each new size and at the end.
    fn replay(&self, how: Resize) -> Vec<Vec<String>> {
        let (_, rows, cols) = self.sizes[0];
        let mut terminal = plain(rows, cols);
        let ends = self.sizes[1..].iter().map(|size| size.0).chain([self.bytes.len()]);
        self.sizes
            .iter()
            .zip(ends)
            .map(|((start, rows, cols), end)| {
                how.apply(&mut terminal, *rows, *cols);
                terminal.feed_static_bytes(&self.bytes[*start..end]);
                all_rows(&terminal)
            })
            .collect()
    }

    /// The lost and the doubled rows of the long answer in each part of `replay`.
    fn answer(&self, how: Resize) -> Vec<(usize, usize)> {
        let answer: Vec<String> = (1..=60)
            .map(|row| format!("  - row {row:03} of the long note"))
            .collect();
        let plain = |rows: &Vec<String>| rows.iter().map(|row| row.replace('\u{25cf}', " ")).collect::<Vec<_>>();
        self.replay(how)
            .iter()
            .map(|rows| lost_and_doubled(&plain(rows), &answer))
            .collect()
    }
}

#[test]
fn a_real_answer_stays_whole_at_each_size() {
    for recording in &RECORDINGS {
        let whole = vec![(0, 0); recording.sizes.len()];
        assert_eq!(recording.answer(Resize::Keeping), whole, "{}", recording.name);
    }
}

/// The library alone loses two rows each time, so the recordings have the fault.
#[test]
fn the_library_alone_loses_rows_of_each_recording() {
    for recording in &RECORDINGS {
        let lost: Vec<usize> = recording.answer(Resize::Library).iter().map(|step| step.0).collect();
        assert_eq!(
            lost.last(),
            Some(&(2 * (recording.sizes.len() / 2))),
            "{}: {lost:?}",
            recording.name
        );
    }
}

#[test]
fn a_real_drag_keeps_each_row_and_the_message_of_the_person() {
    let steps = DRAG.replay(Resize::Keeping);
    assert!(steps[0].iter().any(|row| row == MESSAGE), "{:?}", steps[0]);
    for step in &steps {
        assert_eq!(step, &steps[0], "{}", DRAG.name);
    }
}

#[test]
fn the_library_alone_loses_the_message_in_a_real_drag() {
    let steps = DRAG.replay(Resize::Library);
    let last = steps.last().expect("the end");
    assert!(steps[0].iter().any(|row| row == MESSAGE));
    assert!(!last.iter().any(|row| row == MESSAGE), "{last:?}");
}
