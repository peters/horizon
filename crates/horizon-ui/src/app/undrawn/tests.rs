//! The pass of a window that draws no frame: what it does for a terminal, when
//! it does its work, which terminal it leaves alone, and how agent notifications
//! still fire without a drawn frame.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::{Context, RawInput};
use horizon_core::notify::{GROUP, Notice, Sink};
use horizon_core::{Panel, PanelId, PanelKind, PanelOptions, RuntimeState, StartupDecision, Wake};

use crate::app::HorizonApp;
use crate::app::notify::Notifications;
use crate::app::test_support::{
    isolate_startup_background_workers_keeping_attention, run_app_frame, settle_startup_background_work,
    test_app_with_startup,
};
use crate::test_egui::DiscardTextures;

const PATIENCE: Duration = Duration::from_secs(60);
const OFFSCREEN: [f32; 2] = [100_000.0, 100_000.0];

const ASKS: &str = r#"stty -echo -icanon min 1 time 0; printf 'READY'; read -r line; printf '\033[6n'
answer=$(dd bs=1 count=6 2>/dev/null | tr '\033' E); printf ' ANS:%s ' "$answer"; cat -v"#;

const PRINTS: &str = r#"stty -echo; printf 'READY'; while read -r line; do printf ' GOT:%s' "$line"; done"#;

const ASKS_AGAIN: &str = r#"stty -echo -icanon min 1 time 0; printf 'READY'; while read -r line; do
printf '\033[c'; dd bs=1 count=5 >/dev/null 2>&1; printf ' A%s' "$line"; done"#;

pub(in crate::app) fn run_logic_pass(ctx: &Context, app: &mut HorizonApp) {
    let mut frame = eframe::Frame::_new_kittest();
    let input = RawInput {
        focused: false,
        ..RawInput::default()
    };
    let _ = ctx.run_logic(&input, |ctx| eframe::App::logic(app, ctx, &mut frame));
}

fn worked(app: &HorizonApp) -> bool {
    app.undrawn.asks.load(Ordering::Acquire)
}

fn run_shown_frame(ctx: &Context, app: &mut HorizonApp, discard: bool) -> (usize, bool) {
    let mut frame = eframe::Frame::_new_kittest();
    let (mut passes, mut work) = (0, false);
    let input = RawInput {
        time: Some(ctx.input(|input| input.time) + 1.0),
        ..RawInput::default()
    };
    let _ = ctx
        .run_ui(input, |ui| {
            passes += 1;
            if discard && passes == 1 {
                ui.ctx().request_discard("the test asks for a second pass");
            }
            let before = worked(app);
            eframe::App::logic(app, ui.ctx(), &mut frame);
            work |= !before && worked(app);
            eframe::App::ui(app, ui, &mut frame);
        })
        .discard_textures();
    (passes, work)
}

fn window() -> (tempfile::TempDir, Context, HorizonApp) {
    let (temp, ctx, mut app) = test_app_with_startup(StartupDecision::Ephemeral {
        runtime_state: Box::new(RuntimeState::default()),
    });
    isolate_startup_background_workers_keeping_attention(&mut app);
    let workspace = app.board.create_workspace("Work");
    app.board.focus_workspace(workspace);
    (temp, ctx, app)
}

fn terminal(app: &mut HorizonApp, program: &str) -> PanelId {
    let workspace = app.board.active_workspace.expect("the workspace of the test");
    let options = PanelOptions {
        kind: PanelKind::Command,
        name: Some("build".to_owned()),
        command: Some("/bin/sh".to_owned()),
        args: vec!["-c".to_owned(), program.to_owned()],
        position: Some(OFFSCREEN),
        size: Some([600.0, 300.0]),
        ..PanelOptions::default()
    };
    app.board.create_panel(options, workspace).expect("the terminal")
}

fn text(app: &HorizonApp, panel: PanelId) -> String {
    let terminal = app.board.panel(panel).and_then(Panel::terminal);
    terminal
        .map(|terminal| terminal.last_lines_text(60))
        .unwrap_or_default()
}

fn write(app: &mut HorizonApp, panel: PanelId, bytes: &[u8]) {
    let target = app.board.panel_mut(panel).expect("the panel");
    assert!(target.terminal().is_some(), "the panel has a terminal");
    target.write_input(bytes);
}

fn frames_until(ctx: &Context, app: &mut HorizonApp, what: &str, done: impl Fn(&HorizonApp) -> bool) {
    let deadline = Instant::now() + PATIENCE;
    loop {
        run_app_frame(ctx, app);
        if done(app) {
            break;
        }
        assert!(Instant::now() < deadline, "{what}: it did not happen");
        std::thread::sleep(Duration::from_millis(5));
    }
    std::thread::sleep(Duration::from_millis(100));
    settle_startup_background_work(app, &[], |app| run_app_frame(ctx, app));
}

fn waits(done: impl Fn() -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while !done() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(2));
    }
    done()
}

pub(in crate::app) fn passes_until(ctx: &Context, app: &mut HorizonApp, done: impl Fn(&HorizonApp) -> bool) -> bool {
    let deadline = Instant::now() + PATIENCE;
    while !done(app) && Instant::now() < deadline {
        run_logic_pass(ctx, app);
        std::thread::sleep(Duration::from_millis(5));
    }
    done(app)
}

fn repaint_requests(ctx: &Context) -> Arc<AtomicUsize> {
    let asked = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&asked);
    ctx.set_repaint_observer(move |info| {
        count.fetch_add(usize::from(info.delay.is_zero()), Ordering::Relaxed);
    });
    asked
}

fn unread(app: &HorizonApp, panel: PanelId) -> bool {
    let terminal = app.board.panel(panel).and_then(Panel::terminal);
    terminal.is_some_and(horizon_core::Terminal::has_unread_event)
}

#[test]
fn first_event_after_a_quiet_frame_wakes_only_a_visible_conversation() {
    let (_temp, ctx, mut app) = window();
    let frames = Arc::new(AtomicUsize::new(0));
    let observed = Arc::clone(&frames);
    app.output_wake = Arc::new(move |cause| {
        if cause == Wake::Echo {
            observed.fetch_add(1, Ordering::Relaxed);
        }
    });
    app.board.attach_output_wake(&app.output_wake);
    settle_startup_background_work(&mut app, &[], |app| run_app_frame(&ctx, app));
    app.template_config.features.conversation_view = true;
    app.initial_pan_done = true;
    let workspace = app.board.active_workspace.expect("the workspace of the test");
    let mut add_panel = |position| {
        app.board
            .create_panel(
                PanelOptions {
                    kind: PanelKind::Codex,
                    command: Some("/bin/sh".to_owned()),
                    args: vec!["-c".to_owned(), PRINTS.to_owned()],
                    position: Some(position),
                    size: Some([600.0, 300.0]),
                    ..PanelOptions::default()
                },
                workspace,
            )
            .expect("the agent panel")
    };
    let offscreen = add_panel(OFFSCREEN);
    let shown = add_panel([20.0, 20.0]);
    assert!(
        waits(|| [offscreen, shown]
            .into_iter()
            .all(|id| text(&app, id).contains("READY"))),
        "programs before first draw: {:?} and {:?}",
        text(&app, offscreen),
        text(&app, shown)
    );
    run_app_frame(&ctx, &mut app);
    assert!(app.template_config.features.conversation_view);
    app.last_panel_output_at = None;
    run_app_frame(&ctx, &mut app);
    assert!(app.panel_drawn_last_frame(shown));
    assert!(!app.panel_drawn_last_frame(offscreen));
    let count = || frames.load(Ordering::Relaxed);
    let before = count();
    write(&mut app, offscreen, b"hidden\n");
    assert!(waits(
        || unread(&app, offscreen) && text(&app, offscreen).contains("GOT:hidden")
    ));
    assert_eq!(count(), before);

    write(&mut app, shown, b"one\ntwo\n");
    assert!(waits(|| count() > before && text(&app, shown).contains("GOT:two")));
    assert_eq!(count(), before + 1, "one request for all unread events");

    app.board
        .panel_mut(shown)
        .expect("the panel")
        .set_view(horizon_core::PanelView::Terminal);
    run_app_frame(&ctx, &mut app);
    app.last_panel_output_at = None;
    run_app_frame(&ctx, &mut app);
    write(&mut app, shown, b"plain\n");
    assert!(waits(|| unread(&app, shown) && text(&app, shown).contains("GOT:plain")));
    assert_eq!(count(), before + 1, "the terminal keeps its normal poll");
}

#[test]
fn a_program_that_asks_for_the_cursor_position_gets_the_answer_with_no_frame() {
    let (_temp, ctx, mut app) = window();
    let panel = terminal(&mut app, ASKS);
    frames_until(&ctx, &mut app, "the program is ready", |app| {
        text(app, panel).contains("READY")
    });

    run_logic_pass(&ctx, &mut app);
    let asked = repaint_requests(&ctx);
    write(&mut app, panel, b"go\n");
    assert!(waits(|| unread(&app, panel)), "the question waits for the window");
    assert!(
        waits(|| asked.load(Ordering::Relaxed) > 0),
        "the question asks for a pass"
    );
    assert!(!text(&app, panel).contains("ANS:"), "no pass ran, so nothing answered");

    run_logic_pass(&ctx, &mut app);
    assert!(
        waits(|| text(&app, panel).contains("ANS:E[1;6R")),
        "the program reads the position of the cursor: {:?}",
        text(&app, panel)
    );
}

#[test]
fn a_window_that_draws_frames_answers_a_question_one_time() {
    let (_temp, ctx, mut app) = window();
    let panel = terminal(&mut app, ASKS);
    frames_until(&ctx, &mut app, "the program is ready", |app| {
        text(app, panel).contains("READY")
    });

    write(&mut app, panel, b"go\n");
    let deadline = Instant::now() + PATIENCE;
    while !text(&app, panel).contains("ANS:") {
        let _ = run_shown_frame(&ctx, &mut app, false);
        run_logic_pass(&ctx, &mut app);
        assert!(Instant::now() < deadline, "the program gets its answer");
        std::thread::sleep(Duration::from_millis(5));
    }
    for _ in 0..5 {
        let _ = run_shown_frame(&ctx, &mut app, false);
        run_logic_pass(&ctx, &mut app);
    }

    write(&mut app, panel, b"end");
    assert!(waits(|| text(&app, panel).contains("end")));
    let shown = text(&app, panel);
    assert_eq!(shown.matches("ANS:E[1;6R").count(), 1, "one answer: {shown:?}");
    assert!(!shown.contains("^["), "no second answer reached the program: {shown:?}");
}

#[test]
fn the_pass_does_its_work_only_in_place_of_a_frame() {
    let (_temp, ctx, mut app) = window();
    let panel = terminal(&mut app, PRINTS);
    frames_until(&ctx, &mut app, "the program is ready", |app| {
        text(app, panel).contains("READY")
    });
    assert!(!worked(&app), "a frame is no pass");

    for _ in 0..3 {
        let frame = run_shown_frame(&ctx, &mut app, false);
        assert_eq!(frame, (1, false), "the pass before a frame leaves work to the frame");
    }
    let frame = run_shown_frame(&ctx, &mut app, true);
    assert_eq!(frame, (2, false), "the second pass of one frame is not undrawn");

    settle_startup_background_work(&mut app, &[], |app| {
        let _ = run_shown_frame(&ctx, app, false);
    });
    let asked = repaint_requests(&ctx);
    let count = || asked.load(Ordering::Relaxed);
    let wake = Arc::clone(&app.output_wake);
    wake(Wake::Event);
    assert_eq!(count(), 0, "an event asks for nothing while frames run");
    wake(Wake::Echo);
    assert_eq!(count(), 1, "the echo of a key asks for its frame");

    run_logic_pass(&ctx, &mut app);
    assert!(worked(&app), "a pass that draws nothing does the work");
    let before = count();
    wake(Wake::Event);
    assert_eq!(count(), before + 1, "an event asks for a pass while no frame runs");
    run_logic_pass(&ctx, &mut app);
    assert!(worked(&app));

    let _ = run_shown_frame(&ctx, &mut app, false);
    assert!(!worked(&app), "the frame took the events over again");
    let before = count();
    wake(Wake::Event);
    assert_eq!(count(), before, "an event asks for nothing while frames run again");
}

#[test]
fn the_pass_reads_no_terminal_whose_program_sent_no_event() {
    let (_temp, ctx, mut app) = window();
    let quiet = terminal(&mut app, PRINTS);
    let asker = terminal(&mut app, ASKS);
    let recent = |app: &HorizonApp, panel: PanelId| app.board.panel(panel).is_some_and(Panel::had_recent_output);
    frames_until(&ctx, &mut app, "the two programs are ready", |app| {
        text(app, quiet).contains("READY") && text(app, asker).contains("READY")
    });

    write(&mut app, quiet, b"one\n");
    assert!(waits(|| unread(&app, quiet) && text(&app, quiet).contains("GOT:one")));
    std::thread::sleep(Duration::from_millis(100));
    run_app_frame(&ctx, &mut app);
    assert!(recent(&app, quiet) && !unread(&app, quiet));

    write(&mut app, asker, b"go\n");
    assert!(waits(|| unread(&app, asker)));
    run_logic_pass(&ctx, &mut app);
    assert!(waits(|| text(&app, asker).contains("ANS:")));
    assert!(recent(&app, quiet), "the pass read no terminal that sent no event");

    assert!(passes_until(&ctx, &mut app, |app| !unread(app, asker)));
    std::thread::sleep(Duration::from_millis(100));
    run_logic_pass(&ctx, &mut app);
    assert!(!unread(&app, asker) && !unread(&app, quiet));
    assert!(recent(&app, quiet), "a pass that nothing woke reads nothing");
}

#[test]
fn a_copy_that_a_program_asks_for_reaches_no_clipboard_in_the_pass() {
    let copies = r"stty -echo; printf 'READY'; read -r line; printf '\033]52;c;aGVsbG8=\007 COPIED'; sleep 10";
    let (_temp, ctx, mut app) = window();
    let panel = terminal(&mut app, copies);
    frames_until(&ctx, &mut app, "the program is ready", |app| {
        text(app, panel).contains("READY")
    });

    write(&mut app, panel, b"go\n");
    assert!(waits(|| text(&app, panel).contains("COPIED")));
    assert!(passes_until(&ctx, &mut app, |app| !unread(app, panel)));
    assert!(
        app.board.take_terminal_clipboard_writes().is_empty(),
        "the pass hands no copy of a program to the clipboard of the person"
    );
    let terminal = app.board.panel_mut(panel).and_then(Panel::terminal_mut);
    let kept = terminal.expect("the terminal").take_clipboard_writes();
    assert_eq!(kept.len(), 1);
    assert_eq!(kept[0].text, "hello");
}

#[test]
fn a_pass_that_took_output_and_asked_for_a_read_asks_for_the_two_passes_after_it() {
    let (_temp, ctx, mut app) = window();
    settle_startup_background_work(&mut app, &[], |app| run_app_frame(&ctx, app));
    run_logic_pass(&ctx, &mut app);

    // Create the agent panel while the window is already undrawn so the next
    // pass both drains its first output and registers its initial ledger watch.
    let workspace = app.board.active_workspace.expect("the workspace of the test");
    let options = PanelOptions {
        kind: PanelKind::Codex,
        command: Some("/bin/sh".to_owned()),
        args: vec!["-c".to_owned(), PRINTS.to_owned()],
        position: Some(OFFSCREEN),
        ..PanelOptions::default()
    };
    let panel = app.board.create_panel(options, workspace).expect("the agent panel");
    assert!(waits(|| unread(&app, panel) && text(&app, panel).contains("READY")));

    let delays = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&delays);
    ctx.set_repaint_observer(move |info| seen.lock().unwrap_or_else(PoisonError::into_inner).push(info.delay));
    let asked = |delay: Duration| {
        let delays = delays.lock().unwrap_or_else(PoisonError::into_inner);
        delays.iter().filter(|seen| **seen == delay).count()
    };
    run_logic_pass(&ctx, &mut app);
    assert_eq!(asked(super::HOOK_TAKES), 1, "a pass after the last output of a turn");
    assert_eq!(asked(super::READ_TAKES), 1, "a pass that takes the ledger read");

    std::thread::sleep(Duration::from_millis(200));
    run_logic_pass(&ctx, &mut app);
    assert!(!app.attention.reads(), "the pass took the ledger read");

    // Once quiet and drained, later undrawn passes schedule no passive repaint loop.
    assert!(
        app.attention.wait_until_idle(Duration::from_secs(5)),
        "attention worker did not finish trailing repaint hook"
    );
    delays.lock().unwrap_or_else(PoisonError::into_inner).clear();
    run_logic_pass(&ctx, &mut app);
    assert!(
        delays.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
        "an idle undrawn pass must schedule no repaints"
    );
}

fn proxy_stand_in(app: &HorizonApp) -> Arc<AtomicUsize> {
    let calls = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&calls);
    app.pass_at_once(Arc::new(move || {
        count.fetch_add(1, Ordering::Relaxed);
    }));
    calls
}

fn serve_until(
    ctx: &Context,
    app: &mut HorizonApp,
    calls: &AtomicUsize,
    served: &mut usize,
    done: impl Fn(&HorizonApp) -> bool,
) -> bool {
    let deadline = Instant::now() + PATIENCE;
    loop {
        let asked = calls.load(Ordering::Relaxed);
        if asked != *served {
            *served = asked;
            app.pass_now(ctx);
        }
        if done(app) || Instant::now() >= deadline {
            return done(app);
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

#[test]
fn an_event_of_a_terminal_asks_the_ui_thread_for_the_pass_at_once() {
    let (_temp, ctx, mut app) = window();
    let calls = proxy_stand_in(&app);
    let events = Arc::new(AtomicUsize::new(0));
    let (count, wake) = (Arc::clone(&events), Arc::clone(&app.output_wake));
    app.output_wake = Arc::new(move |cause| {
        count.fetch_add(usize::from(cause == Wake::Event), Ordering::Relaxed);
        wake(cause);
    });
    app.board.attach_output_wake(&app.output_wake);
    let panel = terminal(&mut app, ASKS_AGAIN);
    frames_until(&ctx, &mut app, "the program is ready", |app| {
        text(app, panel).contains("READY")
    });
    run_logic_pass(&ctx, &mut app);
    let events_before = events.load(Ordering::Relaxed);
    let mut served = calls.load(Ordering::Relaxed);
    let mut fastest = Duration::MAX;
    let started = Instant::now();
    let mut round = 0;
    while fastest >= Duration::from_millis(250) {
        assert!(started.elapsed() < PATIENCE, "fastest was {fastest:?}");
        round += 1;
        std::thread::sleep(Duration::from_millis(200));
        let before = calls.load(Ordering::Relaxed);
        let asked = Instant::now();
        write(&mut app, panel, format!("{round}\n").as_bytes());
        assert!(waits(|| calls.load(Ordering::Relaxed) > before));
        let shown = format!(" A{round}");
        assert!(serve_until(&ctx, &mut app, &calls, &mut served, |app| {
            text(app, panel).contains(&shown)
        }));
        fastest = fastest.min(asked.elapsed());
        assert!(serve_until(&ctx, &mut app, &calls, &mut served, |app| !unread(
            app, panel
        )));
    }
    assert_eq!(
        calls.load(Ordering::Relaxed),
        events.load(Ordering::Relaxed) - events_before
    );
    assert!(fastest < Duration::from_millis(250));
}

#[test]
fn a_program_that_prints_ten_thousand_lines_gets_a_bounded_number_of_passes() {
    let prints = r#"stty -echo; printf 'READY'; read -r line; i=0
while [ $i -lt 10000 ]; do echo "line $i"; i=$((i+1)); done; echo DONE; sleep 10"#;
    let (_temp, ctx, mut app) = window();
    let calls = proxy_stand_in(&app);
    let panel = terminal(&mut app, prints);
    frames_until(&ctx, &mut app, "the program is ready", |app| {
        text(app, panel).contains("READY")
    });
    run_logic_pass(&ctx, &mut app);
    let bound = |since: Instant| 8 + usize::try_from(since.elapsed().as_millis() / 16).expect("short test") + 2;

    let (before, started) = (calls.load(Ordering::Relaxed), Instant::now());
    let mut served = before;
    write(&mut app, panel, b"go\n");
    let deadline = Instant::now() + PATIENCE;
    while !text(&app, panel).contains("DONE") || unread(&app, panel) {
        let _ = serve_until(&ctx, &mut app, &calls, &mut served, |_| true);
        if started.elapsed().as_millis() % 50 == 0 {
            run_logic_pass(&ctx, &mut app);
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_micros(200));
    }
    let passes = calls.load(Ordering::Relaxed) - before;
    assert!(passes >= 1 && passes <= bound(started), "passes={passes}");
}

#[test]
fn bridge_app_logic_and_pass_on_ui_thread_answer_terminal_and_fire_notifications() {
    #[derive(Clone, Default)]
    struct Recorder(Arc<Mutex<Vec<String>>>);
    impl Sink for Recorder {
        fn send(&self, notice: Notice) {
            self.0.lock().unwrap_or_else(PoisonError::into_inner).push(notice.body);
        }
    }

    let (temp, ctx, mut app) = window();
    let recorder = Recorder::default();
    app.notifications = Notifications::with_sink(Box::new(recorder.clone()));
    let panel = terminal(&mut app, ASKS);
    let workspace = app.board.active_workspace.expect("workspace");
    let agent = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Agy,
                name: Some("Background review".to_owned()),
                command: Some("/bin/sh".to_owned()),
                args: vec!["-c".to_owned(), "sleep 10".to_owned()],
                position: Some(OFFSCREEN),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("agent");
    frames_until(&ctx, &mut app, "ready", |app| text(app, panel).contains("READY"));
    run_logic_pass(&ctx, &mut app);

    let bridge = crate::app::DeviceRequestBridge::with_root(temp.path().join("requests"));
    bridge.install(app, ctx.clone());
    let mut window = crate::app::BridgeApp::new(Arc::clone(&bridge));

    bridge.with_app(|app| {
        write(app, panel, b"go\n");
        app.board
            .panel_mut(agent)
            .expect("agent")
            .set_agent_status(horizon_core::AgentStatus::Working);
    });
    let mut frame = eframe::Frame::_new_kittest();
    let input = RawInput {
        focused: false,
        ..RawInput::default()
    };
    let _ = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut window, ctx, &mut frame));

    let deadline = Instant::now() + PATIENCE;
    while !bridge.with_app(|app| text(app, panel).contains("ANS:E[1;6R")) {
        bridge.pass_on_ui_thread();
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }

    // Transition agent Working -> Idle while undrawn and verify notification fires.
    bridge.with_app(|app| {
        app.board
            .panel_mut(agent)
            .expect("agent")
            .set_agent_status(horizon_core::AgentStatus::Idle);
    });
    let _ = ctx.run_logic(&input, |ctx| eframe::App::logic(&mut window, ctx, &mut frame));
    bridge.with_app(|app| {
        app.notifications
            .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    });
    let sent = recorder.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
    assert_eq!(sent, vec!["Background review is done"]);
}

#[derive(Clone, Default)]
struct NoticeRecorder(Arc<Mutex<Vec<String>>>);

impl Sink for NoticeRecorder {
    fn send(&self, notice: Notice) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push(notice.body);
    }
}

impl NoticeRecorder {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.lock().unwrap_or_else(PoisonError::into_inner))
    }
}

#[test]
fn undrawn_logic_pass_notifies_claude_hook_needs_you_and_respects_needs_you_only_setting() {
    use horizon_core::agent_work::{HookInput, WorkStore};
    use horizon_core::{Attention, NotificationSetting};

    let (temp, ctx, mut app) = window();
    let recorder = NoticeRecorder::default();
    app.notifications = Notifications::with_sink(Box::new(recorder.clone()));
    let script = temp.path().join("claude-standin.sh");
    std::fs::write(&script, "#!/bin/sh\nprintf 'READY'\nsleep 30\n").expect("script");
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    }
    let workspace = app.board.active_workspace.expect("workspace");
    let claude = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Claude,
                name: Some("Fix the sync".to_owned()),
                command: Some(script.display().to_string()),
                position: Some(OFFSCREEN),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("claude");
    let claude_local = app.board.panel(claude).expect("claude").local_id.clone();

    let store = WorkStore::new(app.session_store.home().root());
    let transcript = temp.path().join("transcript.jsonl");
    std::fs::write(&transcript, "{}\n").expect("transcript");
    store
        .register_owner(&claude_local, PanelKind::Claude, "owner", Some("session"), temp.path())
        .expect("register launch");

    frames_until(&ctx, &mut app, "claude ready", |app| {
        text(app, claude).contains("READY")
    });
    run_logic_pass(&ctx, &mut app);
    assert!(passes_until(&ctx, &mut app, |app| !app.attention.reads()));

    let apply_hook = |prompt_id: &str, event_name: &str, tool_id: Option<&str>, at: i64| {
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": "session",
            "prompt_id": prompt_id,
            "hook_event_name": event_name,
            "tool_use_id": tool_id,
            "cwd": temp.path(),
            "transcript_path": transcript,
        }))
        .expect("hook input");
        store
            .apply_hook(&claude_local, PanelKind::Claude, "owner", &input, at)
            .expect("apply hook");
    };

    app.template_config.features.notifications = NotificationSetting::NeedsYou;
    let base = horizon_core::current_unix_millis();
    apply_hook("prompt-1", "UserPromptSubmit", None, base + 100);
    apply_hook("prompt-1", "PermissionRequest", Some("ask-1"), base + 200);
    assert!(passes_until(&ctx, &mut app, |app| {
        app.panel_attention(&claude_local) == Attention::NeedsYou
    }));
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert_eq!(recorder.take(), vec!["Fix the sync needs you"]);

    apply_hook("prompt-1", "PostToolUse", Some("ask-1"), base + 300);
    apply_hook("prompt-1", "Stop", None, base + 400);
    assert!(passes_until(&ctx, &mut app, |app| {
        app.panel_attention(&claude_local) == Attention::Done
    }));
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP * 2, &ctx);
    assert!(
        recorder.take().is_empty(),
        "NeedsYou setting must suppress Done notification while undrawn"
    );

    app.template_config.features.notifications = NotificationSetting::NeedsYouAndDone;
    apply_hook("prompt-2", "UserPromptSubmit", None, base + 500);
    assert!(passes_until(&ctx, &mut app, |app| {
        app.panel_attention(&claude_local) == Attention::Working
    }));
    apply_hook("prompt-2", "Stop", None, base + 600);
    assert!(passes_until(&ctx, &mut app, |app| {
        app.panel_attention(&claude_local) == Attention::Done
    }));
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP * 3, &ctx);
    assert_eq!(recorder.take(), vec!["Fix the sync is done"]);
}

#[test]
fn undrawn_logic_pass_notifies_codex_title_transitions_and_settles_with_no_repaint_loop() {
    use horizon_core::Attention;
    use horizon_core::agent_work::TITLE_SETTLE_MILLIS;

    let (_temp, ctx, mut app) = window();
    let recorder = NoticeRecorder::default();
    app.notifications = Notifications::with_sink(Box::new(recorder.clone()));
    let workspace = app.board.active_workspace.expect("workspace");
    let codex_script = r#"stty -echo; printf 'READY'; while IFS= read -r t; do printf '\033]0;%s\007' "$t"; done"#;
    let codex = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Codex,
                command: Some("/bin/sh".to_owned()),
                args: vec!["-c".to_owned(), codex_script.to_owned()],
                position: Some(OFFSCREEN),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("codex");
    let codex_local = app.board.panel(codex).expect("codex").local_id.clone();

    frames_until(&ctx, &mut app, "codex ready", |app| text(app, codex).contains("READY"));
    run_logic_pass(&ctx, &mut app);
    assert!(passes_until(&ctx, &mut app, |app| !app.attention.reads()));

    write(&mut app, codex, b"repo\n");
    assert!(passes_until(&ctx, &mut app, |app| {
        app.board.panel(codex).expect("codex").terminal_title == "repo"
    }));
    run_logic_pass(&ctx, &mut app);

    write(&mut app, codex, b"[ ! ] Action Required | Run check | repo\n");
    assert!(passes_until(&ctx, &mut app, |app| {
        app.panel_attention(&codex_local) == Attention::NeedsYou
    }));
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert_eq!(recorder.take(), vec!["repo needs you"]);

    write(&mut app, codex, "\u{280b} repo\n".as_bytes());
    assert!(passes_until(&ctx, &mut app, |app| {
        app.panel_attention(&codex_local) == Attention::Working
    }));
    write(&mut app, codex, b"repo\n");
    assert!(passes_until(&ctx, &mut app, |app| app.attention.has_pending_settle()));
    std::thread::sleep(Duration::from_millis(TITLE_SETTLE_MILLIS.cast_unsigned() + 40));
    run_logic_pass(&ctx, &mut app);
    assert!(!app.attention.has_pending_settle());
    assert_eq!(app.panel_attention(&codex_local), Attention::Done);
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP * 2, &ctx);
    assert_eq!(recorder.take(), vec!["repo is done"]);

    assert!(passes_until(&ctx, &mut app, |app| {
        !unread(app, codex) && !app.attention.reads()
    }));
    assert!(
        app.attention.wait_until_idle(Duration::from_secs(5)),
        "attention worker did not finish trailing repaint hook"
    );
    let delays = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&delays);
    ctx.set_repaint_observer(move |info| seen.lock().unwrap_or_else(PoisonError::into_inner).push(info.delay));
    run_logic_pass(&ctx, &mut app);
    assert!(
        delays.lock().unwrap_or_else(PoisonError::into_inner).is_empty(),
        "settled undrawn board must schedule zero repaints"
    );
}

#[test]
fn undrawn_logic_pass_pushes_changed_pr_links_to_home_and_standalone_publisher() {
    use std::collections::HashMap;

    use horizon_core::agent_work::{LinkedPullRequest, SessionLinkedPullRequests};
    use horizon_core::sync::{SyncHomeConfig, SyncHomeService, SyncPublisher, SyncPublisherConfig};

    let links_for = |number: u64| {
        let mut set = SessionLinkedPullRequests::default();
        set.record(LinkedPullRequest {
            repository: "example/board".into(),
            number,
            linked_at_ms: Some(1_000),
        });
        HashMap::from([("panel-claude".to_owned(), set)])
    };

    let (temp, ctx, mut app) = window();
    settle_startup_background_work(&mut app, &[], |app| run_app_frame(&ctx, app));

    let home_dir = temp.path().join("sync-home");
    std::fs::create_dir_all(&home_dir).expect("create sync home dir");
    let home_cfg = SyncHomeConfig::new(home_dir, "node-undrawn-pr", "Home")
        .with_port(0)
        .with_tailnet_ips(Vec::new())
        .with_agent_models(false);
    let home = Arc::new(Mutex::new(
        SyncHomeService::start(home_cfg).expect("start home service"),
    ));
    app.attach_sync_home_service(Arc::clone(&home));

    let first = links_for(42);
    app.attention.set_linked_pull_requests_for_test(first.clone());
    assert!(
        home.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .linked_pull_requests_snapshot()
            .is_empty()
    );

    run_logic_pass(&ctx, &mut app);
    assert_eq!(
        *home
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .linked_pull_requests_snapshot(),
        first
    );

    let second = links_for(43);
    app.attention.set_linked_pull_requests_for_test(second.clone());
    run_logic_pass(&ctx, &mut app);
    assert_eq!(
        *home
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .linked_pull_requests_snapshot(),
        second
    );

    let detached_home = app.sync.take_test_home_service();
    if let Some(svc) = detached_home {
        svc.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .stop(Duration::from_secs(2));
    }

    let mut pub_cfg = SyncPublisherConfig::new(
        "ws://127.0.0.1:9/sync",
        "tok_0123456789abcdef0123456789abcdef",
        "dev-undrawn",
        "node-undrawn-pr",
        "Home",
    );
    pub_cfg.read_agent_models = false;
    app.sync
        .set_test_standalone_publisher(Some(SyncPublisher::start(pub_cfg).expect("start publisher")));
    assert!(app.sync.test_standalone_pr_links_snapshot().is_empty());

    run_logic_pass(&ctx, &mut app);
    assert_eq!(*app.sync.test_standalone_pr_links_snapshot(), second);

    app.attention.set_linked_pull_requests_for_test(HashMap::new());
    run_logic_pass(&ctx, &mut app);
    assert!(app.sync.test_standalone_pr_links_snapshot().is_empty());

    app.sync.shutdown_bounded(&mut app.board, Duration::from_secs(2));
}
