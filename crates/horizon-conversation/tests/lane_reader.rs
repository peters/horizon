//! Reader-level tests for lane line extraction across Claude Code and Codex
//! terminal shapes, including wrapped rows that begin with `|` or `- ` and the
//! remaining inline-markdown delimiter limit.

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, ConversationDocument, LaneLine, LaneMark, LaneState, LaneStepMark, derive_lane_summary,
    lane_line_in_block, parse_lane_line,
};

const READER_KINDS: [AgentKind; 2] = [AgentKind::Claude, AgentKind::Codex];

fn agent_turn_lines(kind: AgentKind, prompt: &str, agent_rows: &[&str]) -> Vec<String> {
    let (person_prefix, agent_prefix) = match kind {
        AgentKind::Claude => ("❯ ", "● "),
        AgentKind::Codex => ("› ", "• "),
        other => panic!("unexpected kind {other:?}"),
    };
    let mut lines = vec![format!("{person_prefix}{prompt}")];
    for (idx, row) in agent_rows.iter().enumerate() {
        if idx == 0 {
            lines.push(format!("{agent_prefix}{row}"));
        } else if row.is_empty() {
            lines.push(String::new());
        } else {
            lines.push(format!("  {row}"));
        }
    }
    lines
}

fn build_turn_doc(kind: AgentKind, cols: Option<usize>, prompt: &str, agent_rows: &[&str]) -> ConversationDocument {
    let lines = agent_turn_lines(kind, prompt, agent_rows);
    let input = match cols {
        Some(width) => TerminalLines::from_raw_lines_cols(0, width, &lines),
        None => TerminalLines::from_raw_lines(0, &lines),
    };
    build(kind, &input, None)
}

fn last_agent_lane(doc: &ConversationDocument) -> Option<LaneLine> {
    let agent_block = doc
        .blocks
        .iter()
        .rev()
        .find(|block| matches!(block.body, BlockBody::Agent(_)))
        .expect("agent block must exist");
    lane_line_in_block(agent_block)
}

#[test]
fn standalone_and_wrapped_lane_paragraphs_claude_and_codex() {
    let simple = "[lane buoy-parser] working | next: run tests";
    let full = "[lane buoy-parser] needs_you | title: Update tide_table for harbour (#123) | plan: read fixtures; edit buoy_parser; run tests | next: check tide_table | waits: approve PR #123 | 1 done | 2 working: editing src/buoy.rs";
    let four_row_expected = "[lane buoy-parser] needs_you | title: Update tide_table for harbour (#123) | plan: read fixtures; edit buoy_parser; run tests | next: check tide_table | waits: approve PR #123 and merge | 1 done | 2 working: editing src/buoy.rs";
    let kept_nl_expected =
        "[lane buoy-parser] working | title: Fix tide parser. Part two | plan: read; write | next: run tests";
    let styled_expected = "[lane buoy-parser] working | title: Fix buoy_parser offsets | next: run tests";

    let cases: &[(&str, Option<usize>, &[&str], &str)] = &[
        (
            "standalone paragraph",
            None,
            &["Updated the buoy parser.", "", simple],
            simple,
        ),
        ("single-row full lane", None, &[full], full),
        (
            "three-row mid-field wrap",
            None,
            &[
                "[lane buoy-parser] needs_you | title: Update tide_table for harbour (#123) | plan: read",
                "fixtures; edit buoy_parser; run tests | next: check tide_table | waits: approve PR #123 | 1",
                "done | 2 working: editing src/buoy.rs",
            ],
            full,
        ),
        (
            "four-row mid-field wrap",
            None,
            &[
                "[lane buoy-parser] needs_you | title: Update tide_table",
                "for harbour (#123) | plan: read fixtures; edit buoy_parser;",
                "run tests | next: check tide_table | waits: approve PR #123",
                "and merge | 1 done | 2 working: editing src/buoy.rs",
            ],
            four_row_expected,
        ),
        (
            "wrapped lane with internal newline",
            None,
            &[
                "[lane buoy-parser] working | title: Fix tide parser.",
                "Part two | plan: read; write | next: run tests",
            ],
            kept_nl_expected,
        ),
        (
            "ANSI inline code span",
            Some(120),
            &[
                "[lane buoy-parser] working | title: Fix \x1b[38;2;177;185;249mbuoy_parser\x1b[39m offsets | next: run tests",
            ],
            styled_expected,
        ),
    ];

    for kind in READER_KINDS {
        for &(label, cols, rows, expected_raw) in cases {
            let expected = parse_lane_line(expected_raw).unwrap_or_else(|| panic!("expected parses: {label}"));
            let doc = build_turn_doc(kind, cols, "Check buoy", rows);
            assert_eq!(last_agent_lane(&doc), Some(expected), "{kind:?} {label}");
        }
    }
}

#[test]
fn same_paragraph_lane_line_after_prose_is_rejected_claude_and_codex() {
    let simple = "[lane buoy-parser] working | next: run tests";
    let rejected_cases: &[(&str, &[&str])] = &[
        ("short sentence kept newline", &["Updated the buoy parser.", simple]),
        (
            "long sentence space-joined",
            &[
                "Updated the buoy parser and checked every harbour offset in the tide-pool suite.",
                simple,
            ],
        ),
        (
            "non-sentence row space-joined",
            &["Updated the buoy parser (3 files)", simple],
        ),
        (
            "2n multi-row prose kept newline",
            &[
                "I updated the buoy parser across the tide-pool crate and checked the fixtures",
                "and verified all harbour offsets.",
                simple,
            ],
        ),
    ];

    for &(label, rows) in rejected_cases {
        assert_no_lane_for_both_readers(rows, label);
    }
}

#[test]
fn known_limit_markdown_delimiters_in_fields_lose_backticks_and_asterisks() {
    for kind in READER_KINDS {
        let doc = build_turn_doc(
            kind,
            Some(120),
            "Fix tide table",
            &["[lane buoy-parser] working | title: Fix `buoy_parser` **now** | next: run tests"],
        );
        let parsed = last_agent_lane(&doc).expect("line still parses without markdown delimiters");
        assert_eq!(parsed.title.as_deref(), Some("Fix buoy_parser now"));
        assert_eq!(parsed.next.as_deref(), Some("run tests"));
    }
}

#[test]
fn wrapped_three_row_120_cols_matches_unwrapped_lane_line() {
    let full = "[lane buoy-parser] working | title: Update seasonal tide offset table for harbour buoys (#123) | plan: read tide fixtures; update buoy_parser offsets; verify harbour tests | next: run full tide-pool suite | waits: none | 1 done: loaded four tables | 2 working: editing src/buoy.rs";
    let expected = parse_lane_line(full).expect("unwrapped line parses");

    // 3 rows, each <= 120 columns (including the 2-char agent/indent prefix), no row starts with `|` or `- `.
    let wrapped_rows = [
        "[lane buoy-parser] working | title: Update seasonal tide offset table for harbour buoys (#123) | plan: read tide",
        "fixtures; update buoy_parser offsets; verify harbour tests | next: run full tide-pool suite | waits: none | 1 done:",
        "loaded four tables | 2 working: editing src/buoy.rs",
    ];
    for row in wrapped_rows {
        assert!(row.len() + 2 <= 120, "row exceeds 120 cols: {}", row.len() + 2);
        assert!(!row.starts_with('|') && !row.starts_with("- "));
    }

    for kind in READER_KINDS {
        let unwrapped_doc = build_turn_doc(kind, None, "Update tide offsets", &[full]);
        let wrapped_doc = build_turn_doc(kind, Some(120), "Update tide offsets", &wrapped_rows);

        let unwrapped_lane = last_agent_lane(&unwrapped_doc).expect("unwrapped lane");
        let wrapped_lane = last_agent_lane(&wrapped_doc).expect("wrapped 3-row lane");
        assert_eq!(unwrapped_lane, expected, "{kind:?} unwrapped matches parser");
        assert_eq!(wrapped_lane, unwrapped_lane, "{kind:?} 3-row wrap matches unwrapped");

        let summary = derive_lane_summary(&wrapped_doc).expect("derived summary");
        assert_eq!(summary.slug, "buoy-parser");
        assert_eq!(summary.state, LaneState::Working);
        assert_eq!(summary.done_count(), 1);
        assert_eq!(summary.step_count(), 3);
        assert_eq!(summary.now_step(), Some(1));
        assert_eq!(summary.now_text(), Some("run full tide-pool suite"));
        assert_eq!(
            wrapped_lane.marks,
            vec![
                LaneStepMark {
                    step: 1,
                    mark: LaneMark::Done,
                    note: Some("loaded four tables".to_owned()),
                },
                LaneStepMark {
                    step: 2,
                    mark: LaneMark::Working,
                    note: Some("editing src/buoy.rs".to_owned()),
                },
            ]
        );
    }
}

fn assert_no_lane_for_both_readers(rows: &[&str], label: &str) {
    for kind in READER_KINDS {
        let doc = build_turn_doc(kind, Some(120), "Fix tide table", rows);
        assert_eq!(last_agent_lane(&doc), None, "{kind:?} {label}");
        assert_eq!(derive_lane_summary(&doc), None, "{kind:?} {label} summary");
    }
}

fn assert_wrapped_matches_unwrapped_for_both_readers(rows: &[&str], label: &str) {
    let full = rows.join(" ");
    let expected = parse_lane_line(&full).unwrap_or_else(|| panic!("unwrapped line parses: {label}"));
    for kind in READER_KINDS {
        let unwrapped_doc = build_turn_doc(kind, None, "Fix tide table", &[full.as_str()]);
        let wrapped_doc = build_turn_doc(kind, Some(120), "Fix tide table", rows);
        let unwrapped_lane = last_agent_lane(&unwrapped_doc).unwrap_or_else(|| panic!("{kind:?} unwrapped {label}"));
        let wrapped_lane = last_agent_lane(&wrapped_doc).unwrap_or_else(|| panic!("{kind:?} wrapped {label}"));
        assert_eq!(unwrapped_lane, expected, "{kind:?} unwrapped matches parser: {label}");
        assert_eq!(
            wrapped_lane, unwrapped_lane,
            "{kind:?} wrapped matches unwrapped: {label}"
        );
        assert_eq!(
            derive_lane_summary(&wrapped_doc),
            derive_lane_summary(&unwrapped_doc),
            "{kind:?} wrapped summary matches unwrapped: {label}"
        );
    }
}

#[test]
fn wrapped_row_starting_with_pipe_two_rows() {
    let rows = [
        "[lane buoy-parser] needs_you | title: Update tide offset table for harbour (#123) | plan: read fixtures; update parser",
        "| next: check tide_table | waits: approve PR #123 | 1 done | 2 working: editing src/buoy.rs",
    ];
    assert_wrapped_matches_unwrapped_for_both_readers(&rows, "wrapped row starting with pipe two rows");
}

#[test]
fn wrapped_row_starting_with_single_pipe() {
    let rows = [
        "[lane buoy-parser] working | title: Update tide offset table | plan: read; write; test",
        "| 2 done",
    ];
    assert_wrapped_matches_unwrapped_for_both_readers(&rows, "wrapped row starting with single pipe");
}

#[test]
fn wrapped_middle_row_starting_with_pipe() {
    let rows = [
        "[lane buoy-parser] needs_you | title: Update tide_table (#123)",
        "| plan: read fixtures; update buoy_parser; add unit tests | next: run tests",
        "and check results | waits: approve PR #123 | 1 done | 2 working: src/buoy.rs",
    ];
    assert_wrapped_matches_unwrapped_for_both_readers(&rows, "wrapped middle row starting with pipe");
}

#[test]
fn wrapped_two_rows_starting_with_pipe() {
    let rows = [
        "[lane buoy-parser] working | title: Update tide offset table",
        "| plan: read fixtures; update parser | next: run tests",
        "| 1 done | 2 working: editing src/buoy.rs",
    ];
    assert_wrapped_matches_unwrapped_for_both_readers(&rows, "wrapped two rows starting with pipe");
}

#[test]
fn wrapped_row_starting_with_list_marker() {
    let rows = [
        "[lane buoy-parser] working | title: Handle flag",
        "- verbose mode | next: run tests",
    ];
    assert_wrapped_matches_unwrapped_for_both_readers(&rows, "wrapped row starting with list marker");
}

#[test]
fn reader_mid_sentence_mention_multiple_occurrences_and_split_prefix() {
    assert_no_lane_for_both_readers(
        &["Write [lane buoy-parser] working as the last line when reporting progress."],
        "mention",
    );
    let four_raw = "[lane buoy-parser] working | next: [lane b] bad | [lane c] bad | [lane d] bad";
    let expected_four = parse_lane_line(four_raw).expect("standalone four-mention lane parses");
    for kind in READER_KINDS {
        let doc = build_turn_doc(kind, Some(120), "Fix tide table", &[four_raw]);
        assert_eq!(last_agent_lane(&doc), Some(expected_four.clone()), "{kind:?} four");
    }
    assert_no_lane_for_both_readers(
        &["\x1b[1m[la\x1b[0mne buoy-parser] working | next: run tests"],
        "split prefix",
    );
}

fn assert_quoted_example_between_sentences_gives_no_strip_lane(kind: AgentKind) {
    let inline_space =
        "An example line looks like [lane buoy-parser] working | next: run checks and explains the format.";
    let doc_space = build_turn_doc(kind, Some(120), "Explain the lane format", &[inline_space]);
    assert_eq!(last_agent_lane(&doc_space), None, "{kind:?} space-separated quote");
    assert_eq!(
        derive_lane_summary(&doc_space),
        None,
        "{kind:?} space-separated summary"
    );

    let doc_newline = build_turn_doc(
        kind,
        Some(120),
        "Explain the lane format",
        &[
            "An example line looks like:",
            "[lane buoy-parser] working | next: run checks",
            "Place it on its own last paragraph when reporting real progress.",
        ],
    );
    assert_eq!(last_agent_lane(&doc_newline), None, "{kind:?} newline-separated quote");
    assert_eq!(
        derive_lane_summary(&doc_newline),
        None,
        "{kind:?} newline-separated summary"
    );
}

#[test]
fn claude_quoted_example_lane_line_between_sentences_gives_no_strip_lane() {
    assert_quoted_example_between_sentences_gives_no_strip_lane(AgentKind::Claude);
}

#[test]
fn codex_quoted_example_lane_line_between_sentences_gives_no_strip_lane() {
    assert_quoted_example_between_sentences_gives_no_strip_lane(AgentKind::Codex);
}

#[test]
fn codex_subsecond_worked_footer_keeps_lane_line_as_last_node() {
    for footer in [
        "\x1b[2m  Worked for <1s • 3:38 AM\x1b[0m",
        "\x1b[2m  Worked for <1s · 3:38 AM\x1b[0m",
        "\x1b[2m  Worked for <1s • 03:38\x1b[0m",
        "\x1b[2m  Worked for <1s\x1b[0m",
    ] {
        let lines = [
            "\x1b[1;2m› \x1b[0mEnd your reply with a lane line for demo-task with done and 3 done.",
            "",
            "\x1b[2m• \x1b[0m[lane demo-task] done | 3 done",
            "",
            footer,
        ];
        let input = TerminalLines::from_raw_lines_cols(0, 120, lines);
        let doc = build(AgentKind::Codex, &input, None);

        let lane =
            last_agent_lane(&doc).expect("lane_line_in_block must find the lane line after stripping <1s footer");
        assert_eq!(lane.slug, "demo-task");
        assert_eq!(lane.state, LaneState::Done);
        assert_eq!(
            lane.marks,
            vec![LaneStepMark {
                step: 3,
                mark: LaneMark::Done,
                note: None,
            }]
        );

        let summary = derive_lane_summary(&doc).expect("derive_lane_summary must produce summary");
        assert_eq!(summary.state, LaneState::Done);
        assert!(summary.fresh);
    }

    // Real recorded Codex `<1s` fixture must also strip the footer and surface the lane line.
    let raw_fixture = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/terminal/codex-subsecond-footer.txt"),
    )
    .expect("read codex-subsecond-footer.txt");
    let decoded = raw_fixture.replace("\\x1b", "\x1b");
    let input = TerminalLines::from_raw_lines_cols(0, 120, decoded.lines());
    let doc = build(AgentKind::Codex, &input, None);
    let lane = last_agent_lane(&doc).expect("real <1s fixture must expose trailing lane line");
    assert_eq!(lane.slug, "demo-task");
    assert_eq!(lane.state, LaneState::Done);
    assert_eq!(
        lane.marks,
        vec![LaneStepMark {
            step: 3,
            mark: LaneMark::Done,
            note: None,
        }]
    );
}
