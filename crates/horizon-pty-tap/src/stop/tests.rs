//! The reads of an event loop around a marker, over a model of `EventLoop::pty_read` with the same order of its steps:
//! read, take the lock of the grid, parse, and read on with the lock.

use std::collections::VecDeque;
use std::io::{self, ErrorKind, Read};
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rustix::net::{RecvFlags, recv};

use super::{OpenMarkers, OutputMarker, OutputStop, StoppedReader};

const MARKER: &[u8] = b"\x1b]2;HORIZON_CLEAR:0f\x07";
/// The length of the buffer of the model, and the length that it parses with one lock.
const BUFFER: usize = 64;
const LOCKED: usize = 48;

/// The output of a program in the parts that its reads give. `None` is a moment with no output.
struct Program(VecDeque<Option<Vec<u8>>>);

impl Program {
    fn of<const N: usize>(parts: [&[u8]; N]) -> Self {
        Self(parts.into_iter().map(|part| Some(part.to_vec())).collect())
    }
}

impl Read for Program {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let Some(mut part) = self.0.pop_front().flatten() else {
            return Err(ErrorKind::WouldBlock.into());
        };
        let left = part.split_off(part.len().min(buffer.len()));
        buffer[..part.len()].copy_from_slice(&part);
        if !left.is_empty() {
            self.0.push_front(Some(left));
        }
        Ok(part.len())
    }
}

/// What the parser took, and after how many of its bytes the action ran.
#[derive(Default)]
struct Grid {
    output: Vec<u8>,
    acted_at: Vec<usize>,
    /// The event loop has the lock now.
    locked: bool,
    /// The titles of the markers that the parser did not report yet.
    titles: usize,
    /// How many of the last titles the parser holds back, as in a synchronized update.
    holds_back: usize,
}

struct Panel {
    grid: Arc<Mutex<Grid>>,
    open: OpenMarkers,
    reader: StoppedReader,
    buffer: usize,
}

impl Panel {
    fn new() -> Self {
        let grid = Arc::new(Mutex::new(Grid::default()));
        let open = OpenMarkers::default();
        let acted = Arc::clone(&grid);
        let marker = OutputMarker::new(MARKER).expect("a marker with one escape byte");
        let stop = OutputStop::new(marker, open.clone(), move || {
            let mut grid = acted.lock().unwrap_or_else(PoisonError::into_inner);
            assert!(!grid.locked, "the action takes the lock that the event loop holds");
            let at = grid.output.len();
            grid.acted_at.push(at);
        });
        Self {
            grid,
            open,
            reader: StoppedReader::new(stop).expect("a wake"),
            buffer: BUFFER,
        }
    }

    fn grid(&self) -> MutexGuard<'_, Grid> {
        self.grid.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn parse(&self, bytes: &[u8]) {
        let mut grid = self.grid();
        let before = grid.output.len();
        grid.output.extend_from_slice(bytes);
        grid.titles += positions(&grid.output).into_iter().filter(|end| *end > before).count();
        while grid.titles > grid.holds_back {
            grid.titles -= 1;
            assert!(
                self.open.take(),
                "the reader told of the marker before the parser got it"
            );
        }
    }

    /// One call of `pty_read`. `lock` says whether a try to take the lock succeeds.
    fn pty_read(&mut self, program: &mut Program, lock: &mut impl FnMut() -> bool) {
        let mut buffer = vec![0; self.buffer];
        let (mut unprocessed, mut processed) = (0, 0);
        for step in 0.. {
            assert!(step < 10_000, "the event loop spins");
            match self.reader.read(&mut buffer[unprocessed..], program) {
                Ok(0) if unprocessed == 0 => break,
                Ok(got) => unprocessed += got,
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    if unprocessed == 0 {
                        break;
                    }
                }
                Err(error) => panic!("{error}"),
            }
            let held = self.grid().locked;
            if !held && unprocessed < buffer.len() && !lock() {
                continue;
            }
            self.grid().locked = true;
            self.parse(&buffer[..unprocessed]);
            processed += unprocessed;
            unprocessed = 0;
            if processed >= LOCKED {
                break;
            }
        }
        self.grid().locked = false;
    }

    fn is_awake(&self) -> bool {
        recv(self.reader.wake_source(), &mut [0u8; 1], RecvFlags::PEEK).is_ok()
    }

    /// The event loop until nothing is readable.
    fn run(&mut self, mut program: Program, mut lock: impl FnMut() -> bool) {
        for turn in 0.. {
            if program.0.is_empty() && !self.is_awake() {
                return;
            }
            assert!(turn < 10_000, "the event loop wakes for nothing");
            self.pty_read(&mut program, &mut lock);
        }
    }

    fn assert_went_through(&self, output: &[u8]) {
        let grid = self.grid();
        assert_eq!(grid.output, output, "all bytes, in order");
        assert_eq!(grid.acted_at, positions(output), "the action runs between two bytes");
        assert!(self.open.is_empty(), "the parser took each marker");
    }
}

/// The ends of the markers in `output`.
fn positions(output: &[u8]) -> Vec<usize> {
    (0..=output.len())
        .filter(|end| output[..*end].ends_with(MARKER))
        .collect()
}

fn joined<const N: usize>(parts: [&[u8]; N]) -> Vec<u8> {
    parts.concat()
}

#[test]
fn the_action_runs_between_the_marker_and_the_bytes_after_it_in_one_read() {
    let mut panel = Panel::new();
    let output = joined([b"before", MARKER, b"after"]);

    panel.run(Program::of([&output]), || true);

    panel.assert_went_through(&output);
    assert_eq!(panel.grid().acted_at, [6 + MARKER.len()]);
}

#[test]
fn a_marker_that_is_split_at_any_byte_is_found() {
    let output = joined([b"before", MARKER, b"after"]);
    for first in 0..=output.len() {
        for second in first..=output.len() {
            for gap in [false, true] {
                let mut panel = Panel::new();
                let mut program = Program::of([&output[..first], &output[first..second], &output[second..]]);
                program
                    .0
                    .retain(|part| part.as_ref().is_some_and(|part| !part.is_empty()));
                if gap {
                    program.0 = program.0.into_iter().flat_map(|part| [part, None]).collect();
                }

                panel.run(program, || true);

                panel.assert_went_through(&output);
            }
        }
    }
}

#[test]
fn a_lock_that_the_loop_does_not_get_at_once_changes_nothing() {
    let output = joined([b"one", MARKER, b"two", MARKER, MARKER, b"three"]);
    for refused in 1..12 {
        for part in 1..=output.len() {
            let mut panel = Panel::new();
            let mut tries = 0;
            let program = Program(output.chunks(part).map(|part| Some(part.to_vec())).collect());

            panel.run(program, || {
                tries += 1;
                tries % (refused + 1) == 0
            });

            panel.assert_went_through(&output);
        }
    }
}

#[test]
fn a_buffer_of_any_length_gives_all_bytes_and_all_actions() {
    let long = [b'x'; 3 * BUFFER];
    let output = joined([&long, MARKER, &long, MARKER, b"end"]);
    for buffer in 1..=BUFFER {
        let mut panel = Panel::new();
        panel.buffer = buffer;

        panel.run(Program::of([&output]), || true);

        panel.assert_went_through(&output);
    }
}

#[test]
fn an_action_does_not_wait_for_more_output() {
    let mut panel = Panel::new();
    let output = joined([b"before", MARKER]);

    panel.run(Program::of([&output]), || true);

    panel.assert_went_through(&output);
    assert_eq!(panel.grid().acted_at.len(), 1);
    assert!(!panel.is_awake(), "an open wake lets the event loop spin");
}

#[test]
fn a_marker_that_the_parser_holds_back_stops_nothing() {
    let mut panel = Panel::new();
    panel.grid().holds_back = usize::MAX;
    let output = joined([b"before", MARKER, b"after"]);

    panel.run(Program::of([&output, b"more"]), || true);

    assert_eq!(panel.grid().output, joined([&output, b"more"]));
    assert!(panel.grid().acted_at.is_empty(), "no action");
    assert!(!panel.is_awake());
}

#[test]
fn a_title_that_the_parser_held_back_does_not_count_for_the_next_marker() {
    let mut panel = Panel::new();
    panel.grid().holds_back = usize::MAX;
    panel.run(Program::of([MARKER]), || true);

    // The first synchronized update ends in the same read in which a second one holds the next marker.
    panel.grid().holds_back = 1;
    panel.run(Program::of([MARKER, b"after"]), || true);
    assert!(panel.grid().acted_at.is_empty());

    // The parser reports the second title and the third one before the output goes on.
    panel.grid().holds_back = 0;
    panel.run(Program::of([MARKER, b"after"]), || true);
    assert_eq!(panel.grid().acted_at, [3 * MARKER.len() + 5]);
    assert!(panel.open.is_empty());
}

#[test]
fn a_marker_that_cannot_stop_the_output_is_still_a_marker() {
    let mut panel = Panel::new();
    let (no_reader, _) = UnixStream::pair().expect("a socket pair");
    let _signal = std::mem::replace(&mut panel.reader.wake.signal, no_reader);
    let output = joined([b"before", MARKER, b"between", MARKER, b"after"]);

    panel.run(Program::of([&output]), || true);

    assert_eq!(panel.grid().output, output);
    assert!(panel.grid().acted_at.is_empty(), "an action needs a wake");
    assert!(panel.open.is_empty(), "the parser took both markers");
}

#[test]
fn output_that_is_almost_a_marker_goes_through() {
    let output = joined([
        &MARKER[..MARKER.len() - 1],
        b"\x1b\\",
        b"\x1b]0;HORIZON_CLEAR:0f\x07",
        b"\x1b]2;HORIZON_CLEAR:0e\x07",
        b"]2;HORIZON_CLEAR:0f\x07",
        &MARKER[..5],
        &MARKER[..5],
        &MARKER[..5],
    ]);
    let mut panel = Panel::new();

    panel.run(Program::of([&output]), || true);

    assert_eq!(panel.grid().output, output);
    assert!(panel.grid().acted_at.is_empty());
    assert!(!panel.open.take(), "no title is the title of a marker");
    assert_eq!(panel.reader.kept.capacity(), 0, "no bytes are kept");
}

#[test]
fn a_marker_right_after_the_start_of_another_one_is_found() {
    let mut panel = Panel::new();
    let output = joined([&MARKER[..9], MARKER, b"after"]);

    panel.run(Program::of([&output]), || true);

    panel.assert_went_through(&output);
}

#[test]
fn the_end_of_the_program_leaves_no_byte_and_no_action_behind() {
    // The event loop learns of the end after any number of its reads, and then calls `pty_read` one time.
    let output = joined([b"before", MARKER, b"after", MARKER, b"end"]);
    let first = 6 + MARKER.len();
    for calls in 0..8 {
        let mut panel = Panel::new();
        panel.buffer = 4 * BUFFER;
        let mut program = Program::of([&output[..first + 2], &output[first + 2..]]);
        for _ in 0..calls {
            panel.pty_read(&mut program, &mut || true);
        }

        panel.reader.end();
        panel.pty_read(&mut program, &mut || true);

        let grid = panel.grid();
        assert_eq!(grid.output, output, "after {calls} calls");
        assert!(positions(&output).starts_with(&grid.acted_at), "after {calls} calls");
        assert_eq!(grid.acted_at.is_empty(), calls == 0, "after {calls} calls");
        assert!(panel.open.is_empty(), "after {calls} calls");
    }
}

#[test]
fn the_last_read_gives_the_kept_bytes_and_the_output_after_them() {
    // The event loop ends after a read of this length, so a read with only the kept bytes would lose the rest.
    let kept = [b'k'; LOCKED];
    let output = joined([b"before", MARKER, &kept, b"the last output"]);
    let first = output.len() - b"the last output".len();
    let mut panel = Panel::new();
    panel.buffer = 4 * BUFFER;
    let mut program = Program::of([&output[..first], &output[first..]]);
    panel.pty_read(&mut program, &mut || true);

    panel.reader.end();
    panel.pty_read(&mut program, &mut || true);

    panel.assert_went_through(&output);
}

#[test]
fn a_marker_needs_a_first_byte_that_it_has_one_time() {
    assert!(OutputMarker::new(b"").is_none());
    assert!(OutputMarker::new(b"\x1b]2;a\x1b\\").is_none());
    assert!(OutputMarker::new(b"\x1b").is_some());
}
