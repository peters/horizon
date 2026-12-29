//! Desktop notifications for agent attention transitions while no Horizon
//! window has desktop focus: which states send a line, which send nothing, and
//! how settings and focus interact with `Attention`.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use egui::Context;
use horizon_core::agent_work::{TITLE_SETTLE_MILLIS, TurnLedger, TurnState};
use horizon_core::notify::{GROUP, Notice, Sink, System};
use horizon_core::{
    AgentStatus, Attention, Config, NotificationSetting, PanelId, PanelKind, PanelOptions, StartupDecision,
};

use crate::app::test_support::{raw_input, run_app_frame_with_input, test_app_with_config_and_startup};

use super::Notifications;

#[derive(Clone, Default)]
struct Recorder {
    sent: Arc<Mutex<Vec<Notice>>>,
    available: Option<bool>,
}

impl Sink for Recorder {
    fn send(&self, notice: Notice) {
        self.sent.lock().unwrap_or_else(PoisonError::into_inner).push(notice);
    }

    fn available(&self) -> Option<bool> {
        self.available
    }
}

impl Recorder {
    fn lines(&self) -> Vec<String> {
        self.sent
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|notice| notice.body.clone())
            .collect()
    }
}

fn ledger(state: TurnState, updated_at_millis: i64) -> TurnLedger {
    let mut ledger = TurnLedger::default();
    ledger.session_id = "session".into();
    ledger.prompt_id = Some("prompt".into());
    ledger.state = state;
    ledger.updated_at_millis = updated_at_millis;
    ledger
}

fn app_with(setting: NotificationSetting) -> (tempfile::TempDir, Context, crate::app::HorizonApp, Recorder) {
    let mut config = Config::default();
    config.features.notifications = setting;
    let (temp, ctx, mut app) = test_app_with_config_and_startup(
        &config,
        StartupDecision::Ephemeral {
            runtime_state: Box::new(horizon_core::RuntimeState::default()),
        },
    );
    let recorder = Recorder::default();
    app.notifications = Notifications::with_sink(Box::new(recorder.clone()));
    (temp, ctx, app, recorder)
}

fn standin_program(home_root: &std::path::Path) -> String {
    let script = home_root.join("agent-standin.sh");
    if !script.exists() {
        let _ = std::fs::create_dir_all(home_root);
        std::fs::write(&script, "#!/bin/sh\nsleep 30\n").expect("standin script");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("chmod standin");
        }
    }
    script.display().to_string()
}

fn agent_panel(app: &mut crate::app::HorizonApp, workspace: horizon_core::WorkspaceId, name: &str) -> PanelId {
    let command = standin_program(app.session_store.home().root());
    app.board
        .create_panel(
            PanelOptions {
                name: Some(name.to_owned()),
                kind: PanelKind::Claude,
                command: Some(command),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("panel")
}

fn local_id(app: &crate::app::HorizonApp, panel: PanelId) -> String {
    app.board.panel(panel).expect("panel").local_id.clone()
}

fn focus(ctx: &Context, app: &mut crate::app::HorizonApp, focused: bool) {
    let mut input = raw_input([1400.0, 900.0], None);
    input.focused = focused;
    let _ = run_app_frame_with_input(ctx, app, input);
    assert_eq!(super::window_in_front(ctx), focused, "the frame heard the focus");
}

fn change_and_poll(app: &mut crate::app::HorizonApp, ctx: &Context, panel: PanelId, state: TurnState) {
    let local = local_id(app, panel);
    app.apply_attention_values(
        vec![(panel, local, Some(ledger(state, horizon_core::current_unix_millis())))],
        ctx,
    );
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, ctx);
}

#[test]
fn a_change_while_horizon_is_in_front_sends_nothing() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    focus(&ctx, &mut app, true);
    change_and_poll(&mut app, &ctx, panel, TurnState::Blocked);
    assert_eq!(app.panel_attention(&local_id(&app, panel)), Attention::NeedsYou);
    assert!(recorder.lines().is_empty());
}

#[test]
fn unfocused_needs_you_and_done_transitions_honor_notification_settings() {
    for (setting, expected_done) in [
        (NotificationSetting::NeedsYou, Vec::new()),
        (
            NotificationSetting::NeedsYouAndDone,
            vec!["Write the docs is done".to_owned()],
        ),
    ] {
        let (_temp, ctx, mut app, recorder) = app_with(setting);
        let workspace = app.board.create_workspace("Lane");
        let asking = agent_panel(&mut app, workspace, "Fix the sync");
        let finishing = agent_panel(&mut app, workspace, "Write the docs");
        // Keep board keyboard focus on `finishing` while the desktop window loses
        // focus (the normal Alt-Tab workflow) to prove Done is not swallowed.
        app.board.focused = Some(finishing);
        focus(&ctx, &mut app, false);
        app.board.focused = Some(finishing);

        change_and_poll(&mut app, &ctx, asking, TurnState::Blocked);
        assert_eq!(app.panel_attention(&local_id(&app, asking)), Attention::NeedsYou);
        assert_eq!(
            recorder.lines(),
            vec!["Fix the sync needs you"],
            "NeedsYou must send under {setting:?}"
        );

        recorder.sent.lock().unwrap_or_else(PoisonError::into_inner).clear();
        // Advance past SPACING so the next group sends at `now + GROUP`.
        std::thread::sleep(Duration::from_millis(10));

        let now = horizon_core::current_unix_millis();
        let finish_local = local_id(&app, finishing);
        app.apply_attention_values(
            vec![(
                finishing,
                finish_local.clone(),
                Some(ledger(TurnState::Working, now - 2)),
            )],
            &ctx,
        );
        app.apply_attention_values(
            vec![(
                finishing,
                finish_local.clone(),
                Some(ledger(TurnState::Finished, now - 1)),
            )],
            &ctx,
        );
        assert_eq!(app.panel_attention(&finish_local), Attention::Done);
        app.notifications
            .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP * 2, &ctx);
        assert_eq!(recorder.lines(), expected_done, "Done behavior under {setting:?}");
    }
}

#[test]
fn codex_title_needs_you_and_settled_done_notify_without_double_firing_working_fallback() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let codex = app
        .board
        .create_panel(
            PanelOptions {
                kind: PanelKind::Codex,
                command: Some("/bin/sh".to_owned()),
                args: vec!["-c".to_owned(), "sleep 5".to_owned()],
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("codex");
    let local = local_id(&app, codex);
    focus(&ctx, &mut app, false);

    // Initial plain title marks the Codex launch ready past startup spinners.
    app.board.panel_mut(codex).expect("codex").terminal_title = "repo".to_owned();
    app.refresh_attention(&ctx);

    {
        let panel = app.board.panel_mut(codex).expect("codex");
        panel.terminal_title = "[ ! ] Action Required | Create a file | repo".to_owned();
        panel.set_agent_status(AgentStatus::Working);
    }
    app.refresh_attention(&ctx);
    assert_eq!(app.panel_attention(&local), Attention::NeedsYou);
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert_eq!(recorder.lines(), vec!["repo needs you"]);

    recorder.sent.lock().unwrap_or_else(PoisonError::into_inner).clear();
    app.board.panel_mut(codex).expect("codex").terminal_title = "\u{280b} repo".to_owned();
    app.refresh_attention(&ctx);
    assert_eq!(app.panel_attention(&local), Attention::Working);

    {
        let panel = app.board.panel_mut(codex).expect("codex");
        panel.terminal_title = "repo".to_owned();
        panel.set_agent_status(AgentStatus::Idle);
    }
    app.refresh_attention(&ctx);
    assert!(app.attention.has_pending_settle());
    assert!(!app.notifications.waiting(), "plain title has not settled yet");

    std::thread::sleep(Duration::from_millis(TITLE_SETTLE_MILLIS.cast_unsigned() + 30));
    app.refresh_attention(&ctx);
    assert!(!app.attention.has_pending_settle());
    assert_eq!(app.panel_attention(&local), Attention::Done);
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP * 2, &ctx);
    assert_eq!(recorder.lines(), vec!["repo is done"]);
}

#[test]
fn multiple_workspaces_include_workspace_name_on_single_change() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let other = app.board.create_workspace("Docs");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    let _other_panel = agent_panel(&mut app, other, "Keep workspace alive");
    focus(&ctx, &mut app, false);
    change_and_poll(&mut app, &ctx, panel, TurnState::Blocked);
    assert_eq!(app.board.workspaces.len(), 2);
    assert_eq!(recorder.lines(), vec!["Fix the sync needs you \u{00B7} Lane"]);
}

#[test]
fn several_changes_become_one_count() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let panels = [
        agent_panel(&mut app, workspace, "Fix the sync"),
        agent_panel(&mut app, workspace, "Write the docs"),
        agent_panel(&mut app, workspace, "Run the tests"),
    ];
    focus(&ctx, &mut app, false);
    for panel in panels {
        let local = local_id(&app, panel);
        app.apply_attention_values(
            vec![(
                panel,
                local,
                Some(ledger(TurnState::Blocked, horizon_core::current_unix_millis())),
            )],
            &ctx,
        );
    }
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert_eq!(recorder.lines(), vec!["3 agents need you"]);
}

#[test]
fn unhooked_agent_status_transition_from_working_to_idle_notifies_done() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let panel = app
        .board
        .create_panel(
            PanelOptions {
                name: Some("Agent review".to_owned()),
                kind: PanelKind::Agy,
                command: Some("/bin/sh".to_owned()),
                args: vec!["-c".to_owned(), "sleep 5".to_owned()],
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("panel");
    focus(&ctx, &mut app, false);

    app.board
        .panel_mut(panel)
        .expect("panel")
        .set_agent_status(AgentStatus::Working);
    app.refresh_attention(&ctx);
    assert!(!app.notifications.waiting());

    app.board
        .panel_mut(panel)
        .expect("panel")
        .set_agent_status(AgentStatus::Idle);
    app.refresh_attention(&ctx);
    assert!(app.notifications.waiting());
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert_eq!(recorder.lines(), vec!["Agent review is done"]);
}

#[test]
fn a_panel_that_the_person_marked_unread_sends_nothing() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let panel = agent_panel(&mut app, workspace, "Write the docs");
    focus(&ctx, &mut app, false);
    app.mark_panel_unread(panel);
    assert_eq!(app.panel_attention(&local_id(&app, panel)), Attention::Done);
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert!(recorder.lines().is_empty());
}

#[test]
fn the_setting_off_sends_nothing() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::Off);
    let workspace = app.board.create_workspace("Lane");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    focus(&ctx, &mut app, false);
    change_and_poll(&mut app, &ctx, panel, TurnState::Blocked);
    assert_eq!(app.panel_attention(&local_id(&app, panel)), Attention::NeedsYou);
    assert!(recorder.lines().is_empty());
}

#[test]
fn a_person_who_comes_back_inside_the_two_seconds_gets_no_notification_and_clears_focused_done() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let panel = agent_panel(&mut app, workspace, "Write the docs");
    app.board.focused = Some(panel);
    focus(&ctx, &mut app, true);
    app.board.focused = Some(panel);
    focus(&ctx, &mut app, false);
    app.board.focused = Some(panel);

    let now = horizon_core::current_unix_millis();
    let local = local_id(&app, panel);
    app.apply_attention_values(
        vec![(panel, local.clone(), Some(ledger(TurnState::Working, now - 2)))],
        &ctx,
    );
    app.apply_attention_values(
        vec![(panel, local.clone(), Some(ledger(TurnState::Finished, now - 1)))],
        &ctx,
    );
    assert_eq!(app.panel_attention(&local), Attention::Done);
    assert!(app.notifications.waiting());

    focus(&ctx, &mut app, true);
    assert!(!app.notifications.waiting());
    assert_eq!(app.panel_attention(&local), Attention::Idle);
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert!(recorder.lines().is_empty());
}

#[test]
fn a_detached_workspace_window_with_focus_counts_as_horizon_in_front() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let other = app.board.create_workspace("Elsewhere");
    let panel = agent_panel(&mut app, workspace, "Fix the sync");
    let _other_panel = agent_panel(&mut app, other, "Other");
    let local = app.board.workspace(other).expect("workspace").local_id.clone();
    app.detach_workspace(other);
    app.board.focused = None;

    let mut input = raw_input([1400.0, 900.0], None);
    input.focused = false;
    input
        .viewports
        .entry(egui::ViewportId(egui::Id::unique((
            "detached_workspace",
            local.as_str(),
        ))))
        .or_default()
        .focused = Some(true);
    let _ = run_app_frame_with_input(&ctx, &mut app, input);
    assert!(super::window_in_front(&ctx));

    change_and_poll(&mut app, &ctx, panel, TurnState::Blocked);
    assert_eq!(app.panel_attention(&local_id(&app, panel)), Attention::NeedsYou);
    assert!(recorder.lines().is_empty());
}

#[test]
fn the_sentence_of_a_computer_without_the_program_is_the_line_of_the_setting() {
    let (_temp, _ctx, mut app, _recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    assert_eq!(app.notifications.missing_program_sentence(), None);
    let absent = Recorder {
        available: Some(false),
        ..Recorder::default()
    };
    app.notifications = Notifications::with_sink(Box::new(absent));
    let program = if cfg!(target_os = "macos") {
        "osascript"
    } else {
        "notify-send"
    };
    assert_eq!(horizon_core::notify::program_name(System::of_this_computer()), program);
    assert_eq!(
        app.notifications.missing_program_sentence().as_deref(),
        Some(format!("{program} is not installed").as_str())
    );
}

#[test]
fn a_change_of_a_panel_that_left_the_board_tells_nothing() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let _ = app.board.create_workspace("Lane");
    focus(&ctx, &mut app, false);
    app.note_attention_changes(vec![("gone".to_owned(), Attention::NeedsYou)], &ctx);
    assert!(!app.notifications.waiting());
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert!(recorder.lines().is_empty());
}

#[test]
fn background_job_count_change_gives_no_desktop_notification_or_push_prompt() {
    let (_temp, ctx, mut app, recorder) = app_with(NotificationSetting::NeedsYouAndDone);
    let workspace = app.board.create_workspace("Lane");
    let panel = agent_panel(&mut app, workspace, "Check tide offsets");
    let local = local_id(&app, panel);
    focus(&ctx, &mut app, false);

    let now = horizon_core::current_unix_millis();
    assert!(app.apply_attention_values(
        vec![(panel, local.clone(), Some(ledger(TurnState::Working, now - 30)))],
        &ctx,
    ));

    let mut three_jobs = ledger(TurnState::Finished, now - 20);
    three_jobs.background_tasks = 3;
    assert!(app.apply_attention_values(vec![(panel, local.clone(), Some(three_jobs))], &ctx));
    assert_eq!(app.panel_attention(&local), Attention::Background);
    assert_eq!(app.attention.board().background_tasks(&local), 3);
    assert!(!app.notifications.waiting());
    assert!(app.collect_push_alert_prompts().is_empty());

    let version_before = app.attention.version();
    let mut two_jobs = ledger(TurnState::Finished, now - 10);
    two_jobs.background_tasks = 2;
    assert!(
        app.apply_attention_values(vec![(panel, local.clone(), Some(two_jobs.clone()))], &ctx),
        "changing background job count from 3 to 2 reports a change through apply_attention_values"
    );
    assert_ne!(app.attention.version(), version_before);
    assert_eq!(app.panel_attention(&local), Attention::Background);
    assert_eq!(app.attention.board().background_tasks(&local), 2);
    assert!(!app.notifications.waiting());
    app.notifications
        .poll(app.board.workspaces.len() > 1, Instant::now() + GROUP, &ctx);
    assert!(recorder.lines().is_empty());
    assert!(app.collect_push_alert_prompts().is_empty());

    assert!(
        !app.apply_attention_values(vec![(panel, local, Some(two_jobs))], &ctx),
        "unchanged background job count reports no change"
    );
}
