//! A long reply that follows one conversation marker stays a conversation for
//! every reader family, up to the size of the reader input.

mod common;

use horizon_conversation::reader::{ReaderLimits, TerminalLines, read};
use horizon_conversation::{AgentKind, BlockBody, IncrementalDocumentBuilder};

struct Family {
    label: &'static str,
    kind: AgentKind,
    prompt: [&'static str; 2],
    answer_start: &'static str,
    continuation_indent: &'static str,
}

const FAMILIES: [Family; 3] = [
    Family {
        label: "claude",
        kind: AgentKind::Claude,
        prompt: ["❯ Describe every tide station", ""],
        answer_start: "● Station report follows.",
        continuation_indent: "  ",
    },
    Family {
        label: "line-format (codex)",
        kind: AgentKind::Codex,
        prompt: ["› Describe every tide station", ""],
        answer_start: "• Station report follows.",
        continuation_indent: "  ",
    },
    Family {
        label: "bands (pi)",
        kind: AgentKind::Pi,
        prompt: [
            "\x1b[48;5;236m Describe every tide station \x1b[0m",
            "\x1b[48;5;236m                             \x1b[0m",
        ],
        answer_start: " Station report follows.",
        continuation_indent: " ",
    },
];

/// One prompt, one answer marker and `continuation_lines` lines of answer text
/// with no further marker.
fn single_marker_reply(family: &Family, continuation_lines: usize) -> Vec<String> {
    let [prompt, below_prompt] = family.prompt;
    let mut lines = [prompt, below_prompt, family.answer_start].map(str::to_owned).to_vec();
    for idx in 0..continuation_lines {
        lines.push(format!(
            "{}Station {idx:04} reports a nominal water level.",
            family.continuation_indent
        ));
    }
    lines
}

fn assert_reply_is_a_conversation(family: &Family, continuation_lines: usize) {
    let lines = single_marker_reply(family, continuation_lines);
    let doc = read(family.kind, &TerminalLines::from_raw_lines(0, &lines));
    assert!(
        doc.has_conversation_form,
        "{}: one marker followed by {continuation_lines} continuation lines must stay a conversation",
        family.label
    );
    assert!(
        !doc.blocks.is_empty(),
        "{}: the reply with {continuation_lines} continuation lines must give blocks",
        family.label
    );
}

#[test]
fn reply_at_the_former_200_line_boundary_stays_a_conversation() {
    for family in &FAMILIES {
        for continuation_lines in [196, 197, 198, 199, 200, 201, 250] {
            assert_reply_is_a_conversation(family, continuation_lines);
        }
    }
}

#[test]
fn reply_of_400_and_of_the_full_reader_input_stays_a_conversation() {
    // Three lines hold the two rows of the prompt and the answer marker.
    let full_input = ReaderLimits::MAX_PARSED_LINES - 3;
    for family in &FAMILIES {
        for continuation_lines in [400, 1_000, full_input] {
            assert_reply_is_a_conversation(family, continuation_lines);
        }
    }
}

#[test]
fn reply_longer_than_the_reader_input_continues_for_each_reader_family() {
    // Line of the answer marker: the two rows of the prompt are before it.
    const MARKER_LINE: u64 = 2;
    for family in &FAMILIES {
        let lines = single_marker_reply(family, ReaderLimits::MAX_PARSED_LINES + 600);
        let mut builder = IncrementalDocumentBuilder::new(family.kind);
        let mut end = 3;
        while end <= lines.len() {
            let doc = builder.build(&TerminalLines::from_raw_lines(0, &lines[..end]));
            assert!(
                doc.has_conversation_form,
                "{}: the reply must stay a conversation at {end} lines",
                family.label
            );
            let reply = doc
                .blocks
                .iter()
                .find(|block| matches!(block.body, BlockBody::Agent(_)));
            assert_eq!(
                reply.map(|block| block.id.line()),
                Some(MARKER_LINE),
                "{}: the reply must keep the id of its marker at {end} lines",
                family.label
            );
            end += 40;
        }
        assert_eq!(builder.continued_reply(), Some(MARKER_LINE), "{}", family.label);
        let stateless = read(family.kind, &TerminalLines::from_raw_lines(0, &lines));
        assert!(
            !stateless.has_conversation_form,
            "{}: a reader with no memory finds no marker in this input",
            family.label
        );
    }
}

#[test]
fn start_screen_without_a_marker_has_no_conversation_form() {
    for family in &FAMILIES {
        let lines: Vec<String> = (0..300)
            .map(|idx| format!("{}Start screen line {idx:04}", family.continuation_indent))
            .collect();
        let doc = read(family.kind, &TerminalLines::from_raw_lines(0, &lines));
        assert!(
            !doc.has_conversation_form,
            "{}: text without a marker must not become a conversation",
            family.label
        );
    }
}

#[test]
fn full_input_single_marker_and_no_marker_passes_meet_timing_budget() {
    let (profile, budget_ms) = if cfg!(debug_assertions) {
        ("test-profile", 100u128)
    } else {
        ("release", 5u128)
    };
    let full_input = ReaderLimits::MAX_PARSED_LINES - 3;
    for family in &FAMILIES {
        let reply = TerminalLines::from_raw_lines(0, single_marker_reply(family, full_input));
        let no_marker_lines: Vec<String> = (0..ReaderLimits::MAX_PARSED_LINES)
            .map(|idx| format!("{}Start screen line {idx:04}", family.continuation_indent))
            .collect();
        let no_marker = TerminalLines::from_raw_lines(0, &no_marker_lines);
        for (case, input, expect_form) in [("single-marker", &reply, true), ("no-marker", &no_marker, false)] {
            let warmup = read(family.kind, input);
            assert_eq!(warmup.has_conversation_form, expect_form, "{} {case}", family.label);
            let (elapsed, _doc) = common::best_of(common::TIMING_SAMPLES, || read(family.kind, input));
            eprintln!(
                "reader 2000-line {} {case} pass (best of {}): {:.2} ms",
                family.label,
                common::TIMING_SAMPLES,
                elapsed.as_secs_f64() * 1000.0
            );
            assert!(
                elapsed.as_millis() < budget_ms,
                "2000-line {} {case} pass took {elapsed:?}, exceeding {budget_ms} ms {profile} budget",
                family.label
            );
        }
    }
}
