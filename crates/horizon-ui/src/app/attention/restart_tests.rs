//! The path of the marks through the worker: one board saves them, the board of
//! the next run on the same Horizon home reads them.

use std::os::unix::fs::PermissionsExt as _;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_core::agent_work::{HookInput, WorkStore};
use horizon_core::{
    Attention, Config, NotificationSetting, PanelKind, PanelOptions, RuntimeState, StartupDecision, current_unix_millis,
};

use super::AttentionState;
use crate::app::HorizonApp;
use crate::app::test_support::{raw_input, run_app_frame_with_input, test_app_with_config_and_startup};

const PATIENCE: Duration = Duration::from_secs(30);

struct Run {
    temp: tempfile::TempDir,
    ctx: egui::Context,
    app: HorizonApp,
    local: String,
}

/// Shows the idle title and the input field. The first key starts a turn, and
/// the second one ends it, as `Esc` does before the first word of an answer.
const AGENT_THAT_STOPS_EARLY: &str = "stty -icanon -echo
printf '❯ Check the sample\\n\\n● The sample is right.\\n\\n'
printf '\\033[38;2;136;136;136m%s\\033[39m\\n' ────────────────────
printf '❯ \\n'
printf '\\033[38;2;136;136;136m%s\\033[39m\\n' ────────────────────
printf '\\033]2;✳ Status check\\007'
dd bs=1 count=1 >/dev/null 2>&1
printf '\\033]2;◐ Status check\\007'
dd bs=1 count=1 >/dev/null 2>&1
printf '\\033]2;✳ Status check\\007'
exec sleep 60";

impl Run {
    fn new() -> Self {
        Self::with_agent("exec sleep 60")
    }

    fn with_agent(script: &str) -> Self {
        let mut config = Config::default();
        config.features.notifications = NotificationSetting::NeedsYouAndDone;
        let (temp, ctx, mut app) = test_app_with_config_and_startup(
            &config,
            StartupDecision::Ephemeral {
                runtime_state: Box::new(RuntimeState::default()),
            },
        );
        std::fs::write(temp.path().join("transcript.jsonl"), "{}\n").expect("transcript");
        // The launch puts the flags of the agent before the arguments, so the
        // program that stands in for it is a script that ignores them.
        let program = temp.path().join("agent.sh");
        std::fs::write(&program, format!("#!/bin/sh\n{script}\n")).expect("agent script");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).expect("executable script");
        let workspace = app.board.create_workspace("a");
        let panel = app
            .board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Claude,
                    command: Some(program.to_string_lossy().into_owned()),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("panel");
        app.board.focused = None;
        let local = app.board.panel(panel).expect("panel").local_id.clone();
        let mut run = Self { temp, ctx, app, local };
        run.store()
            .register_owner(&run.local, PanelKind::Claude, "owner", Some("session"), run.temp.path())
            .expect("register launch");
        run.frame();
        run
    }

    fn store(&self) -> WorkStore {
        WorkStore::new(self.app.session_store.home().root())
    }

    fn hook(&self, name: &str, prompt: &str, tool: Option<&str>, at: i64) {
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": prompt,
            "hook_event_name": name,
            "tool_use_id": tool,
            "cwd": self.temp.path(),
            "transcript_path": self.temp.path().join("transcript.jsonl"),
        }))
        .expect("hook input");
        self.store()
            .apply_hook(&self.local, PanelKind::Claude, "owner", &input, at)
            .expect("apply hook");
    }

    /// A frame of a window that does not have the focus of the desktop.
    fn frame(&mut self) {
        let mut input = raw_input([1200.0, 800.0], None);
        input.focused = false;
        let _ = run_app_frame_with_input(&self.ctx, &mut self.app, input);
        self.app.board.focused = None;
    }

    fn frames_until(&mut self, what: &str, mut reached: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        loop {
            self.frame();
            if reached(self) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "never: {what}; shows {:?} since {}; panels {}, ledger {:?}",
                self.app.panel_attention(&self.local),
                self.app.attention.since_millis(&self.local),
                self.app.board.panels.len(),
                self.store()
                    .read_report(&self.local)
                    .map(|record| record.map(|record| record.ledger)),
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn shows(&mut self, attention: Attention, since_millis: i64) {
        self.frames_until(&format!("{attention:?} since {since_millis}"), |run| {
            run.app.panel_attention(&run.local) == attention
                && run.app.attention.since_millis(&run.local) == since_millis
        });
    }

    fn restart(&mut self) {
        self.frame();
        assert!(self.app.attention.wait_until_idle(PATIENCE), "the worker saves");
        let home = self.app.session_store.home().root().to_path_buf();
        self.app.attention = AttentionState::new(&home);
        self.frames_until("a first read", |run| {
            run.app.attention.board().has_read_ledger(&run.local)
        });
    }
}

#[test]
fn an_unseen_result_and_mark_as_unread_stay_over_a_restart_without_a_notification() {
    let mut run = Run::new();
    run.hook("UserPromptSubmit", "first", None, 100);
    run.shows(Attention::Working, 100);
    run.hook("Stop", "first", None, 200);
    run.shows(Attention::Done, 200);
    assert!(run.app.notifications.waiting(), "the end of the turn is news");

    run.app.notifications = crate::app::notify::Notifications::with_sink(Box::new(Silent));
    run.restart();
    run.shows(Attention::Done, 200);
    assert!(!run.app.notifications.waiting(), "the same result is no news");

    let panel = run.app.board.panels[0].id;
    run.app.note_panel_attention_look(panel);
    run.restart();
    run.shows(Attention::Idle, 200);

    run.app.mark_panel_unread(panel);
    run.restart();
    run.shows(Attention::Done, 200);
    assert!(!run.app.notifications.waiting());

    run.hook("UserPromptSubmit", "second", None, 300);
    run.hook("PermissionRequest", "second", Some("ask-1"), 400);
    run.restart();
    run.shows(Attention::NeedsYou, 400);
    assert!(run.app.notifications.waiting(), "an open question still asks");
}

#[test]
fn a_closed_panel_takes_its_mark_along() {
    let mut run = Run::new();
    run.hook("UserPromptSubmit", "first", None, 100);
    run.hook("Stop", "first", None, 200);
    run.frames_until("a saved mark", |run| {
        run.store().read_mark(&run.local).expect("mark").is_some()
    });
    let panel = run.app.board.panels[0].id;
    run.app.close_panel(panel);
    run.frames_until("no mark", |run| {
        run.store().read_mark(&run.local).expect("mark").is_none()
    });
}

#[test]
fn an_early_stop_ends_working_without_a_hook() {
    let mut run = Run::with_agent(AGENT_THAT_STOPS_EARLY);
    let title = |run: &Run| run.app.board.panels[0].terminal_title.clone();
    run.frames_until("the idle title", |run| title(run).starts_with('✳'));
    run.hook("UserPromptSubmit", "first", None, 100);
    run.shows(Attention::Working, 100);
    run.hook("Stop", "first", None, 200);
    run.shows(Attention::Done, 200);

    run.app.board.panels[0].write_input(b"x");
    run.frames_until("a spinning title", |run| title(run).starts_with('◐'));
    run.hook("UserPromptSubmit", "second", None, 300);
    run.shows(Attention::Working, 300);

    let sent = Instant::now();
    run.app.board.panels[0].write_input(b"\x1b");
    let wait = |run: &Run| run.app.attention.states.early_stop_wait(current_unix_millis());
    run.frames_until("the wait for a sign of work", |run| wait(run).is_some());
    let delays = Arc::new(Mutex::new(Vec::new()));
    let asked = Arc::clone(&delays);
    // Its own context, and every request: an earlier frame for another reason would hide this one from the callback.
    let ctx = egui::Context::default();
    ctx.set_repaint_observer(move |info| asked.lock().expect("delays").push(info.delay));
    // The window asks for the time that is left, so one clock value gives both the expected and the asked delay.
    let now = current_unix_millis();
    let left = run.app.attention.states.early_stop_wait(now).expect("the wait goes on");
    let _ = run.app.reconcile_terminal_attention(&ctx, Instant::now(), now);
    let delays = delays.lock().expect("delays").clone();
    assert!(
        delays.contains(&left),
        "a quiet window asks for the frame that ends the turn: {left:?} is not in {delays:?}"
    );
    run.frames_until("the end of the turn", |run| {
        run.app.panel_attention(&run.local) == Attention::Idle
    });
    assert!(
        sent.elapsed() >= Duration::from_secs(3),
        "the panel waits for a sign of work"
    );
    run.restart();
    assert_eq!(run.app.panel_attention(&run.local), Attention::Idle);
}

struct Silent;

impl horizon_core::notify::Sink for Silent {
    fn send(&self, _notice: horizon_core::notify::Notice) {}

    fn available(&self) -> Option<bool> {
        Some(true)
    }
}
