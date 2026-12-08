//! Environment that keeps a clone child from asking the person a question.

use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use super::child::run_bounded_command;

const SSH_BATCH_COMMAND: &str = "ssh -o BatchMode=yes";
const CONFIG_PROBE_TIMEOUT: Duration = Duration::from_secs(3);
const CONFIG_PROBE_MAX_BYTES: usize = 4 * 1024;

/// Turns off every prompt of `git`, of its credential helpers and of `ssh`.
///
/// `GIT_SSH_COMMAND` has priority over `core.sshCommand` and `GIT_SSH`, so the
/// batch mode command is set only when the person has chosen none of the three.
pub(super) fn configure_non_interactive_env(command: &mut Command, git: Option<&Path>, cancel: &AtomicBool) {
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .env("SSH_ASKPASS_REQUIRE", "never")
        .env("GCM_INTERACTIVE", "never");

    let person_chose_ssh = person_chose_ssh_command(
        |name| std::env::var_os(name),
        || git.is_none_or(|git| core_ssh_command_state(git, cancel) != ConfigState::Unset),
    );
    if !person_chose_ssh {
        command.env("GIT_SSH_COMMAND", SSH_BATCH_COMMAND);
    }
}

/// Whether the environment or the Git configuration already names an SSH
/// command. The configuration is read only when the environment names none.
pub(super) fn person_chose_ssh_command(
    env: impl Fn(&str) -> Option<OsString>,
    config_names_one: impl FnOnce() -> bool,
) -> bool {
    let is_set = |name: &str| env(name).is_some_and(|value| !value.is_empty());
    is_set("GIT_SSH_COMMAND") || is_set("GIT_SSH") || config_names_one()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ConfigState {
    Set,
    Unset,
    /// The probe did not give an answer. The caller must not replace a command
    /// that the person can have set.
    Unknown,
}

/// Reads whether `core.sshCommand` has a value in the configuration of the
/// person. `git config --get` exits with 1 when the key has no value.
pub(super) fn core_ssh_command_state(git: &Path, cancel: &AtomicBool) -> ConfigState {
    let mut command = Command::new(git);
    command.args(["config", "--get", "core.sshCommand"]);
    match run_bounded_command(
        &mut command,
        CONFIG_PROBE_TIMEOUT,
        CONFIG_PROBE_MAX_BYTES,
        CONFIG_PROBE_MAX_BYTES,
        cancel,
    ) {
        Ok(output) if output.status.success() => ConfigState::Set,
        Ok(output) if output.status.code() == Some(1) && output.stdout.iter().all(u8::is_ascii_whitespace) => {
            ConfigState::Unset
        }
        Ok(_) | Err(_) => ConfigState::Unknown,
    }
}
