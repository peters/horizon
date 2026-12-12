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
