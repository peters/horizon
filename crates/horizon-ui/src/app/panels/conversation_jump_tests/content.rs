//! Pictures, queued messages, opened tool groups, compaction and the other agents.

use horizon_core::PanelKind;

use super::agent::{self, Agent, CLEAR_ALL, Program};
use super::rig::{Rig, Setup};
use super::{TURNS, crossed_matrix, matrix, reply_rows, start};

fn picture() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 320, 240);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer
        .write_image_data(&[40, 120, 160, 255].repeat(320 * 240))
        .expect("png data");
    drop(writer);
    bytes
}

fn picture_turn(turn: usize) -> String {
    format!(
        "{}● Chart of pier {turn:04}:\r\n  ![Chart](pier-{}.png)\r\n\r\n",
        agent::prompt(&format!("Turn {turn:04}: draw pier {turn:04}.")),
        turn % 8
    )
}

fn start_with_pictures(setup: Setup) -> (Agent, Rig) {
    let mut agent = Agent::with_turns(10);
    for turn in 11..=30 {
        agent.transcript.push_str(&picture_turn(turn));
        agent.transcript.push_str(&agent::finished_turn(turn + 100));
    }
    let payload = agent.start("");
    let names: Vec<String> = (0..8).map(|index| format!("pier-{index}.png")).collect();
    let files: Vec<(&str, Vec<u8>)> = names.iter().map(|name| (name.as_str(), picture())).collect();
    let rig = Rig::with_files(PanelKind::Claude, setup, payload.as_bytes(), &files);
    (agent, rig)
}

#[test]
fn a_picture_that_loads_late_does_not_move_a_reader() {
    matrix("late picture, higher up", |setup| {
        let (_agent, mut rig) = start_with_pictures(setup);
        let end = rig.view().scroll_offset_y();
        for step in 1_u8..=12 {
            rig.visit(end - 170.0 * f32::from(step));
        }
        assert!(!rig.view().is_following_tail());
        rig
    });
}

#[test]
fn a_picture_that_loads_late_keeps_the_end_in_view() {
    crossed_matrix("late picture, at the end", |setup| {
        let (mut agent, mut rig) = start_with_pictures(setup);
        for turn in 31..=33 {
            let bytes = agent.commit(&picture_turn(turn), &agent::status(turn));
            rig.write(&bytes);
            rig.run_frames(12);
        }
        assert!(rig.view().is_following_tail());
        rig
    });
}

fn queue_round(agent: &mut Agent, rig: &mut Rig) {
    let bytes = agent.commit(&agent::prompt("Turn 0041: check the piers."), &agent::status(1));
    rig.write(&bytes);
    for count in 1..=3 {
        agent.waiting.push(format!("Then check harbour {count:02}."));
        let bytes = agent.draw(&agent::status(1 + count));
        rig.write(&bytes);
    }
    // The program takes the messages, one at a time, and answers each.
    let mut turn = 50;
    while !agent.waiting.is_empty() {
        let text = agent.waiting.remove(0);
        turn += 1;
        let reply = agent::other_reply(Program::Claude, turn, 2);
        let bytes = agent.commit(&format!("{reply}{}", agent::prompt(&text)), &agent::status(9));
        rig.write(&bytes);
    }
    let bytes = agent.commit(&reply_rows(3), "");
    rig.write(&bytes);
}

#[test]
fn messages_that_wait_and_leave_do_not_move_a_reader() {
    matrix("queue, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(400.0);
        queue_round(&mut agent, &mut rig);
        rig
    });
}

#[test]
fn messages_that_wait_and_leave_keep_the_end_in_view() {
    crossed_matrix("queue, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        queue_round(&mut agent, &mut rig);
        assert!(rig.view().is_following_tail());
        rig
    });
}

/// The rows of the open group are part of the text that the person reads.
#[test]
fn an_open_tool_group_stays_open_and_in_place_when_the_agent_prints_again() {
    matrix("open group, redraw", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(120.0);
        rig.intended(|rig| rig.click_row("3 tool calls"));
        let open = rig.last_sample().rows.len();
        for step in 1..=3 {
            let bytes = agent.redraw(&agent::status(step));
            rig.write(&bytes);
        }
        assert!(rig.last_sample().rows.len() + 1 >= open, "the group is closed");
        rig
    });
}

/// A compaction prints a notice and the last turns. The older turns are gone.
fn compact(agent: &mut Agent, rig: &mut Rig) {
    let mut kept = String::from("✻ Conversation compacted (ctrl+o for history)\r\n\r\n");
    for turn in TURNS - 7..=TURNS {
        kept.push_str(&agent::finished_turn(turn));
    }
    agent.transcript = kept;
    let copy = agent.start(&agent::status(3));
    rig.write(&format!("{CLEAR_ALL}{copy}"));
    let bytes = agent.commit(&reply_rows(3), "");
    rig.write(&bytes);
}

#[test]
fn a_compaction_does_not_move_a_reader() {
    matrix("compaction, higher up", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(700.0);
        compact(&mut agent, &mut rig);
        rig
    });
}

/// The held text stays although the new transcript does not hold it.
#[test]
fn a_compaction_that_removes_the_text_keeps_it_on_the_screen() {
    crossed_matrix("compaction, text removed", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        rig.read_higher(5000.0);
        compact(&mut agent, &mut rig);
        rig
    });
}

#[test]
fn a_compaction_keeps_the_end_in_view() {
    crossed_matrix("compaction, at the end", |setup| {
        let (mut agent, mut rig) = start(setup, TURNS);
        compact(&mut agent, &mut rig);
        assert!(rig.view().is_following_tail());
        rig
    });
}

fn other_agent(program: Program, setup: Setup, read_higher: f32) -> Rig {
    let kind = if program == Program::Codex {
        PanelKind::Codex
    } else {
        PanelKind::Agy
    };
    let mut agent = Agent::of_program(program, TURNS);
    let payload = agent.start("");
    let mut rig = Rig::new(kind, setup, payload.as_bytes());
    if read_higher > 0.0 {
        rig.read_higher(read_higher);
    }
    let prompt = agent::other_prompt(program, "Turn 0041: check the piers.");
    let bytes = agent.commit(&prompt, &agent::other_status(program, 1, false));
    rig.write(&bytes);
    for step in 1..=8 {
        let live = format!(
            "{}{}",
            agent::other_reply(program, 41, step * 2),
            agent::other_status(program, step, step % 4 >= 2)
        );
        let bytes = agent.draw(&live);
        rig.write(&bytes);
    }
    let bytes = agent.commit(&agent::other_reply(program, 41, 16), "");
    rig.write(&bytes);
    let bytes = agent.redraw("");
    rig.write(&bytes);
    assert_eq!(rig.view().is_following_tail(), read_higher <= 0.0);
    rig
}

#[test]
fn a_codex_turn_does_not_move_a_reader() {
    matrix("codex, higher up", |setup| other_agent(Program::Codex, setup, 700.0));
}

#[test]
fn a_codex_turn_keeps_the_end_in_view() {
    crossed_matrix("codex, at the end", |setup| other_agent(Program::Codex, setup, 0.0));
}

#[test]
fn an_agy_turn_does_not_move_a_reader() {
    matrix("agy, higher up", |setup| other_agent(Program::Agy, setup, 700.0));
}

#[test]
fn an_agy_turn_keeps_the_end_in_view() {
    crossed_matrix("agy, at the end", |setup| other_agent(Program::Agy, setup, 0.0));
}

/// The new copy starts with its last page, so the view loads the older pages again.
#[test]
fn a_redraw_does_not_move_a_reader_in_an_older_page() {
    matrix("older page, redraw", |setup| {
        let (mut agent, mut rig) = start(setup, 320);
        rig.scroll_through(6000.0);
        rig.read_higher(200.0);
        for step in 1..=2 {
            let bytes = agent.redraw(&agent::status(step));
            rig.write(&bytes);
        }
        rig
    });
}
