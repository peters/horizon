//! The Conversation view must not move the text that a person reads, unless that
//! person scrolls. Each test drives the full application with a synthetic agent,
//! records every frame and counts the movements that no input asked for.
//!
//! `HORIZON_JUMP_TRACE=1` prints each recorded frame.

mod agent;
mod content;
mod covered;
mod free_space;
mod list_number;
mod long_reply;
mod replay;
mod rig;
mod short;
mod width;

pub(super) use rig::painted_rows;

use std::fmt::Write as _;

use horizon_core::{PanelKind, PanelView};

use agent::Agent;
use rig::{Jump, JumpKind, Rig, Setup};

/// The panel widths, each with one text size. [`matrix`] and [`crossed_matrix`]
/// together cover each width with each text size.
const SETUPS: [(f32, u16); 4] = [(380.0, 100), (800.0, 150), (1600.0, 100), (3000.0, 150)];
const CROSSED_SETUPS: [(f32, u16); 4] = [(380.0, 150), (800.0, 100), (1600.0, 150), (3000.0, 100)];
const TURNS: usize = 40;

/// Run `scenario` for each panel width, and print one table row each. When a
/// scenario has a test for a reader higher up and one for the end of the
/// conversation, one of the two uses [`crossed_matrix`].
fn matrix(name: &str, scenario: impl Fn(Setup) -> Rig) {
    run_matrix(name, SETUPS.into_iter(), scenario);
}

/// [`matrix`] with the other text size for each width.
fn crossed_matrix(name: &str, scenario: impl Fn(Setup) -> Rig) {
    run_matrix(name, CROSSED_SETUPS.into_iter(), scenario);
}

fn run_matrix(name: &str, setups: impl Iterator<Item = (f32, u16)>, scenario: impl Fn(Setup) -> Rig) {
    let mut failures = Vec::new();
    for (width, text_percent) in setups {
        let mut rig = scenario(Setup { width, text_percent });
        let largest = rig.jumps.iter().map(|jump| jump.size.abs()).fold(0.0_f32, f32::max);
        println!(
            "JUMPS|{name}|{width}|{text_percent}|{}|{largest:.0}|{}|{}|{}|{}",
            rig.jumps.len(),
            rig.of_kind(JumpKind::Anchor),
            rig.of_kind(JumpKind::Lost),
            rig.of_kind(JumpKind::Follow),
            rig.of_kind(JumpKind::Reverse),
        );
        if rig.view().is_following_tail() {
            let space = rig.space_at_rest();
            if space > 1.0 {
                failures.push(format!(
                    "{width} pt, {text_percent} %: {space:.1} pt stay free below the end"
                ));
            }
        }
        if let Some(first) = rig.jumps.first() {
            let Jump { frame, kind, size, row } = first;
            failures.push(format!(
                "{width} pt, {text_percent} %: {} jumps, first {kind:?} of {size:.1} pt in frame {frame} at {row:?}",
                rig.jumps.len()
            ));
        }
    }
    assert!(failures.is_empty(), "{name} moved the text:\n{}", failures.join("\n"));
}

fn start(setup: Setup, turns: usize) -> (Agent, Rig) {
    let mut agent = Agent::with_turns(turns);
    let payload = agent.start("");
    let rig = Rig::new(PanelKind::Claude, setup, payload.as_bytes());
    assert!(rig.view().is_following_tail(), "a new view follows the end");
    (agent, rig)
}

/// Rows of a reply that grows by one row for each step.
fn reply_rows(count: usize) -> String {
    let mut out = String::from("● The survey of the outer pier starts now.\r\n\r\n");
    for row in 1..=count {
        let _ = write!(out, "  - Survey point {row:03} holds a clear mark.\r\n");
    }
    out.push_str("\r\n");
    out
}

/// Stream one turn: a prompt, a reply that grows, and the finished turn.
fn stream_turn(agent: &mut Agent, rig: &mut Rig, turn: usize) {
    let bytes = agent.commit(
        &agent::prompt(&format!("Turn {turn:04}: survey the outer pier.")),
        &agent::status(1),
    );
    rig.write(&bytes);
    for step in 1..=12 {
        let bytes = agent.draw(&format!("{}{}", reply_rows(step * 2), agent::status(step)));
        rig.write(&bytes);
    }
    let bytes = agent.commit(&reply_rows(24), "");
    rig.write(&bytes);
}

/// The agent clears the screen and the scrollback and prints everything again.
fn redraw(agent: &mut Agent, rig: &mut Rig, live: &str) {
    let bytes = agent.redraw(live);
    rig.write(&bytes);
}

#[test]
fn a_reply_that_streams_keeps_the_end_in_view() {
    crossed_matrix("stream, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        stream_turn(&mut agent, &mut rig, 41);
        assert!(rig.view().is_following_tail());
        rig
    });
}

#[test]
fn a_reply_that_streams_does_not_move_a_reader_higher_up() {
    matrix("stream, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(1500.0);
        stream_turn(&mut agent, &mut rig, 41);
        rig
    });
}

#[test]
fn a_complete_redraw_does_not_move_a_reader_higher_up() {
    matrix("redraw, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(1500.0);
        for step in 1..=3 {
            redraw(
                &mut agent,
                &mut rig,
                &format!("{}{}", reply_rows(step * 10), agent::status(step)),
            );
        }
        rig
    });
}

#[test]
fn a_complete_redraw_keeps_the_end_in_view() {
    crossed_matrix("redraw, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        for step in 1..=3 {
            redraw(
                &mut agent,
                &mut rig,
                &format!("{}{}", reply_rows(step * 10), agent::status(step)),
            );
        }
        assert!(rig.view().is_following_tail());
        rig
    });
}

#[test]
fn a_redraw_without_a_scrollback_clear_does_not_move_a_reader() {
    crossed_matrix("repeated copy, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(1500.0);
        for step in 1..=3 {
            let copy = agent.start(&agent::status(step));
            rig.write(&format!("\x1b[2J\x1b[H{copy}"));
        }
        rig
    });
}

#[test]
fn a_tool_group_that_grows_and_completes_does_not_move_a_reader() {
    matrix("tools, reader above", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(260.0);
        tool_turn(&mut agent, &mut rig);
        rig
    });
}

#[test]
fn a_tool_group_that_grows_and_completes_keeps_the_end_in_view() {
    crossed_matrix("tools, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        tool_turn(&mut agent, &mut rig);
        assert!(rig.view().is_following_tail());
        rig
    });
}

/// A person reads the answer between two tool groups while the second one grows.
#[test]
fn a_reader_inside_the_active_turn_stays_in_place() {
    matrix("tools, inside the turn", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        let first = format!("{}{}", agent::prompt("Turn 0041: check the piers."), reply_rows(30));
        let bytes = agent.commit(&first, &agent::status(1));
        rig.write(&bytes);
        let bytes = agent.draw(&format!("{}{}", agent::tools(41, 8), agent::status(2)));
        rig.write(&bytes);
        rig.read_higher(150.0);
        for step in 9..=14 {
            let bytes = agent.draw(&format!("{}{}", agent::tools(41, step), agent::status(step)));
            rig.write(&bytes);
        }
        let bytes = agent.commit(&agent::tools(41, 14), &agent::status(20));
        rig.write(&bytes);
        let bytes = agent.commit(&reply_rows(6), "");
        rig.write(&bytes);
        rig
    });
}

fn tool_turn(agent: &mut Agent, rig: &mut Rig) {
    let bytes = agent.commit(&agent::prompt("Turn 0041: check the piers."), &agent::status(1));
    rig.write(&bytes);
    for step in 1..=6 {
        let bytes = agent.draw(&format!("{}{}", agent::tools(41, step), agent::status(step)));
        rig.write(&bytes);
    }
    let bytes = agent.commit(&agent::tools(41, 6), &agent::status(8));
    rig.write(&bytes);
    let bytes = agent.commit(&reply_rows(6), "");
    rig.write(&bytes);
}

fn table_and_code(agent: &mut Agent, rig: &mut Rig) {
    let bytes = agent.commit(&agent::prompt("Turn 0041: list the stations."), &agent::status(1));
    rig.write(&bytes);
    for rows in 1..=8 {
        let live = format!(
            "● Stations.\r\n\r\n{}\r\n{}",
            agent::table(41, rows),
            agent::status(rows)
        );
        let bytes = agent.draw(&live);
        rig.write(&bytes);
    }
    let bytes = agent.commit(
        &format!("● Stations.\r\n\r\n{}\r\n", agent::table(41, 8)),
        &agent::status(9),
    );
    rig.write(&bytes);
    let mut code = String::from("● Script.\r\n\r\n  ```sh\r\n");
    for line in 1..=8 {
        let _ = write!(code, "  measure --station {line:02}\r\n");
        let bytes = agent.draw(&format!("{code}\r\n{}", agent::status(10 + line)));
        rig.write(&bytes);
    }
    code.push_str("  ```\r\n\r\n");
    let bytes = agent.commit(&code, "");
    rig.write(&bytes);
}

#[test]
fn a_table_and_a_code_block_that_grow_keep_the_end_in_view() {
    crossed_matrix("table and code, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        table_and_code(&mut agent, &mut rig);
        assert!(rig.view().is_following_tail());
        rig
    });
}

#[test]
fn a_table_and_a_code_block_that_grow_do_not_move_a_reader() {
    matrix("table and code, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(200.0);
        table_and_code(&mut agent, &mut rig);
        rig
    });
}

#[test]
fn a_question_card_that_comes_and_goes_does_not_move_a_reader() {
    matrix("question, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(400.0);
        question_round(&mut agent, &mut rig);
        rig
    });
}

#[test]
fn a_question_card_that_comes_and_goes_keeps_the_end_in_view() {
    crossed_matrix("question, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        question_round(&mut agent, &mut rig);
        assert!(rig.view().is_following_tail());
        rig
    });
}

fn question_round(agent: &mut Agent, rig: &mut Rig) {
    for round in 1..=2 {
        let bytes = agent.commit(&agent::prompt(&format!("Clean pier {round}.")), &agent::status(round));
        rig.write(&bytes);
        let erase = agent.erase();
        rig.write(&format!("{erase}{}", agent::question()));
        let rows = agent::question().matches("\r\n").count();
        let answer = format!("● Bash(clean-pier {round})\r\n  ⎿  Clean {round}.\r\n\r\n");
        let next = agent.start_after(rows, &answer, &agent::status(round + 1));
        rig.write(&next);
        let bytes = agent.commit(&reply_rows(3), "");
        rig.write(&bytes);
    }
}

#[test]
fn a_status_line_that_flickers_does_not_move_a_reader() {
    matrix("status and queue, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(400.0);
        for step in 1..=4 {
            let bytes = agent.draw(&agent::status(step));
            rig.write(&bytes);
            let bytes = agent.draw("");
            rig.write(&bytes);
        }
        rig
    });
}

#[test]
fn a_composer_that_grows_and_shrinks_does_not_move_a_reader() {
    matrix("composer, higher up", |setup| {
        let (_agent, mut rig) = start(setup, TURNS);
        rig.read_higher(400.0);
        rig.set_draft("one\ntwo\nthree\nfour\nfive");
        rig.set_draft("");
        rig
    });
}

#[test]
fn a_new_panel_height_does_not_move_a_reader() {
    matrix("panel height, higher up", |setup| {
        let (_agent, mut rig) = start(setup, TURNS);
        rig.read_higher(400.0);
        for height in [700.0, 640.0, 560.0, 660.0, 760.0] {
            rig.set_height(height);
        }
        rig
    });
}

#[test]
fn a_width_change_and_back_returns_a_reader_to_the_same_row() {
    crossed_matrix("panel width and back, higher up", |setup| {
        let (_agent, mut rig) = start(setup, TURNS);
        rig.read_higher(900.0);
        let before = rig.last_sample();
        rig.intended(|rig| {
            for step in 1_u8..=6 {
                rig.set_width(setup.width - f32::from(step) * 8.0);
            }
            rig.set_width(setup.width);
        });
        rig.compare_with(&before);
        rig
    });
}

#[test]
fn a_switch_to_the_terminal_and_back_does_not_move_a_reader() {
    matrix("terminal and back, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(900.0);
        rig.set_view(PanelView::Terminal);
        let bytes = agent.commit(&reply_rows(12), "");
        rig.feed(&bytes);
        rig.run_frames(rig::TERMINAL_FRAMES);
        rig.set_view(PanelView::Conversation);
        rig
    });
}

#[test]
fn a_full_screen_program_does_not_move_a_reader() {
    crossed_matrix("alternate screen, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(900.0);
        rig.write("\x1b[?1049h\x1b[2J\x1b[Heditor row\r\n");
        rig.write("\x1b[?1049l");
        let bytes = agent.commit(&reply_rows(4), "");
        rig.write(&bytes);
        rig
    });
}

#[test]
fn a_change_of_window_focus_does_not_move_a_reader() {
    crossed_matrix("focus, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(900.0);
        rig.set_focus(false);
        stream_turn(&mut agent, &mut rig, 41);
        rig.set_focus(true);
        rig.run_to_rest();
        rig
    });
}

#[test]
fn a_canvas_zoom_and_back_returns_a_reader_to_the_same_row() {
    matrix("canvas zoom and back, higher up", |setup| {
        let (_agent, mut rig) = start(setup, TURNS);
        rig.read_higher(900.0);
        let before = rig.last_sample();
        rig.intended(|rig| {
            for zoom in [0.9, 0.7, 0.5, 0.8, 1.0] {
                rig.set_zoom(zoom);
            }
        });
        rig.compare_with(&before);
        rig
    });
}

/// The program can stop between the erase and the new rows of its live region.
fn half_drawn(agent: &mut Agent, rig: &mut Rig) {
    let live = |step: usize| format!("{}{}", reply_rows(8 + step), agent::status(step));
    let bytes = agent.commit(&agent::prompt("Turn 0041: survey."), &live(0));
    rig.write(&bytes);
    for step in 1..=4 {
        let bytes = agent.draw(&live(step));
        let erased = bytes.find("\x1b[J").map_or(0, |at| at + 3);
        let middle = erased + bytes[erased..].find("point 004").unwrap_or(0);
        rig.write_part(&bytes[..erased]);
        rig.write_part(&bytes[erased..middle]);
        rig.write_part(&bytes[middle..]);
        rig.run_to_rest();
    }
}

#[test]
fn a_half_drawn_live_region_keeps_the_end_in_view() {
    crossed_matrix("half drawn, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        half_drawn(&mut agent, &mut rig);
        assert!(rig.view().is_following_tail());
        rig
    });
}

#[test]
fn a_half_drawn_live_region_does_not_move_a_reader() {
    matrix("half drawn, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(300.0);
        half_drawn(&mut agent, &mut rig);
        rig
    });
}

#[test]
fn a_composer_that_grows_and_shrinks_keeps_the_end_in_view() {
    crossed_matrix("composer, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.set_draft("one\ntwo\nthree\nfour\nfive");
        rig.set_draft("");
        stream_turn(&mut agent, &mut rig, 41);
        assert!(rig.view().is_following_tail());
        rig
    });
}

#[test]
fn a_status_line_that_flickers_keeps_the_end_in_view() {
    crossed_matrix("status and queue, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        for step in 1..=4 {
            let bytes = agent.draw(&agent::status(step));
            rig.write(&bytes);
            let bytes = agent.draw("");
            rig.write(&bytes);
        }
        assert!(rig.view().is_following_tail());
        rig
    });
}

#[test]
fn older_history_that_loads_does_not_move_a_reader() {
    matrix("older history", |setup| {
        let (_agent, mut rig) = start(setup, 320);
        rig.scroll_through(6000.0);
        rig
    });
}
