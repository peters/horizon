//! The automatic approval mode that an agent panel starts in.
//!
//! In an automatic mode the agent program reviews its own approval requests
//! and keeps its sandbox. A mode that removes the sandbox or every check is
//! never selected here. Each launch of an agent program takes its arguments
//! from [`AutoModeStart::of`]: a launch on this computer and a launch in a
//! `tmux` session on a machine use the same rule.

use std::path::Path;

use crate::agents::agent_definition;
use crate::panel::PanelKind;

/// How one agent program starts in its automatic approval mode.
struct AutoMode {
    /// The arguments that select the mode.
    args: &'static [&'static str],
    /// The text that `--help` of the program holds when it knows `args`.
    /// `None` when the default preset of the program passed `args` before this
    /// rule existed, so they stay unconditional.
    help_marker: Option<&'static str>,
    /// The options with which the arguments of a launch select an approval or
    /// sandbox mode themselves. A one-letter option also matches with its
    /// value attached.
    mode_options: &'static [&'static str],
    /// The settings with which a `-c` override selects such a mode.
    mode_settings: &'static [&'static str],
}

/// `codex --approve-for-me` (Codex 0.147.0 and later) sends approval requests
/// to the automatic reviewer and keeps the `workspace-write` sandbox. Codex
/// refuses the option together with `--sandbox`, `--ask-for-approval` or the
/// bypass option, and an earlier Codex does not start with it.
const CODEX: AutoMode = AutoMode {
    args: &["--approve-for-me"],
    help_marker: Some("--approve-for-me"),
    mode_options: &[
        "--not-so-yolo",
        "--sandbox",
        "-s",
        "--ask-for-approval",
        "-a",
        "--dangerously-bypass-approvals-and-sandbox",
        "--yolo",
        "--full-auto",
    ],
    mode_settings: &["approval_policy", "approvals_reviewer", "sandbox_mode"],
};

/// `claude --permission-mode auto` (Claude Code 2.1.83 and later) lets a
/// classifier model review each action.
const CLAUDE: AutoMode = AutoMode {
    args: &["--permission-mode", "auto"],
    help_marker: None,
    mode_options: &["--permission-mode", "--dangerously-skip-permissions"],
    mode_settings: &[],
};

/// `agy --mode auto` approves edits in the workspace and sandboxed commands,
/// and reviews a command that leaves the sandbox.
const AGY: AutoMode = AutoMode {
    args: &["--mode", "auto"],
    help_marker: None,
    mode_options: &["--mode", "--dangerously-skip-permissions"],
    mode_settings: &[],
};

/// `grok --permission-mode auto` lets a classifier review each tool call. The
/// first Grok Build that accepts the value is not documented, so the launch
/// reads `--help`.
const GROK: AutoMode = AutoMode {
    args: &["--permission-mode", "auto"],
    help_marker: Some("acceptEdits, auto,"),
    mode_options: &["--permission-mode", "--always-approve", "--yolo"],
    mode_settings: &[],
};

/// `OpenCode` and `KiloCode` have only `--auto`, which approves each action
/// without a review, and Pi has no approval at all: this rule selects nothing
/// for them.
const fn auto_mode(kind: PanelKind) -> Option<AutoMode> {
    match kind {
        PanelKind::Codex => Some(CODEX),
        PanelKind::Claude => Some(CLAUDE),
        PanelKind::Agy => Some(AGY),
        PanelKind::Grok => Some(GROK),
        PanelKind::OpenCode
        | PanelKind::KiloCode
        | PanelKind::Pi
        | PanelKind::Shell
        | PanelKind::Ssh
        | PanelKind::Command
        | PanelKind::Browser
        | PanelKind::Device => None,
    }
}

/// The arguments that start `kind` in its automatic mode, for the default
/// preset of `kind`. Empty when `kind` has no such mode.
pub(crate) fn auto_mode_args(kind: PanelKind) -> Vec<String> {
    auto_mode(kind)
        .map(|mode| mode.args.iter().map(ToString::to_string).collect())
        .unwrap_or_default()
}

impl AutoMode {
    fn selects_mode(&self, args: &[String]) -> bool {
        args.iter().any(|arg| {
            self.mode_options.iter().any(|option| names_option(arg, option))
                || self.mode_settings.iter().any(|setting| arg.contains(setting))
        })
    }

    /// `args` without the arguments of this mode.
    fn without_mode_args(&self, args: &[String]) -> Option<Vec<String>> {
        let at = args
            .windows(self.args.len())
            .position(|window| window.iter().map(String::as_str).eq(self.args.iter().copied()))?;
        let mut rest = args.to_vec();
        rest.drain(at..at + self.args.len());
        Some(rest)
    }
}

fn names_option(arg: &str, option: &str) -> bool {
    if option.starts_with("--") {
        arg.strip_prefix(option)
            .is_some_and(|value| value.is_empty() || value.starts_with('='))
    } else {
        arg.starts_with(option) && !arg.starts_with("--")
    }
}

/// The arguments of one agent launch, with its automatic mode.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct AutoModeStart {
    /// The arguments that the launch always passes.
    pub(crate) args: Vec<String>,
    /// The mode arguments that the launch passes only when the program knows
    /// them. Without them the launch has the arguments that it had before this
    /// rule existed, so an earlier program still starts.
    pub(crate) checked: Option<CheckedModeArgs>,
}

/// Mode arguments that a launch adds after it read `--help` of the program.
///
/// The program, the marker and the arguments are constants of this module
/// that hold no quote, no `$`, no backslash and no `!`, so they go between
/// double quotes in a shell script.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CheckedModeArgs {
    program: &'static str,
    help_marker: &'static str,
    args: &'static [&'static str],
}

impl AutoModeStart {
    /// The arguments with which `kind` starts from `command` and `args`.
    ///
    /// The launch gets the automatic mode of its program when the program is
    /// the default one of `kind` and `args` select no approval or sandbox mode
    /// themselves. Other launches keep `args` unchanged.
    pub(crate) fn of(kind: PanelKind, command: Option<&str>, args: &[String]) -> Self {
        let unchanged = || Self {
            args: args.to_vec(),
            checked: None,
        };
        let (Some(mode), Some(definition)) = (auto_mode(kind), agent_definition(kind)) else {
            return unchanged();
        };
        if command.is_some_and(|command| command.trim() != definition.default_command) {
            return unchanged();
        }
        let named = mode.without_mode_args(args);
        let rest = named.as_deref().unwrap_or(args);
        if mode.selects_mode(rest) {
            return unchanged();
        }
        match mode.help_marker {
            Some(help_marker) => Self {
                args: rest.to_vec(),
                checked: Some(CheckedModeArgs {
                    program: definition.default_command,
                    help_marker,
                    args: mode.args,
                }),
            },
            None if named.is_some() => unchanged(),
            None => Self {
                args: mode
                    .args
                    .iter()
                    .map(ToString::to_string)
                    .chain(args.iter().cloned())
                    .collect(),
                checked: None,
            },
        }
    }
}

impl CheckedModeArgs {
    /// The words of the mode for a command line that `shell` reads, or `None`
    /// when `shell` is not known to read this form.
    ///
    /// The words are a command substitution: it is empty when `--help` does
    /// not name the mode or does not run, and the program word and the other
    /// arguments of the command line stay as they were. The shell splits its
    /// output into the arguments of the mode.
    pub(crate) fn shell_words(&self, shell: &str) -> Option<String> {
        let name = Path::new(shell).file_name()?.to_str()?;
        matches!(name, "bash" | "zsh" | "sh" | "dash" | "ksh")
            .then(|| format!("$({} && printf %s \"{}\")", self.help_names_mode(), self.args.join(" ")))
    }

    /// The command that starts the program with `quoted_args` in a `tmux`
    /// session on a machine.
    ///
    /// The login shell there can be bash, zsh, dash, fish or tcsh, so `sh`
    /// reads the check. The script holds no single quote, no backslash and no
    /// `!`: each of these shells gives the same bytes to `sh`.
    pub(crate) fn remote_command(&self, quoted_args: &[String]) -> String {
        let program = self.program;
        let mut command = format!(
            "sh -c 'if {}; then exec {program} {} \"$@\"; else exec {program} \"$@\"; fi' sh",
            self.help_names_mode(),
            self.args.join(" ")
        );
        for arg in quoted_args {
            command.push(' ');
            command.push_str(arg);
        }
        command
    }

    /// `grep` reads all of the help text and does not stop at the first match:
    /// the program then never gets a closed pipe, which a shell with
    /// `pipefail` reports as a failure.
    fn help_names_mode(&self) -> String {
        format!(
            "{} --help 2>/dev/null </dev/null | grep -F -e \"{}\" >/dev/null",
            self.program, self.help_marker
        )
    }
}

/// The program word of a launch of the default program of `kind` in a test,
/// with the checked words of its mode when the shell of the test reads them.
#[cfg(test)]
pub(crate) fn program_words_for_test(kind: PanelKind) -> String {
    let program = agent_definition(kind).map_or("", |definition| definition.default_command);
    AutoModeStart::of(kind, None, &[])
        .checked
        .and_then(|mode| mode.shell_words(&crate::panel::default_shell()))
        .map_or_else(|| program.to_string(), |words| format!("{program} {words}"))
}

#[cfg(test)]
mod tests;
