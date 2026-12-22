//! Waiting questions in the Codex live tail (CONV-127).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{
    AgentKind, BlockBody, BlockId, ConversationDocument, IncrementalDocumentBuilder, StatusLine,
};

const REPLY: &str = "• We can make a badge.";
const QUESTION: &str = "? Which name would you put on the small round badge for\n  the annual garden fair?";
const WORK: &str = "• Working (1m 03s • esc to interrupt)";
const QUEUE: &str = "• Queued follow-up inputs\n  ? 1 question\n    shift+← to answer";
const COMPOSER: &str = "─────────────────────\n›\n─────────────────────";
const HINT: &str = "    shift+← to answer";

fn lines(screen: &str) -> TerminalLines {
    TerminalLines::from_raw_lines(41, screen.lines())
}

fn read(screen: &str) -> ConversationDocument {
    build(AgentKind::Codex, &lines(screen), None)
}

fn waiting() -> String {
    format!("{REPLY}\n\n{QUESTION}\n\n{WORK}\n\n{QUEUE}\n{COMPOSER}")
}

fn assert_no_card(screen: &str) {
    let doc = read(screen);
    assert!(
        !doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Question(_))),
        "{screen}"
    );
}

#[test]
fn codex_queue_accepts_one_wrapped_question_and_keeps_the_reply() {
    for screen in [
        waiting(),
        waiting().replace(&format!("{WORK}\n\n"), ""),
        waiting().replace(COMPOSER, "\x1b[1m›\x1b[0m Keep this draft\n  tab to queue message"),
    ] {
        let doc = read(&screen);
        assert_eq!(doc.blocks.len(), 2, "{doc:?}");
        assert!(matches!(doc.blocks[0].body, BlockBody::Agent(_)));
        assert_eq!(doc.blocks[0], read(REPLY).blocks[0]);
        assert_eq!(doc.blocks[1].id, BlockId(43));
        let BlockBody::Question(card) = &doc.blocks[1].body else {
            panic!("expected one waiting card in {doc:?}");
        };
        assert_eq!(card.title, "The agent asks 1 question");
        assert_eq!(card.tabs.len(), 1);
        assert_eq!(
            card.tabs[0].title,
            "Which name would you put on the small round badge for the annual garden fair?"
        );
        assert_eq!(card.prompt, None);
        assert_eq!(card.options, []);
        assert!(doc.permission_prompt.is_none());
        assert!(doc.status.is_none());
        assert!(doc.validate().is_ok());
    }
}

#[test]
fn codex_queue_keeps_a_proved_live_status_with_the_card() {
    let plain = read(&waiting());
    assert!(plain.status.is_none());
    // The program writes the `esc` of the interrupt hint in bold. The card
    // stays the same, and the status tells the composer that Stop has work.
    let bold = "esc to interrupt)".replace("esc", "\x1b[1mesc\x1b[0m");
    for status in [
        WORK.replace("esc to interrupt)", &bold),
        format!(
            "{}\n\x1b[2m  └ Making room to continue.\x1b[0m",
            "◦ Compacting context (4s • esc to interrupt)".replace("esc to interrupt)", &bold)
        ),
    ] {
        let doc = read(&waiting().replace(WORK, &status));
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(doc.blocks, plain.blocks, "{status}");
        assert!(doc.permission_prompt.is_none());
        let live = doc.status.as_ref().expect("live status");
        assert!(live.is_active_work(), "{live:?}");
        assert!(live.text.ends_with("esc to interrupt)"), "{live:?}");
    }
    // A cut hint has no complete `esc to interrupt)`: no status, same card.
    let cut = read(&waiting().replace(WORK, "◦ Working (3s • \x1b[1mesc\x1b[0m to int…"));
    assert!(cut.status.is_none(), "{cut:?}");
    // Without the status row the card has no status.
    let idle = read(&waiting().replace(&format!("{WORK}\n\n"), ""));
    assert_eq!(idle.blocks, plain.blocks);
    assert!(idle.status.is_none());
}

#[test]
fn codex_queue_keeps_the_same_card_across_activity_updates() {
    let queue = QUEUE
        .replace(
            "  ? 1 question",
            "  \x1b[2m? \x1b[0m\x1b[38;2;80;160;255m1 question\x1b[0m",
        )
        .replace(HINT, "    \x1b[1mshift+←\x1b[0m\x1b[2m to answer\x1b[0m");
    let screen = waiting()
        .replace(QUESTION, &format!("{QUESTION}\n\n  • Green\n  • Blue"))
        .replace(QUEUE, &queue);
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    let expected = read(&waiting());
    for status in [
        WORK,
        "◦ Working      (2m 23s • esc to interrupt)",
        "• Checking the label (10h 13m 56s • esc to interrupt)",
        "◦ Checking the la…    (10h 13m 57s • esc to interrupt)",
        "• Checking color (RGB) (13s • esc to interrupt)",
        "◦ Prøver farger (4s • esc to interrupt)",
        WORK,
    ] {
        let input = lines(&screen.replace(WORK, status));
        let full = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert_eq!(full.blocks, expected.blocks, "{status}");
        assert!(full.status.is_none() && full.permission_prompt.is_none());
        previous = Some(full);
    }
}

#[test]
fn codex_queue_matches_a_cut_hint_in_display_columns() {
    let status = "◦ Checking 表格 (3s • esc to int…";
    let screen = waiting().replace(WORK, status);
    // Each of the two ideographs occupies two columns.
    let width = status.chars().count() + 2;
    let with_rule = |cols| {
        let rule = "─".repeat(cols);
        screen.replace(COMPOSER, &format!("{rule}\n›\n{rule}"))
    };
    assert_eq!(read(&with_rule(width)).blocks, read(&waiting()).blocks);
    assert_no_card(&with_rule(width - 2));
    assert_no_card(&with_rule(width + 1));
}

#[test]
fn codex_queue_requires_a_complete_status_and_preview() {
    for row in [
        "•  (2s • esc to interrupt)",
        "• ... (2s • esc to interrupt)",
        "• Another reply",
        "• Checking names (2s)",
        "• Checking names (1m 70s • esc to interrupt)",
        "• Checking names (2s • esc to interrupt) twice",
        "• Checking names (2s • esc to in…",
        "  ◦ Checking names (2s • esc to interrupt)",
        "• Checking names\t(2s • esc to interrupt)",
        "• \x1b]8;;https://example.com\x1b\\Checking names\x1b]8;;\x1b\\ (2s • esc to interrupt)",
        "\x1b[32m•\x1b[0m \x1b[1mRan\x1b[0m \x1b[36mexample\x1b[0m (2s • esc to interrupt)",
        "› Checking names (2s • esc to interrupt)",
    ] {
        assert_no_card(&waiting().replace(WORK, row));
    }
    // An indented solid bullet can be the last choice in the preview.
    let choice = waiting().replace(WORK, "  • Checking names (2s • esc to interrupt)");
    assert_eq!(read(&choice).blocks, read(&waiting()).blocks);
    let status = "• Checking names (2s • esc to interrupt)";
    let screen = waiting().replace(WORK, status);
    assert_no_card(&screen.replace(QUESTION, "• An earlier reply"));
    assert_no_card(&screen.replace(HINT, "    shift+← to edit"));
    assert_no_card(&screen.replace(REPLY, "• ~~~text"));
}

#[test]
fn codex_queue_requires_the_complete_live_group() {
    for (before, after) in [
        (COMPOSER, ""),
        (COMPOSER, "  ? for shortcuts"),
        (COMPOSER, "› A new message"),
        (HINT, "    shift+← to answer later"),
        (HINT, "   shift+← to answer"),
        (HINT, "    shift+← edit last queued message"),
        (HINT, "    shift+← to answer\n  ↳ Another request"),
        (HINT, "    shift+← to answer\n• More text"),
        ("• Queued follow-up inputs", "  • Queued follow-up inputs"),
        ("1 question", "1 questions"),
        ("1 question", "0 questions"),
        ("1 question", "2 questions"),
        ("1 question", "18446744073709551616 questions"),
        ("1 question", "1 question · soon"),
        ("1 question", "1 question · 2s hidden"),
        (QUESTION, "  ? Just a quote"),
        (QUESTION, "? "),
        (QUESTION, "? First?\n\n? Second?"),
        (WORK, "• Working (in the garden)"),
    ] {
        assert_no_card(&waiting().replace(before, after));
    }
    for kind in [AgentKind::Agy, AgentKind::Grok, AgentKind::Claude] {
        let doc = build(kind, &lines(&waiting()), None);
        assert!(!doc.blocks.iter().any(|b| matches!(b.body, BlockBody::Question(_))));
    }
    let incomplete = read(&waiting().replace(HINT, "    shift+←"));
    let text = format!("{:?}", incomplete.blocks);
    assert!(
        text.contains("Queued follow-up inputs") && text.contains("Working"),
        "{text}"
    );
}

#[test]
fn codex_queue_does_not_cross_a_turn_fence_tool_or_limit() {
    for intro in [
        "",
        "• ```text\n\n",
        "• Called list()\n  └ Sample output\n\n",
        "• Earlier reply\n\n? A question from an older turn?\n\n› Next turn\n\n",
    ] {
        let preview = if intro.contains("Next turn") { "" } else { QUESTION };
        assert_no_card(&format!("{intro}{preview}\n\n{WORK}\n\n{QUEUE}\n{COMPOSER}"));
    }
    let quoted = waiting().replace(REPLY, "• ```text");
    assert!(format!("{:?}", read(&quoted).blocks).contains("Queued follow-up inputs"));
    assert_no_card(&waiting().replace(WORK, "› Next turn"));
    assert_no_card(&waiting().replace(WORK, "• Another reply"));
    assert_no_card(&waiting().replace(QUESTION, &format!("? A long question\n{}", "  more\n".repeat(80))));
    assert_no_card(&waiting().replace(QUEUE, "• Queued follow-up inputs\n  1 of 2\n  enter submit"));
    let old = format!("{REPLY}\n\n{QUESTION}\n\n› Next turn\n\n{WORK}\n\n{QUEUE}\n{COMPOSER}");
    let doc = read(&old);
    assert!(format!("{:?}", doc.blocks).contains("annual garden fair"));

    // When the 80-row tail window starts on the blank separator after an extra
    // question preview, the start of the group cannot be proved.
    let pad = "  wrapped continuation\n".repeat(72);
    let boundary = format!("{REPLY}\n\n? Extra question?\n\n? Final question?\n{pad}\n{WORK}\n\n{QUEUE}\n{COMPOSER}");
    assert_no_card(&boundary);
}

#[test]
fn codex_queue_after_a_tool_result_needs_the_program_question_color() {
    let tool = "• Called list()\n  └ Sample output";
    let colored = QUESTION
        .replacen("? Which", "\x1b[38;2;99;168;248m? Which", 1)
        .replacen("for\n", "for\x1b[0m\n", 1);
    let doc = read(&format!("{tool}\n\n{colored}\n\n{WORK}\n\n{QUEUE}\n{COMPOSER}"));
    assert_eq!(doc.validate(), Ok(()));
    let (card, earlier) = doc.blocks.split_last().expect("card");
    assert!(matches!(card.body, BlockBody::Question(_)), "{doc:?}");
    assert_eq!(earlier, read(&format!("{tool}\n{COMPOSER}")).blocks);
    assert!(doc.status.is_none());
    // Plain, partly colored or linked rows can be the tool's own output.
    for row in [
        QUESTION.to_owned(),
        colored.replacen("? Which", "\x1b[0m? Which", 1),
        colored.replacen(" name", "\x1b[0m name", 1),
        colored.replacen(
            "\x1b[38;2;99;168;248m",
            "\x1b[38;2;99;168;248m\x1b]8;;https://example.test\x1b\\",
            1,
        ),
    ] {
        assert_no_card(&format!("{tool}\n\n{row}\n\n{WORK}\n\n{QUEUE}\n{COMPOSER}"));
    }
}

// The counter and shortcut can outlive the preview after live activity.
// In that case the terminal owns the question, choices and all input.
const STATUS: &str = "◦ Checking colors    (9s • \x1b[1mesc\x1b[0m to interrupt)";
const STYLED: &str =
    "• Queued follow-up inputs\n  ? \x1b[38;2;99;168;248m1 question\x1b[0m\n    \x1b[1mshift+←\x1b[0m to answer";
const SUMMARY: &str = "\x1b[2m    ▸ 3 tool calls · Ran ls\x1b[0m";

fn no_preview(before: &str) -> String {
    format!("{before}\n\n{STATUS}\n\n{STYLED}\n{COMPOSER}")
}

#[test]
fn codex_queue_points_to_terminal_when_only_the_live_controls_remain() {
    for prior in [
        REPLY.to_owned(),
        format!("{REPLY}\n{SUMMARY}"),
        format!("{REPLY}\n\n{QUESTION}\n\n{SUMMARY}"),
        format!("{REPLY}\n\n\x1b[2m    ▸ Ran ls\x1b[0m"),
        // Codex 0.178 keeps the last tool result right above the status.
        "• Called list()\n  └ These are the last lines.".to_owned(),
    ] {
        let baseline = read(&format!("{prior}\n{COMPOSER}"));
        for screen in [
            no_preview(&prior),
            no_preview(&prior).replace("1 question", "2 questions · 20s"),
        ] {
            let doc = read(&screen);
            assert_eq!(doc.validate(), Ok(()));
            assert!(doc.permission_prompt.is_none());
            let (last, earlier) = doc.blocks.split_last().expect("card");
            assert_eq!(earlier, baseline.blocks, "{doc:?}");
            // The notice leaves the input field alone.
            let count = if screen.contains("2 questions") { 2 } else { 1 };
            assert_eq!(last.body, BlockBody::QuestionsWaiting(count), "{doc:?}");
            // The proved status row stays the status, so Stop and Escape
            // keep their usual path. Codex 0.178 shows `? for shortcuts`
            // below the field also while it works.
            let working = |status: Option<&StatusLine>| {
                status.is_some_and(|s| s.text == "Checking colors    (9s • esc to interrupt)" && s.is_active_work())
            };
            assert!(working(doc.status.as_ref()), "{doc:?}");
            for footer in ["  ← for agents · esc to interrupt", "  ← for agents · ? for shortcuts"] {
                let other = read(&format!("{screen}\n{footer}"));
                assert_eq!(other.blocks, doc.blocks);
                assert!(other.status.is_some_and(|s| s.is_active_work()));
            }
        }
    }
}

#[test]
fn codex_queue_keeps_partial_or_quoted_controls_as_text() {
    let source = no_preview(REPLY);
    for changed in [
        source.replace(STATUS, WORK),
        source.replace(STYLED, QUEUE),
        source.replace("\x1b[1mshift", "shift"),
        source.replace("\x1b[1mesc", "esc"),
        source.replace("\x1b[38;2;99;168;248m", ""),
        source.replace("1 question", "0 questions"),
        source.replace("1 question", "1 questions"),
        source.replace("shift+←", "shift+→"),
        source.replace("shift+←", "\x1b]8;;https://example.org\x07shift+←\x1b]8;;\x07"),
        source.replace("inputs", "inputs and messages"),
        source.replace("to interrupt", "to pause"),
        source.replace(COMPOSER, ""),
        source.replace(REPLY, "• ~~~"),
        source.replace(REPLY, "• Old reply\n\n? First?\n\n? Second?"),
        source
            .replace(REPLY, "• Old reply\n\n? First?\n\n  • Red")
            .replace("1 question", "2 questions"),
    ] {
        assert_no_card(&changed);
        assert!(!read(&changed).blocks.iter().any(|b| b.body.is_divider()));
    }
    let quoted = read(&source.replace(REPLY, "• ~~~"));
    assert!(format!("{:?}", quoted.blocks).contains("Queued follow-up inputs"));
}

#[test]
fn codex_queue_rechecks_the_preview_after_a_live_redraw() {
    use horizon_conversation::QuestionCardForm;
    let history = "› Hello\n\n• Welcome.\n\n".repeat(36);
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut prev = None;
    let complete = no_preview(&format!("{REPLY}\n\n{QUESTION}"));
    for (suffix, expected) in [
        (complete.clone(), Some(QuestionCardForm::Queued)),
        (no_preview(REPLY), None),
        (no_preview(REPLY).replace(STYLED, QUEUE), None),
        (no_preview(&format!("{REPLY}\n{SUMMARY}")), None),
        (complete, Some(QuestionCardForm::Queued)),
        (format!("{REPLY}\n{COMPOSER}"), None),
    ] {
        let input = lines(&format!("{history}{suffix}"));
        let doc = build(AgentKind::Codex, &input, prev.as_ref());
        assert_eq!(builder.build(&input), &doc);
        let form = doc.blocks.last().and_then(|b| match &b.body {
            BlockBody::Question(card) => Some(QuestionCardForm::from_question(card)),
            _ => None,
        });
        assert_eq!(form, expected);
        prev = Some(doc);
    }
}

#[test]
fn codex_queue_updates_match_a_full_read() {
    let history = "› Hello\n\n• Welcome.\n\n".repeat(42);
    let preview = format!("{QUESTION}{}", "\n  wrapped continuation".repeat(14));
    let long = waiting()
        .replace(QUESTION, &[preview.as_str(); 3].join("\n\n"))
        .replace("1 question", "3 questions");
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut prev = None;
    for (suffix, card) in [
        (long.replace(HINT, ""), false),
        (long.clone(), true),
        (long.replace("3 questions", "3 questions · 7s"), true),
        (long, true),
        (waiting().replace(HINT, ""), false),
        (waiting(), true),
        (waiting().replace("1 question", "1 question · 8s"), true),
        (waiting(), true),
        (format!("{REPLY}\n\n• Finished.\n{COMPOSER}"), false),
    ] {
        let input = lines(&format!("{history}{suffix}"));
        let full = build(AgentKind::Codex, &input, prev.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert_eq!(
            matches!(full.blocks.last().map(|b| &b.body), Some(BlockBody::Question(_))),
            card
        );
        prev = Some(full);
    }
}

#[test]
fn codex_queue_tracks_three_wrapped_questions_across_spinner_frames() {
    // At 28 columns each question takes five rows in the live program.
    let previews = [
        "? Which background color\n  will be easiest to see on\n  the badges from the other\n  side of a busy garden in\n  the afternoon sunshine?\n\n  • Yellow\n  • Blue\n  • White",
        "? Which shape should we\n  place above the volunteer\n  names so the friends at\n  the entrance can find the\n  right table first?\n\n  • Star\n  • Arrow\n  • Moon",
        "? Which type size should we\n  print so that the newest\n  members of the garden club\n  can easily read the names\n  from far away?\n\n  • Large\n  • Medium\n  • Small",
    ];
    let prompt = "› Help us design a new\n  badge for the volunteers.\n\n";
    let rule = "─".repeat(28);
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for (status, timer) in [
        ("• Working (3s • esc to interrupt)", ""),
        ("◦ Working (14s • esc to interrupt)", " · 19s"),
        ("• Working (30s • esc to int…", " · 3s"),
        ("◦ Working (31s • esc to int…", " · 2s"),
        ("◦ Working (1m 01s • esc to interrupt)", ""),
    ] {
        let screen = format!(
            "{prompt}{REPLY}\n\n{}\n\n{status}\n\n• Queued follow-up inputs\n  ? 3 questions{timer}\n{HINT}\n{rule}\n›\n{rule}",
            previews.join("\n\n")
        );
        let long = screen.replace("  • ", "  • A longer label for a\n    volunteer who prefers\n    ");
        assert!(long.lines().count() > 40);
        let input = lines(&screen);
        let full = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert_eq!(full.blocks.len(), 3, "{status}: {full:?}");
        let BlockBody::Question(card) = &full.blocks[2].body else {
            panic!("missing waiting card at {status}");
        };
        assert_eq!(card.title, "The agent asks 3 questions");
        assert_eq!(card.tabs.len(), 3);
        assert!(matches!(&read(&long).blocks.last().expect("last").body, BlockBody::Question(q) if q == card));
        for (tab, preview) in card.tabs.iter().zip(previews) {
            assert_eq!(
                tab.title,
                preview[2..].split("\n\n").next().unwrap_or("").replace("\n  ", " ")
            );
        }
        // A true-color program colors the two indented queue rows. The
        // layout pass otherwise marks these short rows as a code block.
        let styled = screen
            .replace("  ? 3 questions", "  \x1b[38;2;80;160;255m? 3 questions\x1b[0m")
            .replace(
                HINT,
                "    \x1b[38;2;185;186;192mshift+←\x1b[38;2;120;129;138m to answer\x1b[0m",
            );
        let styled = read(&styled);
        assert!(
            matches!(&styled.blocks.last().expect("last").body, BlockBody::Question(q) if q == card),
            "lost the styled queue at {status}"
        );
        assert!(full.status.is_none() && full.permission_prompt.is_none());
        assert_eq!(full.blocks[1], read(&format!("{prompt}{REPLY}")).blocks[1]);
        assert_no_card(
            &screen
                .replace("esc to int…", "esc to in…")
                .replace("esc to interrupt)", "esc to int…x"),
        );
        previous = Some(full);
    }
}

#[test]
fn codex_queue_rejects_malformed_waiting_cards() {
    use horizon_conversation::QuestionCardForm;
    let doc = read(&waiting());
    let BlockBody::Question(card) = &doc.blocks.last().expect("waiting card").body else {
        panic!("missing card");
    };
    let mut invalid = card.clone();
    invalid.title = "The agent asks 01 question".to_owned();
    assert_eq!(QuestionCardForm::from_question(&invalid), QuestionCardForm::Fallback);
    for prompt in ["1 second", "00s remaining", "3s remaining\nAnswer", "+2s remaining"] {
        let mut invalid = card.clone();
        invalid.prompt = Some(prompt.to_owned());
        assert_eq!(QuestionCardForm::from_question(&invalid), QuestionCardForm::Fallback);
    }
    let mut answered = card.clone();
    answered.tabs[0].answered = true;
    assert_eq!(QuestionCardForm::from_question(&answered), QuestionCardForm::Fallback);
}

/// Codex 0.179.0 asked at once, so only the person's message stands above the
/// first preview, with more than one blank row between them.
#[test]
fn a_question_directly_after_the_message_gives_the_notice() {
    let screen = include_str!("fixtures/codex-0-179-0-queue-after-message.txt");
    let doc = build(
        AgentKind::Codex,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    );
    assert_eq!(doc.validate(), Ok(()));
    let [.., person, question] = doc.blocks.as_slice() else {
        panic!("{doc:?}");
    };
    assert!(matches!(person.body, BlockBody::Person(_)), "{doc:?}");
    let BlockBody::Question(question) = &question.body else {
        panic!("{doc:?}");
    };
    assert_eq!(question.title, "The agent asks 1 question");
    assert_eq!(question.tabs[0].title, "Which color?");
}

/// Codex 0.179.0 leaves a blank row between choices that need several rows.
#[test]
fn choices_of_several_rows_give_the_notice() {
    let screen = include_str!("fixtures/codex-0-179-0-queue-long-60-columns.txt");
    let doc = build(
        AgentKind::Codex,
        &TerminalLines::from_raw_lines(0, screen.lines()),
        None,
    );
    assert_eq!(doc.validate(), Ok(()));
    let Some(BlockBody::Question(question)) = doc.blocks.last().map(|block| &block.body) else {
        panic!("{doc:?}");
    };
    assert_eq!(
        question.tabs[0].title,
        "Which plan should we follow for the synthetic migration of the example data set?"
    );
    assert!(!format!("{:?}", &doc.blocks[..doc.blocks.len() - 1]).contains("two migration methods"));
}
