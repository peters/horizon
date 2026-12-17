//! Live program controls stay separate from the reply (CONV-141).

use horizon_conversation::document::build;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::{AgentKind, BlockBody, ConversationDocument, IncrementalDocumentBuilder, Node};

const PERSON: &str = "\x1b[1;2m› \x1b[0mCheck the tide chart";
const ANSWER: &str = "• The chart is ready.";
const COMPOSER: &str = "────────────────────────────────────────\n›\n────────────────────────────────────────";
const STATUS: &str = "• Compacting context (6s • esc to interrupt)";
const DETAIL: &str = "\x1b[2m  └ Making room to continue.\x1b[0m";
const NEXT: &str = "\x1b[2m• \x1b[0mMessages to be submitted after next tool call\x1b[2m (press \x1b[0;1mesc\x1b[0;2m to interrupt and send immediately)\x1b[0m";
const LATER: &str = "\x1b[2m• \x1b[0mMessages to be submitted at end of turn";
const PENDING: &str = "\x1b[2m  ↳ Include the reef.\x1b[0m";
const ACTIVITY: &str = "\x1b[2m    ▸ 10 tool calls · Called read_chart\x1b[0m";

fn screen(tail: &str) -> String {
    format!("{PERSON}\n\n{ANSWER}\n\n{tail}\n\n{COMPOSER}")
}

fn read(text: &str) -> ConversationDocument {
    build(AgentKind::Codex, &TerminalLines::from_raw_lines(0, text.lines()), None)
}

fn replies(doc: &ConversationDocument) -> String {
    doc.blocks
        .iter()
        .filter_map(|block| match &block.body {
            BlockBody::Agent(nodes) => Some(format!("{nodes:?}")),
            _ => None,
        })
        .collect()
}

const LIVE: &str = "• Checking labels (4s • esc to interrupt)";
const TIP: &str = "  └ Tip: Start a message with / to autocomplete slash commands.";

const TIMER: &str = "• Working (4m 20s • esc to interrupt)";
const DIM_TIP: &str = "\x1b[2m  └ Tip: Press ? for shortcuts.\x1b[0m";

#[test]
fn a_redraw_before_the_input_box_keeps_two_answers_and_one_timer() {
    let turns = "\x1b[1;2m› \x1b[0mNår er neste avgang?\n\n• Jeg sjekker rutetabellen.\n\n\
                 \x1b[2m    ▸ \x1b[0m3 tool calls\n\n• Båten går klokken 10.00 og er tilbake klokken 13.00.\n\n";
    let expected = read(&format!("{turns}{TIMER}"));
    let mut previous = None;
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    for below in ["", COMPOSER, ""] {
        let frame = format!("{turns}{TIMER}\n{DIM_TIP}\n\n{below}");
        let rows = frame.lines().chain(std::iter::repeat("")).take(42);
        let input = TerminalLines::from_raw_lines_cols(0, 120, rows);
        let doc = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(builder.build(&input), &doc);
        let count = doc
            .blocks
            .iter()
            .filter(|b| matches!(b.body, BlockBody::Agent(_)))
            .count();
        assert_eq!(count, 2, "{:?}", replies(&doc));
        assert_eq!(doc.blocks, expected.blocks);
        assert_eq!(doc.status.as_ref().map(|s| s.text.as_str()), TIMER.strip_prefix("• "));
        assert!(doc.permission_prompt.is_none());
        assert_eq!(doc.queued_previews, Vec::<String>::new());
        previous = Some(doc);
    }
}

#[test]
fn a_redraw_before_the_input_box_keeps_compaction_out_of_replies() {
    let turns = format!("{PERSON}\n\n{ANSWER}\n\n");
    let expected = read(&screen(&format!("{STATUS}\n{DETAIL}")));
    for tip in [String::new(), format!("\n{DIM_TIP}"), format!("\n\n{DIM_TIP}")] {
        let frame = format!("{turns}{STATUS}\n{DETAIL}{tip}");
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
        for field in ["", COMPOSER, ""] {
            let text = format!("{frame}\n\n{field}");
            let rows = TerminalLines::from_raw_lines(0, text.lines());
            assert_eq!(build(AgentKind::Codex, &rows, None), expected, "{text:?}");
            assert_eq!(builder.build(&rows), &expected);
        }
        for example in [
            frame.replace("6s", "soon"),
            frame.replace("interrupt)", "interru…"),
            frame.replace(DETAIL, "  └ Making room to continue."),
            frame.replace(STATUS, &format!("  ~~~text\n\n{STATUS}")),
            frame.replace(DETAIL, &format!("\x1b[44m{DETAIL}")),
            format!("{frame}\n  Another line."),
        ] {
            let doc = read(&example);
            assert!(replies(&doc).contains("Making room"), "{example:?}");
            assert!(doc.status.is_none(), "{example:?}");
        }
    }
}

#[test]
fn incomplete_activity_evidence_keeps_the_tip_and_examples() {
    let tail = format!("{TIMER}\n{DIM_TIP}");
    let linked = |s: &str| format!("\x1b]8;;https://example.org\x07{s}\x1b]8;;\x07");
    for text in [
        tail.replace(DIM_TIP, TIP),
        tail.replace("Press", "\x1b[0mPress"),
        tail.replace(TIMER, &format!("\x1b[44m{TIMER}\x1b[0m")),
        tail.replace(DIM_TIP, &format!("\x1b[44m{DIM_TIP}")),
        tail.replace(DIM_TIP, &format!("\n{DIM_TIP}")),
        tail.replace("4m 20s", "4m 70s"),
        tail.replace("4m 20", &"1".repeat(300)),
        tail.replace("Working", "Ran ferry"),
        tail.replace("Working", "Example"),
        tail.replace("interrupt)", "interru…"),
        tail.replace(TIMER, &linked(TIMER)),
        tail.replace(DIM_TIP, &linked(DIM_TIP)),
        tail.replace(TIMER, &format!("  > {TIMER}")),
        format!("  This is an example.\n{tail}"),
        format!("{tail}\n\x1b[2m    41\x1b[0m"),
        format!("  ~~~text\n\n{tail}"),
        format!("• Ran ferry\n  └ output\n  {tail}"),
        format!("{tail}\n  Another line."),
        format!("{tail}\n  ? for shortcuts"),
        format!("{tail}\n\n• An answer."),
        format!("{tail}\n\n\x1b[2mWorked for 3s\x1b[0m"),
    ] {
        let doc = read(&format!("{PERSON}\n\n{ANSWER}\n\n{text}"));
        assert!(format!("{:?}", doc.blocks).contains("Tip:"), "{text:?}");
        assert!(doc.status.is_none(), "{text:?}");
    }
}

#[test]
fn keep_a_live_tip_with_the_status_outside_the_reply() {
    for status in [
        LIVE,
        "◦ Working   (1m 03s • esc to interrupt)",
        "• Working (40m 10s • esc to interrupt)",
    ] {
        let baseline = read(&screen(status));
        assert_eq!(baseline.blocks.len(), 2);
        for tip in [
            TIP.to_owned(),
            format!("\x1b[2m{TIP}\x1b[0m"),
            "\x1b[2m  └ Tip: Start a message with / to\x1b[0m\n\x1b[2m    autocomplete slash commands.\x1b[0m"
                .to_owned(),
        ] {
            let doc = read(&screen(&format!("{status}\n{tip}")));
            assert_eq!(doc, baseline);
        }
    }
}

#[test]
fn keep_tips_in_output_examples_and_ordinary_messages() {
    for body in [
        TIP.to_owned(),
        format!("• A label (4s)\n{TIP}"),
        format!("• An example (soon • esc to interrupt)\n{TIP}"),
        format!("{LIVE}\n\n{TIP}"),
        format!("{LIVE}\n{TIP}\n  Keep this line."),
        format!("{LIVE}\n{TIP}\n{ACTIVITY}"),
        format!("{LIVE}\n{TIP}\n\x1b[2m    > A quotation\x1b[0m"),
        format!("{LIVE}\n{TIP}\n\x1b[2m    ### Heading\x1b[0m"),
        format!("{LIVE}\n{TIP}\n\n• The next answer."),
        format!("{LIVE}\n\x1b]8;;https://example.org\x07{TIP}\x1b]8;;\x07"),
        format!("  ~~~text\n{LIVE}\n{TIP}"),
    ] {
        let doc = read(&screen(&body));
        assert!(replies(&doc).contains("Tip:"), "{body}: {doc:?}");
    }
    for output in [
        format!("• Ran chart\n  └ output\n  {LIVE}\n{TIP}"),
        format!("• Ran chart (4s • esc to interrupt)\n{TIP}"),
        format!("  > {LIVE}\n  > {TIP}"),
        "• Ran chart\n  └ Tip: read this before using the chart.".to_owned(),
    ] {
        let doc = read(&screen(&output));
        assert!(format!("{:?}", doc.blocks).contains("Tip:"), "{output}: {doc:?}");
    }
    let no_composer = read(&format!("{PERSON}\n{ANSWER}\n\n{LIVE}\n{TIP}"));
    assert!(replies(&no_composer).contains("Tip:"));
}

const LEFT: &str = "                                    \x1b[32m65% left\x1b[0m ·";
const USED: &str = "  \x1b[32m35\x1b[0m";
const GHOST: &str = "› \x1b[38;2;156;155;153mAsk Codex anything\x1b[0m";

fn partial_footer() -> String {
    format!("{PERSON}\n\n{ANSWER}\n\n{LIVE}\n{TIP}\n\n{GHOST}\n{LEFT}\n{USED}")
}

#[test]
fn a_redraw_with_a_partial_status_bar_keeps_the_same_reply() {
    let baseline = read(&screen(LIVE));
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for frame in [
        screen(LIVE),
        partial_footer(),
        partial_footer().replace(GHOST, "  Ask Codex to do anything\n"),
        partial_footer().replace(TIP, "").replace("\n\n\n", "\n\n"),
        partial_footer().replace(
            USED,
            "  \x1b[32m35% used\x1b[0m · Fast · No changes\n  ← for agents · ? for shortcuts",
        ),
        partial_footer()
            .replace("65% left", "81% left")
            .replace("35", "19")
            .replace(TIP, "  └ Tip: Use /archive to archive the current session.")
            .replace(GHOST, "  Ask Codex to do anything\n"),
        screen(&format!("{LIVE}\n{TIP}")),
    ] {
        let input = TerminalLines::from_raw_lines(0, frame.lines());
        let doc = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(builder.build(&input), &doc);
        assert_eq!(doc.blocks, baseline.blocks, "{frame:?}");
        assert_eq!(doc.status, baseline.status);
        previous = Some(doc);
    }
}

fn redrawn_digits(a: &str, b: &str) -> String {
    partial_footer()
        .replace(LIVE, "• Working (12h 09m 14s • esc to interrupt)")
        .replace(GHOST, "  Ask Codex to do anything\n")
        .replace("65% left\x1b[0m ·", &format!("{a}\x1b[0m"))
        .replace("35", b)
}

#[test]
fn only_the_live_chromatic_counter_pair_can_lose_both_labels() {
    let baseline = read(&screen("• Working (12h 09m 14s • esc to interrupt)"));
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for frame in [
        redrawn_digits("41", "59"),
        redrawn_digits("2", "8"),
        redrawn_digits("11", "89"),
        redrawn_digits("11", "89").replace(TIP, "\x1b[2m  └ Tip: Use /help for commands.\x1b[0m"),
    ] {
        let input = TerminalLines::from_raw_lines(0, frame.lines());
        let doc = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(builder.build(&input), &doc);
        assert_eq!(doc.blocks, baseline.blocks, "{frame:?}");
        assert_eq!(doc.status, baseline.status);
        previous = Some(doc);
    }
}

#[test]
fn blank_rows_below_partial_counters_do_not_move_activity_into_the_reply() {
    let baseline = read(&screen("• Working (12h 09m 14s • esc to interrupt)"));
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for (height, padding) in [(40, ""), (41, ""), (42, "\x1b[48;5;235m  \x1b[0m"), (120, ""), (24, "")] {
        for (left, used) in [("41", "59"), ("2", "8"), ("11", "89")] {
            let frame = redrawn_digits(left, used);
            let rows = frame
                .lines()
                .chain(std::iter::repeat(""))
                .take(height - 1)
                .chain([padding]);
            let input = TerminalLines::from_raw_lines_cols(0, 120, rows);
            let full = build(AgentKind::Codex, &input, previous.as_ref());
            assert_eq!(builder.build(&input), &full);
            assert_eq!(full.blocks, baseline.blocks, "height {height}");
            assert_eq!(full.status, baseline.status);
            assert!(full.permission_prompt.is_none() && full.queued_previews.is_empty());
            previous = Some(full);
        }
    }
}

#[test]
fn trailing_content_beyond_the_counter_window_keeps_the_example_visible() {
    let example = redrawn_digits("41", "59");
    for last in [
        "• A later reply.",
        COMPOSER,
        "\x1b]8;;https://example.invalid/\x07  \x1b]8;;\x07",
    ] {
        let frame = format!("{example}{}{last}", "\n".repeat(48));
        let doc = read(&frame);
        assert!(replies(&doc).contains("Tip:"), "{last:?}");
        assert!(doc.status.is_none());
    }
}

// A snapshot encodes the continuing style separately on each physical row.
const WRAPPED: &str = "  └ Tip: \x1b[34mUse the route map to start\x1b[0m\n\x1b[34m    from the pier.\x1b[0m";

fn wrapped_tip_frame() -> String {
    redrawn_digits("11", "89")
        .replace(ANSWER, "• First tide.\n\n• Second tide.")
        .replace(
            "Working (12h 09m 14s • esc",
            "\x1b[34mWorking\x1b[0m (14h 42m 50s • \x1b[1mesc\x1b[0m",
        )
        .replace("\x1b[32m", "\x1b[34m")
        .replace(TIP, WRAPPED)
}

#[test]
fn wrapped_tip_matches_the_partial_counters_and_keeps_both_answers() {
    let split = wrapped_tip_frame();
    let single = split.replace("\x1b[0m\n\x1b[34m    ", " ");
    let expected = read(&single);
    let reply_count = expected
        .blocks
        .iter()
        .filter(|b| matches!(b.body, BlockBody::Agent(_)))
        .count();
    assert_eq!(reply_count, 2);
    let text = replies(&expected);
    assert!(text.contains("First tide.") && text.contains("Second tide."));
    assert!(!text.contains("Tip:") && !text.contains("Working"));
    assert_eq!(
        expected.status.as_ref().map(|s| s.text.as_str()),
        Some("Working (14h 42m 50s • esc to interrupt)")
    );
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let mut previous = None;
    for frame in [
        single.clone(),
        split.clone(),
        split.replace("from the pier.", "from the\x1b[0m\n    \x1b[34mpier."),
        split.replace("11", "2").replace("89", "8"),
        split
            .replace("11", "81% left")
            .replace("89", "19")
            .replace("left\x1b[0m", "left\x1b[0m ·"),
        split.replace("from the pier.", "/map for the ferry."),
        split.replace("\x1b[34m", "\x1b[38;2;43;141;205m"),
        split.replace("\x1b[34m    ", "\x1b[2m    "),
        single,
    ] {
        let input = TerminalLines::from_raw_lines_cols(0, 120, frame.lines().chain(std::iter::repeat("")).take(42));
        let doc = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(builder.build(&input), &doc);
        assert_eq!(doc.blocks, expected.blocks, "{frame:?}");
        assert_eq!(doc.status, expected.status);
        previous = Some(doc);
    }
}

#[test]
fn wrapped_tip_stays_visible_without_the_complete_colored_tail() {
    let split = wrapped_tip_frame();
    for frame in [
        split.replace("\x1b[34mUse", "\x1b[35mUse"),
        split.replace("\x1b[34m    ", "\x1b[35m    "),
        split.replace("route", "\x1b[0mroute\x1b[34m"),
        split.replace("pier", "\x1b[35mpier"),
        split.replace("from", "\x1b]8;;https://example.org\x07from\x1b]8;;\x07"),
        split.replace("map", "\x1b]8;;https://example.org\x07map\x1b]8;;\x07"),
        split.replace("89", "88"),
        split
            .replace("\x1b[34m11", "\x1b[35m11")
            .replace("\x1b[34m89", "\x1b[35m89"),
        split.replace("\x1b[34m", "\x1b[37m"),
        split.replace(
            "the pier.",
            "the\x1b[0m\n\x1b[34m    ferry\x1b[0m\n\x1b[34m    to the\x1b[0m\n\x1b[34m    pier.",
        ),
        split.replace("\x1b[34m89", "\x1b[35m89"),
        split.replace("to interrupt)", "to interru…"),
        split.replace("\n\n  Ask", "\n  Ask"),
        split.replace("  Ask Codex to do anything", "  Ask about the ferry"),
        split.replace("Second tide.", "~~~text"),
        split.replace("Second tide.\n\n", "Second tide.\n"),
        split.replace("  └ Tip: ", "\x1b[45m  └ Tip: "),
        split.replace("  └ Tip: ", "  > └ Tip: "),
        split.replace("    from", "    > from"),
        split.replace("    from", "    • from"),
        format!("{split}\n\n• Another reply."),
        split.split("\n\n  Ask").next().unwrap_or_default().to_owned(),
        split.replace("\n\n  Ask Codex to do anything\n\n", "\n\n"),
    ] {
        let doc = read(&frame);
        let text = format!("{:?}", doc.blocks);
        assert!(
            text.contains("Tip:") && text.contains("from") && text.contains("pier"),
            "{frame:?}: {text}"
        );
        assert!(doc.status.is_none(), "{frame:?}");
    }
}

#[test]
fn preserve_numbers_without_corresponding_live_controls() {
    let pair = redrawn_digits("11", "89");
    for (frame, right) in [
        (redrawn_digits("11", "88"), "88"),
        (redrawn_digits("1", "89"), "89"),
        (redrawn_digits("2", "7"), "7"),
        (pair.replace(TIP, "").replace("\n\n\n", "\n\n"), "89"),
        (pair.replace(ANSWER, "• ~~~"), "89"),
        (pair.replace("Ask Codex to do anything", "Ask about the tide"), "89"),
        (pair.replace("  \x1b[32m89", "  \x1b[34m89"), "89"),
        (pair.replace("  \x1b[32m89", "  89"), "89"),
        (pair.replace("  \x1b[32m89", "  \x1b[32m89 lines"), "89"),
        (
            pair.replace(
                "  \x1b[32m89",
                "  \x1b[32m\x1b]8;;https://example.org\x0789\x1b]8;;\x07",
            ),
            "89",
        ),
        (pair.replace("                                    ", "  "), "89"),
        (pair.replace("12h 09m 14s", "soon"), "89"),
        (format!("{pair}\n  Another line."), "89"),
    ] {
        let doc = read(&frame);
        let content = format!("{:?}", doc.blocks);
        assert!(content.contains(right), "{frame:?}");
    }
}

#[test]
fn a_tip_after_the_compaction_detail_has_no_separate_code_block() {
    let active = format!("{STATUS}\n{DETAIL}");
    let baseline = read(&screen(&active));
    for gap in ["\n", "\n\n"] {
        let tail = format!("{active}{gap}{TIP}");
        let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
        for ending in [String::new(), format!("\n\n{NEXT}\n{PENDING}")] {
            let frame = screen(&format!("{tail}{ending}"));
            let input = TerminalLines::from_raw_lines(0, frame.lines());
            let mut expected = baseline.clone();
            if !ending.is_empty() {
                expected.queued_previews.push("Include the reef.".into());
            }
            let doc = read(&frame);
            assert_eq!(doc.validate(), Ok(()));
            assert_eq!(doc, expected);
            if !ending.is_empty() {
                expected.revision += 1;
            }
            assert_eq!(builder.build(&input), &expected);
        }
        for example in [
            tail.replace(DETAIL, "  └ Making room to continue."),
            tail.replace("6s", "soon"),
            tail.replace("Making room to continue.", "Output goes here."),
            tail.replace(TIP, &format!("{TIP}\n  Another line.")),
            format!("  ~~~\n{tail}"),
        ] {
            assert!(replies(&read(&screen(&example))).contains("Tip:"), "{example:?}");
        }
    }
}

#[test]
fn fragments_alone_cannot_hide_a_message() {
    for frame in [
        partial_footer().replace(ANSWER, "• ~~~"),
        partial_footer().replace(LIVE, "• An ordinary answer."),
        partial_footer().replace("65% left", "12% left"),
        partial_footer().replace(LEFT, "  65% left ·"),
        partial_footer().replace(USED, "  35"),
        partial_footer().replace(USED, "  \x1b[32m35 stars\x1b[0m"),
        partial_footer().replace(USED, "  \x1b[32m35\x1b[0m\n  Another row."),
        partial_footer().replace(GHOST, "  A user message"),
        partial_footer().replace(USED, "  \x1b[32m035\x1b[0m"),
        partial_footer().replace(USED, "  \x1b[33m35\x1b[0m"),
        partial_footer().replace(USED, "  \x1b[32m+35\x1b[0m"),
        partial_footer().replace(GHOST, "  Ask Codex anything else"),
        partial_footer().replace(LEFT, "                   \x1b[32m165% left\x1b[0m ·"),
        partial_footer().replace(GHOST, "  Ask Codex anything\n\n\n"),
        partial_footer().replace("65% left", "65% left\n  └ Tip: more"),
        partial_footer().replace(TIP, &format!("{TIP}\n  Here is the rest.")),
        partial_footer().replace("35", "\x1b]8;;https://example.org\x0735\x1b]8;;\x07"),
    ] {
        let doc = read(&frame);
        let counter = ["165% left", "12% left", "65% left"]
            .into_iter()
            .find(|&part| frame.contains(part))
            .expect("fixture contains a percentage");
        assert!(format!("{:?}", doc.blocks).contains(counter), "{doc:?}");
    }
}

#[test]
fn live_compaction_and_pending_input_stay_out_of_replies() {
    let baseline = read(&screen(""));
    assert_eq!(baseline.blocks.len(), 2);
    for status in [STATUS, "• Compacting context (6s • esc to i…"] {
        for preview in [
            String::new(),
            format!("\n\n{NEXT}\n{PENDING}"),
            format!("\n\n{LATER}\n{PENDING}"),
            format!("\n\n{NEXT}\n{PENDING}\n\n{LATER}\n{PENDING}"),
            format!(
                "\n\n{}\n{PENDING}\n\x1b[2m    and the beach.\x1b[0m\n{PENDING}",
                NEXT.replace("after next", "after\n  next")
            ),
        ] {
            let doc = read(&screen(&format!("{status}\n{DETAIL}{preview}")));
            assert_eq!(doc.blocks, baseline.blocks, "{doc:#?}");
            assert!(
                doc.status
                    .as_ref()
                    .is_some_and(|s| s.text.starts_with("Compacting context"))
            );
        }
    }
}

#[test]
fn hide_only_a_proved_pending_section_and_keep_the_normal_working_state() {
    let waiting = format!("{NEXT}\n{PENDING}");
    let baseline = read(&screen(""));
    assert_eq!(read(&screen(&waiting)).blocks, baseline.blocks);
    let work = "• Working (4s • esc to interrupt)";
    let mut pending = read(&screen(&format!("{work}\n\n{waiting}")));
    assert_eq!(std::mem::take(&mut pending.queued_previews), ["Include the reef."]);
    assert_eq!(pending, read(&screen(work)));
    for other in [
        format!("{NEXT}\n  ↳ Include the reef."),
        format!("{NEXT}\n{PENDING}\n  A printed example."),
        format!("{waiting}\n\n• The next answer."),
        format!("  {NEXT}\n{PENDING}"),
        format!("•• Invalid\n\x1b[2m• \x1b[0mMessages to be submitted at end of turn soon\n{PENDING}"),
        format!("  \x60\x60\x60text\n{waiting}"),
    ] {
        let doc = read(&screen(&other));
        assert!(replies(&doc).contains("reef"), "{doc:#?}");
        assert!(doc.queued_previews.is_empty());
    }
    let no_composer = read(&format!("{PERSON}\n{ANSWER}\n\n{waiting}"));
    assert!(replies(&no_composer).contains("reef"));
    assert!(no_composer.queued_previews.is_empty());
    let other_details = read(&screen(&format!("{STATUS}\n  └ Keep this reply.")));
    assert!(replies(&other_details).contains("Keep this reply."));
}

#[test]
fn pending_previews_replace_in_order_without_changing_the_answer() {
    let repeated = "Include the reef.";
    let other = "Check the sand.";
    let last = PENDING.replace(repeated, other);
    let history = "› Show a chart\n\n• The sea is calm.\n\n".repeat(45);
    let mut previous = None;
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let both = format!("\n\n{NEXT}\n{PENDING}\n{PENDING}\n\n{LATER}\n{last}");
    let baseline = read(&format!("{history}{}", screen(LIVE)));
    let mut held = None;
    for (queue, expected, revision) in [
        (both.clone(), vec![repeated, repeated, other], 1),
        (both, vec![repeated, repeated, other], 1),
        (
            format!("\n\n{NEXT}\n{PENDING}\n\n{LATER}\n{last}"),
            vec![repeated, other],
            2,
        ),
        (format!("\n\n{LATER}\n{last}"), vec![other], 3),
        (String::new(), vec![], 4),
    ] {
        let text = format!("{history}{}", screen(&format!("{LIVE}\n{TIP}{queue}")));
        let input = TerminalLines::from_raw_lines(0, text.lines());
        let full = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        assert_eq!(full.queued_previews, expected);
        assert_eq!(full.revision, revision);
        assert_eq!(full.blocks, baseline.blocks);
        assert_eq!(full.status, baseline.status);
        assert_eq!(full.agent_sent_files, baseline.agent_sent_files);
        assert!(full.permission_prompt.is_none());
        held.get_or_insert_with(|| full.clone());
        previous = Some(full);
    }
    assert_eq!(
        held.expect("first snapshot").queued_previews,
        [repeated, repeated, other]
    );
}

const QUEUE_STATUS: &str = "◦ Checking routes (9s • \x1b[1mesc\x1b[0m to interrupt)";
const QUEUE_HEADER: &str = "• Queued follow-up inputs";
const EDIT: &str = "    \x1b[1mshift+←\x1b[0m edit last queued message";
const PIERS: &str = "  ↳ Blue pier\n  ↳ West harbour";

fn editing_queue(previews: &str) -> String {
    format!("{QUEUE_HEADER}\n{previews}\n{EDIT}\n")
}

#[test]
fn pending_previews_follow_edits_above_the_input_field() {
    let history = "› Show a chart\n\n• The sea is calm.\n\n".repeat(45);
    let head = format!("{history}{ANSWER}\n\n{QUEUE_STATUS}\n\n");
    let baseline = read(&format!("{head}{COMPOSER}"));
    let mut previous = None;
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let current = format!("{LATER}\n\x1b[2m  ↳ Blue pier\x1b[0m\n\x1b[2m  ↳ West harbour\x1b[0m\n\n");
    let both = ["Blue pier", "West harbour"];
    for (queue, expected, revision) in [
        (editing_queue(PIERS), both.to_vec(), 1),
        (current, both.to_vec(), 1),
        (editing_queue(PIERS), both.to_vec(), 1),
        (
            editing_queue(&format!("{PIERS}\n  ↳ Blue pier")),
            vec!["Blue pier", "West harbour", "Blue pier"],
            2,
        ),
        (editing_queue("  ↳ Blue pier"), vec!["Blue pier"], 3),
        (String::new(), vec![], 4),
    ] {
        let frame = format!("{head}{queue}{COMPOSER}\n  ← for agents · esc to interrupt");
        let input = TerminalLines::from_raw_lines(0, frame.lines());
        let doc = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(doc.validate(), Ok(()));
        assert_eq!(builder.build(&input), &doc);
        assert_eq!(doc.queued_previews, expected);
        assert_eq!(doc.blocks, baseline.blocks);
        assert_eq!(doc.status, baseline.status);
        assert_eq!(doc.revision, revision);
        assert!(doc.permission_prompt.is_none());
        previous = Some(doc);
    }
}

#[test]
fn pending_previews_follow_both_edit_shortcuts_without_losing_repeats() {
    let timer = "• Working \x1b[2m(4s • \x1b[0;1mesc\x1b[0;2m to interrupt)\x1b[0m";
    let header = "\x1b[2m• \x1b[0mQueued follow-up inputs";
    let head = format!("{PERSON}\n\n{ANSWER}\n\n{timer}\n\n");
    let baseline = read(&format!("{head}{COMPOSER}"));
    let mut previous = None;
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    let messages = ["Blue pier", "Blue pier", "West harbour"];
    for (count, revision) in [(1, 1), (2, 2), (3, 3), (0, 4)] {
        let entries = messages[..count]
            .iter()
            .map(|s| format!("\x1b[2m  ↳ \x1b[3m{s}\x1b[0m"))
            .collect::<Vec<_>>()
            .join("\n");
        for shortcut in ["⇧←", "shift+←"] {
            let frame = if count == 0 {
                format!("{head}{COMPOSER}")
            } else {
                let edit = format!("    \x1b[1m{shortcut}\x1b[0;2m edit last queued message\x1b[0m");
                format!("{head}{header}\n{entries}\n{edit}\n{COMPOSER}")
            };
            let rows = frame.lines().chain(std::iter::repeat("")).take(42);
            let input = TerminalLines::from_raw_lines_cols(0, 120, rows);
            let doc = build(AgentKind::Codex, &input, previous.as_ref());
            assert_eq!(doc.validate(), Ok(()));
            assert_eq!(builder.build(&input), &doc);
            assert_eq!(doc.queued_previews, messages[..count], "{shortcut}");
            assert_eq!(doc.revision, revision);
            assert_eq!(doc.blocks, baseline.blocks);
            assert_eq!(doc.status, baseline.status);
            assert!(doc.permission_prompt.is_none());
            previous = Some(doc);
        }
    }
}

#[test]
fn pending_previews_keep_editable_message_text_inert_and_bounded() {
    let line = format!(
        "  ↳ {}\n  ↳ Turn\u{202e}left\u{2028}now\n  ↳ Photo.png",
        "🌊".repeat(300)
    );
    let frame = format!("{ANSWER}\n\n{QUEUE_STATUS}\n\n{}{COMPOSER}", editing_queue(&line));
    let doc = read(&frame);
    assert_eq!(doc.validate(), Ok(()));
    assert_eq!(doc.queued_previews.len(), 3);
    assert!(doc.queued_previews[0].ends_with('…'));
    assert!(doc.queued_previews[0].len() <= 1_024);
    assert_eq!(doc.queued_previews[1], "Turn\\u{202E}left now");
    assert_eq!(doc.queued_previews[2], "Photo.png");
    let baseline = read(&format!("{ANSWER}\n\n{QUEUE_STATUS}\n\n{COMPOSER}"));
    assert_eq!(doc.blocks, baseline.blocks);
    assert_eq!(doc.status, baseline.status);
}

#[test]
fn pending_previews_require_the_complete_edit_controls_and_live_input() {
    let frame = format!("{ANSWER}\n\n{QUEUE_STATUS}\n\n{}{COMPOSER}", editing_queue(PIERS));
    assert_eq!(read(&frame).queued_previews, ["Blue pier", "West harbour"]);
    for other in [
        frame.replace(EDIT, "    shift+← edit last queued message"),
        frame.replace(EDIT, "    \x1b[1mshift+←\x1b[0m to answer"),
        frame.replace(EDIT, "    ⇧← edit last queued message"),
        frame.replace(EDIT, "    ⇧\x1b[1m←\x1b[0m edit last queued message"),
        frame.replace("shift+←", "⇧+←"),
        frame.replace(EDIT, "    \x1b[1;34m⇧←\x1b[0m edit last queued message"),
        frame.replace(EDIT, "   \x1b[1m⇧←\x1b[0m edit last queued message"),
        frame.replace(EDIT, "    \x1b[1m⇧←\x1b[0m to answer"),
        frame.replace(EDIT, ""),
        frame.replace(EDIT, "    \x1b[1;34mshift+←\x1b[0m edit last queued message"),
        frame.replace("edit last queued message", "edit last queued message later"),
        frame.replace(QUEUE_STATUS, "• An ordinary answer."),
        frame.replace("\x1b[1mesc\x1b[0m", "esc"),
        frame.replace("9s", "soon"),
        frame.replace(QUEUE_HEADER, "  • Queued follow-up inputs"),
        frame.replace(PIERS, "  ? 1 question"),
        frame.replace(PIERS, "  ↳ "),
        frame.replace(PIERS, &"  ↳ Blue pier\n".repeat(40)),
        frame.replace(PIERS, "  ↳ Blue pier\n  Other text"),
        frame.replace("West harbour", "\x1b]8;;https://example.invalid\x07Pier\x1b]8;;\x07"),
        frame.replace(ANSWER, "• ~~~"),
        frame.replace(COMPOSER, ""),
        frame.replace(COMPOSER, &format!("  An unrelated row\n{COMPOSER}")),
    ] {
        let doc = read(&other);
        assert_eq!(doc.queued_previews, Vec::<String>::new(), "{other:?}");
        assert!(doc.permission_prompt.is_none());
    }
}

#[test]
fn pending_previews_keep_wrapped_words_and_fit_one_line_each() {
    let wrapped = format!("{PENDING}\n\x1b[2m    Add the beach.\x1b[0m");
    let long = PENDING.replace("Include the reef.", &"🌊".repeat(300));
    let untrusted = PENDING.replace("Include the reef.", "Turn\u{202e}left\u{2028}now\u{2029}please");
    let text = screen(&format!("{STATUS}\n{DETAIL}\n\n{NEXT}\n{wrapped}\n{long}\n{untrusted}"));
    let doc = read(&text);
    assert_eq!(doc.queued_previews.len(), 3);
    assert_eq!(doc.queued_previews[0], "Include the reef. Add the beach.");
    assert!(doc.queued_previews[1].ends_with('…'));
    assert!(doc.queued_previews[1].len() <= 1_024);
    assert_eq!(doc.queued_previews[2], "Turn\\u{202E}left now please");
    assert_eq!(doc.blocks, read(&screen("")).blocks);
    assert!(doc.status.is_some());
}

#[test]
fn a_folded_group_is_one_summary_without_invented_calls() {
    for (row, label) in [
        (ACTIVITY, "10 tool calls · Called read_chart · Earlier calls hidden"),
        (
            "\x1b[2m    ▸ 4 tool calls · Ran first\u{2028}second\x1b[0m",
            "4 tool calls · Details unavailable",
        ),
        (
            "\x1b[2m    ▸ 4 tool calls · Ran first\u{2029}second\x1b[0m",
            "4 tool calls · Details unavailable",
        ),
        (
            "\x1b[2m    ▸ 14 tool calls · Ran sea-chart --format json\x1b[0m",
            "14 tool calls · Ran sea-chart --format json · Earlier calls hidden",
        ),
        (
            "\x1b[2m    ⌕ 3 tool calls · Searched for maps\x1b[0m",
            "3 tool calls · Searched for maps · Earlier calls hidden",
        ),
        (
            "\x1b[2m    ▸ Ran 2 commands\x1b[0m",
            "Ran 2 commands · Details unavailable",
        ),
        (
            "\x1b[2m    ▸ Explored files · ran 1 command\x1b[0m",
            "Explored files · ran 1 command · Details unavailable",
        ),
    ] {
        let doc = read(&screen(&format!("{row}\n\n• Take the morning boat.")));
        assert_eq!(doc.blocks.len(), 4, "{doc:#?}");
        assert_eq!(doc.blocks[2].body, BlockBody::Divider(label.into()));
        assert!(matches!(doc.blocks[3].body, BlockBody::Agent(_)));
        assert!(!replies(&doc).contains("tool calls"));
    }
    let single = read(&screen("\x1b[2m    ▸ Ran tides --today\x1b[0m"));
    assert!(
        matches!(&single.blocks[2].body, BlockBody::ToolRun(calls) if calls.len() == 1 && calls[0].argument == "tides --today")
    );
}

#[test]
fn repeated_folded_counts_keep_their_own_visible_action_and_position() {
    let first = "\x1b[2m    ▸ 6 tool calls · Ran printf sunrise · east\x1b[0m";
    let next = "\x1b[2m    ⌕ 6 tool calls · Searched for maps\x1b[0m";
    let doc = read(&screen(&format!("{first}\n\n• The next reply.\n\n{next}")));
    assert_eq!(doc.blocks.len(), 5);
    assert_eq!(
        doc.blocks[2].body,
        BlockBody::Divider("6 tool calls · Ran printf sunrise · east · Earlier calls hidden".into())
    );
    assert!(matches!(doc.blocks[3].body, BlockBody::Agent(_)));
    assert_eq!(
        doc.blocks[4].body,
        BlockBody::Divider("6 tool calls · Searched for maps · Earlier calls hidden".into())
    );
    assert_ne!(doc.blocks[2].id, doc.blocks[4].id);
    assert!(replies(&doc).contains("The next reply."));
    let only = read(&screen("\x1b[2m    ▸ 6 tool calls\x1b[0m"));
    assert_eq!(
        only.blocks[2].body,
        BlockBody::Divider("6 tool calls · Details unavailable".into())
    );
}

#[test]
fn a_long_activity_is_clipped_at_a_character_boundary_and_marked() {
    let text = format!("\x1b[2m    ▸ 7 tool calls · Ran {}end\x1b[0m", "ø🐋".repeat(220));
    let doc = read(&screen(&text));
    let BlockBody::Divider(label) = &doc.blocks[2].body else {
        panic!("expected a divider")
    };
    assert!(label.starts_with("7 tool calls · Ran ø🐋"));
    assert!(label.ends_with("… · Earlier calls hidden"));
    assert!(label.len() <= horizon_conversation::reader::ReaderLimits::MAX_STATUS_BYTES);
    assert!(!label.contains('\u{fffd}'));
}

#[test]
fn keep_control_examples_in_text_code_and_tool_results() {
    for example in [
        "    ▸ 10 tool calls · Called read_chart".to_owned(),
        ACTIVITY.replace("    ▸", "  ▸"),
        ACTIVITY.replace("10 tool", "0 tool"),
        ACTIVITY.replace("10 tool", "99999999999999999999999 tool"),
        ACTIVITY.replace("10 tool", "1 tool"),
        ACTIVITY.replace("10 tool calls ·", "10 tool calls or"),
        ACTIVITY.replace(
            "read_chart",
            "\x1b]8;;https://example.org/chart\x1b\\read_chart\x1b]8;;\x1b\\",
        ),
        format!("  \x60\x60\x60text\n{ACTIVITY}\n  \x60\x60\x60"),
    ] {
        let doc = read(&screen(&example));
        assert!(replies(&doc).contains("read_chart"), "{doc:#?}");
    }
    let tool = read(&screen(&format!("• Ran chart\n  └ output\n{ACTIVITY}")));
    assert!(!tool.blocks.iter().any(|b| matches!(b.body, BlockBody::Divider(_))));
    assert!(format!("{:?}", tool.blocks).contains("read_chart"));
}

#[test]
fn a_short_sentence_followed_by_two_links_is_text() {
    let link = |id: &str| format!("\x1b]8;;https://example.org/{id}\x1b\\\x1b[34m{id}\x1b[0m\x1b]8;;\x1b\\");
    for marker in ["• ", "  "] {
        for lead in ["\x1b[32mKartet\x1b[0m er klart.", "\x1b[32mKartet er klart.\x1b[0m"] {
            let row = format!("{marker}{lead} {} · {}", link("Åpne"), link("Detaljer"));
            let doc = read(&screen(&row));
            let text = replies(&doc);
            assert!(!doc.blocks.iter().any(|block| matches!(&block.body, BlockBody::Agent(nodes) if nodes.iter().any(|n| matches!(n, Node::Code { .. })))), "{doc:#?}");
            for expected in [
                "Kartet",
                "klart.",
                "https://example.org/Åpne",
                "https://example.org/Detaljer",
            ] {
                assert!(text.contains(expected), "{text}");
            }
        }
    }
}

#[test]
fn live_widgets_use_the_same_blocks_after_an_incremental_redraw() {
    let history = "› Show a chart\n\n• The sea is calm.\n\n".repeat(45);
    let mut previous = None;
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    for tail in [
        ACTIVITY.to_owned(),
        format!("{ACTIVITY}\n\n{STATUS}\n{DETAIL}"),
        format!("{ACTIVITY}\n\n{STATUS}\n{DETAIL}\n\n{NEXT}\n{PENDING}"),
        format!("{ACTIVITY}\n\n{STATUS}\n{DETAIL}\n\n{NEXT}\n{PENDING}\n{PENDING}"),
        "• The next chart is ready.".to_owned(),
    ] {
        let text = format!("{history}{}", screen(&tail));
        let input = TerminalLines::from_raw_lines(0, text.lines());
        let full = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        previous = Some(full);
    }
}

#[test]
fn action_colors_do_not_turn_commands_or_a_fence_into_links() {
    let actions = "\x1b[34mOpen chart\x1b[0m · \x1b[34mSee details\x1b[0m";
    let prose = format!("  \x1b[32mChart ready.\x1b[0m {actions}");
    let doc = read(&screen(&prose));
    assert!(!replies(&doc).contains("Code {"), "{doc:#?}");
    for example in [
        format!("  \x1b[32mlet ready = run();\x1b[0m {actions}"),
        format!("  \x60\x60\x60text\n{prose}\n  \x60\x60\x60"),
    ] {
        let doc = read(&screen(&example));
        assert!(replies(&doc).contains("Code {"), "{doc:#?}");
    }
}

#[test]
fn keep_every_letter_across_inline_style_updates_and_tail_changes() {
    let source = "Du trenger ikke vente på svar fra havna nå. Båten er på vei til øya.";
    let mut previous = None;
    let mut builder = IncrementalDocumentBuilder::new(AgentKind::Codex);
    for (offset, _) in source.char_indices() {
        let (before, after) = source.split_at(offset);
        let text = format!(
            "{PERSON}\n\n• {before}\x1b[1m{after}\x1b[0m\n\n{ACTIVITY}\n\n{STATUS}\n{DETAIL}\n\n{NEXT}\n{PENDING}\n{COMPOSER}"
        );
        let input = TerminalLines::from_raw_lines(0, text.lines());
        let full = build(AgentKind::Codex, &input, previous.as_ref());
        assert_eq!(builder.build(&input), &full);
        let BlockBody::Agent(nodes) = &full.blocks[1].body else {
            panic!("expected a reply")
        };
        let [Node::Paragraph(runs)] = nodes.as_slice() else {
            panic!("expected a paragraph")
        };
        assert_eq!(runs.iter().map(|run| run.text.as_str()).collect::<String>(), source);
        previous = Some(full);
    }
}

#[test]
fn the_replay_keeps_the_count_and_two_links_in_order() {
    let source = include_str!("../../../scripts/conversation-smoke/fixtures/terminal-activity.txt");
    let doc = read(&source.replace("\\x1b", "\x1b"));
    assert_eq!(doc.blocks.len(), 4, "{doc:#?}");
    assert_eq!(doc.queued_previews, ["Include the beach."]);
    assert_eq!(
        doc.blocks[2].body,
        BlockBody::Divider("10 tool calls · Called read_chart · Earlier calls hidden".into())
    );
    assert!(
        doc.status
            .as_ref()
            .is_some_and(|s| s.text.starts_with("Compacting context"))
    );
    let text = replies(&doc);
    for expected in [
        "walk to the reef.",
        "Chart ready.",
        "https://example.org/chart",
        "https://example.org/tides",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    for absent in [
        "read_chart",
        "Code {",
        "Compacting",
        "Making room",
        "submitted",
        "beach",
    ] {
        assert!(!text.contains(absent), "{text}");
    }
}

// Synthetic input in the real 0.177.4 terminal at 120 and 37 columns.
// The excerpts start at the status. Reset the style at each row boundary.
#[test]
fn recorded_compaction_with_pending_input_at_two_widths() {
    let title = "\x1b[1m\x1b[38;2;128;128;128m•\x1b[0m \x1b[2mCompacting context\x1b[0m";
    let hint = "\x1b[0;1mesc\x1b[0;2m to ";
    let preview = "\x1b[2m  ↳ Look at the tides.\x1b[0m";
    let prompt = "\x1b[1m›\x1b[0m \x1b[2mAsk a question\x1b[0m";
    for (width, elapsed, suffix, heading) in [
        (120, "3s", "interrupt)", LATER.to_owned()),
        (37, "20s", "i…", LATER.replace("of turn", "of\n\x1b[2m  \x1b[0mturn")),
    ] {
        let rule = "─".repeat(width);
        let status = format!("{title} \x1b[2m({elapsed} • {hint}{suffix}\x1b[0m");
        let text =
            format!("{PERSON}\n\n{ANSWER}\n\n{status}\n{DETAIL}\n\n{heading}\n{preview}\n{rule}\n{prompt}\n{rule}");
        let doc = read(&text);
        assert_eq!(doc.blocks, read(&screen("")).blocks, "{doc:#?}");
        assert_eq!(doc.queued_previews, ["Look at the tides."]);
        assert_eq!(
            doc.status.map(|s| s.text),
            Some(format!("Compacting context ({elapsed} • esc to {suffix}"))
        );
    }
}
