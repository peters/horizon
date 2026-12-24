//! A rule or a lone `>` in the text column is content of the message, and the
//! rules and the empty prompt of the program are not (CONV-235).

mod outline;

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument};
use outline::outline;

const NARROW: usize = 30;
const WIDE: usize = 120;
const CLAUDE_REQUEST: &str =
    "\x1b[0;38;2;168;168;168;48;2;50;50;50m❯ \x1b[0;38;2;255;255;255;48;2;50;50;50mShow the code\x1b[0m";
const CLAUDE_REPLY: &str = "\x1b[0;38;2;255;255;255m●\x1b[0m";

fn read(kind: AgentKind, rows: &[String]) -> ConversationDocument {
    let document = build(kind, &TerminalLines::from_raw_lines(1, rows), None);
    assert_eq!(document.validate(), Ok(()));
    document
}

fn owned(rows: &[&str]) -> Vec<String> {
    rows.iter().map(|row| (*row).to_owned()).collect()
}

fn claude_rule(width: usize, title: &str) -> String {
    let title = if title.is_empty() {
        String::new()
    } else {
        format!(" {title} ─")
    };
    let dashes = "─".repeat(width - title.chars().count());
    format!("\x1b[0;38;2;136;136;136m{dashes}{title}\x1b[0m")
}

/// A Claude Code screen with `draft` in the input box.
fn claude(reply: &[&str], draft: &[&str], width: usize, title: &str) -> ConversationDocument {
    let mut rows = owned(&[CLAUDE_REQUEST, ""]);
    rows.extend(owned(reply));
    rows.extend([String::new(), claude_rule(width, title)]);
    rows.extend(owned(draft));
    rows.extend([claude_rule(width, ""), "  ? for shortcuts".to_owned()]);
    read(AgentKind::Claude, &rows)
}

const EMPTY: &[&str] = &["❯\u{a0}\x1b[0;7m \x1b[0m"];

fn persons(document: &ConversationDocument) -> usize {
    let is_person = |body: &BlockBody| matches!(body, BlockBody::Person(_));
    document.blocks.iter().filter(|block| is_person(&block.body)).count()
}

#[test]
fn an_explicit_fence_keeps_each_rule_and_a_lone_bracket() {
    let reply = [
        &format!("{CLAUDE_REPLY} The file:"),
        "",
        "  ```text",
        "  first",
        "  >",
        "  ──────────",
        "  # Helpers ──────────",
        "  last",
        "  ```",
    ];
    assert_eq!(
        outline(&claude(&reply, EMPTY, WIDE, "")),
        [
            "text:The file:",
            "code:first\n>\n──────────\n# Helpers ──────────\nlast"
        ]
    );
}

#[test]
fn a_claude_result_keeps_its_section_rule() {
    let reply = [
        &format!("{CLAUDE_REPLY} \x1b[1mBash\x1b[0m(make report)"),
        "  ⎿  first",
        "     ──── Summary ────",
        "     last",
    ];
    let document = claude(&reply, EMPTY, WIDE, "");
    let text = format!("{:?}", document.blocks);
    assert!(text.contains("──── Summary ────"), "{text}");
    assert!(text.contains("last"), "{text}");
}

#[test]
fn the_last_row_of_a_claude_reply_can_be_a_rule_comment_or_a_bracket() {
    for last in ["# Helpers ──────────", ">"] {
        let reply = [
            &format!("{CLAUDE_REPLY} The code:"),
            "",
            "  \x1b[0;38;5;12mimport\x1b[0m garden",
            &format!("  \x1b[0;38;5;2m{last}\x1b[0m"),
        ];
        for width in [NARROW, WIDE] {
            assert_eq!(
                outline(&claude(&reply, EMPTY, width, "")),
                ["text:The code:".to_owned(), format!("code:import garden\n{last}")]
            );
        }
    }
}

#[test]
fn a_section_rule_in_a_claude_draft_is_not_the_input_box_border() {
    let draft = ["❯\u{a0}Fix this:", "  # Helpers ──────────", "  x = 1"];
    let document = claude(&[&format!("{CLAUDE_REPLY} Done")], &draft, WIDE, "");
    assert_eq!(outline(&document), ["text:Done"]);
    assert_eq!(persons(&document), 1, "{:?}", document.blocks);
}

#[test]
fn the_claude_input_box_and_separators_are_not_content() {
    for width in [NARROW, WIDE] {
        for title in ["", "demo"] {
            let reply = [
                &format!("{CLAUDE_REPLY} Before"),
                "",
                &claude_rule(width, ""),
                "❯",
                ">",
                "  ──────── compacted ────────",
                "",
                &format!("{CLAUDE_REPLY} After"),
            ];
            let document = claude(&reply, EMPTY, width, title);
            assert_eq!(outline(&document), ["text:Before", "text:After"], "{width} {title}");
            assert_eq!(persons(&document), 1, "{:?}", document.blocks);
        }
    }
}

#[test]
fn agy_code_and_a_sent_message_keep_their_section_rules() {
    let rule = "─".repeat(WIDE);
    let rows = owned(&[
        "> Fix this:",
        "  # ──────────",
        "  x = 1",
        "",
        "  The code:",
        "",
        "    # ──────────",
        "    import garden",
        "    # Helpers ──────────",
        "    def water():",
        "        pass",
        "",
        &rule,
        ">",
        &rule,
        "? for shortcuts",
    ]);
    let document = read(AgentKind::Agy, &rows);
    assert_eq!(
        outline(&document),
        [
            "text:The code:",
            "code:# ──────────\nimport garden\n# Helpers ──────────\ndef water():\n    pass"
        ]
    );
    let person = format!("{:?}", document.blocks[0].body);
    assert!(person.contains("──────────") && person.contains("x = 1"), "{person}");
}

#[test]
fn the_rules_of_codex_and_agy_are_not_content() {
    for width in [NARROW, WIDE] {
        let rule = "─".repeat(width);
        let codex = read(
            AgentKind::Codex,
            &owned(&[
                "\x1b[1;2m› \x1b[0mCount",
                "",
                "\x1b[2m• \x1b[0mBefore",
                "",
                &format!("\x1b[2m{rule}\x1b[0m"),
                "",
                "\x1b[2m• \x1b[0mAfter",
                "",
                "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
                "",
                "  GPT-6-Luna medium · /home/demo/tide-pool",
            ]),
        );
        assert_eq!(outline(&codex), ["text:Before", "text:After"], "{width}");
        let agy = read(
            AgentKind::Agy,
            &owned(&[
                "> Count",
                "",
                "  Before",
                "  ──────",
                "  After",
                "",
                &rule,
                ">",
                &rule,
                "? for shortcuts",
            ]),
        );
        assert!(!format!("{:?}", agy.blocks).contains('─'), "{:?}", agy.blocks);
        assert_eq!(persons(&agy), 1, "{:?}", agy.blocks);
    }
}

#[test]
fn a_marker_row_with_a_section_rule_is_content() {
    let text = "# Helpers ──────────";
    let codex = owned(&[
        &format!("\x1b[1;2m› \x1b[0m{text}"),
        "",
        &format!("\x1b[2m• \x1b[0m\x1b[38;2;147;153;178m{text}\x1b[39m"),
        "  \x1b[38;2;205;214;244mtotal \x1b[38;2;148;226;213m=\x1b[38;2;205;214;244m \x1b[38;2;250;179;135m1\x1b[39m",
        "",
        "  The block is complete.",
        "",
        "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m",
        "",
        "  GPT-6-Luna medium · /home/demo/tide-pool",
    ]);
    let rule = "─".repeat(WIDE);
    let agy = owned(&[
        &format!("> {text}"),
        "",
        "  The reply.",
        "",
        &rule,
        ">",
        &rule,
        "? for shortcuts",
    ]);
    for (kind, rows, reply) in [
        (
            AgentKind::Codex,
            codex,
            vec![
                format!("code:{text}\ntotal = 1"),
                "text:The block is complete.".to_owned(),
            ],
        ),
        (AgentKind::Agy, agy, vec!["text:The reply.".to_owned()]),
    ] {
        let document = read(kind, &rows);
        assert_eq!(outline(&document), reply, "{kind:?}");
        assert_eq!(persons(&document), 1, "{kind:?}");
        let person = format!("{:?}", document.blocks[0].body);
        assert!(person.contains(text), "{kind:?} {person}");
    }
}
