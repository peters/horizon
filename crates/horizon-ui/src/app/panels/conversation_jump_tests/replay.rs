//! Replay of recorded terminal output, with its own timing.
//!
//! `HORIZON_JUMP_STREAMS` names a folder. Each recording has `NAME.bin` (the
//! bytes of the terminal), `NAME.idx` (rows of "milliseconds offset length") and
//! `NAME.json` (`cols`, `rows` and `agent`). A recording can hold a private
//! conversation, so this test prints no text of it.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::PanelKind;

use super::rig::{Rig, Setup};

const SYNC_START: &[u8] = b"\x1b[?2026h";
const SYNC_END: &[u8] = b"\x1b[?2026l";
/// Time after which the terminal shows an update that has no end.
const SYNC_LIMIT_MS: u64 = 150;
/// Longest wait of the replay when the agent writes nothing.
const LONGEST_PAUSE_MS: u64 = 1_500;
const WIDTHS: [f32; 2] = [800.0, 3_000.0];
const FRAME: Duration = Duration::from_micros(16_667);
/// Distance from the end of a person who reads higher up.
const ROOM: f32 = 400.0;

/// Bytes that the terminal shows at one time.
#[derive(Debug, PartialEq, Eq)]
struct Part {
    at_ms: u64,
    bytes: Vec<u8>,
}

/// Cut a recording into parts that the terminal can show: no part ends in an
/// escape sequence or in a character, and a synchronized update is one part.
fn parts(chunks: impl IntoIterator<Item = (u64, Vec<u8>)>) -> Vec<Part> {
    let mut out = Vec::new();
    let mut waiting: Vec<u8> = Vec::new();
    let mut open_since = None;
    for (at_ms, bytes) in chunks {
        if let Some(since) = open_since
            && at_ms >= since + SYNC_LIMIT_MS
        {
            flush(&mut waiting, since + SYNC_LIMIT_MS, &mut out);
            open_since = None;
        }
        waiting.extend_from_slice(&bytes);
        let last_start = rfind(&waiting, SYNC_START);
        let last_end = rfind(&waiting, SYNC_END);
        if last_start > last_end {
            open_since.get_or_insert(at_ms);
        } else {
            open_since = None;
            flush(&mut waiting, at_ms, &mut out);
        }
    }
    out
}

fn rfind(bytes: &[u8], mark: &[u8]) -> Option<usize> {
    bytes.windows(mark.len()).rposition(|window| window == mark)
}

/// Move the complete sequences of `waiting` to a new part, without the marks
/// of the synchronized updates.
fn flush(waiting: &mut Vec<u8>, at_ms: u64, out: &mut Vec<Part>) {
    let rest = waiting.split_off(complete_length(waiting));
    let whole = std::mem::replace(waiting, rest);
    let mut bytes = Vec::with_capacity(whole.len());
    let mut left = whole.as_slice();
    while !left.is_empty() {
        if let Some(rest) = left.strip_prefix(SYNC_START).or_else(|| left.strip_prefix(SYNC_END)) {
            left = rest;
        } else {
            bytes.push(left[0]);
            left = &left[1..];
        }
    }
    if !bytes.is_empty() {
        out.push(Part { at_ms, bytes });
    }
}

/// Length of `bytes` without a sequence or a character that is cut at the end.
fn complete_length(bytes: &[u8]) -> usize {
    let mut at = 0;
    while at < bytes.len() {
        let Some(length) = unit_length(&bytes[at..]) else {
            return at;
        };
        at += length;
    }
    at
}

fn unit_length(bytes: &[u8]) -> Option<usize> {
    let position = |found: &dyn Fn(u8) -> bool| bytes.iter().skip(2).position(|&byte| found(byte)).map(|at| at + 3);
    match (bytes[0], bytes.get(1)) {
        (0x1b, None) => None,
        (0x1b, Some(b'[')) => position(&|byte| (0x40..=0x7e).contains(&byte)),
        (0x1b, Some(b']' | b'P' | b'_' | b'^')) => {
            let bell = position(&|byte| byte == 0x07);
            let mark = bytes.windows(2).position(|pair| pair == b"\x1b\\").map(|at| at + 2);
            bell.into_iter().chain(mark).min()
        }
        (0x1b, Some(b'(' | b')' | b'#' | b' ')) => (bytes.len() >= 3).then_some(3),
        (0x1b, Some(_)) => Some(2),
        (first, _) => {
            let length = match first {
                0xc0..=0xdf => 2,
                0xe0..=0xef => 3,
                0xf0..=0xf7 => 4,
                _ => 1,
            };
            (bytes.len() >= length).then_some(length)
        }
    }
}

struct Recording {
    name: String,
    kind: PanelKind,
    size: (u16, u16),
    parts: Vec<Part>,
}

fn load(index: &Path) -> Recording {
    let bytes = std::fs::read(index.with_extension("bin")).expect("read the bytes");
    let rows = std::fs::read_to_string(index).expect("read the index");
    let about: serde_json::Value =
        serde_json::from_slice(&std::fs::read(index.with_extension("json")).expect("read the size"))
            .expect("valid JSON");
    let number = |name: &str| {
        about[name]
            .as_u64()
            .and_then(|value| u16::try_from(value).ok())
            .expect("a terminal size")
    };
    let chunks = rows.lines().filter_map(|row| {
        let mut numbers = row.split_whitespace().map(|number| number.parse::<u64>().ok());
        let (at_ms, offset, length) = (numbers.next()??, numbers.next()??, numbers.next()??);
        let start = usize::try_from(offset).ok()?;
        let end = start.checked_add(usize::try_from(length).ok()?)?;
        Some((at_ms, bytes.get(start..end)?.to_vec()))
    });
    Recording {
        name: index.file_stem().expect("a name").to_string_lossy().into_owned(),
        kind: match about["agent"].as_str() {
            Some("claude") => PanelKind::Claude,
            Some("codex") => PanelKind::Codex,
            _ => PanelKind::Agy,
        },
        size: (number("rows"), number("cols")),
        parts: parts(chunks),
    }
}

/// Blocks of the end that a jump report shows.
const REPORTED_BLOCKS: usize = 6;

/// Kind and length of the last blocks. The text itself stays out, unless the
/// frame trace is on.
fn end_of_document(rig: &Rig) -> String {
    let Some(document) = rig.panel().conversation().current() else {
        return String::new();
    };
    let first = document.blocks.len().saturating_sub(REPORTED_BLOCKS);
    let mut out = format!("{} blocks", document.blocks.len());
    for block in &document.blocks[first..] {
        let body = format!("{:?}", block.body);
        let kind = body.split(['(', ' ', '{']).next().unwrap_or_default();
        let _ = write!(out, " / {kind} {}", body.len());
        if rig.trace {
            let end: String = body
                .chars()
                .rev()
                .take(160)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            let _ = write!(out, " <{end}>");
        }
    }
    if rig.trace {
        let terminal = rig.panel().terminal().expect("terminal");
        let _ = write!(out, "\n  screen, {} rows above\n", terminal.history_size());
        for row in terminal.viewport_text() {
            let _ = writeln!(out, "  | {row}");
        }
    }
    out
}

struct Replay {
    rig: Rig,
    /// Frame time in seconds of each hold of the last document.
    holds: Vec<f64>,
    slowest_frame: Duration,
    /// Recorded time in milliseconds of each jump, and the end of the document
    /// before and after it.
    jump_places: Vec<(u64, String)>,
    read_higher: bool,
}

/// Show `recording` with its own timing and record each frame.
fn replay(recording: &Recording, setup: Setup, higher_up: bool) -> Replay {
    let mut run = Replay {
        rig: Rig::recorded(recording.kind, setup, recording.size),
        holds: Vec::new(),
        slowest_frame: Duration::ZERO,
        jump_places: Vec::new(),
        read_higher: false,
    };
    let mut held_for = 0.0;
    let mut recorded_ms = recording.parts.first().map_or(0, |part| part.at_ms);
    let end_ms = recording.parts.last().map_or(0, |part| part.at_ms) + LONGEST_PAUSE_MS;
    let mut parts = recording.parts.iter().peekable();
    let mut left_ms = 0.0;
    let mut last_frame = Instant::now();
    let (mut revision, mut old_end, mut new_end) = (None, String::new(), String::new());
    while recorded_ms < end_ms {
        std::thread::sleep(FRAME.saturating_sub(last_frame.elapsed()));
        let passed = last_frame.elapsed();
        last_frame = Instant::now();
        left_ms += passed.as_secs_f64() * 1_000.0;
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        let whole_ms = left_ms as u64;
        left_ms = left_ms.fract();
        recorded_ms += whole_ms;
        if let Some(next) = parts.peek() {
            recorded_ms = recorded_ms.max(next.at_ms.saturating_sub(LONGEST_PAUSE_MS));
        }
        while let Some(part) = parts.next_if(|part| part.at_ms <= recorded_ms) {
            run.rig.feed_raw(&part.bytes);
        }
        run.rig.step_recorded(passed.as_secs_f64(), recording.size);
        run.slowest_frame = run.slowest_frame.max(last_frame.elapsed());
        let now = run
            .rig
            .panel()
            .conversation()
            .current()
            .map(|document| document.revision);
        if now != revision {
            revision = now;
            old_end = std::mem::replace(&mut new_end, end_of_document(&run.rig));
        }
        run.jump_places.resize_with(run.rig.jumps.len(), || {
            (recorded_ms, format!("{old_end}\n  now {new_end}"))
        });
        if run.rig.holds_document() {
            held_for += passed.as_secs_f64();
        } else if held_for > 0.0 {
            run.holds.push(std::mem::take(&mut held_for));
        }
        if higher_up && !run.read_higher && run.rig.room_above() > 2.0 * ROOM {
            run.read_higher = run.rig.leave_end(ROOM);
            last_frame = Instant::now();
        }
    }
    if held_for > 0.0 {
        run.holds.push(held_for);
    }
    run
}

fn recordings() -> Vec<PathBuf> {
    let folder = std::env::var_os("HORIZON_JUMP_STREAMS").expect("HORIZON_JUMP_STREAMS names a folder");
    let only = std::env::var("HORIZON_JUMP_ONLY").ok();
    let mut files: Vec<PathBuf> = std::fs::read_dir(folder)
        .expect("read the folder")
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|kind| kind == "idx"))
        .filter(|path| only.is_none() || path.file_stem().and_then(|name| name.to_str()) == only.as_deref())
        .collect();
    files.sort();
    files
}

#[test]
#[ignore = "needs recordings of terminal output in HORIZON_JUMP_STREAMS"]
fn recorded_sessions_do_not_move_the_text() {
    let mut moved = 0;
    for file in recordings() {
        let recording = load(&file);
        for width in WIDTHS {
            for higher_up in [false, true] {
                let setup = Setup {
                    width,
                    text_percent: 100,
                };
                let run = replay(&recording, setup, higher_up);
                let place = match (higher_up, run.read_higher) {
                    (false, _) => "at the end",
                    (true, true) => "higher up",
                    (true, false) => "too short",
                };
                let name = &recording.name;
                println!(
                    "REPLAY|{name}|{place}|{width}|{}|{}|{}|{:.3}|{}",
                    run.rig.jumps.len(),
                    run.rig.closing_moves.len(),
                    run.holds.len(),
                    run.holds.iter().copied().fold(0.0, f64::max),
                    run.slowest_frame.as_millis(),
                );
                for (jump, (at_ms, ends)) in run.rig.jumps.iter().zip(&run.jump_places) {
                    println!(
                        "MOVED|{name}|{place}|{width}|{at_ms} ms|{:?}|{:.1}|{}\n  was {ends}",
                        jump.kind, jump.size, jump.row
                    );
                }
                for hold in &run.holds {
                    println!("HOLD|{name}|{place}|{width}|{hold:.3}");
                }
                moved += run.rig.jumps.len();
            }
        }
    }
    assert_eq!(moved, 0, "the recorded sessions moved the text");
}

#[test]
fn a_synchronized_update_is_one_part() {
    let chunks = [
        (10, b"one\x1b[?2026hred".to_vec()),
        (30, b"raw\x1b[?20".to_vec()),
        (40, b"26ltwo".to_vec()),
    ];
    assert_eq!(
        parts(chunks),
        [Part {
            at_ms: 40,
            bytes: b"oneredrawtwo".to_vec()
        }]
    );
}

#[test]
fn an_update_without_an_end_shows_after_its_limit() {
    let chunks = [(10, b"\x1b[?2026hslow".to_vec()), (400, b"late".to_vec())];
    let shown: Vec<(u64, Vec<u8>)> = parts(chunks).into_iter().map(|part| (part.at_ms, part.bytes)).collect();
    assert_eq!(shown, [(160, b"slow".to_vec()), (400, b"late".to_vec())]);
}

#[test]
fn a_cut_sequence_waits_for_its_end() {
    let chunks = [
        (1, b"a\x1b[3".to_vec()),
        (2, b"1mb\xe2\x94".to_vec()),
        (3, b"\x80".to_vec()),
    ];
    let shown: Vec<Vec<u8>> = parts(chunks).into_iter().map(|part| part.bytes).collect();
    assert_eq!(shown, [b"a".to_vec(), b"\x1b[31mb".to_vec(), "─".as_bytes().to_vec()]);
}
