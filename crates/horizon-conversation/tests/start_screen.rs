//! The proof that an agent is ready for its first message (CONV-343).

use std::fs;
use std::path::PathBuf;

use horizon_conversation::AgentKind;
use horizon_conversation::reader::input_field::extract_agent_controls;
use horizon_conversation::reader::start_screen::{StartScreen, read_start_screen};
use horizon_conversation::reader::{TerminalLines, read};

const RULE: &str = "────────────────────────────────────────";
const HINT: &str = "❯\u{a0}\x1b[2mTry \"fix lint errors\"\x1b[0m";
const AGY_FIELD: &str = "\x1b[94m>\x1b[39m";

fn screen(kind: AgentKind, rows: &[&str]) -> StartScreen {
    let lines = TerminalLines::from_raw_lines(0, rows);
    let field = extract_agent_controls(kind, &lines, 0).input_field;
    read_start_screen(kind, &lines, 0, &field)
}

fn claude(above: &[&str], field: &str) -> StartScreen {
    let head = ["  \x1b[1mClaude Code \x1b[0mv2.1.358", "  ~/tide-pool", ""];
    let foot = [RULE, field, RULE, "  ⏵⏵ auto mode on (shift+tab to cycle)"];
    screen(AgentKind::Claude, &[&head, above, &foot].concat())
}

fn codex(above: &[&str], field: &str, footer: &[&str]) -> StartScreen {
    let head = ["  >_ \x1b[1mOpenAI Codex\x1b[0;2m (v0.180.0)\x1b[0m", ""];
    screen(AgentKind::Codex, &[&head, above, &["", field, ""], footer].concat())
}

fn agy(above: &[&str], field: &str, below: &[&str]) -> StartScreen {
    let head = ["     \x1b[1m\x1b[94mAntigravity CLI 1.6.6\x1b[0m", ""];
    screen(AgentKind::Agy, &[&head, above, &[RULE, field, RULE], below].concat())
}

const CODEX_HINT: &str = "\x1b[1m›\x1b[0m \x1b[2mAsk Codex to do anything\x1b[0m";
const CODEX_FOOTER: [&str; 1] = ["  GPT-6-Luna medium · /home/demo/tide-pool"];
const AGY_FOOTER: [&str; 1] = ["\x1b[90m? for shortcuts\x1b[39m      \x1b[2mGemini Helium · xhigh"];

#[test]
fn an_empty_field_on_a_quiet_screen_is_a_start() {
    let notice = [" \x1b[33m┃\x1b[39m \x1b[90mesc to dismiss\x1b[39m"];
    for (name, found) in [
        ("Claude with a hint", claude(&[], HINT)),
        ("Claude with a bare field", claude(&[], "❯\u{a0}")),
        (
            "Claude with a notice",
            claude(&["  1 more notice hidden (ctrl+o to expand)"], HINT),
        ),
        ("Codex with a hint", codex(&[], CODEX_HINT, &CODEX_FOOTER)),
        (
            "Codex with a tip",
            codex(&["  Tip: Describe a task to start."], CODEX_HINT, &CODEX_FOOTER),
        ),
        ("Agy", agy(&[], AGY_FIELD, &AGY_FOOTER)),
        ("Agy with a notice", agy(&notice, AGY_FIELD, &AGY_FOOTER)),
    ] {
        assert_eq!(found, StartScreen::Empty, "{name}");
    }
}

#[test]
fn recorded_start_screens_are_a_start_without_a_conversation() {
    use AgentKind::{Claude, Codex};
    for (kind, file, expected) in [
        (Claude, "terminal/claude-start-notices.txt", StartScreen::Empty),
        (Claude, "claude-2-1-358-start.txt", StartScreen::Empty),
        (Claude, "claude-2-1-358-start-typed.txt", StartScreen::Typed),
        (Claude, "claude-2-1-358-start-menu.txt", StartScreen::Typed),
        (Codex, "codex-0-180-0-start.txt", StartScreen::Empty),
        (Codex, "codex-0-180-0-start-typed.txt", StartScreen::Typed),
        (Codex, "codex-0-180-0-start-menu.txt", StartScreen::Typed),
    ] {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures")
            .join(file);
        let text = fs::read_to_string(path).expect(file).replace("\\x1b", "\x1b");
        let rows: Vec<&str> = text.lines().collect();
        let document = read(kind, &TerminalLines::from_raw_lines(0, &rows));
        assert!(!document.has_conversation_form, "{file}");
        assert_eq!(screen(kind, &rows), expected, "{file}");
    }
}

#[test]
fn typed_text_is_not_an_empty_start() {
    assert_eq!(claude(&[], "❯\u{a0}T"), StartScreen::Typed);
    assert_eq!(claude(&[], "❯\u{a0}1. Fix the map"), StartScreen::Typed);
    assert_eq!(
        codex(&[], "\x1b[1m›\x1b[0m Fix the map", &CODEX_FOOTER),
        StartScreen::Typed
    );
    assert_eq!(
        agy(&[], "\x1b[94m>\x1b[39m fix the map", &AGY_FOOTER),
        StartScreen::Typed
    );
}

#[test]
fn a_question_a_menu_or_an_error_keeps_the_terminal() {
    let menu = ["Switch Model", "", "\x1b[94m> Gemini Neon\x1b[39m", "  Gemini Helium"];
    let other_menu = ["Menu", "• One", "  Two", "  Three", "  Four"];
    let trust = [
        "Do you trust the files in this folder?",
        "",
        "❯ 1. Yes, proceed",
        "  2. No, exit",
    ];
    let agy_trust = [
        "Do you trust the contents of this project?",
        "",
        "\x1b[94m> Yes, I trust this folder\x1b[39m",
    ];
    for (name, found) in [
        ("a sign-in", claude(&["  Not logged in. Log in with /login"], HINT)),
        ("an error", claude(&["  Error: the session did not start"], HINT)),
        ("an option list", claude(&["  1. Continue", "  2. Start again"], HINT)),
        ("a trust question", screen(AgentKind::Claude, &trust)),
        (
            "a banner alone",
            screen(AgentKind::Claude, &["  Claude Code v2.1.358", ""]),
        ),
        ("a blank screen", screen(AgentKind::Claude, &["", ""])),
        (
            "a list of sessions",
            screen(AgentKind::Claude, &["❯\u{a0}", "  Another session"]),
        ),
        (
            "a sign-in in Codex",
            codex(&["  Sign in with ChatGPT"], CODEX_HINT, &CODEX_FOOTER),
        ),
        ("a menu of Agy", agy(&[], AGY_FIELD, &menu)),
        ("a menu of Agy with another cursor", agy(&[], AGY_FIELD, &other_menu)),
        ("the trust question of Agy", screen(AgentKind::Agy, &agy_trust)),
        (
            "a sign-in in Agy",
            agy(&["  Sign in with Google to continue"], AGY_FIELD, &AGY_FOOTER),
        ),
        ("Grok", screen(AgentKind::Grok, &[RULE, "❯ ", RULE])),
        ("OpenCode", screen(AgentKind::OpenCode, &[RULE, "❯ ", RULE])),
    ] {
        assert_eq!(found, StartScreen::Other, "{name}");
    }
}

#[test]
fn rows_that_are_missing_or_off_the_screen_prove_nothing() {
    let rows = [RULE, "❯\u{a0}", RULE];
    let mut lines = TerminalLines::from_raw_lines(0, rows);
    let field = extract_agent_controls(AgentKind::Claude, &lines, 0).input_field;
    assert_eq!(
        read_start_screen(AgentKind::Claude, &lines, 0, &field),
        StartScreen::Empty
    );
    assert_eq!(
        read_start_screen(AgentKind::Claude, &lines, 1, &field),
        StartScreen::Other
    );
    assert_eq!(
        read_start_screen(AgentKind::Claude, &lines, 9, &field),
        StartScreen::Other
    );
    lines.lines[0].mark_preceded();
    assert_eq!(
        read_start_screen(AgentKind::Claude, &lines, 0, &field),
        StartScreen::Other
    );
}

#[test]
fn text_after_an_empty_field_keeps_the_start_open() {
    let typed = StartScreen::Typed;
    assert!(!typed.after(StartScreen::Other).is_open());
    let sending = typed.after(StartScreen::Empty);
    assert!(sending.is_open());
    assert!(typed.after(sending).is_open());
    assert!(!StartScreen::Other.after(sending).is_open());
    assert!(!typed.after(StartScreen::Other.after(sending)).is_open());
}
