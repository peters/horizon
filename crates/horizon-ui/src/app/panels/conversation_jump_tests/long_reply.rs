//! The height of a reply with a long script is an estimate after each new word.
//! The view must show new words at once, and the text must not move.

use std::fmt::Write as _;

use horizon_core::PanelKind;

use super::agent::{Agent, Program, other_prompt, other_status};
use super::matrix;
use super::rig::{Rig, Setup};

/// More lines than a message area shows.
const SCRIPT_LINES: usize = 140;

fn long_reply(program: Program) -> String {
    let (mark, fence, end) = match program {
        Program::Claude => ("● ", "  ```sh\r\n", "  ```\r\n"),
        Program::Codex => ("\x1b[2m• \x1b[0m", "  ```sh\r\n", "  ```\r\n"),
        Program::Agy => ("  ", "  ```sh\r\n", "  ```\r\n"),
    };
    let mut out = format!("{mark}The script reads each gauge of the pier.\r\n\r\n{fence}");
    for line in 1..=SCRIPT_LINES {
        let _ = write!(out, "  read-gauge --id {line:04}\r\n");
    }
    out.push_str(end);
    out.push_str("\r\n  Start it at noon.\r\n\r\n");
    for row in 1..=6 {
        let _ = write!(out, "  - Pier mark {row:02} is ready.\r\n");
    }
    out
}

/// agy shows a status row without a tool while it writes. A tool row here has the
/// same text as the tool row of the turn before, and the rig reads the text.
fn status(program: Program, step: usize) -> String {
    match program {
        Program::Agy => String::from("\x1b[33m⡿\x1b[39m Generating...\r\n\r\n"),
        Program::Claude | Program::Codex => other_status(program, step, false),
    }
}

/// A write that only adds words shows in the frames that follow it. The view does
/// not keep the last document, as it does while an agent draws again.
fn show_at_once(rig: &mut Rig, bytes: &str, words: &str) {
    rig.write_part(bytes);
    assert!(!rig.holds_document(), "the view still shows the text before {words:?}");
}

/// The last word of a long reply comes in the same write in which the status row
/// goes away, so the text changes and the viewport gets higher in one frame.
fn end_reply(kind: PanelKind, program: Program, setup: Setup, higher: f32) -> Rig {
    let mut agent = Agent::of_program(program, 20);
    let payload = agent.start("");
    let mut rig = Rig::new(kind, setup, payload.as_bytes());
    let turn = format!(
        "{}{}",
        other_prompt(program, "Turn 0021: write the script."),
        long_reply(program)
    );
    rig.write(&agent.commit(&turn, &status(program, 1)));
    if higher > 0.0 {
        rig.read_higher(higher);
    }
    for (step, words) in ["  The pier", "  The pier is ready"].into_iter().enumerate() {
        let live = format!("{words}\r\n\r\n{}", status(program, step + 2));
        show_at_once(&mut rig, &agent.draw(&live), words);
    }
    let last = "  The pier is ready now.";
    show_at_once(&mut rig, &agent.commit(&format!("{last}\r\n\r\n"), ""), last);
    // Longer than the time for which a view can keep the last document.
    rig.run_frames(30);
    rig
}

#[test]
fn the_end_of_a_long_claude_reply_does_not_move_the_text() {
    matrix("end of a long reply, Claude", |setup| {
        end_reply(PanelKind::Claude, Program::Claude, setup, 0.0)
    });
}

#[test]
fn the_end_of_a_long_codex_reply_does_not_move_the_text() {
    matrix("end of a long reply, Codex", |setup| {
        end_reply(PanelKind::Codex, Program::Codex, setup, 0.0)
    });
}

#[test]
fn the_end_of_a_long_agy_reply_does_not_move_the_text() {
    matrix("end of a long reply, agy", |setup| {
        end_reply(PanelKind::Agy, Program::Agy, setup, 0.0)
    });
}

#[test]
fn the_end_of_a_long_reply_does_not_move_a_reader_higher_up() {
    matrix("end of a long reply, higher up", |setup| {
        end_reply(PanelKind::Claude, Program::Claude, setup, 60.0)
    });
}
