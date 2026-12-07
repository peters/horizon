//! Workspace placement (`Local` vs remote machine + optional folder) and `tmux`
//! session lifecycle for remote machine panels.
//!
//! When a workspace is placed on a machine (`!place.is_local()`), new `Shell`,
//! `Command`, and CLI agent panels transform into SSH panels running inside
//! deterministic per-panel `tmux` sessions (`hz-<ws8>-<n>`) on that machine,
//! starting in the workspace's remote folder override or the host's default
//! folder. Quitting Horizon leaves remote `tmux` sessions running so the next
//! start reattaches (`new-session -A`); explicitly closing a placed panel
//! schedules a bounded background [`SessionKill`] (`tmux kill-session -t`).

use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::agent_auto_mode::AutoModeStart;
use crate::agents::agent_definition;
use crate::machines_file::{
    posix_quote, validate_local_ssh_path, validate_remote_folder, validate_session_name, validate_ssh_host,
    validate_ssh_user,
};
use crate::panel::{PanelKind, PanelOptions, PanelResume};
use crate::remote_hosts::{RemoteHost, RemoteHostCatalog};
use crate::ssh::SshConnection;

mod reconnect;
mod terminfo;
mod workspace_place;

pub use reconnect::{
    AfterConnectionLoss, ConnectionLoss, RECONNECT_RESET_AFTER, SSH_CONNECTION_FAILURE, after_connection_loss,
    attaches_a_tmux_session, reconnect_delay,
};
pub use terminfo::with_remote_terminfo;
pub use workspace_place::WorkspacePlace;

const SESSION_ID_CHARS: usize = 8;
const SESSION_PREFIX: &str = "hz";
const CONNECT_TIMEOUT_ARG: &str = "ConnectTimeout=10";

/// Maximum duration a background `tmux kill-session` SSH command may run.
pub const SESSION_KILL_TIMEOUT: Duration = Duration::from_secs(10);
const KILL_POLL: Duration = Duration::from_millis(25);

/// Workspace context needed to pick the next deterministic `tmux` session name.
#[derive(Clone, Copy, Debug)]
pub struct PlaceWorkspace<'a> {
    pub local_id: &'a str,
    pub sessions: &'a [&'a str],
}

/// Reason a panel could not be placed onto a workspace's configured machine.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PlaceError {
    #[error(
        "machine '{machine}' is not in Horizon's remote host catalog; move this workspace to another machine or to This computer"
    )]
    MachineUnavailable { machine: String },
    #[error("machine '{machine}' has an invalid SSH or tmux target: {reason}")]
    InvalidTarget { machine: String, reason: String },
}

/// Whether creating a panel of `kind` in a machine-placed workspace turns it
/// into a remote SSH `tmux` panel (`Shell`, `Command`, and all CLI agents).
#[must_use]
pub fn moves_to_machine(kind: PanelKind) -> bool {
    matches!(kind, PanelKind::Shell | PanelKind::Command) || kind.is_agent()
}

/// Transform `opts` into an SSH `tmux` panel when `place` names a machine and
/// `opts.kind` [`moves_to_machine`].
///
/// # Errors
///
/// Returns [`PlaceError::MachineUnavailable`] when `catalog` has no matching
/// host, or [`PlaceError::InvalidTarget`] when any host/user/folder/command
/// field fails validation.
pub fn place_command(
    opts: &mut PanelOptions,
    place: &WorkspacePlace,
    catalog: &RemoteHostCatalog,
    workspace: &PlaceWorkspace<'_>,
) -> Result<(), PlaceError> {
    let Some(machine_name) = place.machine() else {
        return Ok(());
    };
    if !moves_to_machine(opts.kind) {
        return Ok(());
    }
    let Some(host) = catalog.find(machine_name) else {
        return Err(PlaceError::MachineUnavailable {
            machine: machine_name.to_owned(),
        });
    };
    let session = next_session(workspace);
    apply_host_tmux_for_place(opts, host, &session, place, None)
}

/// Transform `opts` in-place so it launches inside `tmux` session `session` on `host`.
///
/// Shared by `WorkspacePlace` panel creation and 1-click `tmux` launches from
/// the `Remote Hosts` overlay.
///
/// # Errors
///
/// Returns [`PlaceError::InvalidTarget`] if the host route, folder, session
/// name, or command fails validation.
pub fn apply_host_tmux_to_options(opts: &mut PanelOptions, host: &RemoteHost, session: &str) -> Result<(), PlaceError> {
    apply_host_tmux_with_folder(opts, host, session, host.default_folder.as_deref())
}

/// Transform `opts` in-place so it launches inside `tmux` session `session` on
/// `host`, resolving the starting directory with precedence:
/// `folder_override` > `place.remote_folder()` (when `place` targets `host`) >
/// `host.default_folder`.
///
/// # Errors
///
/// Returns [`PlaceError::InvalidTarget`] if the host route, folder, session
/// name, or command fails validation.
pub fn apply_host_tmux_for_place(
    opts: &mut PanelOptions,
    host: &RemoteHost,
    session: &str,
    place: &WorkspacePlace,
    folder_override: Option<&str>,
) -> Result<(), PlaceError> {
    let workspace_folder = place
        .machine()
        .filter(|machine| machine.eq_ignore_ascii_case(&host.label))
        .and_then(|_| place.remote_folder());
    let folder = folder_override.or(workspace_folder).or(host.default_folder.as_deref());
    apply_host_tmux_with_folder(opts, host, session, folder)
}

fn apply_host_tmux_with_folder(
    opts: &mut PanelOptions,
    host: &RemoteHost,
    session: &str,
    folder: Option<&str>,
) -> Result<(), PlaceError> {
    let invalid = |reason: String| PlaceError::InvalidTarget {
        machine: host.label.clone(),
        reason,
    };
    let checked_session = validate_session_name(session).map_err(|err| invalid(err.to_string()))?;
    let checked_folder = folder
        .map(validate_remote_folder)
        .transpose()
        .map_err(|err| invalid(err.to_string()))?;
    let shell_cmd = remote_program_command(opts.kind, opts.command.as_deref(), &opts.args).map_err(invalid)?;
    let connection = build_tmux_ssh_connection(
        &host.ssh_connection,
        &remote_tmux_command(&checked_session, checked_folder.as_deref(), shell_cmd.as_deref()),
    )
    .map_err(invalid)?;

    let resolved_title = resolved_remote_panel_title(opts.kind, opts.name.as_deref(), opts.name_is_custom, &host.label);
    opts.name = Some(resolved_title.0);
    opts.name_is_custom = Some(resolved_title.1);
    opts.kind = PanelKind::Ssh;
    opts.command = None;
    opts.args.clear();
    opts.cwd = None;
    opts.resume = PanelResume::Fresh;
    opts.session_binding = None;
    opts.ssh_connection = Some(connection);
    opts.machine = Some(host.label.clone());
    opts.machine_session = Some(checked_session);
    Ok(())
}

fn resolved_remote_panel_title(
    kind: PanelKind,
    name: Option<&str>,
    name_is_custom: Option<bool>,
    host_label: &str,
) -> (String, bool) {
    if name_is_custom == Some(true)
        && let Some(custom) = name.filter(|text| !text.trim().is_empty())
    {
        return (custom.to_owned(), true);
    }
    match name.map(str::trim).filter(|text| !text.is_empty()) {
        None => (host_label.to_owned(), false),
        Some(label) if kind == PanelKind::Shell && label.eq_ignore_ascii_case("shell") => {
            (host_label.to_owned(), false)
        }
        Some(label) if label == host_label => (host_label.to_owned(), false),
        Some(label) => (format!("{label} \u{00B7} {host_label}"), false),
    }
}

fn remote_program_command(
    kind: PanelKind,
    explicit_command: Option<&str>,
    args: &[String],
) -> Result<Option<String>, String> {
    let explicit_command = explicit_command.map(str::trim).filter(|cmd| !cmd.is_empty());
    let program = match explicit_command {
        Some(cmd) => Some(cmd),
        None if kind.is_agent() => agent_definition(kind).map(|def| def.default_command),
        None => None,
    };
    let Some(program) = program else {
        return Ok(None);
    };
    if program.chars().any(char::is_control) {
        return Err("remote command program must not contain control characters".to_owned());
    }
    if args.iter().any(|arg| arg.contains('\0')) {
        return Err("remote command arguments must not contain NUL bytes".to_owned());
    }
    let start = AutoModeStart::of(kind, explicit_command, args);
    let mut words: Vec<String> = start.args.iter().map(|arg| posix_quote(arg)).collect();
    if kind == PanelKind::Claude && !crate::machine_watch::args_pass_claude_settings(args) {
        words.push(posix_quote("--settings"));
        words.push(posix_quote(crate::machine_watch::REMOTE_CLAUDE_SETTINGS_JSON));
    }
    Ok(Some(if let Some(checked_mode) = start.checked {
        checked_mode.remote_command(&words)
    } else {
        words.insert(0, posix_quote(program));
        words.join(" ")
    }))
}

fn is_allowed_ssh_option(opt: &str) -> bool {
    if matches!(
        opt,
        "IdentitiesOnly=yes"
            | "IdentitiesOnly=no"
            | "IdentityAgent=none"
            | "StrictHostKeyChecking=yes"
            | "StrictHostKeyChecking=accept-new"
            | "StrictHostKeyChecking=no"
    ) {
        return true;
    }
    if let Some(value) = opt.strip_prefix("UserKnownHostsFile=") {
        return validate_local_ssh_path(value, "known_hosts_file").is_ok();
    }
    if let Some(value) = opt
        .strip_prefix("ConnectTimeout=")
        .or_else(|| opt.strip_prefix("ServerAliveInterval="))
        .or_else(|| opt.strip_prefix("ServerAliveCountMax="))
    {
        return value.parse::<u16>().is_ok_and(|secs| secs > 0);
    }
    matches!(opt, "BatchMode=yes" | "BatchMode=no")
}

fn copy_validated_ssh_extra_args(
    extra_args: &[String],
    skip_connect_timeout_and_batch: bool,
    out: &mut Vec<String>,
) -> Result<(), String> {
    let mut iter = extra_args.iter();
    while let Some(arg) = iter.next() {
        if arg == "-t" {
            continue;
        }
        if arg == "-o" {
            let Some(opt) = iter.next() else {
                return Err("dangling '-o' in SSH extra_args".to_owned());
            };
            if !is_allowed_ssh_option(opt) {
                return Err(format!("unsupported SSH option '{opt}'"));
            }
            if skip_connect_timeout_and_batch && (opt.starts_with("ConnectTimeout=") || opt.starts_with("BatchMode=")) {
                continue;
            }
            out.push("-o".to_owned());
            out.push(opt.clone());
            continue;
        }
        return Err(format!("unsupported SSH extra argument '{arg}'"));
    }
    Ok(())
}

fn validate_optional_proxy_jump(value: Option<&str>) -> Result<Option<String>, String> {
    let Some(jump) = value.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    if jump.starts_with('-')
        || jump.len() > 253
        || jump.chars().any(|ch| ch.is_control() || ch.is_whitespace())
        || !jump
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b':' | b'@' | b',' | b'[' | b']'))
    {
        return Err(format!("invalid SSH proxy_jump '{jump}'"));
    }
    Ok(Some(jump.to_owned()))
}

fn build_tmux_ssh_connection(base: &SshConnection, remote_command: &str) -> Result<SshConnection, String> {
    let host = validate_ssh_host(&base.host).map_err(|err| err.to_string())?;
    let user = base
        .user
        .as_deref()
        .map(validate_ssh_user)
        .transpose()
        .map_err(|err| err.to_string())?;
    if base.port == Some(0) {
        return Err("SSH port 0 is invalid".to_owned());
    }
    let identity_file = base
        .identity_file
        .as_deref()
        .map(|path| validate_local_ssh_path(path, "identity_file"))
        .transpose()
        .map_err(|err| err.to_string())?;
    let proxy_jump = validate_optional_proxy_jump(base.proxy_jump.as_deref())?;

    let mut extra_args = Vec::with_capacity(base.extra_args.len() + 3);
    extra_args.extend(["-o".to_owned(), CONNECT_TIMEOUT_ARG.to_owned(), "-t".to_owned()]);
    copy_validated_ssh_extra_args(&base.extra_args, true, &mut extra_args)?;

    Ok(SshConnection {
        host,
        port: base.port,
        user,
        identity_file,
        proxy_jump,
        remote_command: Some(remote_command.to_owned()),
        extra_args,
    })
}

/// Build the `tmux` attach-or-create command for a remote shell (`status off`).
#[must_use]
pub fn session_command(session: &str, folder: Option<&str>) -> String {
    remote_tmux_command(session, folder, None)
}

/// Build the `tmux` attach-or-create command with an optional folder and shell command.
#[must_use]
pub fn remote_tmux_command(session: &str, folder: Option<&str>, shell_command: Option<&str>) -> String {
    let dir_part = folder
        .map(|dir| format!(" -c {}", posix_quote(dir)))
        .unwrap_or_default();
    let cmd_part = shell_command
        .map(|cmd| format!(" {}", posix_quote(cmd)))
        .unwrap_or_default();
    format!("tmux -u new-session -A -s {session}{dir_part}{cmd_part} \\; set-option status off")
}

/// Next unused `hz-<ws8>-<n>` session name in `workspace`.
#[must_use]
pub fn next_session(workspace: &PlaceWorkspace<'_>) -> String {
    let prefix = session_prefix(workspace.local_id);
    let mut number = 1_usize;
    while workspace
        .sessions
        .iter()
        .any(|session| session_number(session, &prefix) == Some(number))
    {
        number = number.saturating_add(1);
    }
    format!("{prefix}-{number}")
}

fn session_number(session: &str, prefix: &str) -> Option<usize> {
    session.strip_prefix(prefix)?.strip_prefix('-')?.parse::<usize>().ok()
}

/// Stable `hz-<8-hex-chars>` prefix derived from a workspace `local_id`.
#[must_use]
pub fn session_prefix(local_id: &str) -> String {
    format!("{SESSION_PREFIX}-{}", id_hex(local_id))
}

fn id_hex(local_id: &str) -> String {
    let digits: String = local_id
        .chars()
        .filter(char::is_ascii_hexdigit)
        .map(|ch| ch.to_ascii_lowercase())
        .take(SESSION_ID_CHARS)
        .collect();
    if digits.len() == SESSION_ID_CHARS {
        return digits;
    }
    format!("{:08x}", fnv1a(local_id))
}

fn fnv1a(text: &str) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for byte in text.bytes() {
        hash ^= u32::from(byte);
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}

/// Extract a Horizon-managed `hz-…` `tmux` session name from `remote_command`, if present.
#[must_use]
pub fn extract_managed_tmux_session(remote_command: Option<&str>) -> Option<String> {
    if !attaches_a_tmux_session(remote_command) {
        return None;
    }
    let words: Vec<&str> = remote_command?.split_whitespace().collect();
    for pair in words.windows(2) {
        if pair[0] == "-s" && pair[1].starts_with("hz-") {
            return validate_session_name(pair[1]).ok();
        }
    }
    None
}

/// Remote command that terminates `session` on the remote machine.
#[must_use]
pub fn kill_command(session: &str) -> String {
    format!("tmux kill-session -t {session}")
}

/// Best-effort remote `tmux kill-session` command run on a worker thread when a
/// placed panel is explicitly closed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionKill {
    pub session: String,
    pub program: String,
    pub args: Vec<String>,
}

impl SessionKill {
    /// Build a validated `SessionKill` for `session` over `connection`.
    ///
    /// Returns `None` if `session` or `connection` fails strict token validation
    /// (for example, in a tampered runtime snapshot).
    #[must_use]
    pub fn over(connection: &SshConnection, session: &str) -> Option<Self> {
        let checked_session = validate_session_name(session).ok()?;
        let host = validate_ssh_host(&connection.host).ok()?;
        let user = connection.user.as_deref().map(validate_ssh_user).transpose().ok()?;
        if connection.port == Some(0) {
            return None;
        }
        let identity_file = connection
            .identity_file
            .as_deref()
            .map(|path| validate_local_ssh_path(path, "identity_file"))
            .transpose()
            .ok()?;
        let proxy_jump = validate_optional_proxy_jump(connection.proxy_jump.as_deref()).ok()?;

        let mut extra_args = vec![
            "-o".to_owned(),
            "BatchMode=yes".to_owned(),
            "-o".to_owned(),
            CONNECT_TIMEOUT_ARG.to_owned(),
        ];
        copy_validated_ssh_extra_args(&connection.extra_args, true, &mut extra_args).ok()?;

        let kill_conn = SshConnection {
            host,
            port: connection.port,
            user,
            identity_file,
            proxy_jump,
            remote_command: Some(kill_command(&checked_session)),
            extra_args,
        };
        Some(Self {
            session: checked_session,
            program: "ssh".to_owned(),
            args: kill_conn.to_command_args(),
        })
    }

    /// Run `ssh … tmux kill-session` with [`SESSION_KILL_TIMEOUT`] on a worker thread.
    pub fn run(&self) {
        self.run_within(SESSION_KILL_TIMEOUT);
    }

    /// Run `ssh … tmux kill-session` bounded to `limit`.
    pub fn run_within(&self, limit: Duration) {
        match self.spawn_and_wait(limit) {
            Ok(status) if status.success() => {
                tracing::info!(session = %self.session, "ended remote tmux session of closed panel");
            }
            Ok(status) => {
                tracing::warn!(
                    session = %self.session,
                    code = status.code(),
                    "remote tmux session kill exited non-zero"
                );
            }
            Err(error) => {
                tracing::warn!(
                    session = %self.session,
                    %error,
                    "remote tmux session kill did not complete"
                );
            }
        }
    }

    fn spawn_and_wait(&self, limit: Duration) -> std::io::Result<ExitStatus> {
        let mut child = Command::new(&self.program)
            .args(&self.args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        let deadline = Instant::now() + limit;
        loop {
            if let Some(status) = child.try_wait()? {
                return Ok(status);
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("kill of tmux session {} timed out after {limit:?}", self.session),
                ));
            }
            std::thread::sleep(KILL_POLL);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use crate::panel::{PanelKind, PanelOptions};
    use crate::remote_hosts::{RemoteHost, RemoteHostCatalog, RemoteHostSources, RemoteHostStatus};
    use crate::ssh::SshConnection;

    use super::{
        PlaceError, PlaceWorkspace, SessionKill, WorkspacePlace, attaches_a_tmux_session, moves_to_machine,
        place_command, session_prefix,
    };

    fn sample_catalog() -> RemoteHostCatalog {
        RemoteHostCatalog {
            hosts: vec![RemoteHost {
                label: "gpu-box".to_owned(),
                ssh_connection: SshConnection {
                    host: "127.0.0.1".to_owned(),
                    port: Some(2222),
                    user: Some("root".to_owned()),
                    identity_file: Some("/tmp/key".to_owned()),
                    extra_args: vec![
                        "-o".to_owned(),
                        "IdentitiesOnly=yes".to_owned(),
                        "-o".to_owned(),
                        "UserKnownHostsFile=/tmp/kh".to_owned(),
                    ],
                    ..SshConnection::default()
                },
                sources: RemoteHostSources {
                    machines_file: true,
                    ssh_config: false,
                    tailscale: false,
                },
                status: RemoteHostStatus::Online,
                last_seen_secs: None,
                os: None,
                hostname: None,
                tags: Vec::new(),
                ips: Vec::new(),
                default_folder: Some("/workspace/repo".to_owned()),
                machine_facts: None,
            }],
            refreshed_at: None,
        }
    }

    #[test]
    fn workspace_place_omits_local_and_roundtrips_machine_name() {
        assert!(WorkspacePlace::Local.is_local());
        assert_eq!(serde_json::to_string(&WorkspacePlace::Local).unwrap(), "null");
        let encoded = serde_json::to_string(&WorkspacePlace::Machine("gpu-box".to_owned())).unwrap();
        assert_eq!(encoded, "\"gpu-box\"");
        let decoded: WorkspacePlace = serde_json::from_str(&encoded).unwrap();
        assert!(decoded.is_machine("gpu-box"));
    }

    #[test]
    fn shell_and_cli_agents_transform_into_deterministic_tmux_ssh_panels() {
        let catalog = sample_catalog();
        let place = WorkspacePlace::Machine("gpu-box".to_owned());

        let mut shell = PanelOptions {
            name: Some("Shell".to_owned()),
            kind: PanelKind::Shell,
            ..PanelOptions::default()
        };
        place_command(
            &mut shell,
            &place,
            &catalog,
            &PlaceWorkspace {
                local_id: "c8dfe3af-1234-5678-9abc-def012345678",
                sessions: &[],
            },
        )
        .expect("placed shell");
        assert_eq!(shell.kind, PanelKind::Ssh);
        assert_eq!(shell.name.as_deref(), Some("gpu-box"));
        assert_eq!(shell.machine.as_deref(), Some("gpu-box"));
        assert_eq!(shell.machine_session.as_deref(), Some("hz-c8dfe3af-1"));
        let conn = shell.ssh_connection.as_ref().expect("ssh connection");
        assert_eq!(
            conn.remote_command.as_deref(),
            Some("tmux -u new-session -A -s hz-c8dfe3af-1 -c '/workspace/repo' \\; set-option status off")
        );
        assert!(attaches_a_tmux_session(conn.remote_command.as_deref()));
        assert!(conn.extra_args.iter().any(|arg| arg == "-t"));

        // Second panel in the same workspace picks -2 and quotes agent args safely.
        let mut claude = PanelOptions {
            name: Some("Claude Code".to_owned()),
            kind: PanelKind::Claude,
            args: vec!["--permission-mode".to_owned(), "auto".to_owned()],
            ..PanelOptions::default()
        };
        place_command(
            &mut claude,
            &place,
            &catalog,
            &PlaceWorkspace {
                local_id: "c8dfe3af-1234-5678-9abc-def012345678",
                sessions: &["hz-c8dfe3af-1"],
            },
        )
        .expect("placed claude");
        assert_eq!(claude.kind, PanelKind::Ssh);
        assert_eq!(claude.name.as_deref(), Some("Claude Code \u{00B7} gpu-box"));
        assert_eq!(claude.machine_session.as_deref(), Some("hz-c8dfe3af-2"));
        let claude_cmd = claude
            .ssh_connection
            .as_ref()
            .and_then(|c| c.remote_command.as_deref())
            .expect("remote command");
        assert!(claude_cmd.contains("hz-c8dfe3af-2"));
        assert!(claude_cmd.contains("claude"));
        assert!(claude_cmd.contains("--permission-mode"));
        assert!(claude_cmd.contains("--settings"));
        assert!(claude_cmd.contains("@horizon_state"));
        assert_eq!(
            crate::machine_watch::extract_attached_tmux_session(Some(claude_cmd)),
            Some("hz-c8dfe3af-2".to_owned())
        );
        assert!(attaches_a_tmux_session(Some(claude_cmd)));

        // Agy and all other CLI agents move to machine; Browser and Device stay local/unchanged.
        assert!(moves_to_machine(PanelKind::Agy));
        assert!(!moves_to_machine(PanelKind::Browser));
        assert!(!moves_to_machine(PanelKind::Device));
    }

    #[test]
    fn claude_placement_preserves_explicit_settings_and_skips_non_claude_agents() {
        let catalog = sample_catalog();
        let place = WorkspacePlace::Machine("gpu-box".to_owned());

        let mut custom_claude = PanelOptions {
            kind: PanelKind::Claude,
            args: vec!["--settings".to_owned(), "/etc/claude.json".to_owned()],
            ..PanelOptions::default()
        };
        place_command(
            &mut custom_claude,
            &place,
            &catalog,
            &PlaceWorkspace {
                local_id: "c8dfe3af-1234-5678-9abc-def012345678",
                sessions: &["hz-c8dfe3af-1", "hz-c8dfe3af-2"],
            },
        )
        .expect("placed custom claude");
        let custom_cmd = custom_claude
            .ssh_connection
            .as_ref()
            .and_then(|c| c.remote_command.as_deref())
            .expect("custom remote command");
        assert_eq!(custom_cmd.matches("--settings").count(), 1);
        assert!(!custom_cmd.contains("@horizon_state"));

        let mut codex = PanelOptions {
            kind: PanelKind::Codex,
            ..PanelOptions::default()
        };
        place_command(
            &mut codex,
            &place,
            &catalog,
            &PlaceWorkspace {
                local_id: "c8dfe3af-1234-5678-9abc-def012345678",
                sessions: &[],
            },
        )
        .expect("placed codex");
        let codex_cmd = codex
            .ssh_connection
            .as_ref()
            .and_then(|c| c.remote_command.as_deref())
            .expect("codex remote command");
        assert!(!codex_cmd.contains("--settings"));
    }

    #[test]
    fn an_agent_on_a_machine_starts_in_its_automatic_mode() {
        let catalog = sample_catalog();
        let place = WorkspacePlace::Machine("gpu-box".to_owned());
        let workspace = PlaceWorkspace {
            local_id: "c8dfe3af-1234-5678-9abc-def012345678",
            sessions: &[],
        };
        // The command that `tmux` gets, without the quotes for the login shell.
        let tmux_command = |mut opts: PanelOptions| {
            place_command(&mut opts, &place, &catalog, &workspace).expect("placed agent");
            let remote = opts
                .ssh_connection
                .and_then(|connection| connection.remote_command)
                .expect("remote command");
            assert_eq!(
                crate::machine_watch::extract_attached_tmux_session(Some(&remote)),
                Some("hz-c8dfe3af-1".to_owned()),
                "{remote}"
            );
            assert_eq!(
                super::extract_managed_tmux_session(Some(&remote)),
                Some("hz-c8dfe3af-1".to_owned()),
                "{remote}"
            );
            remote.replace(r"'\''", "'")
        };
        let checked = |program: &str, mode: &str| {
            format!("then exec {program} {mode} \"$@\"; else exec {program} \"$@\"; fi' sh")
        };

        // The default preset, and a panel whose arguments an earlier version saved.
        for args in [
            vec!["--approve-for-me".to_owned(), "--no-alt-screen".to_owned()],
            vec!["--no-alt-screen".to_owned()],
        ] {
            let codex = tmux_command(PanelOptions {
                kind: PanelKind::Codex,
                args,
                ..PanelOptions::default()
            });
            assert!(codex.contains("'sh -c 'if codex --help "), "{codex}");
            assert!(
                codex.contains(&format!(
                    "{} '--no-alt-screen'' \\;",
                    checked("codex", "--approve-for-me")
                )),
                "{codex}"
            );
        }

        // The Remote Hosts launch without a configured preset names the default program.
        let grok = tmux_command(PanelOptions {
            kind: PanelKind::Grok,
            command: Some("grok".to_owned()),
            ..PanelOptions::default()
        });
        assert!(
            grok.contains(&format!("{}' \\;", checked("grok", "--permission-mode auto"))),
            "{grok}"
        );

        let claude = tmux_command(PanelOptions {
            kind: PanelKind::Claude,
            ..PanelOptions::default()
        });
        assert!(
            claude.contains("''claude' '--permission-mode' 'auto' '--settings' "),
            "{claude}"
        );
        let agy = tmux_command(PanelOptions {
            kind: PanelKind::Agy,
            ..PanelOptions::default()
        });
        assert!(agy.contains("''agy' '--mode' 'auto'' \\;"), "{agy}");

        // A mode that the arguments select, a custom program and a program
        // without a mode stay as they are.
        let read_only = tmux_command(PanelOptions {
            kind: PanelKind::Codex,
            args: vec!["--sandbox".to_owned(), "read-only".to_owned()],
            ..PanelOptions::default()
        });
        assert!(
            read_only.contains("''codex' '--sandbox' 'read-only'' \\;"),
            "{read_only}"
        );
        let custom = tmux_command(PanelOptions {
            kind: PanelKind::Codex,
            command: Some("/opt/custom-codex".to_owned()),
            ..PanelOptions::default()
        });
        assert!(custom.contains("''/opt/custom-codex'' \\;"), "{custom}");
        let pi = tmux_command(PanelOptions {
            kind: PanelKind::Pi,
            ..PanelOptions::default()
        });
        assert!(pi.contains("''pi'' \\;"), "{pi}");
    }

    #[test]
    fn missing_machine_and_tampered_session_kill_are_refused() {
        let catalog = RemoteHostCatalog::default();
        let mut opts = PanelOptions::default();
        let err = place_command(
            &mut opts,
            &WorkspacePlace::Machine("gone-box".to_owned()),
            &catalog,
            &PlaceWorkspace {
                local_id: "short",
                sessions: &[],
            },
        )
        .expect_err("missing machine must fail");
        assert_eq!(
            err,
            PlaceError::MachineUnavailable {
                machine: "gone-box".to_owned(),
            }
        );
        assert_eq!(session_prefix("short").len(), 11);

        let valid_conn = SshConnection {
            host: "127.0.0.1".to_owned(),
            extra_args: vec![
                "-o".to_owned(),
                "ConnectTimeout=10".to_owned(),
                "-t".to_owned(),
                "-o".to_owned(),
                "IdentitiesOnly=yes".to_owned(),
            ],
            ..SshConnection::default()
        };
        let kill = SessionKill::over(&valid_conn, "hz-c8dfe3af-1").expect("valid kill");
        assert!(!kill.args.iter().any(|arg| arg == "-t"));
        assert!(kill.args.iter().any(|arg| arg == "BatchMode=yes"));
        assert!(kill.args.iter().any(|arg| arg == "IdentitiesOnly=yes"));
        for pair in kill.args.windows(2) {
            if pair[0] == "-o" {
                assert!(pair[1].contains('='), "dangling -o before {:?}", pair[1]);
            }
        }
        assert_eq!(
            kill.args.last().map(String::as_str),
            Some("tmux kill-session -t hz-c8dfe3af-1")
        );

        assert!(SessionKill::over(&valid_conn, "bad;rm -rf /").is_none());
        let bad_conn = SshConnection {
            host: "-oProxyCommand=evil".to_owned(),
            ..SshConnection::default()
        };
        assert!(SessionKill::over(&bad_conn, "hz-c8dfe3af-1").is_none());
        let bad_opt_conn = SshConnection {
            host: "127.0.0.1".to_owned(),
            extra_args: vec!["-o".to_owned(), "ProxyCommand=evil".to_owned()],
            ..SshConnection::default()
        };
        assert!(SessionKill::over(&bad_opt_conn, "hz-c8dfe3af-1").is_none());

        // Verify bounded timeout kills a slow child quickly.
        let slow = SessionKill {
            session: "hz-c8dfe3af-1".to_owned(),
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), "sleep 5".to_owned()],
        };
        let started = std::time::Instant::now();
        slow.run_within(Duration::from_millis(60));
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn workspace_place_omits_local_and_roundtrips_machine_placement_on_board() {
        let mut board = crate::Board::new();
        let local_ws = board.create_workspace("Local");
        let remote_ws = board.create_workspace("Cloud");
        assert!(board.set_workspace_place(remote_ws, WorkspacePlace::Machine("gpu-box".into())));
        assert!(!board.set_workspace_place(remote_ws, WorkspacePlace::Machine("gpu-box".into())));

        let state = crate::RuntimeState::from_board(
            &board,
            crate::config::WindowConfig::default(),
            crate::view::CanvasViewState::default(),
        );
        let yaml = serde_yaml::to_string(&state).expect("serialize runtime state");
        assert!(
            yaml.contains("place: gpu-box"),
            "machine placement should serialize cleanly: {yaml}"
        );
        assert_eq!(
            yaml.matches("place:").count(),
            1,
            "local workspace must omit place field: {yaml}"
        );

        let decoded: crate::RuntimeState = serde_yaml::from_str(&yaml).expect("deserialize runtime state");
        let restored = crate::Board::from_runtime_state(&decoded).expect("restore board");
        let restored_local = restored
            .workspaces
            .iter()
            .find(|ws| ws.name == "Local")
            .expect("local ws");
        let restored_remote = restored
            .workspaces
            .iter()
            .find(|ws| ws.name == "Cloud")
            .expect("remote ws");
        assert_eq!(restored_local.place, WorkspacePlace::Local);
        assert_eq!(restored_remote.place, WorkspacePlace::Machine("gpu-box".into()));
        let _ = local_ws;
    }

    #[test]
    fn workspace_place_folder_roundtrips_yaml_json_and_preserves_same_machine() {
        let api_place = WorkspacePlace::machine_with_folder("gpu-box", Some(" /workspace/api "));
        let web_place = WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/web/"));
        assert_eq!(api_place.machine(), Some("gpu-box"));
        assert_eq!(api_place.remote_folder(), Some("/workspace/api"));
        assert_eq!(api_place.remote_folder_basename(), Some("api"));
        assert_eq!(api_place.badge_label().as_deref(), Some("gpu-box \u{00B7} api"));
        assert_eq!(api_place.hover_target().as_deref(), Some("gpu-box:/workspace/api"));
        assert_eq!(web_place.remote_folder_basename(), Some("web"));
        assert_eq!(
            WorkspacePlace::machine_with_folder("gpu-box", Some("/")).remote_folder_basename(),
            Some("/")
        );
        assert_eq!(
            api_place.with_remote_folder(None),
            WorkspacePlace::Machine("gpu-box".to_owned())
        );
        assert_eq!(
            WorkspacePlace::machine_with_folder("gpu-box", Some("   ")),
            WorkspacePlace::Machine("gpu-box".to_owned())
        );
        assert_eq!(api_place.placed_on("gpu-box"), api_place);
        assert_eq!(
            api_place.placed_on("GPU-BOX"),
            WorkspacePlace::machine_with_folder("GPU-BOX", Some("/workspace/api"))
        );
        assert_eq!(
            api_place.placed_on("build-1"),
            WorkspacePlace::Machine("build-1".to_owned())
        );
        assert_eq!(
            WorkspacePlace::Local.placed_on("gpu-box"),
            WorkspacePlace::Machine("gpu-box".to_owned())
        );

        let json = serde_json::to_string(&api_place).expect("encode folder place");
        assert_eq!(json, r#"{"machine":"gpu-box","folder":"/workspace/api"}"#);
        let decoded_json: WorkspacePlace = serde_json::from_str(&json).expect("decode folder place");
        assert_eq!(decoded_json, api_place);

        let empty_folder: WorkspacePlace =
            serde_json::from_str(r#"{"machine":"gpu-box","folder":"  "}"#).expect("empty folder");
        assert_eq!(empty_folder, WorkspacePlace::Machine("gpu-box".to_owned()));
        let missing_folder: WorkspacePlace = serde_json::from_str(r#"{"machine":"gpu-box"}"#).expect("omitted folder");
        assert_eq!(missing_folder, WorkspacePlace::Machine("gpu-box".to_owned()));
        assert!(serde_json::from_str::<WorkspacePlace>(r#"{"machine":"gpu-box","extra":1}"#).is_err());

        let mut board = crate::Board::new();
        let api_ws = board.create_workspace("API");
        let web_ws = board.create_workspace("Web");
        assert!(board.set_workspace_place(api_ws, api_place.clone()));
        assert!(board.set_workspace_place(web_ws, web_place.clone()));
        let state = crate::RuntimeState::from_board(
            &board,
            crate::config::WindowConfig::default(),
            crate::view::CanvasViewState::default(),
        );
        let yaml = serde_yaml::to_string(&state).expect("serialize runtime state");
        assert!(yaml.contains("folder: /workspace/api"), "yaml: {yaml}");
        assert!(yaml.contains("folder: /workspace/web/"), "yaml: {yaml}");
        let restored =
            crate::Board::from_runtime_state(&serde_yaml::from_str(&yaml).expect("parse yaml")).expect("restore board");
        assert_eq!(
            restored.workspaces.iter().find(|ws| ws.name == "API").unwrap().place,
            api_place
        );
        assert_eq!(
            restored.workspaces.iter().find(|ws| ws.name == "Web").unwrap().place,
            web_place
        );
    }

    #[test]
    fn workspace_place_folder_overrides_host_default_folder_in_place_command() {
        let catalog = sample_catalog();
        let api_place = WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/api"));
        let web_place = WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/web/"));

        let mut api_shell = PanelOptions {
            name: Some("Shell".to_owned()),
            kind: PanelKind::Shell,
            ..PanelOptions::default()
        };
        place_command(
            &mut api_shell,
            &api_place,
            &catalog,
            &PlaceWorkspace {
                local_id: "aaaa1111-0000-0000-0000-000000000000",
                sessions: &[],
            },
        )
        .expect("placed api shell");
        assert_eq!(
            api_shell
                .ssh_connection
                .as_ref()
                .and_then(|conn| conn.remote_command.as_deref()),
            Some("tmux -u new-session -A -s hz-aaaa1111-1 -c '/workspace/api' \\; set-option status off")
        );

        let mut web_shell = PanelOptions {
            name: Some("Shell".to_owned()),
            kind: PanelKind::Shell,
            ..PanelOptions::default()
        };
        place_command(
            &mut web_shell,
            &web_place,
            &catalog,
            &PlaceWorkspace {
                local_id: "bbbb2222-0000-0000-0000-000000000000",
                sessions: &[],
            },
        )
        .expect("placed web shell");
        assert_eq!(
            web_shell
                .ssh_connection
                .as_ref()
                .and_then(|conn| conn.remote_command.as_deref()),
            Some("tmux -u new-session -A -s hz-bbbb2222-1 -c '/workspace/web/' \\; set-option status off")
        );

        let mut override_shell = PanelOptions {
            name: Some("Shell".to_owned()),
            kind: PanelKind::Shell,
            ..PanelOptions::default()
        };
        super::apply_host_tmux_for_place(
            &mut override_shell,
            &catalog.hosts[0],
            "hz-aaaa1111-2",
            &api_place,
            Some("/workspace/sub"),
        )
        .expect("explicit open folder override");
        assert_eq!(
            override_shell
                .ssh_connection
                .as_ref()
                .and_then(|conn| conn.remote_command.as_deref()),
            Some("tmux -u new-session -A -s hz-aaaa1111-2 -c '/workspace/sub' \\; set-option status off")
        );
    }

    #[test]
    fn placed_panel_ssh_args_run_tmux_through_the_terminfo_launcher_and_keep_folder_quoting() {
        let launcher = super::terminfo::launcher();
        let catalog = sample_catalog();
        let place = WorkspacePlace::machine_with_folder("gpu-box", Some("/workspace/my 'dir' x"));

        let mut shell = PanelOptions {
            name: Some("Shell".to_owned()),
            kind: PanelKind::Shell,
            ..PanelOptions::default()
        };
        place_command(
            &mut shell,
            &place,
            &catalog,
            &PlaceWorkspace {
                local_id: "c8dfe3af-1234-5678-9abc-def012345678",
                sessions: &[],
            },
        )
        .expect("placed shell");
        let conn = shell.ssh_connection.as_ref().expect("ssh connection");
        let tmux =
            "tmux -u new-session -A -s hz-c8dfe3af-1 -c '/workspace/my '\\''dir'\\'' x' \\; set-option status off";
        assert_eq!(conn.remote_command.as_deref(), Some(tmux));
        assert_eq!(
            crate::machine_watch::extract_attached_tmux_session(conn.remote_command.as_deref()),
            Some("hz-c8dfe3af-1".to_owned())
        );
        let args = conn.to_command_args();
        assert_eq!(
            args.last().map(String::as_str),
            Some(format!("{launcher} {tmux}").as_str())
        );
        assert_eq!(args.iter().filter(|arg| arg.starts_with("sh -c ")).count(), 1);
        assert!(args.iter().any(|arg| arg == "-t"));

        let mut htop = PanelOptions {
            kind: PanelKind::Command,
            command: Some("htop".to_owned()),
            args: vec!["--tree".to_owned()],
            ..PanelOptions::default()
        };
        place_command(
            &mut htop,
            &place,
            &catalog,
            &PlaceWorkspace {
                local_id: "c8dfe3af-1234-5678-9abc-def012345678",
                sessions: &["hz-c8dfe3af-1"],
            },
        )
        .expect("placed command");
        let htop_conn = htop.ssh_connection.as_ref().expect("ssh connection");
        let htop_tmux = htop_conn.remote_command.as_deref().expect("remote command");
        assert!(htop_tmux.starts_with("tmux -u new-session -A -s hz-c8dfe3af-2 -c "));
        assert_eq!(
            htop_conn.to_command_args().last().map(String::as_str),
            Some(format!("{launcher} {htop_tmux}").as_str())
        );

        let kill = SessionKill::over(conn, "hz-c8dfe3af-1").expect("session kill");
        assert_eq!(
            kill.args.last().map(String::as_str),
            Some("tmux kill-session -t hz-c8dfe3af-1")
        );
    }

    #[test]
    fn tampered_workspace_place_folders_are_refused_in_place_command() {
        let catalog = sample_catalog();
        for bad_yaml in [
            "machine: gpu-box\nfolder: relative/path\n",
            "machine: gpu-box\nfolder: \"/tmp/evil\\nrm -rf /\"\n",
            "machine: gpu-box\nfolder: \"/tmp/trailing\\n\"\n",
            "machine: gpu-box\nfolder: \"\\x00\"\n",
        ] {
            let tampered: WorkspacePlace = serde_yaml::from_str(bad_yaml).expect("parse tampered place");
            let mut opts = PanelOptions::default();
            let err = place_command(
                &mut opts,
                &tampered,
                &catalog,
                &PlaceWorkspace {
                    local_id: "c8dfe3af",
                    sessions: &[],
                },
            )
            .expect_err("tampered folder must fail");
            assert!(
                matches!(err, PlaceError::InvalidTarget { ref machine, .. } if machine == "gpu-box"),
                "unexpected error for {bad_yaml:?}: {err:?}"
            );
        }
    }
}
