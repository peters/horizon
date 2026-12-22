//! A neutral truecolor theme gives the live marker an explicit foreground.
use horizon_conversation::document::build;
use horizon_conversation::model::{AgentKind, BlockBody};
use horizon_conversation::reader::{AgentInputField, TerminalLine, TerminalLines, extract_agent_input_field};

const FG: &str = "224;230;241";
const BG: &str = "43;47;55";
const KEY: &str = "  ← for agents · ? for shortcuts          ⚠ 3 warnings · f2 to view";

fn screen(marker: &str, body: &str, queued: bool) -> TerminalLines {
    let pad = format!("\x1b[48;2;{BG}m{:64}\x1b[0m", "");
    let queue = if queued {
        "• Queued follow-up inputs\n  ↳ Pier seven\n  ↳ Pier seven\n  ↳ Dock nine\n    \x1b[1mshift+←\x1b[0m edit last queued message\n"
    } else {
        ""
    };
    let frame = format!(
        "\x1b[1;2;38;2;{FG};48;2;53;56;64m› \x1b[22mHarbor trips today                      \x1b[0m\n\n\
         • Working (2s • \x1b[1mesc\x1b[0m to interrupt)\n\n{queue}{pad}\n\
         {marker}{body}                              \x1b[0m\n{pad}\n  model low · ~/demo\n{KEY}"
    );
    TerminalLines::from_raw_lines(0, frame.lines())
}

fn active(body: &str, queued: bool) -> TerminalLines {
    screen(&format!("\x1b[1;38;2;{FG};48;2;{BG}m›\x1b[22m "), body, queued)
}

#[test]
fn live_rgb_prompt_keeps_the_busy_timer_outside_the_reply() {
    let input = active("\x1b[2mAsk Codex to do anything\x1b[22m", false);
    let doc = build(AgentKind::Codex, &input, None);
    assert!(doc.status.as_ref().is_some_and(|s| s.text.contains("Working")));
    assert_eq!(doc.blocks.len(), 1);
    assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &input),
        AgentInputField::Empty
    );
}

#[test]
fn live_rgb_prompt_keeps_the_draft_and_equal_queue_entries_separate() {
    let input = active("My unsent note", true);
    let doc = build(AgentKind::Codex, &input, None);
    assert_eq!(doc.queued_previews, ["Pier seven", "Pier seven", "Dock nine"]);
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &input).text(),
        Some("My unsent note")
    );
    assert_eq!(doc.blocks.len(), 1);
    assert!(doc.status.as_ref().is_some_and(|s| s.text.contains("Working")));
}

#[test]
fn live_rgb_prompt_requires_a_neutral_band_and_a_plain_space_after_the_bold_marker() {
    for marker in [
        "\x1b[1;38;2;224;230;241m›\x1b[22m ",
        "\x1b[1;38;2;224;230;241;48;2;43;47;55m› \x1b[22m",
        "\x1b[1;38;2;224;230;241;48;2;43;47;55m›\x1b[22;38;2;250;80;55m ",
        "\x1b[1;38;2;40;150;220;48;2;43;47;55m›\x1b[22m ",
        "\x1b[1;2;38;2;224;230;241;48;2;43;47;55m› \x1b[22m",
        "\x1b[38;2;224;230;241;48;2;43;47;55m› ",
    ] {
        let input = screen(marker, "Visible text", false);
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &input),
            AgentInputField::Unavailable,
            "{marker:?}"
        );
    }
}

#[test]
fn live_rgb_prompt_needs_styled_queue_controls_before_previewing_text() {
    let mut input = active("My unsent note", true);
    for line in &mut input.lines {
        if line.text.contains("edit last queued message") {
            *line = TerminalLine::from_raw(&line.text);
        }
    }
    let doc = build(AgentKind::Codex, &input, None);
    assert!(doc.queued_previews.is_empty());
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &input).text(),
        Some("My unsent note")
    );
}

#[test]
fn live_rgb_prompt_rejects_a_link_and_unshaded_quote() {
    for input in [
        active("\x1b]8;;https://example.org\x1b\\Example\x1b]8;;\x1b\\", false),
        screen("› ", "Quoted text", false),
        screen("\x1b[1;38;2;224;230;241;48;2;40;80;190m›\x1b[22m ", "Selection", false),
    ] {
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &input),
            AgentInputField::Unavailable
        );
    }
}

#[test]
fn partially_drawn_rgb_field_preserves_an_equal_submitted_turn() {
    let mut input = active("Harbor trips today", false);
    let Some(last) = input.lines.iter().rposition(|line| line.text.starts_with('›')) else {
        panic!("missing marker")
    };
    input.lines.truncate(last + 1);
    let doc = build(AgentKind::Codex, &input, None);
    assert_eq!(doc.blocks.len(), 1);
    assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
    assert_eq!(
        extract_agent_input_field(AgentKind::Codex, &input).text(),
        Some("Harbor trips today")
    );
}

/// Styles of the real 0.179.0 input box: `»` for the ultra effort and `!` for
/// a shell command.
#[test]
fn special_live_markers_are_the_input_box() {
    let ultra = format!("\x1b[1;38;2;191;144;253;48;2;{BG}m»\x1b[22;38;2;{FG}m ");
    let shell = format!("\x1b[1;38;5;9;48;2;{BG}m!\x1b[22;38;2;{FG}m ");
    for (marker, body, field) in [
        (&ultra, "\x1b[2mAsk Codex to do anything\x1b[22m", None),
        (&ultra, "Then rake the leaves", Some("Then rake the leaves")),
        (&shell, "ls garden", Some("!ls garden")),
        (&shell, "", Some("!")),
    ] {
        let mut input = screen(marker, body, false);
        if marker == &shell {
            let label = format!("{:52}\x1b[38;5;9mShell mode\x1b[0m", "");
            input.lines.push(TerminalLine::from_raw(&label));
        }
        let doc = build(AgentKind::Codex, &input, None);
        assert_eq!(doc.blocks.len(), 1, "{body:?} {:?}", doc.blocks);
        assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
        assert!(doc.status.as_ref().is_some_and(|s| s.text.contains("Working")));
        assert_eq!(extract_agent_input_field(AgentKind::Codex, &input).text(), field);
    }
}

/// Style of the real 0.179.0 input box for the max effort: the usual `›` with
/// a color of its own.
#[test]
fn a_colored_live_marker_is_the_input_box() {
    let max = format!("\x1b[1;38;2;250;185;90;48;2;{BG}m›\x1b[22;38;2;{FG}m ");
    for (body, field) in [
        ("\x1b[2mAsk Codex to do anything\x1b[22m", None),
        ("Then rake the leaves", Some("Then rake the leaves")),
    ] {
        let input = screen(&max, body, false);
        let doc = build(AgentKind::Codex, &input, None);
        assert_eq!(doc.blocks.len(), 1, "{body:?} {:?}", doc.blocks);
        assert!(matches!(doc.blocks[0].body, BlockBody::Person(_)));
        assert!(doc.status.as_ref().is_some_and(|s| s.text.contains("Working")));
        assert_eq!(extract_agent_input_field(AgentKind::Codex, &input).text(), field);
    }
}

#[test]
fn a_colored_marker_needs_the_band_and_a_plain_neutral_space() {
    for marker in [
        "\x1b[1;38;2;250;185;90m›\x1b[22;38;2;224;230;241m ",
        "\x1b[1;38;2;250;185;90;48;2;43;47;55m› \x1b[22;38;2;224;230;241m",
        "\x1b[38;2;250;185;90;48;2;43;47;55m›\x1b[38;2;224;230;241m ",
    ] {
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &screen(marker, "Visible text", false)),
            AgentInputField::Unavailable,
            "{marker:?}"
        );
    }
}

#[test]
fn special_markers_need_the_band_and_a_plain_space() {
    for marker in [
        "\x1b[1;38;2;191;144;253m»\x1b[22;39m ",
        "\x1b[1;38;2;191;144;253;48;2;43;47;55m» \x1b[22m",
        "\x1b[38;2;224;230;241;48;2;43;47;55m» ",
        "\x1b[1;38;5;9;48;2;40;80;190m!\x1b[22m ",
        "» ",
        "! ",
    ] {
        let input = screen(marker, "Visible text", false);
        assert_eq!(
            extract_agent_input_field(AgentKind::Codex, &input),
            AgentInputField::Unavailable,
            "{marker:?}"
        );
    }
}
