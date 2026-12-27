//! The command against the screens of the real program, in a terminal that records each write.
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::mpsc;

use super::*;
use crate::{Terminal, TerminalSpawnOptions};

macro_rules! screen {
    ($name:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../horizon-conversation/tests/fixtures/",
            $name,
            ".txt"
        ))
    };
}

const EMPTY: &str = screen!("claude-2-1-357-field-empty");
/// `/clear` in the input line, with the menu that the real program opens below it.
const COMMAND_LIST: &str = screen!("claude-2-1-358-clear-menu-100-columns");
const COMMAND_LIST_NARROW: &str = screen!("claude-2-1-358-clear-menu-50-columns");
/// The person has two commands of their own with `clear` in the name.
const COMMAND_LIST_OWN: &str = screen!("claude-2-1-358-clear-menu-own-commands");
const CODEX_EMPTY: &str = screen!("codex-0-180-0-field-empty");
/// `/clear` in the input line, with the menu that Codex opens above it.
const CODEX_COMMAND_LIST: &str = screen!("codex-0-180-0-clear-menu-100-columns");
const CODEX_COMMAND_LIST_NARROW: &str = screen!("codex-0-180-0-clear-menu-50-columns");
/// Codex draws its field between two lines when the terminal answered its question for the colors late.
const CODEX_RULED_EMPTY: &str = screen!("codex-0-180-0-ruled-field-empty");
const CODEX_RULED_COMMAND_LIST: &str = screen!("codex-0-180-0-ruled-clear-menu");
const DRAFT: &str = screen!("draft-chrome/claude-05-after-escape");
const WORKS: &str = screen!("draft-chrome/claude-04a-working-empty-draft");
const PERMISSION: &str = screen!("claude-2-1-355-command-60-columns");
const QUESTION: &str = screen!("claude-2-1-355-multi-open");
const OVERLAY: &str = screen!("terminal/claude-rewind-overlay");

const PASTE: &[u8] = b"\x1b[200~/clear\x1b[201~";
const PASTE_AND_ENTER: &[u8] = b"\x1b[200~/clear\x1b[201~\r";
const PASTE_AND_TAKE_BACK: &[u8] = b"\x1b[200~/clear\x1b[201~\x15";
/// Long enough for each step of a busy computer.
const LONG: Duration = Duration::from_secs(20);
/// For a result that comes only at the end of a wait.
const SHORT: Duration = Duration::from_millis(600);

struct Agent {
    kind: AgentKind,
    terminal: Terminal,
    writes: Arc<Mutex<Vec<u8>>>,
    stop: Arc<AtomicBool>,
}

impl Agent {
    fn new(screen: &str) -> Self {
        Self::of(AgentKind::Claude, screen)
    }

    fn of(kind: AgentKind, screen: &str) -> Self {
        let mut terminal = Terminal::spawn(TerminalSpawnOptions {
            program: "/bin/sh".into(),
            args: vec!["-c".into(), "stty -echo raw; printf READY; exec sleep 600".into()],
            cwd: None,
            rows: 60,
            cols: 200,
            cell_width: 8,
            cell_height: 16,
            scrollback_limit: 200,
            window_id: 9,
            replay_bytes: Vec::new(),
            env: HashMap::new(),
            kitty_keyboard: false,
        })
        .expect("record input on a PTY");
        wait_until("the PTY still echoes input", || {
            terminal.last_lines_text(60).contains("READY")
        });
        terminal.ignore_event_loop_wakes();
        terminal.feed_test_bytes(b"\x1b[?2004h");
        let agent = Self {
            kind,
            terminal,
            writes: Arc::default(),
            stop: Arc::default(),
        };
        agent.show(screen);
        agent
    }

    fn show(&self, screen: &str) {
        let rows = screen
            .trim_end()
            .replace("\\x1b", "\x1b")
            .replace("\\x20", " ")
            .replace('\n', "\r\n");
        self.terminal
            .feed_test_bytes(format!("\x1b[0m\x1b[2J\x1b[3J\x1b[H{rows}").as_bytes());
        self.terminal.sync_handle().output_wake.bump_generation();
    }

    fn job(&self) -> ClearContextJob {
        let writes = Arc::clone(&self.writes);
        let terminal = self
            .terminal
            .sync_handle()
            .with_input_observer(Arc::new(move |bytes, _| {
                writes.lock().expect("writes").extend_from_slice(bytes);
            }));
        ClearContextJob {
            kind: self.kind,
            terminal,
            is_alone: Box::new(|| true),
            stop: Arc::clone(&self.stop),
        }
    }

    fn writes(&self) -> Vec<u8> {
        self.writes.lock().expect("writes").clone()
    }

    /// Start a job and return when its command went out.
    fn typed(&self, show_time: Duration) -> mpsc::Receiver<ClearContextEnd> {
        let end = start(self.job(), show_time);
        wait_until("the command did not go out", || self.writes() == PASTE);
        end
    }
}

impl Drop for Agent {
    fn drop(&mut self) {
        let _ = self.terminal.shutdown_with_timeout(Duration::from_secs(2));
    }
}

fn start(job: ClearContextJob, show_time: Duration) -> mpsc::Receiver<ClearContextEnd> {
    let (sender, end) = mpsc::channel();
    std::thread::spawn(move || sender.send(job.run_within(LONG, show_time)));
    end
}

fn wait_until(what: &str, mut is_true: impl FnMut() -> bool) {
    let deadline = Instant::now() + LONG;
    while !is_true() {
        assert!(Instant::now() < deadline, "{what}");
        sleep(Duration::from_millis(5));
    }
}

/// The menu with the first of the two own commands as its selected row.
fn other_command_selected() -> String {
    let (screen, menu) = COMMAND_LIST_OWN.rsplit_once("❯ /").expect("selected row");
    let (own, rest) = menu
        .split_once("\\x1b[38;2;168;168;168m \\x1b[0m")
        .expect("first own command");
    format!("{screen}  /{own}❯{rest}")
}

fn not_waiting(reason: ModelSwitchRefusal) -> ClearContextEnd {
    ClearContextEnd::Refused(ClearContextRefusal::NotWaiting(reason))
}

#[test]
fn clear_context_submits_the_command_when_the_line_shows_it_alone() {
    let agent = Agent::new(EMPTY);
    let end = agent.typed(LONG);
    sleep(PROMPT_SUBMIT_ENTER_DELAY * 2);
    assert_eq!(agent.writes(), PASTE, "no Enter before the line shows the command");

    agent.show(COMMAND_LIST);
    assert_eq!(end.recv_timeout(LONG), Ok(ClearContextEnd::Sent));
    assert_eq!(agent.writes(), PASTE_AND_ENTER);
}

#[test]
fn clear_context_submits_the_command_that_the_menu_of_the_agent_selects() {
    for (name, screen) in [
        ("a narrow terminal", COMMAND_LIST_NARROW),
        ("own commands with a similar name", COMMAND_LIST_OWN),
    ] {
        let agent = Agent::new(EMPTY);
        let end = agent.typed(LONG);
        agent.show(screen);
        assert_eq!(end.recv_timeout(LONG), Ok(ClearContextEnd::Sent), "{name}");
        assert_eq!(agent.writes(), PASTE_AND_ENTER, "{name}");
    }
}

#[test]
fn clear_context_of_codex_submits_the_command_that_the_menu_above_the_line_selects() {
    for (name, empty, screen) in [
        ("wide", CODEX_EMPTY, CODEX_COMMAND_LIST),
        ("narrow", CODEX_EMPTY, CODEX_COMMAND_LIST_NARROW),
        ("between two lines", CODEX_RULED_EMPTY, CODEX_RULED_COMMAND_LIST),
    ] {
        let agent = Agent::of(AgentKind::Codex, empty);
        let end = agent.typed(LONG);
        agent.show(screen);
        assert_eq!(end.recv_timeout(LONG), Ok(ClearContextEnd::Sent), "{name}");
        assert_eq!(agent.writes(), PASTE_AND_ENTER, "{name}");
    }
}

/// The agent can draw its menu after the text of the field.
#[test]
fn clear_context_of_codex_sends_no_enter_without_its_menu() {
    for (empty, list) in [
        (CODEX_EMPTY, CODEX_COMMAND_LIST),
        (CODEX_RULED_EMPTY, CODEX_RULED_COMMAND_LIST),
    ] {
        let rows: Vec<&str> = list.lines().collect();
        let menu = rows
            .iter()
            .position(|row| row.contains("clear the terminal"))
            .expect("menu");
        let without_menu = [&rows[..menu], &rows[menu + 1..]].concat().join("\n");
        let agent = Agent::of(AgentKind::Codex, empty);
        let end = agent.typed(SHORT);
        agent.show(&without_menu);
        wait_until("the command stays", || agent.writes() == PASTE_AND_TAKE_BACK);
        agent.show(empty);
        assert_eq!(end.recv_timeout(LONG), Ok(ClearContextEnd::TakenBack));
        assert_eq!(agent.writes(), PASTE_AND_TAKE_BACK);
    }
}

#[test]
fn clear_context_of_codex_types_nothing_behind_a_draft_between_two_lines() {
    for draft in ["half a text", "/clear"] {
        let screen = CODEX_RULED_COMMAND_LIST.replace("\\x1b[0m /clear\n", &format!("\\x1b[0m {draft}\n"));
        let agent = Agent::of(AgentKind::Codex, &screen);
        assert_eq!(
            agent.job().run_within(LONG, LONG),
            not_waiting(ModelSwitchRefusal::TerminalInputNotEmpty),
            "{draft}"
        );
        assert!(agent.writes().is_empty(), "{draft}");
    }
}

#[test]
fn clear_context_types_nothing_unless_the_agent_waits_with_an_empty_line() {
    for (name, screen, reason) in [
        ("a draft", DRAFT, ModelSwitchRefusal::TerminalInputNotEmpty),
        ("a turn", WORKS, ModelSwitchRefusal::AgentBusy),
        ("a permission prompt", PERMISSION, ModelSwitchRefusal::PermissionOpen),
        ("a question", QUESTION, ModelSwitchRefusal::QuestionOpen),
        ("a menu of the agent", OVERLAY, ModelSwitchRefusal::OverlayOpen),
        (
            "another program",
            "\x1b[?1049hanother program",
            ModelSwitchRefusal::AlternateScreenActive,
        ),
    ] {
        let agent = Agent::new(screen);
        assert_eq!(agent.job().run_within(LONG, LONG), not_waiting(reason), "{name}");
        assert!(agent.writes().is_empty(), "{name}");
    }

    let mut agent = Agent::new(EMPTY);
    let _ = agent.terminal.shutdown_with_timeout(Duration::from_secs(2));
    assert_eq!(
        agent.job().run_within(LONG, LONG),
        not_waiting(ModelSwitchRefusal::AgentExited)
    );
    assert!(agent.writes().is_empty());
}

#[test]
fn clear_context_types_nothing_into_a_screen_without_a_known_line() {
    let agent = Agent::new("ready");
    assert_eq!(
        agent.job().run_within(SHORT, LONG),
        ClearContextEnd::Refused(ClearContextRefusal::LineNotRead)
    );
    assert!(agent.writes().is_empty());
}

/// The line looks empty for a moment after a key. A command there would join the text of the person.
#[test]
fn clear_context_waits_until_the_line_shows_the_last_key() {
    let agent = Agent::new(EMPTY);
    assert!(agent.terminal.sync_handle().write_input(b"x"));
    let end = start(agent.job(), LONG);
    sleep(SHOW_TIME / 5);
    agent.show(DRAFT);
    assert_eq!(
        end.recv_timeout(LONG),
        Ok(not_waiting(ModelSwitchRefusal::TerminalInputNotEmpty))
    );
    assert!(agent.writes().is_empty());
}

#[test]
fn clear_context_types_nothing_while_the_input_of_another_device_is_on_its_way() {
    let agent = Agent::new(EMPTY);
    let job = ClearContextJob {
        is_alone: Box::new(|| false),
        ..agent.job()
    };
    assert_eq!(
        job.run_within(SHORT, LONG),
        ClearContextEnd::Refused(ClearContextRefusal::MessageOnItsWay)
    );
    assert!(agent.writes().is_empty());
}

#[test]
fn clear_context_types_nothing_after_a_stop_or_for_an_agent_without_a_proved_command() {
    let agent = Agent::new(EMPTY);
    agent.stop.store(true, Ordering::Release);
    assert_eq!(
        agent.job().run_within(LONG, LONG),
        ClearContextEnd::Refused(ClearContextRefusal::Stopped)
    );
    let grok = ClearContextJob {
        kind: AgentKind::Grok,
        ..agent.job()
    };
    assert_eq!(
        grok.run_within(LONG, LONG),
        ClearContextEnd::Refused(ClearContextRefusal::UnsupportedAgent)
    );
    assert!(agent.writes().is_empty());
}

#[test]
fn clear_context_enter_never_answers_a_prompt_that_opened_after_the_command() {
    for (name, screen) in [
        ("a permission prompt", PERMISSION),
        ("a question", QUESTION),
        ("a menu of the agent", OVERLAY),
    ] {
        let agent = Agent::new(EMPTY);
        let end = agent.typed(LONG);
        agent.show(screen);
        assert_eq!(
            end.recv_timeout(LONG),
            Ok(ClearContextEnd::Unsent(ClearContextUnsent::PromptOpened)),
            "{name}"
        );
        agent.show(COMMAND_LIST);
        sleep(PROMPT_SUBMIT_ENTER_DELAY * 2);
        assert_eq!(agent.writes(), PASTE, "{name}");
    }
}

#[test]
fn clear_context_enter_stays_out_after_another_input_or_the_end_of_the_agent() {
    type Change = fn(&mut Agent);
    let changes: [(&str, Change, ClearContextUnsent); 2] = [
        (
            "another input",
            |agent| assert!(agent.terminal.sync_handle().write_input(b"x")),
            ClearContextUnsent::SomebodyTyped,
        ),
        (
            "the end of the agent",
            |agent| {
                let _ = agent.terminal.shutdown_with_timeout(Duration::from_secs(2));
            },
            ClearContextUnsent::AgentEnded,
        ),
    ];
    for (name, change, reason) in changes {
        let mut agent = Agent::new(EMPTY);
        let end = agent.typed(LONG);
        change(&mut agent);
        agent.show(COMMAND_LIST);
        assert_eq!(end.recv_timeout(LONG), Ok(ClearContextEnd::Unsent(reason)), "{name}");
        assert_eq!(agent.writes(), PASTE, "{name}");
    }
}

#[test]
fn clear_context_leaves_the_line_alone_when_it_does_not_show_the_command_alone() {
    let joined = COMMAND_LIST.replace("m/clear\\x1b[0m", "mhalf a text /clear\\x1b[0m");
    assert_ne!(joined, COMMAND_LIST);
    for (name, screen) in [
        ("a joined text", joined.as_str()),
        ("a turn", WORKS),
        ("no text", EMPTY),
    ] {
        let agent = Agent::new(EMPTY);
        let end = agent.typed(SHORT);
        agent.show(screen);
        assert_eq!(
            end.recv_timeout(LONG),
            Ok(ClearContextEnd::Unsent(ClearContextUnsent::NotShown)),
            "{name}"
        );
        assert_eq!(agent.writes(), PASTE, "{name}");
    }
}

#[test]
fn clear_context_takes_its_command_back_when_it_gets_no_enter() {
    let works = WORKS.replacen("❯\u{a0}", "❯\u{a0}/clear", 1);
    let works = if works == WORKS {
        WORKS.replacen("❯ ", "❯ /clear", 1)
    } else {
        works
    };
    assert_ne!(works, WORKS);
    for (name, screen, is_stopped) in [
        ("another command in the menu", other_command_selected().as_str(), false),
        ("a turn", works.as_str(), false),
        ("a stop", COMMAND_LIST, true),
    ] {
        let agent = Agent::new(EMPTY);
        let end = agent.typed(if is_stopped { LONG } else { SHORT });
        agent.stop.store(is_stopped, Ordering::Release);
        agent.show(screen);
        wait_until(name, || agent.writes() == PASTE_AND_TAKE_BACK);
        assert!(end.try_recv().is_err(), "{name}: the line still shows the command");
        agent.show(EMPTY);
        assert_eq!(end.recv_timeout(LONG), Ok(ClearContextEnd::TakenBack), "{name}");
        assert_eq!(agent.writes(), PASTE_AND_TAKE_BACK, "{name}: one key and no Enter");
    }
}

#[test]
fn clear_context_says_that_the_command_can_stand_there_when_the_line_does_not_get_empty() {
    let agent = Agent::new(EMPTY);
    let end = agent.typed(SHORT);
    agent.show(&other_command_selected());
    let end = end.recv_timeout(LONG).expect("the job ends");
    assert_eq!(end, ClearContextEnd::Unsent(ClearContextUnsent::NotShown));
    assert!(
        end.message()
            .is_some_and(|text| text.contains("can stand in the terminal input"))
    );
    assert_eq!(agent.writes(), PASTE_AND_TAKE_BACK, "one key");
}

/// The line of the person now has the command and a letter of theirs.
#[test]
fn clear_context_leaves_the_line_of_a_person_who_typed_behind_the_command() {
    let agent = Agent::new(EMPTY);
    let end = agent.typed(LONG);
    agent.show(&other_command_selected());
    assert!(agent.terminal.sync_handle().write_input(b"s"));
    agent.stop.store(true, Ordering::Release);
    let end = end.recv_timeout(LONG).expect("the job ends");
    assert!(matches!(end, ClearContextEnd::Unsent(_)), "{end:?}");
    assert!(
        end.message().is_some_and(|text| text.contains("can stand in")),
        "{end:?}"
    );
    assert_eq!(agent.writes(), PASTE);
}

/// The texts of the model change name the model. A person who clears the context must not read them.
#[test]
fn clear_context_reasons_do_not_name_the_model_change_of_another_button() {
    use ModelSwitchRefusal as Reason;
    for reason in [
        Reason::AgentBusy,
        Reason::PermissionOpen,
        Reason::UnknownPromptOpen,
        Reason::OverlayOpen,
        Reason::QuestionOpen,
        Reason::CardOpen,
        Reason::AgentStarting,
        Reason::AgentExited,
        Reason::AlternateScreenActive,
        Reason::StopClearInProgress,
        Reason::TerminalInputNotEmpty,
    ] {
        let text = ClearContextRefusal::NotWaiting(reason).message();
        assert!(!text.contains("model"), "{reason:?}: {text}");
        assert!(ClearContextRefusal::NotWaiting(reason).is_state_bound(), "{reason:?}");
    }
    assert_eq!(
        clear_context_state_refusal(PanelAgentState::WaitingForInput, false),
        None
    );
    assert!(clear_context_state_refusal(PanelAgentState::WaitingForInput, true).is_some());
    assert!(clear_context_state_refusal(PanelAgentState::Working, false).is_some());
}
