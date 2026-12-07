---
applyTo: "crates/horizon-core/src/machines_file.rs,crates/horizon-core/src/machines_file/**,crates/horizon-core/src/place.rs,crates/horizon-core/src/place/**,crates/horizon-core/src/remote_hosts.rs,crates/horizon-core/src/browser/manifest/machine.rs,crates/horizon-core/src/browser/manifest/machine/**,crates/horizon-ui/src/mcp.rs,crates/horizon-ui/src/app/machine_requests.rs,crates/horizon-ui/src/app/reconnect.rs,crates/horizon-ui/src/app/remote_hosts.rs,crates/horizon-ui/src/app/remote_hosts/**,crates/horizon-ui/src/remote_hosts_overlay.rs,crates/horizon-ui/src/remote_hosts_overlay/**,crates/horizon-ui/src/app/sidebar/machines.rs,crates/horizon-ui/src/app/sidebar/menus.rs,crates/horizon-ui/src/app/sidebar/place.rs,crates/horizon-ui/src/app/workspace/toolbar.rs"
---

# Trust boundary of remote machine panels

Horizon lets a person or an agent register remote machines and place a workspace
on a machine. Each placed workspace can also set its own remote folder on that
machine. A person or an agent can open `tmux` panels from the sidebar
**MACHINES** section, the **Remote Hosts** overlay, or the `machine` MCP tool.
New terminal and CLI agent panels in a placed workspace open over `ssh` inside
deterministic `tmux` sessions on that machine. This boundary covers
`<home>/machines.json`, the `machine` MCP queue, host, folder, and session
checks, reconnect timers, sidebar actions, and `tmux` session cleanup.

## What is untrusted

1. The file `<home>/machines.json` (`HorizonHome::machines_path`): its parent
   folder, file type, owner, permissions, byte length, and every JSON field
   (`name`, `host`, `user`, `port`, `identity_file`, `known_hosts_file`,
   `folder`, `provider`, `size`, `place`, `price_per_hour`, `task`,
   `started_at_millis`).
2. Every input to the public `machine` MCP tool (`operation`, `name`, `host`,
   `user`, `port`, `identity_file`, `known_hosts_file`, `folder`, `provider`,
   `size`, `place`, `price_per_hour`, `task`, `started_at_millis`, `session`,
   `preset`, `place_workspace`) and every file under
   `<runtime-root>/runtime/machine-requests/`.
3. Host aliases, usernames, and targets read from `~/.ssh/config`, Tailscale
   status output, the **Remote folder** field in the **Place** menu, and saved
   `WorkspacePlace` (machine and optional folder) or `SshConnection` records in
   a session.
4. Exit codes and disconnect times reported by the local `ssh` child process.

## What the code guarantees

1. **Private regular file check and bounded atomic writes.** On Unix,
   `load_registered_machines`, `save_registered_machines`,
   `upsert_registered_machine`, `upsert_registered_machine_patch`, and
   `remove_registered_machine` refuse symlinked parent folders and open
   `<home>/machines.json` with `O_NOFOLLOW` and `O_NONBLOCK`. They check with
   `fstat` that an existing file is a regular file owned by `geteuid()` with
   `mode & 0o077 == 0`. Reads and writes stop at `MAX_MACHINES_FILE_BYTES`
   (`65_536` bytes), require `#[serde(deny_unknown_fields)]`, and refuse lists
   above `MAX_REGISTERED_MACHINES` (`64`) or case-insensitive duplicate names.
   When `upsert_registered_machine_patch` updates an entry, `None` keeps the
   stored optional field, `""` clears an optional text field to `None`, and
   `encode_registered_machines` checks the merged list. Every write holds the
   private `0600` lock file `.machines.json.lock`, writes a new `0600` temp file
   in the same folder with `create_new`, calls `sync_all`, and replaces
   `machines.json` with `rename`.
2. **Option and command injection refusal.** Every field is checked before it
   reaches `machines.json`, an `ssh` argument list, or a remote `tmux` command:
   - `validate_machine_name` limits `name` to `1..=MAX_MACHINE_NAME_CHARS`
     (`64`) ASCII `[A-Za-z0-9._-]` characters and refuses `-` or `.` at index
     `0`.
   - `validate_ssh_host` (`MAX_HOST_CHARS = 253`) and `validate_ssh_user`
     (`MAX_USER_CHARS = 64`) refuse `-` at index `0`, whitespace, control
     characters, `@`, `%`, and shell metacharacters.
   - `validate_local_ssh_path` (`MAX_PATH_CHARS = 512`) requires `/` or `~/`,
     refuses whitespace, control characters, quotes, `;`, `%`, `=`, and `,`, and
     refuses `..` path segments.
   - `validate_remote_folder` (`MAX_PATH_CHARS = 512`) requires `/` at index
     `0` and refuses control characters. The **Place** menu runs
     `validate_remote_folder` before a remote folder enters the board, and
     `MachineOperation::Open` checks an optional `folder` value without a write
     to `<home>/machines.json`. When a panel opens, Horizon checks `folder`,
     then `place.remote_folder()`, then `host.default_folder` with
     `validate_remote_folder` and quotes it with `posix_quote`. `posix_quote`
     wraps remote folders and command words in single quotes after NUL refusal.
   - `validate_session_name` (`MAX_MACHINE_NAME_CHARS = 64`) restricts `tmux`
     session names to `[a-z0-9_-]+` and refuses `-` at index `0`.
     `extract_managed_tmux_session` accepts only `hz-` session names for
     cleanup.
   - `with_remote_terminfo` puts a constant `sh -c` launcher before a remote
     command that attaches a `tmux` session, when `SshConnection::to_command_args`
     builds the `ssh` arguments. The launcher holds no input text: only fixed
     shell text and the base64 form of the bundled `alacritty` terminfo source.
     The checked `tmux` words follow it unchanged and reach `tmux` through
     `exec "$@"`. The saved `remote_command` keeps the plain `tmux` form.
   - The launcher writes only to `$HOME/.terminfo` of the remote account
     (`mkdir -p` and `tic -x -o`), only when `TERM` is `alacritty`,
     `infocmp alacritty` fails and `tic` is on the remote `PATH`. It never calls `sudo`. When `infocmp "$TERM"`
     still fails, it sets `TERM=xterm-256color`.
   - `remote_program_command` gets the arguments of an agent launch from
     `AutoModeStart::of`. For Codex and Grok, `CheckedModeArgs::remote_command`
     puts a constant `sh -c` script before the arguments. The script holds only
     fixed shell text, the default program name of the agent kind, and the fixed
     arguments of its automatic mode. It holds no input text, no single quote,
     no backslash and no `!`. The arguments of the launch follow it as words
     that `posix_quote` wrapped, and they reach the program through `exec` and
     `"$@"`. The script runs only `<program> --help`, `grep` and the program.
     For Codex, `grep` also reads `config.toml` in `CODEX_HOME` (or `~/.codex`)
     and `.codex/config.toml` of the remote folder, only to find a line that
     sets `approvals_reviewer`; the script prints nothing from these files.
     An agent panel on a machine thus starts in the automatic approval mode
     of its program, with the reviewer and the sandbox of the program on.
     Horizon never adds a bypass, `yolo`, skip-permissions or always-approve
     option, and a Codex launch that resumes a conversation gets no mode.
   - `validate_fact` limits `provider`, `size`, `place`, `price_per_hour`, and
     `task` to `1..=MAX_FACT_CHARS` (`64`) printable characters with no control
     characters. Port `0` is refused. `validate_started_at_millis` refuses
     non-positive timestamps in `machines.json`, while `RegisteredMachinePatch`
     accepts `0` to clear `started_at_millis` and refuses negative values.
     `parse_hourly_rate` accepts only finite non-negative numbers up to
     `1_000_000.0` before computing accrued cost, and `format_uptime_millis`
     clamps negative clock skew to `<1m`.
3. **Private host-bound `machine` IPC and live-host routing.** Requests under
   `<runtime-root>/runtime/machine-requests/` require a `0700` owner-only folder
   on Unix, `0600` atomic temp-file writes, `O_NOFOLLOW | O_NONBLOCK` reads
   capped at `MAX_MACHINE_IPC_BYTES` (`131_072` bytes), `MAX_PENDING_REQUESTS`
   (`32`), `5`-minute stale cleanup, and host-instance plus actor checks on
   claim, cancel, and result read. Callers inside a Horizon panel use their
   injected host identity; external MCP sessions resolve a single live Horizon
   host through `live_host`. When zero or multiple Horizon windows run, `open`
   refuses with `host_unavailable` or `ambiguous_host`, while `set`, `remove`,
   and `list` run atomically against `HorizonHome::machines_path()` with
   `live_host_notified: false`. When the startup session chooser is open, `open`
   refuses with `session_not_open`.
4. **Pinned key isolation and `~/.ssh/config` alias preservation.** When an
   entry sets `identity_file`, `RegisteredMachine::to_ssh_connection` adds
   `-i <path>`, `-o IdentitiesOnly=yes`, and `-o IdentityAgent=none` so `ssh`
   does not offer other local agent keys. When `known_hosts_file` is set, it
   adds `-o UserKnownHostsFile=<path>`. When **Pin to Machines** pins an
   `~/.ssh/config` host, `remote_host_to_machine_patch` stores the validated
   `~/.ssh/config` alias as `host`, omits non-overridden `~/.ssh/config` fields
   so OpenSSH keeps `HostName`, `ProxyJump`, and agent options from that `Host`
   block, and refuses non-alias `ProxyJump` or `RemoteCommand` entries instead
   of dropping them.
5. **Bounded reconnects and off-UI-thread I/O.** Catalog reads and queue claims
   and answers run on worker threads (`HostIo` and
   `spawn_remote_host_catalog_refresh`), never on the UI thread. `HostIo` also
   runs `<home>/machines.json` writes from MCP (`dispatch_machine_file_request`),
   the sidebar (`remove_registered_machine_async`), and **Pin to Machines** or
   **Remove from Machines** (`pin_registered_machine_async`). Reconnect backoff
   runs only for `tmux` SSH panels that exit with `SSH_CONNECTION_FAILURE`
   (`255`), uses the delays `3 s, 6 s, 12 s, 24 s, 30 s`, and resets after
   `RECONNECT_RESET_AFTER` (`10` seconds) of connected uptime. When a person
   closes a placed panel, the UI thread queues `SessionKill` (`BatchMode=yes`,
   `ConnectTimeout=10`, no `-t`, `Stdio::null()`) for a worker thread bounded by
   `SESSION_KILL_TIMEOUT` (`10` seconds) and `MAX_INFLIGHT_SESSION_KILLS` (`8`).

## What the code does not guarantee

- **It does not isolate processes of the same local user.** Another local
  process of the same user can edit `<home>/machines.json`, write to
  `runtime/machine-requests/`, or read the per-machine SSH key file.
- **It does not examine the remote `tmux` binary or shell startup files.** Once
  `ssh` authenticates to the chosen host, the remote account controls what `tmux`,
  `infocmp`, `tic` and the remote shell run, and what `$HOME/.terminfo` holds.
- **It does not guarantee remote session removal when offline.** `SessionKill`
  is best-effort and stops after `SESSION_KILL_TIMEOUT` if the host does not
  answer.

## Review notes

- Keep `O_NOFOLLOW`, `O_NONBLOCK`, `fstat` ownership and `0o077` mode checks,
  `MAX_MACHINES_FILE_BYTES`, `MAX_MACHINE_IPC_BYTES`, and `deny_unknown_fields`
  on `machines.json` and `machine-requests/`.
- Keep all host, user, path, folder, fact, port, and session checks in place on
  `machines.json` writes, `machine` MCP dispatch, the **Place** menu, panel
  creation (`place_command`, `apply_host_tmux_to_options`), and session cleanup
  (`SessionKill::over`).
- Never call `discover_remote_hosts_for_home`, `machines_file` I/O, queue
  claims/answers, or `SessionKill::run` on the UI thread.
