//! `TERM` fallback for remote `tmux` panels.
//!
//! Horizon panels set `TERM=alacritty`, and `ssh -t` forwards it. On a remote
//! host without the `alacritty` terminfo entry, `tmux` stops at once with
//! "missing or unsuitable terminal". The launcher below keeps `TERM` when the
//! remote host knows it and uses `xterm-256color` otherwise. Nothing is
//! installed on the remote host.

use std::borrow::Cow;

use super::attaches_a_tmux_session;

/// `sh` launcher that checks `TERM` and then runs its arguments with `exec`.
///
/// `ssh` passes the remote command to the remote login shell, which can be
/// bash, zsh, dash, fish or tcsh. The script holds no backslash and no inner
/// single quote, so each of these shells hands the same bytes to `sh`. The
/// `tmux` words that follow stay in the form that the login shell parsed
/// before this launcher existed.
const TERM_FALLBACK_LAUNCHER: &str =
    "sh -c 'infocmp \"$TERM\" >/dev/null 2>&1 || TERM=xterm-256color; export TERM; exec \"$@\"' sh";

/// Wire form of `remote_command` for an interactive `ssh` panel.
///
/// A command that attaches a `tmux` session runs through the `TERM` fallback
/// launcher. Other commands, and a command that already starts with the
/// launcher, stay unchanged. The saved `remote_command` keeps the plain `tmux`
/// form, so session parsing and saved sessions do not change.
#[must_use]
pub fn with_term_fallback(remote_command: &str) -> Cow<'_, str> {
    if attaches_a_tmux_session(Some(remote_command)) {
        Cow::Owned(format!("{TERM_FALLBACK_LAUNCHER} {remote_command}"))
    } else {
        Cow::Borrowed(remote_command)
    }
}

#[cfg(test)]
mod tests {
    use super::{TERM_FALLBACK_LAUNCHER, with_term_fallback};

    #[test]
    fn launcher_script_is_shell_neutral_and_uses_the_fallback_term() {
        let script = TERM_FALLBACK_LAUNCHER
            .strip_prefix("sh -c '")
            .and_then(|rest| rest.strip_suffix("' sh"))
            .expect("single-quoted sh -c script");
        assert!(!script.contains('\''));
        assert!(!script.contains('\\'));
        assert!(script.contains("|| TERM=xterm-256color; export TERM;"));
        assert!(script.ends_with("exec \"$@\""));
    }

    #[test]
    fn tmux_attach_commands_get_the_launcher_and_others_stay_unchanged() {
        assert_eq!(
            with_term_fallback("tmux -u new-session -A -s hz-c8dfe3af-1 \\; set-option status off"),
            "sh -c 'infocmp \"$TERM\" >/dev/null 2>&1 || TERM=xterm-256color; export TERM; exec \"$@\"' sh \
             tmux -u new-session -A -s hz-c8dfe3af-1 \\; set-option status off"
        );
        assert_eq!(
            with_term_fallback("tmux attach -t work"),
            "sh -c 'infocmp \"$TERM\" >/dev/null 2>&1 || TERM=xterm-256color; export TERM; exec \"$@\"' sh \
             tmux attach -t work"
        );
        for unchanged in ["tmux kill-session -t hz-c8dfe3af-1", "tmux attach", "htop", ""] {
            assert_eq!(with_term_fallback(unchanged), unchanged);
        }
        let wrapped = with_term_fallback("tmux new -A -s work").into_owned();
        assert_eq!(with_term_fallback(&wrapped), wrapped);
    }
}
