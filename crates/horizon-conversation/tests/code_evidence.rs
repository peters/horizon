//! A run of colored rows is code only when it has code evidence (CONV-122).
//! Sentences with colored words stay prose. Real code stays code.

use horizon_conversation::document::build;
use horizon_conversation::model::{AgentKind, BlockBody, ConversationDocument, Node};
use horizon_conversation::reader::TerminalLines;

const KINDS: [(AgentKind, &str); 2] = [(AgentKind::Claude, "●"), (AgentKind::Codex, "•")];

fn person_line(kind: AgentKind, text: &str) -> String {
    match kind {
        AgentKind::Claude => format!("\x1b[0;38;5;246;48;5;237m❯ \x1b[0;38;5;231;48;5;237m{text}\x1b[0m"),
        _ => format!("\x1b[1;2m› \x1b[0m{text}"),
    }
}

fn agent_nodes(kind: AgentKind, marker: &str, body: &[&str]) -> Vec<Node> {
    let mut lines = vec![
        person_line(kind, "Check"),
        String::new(),
        format!("\x1b[0;38;5;231m{marker}\x1b[0m Notes"),
        String::new(),
    ];
    lines.extend(body.iter().map(|line| (*line).to_owned()));
    let raw: Vec<&str> = lines.iter().map(String::as_str).collect();
    let doc: ConversationDocument = build(kind, &TerminalLines::from_raw_lines(0, raw), None);
    assert_eq!(doc.validate(), Ok(()));
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(nodes.clone()),
            _ => None,
        })
        .flatten()
        .collect()
}

fn code_texts(nodes: &[Node]) -> Vec<&str> {
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::Code { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

fn links(nodes: &[Node]) -> Vec<&str> {
    nodes
        .iter()
        .filter_map(|node| match node {
            Node::Paragraph(spans) => Some(spans),
            _ => None,
        })
        .flatten()
        .filter_map(|span| span.link.as_deref())
        .collect()
}

fn assert_no_code(body: &[&str]) {
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, body);
        assert_eq!(code_texts(&nodes), Vec::<&str>::new(), "{kind:?}: {nodes:#?}");
    }
}

/// Each needle must be in the code of the reply, for both programs.
fn assert_code_holds(body: &[&str], needles: &[&str]) {
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, body);
        let code = code_texts(&nodes).join("\n");
        for needle in needles {
            assert!(code.contains(needle), "{kind:?}: code keeps {needle:?}: {nodes:#?}");
        }
    }
}

#[test]
fn sentences_with_one_colored_word_stay_prose() {
    assert_no_code(&[
        "  \x1b[32mApples\x1b[0m are growing rapidly in our yard.",
        "  Today our \x1b[32mpears\x1b[0m are growing too.",
    ]);
}

#[test]
fn visible_local_address_keeps_the_title_and_shows_the_destination_once() {
    let body = [
        "  See \x1b]8;;http://demo-hub:8846/#plan\x07\x1b[1mProject\x1b[0m plan\x1b]8;;\x07.",
        "",
        "  Open \x1b]8;;http://demo-hub:8846/#other\x07http://demo-hub:8846/#other\x1b]8;;\x07 now.",
        "",
        "  Read \x1b]8;;https://example.org/help\x07Help\x1b]8;;\x07 or \x1b]8;;http://other.invalid:80\x07Appendix\x1b]8;;\x07.",
    ];
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &body);
        let text: String = nodes
            .iter()
            .filter_map(|node| match node {
                Node::Paragraph(spans) => Some(spans),
                _ => None,
            })
            .flatten()
            .map(|span| span.text.as_str())
            .collect();
        assert!(
            text.contains("See Project plan (http://demo-hub:8846/#plan)."),
            "{kind:?}: {text:?}"
        );
        assert_eq!(text.matches("http://demo-hub:8846/#other").count(), 1);
        assert!(text.contains("Help or Appendix."));
        assert!(!text.contains("other.invalid"));
        assert_eq!(links(&nodes), ["https://example.org/help"]);
    }
}

#[test]
fn sentences_with_links_stay_prose_and_keep_the_links() {
    let body = [
        "  Visit \x1b]8;;https://example.org/Apples\x07\x1b[34mApples\x1b[0m\x1b]8;;\x07 in a few days.",
        "  Read \x1b]8;;https://example.org/Pears\x07\x1b[34mPears\x1b[0m\x1b]8;;\x07 instead every week.",
    ];
    assert_no_code(&body);
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &body);
        assert_eq!(
            links(&nodes),
            ["https://example.org/Apples", "https://example.org/Pears"],
            "{kind:?}: {nodes:#?}"
        );
    }
}

#[test]
fn code_does_not_take_the_sentences_after_a_blank_line() {
    let body = [
        "  \x1b[32mprint(1)\x1b[0m",
        "  \x1b[32mprint(2)\x1b[0m",
        "",
        "  All our \x1b[32mtools\x1b[0m work in autumn.",
        "  The \x1b[32mtest\x1b[0m is easy to run.",
    ];
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &body);
        assert_eq!(code_texts(&nodes), ["print(1)\nprint(2)"], "{kind:?}: {nodes:#?}");
    }
}

#[test]
fn sentence_directly_below_code_is_not_code() {
    let body = [
        "  \x1b[32mprint(1)\x1b[0m",
        "  \x1b[32mprint(2)\x1b[0m",
        "  All our \x1b[32mtools\x1b[0m work in autumn.",
    ];
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &body);
        assert_eq!(code_texts(&nodes), ["print(1)\nprint(2)"], "{kind:?}: {nodes:#?}");
    }
}

#[test]
fn comment_that_is_a_full_sentence_stays_in_the_code() {
    assert_code_holds(
        &[
            "  \x1b[94mdef\x1b[0m \x1b[33mtide\x1b[0m(t):",
            "      \x1b[90m# This sets the value for all rows.\x1b[0m",
            "      \x1b[94mreturn\x1b[0m t",
        ],
        &["def tide(t):", "# This sets the value for all rows.", "return t"],
    );
}

#[test]
fn shell_commands_with_plain_words_stay_code() {
    assert_code_holds(
        &[
            "  \x1b[32mgit\x1b[0m commit -m fix the tide value",
            "  \x1b[32mgit\x1b[0m push origin main with force lease",
        ],
        &[
            "git commit -m fix the tide value",
            "git push origin main with force lease",
        ],
    );
}

#[test]
fn diff_rows_stay_code() {
    assert_code_holds(
        &[
            "  \x1b[36m@@ -1,2 +1,2 @@\x1b[0m",
            "  \x1b[90m1\x1b[0m \x1b[31m-the old tide value was three\x1b[0m",
            "  \x1b[90m1\x1b[0m \x1b[32m+the new tide value is four\x1b[0m",
        ],
        &["-the old tide value was three", "+the new tide value is four"],
    );
}

#[test]
fn log_lines_stay_code() {
    assert_code_holds(
        &[
            "  \x1b[90m2026-01-02 10:00:01\x1b[0m \x1b[32mINFO\x1b[0m server started on port one.",
            "  \x1b[90m2026-01-02 10:00:02\x1b[0m \x1b[33mWARN\x1b[0m slow reply from the tide service.",
        ],
        &[
            "INFO server started on port one.",
            "WARN slow reply from the tide service.",
        ],
    );
}

#[test]
fn code_with_color_on_keywords_only_stays_code() {
    assert_code_holds(
        &[
            "  \x1b[94mselect\x1b[0m name, shade, score",
            "  \x1b[94mfrom\x1b[0m fruit \x1b[94mwhere\x1b[0m score is high",
            "  \x1b[94morder\x1b[0m \x1b[94mby\x1b[0m name",
        ],
        &[
            "select name, shade, score",
            "from fruit where score is high",
            "order by name",
        ],
    );
}

#[test]
fn code_below_a_colored_prose_row_stays_code_without_the_prose() {
    let body = [
        "  Run the \x1b[32mtide\x1b[0m script in this order.",
        "",
        "  \x1b[94mimport\x1b[0m math",
        "  \x1b[94mdef\x1b[0m \x1b[33mtide\x1b[0m(t):",
        "      \x1b[94mreturn\x1b[0m math.sin(t)",
    ];
    assert_code_holds(&body, &["import math", "def tide(t):", "return math.sin(t)"]);
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &body);
        let code = code_texts(&nodes).join("\n");
        assert!(!code.contains("script in this order"), "{kind:?}: {nodes:#?}");
    }
}

#[test]
fn sentence_rows_that_end_with_a_colon_stay_prose() {
    assert_no_code(&[
        "  Start the \x1b[32mtide\x1b[0m script like this:",
        "  Then read the \x1b[32mshore\x1b[0m file for these values:",
    ]);
}

#[test]
fn sentences_with_two_colors_and_a_plain_start_stay_prose() {
    assert_no_code(&[
        "  The \x1b[36mtide\x1b[0m value and the \x1b[33mshore\x1b[0m value were both updated.",
        "  Read \x1b[36mnotes\x1b[0m before you change the \x1b[33mharbor\x1b[0m file again.",
    ]);
}

#[test]
fn wrapped_paragraph_with_a_colored_word_on_each_row_stays_prose() {
    assert_no_code(&[
        "  The \x1b[36mtide\x1b[0m table gives the height of the water for each hour of the day and",
        "  the \x1b[36mshore\x1b[0m table gives the name of each place where the height was measured by",
        "  the \x1b[36mharbor\x1b[0m staff during the last ten years of work.",
    ]);
}

#[test]
fn wrapped_rows_of_a_list_item_with_colored_words_stay_prose() {
    assert_no_code(&[
        "  - The \x1b[36mtide\x1b[0m table gives the height of the water for each hour of the day and",
        "    the \x1b[36mshore\x1b[0m table gives the name of each place where the height was measured by",
        "    the \x1b[36mharbor\x1b[0m staff during the last ten years of work.",
    ]);
}

#[test]
fn block_rows_that_end_with_a_colon_stay_code() {
    assert_code_holds(
        &[
            "  \x1b[94mif\x1b[0m left \x1b[94min\x1b[0m seen \x1b[94mor\x1b[0m right \x1b[94min\x1b[0m seen:",
            "      \x1b[94mreturn\x1b[0m left",
            "  \x1b[94mfor\x1b[0m name \x1b[94min\x1b[0m names:",
            "      \x1b[94mcontinue\x1b[0m",
        ],
        &[
            "if left in seen or right in seen:",
            "return left",
            "for name in names:",
            "continue",
        ],
    );
}

#[test]
fn command_row_that_ends_with_a_full_stop_stays_in_its_code() {
    assert_code_holds(
        &[
            "  \x1b[32mcd\x1b[0m tide && \x1b[32mmake\x1b[0m report",
            "  \x1b[32mecho\x1b[0m the report is ready.",
            "  \x1b[32mcd\x1b[0m ..",
        ],
        &["make report", "echo the report is ready.", "cd .."],
    );
}

#[test]
fn semicolon_between_clauses_keeps_prose() {
    let rows = [
        "  These \x1b[32mnotes\x1b[0m are ready; the tide is high.",
        "  The \x1b[32mcharts\x1b[0m are useful; the sky is clear.",
        "  Is the \x1b[32mwater\x1b[0m calm; can we sail?",
        "  The \x1b[32mwind\x1b[0m is strong; keep the boat in port!",
    ];
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &rows);
        assert_eq!(code_texts(&nodes), Vec::<&str>::new(), "{kind:?}: {nodes:#?}");
        let paragraphs: String = nodes
            .iter()
            .filter_map(|n| match n {
                Node::Paragraph(spans) => Some(spans.iter().map(|s| s.text.as_str()).collect::<String>()),
                _ => None,
            })
            .collect();
        for row in rows {
            let plain = row.trim().replace("\x1b[32m", "").replace("\x1b[0m", "");
            assert!(paragraphs.contains(&plain), "{kind:?}: {nodes:#?}");
        }
    }
}

#[test]
fn wrapped_clauses_keep_inline_color_and_links() {
    let rows = [
        "  Read the \x1b]8;;https://example.org/tides\x07\x1b[34mtide chart\x1b[0m\x1b]8;;\x07 before you tour the islands in the bay this week;",
        "  the \x1b]8;;https://example.org/ports\x07\x1b[34mport guide\x1b[0m\x1b]8;;\x07 gives you the name of each harbor on the west coast.",
    ];
    assert_no_code(&rows);
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &rows);
        assert_eq!(
            links(&nodes),
            ["https://example.org/tides", "https://example.org/ports"],
            "{kind:?}: {nodes:#?}"
        );
    }
}

#[test]
fn inline_names_can_use_punctuation_between_plain_words() {
    assert_no_code(&[
        "  Call \x1b[32mship.speed()\x1b[0m once per day; the chart shows the result.",
        "  The setting is \x1b[32mmode=coast\x1b[0m today; the chart shows each port.",
    ]);
}

#[test]
fn semicolons_in_code_remain_code() {
    let commands = [
        "  \x1b[32mecho\x1b[0m The coast is clear; echo The boat is ready.",
        "  \x1b[32mecho\x1b[0m The charts are ready; echo The tide is high.",
    ];
    assert_code_holds(&commands, &["echo The coast", "echo The charts"]);
    assert_code_holds(
        &[
            "  let \x1b[32mport\x1b[0m = find_port(); show the result.",
            "  let \x1b[32mwind\x1b[0m = get_wind(); show the result.",
        ],
        &["find_port();", "get_wind();"],
    );
    assert_code_holds(
        &[
            "  \x1b[94mfn\x1b[0m check() {",
            "    // The \x1b[32mwind\x1b[0m is strong; hold the boat.",
            "    \x1b[32mreport\x1b[0m();",
            "  }",
        ],
        &["fn check()", "hold the boat.", "report();"],
    );
}

#[test]
fn ambiguous_semicolons_keep_the_previous_code_rule() {
    for row in [
        "  The \x1b[32mcharts\x1b[0m are ready; give the signal",
        "  The \x1b[32mcharts\x1b[0m are ready; give the signal:",
        "  the \x1b[32mcharts\x1b[0m are ready; give the signal.",
        "  The \x1b[32mcharts\x1b[0m are ready; give the signal; start the trip.",
        "  The \x1b[32mcharts\x1b[0m are ready;give the signal.",
        "  The \x1b[32mcharts\x1b[0m are ready; \x1b[32mecho\x1b[0m the signal.",
        "  The \x1b[32mcharts\x1b[0m are ready; give the \x1b[34msignal\x1b[0m.",
        "  Read \x1b[32mcharts\x1b[0m; give the signal.",
        "  The \x1b[32mcharts\x1b[0m are ready; wait.",
        "  Read the \x1b[32mcharts\x1b[0m --verbose; print the report.",
        "  Read the \x1b[32mcharts\x1b[0m | sort; print the report.",
        "  Read the \x1b[32mcharts | sort\x1b[0m; print the report.",
        "  Read the \x1b[32mcharts\x1b[0m mode=fast; print the report.",
        "  Read the \x1b[32mcharts\x1b[0m load(); print the report.",
        "  Read the \x1b[32mcharts = fast\x1b[0m today; print the report.",
        "  Read the \x1b[32mcharts\x1b[0m \x1b[32m=\x1b[0m fast; print the report.",
        "  Read the \x1b[32mcharts\x1b[0m; print the report\x1b[32m.\x1b[0m",
    ] {
        assert_code_holds(&[row, row], &["charts"]);
    }
}

#[test]
fn long_texts_with_code_signs_stay_prose() {
    assert_no_code(&[
        "  The \x1b[32mtide\x1b[0m table is ready for the west coast; the staff read it (\"high water\" [4]) before each",
        "  trip; the \x1b[32mshore\x1b[0m table follows next week, and then we can close the list for this year.",
    ]);
}

#[test]
fn long_text_with_colored_strong_words_stays_prose() {
    assert_no_code(&[
        "  2. \x1b[1;31mThe tide table is ready\x1b[0m; each row has the name of a port, and the file",
        "     \x1b[32mtide.txt\x1b[0m has the height of the water (\x1b[32mhigh\x1b[0m and low) for every hour.",
    ]);
}

#[test]
fn long_text_with_an_inline_name_that_fills_a_row_stays_prose() {
    assert_no_code(&[
        "  1. Read the file that holds the names of all the ports before you start with",
        "     \x1b[32mreports/west-coast/harbors/tide-tables/2026/height-of-the-water-for-each-hour\x1b[0m",
        "     \x1b[32m-of-the-day.txt:12\x1b[0m; then compare the names with the list from last year.",
    ]);
}

#[test]
fn link_lists_with_few_plain_words_stay_prose_and_keep_the_links() {
    let rows = [
        "  Sources: \x1b]8;;https://example.org/tides\x07\x1b[34mTide chart\x1b[0m (\x1b[34mhttps://example.org/tides\x1b[0m\x1b]8;;\x07), \x1b]8;;https://example.org/ports\x07\x1b[34mPort\x1b[0m\x1b]8;;\x07",
        "  \x1b]8;;https://example.org/ports\x07\x1b[34mguide\x1b[0m (\x1b[34mhttps://example.org/ports\x1b[0m\x1b]8;;\x07)",
    ];
    assert_no_code(&rows);
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &rows);
        let found = links(&nodes);
        for link in ["https://example.org/tides", "https://example.org/ports"] {
            assert!(found.contains(&link), "{kind:?}: {nodes:#?}");
        }
    }
}

#[test]
fn long_text_after_code_and_a_blank_row_stays_prose() {
    let body = [
        "  \x1b[94mimport\x1b[0m math",
        "  \x1b[94mdef\x1b[0m \x1b[33mtide\x1b[0m(t):",
        "      \x1b[94mreturn\x1b[0m math.sin(t)",
        "",
        "  Sources: \x1b]8;;https://example.org/tides\x07\x1b[34mTide chart\x1b[0m\x1b]8;;\x07",
        "",
        "  The staff read the table (\"high water\" [4]) before each trip; the \x1b[33mshore\x1b[0m table follows next week.",
    ];
    assert_code_holds(&body, &["import math", "def tide(t):", "return math.sin(t)"]);
    for (kind, marker) in KINDS {
        let nodes = agent_nodes(kind, marker, &body);
        let code = code_texts(&nodes).join("\n");
        assert!(
            !code.contains("Sources") && !code.contains("The staff"),
            "{kind:?}: {nodes:#?}"
        );
    }
}

#[test]
fn long_command_rows_stay_code() {
    assert_code_holds(
        &[
            "  add names \x1b[32mwest\x1b[0m tide shore harbor port beach bay cape reef dune cliff lagoon delta",
            "  add names \x1b[32meast\x1b[0m tide shore harbor port beach bay cape reef dune cliff lagoon delta",
        ],
        &["add names west", "add names east"],
    );
}

#[test]
fn clause_text_in_a_fence_stays_code() {
    assert_code_holds(
        &[
            "  ```text",
            "  These \x1b[32mnotes\x1b[0m are ready; the tide is high.",
            "  The \x1b[32mcharts\x1b[0m are useful; the sky is clear.",
            "  ```",
        ],
        &["notes are ready;", "charts are useful;"],
    );
}

#[test]
fn a_wrapped_command_cannot_borrow_the_previous_clause_proof() {
    assert_code_holds(
        &[
            "  These \x1b[32mnotes\x1b[0m are ready; the tide is high.",
            "  \x1b[32mcd\x1b[0m harbor && \x1b[32mmake\x1b[0m the new charts.",
        ],
        &["cd harbor && make the new charts."],
    );
}

#[test]
fn a_plain_wrapped_row_can_contain_the_separator() {
    assert_no_code(&[
        "  Check the \x1b[32mcharts\x1b[0m for each of the ports near the end of the island",
        "  before you leave the coast; the tide will be high in the morning",
        "  and the \x1b[32mwest\x1b[0m wind will make the crossing slow.",
    ]);
}

#[test]
fn a_sentence_in_a_code_run_keeps_the_command_context() {
    assert_code_holds(
        &[
            "  \x1b[32mcd\x1b[0m harbor; ls -l",
            "  The \x1b[32mcharts\x1b[0m are ready; log the result.",
            "  \x1b[32mcd\x1b[0m ..",
        ],
        &["cd harbor;", "log the result.", "cd .."],
    );
}

#[test]
fn commands_with_plain_names_and_colored_arguments_stay_code() {
    assert_code_holds(
        &[
            "  echo The \x1b[32mcharts\x1b[0m are ready; echo The tide is high.",
            "  echo The \x1b[32mreports\x1b[0m are ready; echo The wind is strong.",
        ],
        &["echo The charts", "echo The reports"],
    );
    assert_code_holds(
        &[
            "  cat new \x1b[32mcharts\x1b[0m today; echo The tide is high.",
            "  cat new \x1b[32mreports\x1b[0m today; echo The wind is strong.",
        ],
        &["cat new charts", "cat new reports"],
    );
}

#[test]
fn a_minus_or_decimal_in_colored_code_keeps_its_line() {
    for (kind, marker) in KINDS {
        let body = [
            "  \x1b[34mboat\x1b[36m = \x1b[32mwater\x1b[0m",
            "  \x1b[31m-tide\x1b[36m + \x1b[32mwind\x1b[0m",
            "  \x1b[31m1.25\x1b[36m + \x1b[32mflow\x1b[0m",
            "  \x1b[31m-2.5\x1b[36m + \x1b[32mwave\x1b[0m",
        ];
        let nodes = agent_nodes(kind, marker, &body);
        let mut rows = vec![
            person_line(kind, "Check"),
            String::new(),
            format!("{marker} Notes"),
            String::new(),
        ];
        rows.extend(body.map(String::from));
        let mut live = horizon_conversation::IncrementalDocumentBuilder::new(kind);
        let mut previous = None;
        for end in 1..=rows.len() {
            let input = TerminalLines::from_raw_lines(103, &rows[..end]);
            let full = build(kind, &input, previous.as_ref());
            assert_eq!(live.build(&input), &full);
            assert_eq!(
                horizon_conversation::build_paged_history(kind, &input, 2).blocks,
                full.blocks
            );
            previous = Some(full);
        }
        assert_eq!(
            code_texts(&nodes),
            ["boat = water\n-tide + wind\n1.25 + flow\n-2.5 + wave"],
            "{kind:?}"
        );
    }
}

#[test]
fn a_list_marker_or_plain_number_stays_outside_colored_code() {
    for (kind, marker) in KINDS {
        for line in [
            "  \x1b[31m- \x1b[36mNorth \x1b[32mroute\x1b[0m",
            "  \x1b[31m1. \x1b[36mSouth \x1b[32mroute\x1b[0m",
            "  1.25 meters of water.",
            "  -north is an option.",
        ] {
            let body = ["  \x1b[34mboat\x1b[36m = \x1b[32mwater\x1b[0m", line];
            let nodes = agent_nodes(kind, marker, &body);
            assert_eq!(code_texts(&nodes), ["boat = water"], "{kind:?}: {line:?}");
        }
    }
}
