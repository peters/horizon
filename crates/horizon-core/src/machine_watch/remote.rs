//! Constant remote POSIX `sh` probe script, validated `ssh` argument builder,
//! and safe `tmux` attach helpers for watched remote machines.

use std::path::Path;

use crate::error::{Error, Result};
use crate::machines_file::{
    RegisteredMachine, validate_local_ssh_path, validate_machine_name, validate_session_name, validate_ssh_host,
    validate_ssh_user,
};
use crate::panel::{PanelKind, PanelOptions};
use crate::place::{PlaceError, apply_host_tmux_to_options, attaches_a_tmux_session};
use crate::remote_hosts::RemoteHost;
use crate::ssh::SshConnection;

/// Single-word remote command invoked via `ssh`; [`REMOTE_TEXT`] arrives on stdin.
pub const REMOTE_PROGRAM: &str = "sh";

const WATCH_CONNECT_TIMEOUT_ARG: &str = "ConnectTimeout=10";
const WATCH_ALIVE_INTERVAL_ARG: &str = "ServerAliveInterval=15";
const WATCH_ALIVE_COUNT_ARG: &str = "ServerAliveCountMax=3";

macro_rules! claude_tmux_state_hook {
    ($state:literal) => {
        concat!(
            r#"{"type":"command","command":"[ -n \"${TMUX_PANE:-}\" ] && tmux -u set-option -p -t \"$TMUX_PANE\" @horizon_state "#,
            $state,
            r#" >/dev/null 2>&1 || true","timeout":3}"#,
        )
    };
}

/// Constant inline `--settings` JSON passed to remote `claude` `tmux` launches.
///
/// Updates only the owning `tmux` pane's `@horizon_state` option (`working`,
/// `blocked`, `done`, `idle`) via `$TMUX_PANE` so remote `Claude` sessions
/// report permission and question prompts (`NeedsYou`) instead of appearing
/// `Done` when their terminal spinner stops. Writes zero files on the remote
/// machine and interpolates no machine or user input.
pub const REMOTE_CLAUDE_SETTINGS_JSON: &str = concat!(
    r#"{"hooks":{"#,
    r#""SessionStart":[{"matcher":"startup|clear","hooks":["#,
    claude_tmux_state_hook!("idle"),
    r#"]}],"#,
    r#""UserPromptSubmit":[{"hooks":["#,
    claude_tmux_state_hook!("working"),
    r#"]}],"#,
    r#""PreToolUse":[{"matcher":"AskUserQuestion|request_user_input","hooks":["#,
    claude_tmux_state_hook!("blocked"),
    r#"]},{"matcher":"^(?!AskUserQuestion$|request_user_input$).+","hooks":["#,
    claude_tmux_state_hook!("working"),
    r#"]}],"#,
    r#""PostToolUse":[{"hooks":["#,
    claude_tmux_state_hook!("working"),
    r#"]}],"#,
    r#""PermissionRequest":[{"hooks":["#,
    claude_tmux_state_hook!("blocked"),
    r#"]}],"#,
    r#""Elicitation":[{"hooks":["#,
    claude_tmux_state_hook!("blocked"),
    r#"]}],"#,
    r#""ElicitationResult":[{"hooks":["#,
    claude_tmux_state_hook!("working"),
    r#"]}],"#,
    r#""Notification":[{"matcher":"permission_prompt|elicitation_dialog","hooks":["#,
    claude_tmux_state_hook!("blocked"),
    r#"]}],"#,
    r#""Stop":[{"hooks":["#,
    claude_tmux_state_hook!("done"),
    r#"]}],"#,
    r#""StopFailure":[{"hooks":["#,
    claude_tmux_state_hook!("blocked"),
    r#"]}],"#,
    r#""SessionEnd":[{"hooks":["#,
    claude_tmux_state_hook!("idle"),
    r#"]}]"#,
    r#"}}"#,
);

/// Whether `args` already supplies a `--settings` flag to `claude`.
#[must_use]
pub fn args_pass_claude_settings(args: &[String]) -> bool {
    args.iter()
        .any(|arg| arg == "--settings" || arg.starts_with("--settings="))
}

/// Constant POSIX `sh` script streamed to `ssh ... sh` stdin.
///
/// No machine metadata or untrusted value is interpolated into this text.
/// `HORIZON_MACHINE_WATCH_TMUX_SOCKET` is unset in production and may be set by
/// tests to target a private `tmux` server socket.
pub const REMOTE_TEXT: &str = r#"V=1
FAST=2
SLOW=30
tm() { tmux -u ${HORIZON_MACHINE_WATCH_TMUX_SOCKET:+-L "$HORIZON_MACHINE_WATCH_TMUX_SOCKET" -f /dev/null} "$@"; }
cap() {
  out=$(LC_ALL=C printf '%.*s' "$1" "$2")
  [ "$out" = "$2" ] && return 0
  _n=0
  while [ -n "$out" ] && [ "$_n" -lt 4 ]; do
    set -f; set -- $(LC_ALL=C printf '%s' "$out" | LC_ALL=C tail -c 1 | od -An -tu1); set +f
    [ -n "${1:-}" ] && [ "$1" -ge 128 ] || break
    out=$(LC_ALL=C printf '%s\n' "$out" | LC_ALL=C sed 's/.$//')
    _n=$((_n + 1))
    [ "$1" -ge 192 ] && break
  done
}
terminal() {
  case $1 in /dev/*) ;; *) return 0 ;; esac
  ps -t "$1" -o args= 2>/dev/null | {
    a=; b=; c=
    while IFS= read -r l; do a=$b; b=$c; c=$l; done
    for v in "$c" "$b" "$a"; do
      [ -n "$v" ] || continue
      set -f; set -- $v; set +f
      cap 64 "$p"; _p=$out; cap 1024 "$*"
      printf 'A\t%s\t%s\n' "$_p" "$out"
    done
  }
}
pane() {
  p=$1
  s=$(tm display-message -p -t "$p" '#{session_name}' 2>/dev/null) || return 0
  c=$(tm display-message -p -t "$p" '#{pane_current_command}' 2>/dev/null)
  d=$(tm display-message -p -t "$p" '#{pane_current_path}' 2>/dev/null)
  t=$(tm display-message -p -t "$p" '#{pane_title}' 2>/dev/null)
  r=$(tm display-message -p -t "$p" '#{@horizon_state}' 2>/dev/null)
  set -f
  set -- $s; s=$*; set -- $c; c=$*; set -- $d; d=$*; set -- $t; t=$*; set -- $r; r=$*
  set +f
  cap 64 "$p"; _p=$out; cap 128 "$s"; _s=$out; cap 128 "$c"; _c=$out
  cap 512 "$d"; _d=$out; cap 512 "$t"; _t=$out; cap 64 "$r"
  printf 'P\t%s\t%s\t%s\t%s\t%s\t%s\n' "$_p" "$_s" "$_c" "$_d" "$_t" "$out"
  lc=$(printf '%s' "$c" | tr 'A-Z' 'a-z')
  case " sh bash dash zsh ksh fish node nodejs deno bun python python3 ruby perl php java env " in
    *" $lc "*) terminal "$(tm display-message -p -t "$p" '#{pane_tty}' 2>/dev/null)" ;;
  esac
  tm capture-pane -p -t "$p" 2>/dev/null | {
    r1=; r2=; r3=; r4=; r5=; r6=
    while IFS= read -r l; do
      set -f; set -- $l; set +f; r1=$r2; r2=$r3; r3=$r4; r4=$r5; r5=$r6; r6=$*
    done
    for v in "$r1" "$r2" "$r3" "$r4" "$r5" "$r6"; do
      [ -n "$v" ] || continue
      cap 64 "$p"; _p=$out; cap 512 "$v"
      printf 'R\t%s\t%s\n' "$_p" "$out"
    done
  }
}
report() {
  printf 'HZ\t%s\n' "$V"
  rc=0
  if ! command -v tmux >/dev/null 2>&1; then
    printf 'X\tno-tmux\n'; rc=1
  elif panes=$(tm list-panes -a -F '#{pane_id}' 2>/dev/null); then
    i=0
    tm list-sessions -F '#{session_name}' 2>/dev/null | {
      while IFS= read -r s; do
        set -f; set -- $s; set +f; s=$*
        [ -n "$s" ] || continue
        i=$((i + 1)); [ "$i" -le 64 ] || break
        cap 128 "$s"
        printf 'S\t%s\n' "$out"
      done
    }
    i=0
    for p in $panes; do
      case $p in %*) ;; *) continue ;; esac
      i=$((i + 1))
      [ "$i" -le 64 ] || break
      pane "$p"
    done
  else
    printf 'X\tno-server\n'; rc=1
  fi
  printf 'Z\n'
  return "$rc"
}
last=
while :; do
  now=$(report) && step=$FAST || step=$SLOW
  if [ "$now" = "$last" ]; then printf 'B\n'; else printf '%s\n' "$now"; last=$now; fi
  sleep "$step" >/dev/null 2>&1
done
"#;

/// Validated `ssh` argv for watching one registered machine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchTarget {
    /// Registered machine name.
    pub machine: String,
    /// Complete `ssh` argv (excluding the `ssh` program name), ending in [`REMOTE_PROGRAM`].
    pub args: Vec<String>,
}

impl WatchTarget {
    /// Build a validated watch target from a [`RegisteredMachine`] using
    /// [`RegisteredMachine::to_ssh_connection`].
    ///
    /// # Errors
    ///
    /// Returns an error when any machine name, SSH host/user/port, local key or
    /// known-hosts path, or SSH option fails strict validation.
    pub fn from_registered_machine(machine: &RegisteredMachine, home_dir: Option<&Path>) -> Result<Self> {
        let connection = machine.to_ssh_connection(home_dir);
        Self::from_ssh_connection(&machine.name, &connection)
    }

    /// Build a validated watch target from a catalog [`RemoteHost`].
    ///
    /// # Errors
    ///
    /// Returns an error when the host label or SSH connection fails strict validation.
    pub fn from_remote_host(host: &RemoteHost) -> Result<Self> {
        Self::from_ssh_connection(&host.label, &host.ssh_connection)
    }

    /// Build a validated watch target from a machine name and base [`SshConnection`].
    ///
    /// # Errors
    ///
    /// Returns an error when the machine name, SSH route, key path, or extra options
    /// fail validation.
    pub fn from_ssh_connection(machine: &str, connection: &SshConnection) -> Result<Self> {
        let name = validate_machine_name(machine)?;
        let args = watch_ssh_args(connection)?;
        Ok(Self { machine: name, args })
    }
}

/// Build strict non-interactive `ssh` transport arguments ending in `"sh"`.
///
/// Pins `BatchMode=yes`, `StrictHostKeyChecking=yes`, `ConnectTimeout=10`,
/// `ServerAliveInterval=15`, and `ServerAliveCountMax=3`, omits `-t`, preserves
/// validated identity/known-hosts pinning (with `GlobalKnownHostsFile=/dev/null`
/// when `UserKnownHostsFile` is pinned), and rejects arbitrary or unsafe SSH
/// options.
fn watch_ssh_args(connection: &SshConnection) -> Result<Vec<String>> {
    let host = validate_ssh_host(&connection.host)?;
    let user = connection.user.as_deref().map(validate_ssh_user).transpose()?;
    if connection.port == Some(0) {
        return Err(Error::State("SSH port 0 is invalid".to_owned()));
    }
    let identity_file = connection
        .identity_file
        .as_deref()
        .map(|path| validate_local_ssh_path(path, "identity_file"))
        .transpose()?
        .map(|path| expand_tilde(&path));
    let proxy_jump = validate_proxy_jump(connection.proxy_jump.as_deref())?;

    let mut args = Vec::new();
    if let Some(port) = connection.port {
        args.extend(["-p".to_owned(), port.to_string()]);
    }
    if let Some(identity) = &identity_file {
        args.extend(["-i".to_owned(), identity.clone()]);
    }
    if let Some(jump) = proxy_jump {
        args.extend(["-J".to_owned(), jump]);
    }
    args.extend([
        "-o".to_owned(),
        "BatchMode=yes".to_owned(),
        "-o".to_owned(),
        "StrictHostKeyChecking=yes".to_owned(),
        "-o".to_owned(),
        WATCH_CONNECT_TIMEOUT_ARG.to_owned(),
        "-o".to_owned(),
        WATCH_ALIVE_INTERVAL_ARG.to_owned(),
        "-o".to_owned(),
        WATCH_ALIVE_COUNT_ARG.to_owned(),
    ]);

    let mut seen = WatchOptionFlags::default();
    append_validated_watch_options(&connection.extra_args, &mut args, &mut seen)?;

    if identity_file.is_some() {
        if !seen.identities_only {
            args.extend(["-o".to_owned(), "IdentitiesOnly=yes".to_owned()]);
        }
        if !seen.identity_agent {
            args.extend(["-o".to_owned(), "IdentityAgent=none".to_owned()]);
        }
    }
    if seen.user_known_hosts && !seen.global_known_hosts {
        args.extend(["-o".to_owned(), "GlobalKnownHostsFile=/dev/null".to_owned()]);
    }

    let target = match user {
        Some(user) => format!("{user}@{host}"),
        None => host,
    };
    args.push(target);
    args.push(REMOTE_PROGRAM.to_owned());
    Ok(args)
}

#[derive(Default)]
struct WatchOptionFlags {
    identities_only: bool,
    identity_agent: bool,
    user_known_hosts: bool,
    global_known_hosts: bool,
}

fn append_validated_watch_options(
    extra_args: &[String],
    out: &mut Vec<String>,
    seen: &mut WatchOptionFlags,
) -> Result<()> {
    let mut iter = extra_args.iter();
    while let Some(arg) = iter.next() {
        if arg == "-t" {
            continue;
        }
        if arg != "-o" {
            return Err(Error::State(format!("unsupported SSH watch argument '{arg}'")));
        }
        let Some(opt) = iter.next() else {
            return Err(Error::State("dangling '-o' in SSH watch extra_args".to_owned()));
        };
        if opt.starts_with("BatchMode=")
            || opt.starts_with("ConnectTimeout=")
            || opt.starts_with("ServerAliveInterval=")
            || opt.starts_with("ServerAliveCountMax=")
            || opt == "StrictHostKeyChecking=yes"
        {
            continue;
        }
        if opt == "IdentitiesOnly=yes" {
            seen.identities_only = true;
            out.extend(["-o".to_owned(), opt.clone()]);
            continue;
        }
        if opt == "IdentityAgent=none" {
            seen.identity_agent = true;
            out.extend(["-o".to_owned(), opt.clone()]);
            continue;
        }
        if opt == "GlobalKnownHostsFile=/dev/null" {
            seen.global_known_hosts = true;
            out.extend(["-o".to_owned(), opt.clone()]);
            continue;
        }
        if let Some(known_hosts) = opt.strip_prefix("UserKnownHostsFile=") {
            let checked = validate_local_ssh_path(known_hosts, "known_hosts_file")?;
            seen.user_known_hosts = true;
            out.extend([
                "-o".to_owned(),
                format!("UserKnownHostsFile={}", expand_tilde(&checked)),
            ]);
            continue;
        }
        return Err(Error::State(format!("unsupported SSH watch option '{opt}'")));
    }
    Ok(())
}

fn validate_proxy_jump(value: Option<&str>) -> Result<Option<String>> {
    let Some(jump) = value.map(str::trim).filter(|text| !text.is_empty()) else {
        return Ok(None);
    };
    if jump.starts_with('-')
        || jump.len() > 253
        || jump.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || !jump
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'@' | b',' | b'[' | b']'))
    {
        return Err(Error::State(format!("invalid SSH proxy_jump '{jump}'")));
    }
    Ok(Some(jump.to_owned()))
}

fn expand_tilde(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return std::path::PathBuf::from(home).join(rest).display().to_string();
    }
    path.to_owned()
}

/// Extract any validated `tmux` session name attached by `remote_command`.
///
/// Recognizes `tmux [-u …] new-session|new … -A … -s <session>` and
/// `tmux [-u …] attach|attach-session|a … -t <session>`.
#[must_use]
pub fn extract_attached_tmux_session(remote_command: Option<&str>) -> Option<String> {
    if !attaches_a_tmux_session(remote_command) {
        return None;
    }
    let words: Vec<&str> = remote_command?.split_whitespace().collect();
    let subcmd_idx = words
        .iter()
        .skip(1)
        .position(|word| matches!(*word, "new" | "new-session" | "attach" | "attach-session" | "a"))?
        + 1;
    let flag = match *words.get(subcmd_idx)? {
        "new" | "new-session" => "-s",
        "attach" | "attach-session" | "a" => "-t",
        _ => return None,
    };
    let tail = words.get(subcmd_idx + 1..)?;
    let cmd_end = tail
        .iter()
        .position(|word| matches!(*word, ";" | "\\;"))
        .unwrap_or(tail.len());
    for pair in tail[..cmd_end].windows(2) {
        if pair[0] == flag {
            let candidate = pair[1].trim_matches('\'');
            return validate_session_name(candidate).ok();
        }
    }
    None
}

/// Build validated [`PanelOptions`] for attaching an SSH panel directly to an
/// existing remote `tmux` session on `host`.
///
/// The resulting panel uses `tmux -u new-session -A -s <session> \; set-option status off`
/// so it inherits automatic reconnect on SSH `exit 255`, sets `opts.machine` to
/// `host.label`, and leaves `opts.machine_session` as `None` so closing the panel
/// detaches without killing a pre-existing remote `tmux` session.
///
/// # Errors
///
/// Returns [`PlaceError::InvalidTarget`] when `session` or `host`'s SSH route
/// fails strict validation.
pub fn attach_session_options(host: &RemoteHost, session: &str) -> std::result::Result<PanelOptions, PlaceError> {
    let checked_session = validate_session_name(session).map_err(|err| PlaceError::InvalidTarget {
        machine: host.label.clone(),
        reason: err.to_string(),
    })?;
    let mut attach_host = host.clone();
    attach_host.default_folder = None;
    let mut opts = PanelOptions {
        name: Some(checked_session.clone()),
        kind: PanelKind::Shell,
        ..PanelOptions::default()
    };
    apply_host_tmux_to_options(&mut opts, &attach_host, &checked_session)?;
    // Keep machine_session unset so closing an attached watched session detaches
    // rather than running `tmux kill-session` against a pre-existing session.
    opts.machine_session = None;
    Ok(opts)
}
