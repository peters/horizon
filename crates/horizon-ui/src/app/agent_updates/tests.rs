use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::agent_update::{AgentActivity, AgentUpdateProbe, OutdatedProgram};
use horizon_core::agent_work::{TurnLedger, TurnState};
use horizon_core::{PanelId, PanelKind, PanelOptions, current_unix_millis};

use super::{AgentCheck, UpdateHost, UpdateWait};
use crate::app::HorizonApp;
use crate::app::test_support::{end_board_programs, test_app};

/// A Claude panel whose program is a stand-in that waits for input.
fn standin_claude(app: &mut HorizonApp, temp: &Path) -> PanelId {
    use std::os::unix::fs::PermissionsExt;
    let standin = temp.join("claude");
    std::fs::write(
        &standin,
        "#!/bin/sh\nprintf 'AGENT_READY\\n'\ncat >/dev/null 2>&1 || true\n",
    )
    .expect("write");
    std::fs::set_permissions(&standin, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let workspace = app.board.ensure_workspace();
    let panel_id = app
        .create_panel_with_options(
            PanelOptions {
                kind: PanelKind::Claude,
                command: Some(standin.display().to_string()),
                cwd: Some(temp.to_path_buf()),
                ..PanelOptions::default()
            },
            workspace,
        )
        .expect("claude panel");
    app.settle_panel_starts();
    app.board.focused = None;
    app.template_config.features.restart_updated_agents = true;
    app.agent_updates.focus_waits = true;
    panel_id
}

/// Records that the agent of `panel_id` worked and ended its turn `ago`.
fn ended_turn(app: &mut HorizonApp, panel_id: PanelId, ago: Duration) {
    let local_id = app.board.panel(panel_id).expect("panel").local_id.clone();
    let ended = current_unix_millis() - i64::try_from(ago.as_millis()).expect("millis");
    let board = app.attention.board_mut_for_test();
    board.observe_working(&local_id, true, false, ended - 1_000);
    board.observe_working(&local_id, false, false, ended);
}

fn working(app: &mut HorizonApp, panel_id: PanelId) {
    let local_id = app.board.panel(panel_id).expect("panel").local_id.clone();
    app.attention
        .board_mut_for_test()
        .observe_working(&local_id, true, false, current_unix_millis());
}

/// Records through the hook ledger that the agent of `panel_id` ended its
/// turn `ago` with `tasks` background tasks.
fn ended_hooked_turn(app: &mut HorizonApp, panel_id: PanelId, ago: Duration, tasks: u32) {
    let local_id = app.board.panel(panel_id).expect("panel").local_id.clone();
    let ended = current_unix_millis() - i64::try_from(ago.as_millis()).expect("millis");
    let mut ledger = TurnLedger::default();
    ledger.session_id = "session".into();
    ledger.prompt_id = Some("prompt".into());
    ledger.state = TurnState::Finished;
    ledger.updated_at_millis = ended;
    ledger.state_changed_at_millis = ended;
    ledger.background_tasks = tasks;
    app.attention
        .board_mut_for_test()
        .observe_ledger(&local_id, &ledger, ended);
}

fn outdated(app: &HorizonApp, panel_id: PanelId, executable: &str) -> AgentCheck {
    let mut check = current(app, panel_id);
    check.outdated = Some(OutdatedProgram {
        pid: check.probe.root_pid(),
        executable: PathBuf::from(executable),
    });
    check
}

fn current(app: &HorizonApp, panel_id: PanelId) -> AgentCheck {
    let probe = AgentUpdateProbe::of(app.board.panel(panel_id).expect("panel")).expect("probe");
    AgentCheck {
        probe,
        outdated: None,
        activity: None,
    }
}

/// `check` with a sample of an agent process that has used `cpu_ticks`.
fn with_activity(mut check: AgentCheck, cpu_ticks: u64, child_work: bool) -> AgentCheck {
    check.activity = Some(AgentActivity {
        pid: check.probe.root_pid(),
        start_time: 1,
        cpu_ticks,
        child_work,
    });
    check
}

#[test]
fn an_idle_panel_on_an_older_program_restarts_once_for_each_program() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());
    ended_turn(&mut app, panel_id, Duration::from_mins(3));

    let found = outdated(&app, panel_id, "/old/claude-1");
    app.restart_outdated_agents(vec![found.clone()]);
    assert_eq!(app.panels_to_restart, vec![panel_id]);

    app.panels_to_restart.clear();
    app.restart_outdated_agents(vec![found]);
    assert!(
        app.panels_to_restart.is_empty(),
        "the same old program does not restart the panel again"
    );

    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude-2")]);
    assert_eq!(app.panels_to_restart, vec![panel_id]);
    app.panels_to_restart.clear();
    end_board_programs(&mut app);
}

#[test]
fn a_second_update_in_place_restarts_the_panel_again() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());
    ended_turn(&mut app, panel_id, Duration::from_mins(3));
    let replaced = "/opt/agent/claude (deleted)";

    app.restart_outdated_agents(vec![outdated(&app, panel_id, replaced)]);
    assert_eq!(app.panels_to_restart, vec![panel_id]);
    app.panels_to_restart.clear();

    app.restart_outdated_agents(vec![current(&app, panel_id)]);
    assert!(
        app.agent_updates.restarted_from.is_empty(),
        "a current program ends the guard"
    );

    app.restart_outdated_agents(vec![outdated(&app, panel_id, replaced)]);
    assert_eq!(
        app.panels_to_restart,
        vec![panel_id],
        "the next update in place shows the same path and restarts the panel again"
    );
    app.panels_to_restart.clear();
    end_board_programs(&mut app);
}

#[test]
fn a_panel_that_a_person_can_use_now_waits() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());

    ended_turn(&mut app, panel_id, Duration::from_secs(30));
    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude")]);
    assert!(app.panels_to_restart.is_empty(), "idle for too short a time");
    assert_eq!(app.agent_updates.waits.get(&panel_id), Some(&UpdateWait::IdleTooShort));

    ended_turn(&mut app, panel_id, Duration::from_mins(3));
    app.board.focused = Some(panel_id);
    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude")]);
    assert!(app.panels_to_restart.is_empty(), "the focused panel of a window");
    assert_eq!(app.agent_updates.waits.get(&panel_id), Some(&UpdateWait::Focused));
    app.agent_updates.focus_waits = false;
    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude-windowless")]);
    assert_eq!(
        app.panels_to_restart,
        vec![panel_id],
        "a windowless home has no local person at its focused panel"
    );
    app.panels_to_restart.clear();
    app.agent_updates.focus_waits = true;

    app.board.focused = None;
    working(&mut app, panel_id);
    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude")]);
    assert!(app.panels_to_restart.is_empty(), "a working agent");
    assert_eq!(app.agent_updates.waits.get(&panel_id), Some(&UpdateWait::Working));

    ended_turn(&mut app, panel_id, Duration::from_mins(3));
    app.template_config.features.restart_updated_agents = false;
    let ctx = egui::Context::default();
    app.poll_agent_updates(&ctx, UpdateHost::Window);
    assert!(!app.agent_updates.checking, "no check with the feature off");
    end_board_programs(&mut app);
}

#[test]
fn a_panel_that_the_check_skips_loses_its_wait() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());
    let ctx = egui::Context::default();

    working(&mut app, panel_id);
    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude")]);
    assert_eq!(app.agent_updates.wait_for(panel_id), Some(UpdateWait::Working));

    app.panels_to_restart.push(panel_id);
    app.poll_agent_updates(&ctx, UpdateHost::Window);
    assert_eq!(
        app.agent_updates.wait_for(panel_id),
        None,
        "a panel that restarts has no wait"
    );

    app.panels_to_restart.clear();
    app.agent_updates.next_check = None;
    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude")]);
    assert_eq!(app.agent_updates.wait_for(panel_id), Some(UpdateWait::Working));
    let check = outdated(&app, panel_id, "/old/claude");
    app.panels_to_restart.push(panel_id);
    app.restart_outdated_agents(vec![check]);
    assert_eq!(
        app.agent_updates.wait_for(panel_id),
        None,
        "a skipped panel in a check has no wait"
    );
    app.panels_to_restart.clear();
    end_board_programs(&mut app);
}

#[test]
fn a_check_reads_the_programs_off_the_ui_thread_and_finds_a_current_one() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());
    ended_turn(&mut app, panel_id, Duration::from_mins(3));
    let ctx = egui::Context::default();

    app.poll_agent_updates(&ctx, UpdateHost::Window);
    assert!(app.agent_updates.checking, "an idle agent panel starts a check");
    app.poll_agent_updates(&ctx, UpdateHost::Window);
    app.settle_browser_host_io();
    assert!(!app.agent_updates.checking);
    assert!(
        app.panels_to_restart.is_empty(),
        "the stand-in runs the current program"
    );
    end_board_programs(&mut app);
}

#[test]
fn an_agent_that_has_not_worked_since_the_start_restarts_after_two_idle_checks_apart() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());
    let ctx = egui::Context::default();

    app.poll_agent_updates(&ctx, UpdateHost::Windowless);
    app.settle_browser_host_io();
    let first = *app
        .agent_updates
        .idle_since
        .get(&panel_id)
        .expect("the first check notes the idle panel");
    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude")]);
    assert!(
        app.panels_to_restart.is_empty(),
        "an agent with no time of its own waits for the checks"
    );

    let earlier = first.checked_sub(Duration::from_mins(3)).expect("earlier instant");
    app.agent_updates.idle_since.insert(panel_id, earlier);
    app.restart_outdated_agents(vec![outdated(&app, panel_id, "/old/claude")]);
    assert_eq!(app.panels_to_restart, vec![panel_id]);

    app.panels_to_restart.clear();
    working(&mut app, panel_id);
    app.agent_updates.next_check = None;
    app.poll_agent_updates(&ctx, UpdateHost::Windowless);
    app.settle_browser_host_io();
    assert!(
        !app.agent_updates.idle_since.contains_key(&panel_id),
        "a working agent starts its idle time again"
    );
    end_board_programs(&mut app);
}

#[test]
fn an_idle_panel_waits_while_its_agent_process_works() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());
    ended_turn(&mut app, panel_id, Duration::from_mins(3));
    let start = Instant::now();
    let minute = |n: u64| start + Duration::from_mins(n);
    let check = |app: &HorizonApp, cpu_ticks, child_work| {
        with_activity(outdated(app, panel_id, "/old/claude"), cpu_ticks, child_work)
    };

    app.restart_outdated_agents_at(vec![check(&app, 100, true)], minute(0));
    assert!(
        app.panels_to_restart.is_empty(),
        "a tool call without output runs under an agent that shows idle"
    );
    assert_eq!(app.agent_updates.waits.get(&panel_id), Some(&UpdateWait::Working));

    app.restart_outdated_agents_at(vec![check(&app, 900, false)], minute(1));
    assert!(
        app.panels_to_restart.is_empty(),
        "a sub-agent in the agent process uses CPU"
    );
    assert_eq!(app.agent_updates.waits.get(&panel_id), Some(&UpdateWait::Working));

    app.restart_outdated_agents_at(vec![check(&app, 905, false)], minute(2));
    assert_eq!(
        app.panels_to_restart,
        vec![panel_id],
        "the agent process is quiet and has no tool child"
    );
    app.panels_to_restart.clear();
    end_board_programs(&mut app);
}

#[test]
fn background_work_waits_until_the_agent_process_has_been_quiet() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());
    ended_hooked_turn(&mut app, panel_id, Duration::from_mins(45), 1);
    let start = Instant::now();
    let minute = |n: u64| start + Duration::from_mins(n);
    let check = |app: &HorizonApp, cpu_ticks, child_work| {
        with_activity(outdated(app, panel_id, "/old/claude"), cpu_ticks, child_work)
    };

    app.restart_outdated_agents_at(vec![check(&app, 100, false)], minute(0));
    assert!(app.panels_to_restart.is_empty(), "one sample is not enough");
    assert_eq!(
        app.agent_updates.waits.get(&panel_id),
        Some(&UpdateWait::BackgroundWork)
    );
    app.restart_outdated_agents_at(vec![check(&app, 110, false)], minute(5));
    assert!(app.panels_to_restart.is_empty(), "quiet for five minutes");

    app.restart_outdated_agents_at(vec![check(&app, 110, true)], minute(11));
    assert!(
        app.panels_to_restart.is_empty(),
        "a background shell under the agent ends the quiet time"
    );
    app.restart_outdated_agents_at(vec![check(&app, 115, false)], minute(12));
    app.restart_outdated_agents_at(vec![check(&app, 900, false)], minute(18));
    assert!(app.panels_to_restart.is_empty(), "a sub-agent that works");

    app.restart_outdated_agents_at(vec![check(&app, 905, false)], minute(19));
    app.restart_outdated_agents_at(vec![check(&app, 920, false)], minute(27));
    assert!(app.panels_to_restart.is_empty(), "quiet for nine minutes");
    app.restart_outdated_agents_at(vec![check(&app, 922, false)], minute(28));
    assert_eq!(
        app.panels_to_restart,
        vec![panel_id],
        "quiet for ten minutes after the turn ended long ago"
    );
    assert!(!app.agent_updates.waits.contains_key(&panel_id));
    app.panels_to_restart.clear();
    end_board_programs(&mut app);
}

#[test]
fn background_work_of_a_recent_turn_waits_even_when_quiet() {
    let (temp, mut app) = test_app();
    let panel_id = standin_claude(&mut app, temp.path());
    ended_hooked_turn(&mut app, panel_id, Duration::from_mins(15), 1);
    let start = Instant::now();
    let check = |app: &HorizonApp| with_activity(outdated(app, panel_id, "/old/claude"), 7, false);

    app.restart_outdated_agents_at(vec![check(&app)], start);
    app.restart_outdated_agents_at(vec![check(&app)], start + Duration::from_mins(12));
    assert!(
        app.panels_to_restart.is_empty(),
        "the turn ended less than thirty minutes ago"
    );
    assert_eq!(
        app.agent_updates.waits.get(&panel_id),
        Some(&UpdateWait::BackgroundWork)
    );

    ended_hooked_turn(&mut app, panel_id, Duration::from_mins(3), 0);
    app.restart_outdated_agents_at(vec![check(&app)], start + Duration::from_mins(13));
    assert!(
        app.agent_updates.quiet.contains_key(&panel_id),
        "an idle panel keeps the samples of its agent process"
    );
    assert_eq!(
        app.panels_to_restart,
        vec![panel_id],
        "an idle panel restarts as before"
    );
    app.panels_to_restart.clear();
    end_board_programs(&mut app);
}
