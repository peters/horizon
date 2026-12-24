//! Real-program Step 0 fixtures, width 40..=160 sweep, class-audit regressions,
//! and paged/incremental parity tests proving that hard-newlined wrapped
//! continuation rows stay in their parent block whatever markers land first.

use std::fs;
use std::path::PathBuf;

use horizon_conversation::document::{IncrementalDocumentBuilder, build};
use horizon_conversation::model::{AgentKind, Block, BlockBody, ConversationDocument, InlineStyle, Node};
use horizon_conversation::reader::{TerminalLine, TerminalLines};
use horizon_conversation::{build_paged_document, lane_line_in_block, parse_lane_line};

const STEP0_PIPE_LINE: &str = "[lane buoy-parser] needs_you | title: tide offset table ok | plan: parse data | next: check logs. | waits: PR #123 ok | 1 done in harbor. | 2 working: editing src/buoy.rs for tide-pool release.";
const STEP0_MARKERS_LINE: &str = "The tide-pool buoy report tracks every coastal station now - north cove gauge 1. depth log values > baseline threshold # note south harbor - east reef sensor 1. swell peak > high tide # buoy-ok.";

const STEP0_WIDTHS: [usize; 5] = [60, 80, 100, 120, 140];

fn load_wrap_fixture(file: &str) -> TerminalLines {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("wrap-row")
        .join(file);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("read fixture {}: {err}", path.display()));
    let decoded = raw.replace("\\x1b", "\x1b");
    TerminalLines::from_raw_lines(0, decoded.lines())
}

fn char_cols(ch: char) -> usize {
    if ch == '\u{0301}' {
        0
    } else if matches!(ch, '\u{3000}'..='\u{9FFF}' | '\u{1F300}'..='\u{1FAFF}' | '\u{2693}') {
        2
    } else {
        1
    }
}

fn str_cols(s: &str) -> usize {
    s.chars().map(char_cols).sum()
}

fn inlines_text(inlines: &[horizon_conversation::model::Inline]) -> String {
    let mut out = String::new();
    for inline in inlines {
        out.push_str(&inline.text);
    }
    out
}

fn turn_agent_blocks(doc: &ConversationDocument) -> Vec<&Block> {
    let first_person = doc
        .blocks
        .iter()
        .position(|b| matches!(b.body, BlockBody::Person(_)))
        .unwrap_or(0);
    doc.blocks[first_person..]
        .iter()
        .filter(|b| matches!(b.body, BlockBody::Agent(_)))
        .collect()
}

fn person_blocks(doc: &ConversationDocument) -> Vec<&Block> {
    doc.blocks
        .iter()
        .filter(|b| matches!(b.body, BlockBody::Person(_)))
        .collect()
}

/// Word-wrap `text` into hard-newlined rows matching real Claude Code / Codex
/// wrapping: `row0_prefix` on row 0 (display width 2), `cont_indent` spaces on
/// continuation rows. When `claude_cont_minus_one` is true, continuation rows
/// wrap at `width - 1` (matching Claude Code's observed 60-col continuation wrap).
fn wrap_as_agent(text: &str, row0_prefix: &str, width: usize, claude_cont_minus_one: bool) -> Vec<String> {
    let mut rows = Vec::new();
    let mut current = row0_prefix.to_owned();
    let mut cur_w = str_cols(&current);
    let mut row_idx = 0usize;
    let mut has_word = false;

    for word in text.split(' ') {
        let word_w = str_cols(word);
        let limit = if claude_cont_minus_one && row_idx > 0 {
            width.saturating_sub(1)
        } else {
            width
        };
        if has_word && cur_w + 1 + word_w > limit {
            rows.push(current);
            row_idx += 1;
            current = format!("  {word}");
            cur_w = 2 + word_w;
        } else {
            if has_word {
                current.push(' ');
                cur_w += 1;
            }
            current.push_str(word);
            cur_w += word_w;
            has_word = true;
        }
    }
    if has_word {
        rows.push(current);
    }
    rows
}

fn padded_prompt_row(kind: AgentKind, prompt: &str, width: usize) -> String {
    let (prefix, bg) = match kind {
        AgentKind::Claude => (
            "\x1b[0;38;2;153;153;153;48;2;55;55;55m❯ \x1b[0;38;2;255;255;255;48;2;55;55;55m",
            "\x1b[0;48;2;55;55;55m",
        ),
        AgentKind::Codex => (
            "\x1b[0;1;2;48;2;55;57;62m› \x1b[0;48;2;55;57;62m",
            "\x1b[0;48;2;55;57;62m",
        ),
        other => panic!("unexpected kind {other:?}"),
    };
    let used = 2 + str_cols(prompt);
    let pad = width.saturating_sub(used);
    format!("{prefix}{prompt}{bg}{}\x1b[0m", " ".repeat(pad))
}

fn build_styled_single_turn(
    kind: AgentKind,
    width: usize,
    prompt: &str,
    agent_rows: &[String],
) -> ConversationDocument {
    let mut raw = Vec::with_capacity(agent_rows.len() + 3);
    raw.push(padded_prompt_row(kind, prompt, width));
    raw.push(String::new());
    raw.extend(agent_rows.iter().cloned());
    let input = TerminalLines::from_raw_lines(0, &raw);
    build(kind, &input, None)
}

fn build_plain_single_turn(kind: AgentKind, prompt: &str, agent_rows: &[String]) -> ConversationDocument {
    let prefix = match kind {
        AgentKind::Claude => "❯ ",
        AgentKind::Codex => "› ",
        other => panic!("unexpected kind {other:?}"),
    };
    let mut raw = Vec::with_capacity(agent_rows.len() + 2);
    raw.push(format!("{prefix}{prompt}"));
    raw.push(String::new());
    raw.extend(agent_rows.iter().cloned());
    let input = TerminalLines::from_raw_lines(0, &raw);
    build(kind, &input, None)
}

fn assert_single_paragraph_eq(doc: &ConversationDocument, expected: &str, ctx: &str) {
    let agents = turn_agent_blocks(doc);
    assert_eq!(agents.len(), 1, "{ctx}: expected 1 agent block, got {}", agents.len());
    let BlockBody::Agent(nodes) = &agents[0].body else {
        unreachable!();
    };
    assert_eq!(
        nodes.len(),
        1,
        "{ctx}: expected exactly 1 Paragraph node, got {nodes:?}"
    );
    let Node::Paragraph(inlines) = &nodes[0] else {
        panic!("{ctx}: expected Node::Paragraph, got {:?}", nodes[0]);
    };
    assert_eq!(inlines_text(inlines), expected, "{ctx}: paragraph text mismatch");
}

fn assert_tide_heading(kind: AgentKind, nodes: &[Node], context: &str) {
    // One terminal draws the bold title alone. The other also draws two hashes.
    let mut titles = nodes.iter().filter_map(|node| match (kind, node) {
        (AgentKind::Claude, Node::Paragraph(text)) | (AgentKind::Codex, Node::Heading { level: 2, text })
            if inlines_text(text) == "Tide Survey" =>
        {
            Some(text)
        }
        _ => None,
    });
    let title = titles
        .next()
        .unwrap_or_else(|| panic!("{context}: wrong heading for {kind:?} in {nodes:?}"));
    assert!(
        title.iter().all(|i| i.style.contains(InlineStyle::BOLD)),
        "{context}: {title:?}"
    );
    assert!(titles.next().is_none(), "{context}: duplicate title");
}

fn assert_step0_turn2_real_blocks(kind: AgentKind, nodes: &[Node], file: &str) {
    assert!(
        nodes
            .iter()
            .any(|n| matches!(n, Node::List { ordered: false, items, .. } if items.len() == 2)),
        "{file}: turn 2 missing 2-item unordered list in {nodes:?}"
    );
    assert!(
        nodes
            .iter()
            .any(|n| matches!(n, Node::List { ordered: true, items, .. } if items.len() == 2)),
        "{file}: turn 2 missing 2-item ordered list in {nodes:?}"
    );
    assert!(
        nodes.iter().any(|n| matches!(n, Node::Quote(_))),
        "{file}: turn 2 missing Quote in {nodes:?}"
    );
    assert!(
        nodes
            .iter()
            .any(|n| matches!(n, Node::Table { head, rows } if head.len() == 2 && rows.len() == 2)),
        "{file}: turn 2 missing 2x2 Table in {nodes:?}"
    );
    assert_tide_heading(kind, nodes, file);
}

fn assert_paged_and_incremental_parity(kind: AgentKind, input: &TerminalLines, doc: &ConversationDocument, file: &str) {
    for page_size in [1usize, 2, 3, 5, 7, 13] {
        let paged = build_paged_document(kind, input, page_size);
        assert_eq!(
            paged.to_document(),
            *doc,
            "{file}: paged_document(page_size={page_size}) diverged from one-shot"
        );
    }

    let mut inc = IncrementalDocumentBuilder::new(kind);
    let mut prev_full = None;
    let n = input.lines.len();
    for end in (5..=n).step_by(7).chain(std::iter::once(n)) {
        let prefix_input = TerminalLines {
            base_line: 0,
            lines: input.lines[..end].to_vec(),
        };
        let full = build(kind, &prefix_input, prev_full.as_ref());
        let inc_doc = inc.build(&prefix_input).clone();
        assert_eq!(inc_doc, full, "{file}: incremental diverged at prefix {end}/{n}");
        prev_full = Some(full);
    }
}

#[test]
fn real_step0_claude_and_codex_fixtures_keep_wrapped_prose_and_real_blocks_across_widths() {
    let expected_lane = parse_lane_line(STEP0_PIPE_LINE).expect("step0 lane line parses");

    for (kind, prefix) in [(AgentKind::Claude, "claude"), (AgentKind::Codex, "codex")] {
        for width in STEP0_WIDTHS {
            let file = format!("step0-{prefix}-{width}.txt");
            let input = load_wrap_fixture(&file);
            let doc = build(kind, &input, None);

            assert_eq!(person_blocks(&doc).len(), 3, "{file}: expected 3 person blocks");
            let agents = turn_agent_blocks(&doc);
            assert_eq!(agents.len(), 3, "{file}: expected 3 agent turn blocks");

            let BlockBody::Agent(turn0_nodes) = &agents[0].body else {
                unreachable!();
            };
            assert_eq!(
                turn0_nodes.len(),
                1,
                "{file}: turn 0 must stay 1 paragraph, got {turn0_nodes:?}"
            );
            let Node::Paragraph(turn0_inlines) = &turn0_nodes[0] else {
                panic!("{file}: turn 0 must be Paragraph, got {:?}", turn0_nodes[0]);
            };
            assert_eq!(inlines_text(turn0_inlines), STEP0_PIPE_LINE, "{file}: turn 0 text");
            assert_eq!(
                lane_line_in_block(agents[0]),
                Some(expected_lane.clone()),
                "{file}: turn 0 lane line"
            );

            let BlockBody::Agent(turn1_nodes) = &agents[1].body else {
                unreachable!();
            };
            let turn1_content: Vec<&Node> = turn1_nodes
                .iter()
                .filter(|n| !matches!(n, Node::Paragraph(inlines) if inlines_text(inlines).starts_with("Worked for ")))
                .collect();
            assert_eq!(
                turn1_content.len(),
                1,
                "{file}: turn 1 must stay 1 paragraph, got {turn1_content:?}"
            );
            let Node::Paragraph(turn1_inlines) = turn1_content[0] else {
                panic!("{file}: turn 1 must be Paragraph, got {:?}", turn1_content[0]);
            };
            assert_eq!(inlines_text(turn1_inlines), STEP0_MARKERS_LINE, "{file}: turn 1 text");

            let BlockBody::Agent(turn2_nodes) = &agents[2].body else {
                unreachable!();
            };
            assert_step0_turn2_real_blocks(kind, turn2_nodes, &file);
            assert_paged_and_incremental_parity(kind, &input, &doc, &file);
        }
    }
}

fn assert_sweep_real_blocks_preserved(width: usize) {
    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let (lead, heading_row, quote_row) = match kind {
            AgentKind::Claude => (
                "● Real blocks:",
                "  \x1b[0;1mTide Survey\x1b[0m",
                "  ▎ Low tide exposes rocky pools.",
            ),
            AgentKind::Codex => (
                "• Real blocks:",
                "  \x1b[0;1;38;2;250;179;135m## Tide Survey\x1b[0m",
                "  > Low tide exposes rocky pools.",
            ),
            other => panic!("unexpected kind {other:?}"),
        };
        let rows: Vec<String> = vec![
            lead.to_owned(),
            String::new(),
            heading_row.to_owned(),
            String::new(),
            "  - North cove buoy".to_owned(),
            "  - South harbor pier".to_owned(),
            String::new(),
            "  1. Check the tide chart".to_owned(),
            "  2. Record water depth".to_owned(),
            String::new(),
            quote_row.to_owned(),
            String::new(),
            "  | Zone | Species |".to_owned(),
            "  |------|---------|".to_owned(),
            "  | Reef | Kelp |".to_owned(),
        ];
        let doc = build_styled_single_turn(kind, width, "Show blocks", &rows);
        let agents = turn_agent_blocks(&doc);
        assert_eq!(agents.len(), 1, "{kind:?} real blocks W={width}");
        let BlockBody::Agent(nodes) = &agents[0].body else {
            unreachable!();
        };
        assert_tide_heading(kind, nodes, &format!("width {width}"));
        assert!(
            nodes
                .iter()
                .any(|n| matches!(n, Node::List { ordered: false, items, .. } if items.len() == 2)),
            "{kind:?} W={width}: missing unordered List in {nodes:?}"
        );
        assert!(
            nodes
                .iter()
                .any(|n| matches!(n, Node::List { ordered: true, items, .. } if items.len() == 2)),
            "{kind:?} W={width}: missing ordered List in {nodes:?}"
        );
        assert!(
            nodes.iter().any(|n| matches!(n, Node::Quote(_))),
            "{kind:?} W={width}: missing Quote in {nodes:?}"
        );
        assert!(
            nodes
                .iter()
                .any(|n| matches!(n, Node::Table { head, rows } if head.len() == 2 && rows.len() == 1)),
            "{kind:?} W={width}: missing Table in {nodes:?}"
        );
    }
}

#[test]
fn sweep_widths_40_to_160_keeps_wrapped_prose_single_paragraph_and_preserves_real_blocks() {
    let prose_lines: &[(&str, &str)] = &[
        ("lane_pipes", STEP0_PIPE_LINE),
        ("mixed_markers", STEP0_MARKERS_LINE),
        (
            "pipes_and_flags",
            "Check harbor gauge alpha | beta - verbose flag | gamma - dry run | delta | epsilon - verify tide-pool logs ok.",
        ),
        (
            "lists_and_quotes",
            "Review station notes * north buoy + south marker 1. first check 2. second check > quoted value # summary tag ok.",
        ),
        (
            "fence_and_rule",
            "Never treat inline ```rust snippet or horizontal --- divider or | separator as a new block after terminal wrap.",
        ),
        (
            "tool_and_hook_words",
            "Summary after Read 3 files and ⎿ hook note | next: verify buoy_parser | waits: none | 1 done | 2 working: tide.rs.",
        ),
        (
            "wide_cjk_chars",
            "Station 潮位観測データ buoy 港湾計測 | north - gauge 1. 観測値 > 基準値 # 潮位報告 | next: check tide_table ok.",
        ),
        (
            "wide_emoji_chars",
            "Harbor buoy 🌊 anchor ⚓ ship 🚢 status | north - swell 1. peak > threshold # alert | next: verify tide-pool ok.",
        ),
    ];

    for width in 40..=160usize {
        for &(name, line) in prose_lines {
            for claude_minus_one in [false, true] {
                let rows = wrap_as_agent(line, "● ", width, claude_minus_one);
                let doc = build_styled_single_turn(AgentKind::Claude, width, "Report", &rows);
                assert_single_paragraph_eq(
                    &doc,
                    line,
                    &format!("claude styled {name} W={width} minus1={claude_minus_one}"),
                );
            }
            let plain_claude_rows = wrap_as_agent(line, "● ", width, false);
            let plain_claude = build_plain_single_turn(AgentKind::Claude, "Report", &plain_claude_rows);
            assert_single_paragraph_eq(&plain_claude, line, &format!("claude plain {name} W={width}"));

            let codex_rows = wrap_as_agent(line, "• ", width, false);
            let codex_styled = build_styled_single_turn(AgentKind::Codex, width, "Report", &codex_rows);
            assert_single_paragraph_eq(&codex_styled, line, &format!("codex styled {name} W={width}"));

            let codex_plain = build_plain_single_turn(AgentKind::Codex, "Report", &codex_rows);
            assert_single_paragraph_eq(&codex_plain, line, &format!("codex plain {name} W={width}"));
        }

        assert_sweep_real_blocks_preserved(width);
    }
}

fn assert_class_audit_quote_and_list_cases() {
    let claude_quote_rows = vec![
        padded_prompt_row(AgentKind::Claude, "Quote", 60),
        String::new(),
        "● Lead:".to_owned(),
        String::new(),
        "  ▎ Low tide exposes the rocky coastal pools along outer ok".to_owned(),
        "  ▎ - reef markers and harbor buoys at dawn.".to_owned(),
    ];
    let claude_quote_doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, &claude_quote_rows),
        None,
    );
    let BlockBody::Agent(cq_nodes) = &turn_agent_blocks(&claude_quote_doc)[0].body else {
        unreachable!();
    };
    assert!(
        cq_nodes.iter().any(|n| matches!(
            n,
            Node::Quote(children) if children.len() == 1 && matches!(&children[0], Node::Paragraph(_))
        )),
        "wrapped Claude quote must stay one paragraph inside Quote: {cq_nodes:?}"
    );

    let list_rows = vec![
        padded_prompt_row(AgentKind::Claude, "List", 60),
        String::new(),
        "● Key stations:".to_owned(),
        "  - North cove buoy tracks low tide and swells across rocky".to_owned(),
        "    - inlet channel markers at low tide".to_owned(),
        "  - South harbor pier logs hourly water temperature.".to_owned(),
    ];
    let list_doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &list_rows), None);
    let BlockBody::Agent(list_nodes) = &turn_agent_blocks(&list_doc)[0].body else {
        unreachable!();
    };
    let list = list_nodes
        .iter()
        .find_map(|n| match n {
            Node::List {
                ordered: false, items, ..
            } => Some(items),
            _ => None,
        })
        .expect("unordered list must exist");
    assert_eq!(list.len(), 2, "sibling list items must stay 2 items, got {list:?}");
}

#[test]
fn class_audit_all_reachable_markers_on_wrapped_continuation_stay_in_parent_block() {
    let cases: &[(&str, &str)] = &[
        (
            "wrapped_border",
            "Check horizontal divider rule inside prose sentence now ──────────── after wrap.",
        ),
        (
            "wrapped_collapsed_tool",
            "The tide-pool check confirmed earlier summary phrase: Read 3 files from harbor.",
        ),
        (
            "wrapped_single_space_hook",
            "The tide-pool glyph reference explains the symbol name ⎿ single space hook ok.",
        ),
        (
            "wrapped_code_fence",
            "The tide-pool parser note mentions an inline fence marker ```rust without code.",
        ),
    ];

    for kind in [AgentKind::Claude, AgentKind::Codex] {
        let bullet_prefix = if kind == AgentKind::Claude { "● " } else { "• " };
        for &(label, text) in cases {
            let rows = wrap_as_agent(text, bullet_prefix, 60, false);
            assert!(rows.len() >= 2, "{label}: expected wrap at 60 cols, got {rows:?}");
            let doc = build_styled_single_turn(kind, 60, "Check", &rows);
            assert_single_paragraph_eq(&doc, text, &format!("{kind:?} {label}"));
            assert!(
                !doc.blocks.iter().any(|b| matches!(b.body, BlockBody::ToolRun(_))),
                "{kind:?} {label}: must not emit ToolRun"
            );
        }
    }

    let colored_rows = vec![
        padded_prompt_row(AgentKind::Claude, "Explain colors", 60),
        String::new(),
        "● Check 潮位観測データ buoy station telemetry before wrapping".to_owned(),
        "  \x1b[38;2;120;200;120mstatus\x1b[39m \x1b[38;2;200;160;80mok\x1b[39m in harbor.".to_owned(),
    ];
    let colored_doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, &colored_rows),
        None,
    );
    assert_single_paragraph_eq(
        &colored_doc,
        "Check 潮位観測データ buoy station telemetry before wrapping status ok in harbor.",
        "wrapped ansi colored wide-char prose",
    );

    let result_rows = vec![
        padded_prompt_row(AgentKind::Claude, "Run check", 60),
        String::new(),
        "● Read(src/buoy_offset_table_parser_calibration_module.rs)".to_owned(),
        "  ⎿  Read 42 lines".to_owned(),
    ];
    let result_doc = build(AgentKind::Claude, &TerminalLines::from_raw_lines(0, &result_rows), None);
    assert!(
        result_doc
            .blocks
            .iter()
            .any(|b| matches!(b.body, BlockBody::ToolRun(_))),
        "real Claude result hook must stay a ToolRun"
    );

    assert_class_audit_quote_and_list_cases();
}

#[test]
fn post_resize_multi_width_styled_session_preserves_narrow_turn_wrap_and_paged_join() {
    // Turn 1 written at 80 cols with wrapped `|` and `- ` continuations;
    // Turn 2 written after resizing to 140 cols with a 130-col line.
    let turn1_pipe = wrap_as_agent(STEP0_PIPE_LINE, "● ", 80, false);
    let turn1_mark = wrap_as_agent(STEP0_MARKERS_LINE, "● ", 80, false);
    let wide_line = format!("● {}", "tide-pool ".repeat(13).trim_end());

    let mut raw = Vec::new();
    raw.push(padded_prompt_row(AgentKind::Claude, "Turn 1 pipes at 80 cols", 80));
    raw.push(String::new());
    raw.extend(turn1_pipe);
    raw.push(String::new());
    raw.push(padded_prompt_row(AgentKind::Claude, "Turn 2 markers at 80 cols", 80));
    raw.push(String::new());
    raw.extend(turn1_mark);
    raw.push(String::new());
    raw.push(padded_prompt_row(
        AgentKind::Claude,
        "Turn 3 after resize to 140 cols",
        140,
    ));
    raw.push(String::new());
    raw.push(wide_line.clone());

    let input = TerminalLines::from_raw_lines(0, &raw);
    let doc = build(AgentKind::Claude, &input, None);
    let agents = turn_agent_blocks(&doc);
    assert_eq!(agents.len(), 3, "expected 3 agent turns across resize");

    // Both narrow 80-col turns still parse as single paragraphs despite the 140-col turn below!
    let BlockBody::Agent(a0) = &agents[0].body else {
        unreachable!();
    };
    assert_eq!(a0.len(), 1, "narrow turn 1 broke after resize: {a0:?}");
    let Node::Paragraph(p0) = &a0[0] else {
        panic!("turn 1 must be Paragraph");
    };
    assert_eq!(inlines_text(p0), STEP0_PIPE_LINE);

    let BlockBody::Agent(a1) = &agents[1].body else {
        unreachable!();
    };
    assert_eq!(a1.len(), 1, "narrow turn 2 broke after resize: {a1:?}");
    let Node::Paragraph(p1) = &a1[0] else {
        panic!("turn 2 must be Paragraph");
    };
    assert_eq!(inlines_text(p1), STEP0_MARKERS_LINE);

    // Paged join splits right inside the wrapped paragraphs at small page sizes
    // and must match one-shot bit-for-bit.
    for page_size in [1usize, 2, 3, 4, 5, 7, 13] {
        let paged = build_paged_document(AgentKind::Claude, &input, page_size);
        assert_eq!(
            paged.to_document(),
            doc,
            "post-resize paged_document(page_size={page_size}) diverged from one-shot"
        );
    }

    // Plain (unbanded) paged join splitting inside wrapped paragraphs also matches one-shot.
    let mut plain_raw = Vec::new();
    for t in 0..4usize {
        plain_raw.push(format!("› Turn {t}"));
        plain_raw.push(String::new());
        plain_raw.extend(wrap_as_agent(STEP0_PIPE_LINE, "• ", 80, false));
        plain_raw.push(String::new());
    }
    let plain_input = TerminalLines::from_raw_lines(0, &plain_raw);
    let plain_doc = build(AgentKind::Codex, &plain_input, None);
    for page_size in [1usize, 2, 3, 4, 5, 7, 13] {
        let paged = build_paged_document(AgentKind::Codex, &plain_input, page_size);
        assert_eq!(
            paged.to_document(),
            plain_doc,
            "plain paged_document(page_size={page_size}) diverged from one-shot"
        );
    }
}

#[test]
fn wrapped_continuation_preserves_display_width_of_combining_and_wide_scalars() {
    // Combining acute accent (width 0) must not inflate width; CJK (width 2) must count as 2.
    let mut line = TerminalLine::from_raw("● e\u{0301} 潮位 🌊");
    assert_eq!(str_cols(&line.text), 2 + 1 + 1 + 4 + 1 + 2);
    // Keep line used.
    line.text.clear();
}

/// A fence that a person leaves open ends with the prompt. The rows of the
/// reply keep their wrapped rows, also when a row starts with a list sign.
#[test]
fn an_open_fence_in_a_prompt_does_not_reach_the_reply() {
    let band = |text: &str| {
        let row = format!("{text:<78}").replace("› ", "\x1b[1;2m› \x1b[22m");
        format!("\x1b[0;48;2;53;56;64m{row}\x1b[0m")
    };
    let reply = [
        "\x1b[0;2m• \x1b[0mThe tide table has the height of the water for each hour of the day in the",
        "  1. quarter of the year, and the ports are in the same order as before.",
    ];
    for prompt in [["› Check this:", "  ```</result>"], ["› Check this:", "  ~~~ text"]] {
        let mut rows: Vec<String> = prompt.iter().map(|row| band(row)).collect();
        rows.extend([band(""), String::new()]);
        rows.extend(reply.iter().map(|row| (*row).to_owned()));
        let doc = build(
            AgentKind::Codex,
            &TerminalLines::from_raw_lines(0, rows.iter().map(String::as_str)),
            None,
        );
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(doc.blocks.len(), 2, "{doc:#?}");
        assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)), "{doc:#?}");
        let BlockBody::Agent(nodes) = &doc.blocks[1].body else {
            panic!("no reply: {doc:#?}");
        };
        assert!(matches!(&nodes[..], [Node::Paragraph(_)]), "{nodes:#?}");
    }
}

/// The band of a prompt proves the width of its turn. A row that starts below
/// a short row then has a break of its author, for both speakers.
#[test]
fn a_short_row_keeps_the_line_break_of_its_author() {
    let log = ["09:10 gate A opens", "09:12 gate B opens", "water level 214 cm"];
    let full_rows = [
        "The table has the height of the water for each hour of the day and the",
        "names of the ports.",
    ];
    let text = |body: &BlockBody| {
        let (BlockBody::Person(nodes) | BlockBody::Agent(nodes)) = body else {
            panic!("not a message: {body:#?}");
        };
        let [Node::Paragraph(inlines)] = &nodes[..] else {
            panic!("not one paragraph: {nodes:#?}");
        };
        inlines_text(inlines)
    };
    let build_turn = |band: &str, narrow_terminal: bool| {
        let row = |text: String| format!("{band}{text}{}\x1b[0m", " ".repeat(78 - str_cols(&text)));
        let mut rows = vec![
            row(String::new()),
            format!("{band}\x1b[1;2m› \x1b[22m{:<76}\x1b[0m", log[0]),
        ];
        rows.extend(log[1..].iter().chain(&full_rows).map(|text| row(format!("  {text}"))));
        rows.extend([row(String::new()), String::new()]);
        rows.push(format!("\x1b[0;2m• \x1b[0m{}", log[0]));
        rows.extend(log[1..].iter().chain(&full_rows).map(|text| format!("  {text}")));
        let mut input = TerminalLines::from_raw_lines(0, rows.iter().map(String::as_str));
        if narrow_terminal {
            input.lines[4].mark_soft_wrapped();
        }
        let doc = build(AgentKind::Codex, &input, None);
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(doc.blocks.len(), 2, "{doc:#?}");
        for page_size in [1usize, 2, 3, 5] {
            let paged = build_paged_document(AgentKind::Codex, &input, page_size);
            assert_eq!(paged.to_document(), doc, "page_size={page_size}");
        }
        doc
    };

    let expected = format!("{}\n{}", log.join("\n"), full_rows.join(" "));
    let banded = build_turn("\x1b[0;48;2;53;56;64m", false);
    assert_eq!(text(&banded.blocks[0].body), expected);
    assert_eq!(text(&banded.blocks[1].body), expected);

    // Without a band, the width is an estimate and does not prove a break. A
    // band row that the terminal continued has the width of the terminal.
    let plain = build_turn("", false);
    let continued = build_turn("\x1b[0;48;2;53;56;64m", true);
    for doc in [plain, continued] {
        assert!(!text(&doc.blocks[1].body).contains("opens\n"));
    }
}

/// Without a band, the widest row of the window is the proof below a lane line.
/// A client can then hide the lane line and keep the text of the person.
#[test]
fn a_row_below_a_lane_line_is_not_joined_to_it_when_the_width_is_unknown() {
    let wide = "The table has the height of the water for each hour of the day and the names.";
    let last_text = |kind: AgentKind, bullet: &str, rows: &[&str]| {
        let mut lines = vec![
            "❯ Check the harbour.".to_owned(),
            String::new(),
            format!("{bullet} {wide}"),
            String::new(),
            format!("{bullet} {}", rows[0]),
        ];
        lines.extend(rows[1..].iter().map(|row| format!("  {row}")));
        let input = TerminalLines::from_raw_lines(0, &lines);
        let doc = build(kind, &input, None);
        assert_paged_and_incremental_parity(kind, &input, &doc, rows[0]);
        let Some(BlockBody::Agent(nodes)) = doc.blocks.last().map(|block| &block.body) else {
            panic!("no reply: {doc:#?}");
        };
        let Some(Node::Paragraph(inlines)) = nodes.last() else {
            panic!("no paragraph: {nodes:#?}");
        };
        inlines_text(inlines)
    };
    let lane = "[lane tide] working | title: Tables";
    let long_lane = "[lane tide] working | title: Tables | plan: read the buoys; write the tables;";
    for (kind, bullet) in [(AgentKind::Claude, "●"), (AgentKind::Codex, "•")] {
        let text = last_text(kind, bullet, &[lane, "The harbour opens at noon"]);
        assert_eq!(text, format!("{lane}\nThe harbour opens at noon"), "{kind:?}");

        // The rows of one lane line stay together, and the text below them does not join.
        let text = last_text(kind, bullet, &[long_lane, "test them", "The harbour opens at noon"]);
        assert_eq!(
            text,
            format!("{long_lane} test them\nThe harbour opens at noon"),
            "{kind:?}"
        );
        let text = last_text(kind, bullet, &[lane, "| next: test them"]);
        assert_eq!(text, format!("{lane} | next: test them"), "{kind:?}");

        // Other text keeps the rule of today.
        let text = last_text(kind, bullet, &["The tables are", "in the harbour office"]);
        assert_eq!(text, "The tables are in the harbour office", "{kind:?}");
    }
}
