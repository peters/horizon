//! Real output of Claude Code with a marker at each clear. `recordings/README.md` tells how it was made.

use alacritty_terminal::vte::ansi;
use horizon_conversation::BlockBody;

use super::{
    ClearMark, Grid, OWNER, assert_same_grid, assert_same_screen, is_mark, launch_of, lines, marker, options, plain,
    text, texts,
};
use crate::panel::{PanelId, PanelKind};
use crate::terminal::Terminal;
use crate::{ConversationSource, ConversationWorker};

struct Recording {
    name: &'static str,
    cols: u16,
    bytes: &'static [u8],
}

const ROWS: u16 = 30;
const RECORDINGS: [Recording; 7] = [
    Recording {
        name: "a clear that draws the whole screen again",
        cols: 100,
        bytes: include_bytes!("recordings/typed-100.pty"),
    },
    Recording {
        name: "three clears on one screen, the later ones from the field down",
        cols: 100,
        bytes: include_bytes!("recordings/second-100.pty"),
    },
    Recording {
        name: "three clears on one narrow screen",
        cols: 60,
        bytes: include_bytes!("recordings/second-60.pty"),
    },
    Recording {
        name: "a clear of an empty conversation",
        cols: 100,
        bytes: include_bytes!("recordings/empty-100.pty"),
    },
    Recording {
        name: "a clear below an answer that is longer than the screen",
        cols: 100,
        bytes: LONG,
    },
    Recording {
        name: "a clear that waited in the queue of the program",
        cols: 100,
        bytes: include_bytes!("recordings/queue-100.pty"),
    },
    Recording {
        name: "a clear that a person stopped while its hook ran",
        cols: 100,
        bytes: include_bytes!("recordings/stopped-100.pty"),
    },
];
const LONG: &[u8] = include_bytes!("recordings/long-100.pty");

impl Recording {
    /// The screen that the program had at each of its markers.
    fn screens_at_markers(&self) -> Vec<Grid> {
        let marker = marker();
        let terminal = plain(ROWS, self.cols);
        let mut fed = 0;
        let mut screens = Vec::new();
        for (at, _) in self
            .bytes
            .windows(marker.len())
            .enumerate()
            .filter(|(_, part)| *part == marker.as_bytes())
        {
            terminal.feed_static_bytes(&self.bytes[fed..at]);
            fed = at;
            screens.push(Grid::of(&terminal));
        }
        screens
    }

    fn with_marks(&self) -> Terminal {
        self.replay(launch_of(OWNER))
    }

    fn replay(&self, env: std::collections::HashMap<String, String>) -> Terminal {
        super::Program::attach(options(ROWS, self.cols, env), self.bytes).1
    }
}

#[test]
fn the_screen_after_each_recording_is_the_screen_without_the_marks() {
    for recording in &RECORDINGS {
        let with = Grid::of(&recording.with_marks());
        let without = Grid::of(&recording.replay(std::collections::HashMap::new()));

        assert_same_screen(&with, &without, recording.name);
        assert_eq!(without.marks(), 0, "{}", recording.name);
    }
}

#[test]
fn each_clear_has_one_mark_below_the_screen_that_it_cleared() {
    for recording in &RECORDINGS {
        let screens = recording.screens_at_markers();
        assert!(!screens.is_empty(), "{}", recording.name);

        let history = Grid::of(&recording.with_marks()).history;

        let marks: Vec<usize> = (0..history.len()).filter(|row| is_mark(&history[*row])).collect();
        assert_eq!(marks.len(), screens.len(), "{}", recording.name);
        for (mark, screen) in marks.into_iter().zip(screens) {
            let mut rows = texts(&screen.screen);
            while rows.last().is_some_and(String::is_empty) {
                rows.pop();
            }
            assert_eq!(texts(&history[mark - rows.len()..mark]), rows, "{}", recording.name);
        }
    }
}

#[test]
fn an_answer_that_is_longer_than_the_screen_stays_whole() {
    let recording = RECORDINGS
        .iter()
        .find(|recording| recording.bytes == LONG)
        .expect("the long answer");

    let history = Grid::of(&recording.with_marks()).history;

    let mark = history.iter().position(is_mark).expect("the clear");
    let numbers: Vec<u32> = history[..mark]
        .iter()
        .filter_map(|row| text(row).split_once("- row ")?.1.split(' ').next()?.parse().ok())
        .collect();
    assert_eq!(numbers, (1..=320).collect::<Vec<_>>());
}

#[test]
fn a_recording_gives_the_same_grid_live_and_from_the_holder() {
    for recording in &RECORDINGS {
        let mut wanted = recording.bytes.to_vec();
        wanted.extend_from_slice(b"\x1b[?1049l\r\nafter all");
        let replayed = super::Program::attach(options(ROWS, recording.cols, launch_of(OWNER)), &wanted).1;

        let (mut program, live) = super::Program::attach(options(ROWS, recording.cols, launch_of(OWNER)), b"");
        for part in wanted.chunks(701) {
            program.print(part);
        }
        super::wait_for_text(&live, "after all");

        assert_same_grid(&Grid::of(&live), &Grid::of(&replayed), recording.name);
    }
}

/// Each clear and each message of the person that the Conversation view shows for `terminal`, from the top.
fn conversation(terminal: &Terminal) -> Vec<String> {
    let worker = ConversationWorker::new();
    let mut source = ConversationSource::new(PanelId(9_336), PanelKind::Claude);
    source.update_at(terminal, &worker, true, true, std::time::Instant::now());
    assert!(worker.wait_until_idle(super::BOUND), "the reader is ready");
    source.poll();
    let view = source.history_view().expect("a conversation");
    let bodies = view.document.blocks.iter().map(|block| &block.body);
    bodies
        .filter(|body| matches!(body, BlockBody::Person(_) | BlockBody::Divider(_)))
        .map(|body| format!("{body:?}"))
        .collect()
}

/// The reader shows two clears with no message between them as one line.
#[test]
fn the_conversation_shows_each_clear_below_the_messages_that_it_cleared() {
    const CLEAR: &str = ClearMark::TEXT;
    let wanted: [&[&str]; RECORDINGS.len()] = [
        &["note one", "note two", CLEAR, "note three"],
        &["note one", "note two", CLEAR, "note three", CLEAR, "note four"],
        &["note one", "note two", CLEAR, "note three", CLEAR, "note four"],
        &[CLEAR, "note one"],
        &["note one", "note two", "ROWS 320", CLEAR, "note three"],
        &["note one", "SLOWANSWER note two", CLEAR, "note three"],
        // This recording ends while the program works on the next `/clear`.
        &["note one", "note two", CLEAR, "note three", "/clear"],
    ];
    for (recording, wanted) in RECORDINGS.iter().zip(wanted) {
        let shown = conversation(&recording.with_marks());

        assert_eq!(shown.len(), wanted.len(), "{}: {shown:#?}", recording.name);
        for (shown, wanted) in shown.iter().zip(wanted) {
            assert!(shown.contains(wanted), "{}: {shown} has no {wanted}", recording.name);
        }
    }
}

/// The bytes of a session, and the rows and the cells that its terminal had from each byte on.
type SizedRecording = (&'static str, &'static [u8], usize, &'static [(usize, u16, u16)]);

/// Horizon shows and takes away rows above and below the terminal, so the terminal gets a new size between the clears.
const SIZED: [SizedRecording; 2] = [
    (
        "the panel shows a goal, and at the end a person opens a larger view",
        include_bytes!("recordings/sizes-113.pty"),
        3,
        &[
            (0, 24, 80),
            (0, 32, 110),
            (2_136, 24, 113),
            (10_599, 22, 113),
            (17_821, 24, 113),
            (24_872, 22, 113),
            (31_419, 24, 113),
            (34_801, 22, 113),
            (47_085, 24, 113),
            (47_201, 30, 120),
        ],
    ),
    (
        "one row goes away with the clear and comes back with the next message",
        include_bytes!("recordings/message-120.pty"),
        1,
        &[
            (0, 32, 120),
            (1_447, 34, 120),
            (4_512, 33, 120),
            (9_481, 34, 120),
            (12_197, 33, 120),
        ],
    ),
];

/// A terminal that gets a recording in parts, with the lines up to its newest clear.
struct Replay {
    terminal: Terminal,
    parser: ansi::Processor<ansi::StdSyncHandler>,
    size: (u16, u16),
    cleared: Vec<String>,
    clears: usize,
}

impl Replay {
    fn new(rows: u16, cols: u16) -> Self {
        Self {
            terminal: plain(rows, cols),
            parser: ansi::Processor::default(),
            size: (rows, cols),
            cleared: Vec::new(),
            clears: 0,
        }
    }

    /// Give the terminal a part of its output. A part can end in an escape sequence.
    fn feed(&mut self, bytes: &[u8]) {
        self.parser.advance(&mut *self.terminal.term.lock(), bytes);
    }

    fn resize(&mut self, rows: u16, cols: u16) {
        self.terminal.resize_grid_locked(self.size.1, rows, cols);
        self.size = (rows, cols);
    }

    fn clear(&mut self) {
        self.terminal.clear_for_test();
        let now = lines(&self.terminal);
        let mark = now.iter().rposition(|line| line == ClearMark::TEXT).expect("the clear");
        self.cleared = now[..=mark].to_vec();
        self.clears += 1;
    }

    /// Play a whole session with its sizes and its clears.
    fn play((name, bytes, wanted_clears, sizes): &SizedRecording) -> Self {
        let clears = clears(bytes);
        // Small reads, because a size and a clear come between two of them.
        let mut stops: Vec<usize> = (0..bytes.len()).step_by(701).chain(clears.iter().copied()).collect();
        stops.extend(sizes.iter().map(|size| size.0));
        stops.push(bytes.len());
        stops.sort_unstable();
        stops.dedup();

        let mut replay = Self::new(sizes[0].1, sizes[0].2);
        let mut fed = 0;
        for at in stops {
            replay.feed(&bytes[fed..at]);
            fed = at;
            for (_, rows, cols) in sizes.iter().filter(|size| size.0 == at) {
                replay.resize(*rows, *cols);
            }
            if clears.contains(&at) {
                replay.clear();
            }
            replay.assert_whole(&format!("{name}, at byte {at}"));
        }
        assert_eq!(replay.clears, *wanted_clears, "{name}");
        replay
    }

    /// Each row before the newest clear is there, and so is each mark, and no mark is on the screen.
    #[track_caller]
    fn assert_whole(&self, what: &str) {
        assert_eq!(lines(&self.terminal)[..self.cleared.len()], self.cleared, "{what}");
        let grid = Grid::of(&self.terminal);
        assert_eq!(grid.marks(), self.clears, "{what}");
        assert!(!grid.has_mark_in_view(), "{what}");
    }
}

/// The places directly after each marker in `bytes`.
fn clears(bytes: &[u8]) -> Vec<usize> {
    let marker = marker();
    let ends = 0..bytes.len();
    ends.filter(|at| bytes[..*at].ends_with(marker.as_bytes())).collect()
}

#[test]
fn no_size_of_a_real_session_takes_a_row_or_a_mark_from_the_history() {
    for recording in &SIZED {
        let shown = conversation(&Replay::play(recording).terminal);

        let dividers = shown.iter().filter(|line| line.contains(ClearMark::TEXT)).count();
        assert_eq!(dividers, recording.2, "{}: {shown:#?}", recording.0);
    }
}

/// The program answers each of these sizes with an erased screen, and then its recorded output goes on.
#[test]
fn a_size_at_any_time_after_a_clear_keeps_the_history_of_each_recording() {
    for recording in &RECORDINGS {
        let clears = clears(recording.bytes);
        let mut ends = clears.clone();
        ends.push(recording.bytes.len());
        let mut stops = Vec::new();
        for clear in ends.windows(2) {
            // The erased screen of the new size must not start in an escape sequence, and a line end is no part of one.
            let lines: Vec<usize> = (clear[0]..clear[1])
                .filter(|at| recording.bytes[..*at].ends_with(b"\r\n"))
                .collect();
            stops.push(clear[0]);
            stops.extend(lines.iter().step_by(lines.len().div_ceil(6).max(1)));
            stops.extend(lines.last());
        }
        stops.dedup();
        assert!(stops.len() > 3 * clears.len(), "{}: {stops:?}", recording.name);

        let mut replay = Replay::new(ROWS, recording.cols);
        let mut fed = 0;
        for at in stops {
            replay.feed(&recording.bytes[fed..at]);
            fed = at;
            if clears.contains(&at) {
                replay.clear();
            }
            for (rows, cols) in [
                (ROWS + 2, recording.cols),
                (ROWS - 1, recording.cols),
                (ROWS + 4, recording.cols + 20),
                (24, 113),
                (3, 17),
                (ROWS, recording.cols),
            ] {
                let what = format!("{}, at byte {at}, {rows} rows of {cols} cells", recording.name);
                replay.resize(rows, cols);
                replay.assert_whole(&what);
                replay.feed(super::size::erase(rows).as_bytes());
                replay.assert_whole(&what);
            }
        }
        replay.feed(&recording.bytes[fed..]);
        replay.assert_whole(recording.name);
    }
}

/// In a panel of more than 30 rows, the terminal of the Conversation view follows the height of the panel. One row goes
/// and comes with a strip above it. The program answers each size with the last drawing of the recording.
#[test]
fn one_row_more_or_less_keeps_the_conversation_of_a_large_panel() {
    let session = &SIZED[1];
    let drawing = b"\x1b[H\x1b[38;2;215;119;87m";
    let last = session.1.windows(drawing.len()).rposition(|part| part == drawing);
    let drawing = &session.1[last.expect("the program drew its screen")..];
    let mut replay = Replay::play(session);
    let before = conversation(&replay.terminal);
    assert_eq!(before.len(), 3, "{before:#?}");
    assert!(before[1].contains(ClearMark::TEXT), "{before:#?}");

    for rows in [34, 33, 34, 35, 34, 33, 32, 33, 40, 33] {
        replay.resize(rows, 120);
        replay.assert_whole(&format!("at {rows} rows"));
        replay.feed(&[super::size::erase(rows).as_bytes(), drawing].concat());
        replay.assert_whole(&format!("after the drawing for {rows} rows"));
        assert_eq!(conversation(&replay.terminal), before, "{rows} rows");
    }
}
