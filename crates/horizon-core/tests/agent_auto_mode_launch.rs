//! Real launches of an agent panel through the login shell and a PTY, with a
//! stand-in program that records its arguments. The stand-in is never a real
//! agent: it answers `--help`, writes its arguments and waits.
//!
//! The test runs its launches in a second process of this test binary. That
//! process has its own `HOME`, `PATH` and `SHELL`, so the launch can find only
//! the stand-in programs.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use horizon_core::{Panel, PanelId, PanelKind, PanelOptions, PanelResume, WorkspaceId};

const CHILD_ENV: &str = "HORIZON_TEST_AUTO_MODE_LAUNCH_CHILD";
/// The stand-in for Codex knows `--approve-for-me` while this file is in `HOME`.
const KNOWS_MODE: &str = "knows-mode";

const STAND_IN: &str = r#"#!/bin/bash
name=${0##*/}
if [ "$1" = --help ]; then
    if [ -f "$HOME/knows-mode" ]; then
        echo "      --approve-for-me"
    fi
    exit 0
fi
if [ "$name" = codex ] && [ ! -f "$HOME/knows-mode" ]; then
    for arg in "$@"; do
        if [ "$arg" = --approve-for-me ]; then
            echo "error: unexpected argument '--approve-for-me' found" >&2
            exit 2
        fi
    done
fi
printf '%s\0' "$@" > "$HOME/args.$$"
trap 'exit 0' HUP TERM
printf '%s %s\n' "$name" "$$" >> "$HOME/launches"
while :; do read -r -t 1 || :; done
"#;

#[test]
fn a_real_launch_and_restart_start_the_agent_in_its_automatic_mode() {
    if std::env::var_os(CHILD_ENV).is_some() {
        launch_and_restart_agents();
        return;
    }
    let home = tempfile::tempdir().expect("private home");
    let bin = home.path().join("bin");
    std::fs::create_dir(&bin).expect("program directory");
    std::fs::write(home.path().join(".bashrc"), "").expect("empty shell configuration");
    for name in ["codex", "claude"] {
        let program = bin.join(name);
        std::fs::write(&program, STAND_IN).expect("stand-in program");
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).expect("program mode");
    }

    let output = std::process::Command::new(std::env::current_exe().expect("test binary"))
        .args([
            "--exact",
            "a_real_launch_and_restart_start_the_agent_in_its_automatic_mode",
            "--nocapture",
        ])
        .env_clear()
        .env(CHILD_ENV, "1")
        .env("HOME", home.path())
        .env("SHELL", "/bin/bash")
        .env("PATH", format!("{}:/usr/bin:/bin", bin.display()))
        .current_dir(home.path())
        .output()
        .expect("second test process");

    assert!(
        output.status.success(),
        "the launches failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let launches = std::fs::read_to_string(home.path().join("launches")).expect("the second process ran");
    assert_eq!(launches.lines().count(), 6, "{launches}");
}

fn launch_and_restart_agents() {
    let home = PathBuf::from(std::env::var_os("HOME").expect("private home"));

    // A panel with the arguments that an earlier Horizon saved for Codex.
    std::fs::write(home.join(KNOWS_MODE), "").expect("the stand-in knows the mode");
    let mut codex = spawn(&home, PanelKind::Codex, &["--no-alt-screen"]);
    let args = launch(&home, "codex", 1);
    assert_eq!(args.first().map(String::as_str), Some("--approve-for-me"), "{args:?}");
    assert_eq!(args.last().map(String::as_str), Some("--no-alt-screen"), "{args:?}");
    assert_eq!(count(&args, "--approve-for-me"), 1, "{args:?}");

    codex.restart().expect("restart with a Codex that knows the mode");
    let args = launch(&home, "codex", 2);
    assert_eq!(args.first().map(String::as_str), Some("--approve-for-me"), "{args:?}");

    // The same panel after the program changed to a version without the mode.
    std::fs::remove_file(home.join(KNOWS_MODE)).expect("the stand-in is an earlier version");
    codex.restart().expect("restart with an earlier Codex");
    let args = launch(&home, "codex", 3);
    assert_eq!(
        count(&args, "--approve-for-me"),
        0,
        "an earlier Codex still starts: {args:?}"
    );
    assert_eq!(args.last().map(String::as_str), Some("--no-alt-screen"), "{args:?}");
    stop(codex);

    // A panel that gives only its kind, as an away device without a preset does.
    let claude = spawn(&home, PanelKind::Claude, &[]);
    let args = launch(&home, "claude", 4);
    assert!(
        args.windows(2).any(|pair| pair == ["--permission-mode", "auto"]),
        "{args:?}"
    );
    stop(claude);
    check_exact_resume(&home);
}

fn check_exact_resume(home: &Path) {
    const ID: &str = "00000000-0000-0000-0000-000000000103";
    std::fs::write(home.join(KNOWS_MODE), "").expect("the stand-in knows the mode");
    let mut panel = Panel::spawn(
        PanelId(2),
        WorkspaceId(1),
        PanelOptions {
            kind: PanelKind::Codex,
            resume: PanelResume::Session { session_id: ID.into() },
            cwd: Some(home.to_path_buf()),
            ..PanelOptions::default()
        },
    )
    .expect("exact session");
    for attempt in 5..=6 {
        if attempt == 6 {
            panel.restart().expect("restart of an exact session");
        }
        let args = launch(home, "codex", attempt);
        assert!(
            args.ends_with(&["--no-alt-screen".into(), "resume".into(), ID.into()]),
            "{args:?}"
        );
        assert_eq!(count(&args, "--no-alt-screen"), 1);
        assert_eq!(count(&args, "--approve-for-me"), 0);
        assert_eq!(count(&args, "--last"), 0);
    }
    stop(panel);
}

fn spawn(home: &Path, kind: PanelKind, args: &[&str]) -> Panel {
    Panel::spawn(
        PanelId(1),
        WorkspaceId(1),
        PanelOptions {
            kind,
            args: args.iter().map(ToString::to_string).collect(),
            cwd: Some(home.to_path_buf()),
            ..PanelOptions::default()
        },
    )
    .expect("agent panel")
}

fn stop(mut panel: Panel) {
    if let Some(terminal) = panel.terminal_mut() {
        assert!(
            terminal.shutdown_with_timeout(Duration::from_secs(5)),
            "the stand-in program stops"
        );
    }
}

fn count(args: &[String], word: &str) -> usize {
    args.iter().filter(|arg| *arg == word).count()
}

/// The arguments of launch number `expected` of all stand-in programs, which
/// must be a launch of `name`.
fn launch(home: &Path, name: &str, expected: usize) -> Vec<String> {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        let launches = std::fs::read_to_string(home.join("launches")).unwrap_or_default();
        let lines: Vec<&str> = launches.lines().collect();
        assert!(lines.len() <= expected, "one launch too many: {launches}");
        if lines.len() == expected && launches.ends_with('\n') {
            let (program, pid) = lines[expected - 1].split_once(' ').expect("program and PID");
            assert_eq!(program, name);
            let bytes = std::fs::read(home.join(format!("args.{pid}"))).expect("recorded arguments");
            return bytes
                .split(|byte| *byte == 0)
                .filter(|arg| !arg.is_empty())
                .map(|arg| String::from_utf8(arg.to_vec()).expect("UTF-8 argument"))
                .collect();
        }
        assert!(Instant::now() < deadline, "{name} did not start: {launches}");
        std::thread::sleep(Duration::from_millis(10));
    }
}
