//! The automatic approval mode that an agent panel starts in.
//!
//! In an automatic mode the agent program reviews its own approval requests
//! and keeps its sandbox. A mode that removes the sandbox or every check is
//! never selected here. Each launch of an agent program takes its arguments
//! from [`AutoModeStart::of`]: a launch on this computer and a launch in a
//! `tmux` session on a machine use the same rule.

pub(crate) mod codex_daemon;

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
    /// The subcommands with which the program can refuse the mode and exit.
    /// A launch with one of them does not get the mode.
    refusing_subcommands: &'static [&'static str],
    /// A shell command that succeeds when the configuration of the program
    /// already names its reviewer. The launch then does not add the mode. The
    /// shell of the launch runs it: Horizon does not read that configuration.
    own_choice: Option<&'static str>,
}

/// `codex --approve-for-me` (Codex 0.147.0 and later) sends approval requests
/// to the automatic reviewer and keeps the `workspace-write` sandbox. Codex
/// refuses the option together with `--sandbox`, `--ask-for-approval` or the
/// bypass option, and an earlier Codex does not start with it.
///
/// Codex makes the option three overrides of its configuration, so it wins
/// over `config.toml`. When the requirements of an organization forbid the
/// automatic reviewer, Codex starts with the required reviewer and a warning.
/// With `resume` or `fork` Codex can exit when it cannot apply the option to
/// the saved conversation; without the option it restores the settings that
/// the conversation had.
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
        "--profile",
        "-p",
    ],
    mode_settings: &[
        "approval_policy",
        "approvals_reviewer",
        "sandbox_mode",
        "default_permissions",
    ],
    refusing_subcommands: &["resume", "fork"],
    own_choice: Some(
        "grep -q -s -E -e \"^[[:space:]]*approvals_reviewer[[:space:]]*=\" \
         \"${CODEX_HOME:-$HOME/.codex}/config.toml\" .codex/config.toml",
    ),
};

/// `claude --permission-mode auto` (Claude Code 2.1.83 and later) lets a
/// classifier model review each action.
const CLAUDE: AutoMode = AutoMode {
    args: &["--permission-mode", "auto"],
    help_marker: None,
    mode_options: &["--permission-mode", "--dangerously-skip-permissions"],
    mode_settings: &[],
    refusing_subcommands: &[],
    own_choice: None,
};

/// `agy --mode auto` approves edits in the workspace and sandboxed commands,
/// and reviews a command that leaves the sandbox.
const AGY: AutoMode = AutoMode {
    args: &["--mode", "auto"],
    help_marker: None,
    mode_options: &["--mode", "--dangerously-skip-permissions"],
    mode_settings: &[],
    refusing_subcommands: &[],
    own_choice: None,
};

/// `grok --permission-mode auto` lets a classifier review each tool call. The
/// first Grok Build that accepts the value is not documented, so the launch
/// reads `--help`.
const GROK: AutoMode = AutoMode {
    args: &["--permission-mode", "auto"],
    help_marker: Some("acceptEdits, auto,"),
    mode_options: &["--permission-mode", "--always-approve", "--yolo"],
    mode_settings: &[],
    refusing_subcommands: &[],
    own_choice: None,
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
/// double quotes in a shell script. `own_choice` is a constant shell command
/// that holds no single quote, no backslash and no `!`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct CheckedModeArgs {
    program: &'static str,
    help_marker: &'static str,
    args: &'static [&'static str],
    refusing_subcommands: &'static [&'static str],
    own_choice: Option<&'static str>,
}

/// Whether `shell` is known to read the checked words of a launch.
pub(crate) fn reads_checked_words(shell: &str) -> bool {
    let name = Path::new(shell).file_name().and_then(|name| name.to_str());
    matches!(name, Some("bash" | "zsh" | "sh" | "dash" | "ksh"))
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
            Some(help_marker) => {
                let checked = CheckedModeArgs {
                    program: definition.default_command,
                    help_marker,
                    args: mode.args,
                    refusing_subcommands: mode.refusing_subcommands,
                    own_choice: mode.own_choice,
                }
                .for_launch(rest);
                if checked.is_none() {
                    return unchanged();
                }
                Self {
                    args: rest.to_vec(),
                    checked,
                }
            }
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
    /// These words for a launch with `launch_args`, or `None` when the
    /// arguments hold a subcommand with which the program can refuse the mode.
    /// A caller that adds arguments after [`AutoModeStart::of`] asks again
    /// with all of them.
    pub(crate) fn for_launch(self, launch_args: &[String]) -> Option<Self> {
        let refuses = launch_args
            .iter()
            .any(|arg| self.refusing_subcommands.contains(&arg.as_str()));
        (!refuses).then_some(self)
    }

    /// The words of the mode for a command line that `shell` reads, or `None`
    /// when `shell` is not known to read this form.
    ///
    /// The words are a command substitution: it is empty when `--help` does
    /// not name the mode or does not run, and the program word and the other
    /// arguments of the command line stay as they were. The shell splits its
    /// output into the arguments of the mode.
    pub(crate) fn shell_words(&self, shell: &str) -> Option<String> {
        reads_checked_words(shell).then(|| format!("$({} && {})", self.help_names_mode(), self.print_command()))
    }

    /// The shell command that prints the arguments of the mode, unless the
    /// configuration of the program names its reviewer.
    fn print_command(&self) -> String {
        let print = format!("printf %s \"{}\"", self.args.join(" "));
        match self.own_choice {
            Some(own_choice) => format!("{{ {own_choice} || {print}; }}"),
            None => print,
        }
    }

    /// The command that starts the program with `quoted_args` in a `tmux`
    /// session on a machine.
    ///
    /// The login shell there can be bash, zsh, dash, fish or tcsh, so `sh`
    /// reads the check. The script holds no single quote, no backslash and no
    /// `!`: each of these shells gives the same bytes to `sh`.
    pub(crate) fn remote_command(&self, quoted_args: &[String]) -> String {
        let program = self.program;
        let no_own_choice = self
            .own_choice
            .map(|own_choice| format!(" && {{ {own_choice}; test $? -ne 0; }}"))
            .unwrap_or_default();
        let mut command = format!(
            "sh -c 'if {}{no_own_choice}; then exec {program} {} \"$@\"; else exec {program} \"$@\"; fi' sh",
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
/// with the checked words of a new conversation when the shell of the test
/// reads them.
#[cfg(test)]
pub(crate) fn program_words_for_test(kind: PanelKind) -> String {
    let program = agent_definition(kind).map_or("", |definition| definition.default_command);
    let shell = crate::panel::default_shell();
    let mode = AutoModeStart::of(kind, None, &[]).checked;
    let words = if kind == PanelKind::Codex {
        codex_daemon::shell_words(&shell, mode)
    } else {
        mode.and_then(|mode| mode.shell_words(&shell))
    };
    words.map_or_else(|| program.to_string(), |words| format!("{program} {words}"))
}

#[cfg(test)]
mod tests;
