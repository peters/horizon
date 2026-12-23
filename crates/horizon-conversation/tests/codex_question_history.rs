//! Printed question titles in a Codex reply (CONV-129).

use std::fmt::Write as _;

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, InlineStyle, Node};

const INTRO: &str = "• A few details will help us choose signs for the picnic route along the river.";
const ACCENT: &str = "\x1b[38;2;80;160;255m";
const BAND: &str = "\x1b[48;5;237m";
const RESET: &str = "\x1b[0m";

fn read(screen: &str) -> ConversationDocument {
    let doc = build(
        AgentKind::Codex,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    );
    assert_eq!(doc.validate(), Ok(()));
    doc
}

fn history() -> String {
    let mut screen = INTRO.to_owned();
    for (mark, band) in [("?", ""), ("↪ Re:", BAND)] {
        for (title, answer) in [
            ("Where should the first sign go?", "Bridge"),
            (
                "Which direction should people follow\n  after crossing the bridge?",
                "West",
            ),
            ("What symbol should guide them?", "Leaf"),
        ] {
            let title = title.replace('\n', &format!("{RESET}\n{band}{ACCENT}"));
            write!(screen, "\n\n{band}{ACCENT}{mark} {title}{RESET}").expect("write fixture");
            if band.is_empty() {
                write!(screen, "\n\n  • {answer}\n  • Other").expect("write fixture");
            } else {
                write!(screen, "\n{band}{:80}{RESET}\n{band}  {answer:<78}{RESET}", "").expect("write fixture");
            }
        }
    }
    screen.push_str("\n\n• The signs are ready.");
    screen
}

#[test]
fn three_questions_keep_each_printed_title_once_in_prose() {
    let screen = history();
    let doc = read(&screen);
    assert!(!doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Question(_))));
    assert_eq!(doc, read(&screen.replace(ACCENT, "")));
    let mut titles = Vec::new();
    let mut answers = Vec::new();
    for block in &doc.blocks {
        if let BlockBody::Agent(nodes) = &block.body {
            for node in nodes {
                if let Node::Paragraph(spans) = node {
                    let text: String = spans.iter().map(|s| s.text.as_str()).collect();
                    if text.starts_with(['?', '↪']) {
                        assert!(spans.iter().all(|s| s.style == InlineStyle::NONE && s.link.is_none()));
                        titles.push(text);
                    } else if matches!(text.as_str(), "Bridge" | "West" | "Leaf") {
                        answers.push(text);
                    }
                }
            }
        }
    }
    assert_eq!(answers, ["Bridge", "West", "Leaf"]);
    assert_eq!(
        titles,
        [
            "? Where should the first sign go?",
            "? Which direction should people follow after crossing the bridge?",
            "? What symbol should guide them?",
            "↪ Re: Where should the first sign go?",
            "↪ Re: Which direction should people follow after crossing the bridge?",
            "↪ Re: What symbol should guide them?",
        ],
        "{doc:?}"
    );
}

fn question(text: &str) -> String {
    let text = text.replace('\n', &format!("{RESET}\n{ACCENT}"));
    format!("{INTRO}\n\n{ACCENT}? {text}{RESET}\n\n  • Meadow\n  • Hill")
}

fn has_code(doc: &ConversationDocument, text: &str) -> bool {
    doc.blocks.iter().any(|block| {
        let BlockBody::Agent(nodes) = &block.body else {
            return false;
        };
        nodes.iter().any(|node| match node {
            Node::Paragraph(spans) => spans
                .iter()
                .any(|s| s.style.contains(InlineStyle::CODE) && s.text.contains(text)),
            Node::Code { text: body, .. } => body.contains(text),
            _ => false,
        })
    })
}

#[test]
fn narrow_titles_keep_unicode_and_nearby_inline_code() {
    let title = "Which path goes\n  past the old café\n  across the north\n  end of the park?";
    let input = format!("{}\n\n  The file is \x1b[31mpath.txt{RESET} today.", question(title));
    let doc = read(&input);
    assert_eq!(doc, read(&input.replace(ACCENT, "")));
    assert!(has_code(&doc, "path.txt"));
}

#[test]
fn a_title_can_start_the_reply_below_a_submitted_prompt() {
    let input = question("Where do we meet?").replace(INTRO, "› Help us plan our route.");
    let doc = read(&input);
    assert_eq!(doc, read(&input.replace(ACCENT, "")));
    assert!(matches!(
        doc.blocks.first().map(|b| &b.body),
        Some(BlockBody::Person(_))
    ));
    assert!(matches!(doc.blocks.last().map(|b| &b.body), Some(BlockBody::Agent(_))));
}

#[test]
fn unproved_titles_keep_their_original_style() {
    let input = question("Where do we meet?");
    for screen in [
        input.replace("? Where", "?Where"),
        input.replace("? Where", "?  Where"),
        input.replace("? Where", "  ? Where"),
        input.replace("  • Meadow", "? Next"),
        input.replace("\n\n  • Meadow", "\n  • Meadow"),
        input.replace("? Where", "↪ Re: Where"),
        input.replace("do we", "\x1b[31mdo we"),
        input.replace("do we", "\n   do we"),
        input.replace("do we", "\n  • do we"),
        input.replace("do we", "\n  ~~~"),
        input.split_once("\n\n  •").expect("choice list").0.to_owned(),
    ] {
        assert!(has_code(&read(&screen), "Where"), "{screen}");
    }
    let linked = input.replace("Where", "\x1b]8;;https://example.org\x1b\\Where\x1b]8;;\x1b\\");
    assert!(read(&linked).blocks.iter().any(|b| {
        let BlockBody::Agent(nodes) = &b.body else {
            return false;
        };
        nodes
            .iter()
            .any(|node| matches!(node, Node::Paragraph(spans) if spans.iter().any(|s| s.link.is_some())))
    }));
}

#[test]
fn the_lookahead_includes_the_witness_row() {
    for (count, matches) in [(37, true), (38, false)] {
        let input = question(&format!("Where?{}", "\n  more".repeat(count)));
        assert_eq!(!has_code(&read(&input), "Where"), matches);
    }
}

#[test]
fn a_fence_keeps_its_literal_colored_example() {
    let input = question("Where do we meet?").replace(INTRO, &format!("{INTRO}\n\n~~~"));
    let doc = read(&format!("{input}\n~~~"));
    assert!(has_code(&doc, "? Where do we meet?"));
}

#[test]
fn waiting_then_printed_questions_match_a_fresh_read() {
    let lead = "› Hello\n\n• Welcome.\n\n".repeat(42);
    let history = history();
    let preview = history.split_once(BAND).expect("first submitted answer").0;
    let queue = "• Queued follow-up inputs\n  ? 3 questions\n    shift+← to answer\n─────────────────────\n›\n─────────────────────";
    let waiting = format!("{preview}{queue}");
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for (suffix, group) in [
        (preview, false),
        (waiting.as_str(), true),
        (history.as_str(), false),
        (waiting.as_str(), true),
        (history.as_str(), false),
    ] {
        let lines = TerminalLines::from_raw_lines(0, format!("{lead}{suffix}").lines());
        let full = build(AgentKind::Codex, &lines, previous.as_ref());
        assert_eq!(builder.build(&lines), &full);
        let cards: Vec<_> = full
            .blocks
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::Question(card) => Some(card),
                _ => None,
            })
            .collect();
        assert_eq!(cards.len(), usize::from(group));
        if group {
            assert_eq!(cards[0].tabs.len(), 3);
            assert_eq!(
                cards[0].tabs[1].title,
                "Which direction should people follow after crossing the bridge?"
            );
        }
        previous = Some(full);
    }
}

#[test]
fn the_answer_and_heading_must_share_a_band() {
    let title = format!("{BAND}{ACCENT}↪ Re: How many maps should we bring?{RESET}");
    let answer = format!("{BAND}  {:78}{RESET}", "Two");
    let input = format!("{INTRO}\n\n{title}\n\n{answer}");
    assert_eq!(read(&input), read(&input.replace(ACCENT, "")));
    for changed in [
        title.replace(BAND, "\x1b[48;5;235m"),
        title.replace(BAND, ""),
        title.replace("↪ Re:", "↪ re:"),
        title.replace('↪', "↳"),
        title.replace("How", " How"),
    ] {
        assert!(has_code(&read(&input.replace(&title, &changed)), "How"));
    }
    for value in ["", "  Two", "Two"] {
        assert!(has_code(&read(&input.replace(&answer, value)), "How"));
    }
}

#[test]
fn an_answer_example_inside_the_person_band_stays_with_the_person() {
    let input = ["", "↪ Re: What is the meeting point?", "", "  Pier"]
        .map(|s| format!("{BAND}{ACCENT}{s:<80}{RESET}"))
        .join("\n");
    let prompt = format!("{BAND}\x1b[1;2m› {RESET}{BAND}{:<78}{RESET}", "An example");
    let doc = read(&format!("{prompt}\n{input}\n\n• Noted."));
    assert_eq!(doc.blocks.len(), 2, "{doc:?}");
    let BlockBody::Person(nodes) = &doc.blocks[0].body else {
        panic!("missing prompt in {doc:?}");
    };
    assert!(nodes.iter().any(
        |node| matches!(node, Node::Paragraph(spans) if spans.iter().any(|span| span.text.contains("meeting point")))
    ));
}

#[test]
fn a_live_form_keeps_its_prompt_and_options() {
    let form = "  Question 1/1 (1 unanswered)\n  How far?\n\n  › 1. Short\n    2. Long\n\n  tab to add notes | enter to submit answer | esc to interrupt";
    let before = read(&format!("{INTRO}\n\n{form}"));
    let after = read(&format!("{}\n\n{form}", history()));
    let original = before
        .permission_prompt
        .as_ref()
        .and_then(|p| p.code.as_ref())
        .expect("open form");
    assert!(original.text.contains("2. Long"));
    assert_eq!(
        after.permission_prompt.as_ref().and_then(|p| p.code.as_ref()),
        Some(original)
    );
}

#[test]
fn a_tool_result_or_a_different_reader_does_not_start_a_title() {
    let input = question("Where do we meet?");
    let tool = input.replace(INTRO, &format!("{INTRO}\n\n• Ran cat sample.txt\n  └ result"));
    let doc = read(&tool);
    let Some(BlockBody::ToolRun(calls)) = doc.blocks.last().map(|b| &b.body) else {
        panic!("missing tool preview in {doc:?}");
    };
    assert_eq!(
        calls[0].preview,
        ["result", "", "? Where do we meet?", "", "• Meadow", "• Hill"]
    );

    let other = input.replacen('•', "●", 1);
    let doc = build(
        AgentKind::Claude,
        &TerminalLines::from_raw_lines(0, other.lines()),
        None,
    );
    assert!(has_code(&doc, "Where"), "{doc:?}");
}

#[test]
fn a_submitted_answer_ends_the_tool_above_it() {
    let answer = |title: &str, words: &str| {
        format!(
            "{BAND}{:80}{RESET}\n{BAND}{ACCENT}↪ {DIM}Re: {title}{RESET}{BAND}{:20}{RESET}\n{BAND}{:80}{RESET}\n{BAND}  {words:<78}{RESET}\n{BAND}{:80}{RESET}",
            "", "", "", ""
        )
    };
    let answers = format!("{}\n\n{}", answer("Where do we meet?", "Pier"), answer("When?", "Noon"));
    for above in [
        "• Ran cat sample.txt\n  └ result",
        "• Explored\n  └ Read sample.txt",
        "• Ran cat sample.txt\n  └ result\n\n────────────────────────────────────────",
    ] {
        let doc = read(&format!("{INTRO}\n\n{above}\n\n{answers}\n\n• Noted."));
        let texts: Vec<String> = doc
            .blocks
            .iter()
            .filter_map(|b| match &b.body {
                BlockBody::Agent(nodes) => Some(nodes),
                _ => None,
            })
            .flatten()
            .map(|node| match node {
                Node::Paragraph(spans) => {
                    assert!(spans.iter().all(|s| s.style == InlineStyle::NONE), "{above}: {spans:?}");
                    spans.iter().map(|s| s.text.as_str()).collect()
                }
                other => format!("{other:?}"),
            })
            .collect();
        assert_eq!(
            texts[1..],
            ["↪ Re: Where do we meet?", "Pier", "↪ Re: When?", "Noon", "Noted."],
            "{above}"
        );
        for block in &doc.blocks {
            if let BlockBody::ToolRun(calls) = &block.body {
                assert!(calls.iter().all(|c| c.preview.iter().all(|row| !row.contains("Re:"))));
            }
        }
    }
}

#[test]
fn a_painted_answer_is_ordinary_text() {
    let paint = "\x1b[38;2;238;238;238m";
    let row = |color: &str, text: &str| {
        format!(
            "{BAND}{color}{text}{RESET}{BAND}{:1$}{RESET}\n",
            "",
            80 - text.chars().count()
        )
    };
    let screen = |color: &str| {
        let prompt = row(color, "Is the path open?");
        let answer: String = [
            "  Meet at the old pier beside the bakery, because the bus stops there and the",
            "  path to the lake is dry.",
            "",
            "  Bring a map",
        ]
        .map(|text| row(color, text))
        .concat();
        format!(
            "{INTRO}\n\n{}{}{}{answer}{}\n  The file is \x1b[38;2;166;227;161mpath.txt{RESET} today.\n\n{}{BAND}\x1b[1;2m› {RESET}{prompt}{}\n• Noted.",
            row("", ""),
            row(ACCENT, "↪ Re: Where do we meet?"),
            row("", ""),
            row("", ""),
            row("", ""),
            row("", ""),
        )
    };
    let doc = read(&screen(paint));
    assert_eq!(doc, read(&screen("")));
    assert!(has_code(&doc, "path.txt"));
    let BlockBody::Agent(nodes) = &doc.blocks[0].body else {
        panic!("missing reply in {doc:?}");
    };
    let texts: Vec<String> = nodes
        .iter()
        .filter_map(|node| match node {
            Node::Paragraph(spans) => Some(spans.iter().map(|s| s.text.as_str()).collect()),
            _ => None,
        })
        .collect();
    assert_eq!(
        texts[1..],
        [
            "↪ Re: Where do we meet?",
            "Meet at the old pier beside the bakery, because the bus stops there and the path to the lake is dry.",
            "Bring a map",
            "The file is path.txt today.",
        ]
    );
    assert!(matches!(doc.blocks[1].body, BlockBody::Person(_)), "{doc:?}");
}

#[test]
fn tool_output_that_looks_like_an_answer_stays_in_the_tool() {
    let shown = format!(
        "{BAND}{ACCENT}    ↪ Re: Where?{:60}{RESET}\n\n{BAND}      {:74}{RESET}",
        "", "Pier"
    );
    let plain = "↪ Re: Where?\n\n  Pier";
    for output in [shown.as_str(), plain] {
        let doc = read(&format!("{INTRO}\n\n• Ran cat sample.txt\n  └ result\n\n{output}"));
        let Some(BlockBody::ToolRun(calls)) = doc.blocks.last().map(|b| &b.body) else {
            panic!("missing tool preview in {doc:?}");
        };
        assert!(calls[0].preview.iter().any(|row| row.contains("Re: Where?")));
    }
}

const DIM: &str = "\x1b[2m";

fn wrapped_answer(start: &str, body: &str, carry: &str) -> String {
    format!(
        "{INTRO}\n\n{BAND}{ACCENT}{start}↪ Re: {body}{:<72}{RESET}\n{BAND}{ACCENT}{carry}{:<78}{RESET}\n{BAND}{:78}{RESET}\n{BAND}{:<78}{RESET}",
        "How far is the site", "  from the bridge?", "", "  Half a mile"
    )
}

#[test]
fn hooked_reply_mark_keeps_the_printed_shape_on_wrapped_answers() {
    let screen = wrapped_answer("", "", "");
    let doc = read(&screen);
    assert_eq!(doc, read(&screen.replace(ACCENT, "")));
    assert!(!has_code(&doc, "↪ Re:"));
}

#[test]
fn a_dim_submitted_title_is_plain_across_its_wrap() {
    let dim = read(&wrapped_answer(DIM, "", DIM));
    let plain = read(&wrapped_answer("", "", "").replace(ACCENT, ""));
    assert_eq!(dim, plain);
}

#[test]
fn the_reply_arrow_can_precede_a_dim_label_and_wrapped_title() {
    let band = "\x1b[48;2;44;44;46m";
    let first =
        "What color should the volunteers use for the largest sign that points from the north side of the lake towards";
    let screen = format!(
        "{INTRO}\n\n{band}{ACCENT}↪ {DIM}Re: {first}{RESET}{band}{:5}{RESET}\n\
         {band}{ACCENT}{DIM}  the pier?{RESET}{band}{:109}{RESET}\n\
         {band}{:120}{RESET}\n{band}{:<120}{RESET}",
        "", "", "", "  Yellow"
    );
    let lines = TerminalLines::from_raw_lines(0, screen.lines());
    assert_eq!(lines.lines[2].text.len(), 122);
    assert_eq!(lines.lines[3].text.len(), 120);
    let doc = read(&screen);
    assert_eq!(doc, read(&screen.replace(ACCENT, "").replace(DIM, "")));
    assert!(!has_code(&doc, "Re:"));
    let short = format!(
        "{INTRO}\n\n{BAND}{ACCENT}↪ {DIM}Re: Where?{RESET}\n\n{BAND}  {:76}{RESET}",
        "Here"
    );
    assert_eq!(read(&short), read(&short.replace(ACCENT, "").replace(DIM, "")));
}

#[test]
fn a_submitted_title_cannot_change_style_within_the_words() {
    let styles = ["\x1b[1m", "\x1b[3m", "\x1b[4m", "\x1b[7m", "\x1b[9m", "\x1b[1;2m"];
    let split = wrapped_answer("", "", DIM).replace("↪ ", &format!("↪ {DIM}"));
    let mixed = [
        wrapped_answer("", "", DIM).replace("↪ ", &format!("↪{DIM} ")),
        wrapped_answer("", "", DIM).replace("Re:", &format!("Re:{DIM}")),
        wrapped_answer("", DIM, DIM),
        split.replace("Re:", "\x1b[31mRe:"),
        split.replace("far", "\x1b[22mfar"),
        wrapped_answer("", "", "").replace("↪ ", &format!("↪ {DIM}")),
        wrapped_answer("", DIM, ""),
        wrapped_answer("", "", DIM).replace("How far", &format!("How {DIM}far")),
        wrapped_answer("", DIM, DIM).replace("the site", "\x1b[22mthe site"),
        wrapped_answer("", DIM, DIM).replace("Re:", &format!("R{DIM}e:")),
        wrapped_answer(DIM, "\x1b[22m", DIM),
        wrapped_answer(DIM, "", ""),
        wrapped_answer("", "", DIM),
    ];
    for screen in styles.map(|s| wrapped_answer(s, "", s)).into_iter().chain(mixed) {
        // Removing the answer band forces the normal renderer for the same title.
        let fallback = screen.replace(&format!("\n{BAND}  Half"), "\n  Half");
        assert_ne!(screen, fallback);
        assert_eq!(read(&screen), read(&fallback), "{screen:?}");
    }
    let question = question("How far is it?").replace(ACCENT, &format!("{ACCENT}{DIM}"));
    assert!(has_code(&read(&question), "How"));
}
