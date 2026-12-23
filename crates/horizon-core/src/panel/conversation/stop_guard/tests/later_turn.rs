//! The stuck-state rule of the Stop guard with a program in a real terminal.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crate::agents::AgentStatus;
use crate::panel::conversation::composer::PanelAgentState;
use crate::panel::conversation::stop_guard::{InterruptPath, StopGuard};
use crate::panel::{Panel, PanelContent, PanelId, PanelKind};
use crate::terminal::{Terminal, TerminalSpawnOptions};
use crate::workspace::WorkspaceId;

const STATUS: &str = "Working (3s • esc to interrupt)";

/// The state that the composer shows while the screen has [`STATUS`] and the
/// panel is quiet at this moment.
fn shown(guard: &StopGuard) -> PanelAgentState {
    guard.effective_agent_state(
        PanelAgentState::Working,
        AgentStatus::Idle,
        Some(STATUS),
        Instant::now(),
    )
}

/// A clock in the status text has the same value again in each turn, so the
/// text alone does not tell that the last Stop is stuck.
#[test]
fn output_of_a_later_turn_shows_the_agent_as_working_when_its_status_repeats() {
    let terminal = Terminal::spawn(TerminalSpawnOptions {
        program: "/bin/sh".to_owned(),
        args: vec!["-c".to_owned(), format!("read line; printf '{STATUS}'; sleep 30")],
        cwd: None,
        rows: 24,
        cols: 80,
        cell_width: 8,
        cell_height: 16,
        scrollback_limit: 256,
        window_id: 43,
        replay_bytes: Vec::new(),
        env: HashMap::new(),
        kitty_keyboard: true,
    })
    .expect("terminal should spawn");
    let mut panel = Panel::from_content(
        PanelId(1),
        WorkspaceId(1),
        PanelKind::Codex,
        PanelContent::Terminal(terminal),
    );
    let stop_at = Instant::now()
        .checked_sub(Duration::from_secs(20))
        .expect("an earlier Instant");
    let _ = panel
        .stop_guard_mut()
        .apply_interrupt(InterruptPath::ComposerWhileWorking, Some(STATUS), stop_at);
    let _ = panel.process_output();
    assert_eq!(
        shown(panel.stop_guard()),
        PanelAgentState::WaitingForInput,
        "a stuck screen with no output after the Stop shows Send"
    );

    panel.write_input(b"\n");
    let deadline = Instant::now() + Duration::from_secs(10);
    while !panel
        .terminal()
        .is_some_and(|terminal| terminal.last_lines_text(24).contains(STATUS))
        || !panel.process_output().activity.terminal
    {
        assert!(Instant::now() < deadline, "the program must print the status");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(shown(panel.stop_guard()), PanelAgentState::Working);

    let terminal = panel.terminal_mut().expect("terminal");
    assert!(terminal.shutdown_with_timeout(Duration::from_secs(2)));
}
