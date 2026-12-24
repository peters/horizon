//! A menu of Claude Code with tabs, and the repaint after it closes.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, Node, PermissionPromptKind};

const RULE: &str = "────────────────────────────────────────────────────────────";
const BANNER: [&str; 4] = [
    "\x1b[38;2;215;119;87m ▐\x1b[48;2;0;0;0m▛███▛█\x1b[39m\x1b[49m   \x1b[1mClaude\x1b[0m \x1b[1mCode\x1b[0m \x1b[38;2;168;168;168mv2.1.358\x1b[39m",
    "\x1b[38;2;215;119;87m▝▜\x1b[48;2;0;0;0m█████\x1b[49m█▀\x1b[39m  \x1b[38;2;168;168;168mHaiku 5.5 · Claude Ultra\x1b[39m",
    "\x1b[38;2;215;119;87m ▝▝\x1b[39m   \x1b[38;2;215;119;87m▝▝\x1b[39m   \x1b[38;2;168;168;168m/home/demo/tide-pool\x1b[39m",
    "",
];
const BAR_NOTICE: [&str; 3] = [
    "\x1b[38;2;215;119;87m▎\x1b[39m \x1b[1mAuto mode is now the default permission mode.\x1b[0m",
    "\x1b[38;2;215;119;87m▎\x1b[39m \x1b[38;2;168;168;168mAuto mode handles permission prompts.\x1b[39m",
    "",
];
const HEAD: &str = "\x1b[38;2;255;255;255m●\x1b[39m The harbor list is ready.";
const NORTH: &str = "  - Boats at the north pier: 4";
const REST: [&str; 5] = [
    "  - Boats at the south pier: 7",
    "",
    "  The tide table has no open rows.",
    "",
    DONE,
];
const DONE: &str = "\x1b[38;2;153;153;153m✻ Cooked for 4s · done 12:50 PM\x1b[39m";

fn person(text: &str) -> String {
    format!("\x1b[38;2;153;153;153m\x1b[48;2;55;55;55m❯ \x1b[38;2;255;255;255m{text}\x1b[39m")
}

fn turn(question: &str) -> Vec<String> {
    let mut rows = vec![person(question), String::new()];
    rows.extend([HEAD, "", NORTH].map(String::from));
    rows.extend(REST.map(String::from));
    rows
}

/// The rows of the turn that stay above the repaint when the menu closes.
fn cut_turn(question: &str) -> Vec<String> {
    let mut rows = turn(question);
    rows.truncate(5);
    rows
}

fn banner() -> Vec<String> {
    BANNER.map(String::from).to_vec()
}

/// Read the complete input, and prove that a read after each new row and a read
/// in pages give the same blocks.
fn read(parts: &[Vec<String>]) -> ConversationDocument {
    let rows = parts.concat();
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut last = None;
    for count in 1..=rows.len() {
        let lines = TerminalLines::from_raw_lines(0, &rows[..count]);
        let document = build(AgentKind::Claude, &lines, None);
        assert_eq!(document.validate(), Ok(()));
        assert_eq!(builder.build(&lines).blocks, document.blocks, "{count} rows");
        let paged = build_paged_document(AgentKind::Claude, &lines, 10).to_document();
        assert_eq!(paged.blocks, document.blocks, "{count} rows in pages");
        last = Some(document);
    }
    last.expect("rows")
}

fn words(nodes: &[Node]) -> String {
    nodes
        .iter()
        .map(|node| match node {
            Node::Paragraph(inlines) => inlines.iter().map(|inline| inline.text.as_str()).collect(),
            other => format!("{other:?}"),
        })
        .collect()
}

fn people(document: &ConversationDocument) -> Vec<String> {
    document
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Person(nodes) => Some(words(nodes)),
            _ => None,
        })
        .collect()
}

fn agent_text(document: &ConversationDocument) -> String {
    document
        .blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(format!("{nodes:?}")),
            _ => None,
        })
        .collect()
}

fn menu(rule: &str, footer: &str) -> Vec<String> {
    [
        "",
        rule,
        "  Settings  Status   Config   Usage   Stats",
        "",
        "  ⌕ Search settings…",
        "",
        "  ❯ Auto-compact                                on",
        "    Show tips                                   on",
        "    ↓ 29 more",
        "",
        footer,
    ]
    .map(String::from)
    .to_vec()
}

#[test]
fn a_menu_with_the_focus_in_its_search_field_is_an_agent_menu() {
    for footer in [
        "  ↓ to navigate · ↑ to switch tabs · esc to go back",
        "  ↓ to navigate · ↑ to switch tabs · esc to clear",
        "  ↑/↓ to navigate · Enter to change · Esc to close",
    ] {
        let document = read(&[
            banner(),
            turn("List the boats"),
            vec![person("/config")],
            menu(RULE, footer),
        ]);
        let overlay = document.permission_prompt.as_ref().expect("agent menu");
        assert_eq!(overlay.kind, PermissionPromptKind::AgentOverlay, "{footer}");
        assert_eq!(overlay.title, "Settings", "{footer}");
        assert_eq!(people(&document), ["List the boats", "/config"], "{footer}");
    }
}

#[test]
fn menu_words_without_the_rule_or_inside_a_reply_are_not_a_menu() {
    let footer = "  ↓ to navigate · ↑ to switch tabs · esc to go back";
    let without_rule = read(&[turn("List the boats"), vec![person("/config")], menu("", footer)]);
    assert!(without_rule.permission_prompt.is_none());

    let reply = read(&[
        vec![person("Which keys work there?"), HEAD.to_owned()],
        menu(&format!("  {RULE}"), footer),
    ]);
    assert!(reply.permission_prompt.is_none());
    assert!(agent_text(&reply).contains("to switch tabs"));
}

#[test]
fn a_turn_that_the_menu_repaint_prints_again_shows_one_time() {
    let question = "List the boats";
    let bare_echo = vec![person("/config"), String::new()];
    let without_status = |mut rows: Vec<String>| {
        rows.pop();
        rows
    };
    for (name, parts) in [
        (
            "cut reply",
            vec![banner(), cut_turn(question), banner(), turn(question)],
        ),
        (
            "cut reply, no status yet",
            vec![banner(), cut_turn(question), banner(), without_status(turn(question))],
        ),
        (
            "two repaints with an echo between them",
            vec![
                banner(),
                cut_turn(question),
                banner(),
                turn(question),
                bare_echo,
                banner(),
                turn(question),
            ],
        ),
    ] {
        let document = read(&parts);
        assert_eq!(people(&document), [question], "{name}");
        let text = agent_text(&document);
        assert_eq!(text.matches("north pier").count(), 1, "{name}: {text}");
        assert!(text.contains("no open rows"), "{name}: {text}");
    }
}

#[test]
fn a_repaint_that_starts_inside_the_banner_is_not_reply_text() {
    let part_of_banner = [&BANNER[1..], &BAR_NOTICE[..]].concat();
    let repaint: Vec<String> = part_of_banner.iter().map(ToString::to_string).collect();
    let document = read(&[
        banner(),
        turn("List the boats 1"),
        cut_turn("List the boats 2"),
        repaint.clone(),
        turn("List the boats 1"),
        turn("List the boats 2"),
    ]);
    assert_eq!(people(&document), ["List the boats 1", "List the boats 2"]);
    let text = agent_text(&document);
    assert!(!text.contains("Haiku") && !text.contains("Auto mode"), "{text}");

    // Without a person prompt below it, the same rows stay in the reply.
    let quoted = read(&[
        cut_turn("Show the start screen"),
        repaint,
        vec!["  That is the start screen.".to_owned()],
    ]);
    assert!(agent_text(&quoted).contains("Auto mode handles permission prompts."));
}

#[test]
fn a_repeated_question_with_another_reply_keeps_both_turns() {
    let question = "List the boats";
    let mut other = cut_turn(question);
    other[4] = "  - Boats at the north pier: 5".to_owned();
    let document = read(&[banner(), other, banner(), turn(question)]);
    assert_eq!(people(&document), [question, question]);

    let mut earlier = turn(question);
    *earlier.last_mut().expect("status") = DONE.replace("12:50", "12:41");
    let document = read(&[banner(), earlier, banner(), turn(question)]);
    assert_eq!(people(&document), [question, question]);

    // Without a banner between them, a cut copy is not proof of a repaint.
    let document = read(&[banner(), cut_turn(question), turn(question)]);
    assert_eq!(people(&document), [question, question]);
}
