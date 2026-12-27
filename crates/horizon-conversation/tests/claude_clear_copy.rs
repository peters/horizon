//! The copy of the screen above the mark of a clear (CONV-334).
//!
//! Horizon keeps the screen of the moment when Claude Code clears. Its last
//! rows are the command, a queued prompt, the status, the input field and the
//! footer. None of them is a message, and the last answer stays complete.

#[path = "common/clear_mark.rs"]
mod clear_mark;

use clear_mark::{MARK, marked_lines};
use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::reader::{ReaderLimits, read_model_and_session_start};
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};

const RULE: &str = "────────────────────────────────────────────────────────────";
const FOOTER: &str = "  ⏵⏵ auto mode on (shift+tab to cycle)";
const SPINNER: &str = "\x1b[38;2;215;119;87m✽ Musing… (running SessionEnd hook · 1s)\x1b[0m";
const BAND: &str = "\x1b[48;2;50;50;50m";
const MUTED: &str = "\x1b[38;2;168;168;168m";
const SENT: &str = "\x1b[38;2;255;255;255m";
const WIDTH: usize = 60;

fn rows(text: &[&str]) -> Vec<String> {
    text.iter().map(|row| (*row).to_owned()).collect()
}

/// One row of a prompt with the band over the full width.
fn banded(marker: &str, color: &str, text: &str) -> String {
    let pad = WIDTH - 2 - text.chars().count();
    format!("{BAND}{MUTED}{marker}{color}{text}{}\x1b[0m", " ".repeat(pad))
}

fn sent(text: &str) -> String {
    banded("❯ ", SENT, text)
}

fn queued(text: &str) -> String {
    banded("❯ ", MUTED, text)
}

fn answer() -> Vec<String> {
    vec![
        sent("Name the tide"),
        String::new(),
        "● High tide.".to_owned(),
        String::new(),
        "  The last words.".to_owned(),
        String::new(),
        "✻ Worked for 3s · done 1:10 AM".to_owned(),
        String::new(),
    ]
}

fn banner() -> Vec<String> {
    rows(&[
        "\x1b[38;2;215;119;87m ▐▛███▛█\x1b[39m   Claude Code v2.1.358",
        "\x1b[38;2;215;119;87m▝▜█████▛\x1b[39m  Opus 5.5 · Claude Max",
        "\x1b[38;2;215;119;87m ▝▝   ▝▝\x1b[39m  \x1b[38;2;153;153;153m/work/dock\x1b[39m",
        "",
    ])
}

fn after() -> Vec<String> {
    vec![
        MARK.to_owned(),
        sent("Name the wind"),
        String::new(),
        "● West wind.".to_owned(),
        String::new(),
    ]
}

fn field(draft: &str) -> Vec<String> {
    vec![
        RULE.to_owned(),
        format!("❯\u{a0}{draft}"),
        RULE.to_owned(),
        FOOTER.to_owned(),
    ]
}

/// The screens that stood above the mark in recordings of real clears.
fn screens() -> Vec<(&'static str, Vec<String>)> {
    let command = || vec![sent("/clear"), String::new()];
    let tip = "  ⎿  Tip: Use plan mode to look before you change";
    let hook = "  ⎿  Queued · ctrl+enter to send now";
    let doubled = |draft: &str| {
        vec![
            RULE.to_owned(),
            RULE.to_owned(),
            format!("❯\u{a0}{draft}"),
            RULE.to_owned(),
            RULE.to_owned(),
            FOOTER.to_owned(),
        ]
    };
    vec![
        ("nothing", Vec::new()),
        ("status", [command(), rows(&[SPINNER, ""]), field("")].concat()),
        (
            "status and tip",
            [command(), rows(&[SPINNER, tip, "     anything", ""]), field("")].concat(),
        ),
        (
            "draft",
            [command(), rows(&[SPINNER, tip, ""]), field("Name the wave")].concat(),
        ),
        ("only the field", field("")),
        (
            "named clear",
            [
                vec![sent("/clear morning notes"), String::new()],
                rows(&[SPINNER, ""]),
                field(""),
            ]
            .concat(),
        ),
        (
            "alias",
            [vec![sent("/new"), String::new()], rows(&[SPINNER, ""]), field("")].concat(),
        ),
        (
            "queued prompts",
            [
                command(),
                vec![queued("Name the wave"), String::new(), queued("Name the wind")],
                rows(&[hook, "", SPINNER, tip, ""]),
                field(""),
            ]
            .concat(),
        ),
        (
            "narrower width",
            [
                command(),
                rows(&[
                    "",
                    SPINNER,
                    tip,
                    "that wraps to the first column",
                    "",
                    "     and goes on",
                    "",
                ]),
                doubled(""),
                rows(&["← for agents        ◐ medium · /effort"]),
            ]
            .concat(),
        ),
        (
            "one column narrower",
            [
                command(),
                rows(&[
                    "",
                    SPINNER,
                    tip,
                    "",
                    "     to plan mode",
                    "",
                    RULE,
                    "─",
                    "❯\u{a0}",
                    RULE,
                    "─",
                    FOOTER,
                ]),
                rows(&["                                        ◐ medium · /effort"]),
            ]
            .concat(),
        ),
        (
            "narrower width with the high effort",
            [
                command(),
                rows(&[SPINNER, ""]),
                doubled("Name the wave"),
                rows(&["● high · /effort"]),
            ]
            .concat(),
        ),
    ]
}

fn read(rows: &[String]) -> ConversationDocument {
    let doc = build(AgentKind::Claude, &marked_lines(0, rows), None);
    assert_eq!(doc.validate(), Ok(()));
    doc
}

/// One letter for each block; the line of a clear is `-`.
fn shape(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(_) => 'P',
            BlockBody::Agent(_) => 'A',
            BlockBody::Divider(label) if label == MARK => '-',
            _ => '?',
        })
        .collect()
}

#[test]
fn the_copied_screen_is_no_message_and_the_last_answer_stays_complete() {
    for (name, screen) in screens() {
        let doc = read(&[answer(), screen, after()].concat());
        assert_eq!(shape(&doc), "PA-PA", "{name}: {:#?}", doc.blocks);
        let last = format!("{:?}", doc.blocks[1].body);
        assert!(
            last.contains("High tide.") && last.contains("The last words."),
            "{name}: {last}"
        );
        assert!(!last.contains("Tip") && !last.contains("wraps"), "{name}: {last}");
    }
}

#[test]
fn the_new_session_can_start_without_a_logo_or_with_a_piece_that_stands_twice() {
    let cut = banner()[1..].to_vec();
    for (name, start) in [
        ("no logo", Vec::new()),
        ("logo", banner()),
        ("piece and logo", [cut.clone(), banner()].concat()),
        ("piece twice", [cut.clone(), cut.clone()].concat()),
        ("last piece", [banner()[2..].to_vec(), banner()].concat()),
        ("only a piece", cut),
    ] {
        let mut below = after();
        below.splice(1..1, start);
        for screen in [Vec::new(), field("")] {
            let doc = read(&[answer(), screen, below.clone()].concat());
            assert_eq!(shape(&doc), "PA-PA", "{name}: {:#?}", doc.blocks);
        }
    }
}

#[test]
fn an_empty_session_between_two_clears_gives_one_line() {
    let (_, screen) = screens().swap_remove(1);
    let empty = [vec![MARK.to_owned()], banner(), screen.clone()].concat();
    for middle in [empty.clone(), [empty.clone(), empty].concat()] {
        let doc = read(&[answer(), screen.clone(), middle, after()].concat());
        assert_eq!(shape(&doc), "PA-PA", "{:#?}", doc.blocks);
    }
}

#[test]
fn a_new_session_has_no_question_no_draft_and_no_status_of_the_old_one() {
    for (name, screen) in screens() {
        let doc = read(&[answer(), screen, vec![MARK.to_owned()], banner(), field("")].concat());
        assert_eq!(shape(&doc), "PA-", "{name}: {:#?}", doc.blocks);
        assert_eq!(doc.status, None, "{name}");
    }
}

#[test]
fn the_model_stays_known_below_a_clear() {
    let lines = [banner(), answer(), field(""), after(), field("")].concat();
    let mark = lines.iter().position(|row| row == MARK).expect("mark");
    let (before, _) = read_model_and_session_start(AgentKind::Claude, &marked_lines(0, &lines[..mark]));
    let (below, start) = read_model_and_session_start(AgentKind::Claude, &marked_lines(0, &lines));
    assert!(before.is_some());
    assert_eq!(below, before);
    assert_eq!(start, Some(mark as u64), "the new session starts at the mark");
}

#[test]
fn a_window_that_starts_at_each_row_shows_no_part_of_the_screen() {
    for (name, screen) in screens() {
        let all = [answer(), screen, after()].concat();
        let mark = all.iter().position(|row| row == MARK).expect("mark");
        for start in answer().len()..=mark {
            let doc = build(AgentKind::Claude, &marked_lines(start as u64, &all[start..]), None);
            assert_eq!(shape(&doc), "-PA", "{name} from {start}: {:#?}", doc.blocks);
        }
    }
}

#[test]
fn an_incremental_build_equals_one_build_while_each_screen_leaves_the_window() {
    for (name, screen) in screens() {
        let mut rows = [answer(), screen, after()].concat();
        let mark = rows.iter().position(|row| row == MARK).expect("mark");
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
        // Every growth of the terminal up to the mark, then the slide.
        for end in 1..=rows.len() {
            let input = marked_lines(0, &rows[..end]);
            assert_eq!(
                builder.build(&input).blocks,
                read(&rows[..end]).blocks,
                "{name} to {end}"
            );
        }
        while rows.len() < ReaderLimits::MAX_PARSED_LINES - 4 {
            let step = rows.len();
            rows.extend([
                sent(&format!("Check {step}")),
                String::new(),
                format!("● Done {step}."),
                String::new(),
            ]);
        }
        for step in 0..mark + 8 {
            rows.push(format!("  row {step}"));
            assert_eq!(
                builder.build(&marked_lines(0, &rows)).blocks,
                read(&rows).blocks,
                "{name} slide {step}"
            );
        }
    }
}
