//! Terminfo setup for remote `tmux` panels.
//!
//! Horizon panels set `TERM=alacritty`, and `ssh -t` forwards it. On a remote
//! host without the `alacritty` terminfo entry, `tmux` stops at once with
//! "missing or unsuitable terminal". The launcher below runs on the remote
//! host before `tmux`:
//!
//! 1. When the host knows `TERM`, it keeps it.
//! 2. When `TERM` is `alacritty` and the host does not know it, it compiles the
//!    bundled `alacritty` source with `tic -x` into `$HOME/.terminfo`, without
//!    `sudo`, the way `kitten ssh` and `WezTerm` do.
//! 3. When the host still does not know `TERM` (no `tic`, no `infocmp`, or
//!    `tic` failed), it uses `xterm-256color`, so the panel always starts.
//!    Without `tic`, it does not create `$HOME/.terminfo`.
//!
//! The remote `$HOME/.terminfo` is the cache: once `tic` has written the entry,
//! `infocmp` finds it and the install step does not run again on that account.

use std::borrow::Cow;
use std::sync::OnceLock;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;

use super::attaches_a_tmux_session;

/// `alacritty` terminfo source compiled on remote hosts that do not have it.
const ALACRITTY_TERMINFO: &str = include_str!("terminfo/alacritty.info");

const SCRIPT_BEFORE_PAYLOAD: &str = "if [ \"$TERM\" = alacritty ]; then infocmp alacritty >/dev/null 2>&1 || \
     { command -v tic >/dev/null 2>&1 && mkdir -p \"$HOME/.terminfo\" && printf %s ";
const SCRIPT_AFTER_PAYLOAD: &str = " | { base64 -d 2>/dev/null || base64 -D; } 2>/dev/null \
     | tic -x -o \"$HOME/.terminfo\" - >/dev/null 2>&1; }; fi; \
     infocmp \"$TERM\" >/dev/null 2>&1 || TERM=xterm-256color; export TERM; exec \"$@\"";

/// `sh` launcher that sets up `TERM` and then runs its arguments with `exec`.
///
/// `ssh` passes the remote command to the remote login shell, which can be
/// bash, zsh, dash, fish or tcsh. The script holds no backslash, no inner
/// single quote and no `!`, and the terminfo source travels as base64, so each
/// of these shells hands the same bytes to `sh`. The `tmux` words that follow
/// stay in the form that the login shell parsed before this launcher existed.
pub(super) fn launcher() -> &'static str {
    static LAUNCHER: OnceLock<String> = OnceLock::new();
    LAUNCHER.get_or_init(|| {
        let payload = STANDARD.encode(ALACRITTY_TERMINFO);
        format!("sh -c '{SCRIPT_BEFORE_PAYLOAD}{payload}{SCRIPT_AFTER_PAYLOAD}' sh")
    })
}

/// Wire form of `remote_command` for an interactive `ssh` panel.
///
/// A command that attaches a `tmux` session runs through the terminfo
/// launcher. Other commands, and a command that already starts with the
/// launcher, stay unchanged. The saved `remote_command` keeps the plain `tmux`
/// form, so session parsing and saved sessions do not change.
#[must_use]
pub fn with_remote_terminfo(remote_command: &str) -> Cow<'_, str> {
    if attaches_a_tmux_session(Some(remote_command)) {
        Cow::Owned(format!("{} {remote_command}", launcher()))
    } else {
        Cow::Borrowed(remote_command)
    }
}

#[cfg(test)]
mod tests {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;

    use super::{ALACRITTY_TERMINFO, launcher, with_remote_terminfo};

    fn script() -> &'static str {
        launcher()
            .strip_prefix("sh -c '")
            .and_then(|rest| rest.strip_suffix("' sh"))
            .expect("single-quoted sh -c script")
    }

    #[test]
    fn launcher_script_is_shell_neutral() {
        let script = script();
        for forbidden in ['\'', '\\', '!', '\n'] {
            assert!(!script.contains(forbidden), "launcher holds {forbidden:?}");
        }
        assert!(script.starts_with("if [ \"$TERM\" = alacritty ]; then infocmp alacritty >/dev/null 2>&1 || "));
        assert!(script.contains("command -v tic >/dev/null 2>&1 && mkdir -p \"$HOME/.terminfo\" && printf %s "));
        assert!(script.contains("tic -x -o \"$HOME/.terminfo\" -"));
        assert!(script.ends_with("infocmp \"$TERM\" >/dev/null 2>&1 || TERM=xterm-256color; export TERM; exec \"$@\""));
        assert!(!script.contains("sudo"));
    }

    #[test]
    fn launcher_carries_the_bundled_alacritty_source() {
        let payload = script()
            .split("printf %s ")
            .nth(1)
            .and_then(|rest| rest.split(' ').next())
            .expect("base64 payload");
        let decoded = STANDARD.decode(payload).expect("valid base64");
        assert_eq!(decoded, ALACRITTY_TERMINFO.as_bytes());
        for entry in ["alacritty|", "alacritty+common|", "use=alacritty+common,"] {
            assert!(ALACRITTY_TERMINFO.contains(entry), "source lacks {entry}");
        }
    }

    #[test]
    fn tmux_attach_commands_get_the_launcher_and_others_stay_unchanged() {
        let tmux = "tmux -u new-session -A -s hz-c8dfe3af-1 \\; set-option status off";
        assert_eq!(with_remote_terminfo(tmux), format!("{} {tmux}", launcher()));
        assert_eq!(
            with_remote_terminfo("tmux attach -t work"),
            format!("{} tmux attach -t work", launcher())
        );
        for unchanged in ["tmux kill-session -t hz-c8dfe3af-1", "tmux attach", "htop", ""] {
            assert_eq!(with_remote_terminfo(unchanged), unchanged);
        }
        let wrapped = with_remote_terminfo("tmux new -A -s work").into_owned();
        assert_eq!(with_remote_terminfo(&wrapped), wrapped);
    }
}
