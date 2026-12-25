//! The launch of a Codex panel without the background process of Codex, through
//! each shell that this computer has. The program is a stand-in.
#![cfg(unix)]

use std::path::Path;
use std::process::{Command, Stdio};

use super::super::codex_daemon::{runs_without, shell_words};
use super::programs::installed;
use super::{args, launch_line, start};
use crate::panel::{PanelKind, PanelOptions};
use crate::util::stand_in_program_in;

/// The arguments that a Codex with `help` gets from `line`, and the number of
/// its `--help` calls.
fn run(shell: &Path, help: &str, line: &str) -> (Vec<String>, usize) {
    let dir = tempfile::tempdir().expect("program dir");
    let script = "if [ \"$1\" = --help ]; then echo call >> calls; echo \"$HELP\"; exit; fi\n\
                  for arg in \"$@\"; do echo \"$arg\"; done > arguments";
    stand_in_program_in(dir.path(), "codex", script).expect("write program");
    let status = Command::new(shell)
        .args(["-c", line])
        .env("PATH", format!("{}:/usr/bin:/bin", dir.path().display()))
        .env("HOME", dir.path())
        .env("HELP", help)
        .env_remove("CODEX_HOME")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .status()
        .expect("run shell");
    assert!(status.success(), "{line} through {}", shell.display());
    let lines = |name: &str| -> Vec<String> {
        let text = std::fs::read_to_string(dir.path().join(name)).unwrap_or_default();
        text.lines().map(str::to_owned).collect()
    };
    (lines("arguments"), lines("calls").len())
}

#[test]
fn one_read_of_the_help_adds_only_the_options_that_codex_knows() {
    let mode = start(PanelKind::Codex, None, &[]).checked;
    let both = "  --approve-for-me\n          Review\n      --no-daemon\n          Run alone";
    for shell in installed(&["sh", "bash", "zsh", "dash", "ksh"]) {
        let line = |mode, rest: &str| {
            let words = shell_words(&shell.to_string_lossy(), mode).expect("checked words");
            format!("codex {words} {rest}")
        };
        for (help, expected) in [
            (both, &["--no-daemon", "--approve-for-me", "-m", "fast"][..]),
            ("  --approve-for-me", &["--approve-for-me", "-m", "fast"][..]),
            ("  --no-daemon", &["--no-daemon", "-m", "fast"][..]),
            ("  --no-alt-screen", &["-m", "fast"][..]),
        ] {
            assert_eq!(
                run(&shell, help, &line(mode, "-m fast")),
                (args(expected), 1),
                "{help} through {}",
                shell.display()
            );
        }
        // A resumed conversation gets no automatic mode, and an earlier Codex gets no new argument.
        for (help, expected) in [
            (both, &["--no-daemon", "resume", "thread-7"][..]),
            ("  --approve-for-me", &["resume", "thread-7"][..]),
        ] {
            assert_eq!(
                run(&shell, help, &line(None, "resume thread-7")),
                (args(expected), 1),
                "{help} through {}",
                shell.display()
            );
        }
    }
    assert_eq!(shell_words("/usr/bin/fish", mode), None);
}

#[test]
fn only_an_interactive_start_of_the_default_codex_runs_without_the_daemon() {
    for words in [
        &[][..],
        &["--no-alt-screen", "-c", "model=\"fast\"", "--sandbox", "read-only"][..],
        &["-m", "exec", "resume", "thread-7"][..],
        &["fork", "--last"][..],
        &["--no-alt-screen", "repair the test"][..],
        &["--", "exec"][..],
    ] {
        assert!(runs_without(PanelKind::Codex, "codex", &args(words)), "{words:?}");
    }
    for words in [
        &["exec", "repair the test"][..],
        &["-m", "fast", "app-server"][..],
        &["queue"][..],
        &["agents"][..],
        &["--remote", "ws://127.0.0.1:1"][..],
        &["resume", "thread-7", "--remote=ws://127.0.0.1:1"][..],
        &["--no-daemon"][..],
        &["app-server", "daemon", "start"][..],
        &["a-new-subcommand"][..],
    ] {
        assert!(!runs_without(PanelKind::Codex, "codex", &args(words)), "{words:?}");
    }
    assert!(!runs_without(PanelKind::Codex, "/opt/custom-codex", &[]));
    assert!(!runs_without(PanelKind::Grok, "codex", &[]));
}

#[test]
fn a_launch_that_names_a_server_keeps_the_line_of_the_person() {
    let line = launch_line(&PanelOptions {
        kind: PanelKind::Codex,
        args: args(&["--sandbox", "read-only", "--remote", "ws://127.0.0.1:1"]),
        ..PanelOptions::default()
    });
    assert!(
        line.starts_with("codex ") && !line.contains("--no-daemon") && !line.contains("--help"),
        "{line}"
    );
}
