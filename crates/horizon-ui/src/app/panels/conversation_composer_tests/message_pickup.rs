//! An agent takes its waiting messages between two steps of a turn (`SYNC-255`).

use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use horizon_conversation::{ComposerAction, PROMPT_SUBMIT_ENTER_DELAY};
use horizon_core::agent_work::WorkStore;
use horizon_core::message_pickup::pick_up;
use horizon_core::{PanelAgentState, PanelId, PanelKind, ReportedTurn};

use super::permission_card::CLAUDE_CMD_PERMISSION;
use super::reported_turn::FullScreen;
use super::stop_recovery::{TestClock, feed_screen};
use super::working_send::{BOTH, all_working_and_idle_kinds, queue_two, waiting, working_panel};
use super::{CapturedWrites, HorizonApp, app_with_flag, collect_texts, frame, take_writes, wait_for_conversation};

const NOTHING: [Vec<u8>; 0] = [];
const OWNER: &str = "owner-1";

/// The home folder that the hooks and the app use.
struct Hooks {
    home: tempfile::TempDir,
}

impl Hooks {
    fn of(ctx: &egui::Context, app: &HorizonApp, id: PanelId) -> Self {
        let home = tempfile::tempdir().expect("home");
        let panel = app.board.panel(id).expect("panel");
        WorkStore::new(home.path())
            .register_owner(&panel.local_id, panel.kind, OWNER, None, home.path())
            .expect("launch");
        app.message_pickups.serve(home.path().to_path_buf(), ctx);
        let end = Instant::now() + Duration::from_secs(10);
        let served = || std::fs::read_dir(home.path().join("pickup")).is_ok_and(|entries| entries.count() > 0);
        while !served() {
            assert!(Instant::now() < end, "no socket");
            std::thread::sleep(Duration::from_millis(5));
        }
        Self { home }
    }

    /// The hook of the agent runs, and the agent waits for it.
    fn step_ends(&self, app: &HorizonApp, id: PanelId) -> JoinHandle<Option<String>> {
        let panel = app.board.panel(id).expect("panel");
        let (root, local_id, kind) = (self.home.path().to_path_buf(), panel.local_id.clone(), panel.kind);
        std::thread::spawn(move || pick_up(&root, &local_id, OWNER, kind))
    }
}

/// Run the app until the hook ended or the agent got bytes.
fn until_hook(
    ctx: &egui::Context,
    app: &mut HorizonApp,
    now: Instant,
    hook: &JoinHandle<Option<String>>,
    writes: &CapturedWrites,
) -> Vec<Vec<u8>> {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        app.poll_delayed_composer_writes_at(ctx, now);
        let written = take_writes(writes);
        if !written.is_empty() || hook.is_finished() {
            return written;
        }
        assert!(Instant::now() < end, "the hook does not end");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn every_agent_gets_its_waiting_messages_while_its_hook_waits_and_works_on() {
    for (kind, working_screen, _) in all_working_and_idle_kinds() {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let mut clock = TestClock::new(&ctx);
        let (id, writes) = working_panel(&ctx, &mut app, &clock, kind, working_screen);
        let hooks = Hooks::of(&ctx, &app, id);
        queue_two(&ctx, &mut app, &writes);

        let hook = hooks.step_ends(&app, id);
        let written = until_hook(&ctx, &mut app, clock.now(), &hook, &writes);
        if kind == PanelKind::Agy {
            assert_eq!(written, NOTHING, "Agy keeps a typed message until its turn ends");
            let text = hook.join().expect("hook");
            assert_eq!(text.as_deref(), Some("Use blue\n\nOnly the locks"));
        } else {
            assert_eq!(written, [BOTH.to_vec()], "{kind:?}: one text and no Stop key");
            assert!(!hook.is_finished(), "{kind:?}: the agent waits for the Enter");
            app.poll_delayed_composer_writes_at(&ctx, clock.advance(PROMPT_SUBMIT_ENTER_DELAY));
            assert_eq!(take_writes(&writes), [b"\r".to_vec()], "{kind:?}");
            app.poll_delayed_composer_writes_at(&ctx, clock.now());
            assert_eq!(hook.join().expect("hook"), None, "{kind:?}");
        }
        assert!(waiting(&app, id).is_empty(), "{kind:?}");
        app.poll_delayed_composer_writes_at(&ctx, clock.advance(Duration::from_secs(5)));
        assert_eq!(take_writes(&writes), NOTHING, "{kind:?}: nothing goes out twice");
    }
}

#[test]
fn a_full_screen_agent_gets_its_messages_only_while_it_works() {
    for kind in [PanelKind::Grok, PanelKind::Pi] {
        let mut home = FullScreen::new(kind);
        let hooks = Hooks::of(&home.ctx, &home.app, home.id);
        home.two_wait_while_it_works();
        home.reports(ReportedTurn::Asks);
        let hook = hooks.step_ends(&home.app, home.id);
        let now = Instant::now();
        let written = until_hook(&home.ctx, &mut home.app, now, &hook, &home.writes);
        assert_eq!(written, NOTHING, "{kind:?}: an Enter would answer the question");
        assert_eq!(home.waiting(), [false, false], "{kind:?}");

        home.reports(ReportedTurn::Works);
        let hook = hooks.step_ends(&home.app, home.id);
        let written = until_hook(&home.ctx, &mut home.app, now, &hook, &home.writes);
        assert_eq!(written, [BOTH.to_vec()], "{kind:?}");
        let _ = hook.join();
    }
}

#[test]
fn messages_stay_for_a_kept_queue_a_permission_and_a_send_now() {
    for case in ["kept", "permission", "send now"] {
        let (_temp, ctx, mut app) = app_with_flag(true);
        let clock = TestClock::new(&ctx);
        let (kind, screen, _) = all_working_and_idle_kinds()[0];
        let (id, writes) = working_panel(&ctx, &mut app, &clock, kind, screen);
        let hooks = Hooks::of(&ctx, &app, id);
        queue_two(&ctx, &mut app, &writes);
        match case {
            "kept" => app.execute_composer_actions(&ctx, id, vec![ComposerAction::Interrupt], PanelAgentState::Working),
            "permission" => {
                feed_screen(&mut app, id, CLAUDE_CMD_PERMISSION);
                let _ = wait_for_conversation(&ctx, &mut app, id, "the permission", |conv| {
                    horizon_core::active_permission(conv.current().as_deref()).is_some()
                });
            }
            _ => app.send_home_queue_now(&ctx, id, clock.now()).expect("Send now"),
        }
        let _ = take_writes(&writes);
        let hook = hooks.step_ends(&app, id);
        let written = until_hook(&ctx, &mut app, clock.now(), &hook, &writes);
        assert_eq!(written, NOTHING, "{case}");
        assert_eq!(hook.join().expect("hook"), None, "{case}");
        assert_eq!(waiting(&app, id).len(), 2, "{case}");
    }
}

#[test]
fn the_line_names_the_next_step_after_the_agent_asked_for_messages() {
    let (_temp, ctx, mut app) = app_with_flag(true);
    let clock = TestClock::new(&ctx);
    let (kind, screen, _) = all_working_and_idle_kinds()[0];
    let (id, writes) = working_panel(&ctx, &mut app, &clock, kind, screen);
    let hooks = Hooks::of(&ctx, &app, id);
    let hook = hooks.step_ends(&app, id);
    assert_eq!(hook.join().expect("hook"), None, "nothing waits");

    queue_two(&ctx, &mut app, &writes);
    app.poll_delayed_composer_writes_at(&ctx, clock.now());
    let _ = frame(&ctx, &mut app, Vec::new());
    let output = frame(&ctx, &mut app, Vec::new());
    let texts = collect_texts(&output);
    assert!(
        texts.iter().any(|(text, _)| text == "At Claude's next step"),
        "{texts:?}"
    );
}
