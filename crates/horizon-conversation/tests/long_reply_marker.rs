//! A long reply that follows one conversation marker stays a conversation for
//! every reader family, up to the size of the reader input.

mod common;

use horizon_conversation::AgentKind;
use horizon_conversation::reader::{ReaderLimits, TerminalLines, read};

struct Family {
    label: &'static str,
    kind: AgentKind,
    prompt: &'static str,
    answer_start: &'static str,
    continuation_indent: &'static str,
}

const FAMILIES: [Family; 3] = [
    Family {
        label: "claude",
        kind: AgentKind::Claude,
        prompt: "❯ Describe every tide station",
        answer_start: "● Station report follows.",
        continuation_indent: "  ",
    },
    Family {
        label: "line-format (codex)",
        kind: AgentKind::Codex,
        prompt: "› Describe every tide station",
        answer_start: "• Station report follows.",
        continuation_indent: "  ",
    },
    Family {
        label: "boxed (opencode)",
        kind: AgentKind::OpenCode,
        prompt: "  ┃  Describe every tide station",
        answer_start: "     Station report follows.",
        continuation_indent: "     ",
    },
];

/// One prompt, one answer marker and `continuation_lines` lines of answer text
/// with no further marker.
fn single_marker_reply(family: &Family, continuation_lines: usize) -> Vec<String> {
    let mut lines = vec![family.prompt.to_owned(), String::new(), family.answer_start.to_owned()];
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
    // Three lines hold the prompt, the blank line and the answer marker.
    let full_input = ReaderLimits::MAX_PARSED_LINES - 3;
    for family in &FAMILIES {
        for continuation_lines in [400, 1_000, full_input] {
            assert_reply_is_a_conversation(family, continuation_lines);
        }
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
        let reply = TerminalLines::from_raw_lines(0, &single_marker_reply(family, full_input));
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
