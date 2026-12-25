//! What a restart of Horizon, and of an agent program by Horizon, keeps. Each
//! test drives the real hook record and mark files of a [`WorkStore`].

use std::fs;
use std::path::PathBuf;

use horizon_conversation::{InterruptMarker, InterruptMarkerKind};

use super::super::{Attention, AttentionBoard, TerminalStateObservation};
use crate::agent_work::{HookInput, TitleState, TurnState, WorkStore};
use crate::{PanelAgentState, PanelKind};

const PANEL: &str = "panel";

struct Host {
    directory: tempfile::TempDir,
    store: WorkStore,
    board: AttentionBoard,
    session: &'static str,
    owner: String,
}

impl Host {
    fn new() -> Self {
        let directory = tempfile::tempdir().expect("horizon home");
        fs::write(directory.path().join("transcript.jsonl"), "{}\n").expect("transcript");
        let store = WorkStore::new(directory.path());
        let mut host = Self {
            directory,
            store,
            board: AttentionBoard::default(),
            session: "session",
            owner: String::new(),
        };
        host.launch("first", "startup", 1);
        host
    }

    /// Starts the agent program with the current session, as Horizon does.
    fn launch(&mut self, owner: &str, source: &str, at: i64) {
        self.register(owner);
        self.start_session(source, at);
    }

    fn register(&mut self, owner: &str) {
        self.store
            .register_owner(
                PANEL,
                PanelKind::Claude,
                owner,
                Some(self.session),
                self.directory.path(),
            )
            .expect("register launch");
        owner.clone_into(&mut self.owner);
        self.read(0);
    }

    fn start_session(&mut self, source: &str, at: i64) {
        self.hook(
            serde_json::json!({"hook_event_name": "SessionStart", "source": source}),
            at,
        );
    }

    fn hook(&mut self, mut event: serde_json::Value, at: i64) {
        event["session_id"] = self.session.into();
        event["cwd"] = self.directory.path().display().to_string().into();
        event["transcript_path"] = self
            .directory
            .path()
            .join("transcript.jsonl")
            .display()
            .to_string()
            .into();
        let input: HookInput = serde_json::from_value(event).expect("hook input");
        self.store
            .apply_hook(PANEL, PanelKind::Claude, &self.owner, &input, at)
            .expect("apply hook");
    }

    fn event(&mut self, name: &str, prompt: &str, at: i64) {
        self.hook(serde_json::json!({"hook_event_name": name, "prompt_id": prompt}), at);
    }

    /// One pass of the board: read the record, then save the marks that changed.
    fn read(&mut self, at: i64) -> usize {
        if let Some(record) = self.store.read_report(PANEL).expect("read record") {
            self.board.observe_ledger(PANEL, &record.ledger, at);
        }
        self.save()
    }

    fn save(&mut self) -> usize {
        let marks = self.board.take_changed_marks();
        for (panel, mark) in &marks {
            self.store.save_mark(panel, mark).expect("save mark");
        }
        marks.len()
    }

    fn turn(&mut self, prompt: &str, end: &str, start_at: i64, end_at: i64) {
        self.event("UserPromptSubmit", prompt, start_at);
        self.read(start_at);
        self.event(end, prompt, end_at);
        self.read(end_at);
    }

    fn look(&mut self, at: i64) {
        self.board.note_look(PANEL, at);
        self.save();
    }

    /// Ends this Horizon, runs `meanwhile` while no Horizon reads, and starts a new one.
    fn restart_horizon(&mut self, at: i64, meanwhile: impl FnOnce(&mut Self)) {
        self.save();
        meanwhile(self);
        self.board = AttentionBoard::default();
        if let Ok(Some(mark)) = self.store.read_mark(PANEL) {
            self.board.restore_mark(PANEL, mark);
        }
        self.read(at);
    }

    fn shown(&self) -> (Attention, i64) {
        (self.board.state(PANEL), self.board.since_millis(PANEL))
    }

    fn mark_file(&self) -> PathBuf {
        let marks = self.directory.path().join("agent-work").join("marks");
        fs::read_dir(marks)
            .expect("marks directory")
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .next()
            .expect("mark file")
    }
}

#[test]
fn a_restart_of_horizon_keeps_an_unseen_result_and_its_time() {
    for (end, expected) in [("Stop", Attention::Done), ("StopFailure", Attention::NeedsYou)] {
        let mut host = Host::new();
        host.turn("prompt", end, 100, 200);
        assert_eq!(host.shown(), (expected, 200), "{end} before");
        host.restart_horizon(900, |_| {});
        assert_eq!(host.shown(), (expected, 200), "{end} after");
        // It stays through a second restart, and one look clears it.
        host.restart_horizon(1_000, |_| {});
        assert_eq!(host.shown(), (expected, 200), "{end} after two restarts");
        host.look(1_100);
        assert_eq!(host.board.state(PANEL), Attention::Idle);
    }
}

#[test]
fn a_restart_of_horizon_keeps_what_the_person_had_seen() {
    let mut host = Host::new();
    host.turn("prompt", "Stop", 100, 200);
    host.look(300);
    host.restart_horizon(900, |_| {});
    assert_eq!(host.shown(), (Attention::Idle, 200));
}

#[test]
fn a_restart_of_horizon_keeps_mark_as_unread_until_a_look() {
    let mut host = Host::new();
    host.turn("prompt", "Stop", 100, 200);
    host.look(300);
    host.board.mark_unread(PANEL);
    host.restart_horizon(900, |_| {});
    assert_eq!(host.board.state(PANEL), Attention::Done);
    host.look(1_000);
    host.restart_horizon(1_100, |_| {});
    assert_eq!(host.board.state(PANEL), Attention::Idle);
}

#[test]
fn a_restart_of_horizon_keeps_open_work_and_its_start() {
    let mut host = Host::new();
    host.event("UserPromptSubmit", "prompt", 100);
    host.read(100);
    host.restart_horizon(900, |_| {});
    assert_eq!(host.shown(), (Attention::Working, 100));
}

#[test]
fn what_happened_while_horizon_was_down_is_new_to_the_person() {
    let mut host = Host::new();
    host.turn("first", "Stop", 100, 200);
    host.look(300);
    host.event("UserPromptSubmit", "second", 400);
    host.read(400);
    host.restart_horizon(900, |host| host.event("Stop", "second", 500));
    assert_eq!(host.shown(), (Attention::Done, 500));

    host.look(950);
    host.event("UserPromptSubmit", "third", 1_000);
    host.read(1_000);
    host.restart_horizon(1_900, |host| {
        host.hook(
            serde_json::json!({
                "hook_event_name": "PermissionRequest", "prompt_id": "third", "tool_use_id": "ask-1"
            }),
            1_500,
        );
    });
    assert_eq!(host.shown(), (Attention::NeedsYou, 1_500));
    assert_eq!(host.board.turn_state(PANEL), TurnState::Blocked);
}

#[test]
fn a_first_start_without_a_saved_mark_shows_no_old_turn_as_new() {
    for end in ["Stop", "StopFailure"] {
        let mut host = Host::new();
        host.turn("prompt", end, 100, 200);
        host.restart_horizon(900, |host| fs::remove_file(host.mark_file()).expect("no mark"));
        assert_eq!(host.shown(), (Attention::Idle, 200), "{end}");
        // The next turn is saved as usual.
        host.turn("next", "Stop", 1_000, 1_100);
        host.restart_horizon(1_200, |_| {});
        assert_eq!(host.shown(), (Attention::Done, 1_100));
    }
}

#[test]
fn a_mark_file_that_cannot_be_read_costs_only_the_mark() {
    let oversized = format!(
        r#"{{"version":1,"session_id":"{}","seen_at_millis":0,"marked_unread":true}}"#,
        "a".repeat(5_000)
    );
    let newer = r#"{"version":2,"session_id":"session","seen_at_millis":0,"marked_unread":true}"#;
    for content in ["", "{", "[]", newer, oversized.as_str()] {
        let mut host = Host::new();
        host.turn("prompt", "Stop", 100, 200);
        host.event("UserPromptSubmit", "next", 300);
        host.read(300);
        host.restart_horizon(900, |host| {
            fs::write(host.mark_file(), content).expect("damage the mark");
            assert!(host.store.read_mark(PANEL).is_err(), "{content:.20}");
        });
        assert_eq!(host.shown(), (Attention::Working, 300), "{content:.20}");
        assert!(host.store.read_mark(PANEL).expect("written again").is_some());
    }
}

#[test]
fn a_restart_of_the_agent_program_keeps_the_end_of_its_last_turn() {
    for (end, unseen) in [("Stop", Attention::Done), ("StopFailure", Attention::NeedsYou)] {
        for looked in [false, true] {
            let mut host = Host::new();
            host.turn("prompt", end, 100, 200);
            if looked {
                host.look(300);
            }
            let expected = (if looked { Attention::Idle } else { unseen }, 200);
            assert_eq!(host.shown(), expected);
            host.register("second");
            assert_eq!(host.shown(), expected, "{end} {looked}: launched");
            host.start_session("resume", 400);
            host.read(400);
            assert_eq!(host.shown(), expected, "{end} {looked}: started");
            host.restart_horizon(900, |_| {});
            assert_eq!(host.shown(), expected, "{end} {looked}: with a restart of Horizon");
            host.launch("third", "resume", 1_000);
            host.read(1_000);
            assert_eq!(host.shown(), expected, "{end} {looked}: launched again");

            host.event("UserPromptSubmit", "next", 1_100);
            host.read(1_100);
            assert_eq!(host.shown(), (Attention::Working, 1_100));
        }
    }
}

#[test]
fn a_restart_of_the_agent_program_keeps_mark_as_unread() {
    let mut host = Host::new();
    host.turn("prompt", "Stop", 100, 200);
    host.look(300);
    host.board.mark_unread(PANEL);
    host.launch("second", "resume", 400);
    host.read(400);
    assert_eq!(host.board.state(PANEL), Attention::Done);
}

#[test]
fn the_title_of_a_new_launch_keeps_mark_as_unread() {
    // No hook of this session ran, so the title of the terminal decides.
    let mut host = Host::new();
    host.session = "quiet";
    host.register("quiet");
    host.board.observe_title(PANEL, 1, TitleState::Plain, 200);
    host.board.mark_unread(PANEL);
    host.register("second");
    host.board.observe_title(PANEL, 2, TitleState::Plain, 300);
    assert_eq!(host.board.state(PANEL), Attention::Done);
}

#[test]
fn an_interrupted_turn_that_no_hook_reported_stays_idle_after_a_restart_of_horizon() {
    let mut host = Host::new();
    host.event("UserPromptSubmit", "prompt", 100);
    host.read(100);
    let idle_screen = TerminalStateObservation {
        panel_state: PanelAgentState::WaitingForInput,
        settled: true,
        terminal_working: false,
        title_working: false,
        interrupt_marker: Some(InterruptMarker {
            kind: InterruptMarkerKind::PromptInterrupted,
            line_id: 7,
        }),
    };
    host.board.reconcile_terminal_state(PANEL, idle_screen, 200);
    let read = host.board.begin_fresh_ledger_read().expect("fresh read");
    host.board.finish_fresh_ledger_read(read);
    assert!(host.board.reconcile_terminal_state(PANEL, idle_screen, 300));
    assert_eq!(host.board.state(PANEL), Attention::Idle);

    host.board.mark_unread(PANEL);
    host.restart_horizon(900, |_| {});
    assert_eq!(host.board.state(PANEL), Attention::Done, "the unread mark stays too");
    host.look(950);
    host.restart_horizon(1_000, |_| {});
    assert_eq!(host.board.state(PANEL), Attention::Idle);
    // A report of the agent after that time counts again.
    host.restart_horizon(1_900, |host| host.event("Stop", "prompt", 1_500));
    assert_eq!(host.shown(), (Attention::Done, 1_500));
}

#[test]
fn an_open_turn_ends_with_its_agent_program() {
    let mut host = Host::new();
    host.event("UserPromptSubmit", "prompt", 100);
    host.read(100);
    host.launch("second", "resume", 400);
    host.read(400);
    assert_eq!(host.board.state(PANEL), Attention::Idle);
}

#[test]
fn a_new_or_cleared_session_starts_clean() {
    // `/clear` in the running program: a new session id, or the same one.
    for session in ["cleared", "session"] {
        let mut host = Host::new();
        host.turn("prompt", "Stop", 100, 200);
        host.board.mark_unread(PANEL);
        host.session = session;
        host.start_session("clear", 400);
        if session == "session" {
            // The person who types `/clear` looks at the panel.
            host.board.note_look(PANEL, 401);
        }
        host.read(402);
        assert_eq!(host.shown(), (Attention::Idle, 400), "{session}");
        host.restart_horizon(900, |_| {});
        assert_eq!(host.shown(), (Attention::Idle, 400), "{session} after a restart");
    }
    // A new session in a new program, also while no Horizon ran.
    for down in [false, true] {
        let mut host = Host::new();
        host.turn("prompt", "Stop", 100, 200);
        host.board.mark_unread(PANEL);
        host.save();
        host.session = "other";
        if down {
            host.restart_horizon(900, |host| {
                let running = std::mem::take(&mut host.board);
                host.launch("second", "startup", 400);
                host.board = running;
            });
        } else {
            host.launch("second", "startup", 400);
            host.read(400);
        }
        assert_eq!(host.shown(), (Attention::Idle, 400), "down: {down}");
    }
}

#[test]
fn a_focused_panel_writes_its_mark_only_when_the_answer_changes() {
    let mut host = Host::new();
    host.turn("prompt", "Stop", 100, 200);
    assert_eq!(host.save(), 0, "saved already");
    host.board.note_focused(PANEL, 300);
    assert_eq!(host.save(), 1, "the result is seen now");
    for at in 301..340 {
        host.board.note_focused(PANEL, at);
        assert_eq!(host.save(), 0, "a longer look changes no answer");
    }
}

#[test]
fn a_panel_that_leaves_the_board_takes_its_mark_along() {
    let mut host = Host::new();
    host.turn("prompt", "Stop", 100, 200);
    assert!(host.store.read_mark(PANEL).expect("mark").is_some());
    host.store.forget(PANEL).expect("forget");
    assert!(host.store.read_mark(PANEL).expect("mark").is_none());
    host.store.forget(PANEL).expect("nothing left to forget");
}

/// The state after an early stop of the turn `next`. See `early_stop.rs`.
fn early_stop_of_the_next_turn(host: &mut Host) -> Attention {
    let screen = TerminalStateObservation {
        panel_state: PanelAgentState::WaitingForInput,
        settled: true,
        terminal_working: false,
        title_working: false,
        interrupt_marker: None,
    };
    host.board.observe_claude_title(PANEL, "\u{2733} Status", None, 1_000);
    host.board.observe_claude_title(PANEL, "\u{25D0} Status", None, 1_010);
    host.event("UserPromptSubmit", "next", 1_020);
    host.read(1_020);
    for now in (2_060..8_000).step_by(100) {
        host.board
            .observe_claude_title(PANEL, "\u{2733} Status", Some(2_000), now);
        host.board.reconcile_terminal_state(PANEL, screen, now);
        if let Some(seq) = host.board.begin_fresh_ledger_read() {
            host.read(now);
            host.board.finish_fresh_ledger_read(seq);
        }
    }
    host.shown().0
}

#[test]
fn a_first_turn_after_a_launch_counts_as_work() {
    let mut host = Host::new();
    host.turn("prompt", "Stop", 100, 200);
    host.restart_horizon(900, |_| {});
    assert_eq!(early_stop_of_the_next_turn(&mut host), Attention::Idle);

    // The resting state of the turn before has no count of background work.
    let mut host = Host::new();
    host.turn("prompt", "Stop", 100, 200);
    host.launch("second", "resume", 400);
    host.read(400);
    assert_eq!(early_stop_of_the_next_turn(&mut host), Attention::Working);
}
