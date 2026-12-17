//! The mode is a label on a complete live field. It is never a list of choices.

use horizon_conversation::AgentKind;
use horizon_conversation::reader::TerminalLines;
use horizon_conversation::reader::input_field::{
    AgentInputField, AgentModeLabel, extract_agent_controls, extract_agent_input_field,
};

const HINT: &str = "\x1b[38;2;153;153;153m";
const AUTO: &str = "\x1b[38;2;255;193;7m⏵⏵ auto mode on";
const MANUAL: &str = "\x1b[38;2;153;153;153m⏸ manual mode on";
const PLAN: &str = "\x1b[38;2;72;150;140m⏸ plan mode on";
const CYCLE: &str = " (shift+tab to cycle)";
const STOP: &str = " · esc to interrupt";
const CURSOR: &str = "\x1b[7m \x1b[0m";

fn frame(label: &str, hint: &str, body: &str) -> String {
    let border = format!("\x1b[38;2;136;136;136m{}\x1b[0m", "─".repeat(80));
    format!(
        "❯ Check the tide.\n\n⏺ It is low.\n\n{border}\n{HINT}❯\u{a0}\x1b[0m{body}\n{border}\n  {label}{HINT}{hint}\x1b[0m"
    )
}

fn observe(frame: &str, screen_start: usize) -> Option<AgentModeLabel> {
    let lines = TerminalLines::from_raw_lines_cols(107, 80, frame.lines());
    let controls = extract_agent_controls(AgentKind::Claude, &lines, screen_start);
    assert_eq!(
        controls.input_field,
        extract_agent_input_field(AgentKind::Claude, &lines)
    );
    controls.mode_label
}

#[test]
fn the_label_and_the_input_are_independent() {
    for (name, hint, expected) in [
        (AUTO, CYCLE, AgentModeLabel::Auto),
        (AUTO, STOP, AgentModeLabel::Auto),
        (AUTO, " (shift+tab to cycle) · ? for shortcuts", AgentModeLabel::Auto),
        (PLAN, " (shift+tab to cycle) · esc to interrupt", AgentModeLabel::Plan),
        (MANUAL, STOP, AgentModeLabel::Manual),
        (PLAN, CYCLE, AgentModeLabel::Plan),
        (MANUAL, " · ? for shortcuts", AgentModeLabel::Manual),
    ] {
        for body in [
            CURSOR.to_owned(),
            format!("Unsent note{CURSOR}"),
            "\x1b[7mP\x1b[0;2mress up to edit queued messages\x1b[0m".to_owned(),
        ] {
            let frame = frame(name, hint, &body);
            assert_eq!(observe(&frame, 4), Some(expected));
            assert_eq!(observe(&format!("{frame}\n\n\n"), 0), Some(expected));
            let light = frame
                .replace("136;136;136", "138;138;138")
                .replace("153;153;153", "102;102;102")
                .replace("255;193;7", "150;108;30")
                .replace("72;150;140", "0;102;102");
            assert_eq!(observe(&light, 0), Some(expected));
            let input = TerminalLines::from_raw_lines(0, frame.lines());
            let field = extract_agent_controls(AgentKind::Claude, &input, 0).input_field;
            if body.starts_with("Unsent") {
                assert_eq!(field.text(), Some("Unsent note"));
            } else {
                assert_eq!(field, AgentInputField::Empty);
            }
        }
    }
}

#[test]
fn a_history_row_or_an_old_control_never_supplies_a_mode() {
    let prior = frame(AUTO, CYCLE, CURSOR);
    for start in [5, 6, 7, 8, usize::MAX] {
        assert_eq!(observe(&prior, start), None);
    }
    for tail in [
        "⏺ More.",
        "   ⏸ manual mode on",
        "❯\u{a0}",
        "──────────",
        "  ",
        "  > A quote",
    ] {
        assert_eq!(observe(&format!("{prior}\n{tail}"), 0), None);
    }
    let next = frame(PLAN, CYCLE, CURSOR);
    assert_eq!(observe(&format!("{prior}\n{next}"), 0), Some(AgentModeLabel::Plan));
    let partial = next.replace(CYCLE, " (shift+tab to cyc…");
    assert_eq!(observe(&format!("{prior}\n{partial}"), 0), None);
}

#[test]
fn only_complete_controls_with_the_right_style_supply_a_label() {
    let known = frame(AUTO, CYCLE, CURSOR);
    let closed = known.replace("⏺ It is low.", "⏺ ~~~text\n  This is a sample.\n  ~~~");
    assert_eq!(observe(&closed, 0), Some(AgentModeLabel::Auto));
    for example in [
        known.replace(CYCLE, ""),
        known.replace(CYCLE, " · ? for shortcuts"),
        known.replace("❯ Check the tide.\n\n⏺ It is low.", "❯ ~~~text"),
        known.replace("❯ Check the tide.\n\n⏺ It is low.", "❯\u{a0}```text"),
        known.replace(CYCLE, " (shift+tab to choose)"),
        known.replace(AUTO, "⏵⏵ auto mode on"),
        known.replace("auto mode on", "auto mode off"),
        known.replace("auto mode on", "full access"),
        known.replace(AUTO, MANUAL),
        known.replace("auto mode on", "auto \x1b[1mmode on"),
        known.replace("auto mode on", "auto \x1b[39mmode on"),
        known.replace(HINT, "\x1b[38;2;102;102;102m"),
        known.replace("136;136;136", "136;136;120"),
        known.replacen('─', " ", 1),
        known.replace(CURSOR, ""),
        known.replace(CURSOR, "Some text"),
        known.replace("❯\u{a0}", "❯ "),
        known.replace("⏺ It is low.", "⏺ ~~~text"),
        known.replace("⏺ It is low.", "⏺ One example.\n\n  ~~~text"),
        known.replace(AUTO, &format!("\x1b]8;;https://example.org\x07{AUTO}\x1b]8;;\x07")),
        known.replace(AUTO, &format!("> {AUTO}")),
        known.replace(CURSOR, &format!("One\nTwo{CURSOR}")),
        "⏺ The program says ⏵⏵ auto mode on (shift+tab to cycle)".to_owned(),
    ] {
        assert_eq!(observe(&example, 0), None, "{example:?}");
    }
}

#[test]
fn the_same_footer_in_another_program_gives_no_mode() {
    let screen = frame(AUTO, CYCLE, CURSOR);
    let lines = TerminalLines::from_raw_lines(0, screen.lines());
    for kind in [
        AgentKind::Codex,
        AgentKind::Agy,
        AgentKind::Grok,
        AgentKind::OpenCode,
        AgentKind::KiloCode,
        AgentKind::Pi,
    ] {
        assert_eq!(extract_agent_controls(kind, &lines, 0).mode_label, None);
    }
}
