use super::*;
use crate::Terminal;
use crate::sync::SyncMirrorHandle;

const CODEX_DRAFT: &str =
    include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-codex-draft.txt");
const CODEX_WORKS: &str = include_str!("../../../../../horizon-conversation/tests/fixtures/terminal/c18-codex.txt");
const WORK_LINE: &str = "• Working (4s • esc to interrupt)\n";

fn show(terminal: &Terminal, screen: &str) {
    let screen = screen
        .replace("\\x1b", "\x1b")
        .replace("\\x20", " ")
        .replace('\n', "\r\n");
    terminal.feed_static_bytes(b"\x1b[3J\x1b[2J\x1b[H");
    terminal.feed_static_bytes(screen.as_bytes());
}

fn agent_with(screen: &str) -> (Terminal, SyncMirrorHandle) {
    let (terminal, mirror) = Terminal::spawn_synced_mirror(40, 120, 200);
    show(&terminal, screen);
    (terminal, mirror)
}

fn read(terminal: &Terminal) -> LiveInputLine {
    LiveInputLine::read(AgentKind::Codex, AgentProcessLife::Alive, &terminal.sync_handle())
}

fn wait_until_shown() {
    std::thread::sleep(SHOW_TIME + Duration::from_millis(50));
}

#[test]
fn live_line_is_empty_only_after_the_agent_had_time_to_show_the_last_key() {
    let (terminal, _mirror) = agent_with(&CODEX_WORKS.replace(WORK_LINE, ""));
    wait_until_shown();
    assert_eq!(read(&terminal).verdict(), LiveLineVerdict::Empty);

    let (just_started, _mirror) = agent_with(&CODEX_WORKS.replace(WORK_LINE, ""));
    let early = Instant::now();
    let verdict = read(&just_started).verdict();
    if early.elapsed() < Duration::from_millis(100) {
        assert_eq!(verdict, LiveLineVerdict::Refused(ModelSwitchRefusal::AgentBusy));
    }
}

#[test]
fn live_line_names_why_no_command_may_go_out() {
    let (terminal, _mirror) = agent_with(CODEX_DRAFT);
    wait_until_shown();
    let refused = LiveLineVerdict::Refused;
    assert_eq!(
        read(&terminal).verdict(),
        refused(ModelSwitchRefusal::TerminalInputNotEmpty)
    );

    show(&terminal, CODEX_WORKS);
    assert_eq!(read(&terminal).verdict(), refused(ModelSwitchRefusal::AgentBusy));

    terminal.feed_static_bytes(b"\x1b[?1049h");
    assert_eq!(
        read(&terminal).verdict(),
        refused(ModelSwitchRefusal::AlternateScreenActive)
    );
    terminal.feed_static_bytes(b"\x1b[?1049l");

    let ended = LiveInputLine::read(AgentKind::Codex, AgentProcessLife::Ended, &terminal.sync_handle());
    assert_eq!(ended.verdict(), refused(ModelSwitchRefusal::AgentExited));
}

#[test]
fn live_line_is_not_found_on_a_screen_that_the_reader_does_not_know() {
    let (terminal, _mirror) = agent_with("ready");
    wait_until_shown();
    assert_eq!(read(&terminal).verdict(), LiveLineVerdict::NotFound);
}

#[test]
fn live_line_is_current_until_its_terminal_shows_something_or_is_another_one() {
    let (terminal, _mirror) = agent_with(CODEX_DRAFT);
    let line = read(&terminal);
    assert!(line.is_current(&terminal.sync_handle()));

    let (other, _mirror) = agent_with(CODEX_DRAFT);
    assert!(!line.is_current(&other.sync_handle()));

    terminal.feed_static_bytes(b"x");
    assert!(!line.is_current(&terminal.sync_handle()));
}
