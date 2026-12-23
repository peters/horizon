//! Agy opens a form and writes its screen again without a scroll. The rows that
//! had their place above the form are in no terminal row until it closes.

use std::fmt::Write as _;

use horizon_core::PanelKind;

use super::agent::{Agent, Program, SCREEN_ROWS, other_prompt, other_reply};
use super::rig::{Rig, Setup};
use super::{crossed_matrix, matrix};

const RUNNING: &str = "\x1b[33m○\x1b[39m \x1b[1mEditing\x1b[0m 1 file (pier.txt)\r\n";
const ENDED: &str = "\x1b[32m●\x1b[39m \x1b[1mEdited\x1b[0m 1 file (pier.txt)\r\n";

/// A permission form of `rows` screen rows.
fn form(rows: usize) -> String {
    let rule = "─".repeat(118);
    let mut out = format!("\x1b[1mCreate file\x1b[0m\r\n{rule}\r\n\r\n/tide/pier.txt  +{rows}\r\n");
    for row in 1..=rows - 11 {
        let _ = write!(out, "  {row:>2}  +  mark {row:02} of the new file\r\n");
    }
    out.push_str(
        "\r\nAllow creation of this file?\r\n> 1. Yes, allow creation\r\n  2. No, deny creation\r\n\r\n  \
         ↑/↓ Navigate · f full diff · ctrl+r Review\r\nesc to cancel",
    );
    assert_eq!(out.matches("\r\n").count() + 1, rows);
    out
}

/// A finished reply, a new message and a reply with `tool` at its end.
fn start_edit(setup: Setup, tool: &str) -> (Agent, Rig) {
    let mut agent = Agent::of_program(Program::Agy, 40);
    let payload = agent.start("");
    let mut rig = Rig::new(PanelKind::Agy, setup, payload.as_bytes());
    let turn = format!(
        "{}{}",
        other_prompt(Program::Agy, "Turn 0041: write the pier file."),
        other_reply(Program::Agy, 41, 14)
    );
    rig.write(&agent.commit(&turn, ""));
    rig.write(&agent.commit(tool, ""));
    (agent, rig)
}

/// Two forms, one after the other, and the end of the work.
fn answer_forms(agent: &mut Agent, rig: &mut Rig, rows: usize) {
    for file in 1..=2 {
        let known = agent.transcript.len() - RUNNING.len();
        // The row of the tool changes together with the form.
        agent.transcript.truncate(known);
        agent.transcript.push_str(ENDED);
        rig.write(&agent.open_form(&form(rows)));
        assert_kept(rig, &format!("form {file}"));
        rig.write(&agent.close_form(""));
        assert_kept(rig, &format!("closed form {file}"));
        if file == 1 {
            rig.write(&agent.commit(&format!("\r\n  The file {file} is ready.\r\n\r\n{RUNNING}"), ""));
        }
    }
    rig.write(&agent.commit(&format!("\r\n{}", other_reply(Program::Agy, 42, 6)), ""));
}

/// The next tool starts and opens a form that fills the screen before Horizon
/// reads its row. The form shows only that row, which looks like the older one.
fn new_tool_with_form(agent: &mut Agent, rig: &mut Rig) {
    rig.write(&agent.commit("\r\n  The file is ready. The table is next.\r\n\r\n", ""));
    let mut bytes = agent.commit(&RUNNING.replace("pier", "table"), "");
    agent.transcript.truncate(agent.transcript.len() - RUNNING.len() - 1);
    agent.transcript.push_str(&ENDED.replace("pier", "table"));
    bytes.push_str(&agent.open_form(&form(SCREEN_ROWS - 2)));
    rig.write(&bytes);
    assert_kept(rig, "form of a new tool");
    assert_table_is_next(rig);
    rig.write(&agent.close_form(""));
    assert_kept(rig, "closed form of a new tool");
    assert_table_is_next(rig);
}

fn assert_table_is_next(rig: &Rig) {
    let document = rig.panel().conversation().current().expect("a document");
    let text = format!("{:?}", document.blocks);
    assert_eq!(text.matches("The table is next.").count(), 1);
}

/// Each row of the turn is in the conversation one time.
fn assert_kept(rig: &Rig, when: &str) {
    let document = rig.panel().conversation().current().expect("a document");
    let text = format!("{:?}", document.blocks);
    for row in 1..=14 {
        let reading = format!("Reading 0041-{row:02} ");
        assert_eq!(text.matches(&reading).count(), 1, "{when}: {reading}");
    }
}

fn at_the_end(name: &str, rows: usize) {
    crossed_matrix(name, |setup| {
        let (mut agent, mut rig) = start_edit(setup, RUNNING);
        answer_forms(&mut agent, &mut rig, rows);
        assert!(rig.view().is_following_tail());
        rig
    });
}

fn higher_up(name: &str, rows: usize) {
    matrix(name, |setup| {
        let (mut agent, mut rig) = start_edit(setup, RUNNING);
        rig.read_higher(500.0);
        answer_forms(&mut agent, &mut rig, rows);
        rig
    });
}

#[test]
fn a_tall_form_keeps_the_rows_above_it_at_the_end() {
    at_the_end("tall form, at the end", SCREEN_ROWS - 4);
}

#[test]
fn a_tall_form_does_not_move_a_reader_higher_up() {
    higher_up("tall form, higher up", SCREEN_ROWS - 4);
}

#[test]
fn a_form_that_fills_the_screen_keeps_the_end() {
    at_the_end("full form, at the end", SCREEN_ROWS);
}

#[test]
fn a_form_that_fills_the_screen_does_not_move_a_reader_higher_up() {
    higher_up("full form, higher up", SCREEN_ROWS);
}

#[test]
fn a_form_of_a_new_tool_is_not_the_form_of_an_older_one() {
    crossed_matrix("form of a new tool, at the end", |setup| {
        let (mut agent, mut rig) = start_edit(setup, ENDED);
        new_tool_with_form(&mut agent, &mut rig);
        assert!(rig.view().is_following_tail());
        rig
    });
}
