//! The frames that a quiet window asks for while a permission prompt is open. The clock and the frames belong to the
//! test: a frame comes only at the time of the test, or directly after a read that asked for one.
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_core::agent_work::{HookInput, WorkStore};
use horizon_core::{
    Attention, CONVERSATION_MIN_BUILD_INTERVAL, Panel, PanelContent, PanelId, PanelKind, Terminal, current_unix_millis,
};

use crate::app::HorizonApp;
use crate::app::test_support::{isolate_startup_background_workers_keeping_attention, test_app};

const LIMIT: Duration = Duration::from_secs(20);
const AGENT: PanelId = PanelId(1);
const PROMPT: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/claude-2-1-355-command-60-columns.txt");
const WORK: &str = "● Bash(make tide)\r\n  ⎿  Running…\r\n\r\n\
    \x1b[38;2;215;119;87m✽\x1b[39m \x1b[38;2;215;119;87mWorking…\x1b[39m \x1b[38;2;153;153;153m(3s · esc to interrupt)\x1b[39m\r\n\r\n\
    ────────────────────\r\n❯\u{a0}\r\n────────────────────\r\n";

struct Rig {
    app: HorizonApp,
    ctx: egui::Context,
    asked: Arc<Mutex<Vec<Duration>>>,
    local: String,
    clock: Instant,
    clock_millis: i64,
    directory: tempfile::TempDir,
}

impl Rig {
    /// A `Claude` panel that works and then sends the hook event of a permission request. Its screen still shows work.
    fn new() -> Self {
        let (directory, mut app) = test_app();
        isolate_startup_background_workers_keeping_attention(&mut app);
        let workspace = app.board.create_workspace("Studio");
        let terminal = Terminal::new_static(60, 100, 500, false, b"", false);
        let panel = Panel::from_content(AGENT, workspace, PanelKind::Claude, PanelContent::Terminal(terminal));
        let local = panel.local_id.clone();
        app.board.panels.push(panel);

        let store = WorkStore::new(app.session_store.home().root());
        store
            .register_owner(&local, PanelKind::Claude, "owner", Some("s1"), directory.path())
            .expect("owner");
        let transcript = directory.path().join("transcript.jsonl");
        std::fs::write(&transcript, "{}\n").expect("transcript");
        let ctx = egui::Context::default();
        let mut rig = Self {
            app,
            asked: Arc::default(),
            local,
            clock: Instant::now(),
            clock_millis: current_unix_millis(),
            directory,
            ctx,
        };
        rig.show("◐ Ready", WORK);
        for (at, name, tool) in [
            (1_000, "UserPromptSubmit", None),
            (1_010, "PreToolUse", Some("one")),
            (1_020, "PermissionRequest", None),
        ] {
            let input: HookInput = serde_json::from_value(serde_json::json!({
                "session_id": "s1", "prompt_id": "p1", "hook_event_name": name, "tool_use_id": tool,
                "tool_name": "Bash", "tool_input": {"command": "make tide"}, "cwd": rig.directory.path(),
                "transcript_path": transcript,
            }))
            .expect("hook");
            store
                .apply_hook(&rig.local, PanelKind::Claude, "owner", &input, at)
                .expect("hook");
        }
        let started = Instant::now();
        while rig.attention() != Attention::NeedsYou {
            assert!(started.elapsed() < LIMIT, "the hook event never came");
            rig.app.refresh_attention(&rig.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        let asked = Arc::clone(&rig.asked);
        rig.ctx.set_repaint_observer(move |info| {
            asked.lock().unwrap_or_else(PoisonError::into_inner).push(info.delay);
        });
        // Later than each real time above, so that no limit of an earlier read is left.
        rig.clock += LIMIT * 2;
        rig.clock_millis += 40_000;
        rig.settle();
        rig
    }

    /// As [`Self::new`], with a menu that a read of the screen showed.
    fn with_noted_prompt() -> Self {
        let mut rig = Self::new();
        rig.show_prompt();
        rig.settle();
        assert!(rig.notes_menu());
        rig
    }

    fn attention(&self) -> Attention {
        self.app.panel_attention(&self.local)
    }

    fn notes_menu(&self) -> bool {
        self.app.attention.board().open_menu(&self.local).is_some()
    }

    fn panel(&mut self) -> &mut Panel {
        self.app.board.panel_mut(AGENT).expect("panel")
    }

    fn show(&mut self, title: &str, screen: &str) {
        self.title(title);
        let terminal = self.panel().terminal().expect("terminal");
        terminal.feed_static_bytes(format!("\x1b[H\x1b[J{screen}").as_bytes());
    }

    fn show_prompt(&mut self) {
        let screen = PROMPT.replace("\\x1b", "\x1b").trim_end().replace('\n', "\r\n");
        self.show("✳ Ready", &screen);
    }

    /// Terminal output that changes the title and nothing on the screen.
    fn title(&mut self, title: &str) {
        let panel = self.panel();
        title.clone_into(&mut panel.terminal_title);
        let terminal = panel.terminal().expect("terminal");
        terminal.feed_static_bytes(format!("\x1b]0;{title}\x07").as_bytes());
    }

    /// One frame after `wait`. Gives the delays that the frame asked for.
    fn frame(&mut self, wait: Duration) -> Vec<Duration> {
        self.clock += wait;
        self.clock_millis += i64::try_from(wait.as_millis()).expect("wait");
        self.take_asked();
        let _ = self
            .app
            .reconcile_terminal_attention(&self.ctx, self.clock, self.clock_millis);
        self.take_asked()
    }

    fn take_asked(&self) -> Vec<Duration> {
        std::mem::take(&mut *self.asked.lock().unwrap_or_else(PoisonError::into_inner))
    }

    /// Lets the worker end its reads. Answers whether that asked for a frame now.
    fn reads_end(&self) -> bool {
        self.take_asked();
        assert!(self.app.conversation_worker.wait_until_idle(LIMIT));
        self.take_asked().contains(&Duration::ZERO)
    }

    /// Frames without new output until the last read is used.
    fn settle(&mut self) {
        for _ in 0..3 {
            self.frame(Duration::from_secs(1));
            assert!(self.app.conversation_worker.wait_until_idle(LIMIT));
        }
        assert!(self.panel().conversation_is_settled());
        self.take_asked();
    }
}

#[test]
fn a_title_that_changes_before_each_frame_does_not_keep_an_answered_prompt_open() {
    let mut rig = Rig::with_noted_prompt();
    rig.show("◐ Ready", WORK);
    let step = Duration::from_millis(100);
    let mut elapsed = Duration::ZERO;
    while rig.attention() == Attention::NeedsYou {
        assert!(elapsed < Duration::from_secs(2), "the prompt never closed");
        let even = elapsed.as_millis().is_multiple_of(200);
        let mark = if even { '◑' } else { '◐' };
        rig.title(&format!("{mark} Ready"));
        rig.frame(step);
        elapsed += step;
        // The next change of the title comes later than the end of a read.
        if rig.reads_end() {
            rig.frame(Duration::ZERO);
        }
    }
    assert_eq!(rig.attention(), Attention::Working);
}

#[test]
fn a_read_that_changes_nothing_asks_for_a_frame_while_a_permission_is_open() {
    let mut rig = Rig::with_noted_prompt();
    rig.title("✳ Ready");
    rig.frame(Duration::from_secs(1));
    assert!(rig.reads_end());
    rig.frame(Duration::ZERO);
    assert!(rig.panel().conversation_is_settled());
}

#[test]
fn a_menu_directly_after_other_output_is_read_when_the_limit_ends() {
    let mut rig = Rig::new();
    rig.title("✳ Ready");
    let clock = rig.clock + Duration::from_secs(1);
    let HorizonApp {
        board,
        conversation_worker,
        ..
    } = &mut rig.app;
    // Another part of the window reads the first output.
    let panel = board.panel_mut(AGENT).expect("panel");
    panel.update_conversation_at(conversation_worker, true, true, clock);
    assert!(conversation_worker.wait_until_idle(LIMIT));
    rig.show_prompt();

    let early = Duration::from_millis(10);
    let rest = CONVERSATION_MIN_BUILD_INTERVAL.saturating_sub(early);
    let asked = rig.frame(Duration::from_secs(1) + early);
    assert_eq!(asked.iter().min(), Some(&rest), "{asked:?}");
    rig.frame(rest);
    assert!(rig.reads_end());
    rig.frame(Duration::ZERO);
    assert!(rig.notes_menu());
    assert_eq!(rig.attention(), Attention::NeedsYou);
}

#[test]
fn a_read_that_the_worker_refuses_is_asked_again() {
    let mut rig = Rig::new();
    // A worker that stopped refuses a read the same as a full queue.
    rig.app.conversation_worker.shutdown();
    rig.show_prompt();
    let asked = rig.frame(Duration::from_secs(1));
    assert_eq!(asked.iter().min(), Some(&CONVERSATION_MIN_BUILD_INTERVAL), "{asked:?}");
}

#[test]
fn a_quiet_panel_with_an_open_prompt_asks_for_no_frame() {
    let mut rig = Rig::with_noted_prompt();
    for wait in [0, 50, 500, 1_000, 60_000] {
        let asked = rig.frame(Duration::from_millis(wait));
        assert!(asked.is_empty(), "{asked:?}");
        assert!(!rig.reads_end());
    }
    assert_eq!(rig.attention(), Attention::NeedsYou);
}
