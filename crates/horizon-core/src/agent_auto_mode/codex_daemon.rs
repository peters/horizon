//! A Codex panel runs without the background process of Codex.
//!
//! That process runs the hooks of all Codex programs of the user with the
//! environment of the one that started it, so its hooks cannot report for the
//! right panel. With `--no-daemon` (it is in Codex 0.160.0 and not in 0.150.0)
//! the program of the panel runs its own hooks. The launch reads `--help` one
//! time for this option and for the automatic mode.

use super::{CheckedModeArgs, reads_checked_words};
use crate::panel::PanelKind;

/// The options of Codex that take the next argument as their value.
const VALUE_OPTIONS: &[&str] = &[
    "-c",
    "--config",
    "-m",
    "--model",
    "-p",
    "--profile",
    "-s",
    "--sandbox",
    "-a",
    "--ask-for-approval",
    "-C",
    "--cd",
    "-i",
    "--image",
    "--enable",
    "--disable",
    "--add-dir",
    "--local-provider",
];

/// Whether a launch of `program` with `args` gets `--no-daemon`: the default
/// Codex in its interactive form, and no argument about a server or a daemon.
///
/// Codex refuses the option with `--remote` and with some subcommands. An
/// argument that this rule does not know gives the launch without the option.
pub(crate) fn runs_without(kind: PanelKind, program: &str, args: &[String]) -> bool {
    kind == PanelKind::Codex
        && program == "codex"
        && !args
            .iter()
            .any(|arg| arg.contains("daemon") || arg.starts_with("--remote"))
        && starts_a_conversation(args)
}

fn starts_a_conversation(args: &[String]) -> bool {
    let mut args = args.iter().map(String::as_str);
    while let Some(arg) = args.next() {
        if arg == "--" {
            return true;
        }
        if VALUE_OPTIONS.contains(&arg) {
            args.next();
        } else if !arg.starts_with('-') {
            // One word can be a subcommand, and a text with a space is a prompt.
            return matches!(arg, "resume" | "fork") || arg.contains(char::is_whitespace);
        }
    }
    true
}

/// The words that add `--no-daemon`, and the automatic mode of `mode`, for a
/// command line that `shell` reads. See [`CheckedModeArgs::shell_words`].
pub(crate) fn shell_words(shell: &str, mode: Option<CheckedModeArgs>) -> Option<String> {
    let mode = mode.map_or_else(String::new, |mode| {
        format!(
            " case $help in (*\"{}\"*) {};; esac;",
            mode.help_marker,
            mode.print_command()
        )
    });
    reads_checked_words(shell).then(|| {
        format!(
            "$(help=$(codex --help 2>/dev/null </dev/null); \
             case $help in (*\"--no-daemon\"*) printf \"%s \" \"--no-daemon\";; esac;{mode})"
        )
    })
}
