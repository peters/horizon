//! Regression tests for CONV-91: every line between an opening and a closing
//! fence, and every syntax-highlighted code block starting on an agent answer
//! line, stays inside that one code block regardless of its first-line text.

use horizon_conversation::document::{IncrementalDocumentBuilder, build, build_paged_document};
use horizon_conversation::model::{AgentKind, BlockBody, Node};
use horizon_conversation::reader::TerminalLines;

fn agent_nodes(doc: &horizon_conversation::model::ConversationDocument) -> Vec<&[Node]> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes.as_slice()),
            _ => None,
        })
        .collect()
}

struct FenceShapeCase<'a> {
    name: &'a str,
    lang: &'a str,
    code_lines: &'a [&'a str],
    tail_prose: &'a str,
}

fn assert_fenced_shape_case(kind: AgentKind, case: &FenceShapeCase<'_>) {
    let (person_prefix, agent_prefix) = match kind {
        AgentKind::Claude => ("❯ ", "● "),
        _ => ("› ", "• "),
    };
    let mut raw_lines = vec![
        format!("{person_prefix}Show {}.", case.name),
        String::new(),
        format!("{agent_prefix}```{}", case.lang),
    ];
    for line in case.code_lines {
        if line.is_empty() {
            raw_lines.push(String::new());
        } else {
            raw_lines.push(format!("  {line}"));
        }
    }
    raw_lines.push("  ```".to_owned());
    raw_lines.push(String::new());
    raw_lines.push(format!("  {}", case.tail_prose));

    let input = TerminalLines::from_raw_lines(1, &raw_lines);
    let doc = build(kind, &input, None);
    assert!(doc.has_conversation_form, "{kind:?} {}", case.name);

    let turns = agent_nodes(&doc);
    assert_eq!(turns.len(), 1, "{kind:?} {}: expected 1 agent turn", case.name);
    let nodes = turns[0];
    assert_eq!(
        nodes.len(),
        2,
        "{kind:?} {}: expected [Code, Paragraph], got {nodes:?}",
        case.name
    );

    let expected_code = case.code_lines.join("\n");
    match &nodes[0] {
        Node::Code { language, text, .. } => {
            assert_eq!(language.as_deref(), Some(case.lang), "{kind:?} {}", case.name);
            assert_eq!(text, &expected_code, "{kind:?} {}", case.name);
        }
        other => panic!("{kind:?} {}: expected Code node first, got {other:?}", case.name),
    }
    match &nodes[1] {
        Node::Paragraph(inlines) => {
            let prose: String = inlines.iter().map(|i| i.text.as_str()).collect();
            assert_eq!(prose, case.tail_prose, "{kind:?} {}", case.name);
        }
        other => panic!("{kind:?} {}: expected tail Paragraph, got {other:?}", case.name),
    }

    let paged = build_paged_document(kind, &input, 4);
    assert_eq!(
        paged.to_document().blocks,
        doc.blocks,
        "{kind:?} {} paged parity",
        case.name
    );
}

#[test]
fn code_fence_first_line_stays_inside_code_block_across_shapes() {
    let cases = [
        FenceShapeCase {
            name: "rust_doc_comment",
            lang: "rust",
            code_lines: &[
                "/// Hashes a station name to a stable 64-bit value using FNV-1a.",
                "pub fn tide_hash(station_name: &str) -> u64 {",
                "    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;",
                "    FNV_OFFSET ^ station_name.len() as u64",
                "}",
            ],
            tail_prose: "This uses FNV-1a for deterministic station bucketing.",
        },
        FenceShapeCase {
            name: "rust_line_comment",
            lang: "rust",
            code_lines: &[
                "// Returns the smaller of two i32 values.",
                "pub fn tide_min(a: i32, b: i32) -> i32 {",
                "    if a <= b { a } else { b }",
                "}",
            ],
            tail_prose: "This compares the two inputs and returns the lower one.",
        },
        FenceShapeCase {
            name: "python_hash_comment",
            lang: "python",
            code_lines: &[
                "# Returns the arithmetic mean of a list of numbers.",
                "def tide_mean(values):",
                "    return sum(values) / len(values)",
            ],
            tail_prose: "This divides the sum of the values by their count.",
        },
        FenceShapeCase {
            name: "rust_blank_first_line",
            lang: "rust",
            code_lines: &["", "pub fn tide_zero() -> i32 { 0 }"],
            tail_prose: "This function always returns zero.",
        },
    ];

    for kind in [AgentKind::Claude, AgentKind::Codex] {
        for case in &cases {
            assert_fenced_shape_case(kind, case);
        }
    }
}

#[test]
fn code_fence_streaming_unclosed_and_tight_after_prose_stay_inside_code_block() {
    // 1. Streaming partial states: opening fence only, then first line, then second line, all unclosed.
    let stream_steps: &[(&[&str], &str)] = &[
        (&["❯ Show tide_hash.", "", "● ```rust"], ""),
        (
            &["❯ Show tide_hash.", "", "● ```rust", "  /// Hashes a station name."],
            "/// Hashes a station name.",
        ),
        (
            &[
                "❯ Show tide_hash.",
                "",
                "● ```rust",
                "  /// Hashes a station name.",
                "  pub fn tide_hash(s: &str) -> u64 {",
            ],
            "/// Hashes a station name.\npub fn tide_hash(s: &str) -> u64 {",
        ),
        (
            &["❯ Show tide_mean.", "", "● ```python", "  # Mean of values."],
            "# Mean of values.",
        ),
        (
            &[
                "❯ Show tide_zero.",
                "",
                "● ```rust",
                "",
                "  pub fn tide_zero() -> i32 { 0 }",
            ],
            "\npub fn tide_zero() -> i32 { 0 }",
        ),
    ];

    let mut inc = IncrementalDocumentBuilder::new(AgentKind::Claude);
    for (raw_lines, expected_body) in stream_steps {
        let input = TerminalLines::from_raw_lines(1, *raw_lines);
        let doc = build(AgentKind::Claude, &input, None);
        let inc_doc = inc.build(&input);
        assert_eq!(inc_doc.blocks, doc.blocks);

        let turns = agent_nodes(&doc);
        assert_eq!(turns.len(), 1, "raw={raw_lines:?}");
        assert_eq!(
            turns[0].len(),
            1,
            "streaming unclosed fence must produce exactly one Code node: {:?}",
            turns[0]
        );
        match &turns[0][0] {
            Node::Code { text, .. } => assert_eq!(text, expected_body, "raw={raw_lines:?}"),
            other => panic!("expected Code node during streaming, got {other:?}"),
        }
    }

    // 2. Fence directly after a prose line with no blank line between.
    let tight_lines = [
        "❯ Write tide_hash.",
        "",
        "● Here is the function:",
        "  ```rust",
        "  /// Hashes a station name.",
        "  pub fn tide_hash(s: &str) -> u64 { s.len() as u64 }",
        "  ```",
        "  It is deterministic.",
    ];
    let input = TerminalLines::from_raw_lines(1, tight_lines);
    let doc = build(AgentKind::Claude, &input, None);
    let turns = agent_nodes(&doc);
    assert_eq!(turns.len(), 1);
    let nodes = turns[0];
    assert_eq!(
        nodes.len(),
        3,
        "tight fence after prose must yield [Paragraph, Code, Paragraph], got {nodes:?}"
    );
    match &nodes[0] {
        Node::Paragraph(inlines) => {
            let text: String = inlines.iter().map(|i| i.text.as_str()).collect();
            assert_eq!(text, "Here is the function:");
        }
        other => panic!("expected leading Paragraph, got {other:?}"),
    }
    match &nodes[1] {
        Node::Code { language, text, .. } => {
            assert_eq!(language.as_deref(), Some("rust"));
            assert_eq!(
                text,
                "/// Hashes a station name.\npub fn tide_hash(s: &str) -> u64 { s.len() as u64 }"
            );
        }
        other => panic!("expected Code node, got {other:?}"),
    }
    match &nodes[2] {
        Node::Paragraph(inlines) => {
            let text: String = inlines.iter().map(|i| i.text.as_str()).collect();
            assert_eq!(text, "It is deterministic.");
        }
        other => panic!("expected trailing Paragraph, got {other:?}"),
    }
}

fn claude_highlighted_fixture_lines() -> [&'static str; 51] {
    [
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mWrite tide_hash.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;38;5;2m/// Hashes a station name into a stable 64-bit value (FNV-1a).\x1b[0m",
        "  \x1b[0;38;5;12mpub\x1b[0m \x1b[0;38;5;12mfn\x1b[0m \x1b[0;38;5;3mtide_hash\x1b[0m(station_name: &\x1b[0;2;38;5;6mstr\x1b[0m) -> \x1b[0;2;38;5;6mu64\x1b[0m {",
        "      \x1b[0;38;5;12mconst\x1b[0m FNV_OFFSET: \x1b[0;2;38;5;6mu64\x1b[0m = \x1b[0;38;5;2m0xcbf2_9ce4_8422_2325\x1b[0m;",
        "",
        "  This uses FNV-1a for station bucketing.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mBaked for 2s · done 12:56 PM\x1b[0m",
        "",
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mWrite tide_min.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;38;5;2m// Returns the smaller of two i32 values.\x1b[0m",
        "  \x1b[0;38;5;12mpub\x1b[0m \x1b[0;38;5;12mfn\x1b[0m \x1b[0;38;5;3mtide_min\x1b[0m(a: \x1b[0;2;38;5;6mi32\x1b[0m, b: \x1b[0;2;38;5;6mi32\x1b[0m) -> \x1b[0;2;38;5;6mi32\x1b[0m {",
        "      \x1b[0;38;5;12mif\x1b[0m a <= b { a } \x1b[0;38;5;12melse\x1b[0m { b }",
        "",
        "  This returns the smaller input.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mBrewed for 1s · done 12:57 PM\x1b[0m",
        "",
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mWrite tide_mean.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;38;5;2m# Returns the arithmetic mean of a list of numbers.\x1b[0m",
        "  \x1b[0;38;5;12mdef\x1b[0m \x1b[0;38;5;3mtide_mean\x1b[0m(values):",
        "      \x1b[0;38;5;12mreturn\x1b[0m \x1b[0;38;5;6msum\x1b[0m(values) / \x1b[0;38;5;6mlen\x1b[0m(values)",
        "",
        "  This divides the sum by the count.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mCrunched for 1s · done 12:57 PM\x1b[0m",
        "",
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mWrite tide_zero.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;38;5;12mpub\x1b[0m \x1b[0;38;5;12mfn\x1b[0m \x1b[0;38;5;3mtide_zero\x1b[0m() -> \x1b[0;2;38;5;6mi32\x1b[0m { \x1b[0;38;5;2m0\x1b[0m }",
        "",
        "  This function always returns zero.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mChurned for 1s · done 12:57 PM\x1b[0m",
        "",
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mWrite tide_max with intro.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m Here is the code:",
        "",
        "  \x1b[0;38;5;2m# Returns the largest of a list of numbers.\x1b[0m",
        "  \x1b[0;38;5;12mdef\x1b[0m \x1b[0;38;5;3mtide_max\x1b[0m(values):",
        "      \x1b[0;38;5;12mreturn\x1b[0m \x1b[0;38;5;6mmax\x1b[0m(values)",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mCogitated for 1s · done 12:59 PM\x1b[0m",
        "",
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mExplain tide_hash.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m Use \x1b[0;38;5;153mtide_hash\x1b[0m to bucket station names across runs.",
    ]
}

#[test]
fn claude_highlighted_code_block_first_line_stays_inside_code_card_across_shapes() {
    let input = TerminalLines::from_raw_lines(1, claude_highlighted_fixture_lines());
    let doc = build(AgentKind::Claude, &input, None);
    let turns = agent_nodes(&doc);
    assert_eq!(turns.len(), 6, "expected 6 agent turns, got {}", turns.len());

    // Turn 0: /// doc comment is first line of Node::Code.
    match &turns[0][0] {
        Node::Code { text, .. } => {
            assert!(
                text.starts_with("/// Hashes a station name into a stable 64-bit value (FNV-1a).\npub fn tide_hash"),
                "expected /// line inside Code node, got {text:?}"
            );
        }
        other => panic!("turn 0: expected Code node first, got {other:?}"),
    }

    // Turn 1: // comment is first line of Node::Code.
    match &turns[1][0] {
        Node::Code { text, .. } => {
            assert!(
                text.starts_with("// Returns the smaller of two i32 values.\npub fn tide_min"),
                "expected // line inside Code node, got {text:?}"
            );
        }
        other => panic!("turn 1: expected Code node first, got {other:?}"),
    }

    // Turn 2: # comment is first line of Node::Code.
    match &turns[2][0] {
        Node::Code { text, .. } => {
            assert!(
                text.starts_with("# Returns the arithmetic mean of a list of numbers.\ndef tide_mean"),
                "expected # line inside Code node, got {text:?}"
            );
        }
        other => panic!("turn 2: expected Code node first, got {other:?}"),
    }

    // Turn 3: one-line highlighted function on ● line is Node::Code.
    match &turns[3][0] {
        Node::Code { text, .. } => {
            assert_eq!(text, "pub fn tide_zero() -> i32 { 0 }");
        }
        other => panic!("turn 3: expected Code node first, got {other:?}"),
    }

    // Turn 4: prose intro followed by # comment code block keeps # inside Code.
    assert_eq!(
        turns[4].len(),
        2,
        "turn 4: expected [Paragraph, Code], got {:?}",
        turns[4]
    );
    match &turns[4][1] {
        Node::Code { text, .. } => {
            assert!(
                text.starts_with("# Returns the largest of a list of numbers.\ndef tide_max"),
                "turn 4: expected # line inside Code node, got {text:?}"
            );
        }
        other => panic!("turn 4: expected Code node second, got {other:?}"),
    }

    // Turn 5: normal prose with inline code on ● line must stay Paragraph, never Code.
    assert_eq!(turns[5].len(), 1);
    assert!(
        matches!(turns[5][0], Node::Paragraph(_)),
        "turn 5: prose with inline code must stay Paragraph, got {:?}",
        turns[5][0]
    );
}

fn claude_closing_and_blank_fixture_lines() -> Vec<&'static str> {
    vec![
        // Turn 0: Rust function with /// doc, blank lines inside, uncolored interior `}`,
        // uncolored `hash` after blank line, uncolored closing `}`, then blank line + prose with inline code.
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mWrite tide_hash with blank lines.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;32m/// Computes a djb2-style hash over the given bytes.\x1b[0m",
        "  \x1b[0;94mfn\x1b[0m \x1b[0;33mtide_hash\x1b[0m(data: &[\x1b[0;2;36mu8\x1b[0m]) -> \x1b[0;2;36mu64\x1b[0m {",
        "      \x1b[0;94mlet\x1b[0m \x1b[0;94mmut \x1b[0mhash: \x1b[0;2;36mu64\x1b[0m = \x1b[0;32m5381\x1b[0m;",
        "",
        "      \x1b[0;94mfor\x1b[0m &byte \x1b[0;94min\x1b[0m data {",
        "          hash = hash.\x1b[0;33mwrapping_mul\x1b[0m(\x1b[0;32m33\x1b[0m) ^ \x1b[0;2;36mu64\x1b[0m::\x1b[0;33mfrom\x1b[0m(byte);",
        "      }",
        "",
        "      hash",
        "  }",
        "",
        "  This variant uses \x1b[0;36mtide_hash\x1b[0m and wrapping multiplication so long inputs never panic.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mWorked for 2s · done 2:27 PM\x1b[0m",
        "",
        // Turn 1: Multi-line Python call ending with uncolored lone `)` before prose.
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow a multi-line Python call.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m result = \x1b[0;33mcompute_total\x1b[0m(",
        "      \x1b[0;31m\"harbor\"\x1b[0m,",
        "      first_value,",
        "  )",
        "",
        "  The call closes with a lone parenthesis on its own line.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mBaked for 1s · done 2:27 PM\x1b[0m",
        "",
        // Turn 2: Lua function ending with uncolored `end` on its own line before prose.
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow a Lua greet function.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;94mlocal\x1b[0m \x1b[0;94mfunction\x1b[0m greet(name)",
        "      \x1b[0;94mreturn\x1b[0m \x1b[0;31m\"Hello, \"\x1b[0m .. name",
        "  end",
        "",
        "  This function returns a greeting string.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mBaked for 1s · done 2:28 PM\x1b[0m",
        "",
        // Turn 3: SGR-tinted plain-text block with a blank line inside before prose.
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow a plain-text station list.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;38;5;153mHarbor Point\x1b[0m",
        "",
        "  \x1b[0;38;5;153mGlass Pier\x1b[0m",
        "",
        "  This block lists two stations with a blank line between them.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mCrunched for 1s · done 2:28 PM\x1b[0m",
        "",
        // Turn 4: Explicit-fence plain-text block with no language tag and a blank line inside.
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow a fenced plain block.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m ```",
        "  Harbor Point",
        "",
        "  Glass Pier",
        "  ```",
        "",
        "  Explicit fences keep uncolored plain text inside one code card.",
    ]
}

#[test]
fn claude_highlighted_code_block_keeps_uncolored_closing_lines_and_interior_blanks() {
    let input = TerminalLines::from_raw_lines(1, claude_closing_and_blank_fixture_lines());
    let doc = build(AgentKind::Claude, &input, None);
    let turns = agent_nodes(&doc);
    assert_eq!(turns.len(), 5, "expected 5 agent turns, got {}", turns.len());

    // Turn 0: entire Rust function including interior blanks, `}`, `hash`, and closing `}` in one Code card,
    // followed by the prose paragraph.
    assert_eq!(
        turns[0].len(),
        2,
        "turn 0: expected [Code, Paragraph], got {:?}",
        turns[0]
    );
    let expected_rust = concat!(
        "/// Computes a djb2-style hash over the given bytes.\n",
        "fn tide_hash(data: &[u8]) -> u64 {\n",
        "    let mut hash: u64 = 5381;\n",
        "\n",
        "    for &byte in data {\n",
        "        hash = hash.wrapping_mul(33) ^ u64::from(byte);\n",
        "    }\n",
        "\n",
        "    hash\n",
        "}"
    );
    match &turns[0][0] {
        Node::Code { text, .. } => assert_eq!(text, expected_rust),
        other => panic!("turn 0: expected Code node first, got {other:?}"),
    }
    assert!(
        matches!(turns[0][1], Node::Paragraph(_)),
        "turn 0: expected Paragraph after Code, got {:?}",
        turns[0][1]
    );

    // Turn 1: Python call with uncolored lone `)` stays inside one Code card.
    assert_eq!(
        turns[1].len(),
        2,
        "turn 1: expected [Code, Paragraph], got {:?}",
        turns[1]
    );
    let expected_py = "result = compute_total(\n    \"harbor\",\n    first_value,\n)";
    match &turns[1][0] {
        Node::Code { text, .. } => assert_eq!(text, expected_py),
        other => panic!("turn 1: expected Code node first, got {other:?}"),
    }
    assert!(matches!(turns[1][1], Node::Paragraph(_)));

    // Turn 2: Lua function with uncolored `end` stays inside one Code card.
    assert_eq!(
        turns[2].len(),
        2,
        "turn 2: expected [Code, Paragraph], got {:?}",
        turns[2]
    );
    let expected_lua = "local function greet(name)\n    return \"Hello, \" .. name\nend";
    match &turns[2][0] {
        Node::Code { text, .. } => assert_eq!(text, expected_lua),
        other => panic!("turn 2: expected Code node first, got {other:?}"),
    }
    assert!(matches!(turns[2][1], Node::Paragraph(_)));

    // Turn 3: SGR-tinted plain-text block bridges interior blank line into one Code card.
    assert_eq!(
        turns[3].len(),
        2,
        "turn 3: expected [Code, Paragraph], got {:?}",
        turns[3]
    );
    match &turns[3][0] {
        Node::Code { text, .. } => assert_eq!(text, "Harbor Point\n\nGlass Pier"),
        other => panic!("turn 3: expected Code node first, got {other:?}"),
    }
    assert!(matches!(turns[3][1], Node::Paragraph(_)));

    // Turn 4: Explicit-fence plain-text block keeps blank line inside one Code card.
    assert_eq!(
        turns[4].len(),
        2,
        "turn 4: expected [Code, Paragraph], got {:?}",
        turns[4]
    );
    match &turns[4][0] {
        Node::Code { text, language, .. } => {
            assert_eq!(language.as_deref(), None);
            assert_eq!(text, "Harbor Point\n\nGlass Pier");
        }
        other => panic!("turn 4: expected Code node first, got {other:?}"),
    }
    assert!(matches!(turns[4][1], Node::Paragraph(_)));
}

#[test]
fn code_run_ends_at_a_sentence_and_uncolored_plain_text_stays_prose() {
    let raw_lines: Vec<&str> = vec![
        // A plain sentence directly after a syntax-colored code block is text (CONV-151).
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow code with tight uncolored line.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;94mfn\x1b[0m \x1b[0;33mnoop\x1b[0m() {",
        "  }",
        "  This uncolored line has no blank line before it.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mWorked for 1s · done 2:29 PM\x1b[0m",
        "",
        // A plain block with a deeper row is code. Without a deeper row it has the
        // same structure as indented prose and stays text, limit (3).
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow unhighlighted plain lines.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m The following call has no keywords:",
        "",
        "  result = compute_total(",
        "      first_value,",
        "  )",
        "",
        "  This row is text again:",
        "",
        "  result = compute_total(first_value)",
    ];

    let input = TerminalLines::from_raw_lines(1, raw_lines);
    let doc = build(AgentKind::Claude, &input, None);
    let turns = agent_nodes(&doc);
    assert_eq!(turns.len(), 2, "expected 2 agent turns, got {}", turns.len());

    let [Node::Code { text, .. }, Node::Paragraph(prose)] = turns[0] else {
        panic!("turn 0: expected code and text, got {:?}", turns[0]);
    };
    assert_eq!(text, "fn noop() {\n}");
    assert_eq!(prose[0].text, "This uncolored line has no blank line before it.");

    let [
        Node::Paragraph(_),
        Node::Code { text, .. },
        Node::Paragraph(_),
        Node::Paragraph(prose),
    ] = turns[1]
    else {
        panic!("turn 1: expected one code block between text, got {:?}", turns[1]);
    };
    assert_eq!(text, "result = compute_total(\n    first_value,\n)");
    assert_eq!(prose[0].text, "result = compute_total(first_value)");
}

#[test]
fn removing_hash_from_not_code_head_keeps_headings_and_lists_out_of_code() {
    let raw_lines: Vec<&str> = vec![
        // Turn 0: Claude-styled heading (bold+italic+underline, default fg) + numbered + bulleted lists.
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow heading and lists.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;1;3;4mTide Summary\x1b[0m",
        "",
        "  1. High tide arrives at 06:42.",
        "  2. Low tide follows at 12:58.",
        "",
        "  - Water levels peak near the harbor wall.",
        "  - Currents strengthen around the glass pier.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mWorked for 1s · done 2:28 PM\x1b[0m",
        "",
        // Turn 1: `# Title` heading line at column 0 after the marker with bold single-color heading styling,
        // even when followed immediately by indented prose with no blank line.
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow colored # Title heading.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m \x1b[0;1;34m# Tide Summary\x1b[0m",
        "  Harbor water rises over the next six hours.",
        "",
        "\x1b[0;38;5;246m✻\x1b[0m \x1b[0;38;5;246mWorked for 1s · done 2:28 PM\x1b[0m",
        "",
        // Turn 2: `# comment`-looking uncolored prose line after the marker + colored lists.
        "\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237mShow uncolored # line and colored lists.\x1b[0m",
        "",
        "\x1b[0;38;5;231m●\x1b[0m # Harbor Note",
        "",
        "  \x1b[0;36m1.\x1b[0m First reading at glass pier.",
        "  \x1b[0;36m2.\x1b[0m Second reading at south buoy.",
        "",
        "  \x1b[0;36m-\x1b[0m North swell calm.",
        "  \x1b[0;36m*\x1b[0m South wind light.",
    ];

    let input = TerminalLines::from_raw_lines(1, raw_lines);
    let doc = build(AgentKind::Claude, &input, None);
    let turns = agent_nodes(&doc);
    assert_eq!(turns.len(), 3, "expected 3 agent turns, got {}", turns.len());

    for (idx, nodes) in turns.iter().enumerate() {
        assert!(
            nodes.iter().all(|node| !matches!(node, Node::Code { .. })),
            "turn {idx}: headings and lists must never become Node::Code, got {nodes:?}"
        );
    }

    // Turn 0 has a numbered list and a bulleted list.
    assert!(
        turns[0]
            .iter()
            .any(|node| matches!(node, Node::List { ordered: true, .. })),
        "turn 0: expected ordered list, got {:?}",
        turns[0]
    );
    assert!(
        turns[0]
            .iter()
            .any(|node| matches!(node, Node::List { ordered: false, .. })),
        "turn 0: expected bulleted list, got {:?}",
        turns[0]
    );

    // Turn 1 keeps `# Tide Summary` out of Code (bold heading paragraph, never Node::Code).
    assert!(
        turns[1]
            .iter()
            .any(|node| matches!(node, Node::Paragraph(_) | Node::Heading { .. })),
        "turn 1: expected Paragraph or Heading for `# Tide Summary`, got {:?}",
        turns[1]
    );

    // Turn 2 keeps `# Harbor Note` as prose/heading (never Code) and both lists as Node::List.
    assert!(
        turns[2]
            .iter()
            .any(|node| matches!(node, Node::Paragraph(_) | Node::Heading { .. })),
        "turn 2: expected Paragraph or Heading for `# Harbor Note`, got {:?}",
        turns[2]
    );
    assert!(
        turns[2]
            .iter()
            .any(|node| matches!(node, Node::List { ordered: true, .. })),
        "turn 2: expected ordered list, got {:?}",
        turns[2]
    );
    assert!(
        turns[2]
            .iter()
            .any(|node| matches!(node, Node::List { ordered: false, .. })),
        "turn 2: expected bulleted list, got {:?}",
        turns[2]
    );
}

fn person_nodes(doc: &horizon_conversation::model::ConversationDocument) -> Vec<&[Node]> {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Person(nodes) => Some(nodes.as_slice()),
            _ => None,
        })
        .collect()
}

fn paragraph_text(node: &Node) -> String {
    match node {
        Node::Paragraph(inlines) => inlines.iter().map(|i| i.text.as_str()).collect(),
        other => panic!("expected Paragraph, got {other:?}"),
    }
}

#[test]
fn person_block_fenced_code_preserves_line_breaks_in_both_readers() {
    for (kind, person_prefix, agent_prefix) in [(AgentKind::Claude, "❯ ", "● "), (AgentKind::Codex, "› ", "• ")]
    {
        let raw_lines = vec![
            format!("{person_prefix}fix this:"),
            "  ```".to_owned(),
            "  let x = 1;".to_owned(),
            "  let y = 2;".to_owned(),
            "  let z = 3;".to_owned(),
            "  ```".to_owned(),
            String::new(),
            format!("{agent_prefix}Done."),
        ];
        let input = TerminalLines::from_raw_lines(1, &raw_lines);
        let doc = build(kind, &input, None);
        let person = person_nodes(&doc);
        assert_eq!(person.len(), 1, "{kind:?}: expected 1 person block");
        assert_eq!(person[0].len(), 1, "{kind:?}: expected 1 paragraph in person block");
        assert_eq!(
            paragraph_text(&person[0][0]),
            "fix this:\n```\nlet x = 1;\nlet y = 2;\nlet z = 3;\n```",
            "{kind:?}: person fenced lines must keep line breaks"
        );
        let paged = build_paged_document(kind, &input, 4);
        assert_eq!(paged.to_document().blocks, doc.blocks, "{kind:?}: paged parity");

        // Fence starting directly on the person prompt marker line.
        let start_fence_lines = vec![
            format!("{person_prefix}```"),
            "  let x = 1;".to_owned(),
            "  let y = 2;".to_owned(),
            "  let z = 3;".to_owned(),
            "  ```".to_owned(),
            String::new(),
            format!("{agent_prefix}Done."),
        ];
        let start_input = TerminalLines::from_raw_lines(1, &start_fence_lines);
        let start_doc = build(kind, &start_input, None);
        let start_person = person_nodes(&start_doc);
        assert_eq!(start_person.len(), 1, "{kind:?} start-fence: expected 1 person block");
        assert_eq!(
            paragraph_text(&start_person[0][0]),
            "```\nlet x = 1;\nlet y = 2;\nlet z = 3;\n```",
            "{kind:?} start-fence: person fenced lines must keep line breaks"
        );
    }
}

#[test]
fn person_block_with_unclosed_fence_preserves_line_breaks() {
    for (kind, person_prefix, agent_prefix) in [(AgentKind::Claude, "❯ ", "● "), (AgentKind::Codex, "› ", "• ")]
    {
        let raw_lines = vec![
            format!("{person_prefix}check this snippet:"),
            "  ```rust".to_owned(),
            "  let x = 1;".to_owned(),
            "  let y = 2;".to_owned(),
            "  let z = 3;".to_owned(),
            String::new(),
            format!("{agent_prefix}Looks good."),
        ];
        let input = TerminalLines::from_raw_lines(1, &raw_lines);
        let doc = build(kind, &input, None);
        let person = person_nodes(&doc);
        assert_eq!(person.len(), 1, "{kind:?}: expected 1 person block");
        assert_eq!(
            paragraph_text(&person[0][0]),
            "check this snippet:\n```rust\nlet x = 1;\nlet y = 2;\nlet z = 3;",
            "{kind:?}: unclosed fence in person block must preserve line breaks"
        );
    }
}

#[test]
fn person_block_with_fence_followed_by_agent_code_block() {
    for (kind, person_prefix, agent_prefix) in [(AgentKind::Claude, "❯ ", "● "), (AgentKind::Codex, "› ", "• ")]
    {
        let raw_lines = vec![
            format!("{person_prefix}rewrite this:"),
            "  ```".to_owned(),
            "  let x = 1;".to_owned(),
            "  let y = 2;".to_owned(),
            "  let z = 3;".to_owned(),
            "  ```".to_owned(),
            String::new(),
            format!("{agent_prefix}```rust"),
            "  /// Adds three bindings.".to_owned(),
            "  let sum = x + y + z;".to_owned(),
            "  ```".to_owned(),
            String::new(),
            "  Summed all three values.".to_owned(),
        ];
        let input = TerminalLines::from_raw_lines(1, &raw_lines);
        let doc = build(kind, &input, None);

        let person = person_nodes(&doc);
        assert_eq!(person.len(), 1, "{kind:?}: expected 1 person block");
        assert_eq!(
            paragraph_text(&person[0][0]),
            "rewrite this:\n```\nlet x = 1;\nlet y = 2;\nlet z = 3;\n```",
            "{kind:?}: person block keeps fenced lines verbatim"
        );

        let turns = agent_nodes(&doc);
        assert_eq!(turns.len(), 1, "{kind:?}: expected 1 agent turn");
        assert_eq!(
            turns[0].len(),
            2,
            "{kind:?}: expected [Code, Paragraph], got {:?}",
            turns[0]
        );
        match &turns[0][0] {
            Node::Code { language, text, .. } => {
                assert_eq!(language.as_deref(), Some("rust"), "{kind:?}: agent code language");
                assert_eq!(
                    text, "/// Adds three bindings.\nlet sum = x + y + z;",
                    "{kind:?}: agent code first line stays inside code block"
                );
            }
            other => panic!("{kind:?}: expected Node::Code for agent block, got {other:?}"),
        }
        assert_eq!(paragraph_text(&turns[0][1]), "Summed all three values.");
    }
}

fn styled_person_line(kind: AgentKind, text: &str) -> String {
    match kind {
        AgentKind::Claude => format!("\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237m{text}\x1b[0m"),
        _ => format!("\x1b[1;2m› \x1b[0m{text}"),
    }
}

#[test]
fn marker_prose_with_inline_code_span_stays_paragraph_in_both_readers() {
    for (kind, marker) in [(AgentKind::Claude, "●"), (AgentKind::Codex, "•")] {
        let raw_lines = vec![
            styled_person_line(kind, "Update config."),
            String::new(),
            format!("\x1b[0;38;5;231m{marker}\x1b[0m Updated \x1b[0;38;5;153mconfig.rs\x1b[0m:"),
            "  \x1b[0;38;5;153mmax_retries\x1b[0m now defaults to 5.".to_owned(),
            "  The old value caused early timeouts.".to_owned(),
        ];
        let input = TerminalLines::from_raw_lines(1, &raw_lines);
        let doc = build(kind, &input, None);
        let turns = agent_nodes(&doc);
        assert_eq!(turns.len(), 1, "{kind:?}: expected 1 agent turn");
        assert!(
            turns[0].iter().all(|node| !matches!(node, Node::Code { .. })),
            "{kind:?}: prose with inline code span must stay Paragraph, got {:?}",
            turns[0]
        );
        let paged = build_paged_document(kind, &input, 4);
        assert_eq!(paged.to_document().blocks, doc.blocks, "{kind:?}: paged parity");

        // Marker sentence with one inline code span and no trailing punctuation.
        let no_punct_lines = vec![
            styled_person_line(kind, "Check config."),
            String::new(),
            format!("\x1b[0;38;5;231m{marker}\x1b[0m Check \x1b[0;38;5;153mconfig.rs\x1b[0m next"),
            "  \x1b[0;38;5;153mmax_retries\x1b[0m now defaults to 5.".to_owned(),
            "  The old value caused early timeouts.".to_owned(),
        ];
        let no_punct_doc = build(kind, &TerminalLines::from_raw_lines(1, &no_punct_lines), None);
        let no_punct_turns = agent_nodes(&no_punct_doc);
        assert_eq!(no_punct_turns.len(), 1, "{kind:?} no-punct: expected 1 agent turn");
        assert!(
            no_punct_turns[0].iter().all(|node| !matches!(node, Node::Code { .. })),
            "{kind:?} no-punct: prose with inline span must stay Paragraph, got {:?}",
            no_punct_turns[0]
        );
    }
}

#[test]
fn marker_prose_with_multiple_inline_spans_and_solo_span_stay_paragraph() {
    for (kind, marker) in [(AgentKind::Claude, "●"), (AgentKind::Codex, "•")] {
        let cases: &[(&str, Vec<String>)] = &[
            (
                "two_same_color_spans",
                vec![
                    styled_person_line(kind, "Compare keys."),
                    String::new(),
                    format!(
                        "\x1b[0;38;5;231m{marker}\x1b[0m Changed \x1b[0;38;5;153mfoo\x1b[0m to \x1b[0;38;5;153mbar\x1b[0m."
                    ),
                    "  \x1b[0;38;5;153mbar\x1b[0m is used by all callers.".to_owned(),
                    "  No migration step is required.".to_owned(),
                ],
            ),
            (
                "two_distinct_color_spans_sentence",
                vec![
                    styled_person_line(kind, "Compare keys."),
                    String::new(),
                    format!("\x1b[0;38;5;231m{marker}\x1b[0m Replaced \x1b[0;36mfoo\x1b[0m with \x1b[0;33mbar\x1b[0m."),
                    "  All existing callers still work.".to_owned(),
                ],
            ),
            (
                "solo_inline_span_alone",
                vec![
                    styled_person_line(kind, "Which command?"),
                    String::new(),
                    format!("\x1b[0;38;5;231m{marker}\x1b[0m \x1b[0;38;5;153mcargo test\x1b[0m"),
                ],
            ),
            (
                "solo_inline_span_with_uncolored_prose",
                vec![
                    styled_person_line(kind, "Which command?"),
                    String::new(),
                    format!("\x1b[0;38;5;231m{marker}\x1b[0m \x1b[0;38;5;153mcargo test\x1b[0m"),
                    "  This runs the full test suite.".to_owned(),
                ],
            ),
            (
                "solo_inline_span_with_inline_prose",
                vec![
                    styled_person_line(kind, "Which command?"),
                    String::new(),
                    format!("\x1b[0;38;5;231m{marker}\x1b[0m \x1b[0;38;5;153mcargo test\x1b[0m"),
                    "  \x1b[0;38;5;153mmax_retries\x1b[0m now defaults to 5.".to_owned(),
                    "  The old value caused early timeouts.".to_owned(),
                ],
            ),
        ];

        for (label, raw_lines) in cases {
            let doc = build(kind, &TerminalLines::from_raw_lines(1, raw_lines), None);
            let turns = agent_nodes(&doc);
            assert_eq!(turns.len(), 1, "{kind:?} {label}: expected 1 agent turn");
            assert!(
                turns[0].iter().all(|node| !matches!(node, Node::Code { .. })),
                "{kind:?} {label}: must stay Paragraph, got {:?}",
                turns[0]
            );
        }
    }
}

#[test]
fn marker_sentence_ending_in_colon_followed_by_code_block_splits_cleanly() {
    for (kind, marker) in [(AgentKind::Claude, "●"), (AgentKind::Codex, "•")] {
        for with_blank in [false, true] {
            let mut raw_lines = vec![
                styled_person_line(kind, "Show the update."),
                String::new(),
                format!("\x1b[0;38;5;231m{marker}\x1b[0m Updated \x1b[0;38;5;153mconfig.rs\x1b[0m:"),
            ];
            if with_blank {
                raw_lines.push(String::new());
            }
            raw_lines.extend([
                "  \x1b[0;38;5;12mpub\x1b[0m \x1b[0;38;5;12mfn\x1b[0m \x1b[0;38;5;3mmax_retries\x1b[0m() -> \x1b[0;2;38;5;6mu32\x1b[0m {".to_owned(),
                "      \x1b[0;38;5;2m5\x1b[0m".to_owned(),
                "  }".to_owned(),
            ]);

            let doc = build(kind, &TerminalLines::from_raw_lines(1, &raw_lines), None);
            let turns = agent_nodes(&doc);
            assert_eq!(turns.len(), 1, "{kind:?} blank={with_blank}: expected 1 agent turn");
            assert_eq!(
                turns[0].len(),
                2,
                "{kind:?} blank={with_blank}: expected [Paragraph, Code], got {:?}",
                turns[0]
            );
            assert_eq!(paragraph_text(&turns[0][0]), "Updated config.rs:");
            match &turns[0][1] {
                Node::Code { text, .. } => {
                    assert_eq!(text, "pub fn max_retries() -> u32 {\n    5\n}");
                }
                other => panic!("{kind:?} blank={with_blank}: expected Code second, got {other:?}"),
            }
        }
    }
}

#[test]
fn indented_prose_with_inline_spans_does_not_confirm_code_run() {
    for (kind, marker) in [(AgentKind::Claude, "●"), (AgentKind::Codex, "•")] {
        // Single indented prose row carrying multiple inline spans followed by uncolored indented prose
        // must stay Paragraph (never Node::Code).
        let multi_span_row = vec![
            styled_person_line(kind, "Explain settings."),
            String::new(),
            format!("\x1b[0;38;5;231m{marker}\x1b[0m Summary of the configuration changes:"),
            String::new(),
            "  The \x1b[0;36mmax_retries\x1b[0m and \x1b[0;33mtimeout_ms\x1b[0m values were updated.".to_owned(),
            "  Existing callers keep working without edits.".to_owned(),
        ];
        let multi_doc = build(kind, &TerminalLines::from_raw_lines(1, &multi_span_row), None);
        let multi_turns = agent_nodes(&multi_doc);
        assert_eq!(multi_turns.len(), 1, "{kind:?} multi-span: expected 1 agent turn");
        assert!(
            multi_turns[0].iter().all(|node| !matches!(node, Node::Code { .. })),
            "{kind:?} multi-span: indented prose with multiple inline spans must stay Paragraph, got {:?}",
            multi_turns[0]
        );

        // Two indented prose rows that each carry only an inline code span are not a code run, and the
        // uncolored indented prose row below them is part of the same paragraph (CONV-122).
        let two_span_rows = vec![
            styled_person_line(kind, "Explain settings."),
            String::new(),
            format!("\x1b[0;38;5;231m{marker}\x1b[0m Summary of the configuration changes:"),
            String::new(),
            "  The \x1b[0;38;5;153mmax_retries\x1b[0m setting now defaults to 5.".to_owned(),
            "  The \x1b[0;38;5;153mtimeout_ms\x1b[0m value was raised to 3000.".to_owned(),
            "  Existing callers keep working without edits.".to_owned(),
        ];
        let two_doc = build(kind, &TerminalLines::from_raw_lines(1, &two_span_rows), None);
        let two_turns = agent_nodes(&two_doc);
        assert_eq!(two_turns.len(), 1, "{kind:?} two-span: expected 1 agent turn");
        assert!(
            two_turns[0].iter().all(|node| !matches!(node, Node::Code { .. })),
            "{kind:?} two-span: sentence rows with an inline span must stay Paragraph, got {:?}",
            two_turns[0]
        );
        assert_eq!(
            paragraph_text(two_turns[0].last().expect("non-empty turn")),
            "The max_retries setting now defaults to 5. The timeout_ms value was raised to 3000. Existing callers keep \
             working without edits.",
            "{kind:?} two-span: the three sentence rows are one paragraph, got {:?}",
            two_turns[0]
        );
    }
}

#[test]
fn tight_fence_after_the_widest_reply_row_keeps_the_whole_example() {
    for (kind, question, reply) in [
        (
            AgentKind::Claude,
            "❯ Check the tide chart.",
            "⏺ This example should stay visible.",
        ),
        (
            AgentKind::Codex,
            "› Check the tide chart.",
            "• This example should stay visible.",
        ),
    ] {
        for fence in ["~~~", "```", "~~~~"] {
            let open = format!("  {fence}text");
            let close = format!("  {fence}");
            let rows = [
                question,
                "",
                reply,
                &open,
                "  Tip: Use the lower gate.",
                "  11",
                "  89",
                &close,
            ];
            let mut inc = IncrementalDocumentBuilder::new(kind);
            for end in 3..=rows.len() {
                let input = TerminalLines::from_raw_lines(1, &rows[..end]);
                let doc = build(kind, &input, None);
                assert_eq!(inc.build(&input).blocks, doc.blocks, "stream {kind:?} {fence} {end}");
                assert_eq!(build_paged_document(kind, &input, 2).to_document().blocks, doc.blocks);
                let turns = agent_nodes(&doc);
                if end == 3 {
                    continue;
                }
                assert_eq!(turns.len(), 1);
                let [Node::Paragraph(prose), Node::Code { language, text, .. }] = turns[0] else {
                    panic!("expected prose followed by code for {kind:?} {fence}: {turns:?}");
                };
                assert_eq!(
                    prose.iter().map(|s| s.text.as_str()).collect::<String>(),
                    "This example should stay visible."
                );
                assert_eq!(language.as_deref(), Some("text"));
                let code = rows[4..end.min(rows.len() - 1)]
                    .iter()
                    .map(|line| line.trim_start())
                    .collect::<Vec<_>>()
                    .join("\n");
                assert_eq!(text, &code);
            }
        }
    }
}
