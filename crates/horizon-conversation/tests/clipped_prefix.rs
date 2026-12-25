//! Evidence for the start of a cut terminal window (CONV-126).

use horizon_conversation::document::build;
use horizon_conversation::reader::{ReaderLimits, TerminalLines};
use horizon_conversation::{
    AgentKind, BlockBody, IncrementalDocumentBuilder, build_paged_history, parse_older_history_page,
};

const READERS: [AgentKind; 2] = [AgentKind::Claude, AgentKind::Codex];

fn sample(kind: AgentKind) -> TerminalLines {
    let (person, agent) = match kind {
        AgentKind::Claude => ("❯ Check", "● Sorted."),
        AgentKind::Codex => ("› Check", "• Sorted."),
        _ => unreachable!(),
    };
    TerminalLines::from_raw_lines(
        76,
        [
            "   Inventory in progress",
            "",
            agent,
            "",
            person,
            "",
            agent,
            "",
            person,
            "",
            agent,
            "",
        ],
    )
}

#[test]
fn the_same_lines_can_be_a_true_start_or_a_clipped_window() {
    for kind in READERS {
        let start = sample(kind);
        let mut reader = IncrementalDocumentBuilder::new(kind);
        let original = reader.build(&start).clone();
        assert_eq!(original.blocks[0].id.line(), start.base_line);
        assert!(original.blocks.len() >= 5);
        assert_eq!(reader.build(&start), &original);
        assert!(reader.last_was_incremental());

        let mut cut = start.clone();
        cut.lines[0].mark_preceded();
        let held = reader.build(&cut).clone();
        assert_eq!(held, build(kind, &cut, Some(&original)));
        assert_eq!(held.blocks, original.blocks[1..]);
        assert_eq!(held.revision, original.revision + 1);
        assert_eq!(reader.build(&cut), &held);
        assert!(reader.last_was_incremental());
        let again = reader.build(&start);
        assert_eq!(again.blocks, original.blocks);
        assert_eq!(again.revision, held.revision + 1);
    }
}

#[test]
fn reader_and_page_limits_never_lend_a_tool_result_to_a_later_reply() {
    for kind in READERS {
        let mut rows = vec!["   Inventory in progress"; ReaderLimits::MAX_PARSED_LINES + 20];
        let answer = if kind == AgentKind::Claude {
            "● Sorted."
        } else {
            "• Sorted."
        };
        rows.extend(["", answer, ""]);
        let input = TerminalLines::from_raw_lines(0, &rows);
        let expected = (rows.len() - 2) as u64;
        let mut reader = IncrementalDocumentBuilder::new(kind);
        let page = parse_older_history_page(kind, &input, None, rows.len() as u64);
        for doc in [
            build(kind, &input, None),
            reader.build(&input).clone(),
            page.into_document(),
        ] {
            assert_eq!(doc.blocks.len(), 1);
            assert_eq!(doc.blocks[0].id.line(), expected);
        }

        let mut real_tool = vec![if kind == AgentKind::Claude {
            "● Bash(show-stock)"
        } else {
            "• Ran show-stock"
        }];
        real_tool.push(if kind == AgentKind::Claude {
            "  ⎿  first"
        } else {
            "  └ first"
        });
        real_tool.extend(rows);
        let paged = build_paged_history(kind, &TerminalLines::from_raw_lines(0, real_tool), 512);
        assert_eq!(
            paged
                .blocks
                .iter()
                .filter(|b| matches!(b.body, BlockBody::Agent(_)))
                .count(),
            1
        );
        assert_eq!(paged.blocks.last().expect("marked answer").id.line(), expected + 2);
    }
}

#[test]
fn a_proved_prompt_band_or_reply_stays_visible_at_a_cut() {
    let band = |row: &str| format!("\x1b[0;48;2;53;56;64m{row:120}\x1b[0m");
    let mut input = TerminalLines::from_raw_lines(
        28,
        [
            band("  Read these charts"),
            band("  before sailing."),
            band(""),
            String::new(),
            "• Sorted.".to_owned(),
        ],
    );
    input.lines[0].mark_preceded();
    let doc = build(AgentKind::Codex, &input, None);
    assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
    assert_eq!(doc.blocks[0].id.line(), 28);

    for kind in READERS {
        let mut input = sample(kind);
        input.lines.drain(..2);
        input.lines[0].mark_preceded();
        let doc = build(kind, &input, None);
        assert_eq!(doc.blocks[0].id.line(), input.base_line);
        assert!(matches!(doc.blocks[0].body, BlockBody::Agent(_)));
    }
}

#[test]
fn a_clipped_unknown_prefix_does_not_create_a_conversation() {
    let mut input = TerminalLines::from_raw_lines(0, ["   Inventory in progress", "   Shelf 0015"]);
    input.lines[0].mark_preceded();
    for kind in READERS {
        let doc = build(kind, &input, None);
        assert!(!doc.has_conversation_form);
        assert_eq!(doc.blocks, []);
    }
}

#[test]
fn continuity_can_prove_only_a_reply_that_had_a_marker() {
    for (kind, reply, status) in [
        (AgentKind::Claude, "● Sorted.", "✻ Thinking…"),
        (AgentKind::Codex, "• Sorted.", "• Working (5s • esc to interrupt)"),
    ] {
        for marked in [false, true] {
            let mut rows = vec![if marked { reply } else { "  Stock follows" }];
            rows.extend(["  Inventory in progress"; 20]);
            rows.extend(["", status, ""]);
            let whole = TerminalLines::from_raw_lines(76, rows);
            let mut reader = IncrementalDocumentBuilder::new(kind);
            let first = reader.build(&whole);
            assert!(first.has_conversation_form);
            assert_eq!(first.blocks.len(), 1);
            let mut cut = TerminalLines {
                base_line: 77,
                lines: whole.lines[1..].to_vec(),
            };
            cut.lines[0].mark_preceded();
            let next = reader.build(&cut);
            assert_eq!(next.blocks.len(), usize::from(marked), "{kind:?} marked {marked}");
            assert!(next.status.is_some());
            assert_eq!(reader.continued_reply(), marked.then_some(76));
        }
    }
}

#[test]
fn a_sliding_window_keeps_cut_evidence_when_splicing_unchanged_turns() {
    for (kind, person, agent) in [(AgentKind::Claude, "❯", "●"), (AgentKind::Codex, "›", "•")] {
        let mut rows = vec!["   Inventory".to_owned(), "   Shelf 0015".to_owned(), String::new()];
        for index in 0..50 {
            rows.extend([
                format!("{person} Check {index}"),
                String::new(),
                format!("{agent} Done {index}."),
                String::new(),
            ]);
        }
        let mut first = TerminalLines::from_raw_lines(76, &rows);
        first.lines[0].mark_preceded();
        let mut reader = IncrementalDocumentBuilder::new(kind);
        let before = reader.build(&first).clone();
        assert_eq!(before.blocks[0].id.line(), 79);

        rows.push(format!("{person} Check 50"));
        let mut shifted = TerminalLines::from_raw_lines(77, &rows[1..]);
        shifted.lines[0].mark_preceded();
        let current = reader.build(&shifted);
        assert_eq!(current, &build(kind, &shifted, Some(&before)));
        assert_eq!(current.blocks.first(), before.blocks.first());
        // The second reader may hold the prompt at the end of the
        // shortened head as a draft and require a full read.
        if kind == AgentKind::Claude {
            assert!(reader.last_was_incremental());
        }
    }
}

#[test]
fn a_result_at_a_known_cut_does_not_add_a_call_to_the_next_group() {
    let mut input = TerminalLines::from_raw_lines(76, ["  ⎿ first", "", "⏺ Bash(next)", "  ⎿ second", "", "⏺ Done."]);
    let mut reader = IncrementalDocumentBuilder::new(AgentKind::Claude);
    let whole = reader.build(&input).clone();
    let BlockBody::ToolRun(calls) = &whole.blocks[0].body else {
        panic!("expected tool run");
    };
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0].preview, ["first"]);
    assert_eq!(calls[1].preview, ["second"]);
    input.lines[0].mark_preceded();
    let cut = reader.build(&input);
    assert_eq!(cut.blocks[0].id.line(), 78);
    assert_eq!(cut.blocks[0].body, BlockBody::ToolRun(calls[1..].to_vec()));
    assert_eq!(cut.blocks[1..], whole.blocks[1..]);
}

/// The rows that end a window: the input field of the agent program.
fn input_frame(kind: AgentKind) -> Vec<String> {
    match kind {
        AgentKind::Claude => {
            let rule = "─".repeat(120);
            let prompt = "❯\u{a0}\x1b[7m \x1b[0m".to_owned();
            vec![
                String::new(),
                rule.clone(),
                prompt,
                rule,
                "  ? for shortcuts".to_owned(),
            ]
        }
        AgentKind::Codex => vec![
            String::new(),
            "\x1b[1m›\x1b[22m \x1b[2mAsk Codex to do anything\x1b[22m".to_owned(),
            String::new(),
            "  GPT-6-Luna medium · /home/demo/tide-pool".to_owned(),
        ],
        _ => unreachable!(),
    }
}

fn cut_window(kind: AgentKind, rows: &[&str]) -> TerminalLines {
    let mut all: Vec<String> = rows.iter().map(|row| (*row).to_owned()).collect();
    all.extend(input_frame(kind));
    let mut input = TerminalLines::from_raw_lines(76, all);
    input.lines[0].mark_preceded();
    input
}

#[test]
fn the_rest_of_a_reply_above_the_input_field_is_a_reply() {
    let rows = [
        "  The pumps are ready.",
        "",
        "  - North basin",
        "    is full.",
        "",
        "  Open the gate.",
    ];
    for kind in READERS {
        let input = cut_window(kind, &rows);
        let doc = build(kind, &input, None);
        assert!(doc.has_conversation_form, "{kind:?}");
        assert_eq!(doc.blocks.len(), 1, "{kind:?}: {:?}", doc.blocks);
        assert_eq!(doc.blocks[0].id.line(), 76);
        let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
            panic!("{kind:?}: expected a reply: {:?}", doc.blocks[0].body);
        };
        assert_eq!(nodes.len(), 3, "{kind:?}: {nodes:?}");

        let mut reader = IncrementalDocumentBuilder::new(kind);
        assert_eq!(reader.build(&input).blocks, doc.blocks);

        // The next prompt does not take the text away again.
        let band = |row: &str| format!("\x1b[0;48;2;53;56;64m{row:120}\x1b[0m");
        let turn = if kind == AgentKind::Claude {
            vec![band("❯ Check"), String::new(), "● Sorted.".to_owned()]
        } else {
            let prompt = format!("\x1b[0;1;2;48;2;53;56;64m› \x1b[22m{:118}\x1b[0m", "Check");
            let turn = [band(""), prompt, band("")];
            turn.into_iter()
                .chain([String::new(), "• Sorted.".to_owned()])
                .collect()
        };
        let mut longer = rows.to_vec();
        longer.push("");
        longer.extend(turn.iter().map(String::as_str));
        let longer = cut_window(kind, &longer);
        let next = reader.build(&longer);
        assert_eq!(next.blocks.len(), 3, "{kind:?}: {:?}", next.blocks);
        assert_eq!(next.blocks[0], doc.blocks[0]);
        assert_eq!(next.blocks, build(kind, &longer, None).blocks);
    }
}

/// Nested code has the indent of tool output, so alone it proves no reply
/// (CONV-312).
#[test]
fn a_cut_answer_of_only_nested_code_is_a_reply_only_with_text_after_it() {
    let code = ["      if gate.is_open() {", "          pump.start();", "      }"];
    for kind in READERS {
        let doc = build(kind, &cut_window(kind, &code), None);
        assert!(
            doc.blocks
                .iter()
                .all(|block| !matches!(block.body, BlockBody::Agent(_))),
            "{kind:?}: {:?}",
            doc.blocks
        );

        let mut closed = code.to_vec();
        closed.extend(["", "  The gate is open."]);
        let doc = build(kind, &cut_window(kind, &closed), None);
        assert_eq!(doc.blocks.len(), 1, "{kind:?}: {:?}", doc.blocks);
        assert_eq!(doc.blocks[0].id.line(), 76);
        let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
            panic!("{kind:?}: expected a reply: {:?}", doc.blocks[0].body);
        };
        let shown = format!("{nodes:?}");
        assert!(
            shown.contains("pump.start();") && shown.contains("The gate is open."),
            "{kind:?}: {shown}"
        );
    }
}

#[test]
fn rows_that_are_not_reply_text_stay_out_of_the_replies_at_a_cut() {
    let band = |row: &str| format!("\x1b[0;48;2;53;56;64m{row:120}\x1b[0m");
    for kind in READERS {
        let prompt = [band("  Read these charts"), band("  before sailing.")];
        let hook = if kind == AgentKind::Claude {
            "  ⎿  first"
        } else {
            "  └ first"
        };
        for rows in [
            vec!["     12 + gate = open", "     13 + pump = ready"],
            vec!["    second row of output", "    third row of output"],
            vec![hook, "    second row of output"],
            prompt.iter().map(String::as_str).collect(),
        ] {
            let doc = build(kind, &cut_window(kind, &rows), None);
            assert!(
                doc.blocks
                    .iter()
                    .all(|block| !matches!(block.body, BlockBody::Agent(_))),
                "{kind:?} {rows:?}: {:?}",
                doc.blocks
            );
        }

        // Above an answer, or above a prompt without a band, the rows can be
        // the rest of a prompt.
        let markers = if kind == AgentKind::Claude {
            ["● Sorted.", "❯ Check"]
        } else {
            ["• Sorted.", "› Check"]
        };
        for next in markers {
            let doc = build(kind, &cut_window(kind, &["  before sailing.", "", next]), None);
            assert_eq!(doc.blocks[0].id.line(), 78, "{kind:?}: {:?}", doc.blocks);
        }
    }
}
