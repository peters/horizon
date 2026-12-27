//! Program notice spans of Claude Code stay out of person and agent blocks
//! (`CONV-44`, `CONV-108`, `CONV-115`).
//!
//! `claude-hook-notices.txt` is a recording of Claude Code 2.1.346 in a
//! synthetic project where the prompt hook and the stop hook fail, with an
//! unknown command between the two turns. The other inputs are structural
//! cases with the same cell styles.
//! `claude-recap.txt` and `claude-welcome-divider.txt` reproduce observed cell styles with synthetic text.

use std::path::PathBuf;

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{AgentKind, Block, BlockBody, Node, derive_why_summary};

const MUTED: &str = "\x1b[38;2;153;153;153m";
const ERROR: &str = "\x1b[38;2;255;107;128m";
const WARNING: &str = "\x1b[38;2;255;193;7m";
const PROMPT_BG: &str = "\x1b[48;2;55;55;55m";
const AGENT_DOT: &str = "\x1b[38;2;255;255;255m●\x1b[39m";

fn load_fixture(name: &str) -> TerminalLines {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/program-notices")
        .join(name);
    let raw = std::fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let lines = raw
        .lines()
        .map(|line| TerminalLine::from_raw(&line.replace("\\x1b", "\x1b")))
        .collect();
    TerminalLines { base_line: 0, lines }
}

fn text_of(nodes: &[Node]) -> String {
    let mut out = String::new();
    for node in nodes {
        match node {
            Node::Paragraph(inlines) | Node::Heading { text: inlines, .. } => {
                for inline in inlines {
                    out.push_str(&inline.text);
                }
                out.push('\n');
            }
            Node::Code { text, .. } => {
                out.push_str(text);
                out.push('\n');
            }
            Node::Quote(children) => out.push_str(&text_of(children)),
            Node::List { items, .. } => {
                for item in items {
                    out.push_str(&text_of(&item.nodes));
                }
            }
            Node::Table { .. } | Node::Embed(_) => {}
        }
    }
    out
}

/// `P:<text>` for a person block, `A:<text>` for an agent block and `T` for a
/// tool run, with paragraphs joined by ` / `.
fn speakers(blocks: &[Block]) -> Vec<String> {
    blocks
        .iter()
        .map(|block| match &block.body {
            BlockBody::Person(nodes) => format!("P:{}", text_of(nodes).trim_end().replace('\n', " / ")),
            BlockBody::Agent(nodes) => format!("A:{}", text_of(nodes).trim_end().replace('\n', " / ")),
            BlockBody::ToolRun(_) => "T".to_owned(),
            BlockBody::Question(_) => "Q".to_owned(),
            BlockBody::Divider(label) => format!("D:{label}"),
            BlockBody::QuestionsWaiting(count) => format!("W:{count}"),
        })
        .collect()
}

fn read(lines: &[String]) -> Vec<String> {
    let input = TerminalLines::from_raw_lines(0, lines.iter().map(String::as_str).collect::<Vec<_>>());
    speakers(&build(AgentKind::Claude, &input, None).blocks)
}

fn prompt(text: &str) -> String {
    format!("{MUTED}{PROMPT_BG}❯ \x1b[38;2;255;255;255m{text}\x1b[39m\x1b[49m")
}

fn reply(text: &str) -> String {
    format!("{AGENT_DOT} {text}")
}

fn glyph_notice(glyph_color: &str, body_color: &str, text: &str) -> String {
    format!("{glyph_color}∷\x1b[39m \x1b[3m{body_color}{text}\x1b[0m")
}

fn muted_row(indent: usize, text: &str) -> String {
    format!("{}{MUTED}{text}\x1b[39m", " ".repeat(indent))
}

#[test]
fn hook_notice_after_a_prompt_is_not_part_of_the_prompt() {
    let lines = vec![
        prompt("Check"),
        String::new(),
        glyph_notice(MUTED, MUTED, "One Bash hook failed"),
        muted_row(2, "Hook stopped with an error"),
        format!("{MUTED}  ⎿  {ERROR}One Bash hook failed\x1b[39m"),
        String::new(),
        reply("Ready"),
    ];
    assert_eq!(read(&lines), ["P:Check", "A:Ready"]);
}

#[test]
fn notices_after_a_reply_are_not_part_of_the_reply() {
    let lines = vec![
        prompt("Check"),
        String::new(),
        reply("Ready"),
        String::new(),
        glyph_notice(WARNING, MUTED, "Unknown command: /tide"),
        String::new(),
        glyph_notice(ERROR, ERROR, "Stop hook failed"),
        muted_row(2, "the harbour sensor did not answer"),
        String::new(),
        prompt("Next"),
        String::new(),
        reply("Done"),
    ];
    assert_eq!(read(&lines), ["P:Check", "A:Ready", "P:Next", "A:Done"]);
}

#[test]
fn wrapped_message_notification_is_not_part_of_the_prompt() {
    let lines = vec![
        prompt("Check"),
        String::new(),
        format!("{MUTED}›\x1b[39m {MUTED}Message from helper: ready\x1b[39m"),
        muted_row(2, "(ctrl+o to expand)"),
        String::new(),
        reply("Ready"),
    ];
    assert_eq!(read(&lines), ["P:Check", "A:Ready"]);
}

#[test]
fn wrapped_message_notification_is_not_part_of_the_reply() {
    let lines = vec![
        prompt("Check"),
        String::new(),
        reply("Ready"),
        String::new(),
        format!("{MUTED}›\x1b[39m {MUTED}Message from @helper with a long summary of the harbour\x1b[39m"),
        muted_row(2, "tables that continues on this row"),
        muted_row(2, "(ctrl+o to expand)"),
        String::new(),
        reply("Next"),
    ];
    assert_eq!(read(&lines), ["P:Check", "A:Ready", "A:Next"]);
}

#[test]
fn wait_for_background_work_is_not_part_of_the_reply() {
    for wait in [
        vec![format!(
            "{MUTED}✻ Waiting for \x1b[1m1 \x1b[22mbackground agent to finish\x1b[39m"
        )],
        vec![muted_row(0, "✻ Waiting for background work to finish")],
        // A narrow terminal wraps the row.
        vec![
            muted_row(0, "✻ Waiting for 2 background agents"),
            muted_row(2, "to finish"),
        ],
    ] {
        let mut lines = vec![prompt("Check the pool"), String::new(), reply("The check runs.")];
        lines.push(String::new());
        lines.extend(wait);
        lines.extend([String::new(), reply("The pool is full.")]);
        assert_eq!(
            read(&lines),
            ["P:Check the pool", "A:The check runs.", "A:The pool is full."]
        );
    }
}

#[test]
fn words_about_background_work_in_a_reply_stay() {
    let words = "Waiting for 1 background agent to finish";
    let row = format!("✻ {words}");
    let unstyled = read(&[
        prompt("Check"),
        String::new(),
        reply("Wait."),
        String::new(),
        row.clone(),
    ]);
    assert!(unstyled.concat().contains(words), "{unstyled:?}");
    let quoted = read(&[
        prompt("Check"),
        String::new(),
        reply("```"),
        muted_row(2, &row),
        "  ```".to_owned(),
    ]);
    assert!(quoted.concat().contains(words), "{quoted:?}");
}

#[test]
fn rows_without_the_program_style_stay_conversation_text() {
    // An upright `∷` row in the default text style is not a program notice.
    let upright = vec![
        prompt("Check"),
        String::new(),
        reply("Ready"),
        String::new(),
        "∷ a row in the default text style".to_owned(),
    ];
    assert!(
        read(&upright).iter().any(|block| block.contains("∷ a row")),
        "an upright ∷ row must stay: {:?}",
        read(&upright)
    );

    // After a notice, an indented row in the default text style is not a
    // continuation of the notice.
    let default_row = vec![
        prompt("Check"),
        String::new(),
        reply("Ready"),
        String::new(),
        glyph_notice(MUTED, MUTED, "Ran 1 stop hook"),
        "  the reply continues here".to_owned(),
    ];
    assert!(
        read(&default_row)
            .iter()
            .any(|block| block.contains("the reply continues here")),
        "a default-style row must stay: {:?}",
        read(&default_row)
    );

    // The same text in an open code fence of a reply stays.
    let fenced = vec![
        prompt("Check"),
        String::new(),
        reply("Ready"),
        "  ```".to_owned(),
        glyph_notice(MUTED, MUTED, "Ran 1 stop hook"),
        "  ```".to_owned(),
    ];
    assert!(
        read(&fenced).iter().any(|block| block.contains("Ran 1 stop hook")),
        "a fenced row must stay: {:?}",
        read(&fenced)
    );

    // An unstyled `› Message from` row is not a program notice.
    let plain_message = vec![
        prompt("Check"),
        String::new(),
        reply("Ready"),
        String::new(),
        "› Message from the harbour office".to_owned(),
    ];
    assert!(
        read(&plain_message)
            .iter()
            .any(|block| block.contains("Message from the harbour office")),
        "an unstyled row must stay: {:?}",
        read(&plain_message)
    );
}

#[test]
fn recorded_hook_notices_stay_out_of_each_block() {
    let input = load_fixture("claude-hook-notices.txt");
    let got = speakers(&build(AgentKind::Claude, &input, None).blocks);

    assert_eq!(
        got,
        [
            "P:Answer with the single word Ready.",
            "A:Ready.",
            "P:Answer with the single word Next.",
            "A:Next.",
        ]
    );
}

#[test]
fn paged_and_incremental_readers_agree_on_the_recording() {
    let input = load_fixture("claude-hook-notices.txt");
    let one_shot = build(AgentKind::Claude, &input, None);

    let mut incremental = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let mut last = None;
    for end in 1..=input.lines.len() {
        let prefix = TerminalLines {
            base_line: input.base_line,
            lines: input.lines[..end].to_vec(),
        };
        last = Some(incremental.build(&prefix).clone());
    }
    let incremental_doc = last.expect("non-empty fixture");
    assert_eq!(incremental_doc.blocks, one_shot.blocks, "incremental blocks");
    assert_eq!(incremental_doc.status, one_shot.status, "incremental status");

    for page_size in [10, 20, 40, 512] {
        let paged = build_paged_document(AgentKind::Claude, &input, page_size).to_document();
        assert_eq!(paged.blocks, one_shot.blocks, "paged(page_size={page_size}) blocks");
        assert_eq!(paged.status, one_shot.status, "paged(page_size={page_size}) status");
    }
}

fn recap() -> String {
    format!("{MUTED}※ \x1b[1mrecap:\x1b[22m \x1b[3mKeep the blue note.\x1b[0m")
}

fn continuation() -> String {
    format!("  {MUTED}\x1b[3mThen check the map.\x1b[0m")
}

fn completed() -> String {
    format!("{MUTED}✻ Baked for 2s\x1b[0m")
}

#[test]
fn recap_stays_out_of_replies() {
    let input = load_fixture("claude-recap.txt");
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(
        speakers(&doc.blocks),
        ["P:Check the harbor.", "A:Ready.", "P:Which color?", "A:Green."]
    );
    let mut lines = vec![
        prompt("Check"),
        String::new(),
        reply("Which color?"),
        String::new(),
        completed(),
        String::new(),
    ];
    let before = TerminalLines::from_raw_lines(0, lines.iter().map(String::as_str).collect::<Vec<_>>());
    let original = build(AgentKind::Claude, &before, None);
    assert_eq!(original.status.as_ref().map(|s| s.text.as_str()), Some("Baked for 2s"));
    let why = derive_why_summary(&original, false);
    assert_eq!(why.asked.as_ref().map(|q| q.text.as_str()), Some("Which color?"));
    lines.push(recap());
    lines.extend((0..5).map(|_| continuation()));
    lines.push(String::new());
    let after = TerminalLines::from_raw_lines(0, lines.iter().map(String::as_str).collect::<Vec<_>>());
    let actual = build(AgentKind::Claude, &after, None);
    assert_eq!(actual.blocks, original.blocks);
    assert_eq!(actual.status, original.status);
    assert_eq!(derive_why_summary(&actual, false), why);
    lines.push(reply("Green."));
    assert_eq!(read(&lines), ["P:Check", "A:Which color?", "A:Green."]);
}

#[test]
fn recap_needs_a_completed_turn() {
    for row in [recap(), format!("  {}", recap())] {
        let response = read(&[
            prompt("Check"),
            String::new(),
            reply("Ready."),
            String::new(),
            row,
            continuation(),
            String::new(),
        ]);
        assert_eq!(response.len(), 2);
        assert!(response[1].contains("Keep the blue note."));
    }
    let suffix = [recap(), continuation(), String::new()];
    for before in ["✻ Thinking…", "✻ Baked for later", "  ✻ Baked for 2s", "✻ Baked for 2s"] {
        let mut lines = vec![
            prompt("Check"),
            String::new(),
            reply("Ready."),
            String::new(),
            before.to_owned(),
            String::new(),
        ];
        lines.extend_from_slice(&suffix);
        assert!(read(&lines).iter().any(|text| text.contains("Keep the blue note.")));
    }
}

fn assert_recap_visible(rows: &[String]) {
    let mut lines = vec![
        prompt("Check"),
        String::new(),
        reply("Ready."),
        String::new(),
        completed(),
    ];
    lines.extend_from_slice(rows);
    let blocks = read(&lines);
    assert!(
        blocks.iter().any(|text| text.contains("Keep the blue note.")),
        "missing recap text in {blocks:?} for {rows:?}"
    );
}

#[test]
fn recap_requires_the_complete_program_span() {
    let blank = String::new();
    assert_recap_visible(&[blank.clone(), recap(), blank.clone()]);
    assert_recap_visible(&[recap(), continuation(), blank.clone()]);
    assert_recap_visible(&[blank.clone(), recap(), continuation()]);
    assert_recap_visible(&[blank.clone(), recap(), continuation(), reply("Next."), blank.clone()]);
    assert_recap_visible(&[
        blank.clone(),
        recap(),
        continuation(),
        "  Unstyled tail.".to_owned(),
        blank.clone(),
    ]);
    for carry in [
        "  Then check the map.".to_owned(),
        continuation().replacen("  ", " ", 1),
        continuation().replacen("  ", "   ", 1),
        continuation().replace("\x1b[3m", ""),
        continuation().replace(MUTED, ERROR),
        continuation().replace("map.", "\x1b[23mmap."),
        format!("\x1b]8;;https://example.org\x07{}\x1b]8;;\x07", continuation()),
    ] {
        assert_recap_visible(&[blank.clone(), recap(), carry, blank.clone()]);
    }
}

#[test]
fn one_row_recap_in_a_wide_terminal_stays_out_of_replies() {
    let whole = recap().replace("note.", "note. (turn off recaps in /config)");
    let turn = |rows: &[String]| {
        let mut lines = vec![
            prompt("Check"),
            String::new(),
            reply("Ready."),
            String::new(),
            completed(),
            String::new(),
        ];
        lines.extend_from_slice(rows);
        TerminalLines::from_raw_lines(0, lines.iter().map(String::as_str).collect::<Vec<_>>())
    };
    let input = turn(&[
        whole.clone(),
        String::new(),
        prompt("Next"),
        String::new(),
        reply("Done."),
    ]);
    assert_eq!(
        speakers(&build(AgentKind::Claude, &input, None).blocks),
        ["P:Check", "A:Ready.", "P:Next", "A:Done."]
    );
    assert_prefixes_agree(&input);
    // No blank row after it, or no program style: the row stays visible.
    for rows in [
        vec![whole.clone()],
        vec![whole.clone(), reply("Next.")],
        vec![whole.replace("\x1b[3m", ""), String::new()],
    ] {
        let blocks = speakers(&build(AgentKind::Claude, &turn(&rows), None).blocks);
        assert!(
            blocks.iter().any(|text| text.contains("Keep the blue note.")),
            "{blocks:?}"
        );
    }
}

#[test]
fn recap_lookalikes_stay_in_their_original_blocks() {
    let words = "※ recap: Keep the blue note.";
    assert_eq!(
        read(&[prompt(words), String::new(), reply(words)]),
        [format!("P:{words}"), format!("A:{words}")]
    );
    for row in [
        words.to_owned(),
        recap().replace("recap:", "Recap:"),
        recap().replace("recap:", "RECAP:"),
        recap().replace("Keep", "\x1b[23mKeep\x1b[3m"),
        recap().replace('※', "\x1b[1m※\x1b[22m"),
        recap().replace("\x1b[1m", ""),
        recap().replace("\x1b[3m", ""),
        recap().replace(MUTED, ERROR),
        format!("{PROMPT_BG}{}", recap()),
        format!("\x1b]8;;https://example.org\x07{}\x1b]8;;\x07", recap()),
    ] {
        assert_recap_visible(&[String::new(), row, continuation(), String::new()]);
    }
    assert_recap_visible(&[
        reply("```"),
        completed(),
        String::new(),
        recap(),
        continuation(),
        String::new(),
        "  ```".to_owned(),
    ]);
}

#[test]
fn paged_and_incremental_recaps_match_the_complete_input() {
    assert_prefixes_agree(&load_fixture("claude-recap.txt"));
}

fn assert_prefixes_agree(input: &TerminalLines) {
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for end in 1..=input.lines.len() {
        let prefix = TerminalLines {
            base_line: 0,
            lines: input.lines[..end].to_vec(),
        };
        let full = build(AgentKind::Claude, &prefix, None);
        let inc = builder.build(&prefix);
        assert_eq!(inc.blocks, full.blocks, "incremental length {end}");
        assert_eq!(inc.status, full.status, "incremental status at {end}");
        for page_size in [1, 2, 4, 10] {
            let paged = build_paged_document(AgentKind::Claude, &prefix, page_size).to_document();
            assert_eq!(paged.blocks, full.blocks, "page size {page_size}, length {end}");
            assert_eq!(paged.status, full.status, "paged status at {end}");
        }
    }
}

fn welcome() -> TerminalLines {
    load_fixture("claude-welcome-divider.txt")
}

#[test]
fn welcome_divider_stays_in_terminal_on_the_first_turn() {
    let input = welcome();
    let mut regular = input.clone();
    regular.lines.drain(..3);
    regular.base_line += 3;
    let doc = build(AgentKind::Claude, &input, None);
    assert_eq!(
        speakers(&doc.blocks),
        ["P:Where does the ferry leave?", "T", "A:Pier three."]
    );
    assert_eq!(doc.blocks, build(AgentKind::Claude, &regular, None).blocks);
    assert_eq!(input.lines[1].text, ".".repeat(58));
    assert_prefixes_agree(&input);

    let mut next = input;
    for idx in [0, 3] {
        let row = next.lines[idx].raw().replace("2.1.340", "3.20.4");
        next.lines[idx] = TerminalLine::from_raw(&row);
    }
    next.lines.drain(7..10);
    assert_eq!(
        speakers(&build(AgentKind::Claude, &next, None).blocks),
        speakers(&doc.blocks)
    );
}

fn assert_dots_visible(input: &TerminalLines, text: &str) {
    let doc = build(AgentKind::Claude, input, None);
    assert!(speakers(&doc.blocks).iter().any(|turn| turn.contains(text)), "{doc:?}");
}

#[test]
fn welcome_divider_needs_matching_versions_colors_logo_and_prompt() {
    let input = welcome();
    let dots = &input.lines[1].text;
    let raw = |idx: usize| input.lines[idx].raw();
    for (idx, row) in [
        (0, raw(0).replace("2.1.340", "2.1.341")),
        (0, raw(0).replace("Welcome", " Welcome")),
        (0, input.lines[0].text.clone()),
        (0, raw(0).replace("215;119;87", "122;85;29")),
        (0, raw(0).replace(MUTED, ERROR)),
        // The separate startup notice rule owns rows indented by one or two spaces.
        (1, format!("   {dots}")),
        (1, format!("{MUTED}{dots}")),
        (1, format!("{PROMPT_BG}{dots}")),
        (1, format!("\x1b]8;;https://example.org\x07{dots}\x1b]8;;\x07")),
        (2, "Earlier output".to_owned()),
        (3, raw(3).replace("\x1b[1m", "")),
        (3, raw(3).replace("▐", " ")),
        (4, input.lines[4].text.clone()),
        (4, raw(4).replacen("█", "", 1)),
        (4, raw(4).replace("215;119;87", "122;85;29")),
        (5, raw(5).replace("215;119;87", "122;85;29")),
        (5, input.lines[5].text.clone()),
        (7, "An unrelated row.".to_owned()),
        (10, input.lines[10].text.clone()),
    ] {
        let mut changed = input.clone();
        changed.lines[idx] = TerminalLine::from_raw(&row);
        assert_dots_visible(&changed, dots);
    }
    for text in [".".repeat(57), ".".repeat(59), format!("{}!", ".".repeat(57))] {
        let mut changed = input.clone();
        changed.lines[1] = TerminalLine::from_raw(&text);
        assert_dots_visible(&changed, &text);
    }
    let mut missing = input.clone();
    missing.lines.remove(2);
    assert_dots_visible(&missing, dots);
    let mut prefix = input.clone();
    prefix.lines.insert(0, TerminalLine::from_raw("Earlier output"));
    assert_dots_visible(&prefix, dots);
}

#[test]
fn welcome_divider_stops_at_the_notice_limit() {
    let mut input = welcome();
    let callout = input.lines[7].clone();
    input.lines.splice(7..9, std::iter::repeat_n(callout.clone(), 8));
    let blocks = build(AgentKind::Claude, &input, None).blocks;
    assert_eq!(
        speakers(&blocks),
        ["P:Where does the ferry leave?", "T", "A:Pier three."]
    );
    let mut distant = input.clone();
    distant.lines.insert(15, TerminalLine::from_raw(""));
    assert_dots_visible(&distant, &distant.lines[1].text);
    input.lines[6] = callout;
    assert_dots_visible(&input, &input.lines[1].text);
}

#[test]
fn welcome_divider_rejects_malformed_matching_versions() {
    for version in ["2.1", "2..1", "2.a.1", "2.1.0.4", "2.1.3 preview"] {
        let mut input = welcome();
        for idx in [0, 3] {
            let row = input.lines[idx].raw().replace("2.1.340", version);
            input.lines[idx] = TerminalLine::from_raw(&row);
        }
        assert_dots_visible(&input, &input.lines[1].text);
    }
}

#[test]
fn welcome_divider_preserves_authored_dots_and_code() {
    let dots = ".".repeat(58);
    assert_eq!(
        read(&[prompt(&dots), reply(&dots)]),
        [format!("P:{dots}"), format!("A:{dots}")]
    );
    let input = welcome();
    let mut quoted = vec![prompt("Show the terminal."), reply("```")];
    quoted.extend(input.lines[..6].iter().map(|line| format!("  {}", line.raw())));
    quoted.push("  ```".to_owned());
    assert!(read(&quoted).iter().any(|turn| turn.contains(&dots)));
    let mut replied = vec![prompt("Show the terminal."), reply("The output follows.")];
    replied.extend(input.lines.iter().map(|line| line.raw().to_owned()));
    assert!(read(&replied).iter().any(|turn| turn.contains(&dots)));
}

#[test]
fn welcome_divider_keeps_the_existing_cut_history_rule() {
    let mut input = welcome();
    input.lines.remove(0);
    input.base_line = 30;
    let mut incremental = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let with_dots = incremental.build(&input).clone();
    assert_dots_visible(&input, &input.lines[0].text);
    let mut clipped = input.clone();
    clipped.lines[0].mark_preceded();
    let held = incremental.build(&clipped);
    assert_eq!(held.blocks, with_dots.blocks[1..]);
    assert_eq!(held.blocks, build(AgentKind::Claude, &clipped, None).blocks);
    assert_eq!(incremental.build(&input).blocks, with_dots.blocks);
}
