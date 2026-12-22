//! The start-screen notice below Claude's logo is program text at every width (`CONV-158`).

use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, BlockBody};

const LOGO: [&str; 3] = [
    " \x1b[38;2;215;119;87m▐▛███▛█\x1b[39m   Claude Code v2.1.355",
    "\x1b[38;2;215;119;87m▝▜██████▀\x1b[39m  Haiku 5.5 · Claude Ultra",
    " \x1b[38;2;215;119;87m▝▝   ▝▝\x1b[39m   \x1b[38;2;153;153;153m/tmp/tide-pool\x1b[39m",
];
const WIDE: &[&str] = &["✉ You've got mail · a note from the tide team · /postcard to open"];
const NARROW: &[&str] = &["✉ You've got mail · a note from the tide team ·", "/postcard to open"];

fn screen(logo_rows: usize, notice: &[&str], paint: &str, after: &[&str]) -> TerminalLines {
    let mut rows: Vec<String> = LOGO[3 - logo_rows..].iter().map(ToString::to_string).collect();
    rows.push(String::new());
    rows.extend(notice.iter().map(|row| format!("  \x1b[{paint}m{row}\x1b[0m")));
    rows.push(String::new());
    rows.extend(after.iter().map(ToString::to_string));
    TerminalLines {
        base_line: 0,
        lines: rows.iter().map(|row| TerminalLine::from_raw(row)).collect(),
    }
}

const PAINTS: [&str; 4] = ["0", "38;2;153;153;153", "38;2;215;119;87", "38;2;177;185;249"];
const TURN: [&str; 3] = ["❯ Count the shells", "", "● Seven shells."];

fn kinds(rows: &TerminalLines) -> Vec<&'static str> {
    let whole = build(AgentKind::Claude, rows, None);
    let mut growing = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for end in 1..rows.lines.len() {
        growing.build(&TerminalLines {
            base_line: 0,
            lines: rows.lines[..end].to_vec(),
        });
    }
    assert_eq!(growing.build(rows).blocks, whole.blocks);
    let kind = |body: &BlockBody| match body {
        BlockBody::Person(_) => "person",
        BlockBody::Agent(_) => "agent",
        _ => "other",
    };
    whole.blocks.iter().map(|block| kind(&block.body)).collect()
}

#[test]
fn a_start_notice_is_not_conversation_text() {
    for logo_rows in 0..=3 {
        for notice in [WIDE, NARROW, &NARROW[1..]] {
            for paint in PAINTS {
                assert_eq!(
                    kinds(&screen(logo_rows, notice, paint, &TURN)),
                    ["person", "agent"],
                    "{logo_rows} {notice:?} {paint}"
                );
                assert_eq!(
                    kinds(&screen(logo_rows, notice, paint, &[])),
                    [""; 0],
                    "{logo_rows} {notice:?} {paint}"
                );
            }
        }
    }
}

#[test]
fn a_cut_reply_at_the_page_start_stays() {
    for text in [
        &["Run the tide tool and use /postcard to open"][..],
        &["the note · /postcard to open it"],
        &["the note · /tmp/postcard to open"],
        &["one", "two", "three", "four", "five · /postcard to open"],
    ] {
        assert_eq!(
            kinds(&screen(0, text, "0", &TURN)),
            ["agent", "person", "agent"],
            "{text:?}"
        );
    }
}

#[test]
fn the_same_words_inside_a_conversation_stay() {
    let reply = [
        "❯ Show the notice",
        "",
        "● It says:",
        "",
        "  the note · /postcard to open",
        "",
        "❯ Thanks",
    ];
    let document = build(AgentKind::Claude, &screen(3, &[], "0", &reply), None);
    assert!(format!("{:?}", document.blocks).contains("/postcard to open"));
}
