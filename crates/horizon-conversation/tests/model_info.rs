//! Tests for reading model name and effort level from the recorded terminal
//! fixtures of all seven agent kinds.

use std::fs;
use std::path::PathBuf;

use horizon_conversation::reader::{MAX_MODEL_NAME_BYTES, TerminalLines};
use horizon_conversation::{AgentKind, ModelInfo, extract_model_info};

fn load_fixture(name: &str) -> TerminalLines {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("terminal")
        .join(name);
    let raw = fs::read_to_string(&path).unwrap_or_else(|err| panic!("failed to read {}: {err}", path.display()));
    let unescaped = raw.replace("\\x1b", "\x1b").replace("\\x20", " ");
    let lines: Vec<&str> = unescaped.split('\n').collect();
    TerminalLines::from_raw_lines(0, lines)
}

#[test]
fn extracts_recorded_model_and_effort_for_all_seven_agent_kinds() {
    let cases = [
        (AgentKind::Claude, "c1-conversation.txt", "Opus 4", None),
        (AgentKind::Codex, "c20-codex-layout.txt", "GPT-6.2-Astra", Some("max")),
        (AgentKind::Agy, "c18-agy.txt", "Gemini 4 Neon", Some("high")),
        (
            AgentKind::Agy,
            "c22-agy-tip-interrupted.txt",
            "Gemini 4 Neon",
            Some("high"),
        ),
        (AgentKind::OpenCode, "c18-opencode.txt", "Big Pickle", None),
        (AgentKind::OpenCode, "c20-opencode-layout.txt", "Big Pickle", None),
        (AgentKind::KiloCode, "c18-kilo.txt", "Auto Free", None),
        (AgentKind::Pi, "c18-pi-draft.txt", "sample-model", None),
        (AgentKind::Grok, "c18-grok-draft.txt", "sample model", None),
    ];

    for (kind, fixture, expected_model, expected_effort) in cases {
        let input = load_fixture(fixture);
        let info = extract_model_info(kind, &input)
            .unwrap_or_else(|| panic!("{kind:?} ({fixture}) should extract model info"));
        assert_eq!(
            info,
            ModelInfo {
                model: expected_model.to_owned(),
                effort: expected_effort.map(str::to_owned),
            },
            "{kind:?} ({fixture})"
        );
    }
}

#[test]
fn returns_none_when_fixture_shows_no_model_name() {
    let input = load_fixture("c17-input-draft.txt");
    assert_eq!(extract_model_info(AgentKind::Claude, &input), None);

    let shell = load_fixture("c5-shell.txt");
    assert_eq!(extract_model_info(AgentKind::Claude, &shell), None);
}

#[test]
fn sanitizes_deceptive_chars_and_bounds_model_name() {
    let long_name = format!("Opus\u{202e}4-{}", "x".repeat(MAX_MODEL_NAME_BYTES * 2));
    let line = format!("  ? for shortcuts · {long_name} · high · 12% context");
    let input = TerminalLines::from_raw_lines(0, [line.as_str()]);
    let info = extract_model_info(AgentKind::Claude, &input).expect("model info");
    assert!(!info.model.contains('\u{202e}'));
    assert!(info.model.len() <= MAX_MODEL_NAME_BYTES);
    assert_eq!(info.effort.as_deref(), Some("high"));
}
