//! A view at the end has no lasting space between the last text and the composer
//! or the card. Nothing new comes from the agent in these scenes.

use egui::{Event, Vec2};

use super::agent::{self, Agent};
use super::rig::{Rig, Setup, button};
use super::{TURNS, start};

const SETUP: Setup = Setup {
    width: 800.0,
    text_percent: 100,
};
const DRAFT: &str = "one\ntwo\nthree\nfour\nfive\nsix\nseven\neight";

fn open() -> (Agent, Rig) {
    let (agent, mut rig) = start(SETUP, TURNS);
    rig.run_to_rest();
    (agent, rig)
}

/// Distance from the last row of text to the lower edge of the message area.
fn gap(rig: &Rig) -> f32 {
    let sample = rig.last_sample();
    let (_, top) = sample.rows.last().expect("text is on the screen");
    sample.viewport.max.y - top
}

/// Check the first frame after a smaller composer and the frames at rest.
fn assert_end_at_edge(rig: &mut Rig, before: f32, what: &str) {
    let space = rig.space_at_rest();
    assert!(space <= 1.0, "{what}: {space:.1} pt stay free");
    assert!((gap(rig) - before).abs() <= 1.5, "{what}: {} and {before}", gap(rig));
    assert!(rig.closing_moves.is_empty(), "{what}: the text moved after the edge");
    assert!(rig.jumps.is_empty(), "{what}: {:?}", rig.jumps);
    assert!(rig.view().is_following_tail());
}

#[test]
fn a_cleared_draft_leaves_no_space_at_the_end() {
    let (_agent, mut rig) = open();
    let before = gap(&rig);
    let edge = rig.last_sample().composer_top;
    rig.set_draft(DRAFT);
    assert!(rig.last_sample().composer_top < edge - 60.0, "the composer grew");
    rig.set_draft("");
    assert_end_at_edge(&mut rig, before, "cleared draft");
}

#[test]
fn a_composer_that_loses_the_focus_leaves_no_space_at_the_end() {
    let (_agent, mut rig) = open();
    let before = gap(&rig);
    let edge = rig.last_sample().composer_top;
    rig.leave_panel();
    assert!(rig.last_sample().composer_top > edge + 20.0, "the composer got smaller");
    assert_end_at_edge(&mut rig, before, "lost focus");
}

#[test]
fn a_question_card_that_goes_away_leaves_no_space_at_the_end() {
    let (mut agent, mut rig) = open();
    let before = gap(&rig);
    let edge = rig.last_sample().composer_top;
    let erase = agent.erase();
    rig.write(&format!("{erase}{}", agent::question()));
    assert!(rig.last_sample().composer_top < edge - 60.0, "the card is open");
    let rows = agent::question().matches("\r\n").count();
    let bytes = agent.start_after(rows, "", "");
    rig.write(&bytes);
    assert!(
        (rig.last_sample().composer_top - edge).abs() < 1.0,
        "the card is closed"
    );
    assert_end_at_edge(&mut rig, before, "closed card");
}

#[test]
fn a_status_row_that_does_not_come_back_leaves_no_space_at_the_end() {
    let (mut agent, mut rig) = open();
    let before = gap(&rig);
    rig.write(&agent.draw(&agent::status(1)));
    rig.write(&agent.draw(""));
    let space = rig.space_at_rest();
    assert!(space <= 1.0, "{space:.1} pt stay free");
    assert!((gap(&rig) - before).abs() <= 1.5, "{} and {before}", gap(&rig));
    assert!(rig.jumps.is_empty(), "{:?}", rig.jumps);
}

#[test]
fn a_card_that_goes_away_does_not_move_a_selection_below_the_pointer() {
    let (mut agent, mut rig) = open();
    let edge = rig.last_sample().composer_top;
    let erase = agent.erase();
    rig.write(&format!("{erase}{}", agent::question()));
    let rows = rig.last_sample().rows;
    let (row, y) = rows
        .into_iter()
        .rfind(|(text, _)| text.contains("is steady"))
        .expect("a reply is above the card");
    let place = |rig: &Rig| {
        rig.last_sample()
            .rows
            .iter()
            .find(|(text, _)| *text == row)
            .map(|(_, y)| *y)
    };

    let from = rig.row_on_screen(&row);
    let to = from + Vec2::new(90.0, 0.0);
    rig.step(vec![Event::PointerMoved(from), button(from, true)]);
    rig.step(vec![Event::PointerMoved(to)]);
    let rows = agent::question().matches("\r\n").count();
    let bytes = agent.start_after(rows, "", "");
    rig.write(&bytes);
    rig.run_frames(20);
    assert!(
        (rig.last_sample().composer_top - edge).abs() < 1.0,
        "the card is closed"
    );
    assert_eq!(place(&rig), Some(y), "a pointer button is down");
    assert!(rig.view().free_space() > 60.0);

    rig.step(vec![button(to, false)]);
    let selected = rig.copied();
    assert!(
        !selected.trim().is_empty() && row.contains(&selected),
        "{selected:?} in {row:?}"
    );
    rig.step(vec![Event::PointerGone]);
    let space = rig.space_at_rest();
    assert!(space <= 1.0, "{space:.1} pt stay free");
    assert!(place(&rig).is_some_and(|now| now > y + 60.0), "the text went down");
    assert_eq!(rig.copied(), selected);
    assert!(rig.jumps.is_empty(), "{:?}", rig.jumps);
}
