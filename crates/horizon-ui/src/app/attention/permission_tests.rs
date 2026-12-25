//! The published permission of a live agent that repaints all the time (SYNC-28).
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use horizon_core::agent_work::{HookInput, WorkStore};
use horizon_core::sync::SyncAttention;
use horizon_core::{Attention, PanelId, PanelKind, PanelOptions, current_unix_millis};

use crate::app::HorizonApp;
use crate::app::test_support::test_app;

/// A loaded machine needs more than the usual half second.
pub(in crate::app) const LIMIT: Duration = Duration::from_secs(20);

const PROMPT: &str =
    include_str!("../../../../horizon-conversation/tests/fixtures/claude-2-1-355-command-60-columns.txt");

/// Draws the prompt, then work until the next gate, and then the same prompt again. A counter changes ten times each
/// second in all three parts. The title spins only during the work. With the file `quiet`, the work is drawn one time.
const AGENT: &str = r#"#!/bin/sh
cd "$(dirname "$0")"
draw() {
  n=0
  while [ ! -f "$2" ]; do
    n=$((n + 1))
    mark=✳
    [ "$1" = work ] && mark=$([ $((n % 2)) = 0 ] && echo ◐ || echo ◑)
    printf '\033]0;%s Fix the tide table\007' "$mark"
    printf '\033[H\033[J'; cat "$1"; printf '\033[60;1H%s' "$n"
    while [ "$1" = work ] && [ -f quiet ] && [ ! -f "$2" ]; do sleep 0.1; done
    sleep 0.1
  done
}
stty -echo
draw prompt approved
draw work asked
draw prompt end
"#;

const WORK: &str = "\x1b[38;2;255;255;255m●\x1b[39m \x1b[1mBash\x1b[0m(make tide)\r\n  ⎿  Running…\r\n\r\n\
    \x1b[38;2;215;119;87m✽\x1b[39m \x1b[38;2;215;119;87mWorking…\x1b[39m \x1b[38;2;153;153;153m(3s · esc to interrupt)\x1b[39m\r\n\r\n\
    ────────────────────\r\n❯\u{a0}\r\n────────────────────\r\n";

pub(in crate::app) fn agent(app: &mut HorizonApp, directory: &Path) -> PanelId {
    let prompt = PROMPT.replace("\\x1b", "\x1b").trim_end().replace('\n', "\r\n");
    std::fs::write(directory.join("prompt"), prompt).expect("prompt");
    std::fs::write(directory.join("work"), WORK).expect("work");
    let script = directory.join("agent.sh");
    std::fs::write(&script, AGENT).expect("agent");
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).expect("mode");
    let workspace = app.board.create_workspace("Studio");
    let options = PanelOptions {
        kind: PanelKind::Claude,
        command: Some(script.display().to_string()),
        cwd: Some(directory.to_path_buf()),
        rows: 60,
        cols: 100,
        ..PanelOptions::default()
    };
    app.board.create_panel(options, workspace).expect("panel")
}

fn pass(app: &mut HorizonApp) {
    let _ = app.board.process_output();
    app.refresh_attention(&egui::Context::default());
    std::thread::sleep(Duration::from_millis(20));
}

/// Waits until the published panel has `attention`, and gives its prompt ID.
fn published(app: &mut HorizonApp, attention: SyncAttention) -> Option<String> {
    let started = Instant::now();
    loop {
        pass(app);
        let panel = app.next_sync_catalog().and_then(|mut catalog| catalog.panels.pop());
        if let Some(panel) = panel.filter(|panel| panel.summary.attention == attention as i32) {
            return panel.active_prompt.map(|prompt| prompt.prompt_id);
        }
        assert!(started.elapsed() < LIMIT, "the panel never showed {attention:?}");
    }
}

/// The hook events of a turn that asks for a permission. Gives the local ID of the panel.
pub(in crate::app) fn request_permission(app: &mut HorizonApp, directory: &Path, panel: PanelId) -> String {
    let local = app.board.panel(panel).expect("panel").local_id.clone();
    let store = WorkStore::new(app.session_store.home().root());
    store
        .register_owner(&local, PanelKind::Claude, "owner", Some("s1"), directory)
        .expect("owner");
    let transcript = directory.join("transcript.jsonl");
    std::fs::write(&transcript, "{}\n").expect("transcript");
    for (at, name, tool) in [
        (1_000, "UserPromptSubmit", None),
        (1_010, "PreToolUse", Some("one")),
        (1_020, "PermissionRequest", None),
    ] {
        let input: HookInput = serde_json::from_value(serde_json::json!({
            "session_id": "s1", "prompt_id": "p1", "hook_event_name": name, "tool_use_id": tool,
            "tool_name": "Bash", "tool_input": {"command": "make tide"}, "cwd": directory,
            "transcript_path": transcript,
        }))
        .expect("hook");
        store
            .apply_hook(&local, PanelKind::Claude, "owner", &input, at)
            .expect("hook");
    }
    local
}

/// A board with one agent whose open prompt was published and seen.
fn waiting() -> (tempfile::TempDir, HorizonApp, String, String) {
    let (directory, mut app) = test_app();
    let panel = agent(&mut app, directory.path());
    let local = request_permission(&mut app, directory.path(), panel);
    let first = published(&mut app, SyncAttention::NeedsYou).expect("prompt");
    let started = Instant::now();
    while app.attention.board().open_menu(&local).is_none() {
        assert!(started.elapsed() < LIMIT, "the screen never showed the prompt");
        pass(&mut app);
    }
    (directory, app, local, first)
}

/// The person presses the key of the first choice, and then the agent works.
pub(in crate::app) fn approve(app: &mut HorizonApp, directory: &Path) {
    app.board.panels[0].write_input(b"1");
    std::fs::write(directory.join("approved"), "").expect("gate");
}

#[test]
fn sync_permission_closes_while_the_approved_command_runs_and_opens_again_under_a_new_id() {
    let (directory, mut app, _, first) = waiting();
    approve(&mut app, directory.path());
    assert_eq!(published(&mut app, SyncAttention::Working), None);

    std::fs::write(directory.path().join("asked"), "").expect("gate");
    let second = published(&mut app, SyncAttention::NeedsYou).expect("prompt");
    assert_ne!(second, first, "an answer to the first menu must not reach this one");
}

#[test]
fn a_quiet_window_asks_for_the_look_that_closes_the_prompt() {
    let (directory, mut app, local, _) = waiting();
    std::fs::write(directory.path().join("quiet"), "").expect("quiet");
    approve(&mut app, directory.path());
    let started = Instant::now();
    let (now, wait) = loop {
        let now = current_unix_millis();
        if let Some(wait) = app.attention.board().open_prompt_wait(now) {
            break (now, wait);
        }
        assert!(started.elapsed() < LIMIT, "the screen never showed the work");
        pass(&mut app);
    };
    let delays = Arc::new(Mutex::new(Vec::new()));
    let asked = Arc::clone(&delays);
    // Its own context: another part of the window can ask for an earlier frame.
    let ctx = egui::Context::default();
    ctx.set_request_repaint_callback(move |info| asked.lock().expect("delays").push(info.delay));
    let _ = app.reconcile_terminal_attention(&ctx, Instant::now(), now);
    let window = wait.saturating_sub(Duration::from_millis(50))..=wait;
    let delays = delays.lock().expect("delays").clone();
    assert!(
        delays.iter().any(|delay| window.contains(delay)),
        "{wait:?}: {delays:?}"
    );
    assert_eq!(app.panel_attention(&local), Attention::NeedsYou);
}
