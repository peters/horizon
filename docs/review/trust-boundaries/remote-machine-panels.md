---
applyTo: "crates/horizon-core/src/machines_file.rs,crates/horizon-core/src/place.rs,crates/horizon-core/src/place/**,crates/horizon-core/src/remote_hosts.rs,crates/horizon-ui/src/app/reconnect.rs,crates/horizon-ui/src/app/sidebar/place.rs"
---

# Trust boundary of remote machine panels

Horizon lets a person place a workspace on a remote machine or open a one-click
`tmux` panel on a host from the **Remote Hosts** overlay. New terminal and CLI
agent panels in a placed workspace open over `ssh` inside deterministic `tmux`
sessions on that machine. This boundary covers `<home>/machines.json`, host and
session checks, reconnect timers, and `tmux` session cleanup.

## What is untrusted

1. The file `<home>/machines.json` (`HorizonHome::machines_path`): its file
   type, owner, permissions, byte length, and every JSON field (`name`, `host`,
   `user`, `port`, `identity_file`, `known_hosts_file`, `folder`, `provider`,
   `size`, `place`, `price_per_hour`).
2. Host aliases, usernames, and targets read from `~/.ssh/config`, Tailscale
   status output, and saved `WorkspacePlace` or `SshConnection` records in a
   session board.
3. Exit codes and disconnect times reported by the local `ssh` child process.

## What the code guarantees

1. **Private regular file check and bounded read.** On Unix,
   `load_registered_machines` opens `<home>/machines.json` with `O_NOFOLLOW`. It
   checks with `fstat` that the file is a regular file owned by `geteuid()` with
   no group or world permission bits (`mode & 0o077 == 0`). Reads stop at
   `MAX_MACHINES_FILE_BYTES` (`65_536` bytes), require
   `#[serde(deny_unknown_fields)]`, and refuse lists above
   `MAX_REGISTERED_MACHINES` (`64`) or duplicate names.
2. **Option and command injection refusal.** Every field is checked before an
   `ssh` or `tmux` command is built:
   - `validate_machine_name` limits `name` to `1..=MAX_MACHINE_NAME_CHARS`
     (`64`) ASCII `[A-Za-z0-9._-]` characters and refuses `-` or `.` at index
     `0`.
   - `validate_ssh_host` (`MAX_HOST_CHARS = 253`) and `validate_ssh_user`
     (`MAX_USER_CHARS = 64`) refuse `-` at index `0`, whitespace, control
     characters, `@`, `%`, and shell metacharacters.
   - `validate_local_ssh_path` (`MAX_PATH_CHARS = 512`) requires an absolute
     path (or `~/` prefix), refuses control characters, `=`, and `,` (so
     `-o UserKnownHostsFile=<path>` cannot add extra `-o` directives), and
     refuses `..` path segments.
   - `validate_remote_folder` (`MAX_PATH_CHARS = 512`) refuses `-` at index `0`
     and control characters. `posix_quote` wraps remote folders and command
     words in single quotes after NUL refusal.
   - `validate_session_name` (`MAX_MACHINE_NAME_CHARS = 64`) restricts `tmux`
     session names to `[A-Za-z0-9_-]+` and refuses `-` at index `0`.
     `extract_managed_tmux_session` accepts only `hz-` session names for
     cleanup.
3. **Pinned key isolation for `machines.json` entries.** When an entry sets
   `identity_file`, `RegisteredMachine::to_ssh_connection` adds `-i <path>`,
   `-o IdentitiesOnly=yes`, and `-o IdentityAgent=none` so `ssh` does not offer
   other local agent keys. When `known_hosts_file` is set, it adds
   `-o UserKnownHostsFile=<path>`.
4. **Bounded reconnects and worker-thread I/O.** Catalog reads run on a worker
   thread (`spawn_remote_host_catalog_refresh`). Reconnect backoff runs only for
   `tmux` SSH panels that exit with `SSH_CONNECTION_FAILURE` (`255`), uses the
   delays `3 s, 6 s, 12 s, 24 s, 30 s`, and resets after `RECONNECT_RESET_AFTER`
   (`10` seconds) of connected uptime. When a person closes a placed panel, the
   UI thread queues `SessionKill` (`BatchMode=yes`, `ConnectTimeout=10`, no
   `-t`, `Stdio::null()`) for a worker thread bounded by `SESSION_KILL_TIMEOUT`
   (`10` seconds) and `MAX_INFLIGHT_SESSION_KILLS` (`8`).

## What the code does not guarantee

- **It does not isolate processes of the same local user.** Another local
  process of the same user can edit `<home>/machines.json` or read the
  per-machine SSH key file.
- **It does not examine the remote `tmux` binary or shell startup files.** Once
  `ssh` authenticates to the chosen host, the remote account controls what `tmux`
  and the remote shell run.
- **It does not guarantee remote session removal when offline.** `SessionKill`
  is best-effort and stops after `SESSION_KILL_TIMEOUT` if the host does not
  answer.

## Review notes

- Keep `O_NOFOLLOW`, `fstat` ownership and `0o077` mode checks,
  `MAX_MACHINES_FILE_BYTES`, and `deny_unknown_fields` on `machines.json`.
- Keep all host, user, path, folder, and session checks in place on both panel
  creation (`place_command`, `apply_host_tmux_to_options`) and session cleanup
  (`SessionKill::over`).
- Never call `discover_remote_hosts_for_home` or `SessionKill::run` on the UI
  thread.
