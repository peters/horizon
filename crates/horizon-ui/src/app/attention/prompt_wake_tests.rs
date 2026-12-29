//! The frames that a quiet window asks for while a permission prompt is open. The clock and the frames belong to the
//! test: a frame comes only at the time of the test, or directly after a read that asked for one.
use std::collections::HashSet;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use horizon_core::agent_work::{HookInput, WorkStore};
use horizon_core::{
    Attention, CONVERSATION_MIN_BUILD_INTERVAL, Panel, PanelContent, PanelId, PanelKind, Terminal, current_unix_millis,
};
use serde_json::{Value, json};

use crate::app::HorizonApp;
use crate::app::test_support::{isolate_startup_background_workers_keeping_attention, test_app};

mod covered_question_tests;
mod covered_tests;

const LIMIT: Duration = Duration::from_secs(20);
const MINUTE: Duration = Duration::from_secs(60);
const AGENT: PanelId = PanelId(1);
const PROMPT: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/claude-2-1-355-command-60-columns.txt");
const WORK: &str = "● Bash(make tide)\r\n  ⎿  Running…\r\n\r\n\
    \x1b[38;2;215;119;87m✽\x1b[39m \x1b[38;2;215;119;87mWorking…\x1b[39m \x1b[38;2;153;153;153m(3s · esc to interrupt)\x1b[39m\r\n\r\n\
    ────────────────────\r\n❯\u{a0}\r\n────────────────────\r\n";

struct Rig {
    app: HorizonApp,
    ctx: egui::Context,
    /// The delays that the frames of the test asked for.
    asked: Arc<Mutex<Vec<Duration>>>,
    /// How many times the end of a read asked for a frame, on the thread of the worker.
    ended: Arc<AtomicUsize>,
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

        WorkStore::new(app.session_store.home().root())
            .register_owner(&local, PanelKind::Claude, "owner", Some("s1"), directory.path())
            .expect("owner");
        std::fs::write(directory.path().join("transcript.jsonl"), "{}\n").expect("transcript");
        let ctx = egui::Context::default();
        let mut rig = Self {
            app,
            asked: Arc::default(),
            ended: Arc::default(),
            local,
            clock: Instant::now(),
            clock_millis: current_unix_millis(),
            directory,
            ctx,
        };
        rig.show("◐ Ready", WORK);
        rig.hook(1_000, "UserPromptSubmit", None);
        rig.hook(1_010, "PreToolUse", Some("one"));
        rig.hook(1_020, "PermissionRequest", None);
        rig.wait_for(Attention::NeedsYou);
        let (asked, ended) = (Arc::clone(&rig.asked), Arc::clone(&rig.ended));
        let test_thread = std::thread::current().id();
        rig.ctx.set_repaint_observer(move |info| {
            if std::thread::current().id() != test_thread {
                ended.fetch_add(1, Ordering::AcqRel);
                return;
            }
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
        rig.show_prompt("✳ Ready");
        rig.settle();
        assert!(rig.notes_menu());
        rig
    }

    fn hook(&self, at: i64, name: &str, tool: Option<&str>) {
        let input = json!({"command": "make tide"});
        self.event(
            at,
            name,
            json!({"tool_name": "Bash", "tool_use_id": tool, "tool_input": input}),
        );
    }

    /// A hook event with `fields` of its own.
    fn event(&self, at: i64, name: &str, fields: Value) {
        let mut event = json!({
            "session_id": "s1", "prompt_id": "p1", "hook_event_name": name, "cwd": self.directory.path(),
            "transcript_path": self.directory.path().join("transcript.jsonl"),
        });
        let Value::Object(fields) = fields else {
            panic!("the fields of a hook event are an object");
        };
        event.as_object_mut().expect("object").extend(fields);
        let input: HookInput = serde_json::from_value(event).expect("hook");
        WorkStore::new(self.app.session_store.home().root())
            .apply_hook(&self.local, PanelKind::Claude, "owner", &input, at)
            .expect("hook");
    }

    /// Waits for the worker that reads the hook events.
    fn wait_for(&mut self, attention: Attention) {
        let started = Instant::now();
        while self.attention() != attention {
            assert!(started.elapsed() < LIMIT, "the hook event never came");
            self.app.refresh_attention(&self.ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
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

    fn show_prompt(&mut self, title: &str) {
        let screen = PROMPT.replace("\\x1b", "\x1b").trim_end().replace('\n', "\r\n");
        self.show(title, &screen);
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

    /// One input of the person that goes to the program.
    fn key(&mut self, bytes: &[u8]) {
        let at_millis = self.clock_millis;
        let terminal = self.panel().terminal().expect("terminal");
        terminal.note_static_input(bytes, at_millis);
    }

    /// One frame each `step` for `length`, or until `Needs you` ends. `before` writes output directly before each frame.
    /// `after` writes output after each frame and before its read ends, so no read is ever the newest output.
    fn busy_frames(
        &mut self,
        step: Duration,
        length: Duration,
        mut before: impl FnMut(&mut Self, u32),
        mut after: impl FnMut(&mut Self, u32),
    ) -> Duration {
        let mut elapsed = Duration::ZERO;
        let mut count = 0;
        while elapsed < length && self.attention() == Attention::NeedsYou {
            count += 1;
            before(self, count);
            self.frame(step);
            elapsed += step;
            after(self, count);
            if self.reads_end() {
                assert!(
                    !self.panel().conversation_is_settled(),
                    "newer output follows each read"
                );
                self.frame(Duration::ZERO);
            }
        }
        elapsed
    }

    /// How many reads start, and how many frames they ask for, in 30 s with a frame each 100 ms.
    fn reads_in_30_s(&mut self, mut output: impl FnMut(&mut Self, u32)) -> (usize, usize) {
        let mut reads: HashSet<_> = self.last_read().into_iter().collect();
        let mut frames = 0;
        for count in 0..300 {
            output(self, count);
            self.frame(Duration::from_millis(100));
            if self.reads_end() {
                frames += 1;
                self.frame(Duration::ZERO);
            }
            let _ = self.panel().conversation_mut().poll();
            reads.extend(self.last_read());
        }
        (reads.len() - 1, frames)
    }

    fn last_read(&mut self) -> Option<Instant> {
        let read = self.panel().conversation().screen_read()?;
        Some(read.started_at)
    }

    /// The next step of a title that spins.
    fn spin(&mut self, count: u32) {
        let mark = if count.is_multiple_of(2) { '◑' } else { '◐' };
        self.title(&format!("{mark} Ready"));
    }

    /// Lets the worker end its reads. Answers whether that asked for a frame now.
    fn reads_end(&self) -> bool {
        assert!(self.app.conversation_worker.wait_until_idle(LIMIT));
        self.ended.swap(0, Ordering::AcqRel) > 0
    }

    /// Frames without new output until the last read is used.
    fn settle(&mut self) {
        for _ in 0..3 {
            self.frame(Duration::from_secs(1));
            assert!(self.app.conversation_worker.wait_until_idle(LIMIT));
        }
        assert!(self.panel().conversation_is_settled());
        self.reads_end();
    }
}

#[test]
fn a_title_that_changes_before_each_frame_does_not_keep_an_answered_prompt_open() {
    let mut rig = Rig::with_noted_prompt();
    rig.key(b"1");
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
fn an_answered_prompt_closes_while_newer_output_follows_each_read() {
    for step in [80, 90, 100] {
        let mut rig = Rig::with_noted_prompt();
        rig.key(b"1");
        rig.show("◐ Ready", WORK);
        let elapsed = rig.busy_frames(Duration::from_millis(step), LIMIT, |_, _| {}, Rig::spin);
        assert_eq!(rig.attention(), Attention::Working, "output each {step} ms");
        assert!(
            elapsed <= Duration::from_millis(1_500),
            "{elapsed:?} with output each {step} ms"
        );
    }
}

#[test]
fn an_open_prompt_stays_for_a_minute_while_newer_output_follows_each_read() {
    for key in [None, Some(b"\x1b[B")] {
        let mut rig = Rig::with_noted_prompt();
        if let Some(key) = key {
            rig.key(key);
        }
        rig.busy_frames(Duration::from_millis(100), MINUTE, |_, _| {}, Rig::spin);
        assert_eq!(rig.attention(), Attention::NeedsYou, "{key:?}");
        assert_eq!(rig.app.attention.board().prompt_number(&rig.local), 1, "{key:?}");
    }
}

/// Frames in which each read finds the menu half painted, so that it shows work. The menu is back before the read ends.
/// The title says work all the time.
fn half_painted(rig: &mut Rig, length: Duration, input: Option<&[u8]>) -> Duration {
    rig.busy_frames(
        Duration::from_millis(100),
        length,
        |rig, _| {
            if let Some(bytes) = input {
                rig.key(bytes);
            }
            rig.show("◐ Ready", WORK);
        },
        |rig, _| rig.show_prompt("◐ Ready"),
    )
}

#[test]
fn an_open_prompt_stays_when_each_read_finds_its_menu_half_painted() {
    for (input, name) in [
        (None, "no input"),
        (Some(b"\x1b[I".as_slice()), "a focus report"),
        (Some(b"\x1b[12;40R"), "the position of the cursor"),
        (Some(b"\x1b[?6c"), "the attributes of the terminal"),
        (Some(b"\x1b]11;rgb:1e1e/1e1e/1e1e\x07"), "a color"),
        (Some(b"\x1b[<35;10;5M"), "a pointer that moves"),
        (Some(b"\x1b[<64;10;5M"), "the wheel"),
    ] {
        let mut rig = Rig::with_noted_prompt();
        half_painted(&mut rig, MINUTE, input);
        assert_eq!(rig.attention(), Attention::NeedsYou, "{name}");
        assert_eq!(rig.app.attention.board().prompt_number(&rig.local), 1, "{name}");
    }
}

#[test]
fn a_menu_that_shows_after_a_wrong_close_needs_the_person_within_one_read() {
    let mut rig = Rig::with_noted_prompt();
    // An arrow key does not answer, but the menu that the program paints again looks like work in both reads.
    rig.key(b"\x1b[B");
    half_painted(&mut rig, LIMIT, None);
    assert_eq!(rig.attention(), Attention::Working);

    let step = Duration::from_millis(50);
    let mut elapsed = Duration::ZERO;
    while rig.attention() != Attention::NeedsYou {
        assert!(elapsed < LIMIT, "the menu never came back");
        rig.frame(step);
        elapsed += step;
        if rig.reads_end() {
            rig.frame(Duration::ZERO);
        }
    }
    assert!(elapsed <= Duration::from_millis(500), "{elapsed:?}");
    assert_eq!(rig.app.attention.board().prompt_number(&rig.local), 2);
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
    rig.show_prompt("✳ Ready");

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
    rig.show_prompt("✳ Ready");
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

#[test]
fn an_open_prompt_needs_at_most_two_reads_each_second() {
    let mut rig = Rig::with_noted_prompt();
    assert_eq!(rig.reads_in_30_s(|_, _| {}), (0, 0), "a quiet screen");
    // The title blinks each half second.
    let blinks = rig.reads_in_30_s(|rig, count| {
        if count % 5 == 0 {
            rig.title(if count % 10 == 0 { "✳ Ready" } else { "Ready" });
        }
    });
    assert_eq!(blinks, (60, 60));
    assert_eq!(rig.reads_in_30_s(Rig::spin), (60, 60));
    assert_eq!(rig.attention(), Attention::NeedsYou);
}

#[test]
fn a_panel_without_a_permission_is_not_read_more_often() {
    let mut rig = Rig::with_noted_prompt();
    rig.hook(1_030, "PostToolUse", Some("one"));
    rig.wait_for(Attention::Working);
    rig.show("✳ Ready", WORK);
    rig.settle();
    let (reads, _) = rig.reads_in_30_s(|rig, count| rig.show("✳ Ready", &format!("{WORK}{count}")));
    assert_eq!(reads, 60);
    // A title that spins says enough.
    assert_eq!(rig.reads_in_30_s(Rig::spin), (0, 0));
}
