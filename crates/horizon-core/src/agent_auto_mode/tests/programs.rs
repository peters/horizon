//! Launches of a program that records its arguments, through each shell that
//! this computer has. The program stands for one version of an agent program:
//! it never is a real agent.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::{args, start};
use crate::machines_file::posix_quote;
use crate::panel::PanelKind;

/// What the stand-in program knows.
#[derive(Clone, Copy, Debug)]
enum Version {
    /// `--help` names the mode, and the program accepts it.
    WithMode,
    /// `--help` does not name the mode, and the program refuses it.
    Earlier,
    /// `--help` fails, and the program refuses the mode.
    HelpFails,
}

struct Program {
    dir: tempfile::TempDir,
    record: PathBuf,
}

impl Program {
    fn new(kind: PanelKind, version: Version) -> Self {
        let (name, help_line, refused) = match kind {
            PanelKind::Codex => (
                "codex",
                "      --approve-for-me\n          Route approval requests through automatic review",
                "--approve-for-me",
            ),
            PanelKind::Grok => (
                "grok",
                "          Permission mode [possible values: default, acceptEdits, auto, dontAsk, plan]",
                "auto",
            ),
            other => panic!("no stand-in program for {other:?}"),
        };
        let help = match version {
            Version::WithMode => format!("cat <<'HELP'\n{help_line}\nHELP\nexit 0"),
            Version::Earlier => "echo '      --no-alt-screen'; exit 0".to_string(),
            Version::HelpFails => "exit 1".to_string(),
        };
        let refuse = match version {
            Version::WithMode => String::new(),
            Version::Earlier | Version::HelpFails => format!(
                "for arg in \"$@\"; do\n  if [ \"$arg\" = {refused} ]; then echo 'error: unexpected argument' >&2; exit 2; fi\ndone\n"
            ),
        };
        let dir = tempfile::tempdir().expect("program dir");
        let record = dir.path().join("arguments");
        let path = dir.path().join(name);
        let script = format!(
            "#!/bin/sh\nif [ \"$1\" = --help ]; then\n{help}\nfi\n{refuse}for arg in \"$@\"; do printf '%s\\n' \"$arg\"; done > {}\n",
            posix_quote(&record.to_string_lossy())
        );
        std::fs::write(&path, script).expect("write program");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).expect("program mode");
        Self { dir, record }
    }

    /// The arguments that the program got from `line`, or `None` when it did
    /// not start.
    fn run(&self, shell: &Path, shell_args: &[&str], line: &str) -> Option<Vec<String>> {
        let _ = std::fs::remove_file(&self.record);
        let path = format!("{}:/usr/bin:/bin", self.dir.path().display());
        let status = Command::new(shell)
            .args(shell_args)
            .arg(line)
            .env("PATH", path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .expect("run shell");
        if !status.success() {
            return None;
        }
        let record = std::fs::read_to_string(&self.record).ok()?;
        Some(record.lines().map(str::to_string).collect())
    }
}

fn installed(shells: &[&str]) -> Vec<PathBuf> {
    shells
        .iter()
        .filter_map(|name| {
            ["/bin", "/usr/bin", "/usr/local/bin", "/opt/homebrew/bin"]
                .iter()
                .map(|dir| Path::new(dir).join(name))
                .find(|path| path.is_file())
        })
        .collect()
}

/// The command line of a local launch: the program word, the checked words
/// and the other arguments, in the order that `panel::spawn` writes them.
fn local_line(kind: PanelKind, program: &str, shell: &Path, rest: &str) -> String {
    let words = start(kind, None, &[])
        .checked
        .expect("checked mode")
        .shell_words(&shell.to_string_lossy())
        .expect("a shell that reads the checked words");
    format!("{program} {words} {rest}")
}

#[test]
fn a_local_launch_passes_the_mode_only_to_a_program_that_knows_it() {
    let shells = installed(&["sh", "bash", "zsh", "dash", "ksh"]);
    assert!(!shells.is_empty(), "each Unix computer has sh");
    for shell in &shells {
        let line = local_line(PanelKind::Codex, "codex", shell, "--no-alt-screen resume thread-7");
        for (version, expected) in [
            (
                Version::WithMode,
                &["--approve-for-me", "--no-alt-screen", "resume", "thread-7"][..],
            ),
            (Version::Earlier, &["--no-alt-screen", "resume", "thread-7"][..]),
            (Version::HelpFails, &["--no-alt-screen", "resume", "thread-7"][..]),
        ] {
            let program = Program::new(PanelKind::Codex, version);
            assert_eq!(
                program.run(shell, &["-c"], &line),
                Some(args(expected)),
                "{version:?} through {}",
                shell.display()
            );
        }

        let line = local_line(PanelKind::Grok, "grok", shell, "--no-leader --resume session-42");
        for (version, expected) in [
            (
                Version::WithMode,
                &["--permission-mode", "auto", "--no-leader", "--resume", "session-42"][..],
            ),
            (Version::Earlier, &["--no-leader", "--resume", "session-42"][..]),
            (Version::HelpFails, &["--no-leader", "--resume", "session-42"][..]),
        ] {
            let program = Program::new(PanelKind::Grok, version);
            assert_eq!(
                program.run(shell, &["-c"], &line),
                Some(args(expected)),
                "{version:?} through {}",
                shell.display()
            );
        }
    }
}

#[test]
fn a_shell_that_reports_a_closed_pipe_still_adds_the_mode() {
    for shell in installed(&["bash", "zsh"]) {
        let line = local_line(PanelKind::Codex, "codex", &shell, "--no-alt-screen");
        let program = Program::new(PanelKind::Codex, Version::WithMode);
        assert_eq!(
            program.run(&shell, &["-o", "pipefail", "-c"], &line),
            Some(args(&["--approve-for-me", "--no-alt-screen"])),
            "{}",
            shell.display()
        );
    }
}

#[test]
fn a_launch_without_the_checked_words_is_the_launch_of_an_earlier_version() {
    // A login shell that is not known to read the checked words gets this line.
    let program = Program::new(PanelKind::Codex, Version::Earlier);
    assert_eq!(
        program.run(Path::new("/bin/sh"), &["-c"], "codex --no-alt-screen"),
        Some(args(&["--no-alt-screen"]))
    );
    assert_eq!(
        program.run(Path::new("/bin/sh"), &["-c"], "codex --approve-for-me --no-alt-screen"),
        None,
        "the stand-in for an earlier Codex refuses the mode, as the real one does"
    );
}

#[test]
fn a_launch_on_a_machine_passes_the_mode_only_to_a_program_that_knows_it() {
    // tmux gives the command to the login shell of the machine with `-c`.
    let shells = installed(&["sh", "bash", "zsh", "dash", "ksh", "fish", "tcsh"]);
    for shell in &shells {
        for (kind, words, with_mode, without_mode) in [
            (
                PanelKind::Codex,
                &["--no-alt-screen", "it's \"quoted\" $HOME"][..],
                &["--approve-for-me", "--no-alt-screen", "it's \"quoted\" $HOME"][..],
                &["--no-alt-screen", "it's \"quoted\" $HOME"][..],
            ),
            (PanelKind::Grok, &[][..], &["--permission-mode", "auto"][..], &[][..]),
        ] {
            let launch = start(kind, None, words);
            let quoted: Vec<String> = launch.args.iter().map(|arg| posix_quote(arg)).collect();
            let command = launch.checked.expect("checked mode").remote_command(&quoted);
            for (version, expected) in [
                (Version::WithMode, with_mode),
                (Version::Earlier, without_mode),
                (Version::HelpFails, without_mode),
            ] {
                let program = Program::new(kind, version);
                assert_eq!(
                    program.run(shell, &["-c"], &command),
                    Some(args(expected)),
                    "{kind:?} {version:?} through {}",
                    shell.display()
                );
            }
        }
    }
}
