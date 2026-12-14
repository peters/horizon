---
applyTo: "crates/horizon-core/src/named_secrets/**,crates/horizon-core/src/config.rs,crates/horizon-core/src/config_store/sections.rs,crates/horizon-core/src/panel/lifecycle.rs,crates/horizon-core/src/panel/spawn.rs,crates/horizon-core/src/panel/spawn/terminal.rs,crates/horizon-ui/src/app/bootstrap.rs,crates/horizon-ui/src/app/lifecycle/shutdown.rs,crates/horizon-ui/src/app/mod.rs,crates/horizon-ui/src/app/session.rs,crates/horizon-ui/src/app/settings/secrets.rs,crates/horizon-ui/src/app/settings/home.rs,crates/horizon-ui/src/app/settings/home/**,crates/horizon-ui/src/app/settings_io.rs,crates/horizon-core/src/sync/home_settings.rs,crates/horizon-core/src/sync/home_settings/**,crates/horizon-core/src/config_store/mod.rs,crates/horizon-ui/src/app/settings/mod.rs"
---

# Trust boundary of the named secrets

A named secret is one value that a person stores on this computer under an
environment variable name. Horizon gives that variable only to local agent
panels on this computer. See the module comment in
`crates/horizon-core/src/named_secrets/mod.rs`.

The `secrets` section of the settings holds only the secret names. The secret
values stay in `<horizon_home>/secrets/secrets.sqlite` under the row ID
`named/<NAME>`. This page states what is untrusted, what the code guarantees,
and what the code does not guarantee.

## Untrusted inputs

- Secret names and values that a person types in the **Secrets** tab of
  **Settings** or writes in the `YAML` tab.
- The `secrets` section in `settings.sqlite` or in an imported `config.yaml`
  file.
- The `<horizon_home>/secrets` folder, `<horizon_home>/secrets/secrets.sqlite`,
  and any SQLite sidecar path next to that file.

## Guarantees

- **Name rules.** `SecretName::parse` accepts only 1 to `MAX_NAME_CHARS` (`64`)
  ASCII characters of `A-Z`, `0-9`, and `_` that start with `A-Z`. Any other
  text returns `NamedSecretError::InvalidName` without echoing the rejected
  input.
- **Reserved variable denylist.** `is_reserved` refuses `RESERVED_NAMES`
  (`PATH`, `HOME`, `USER`, `LOGNAME`, `SHELL`, `TERM`, `LANG`, `IFS`, `ENV`,
  `BASH_ENV`, `ZDOTDIR`, `CDPATH`, `PROMPT_COMMAND`, `DISPLAY`,
  `WAYLAND_DISPLAY`, `TMPDIR`, `RUSTC_WRAPPER`, `RUSTC_WORKSPACE_WRAPPER`,
  `RUSTFLAGS`, `NODE_OPTIONS`, `PYTHONSTARTUP`, `PYTHONPATH`, `PERL5OPT`,
  `RUBYOPT`, `GIT_SSH_COMMAND`, `GIT_ASKPASS`, `SUDO_ASKPASS`) and
  `RESERVED_PREFIXES` (`LD_`, `DYLD_`, `SSH_`, `HORIZON`, `CLAUDE`, `CODEX`,
  `ANTHROPIC`, `OPENAI`, `XDG_`, `DBUS_`, `CARGO_BUILD_RUSTC`, `BASH_FUNC_`).
- **Count and value bounds.** `SecretsConfig` keeps at most `MAX_NAMED_SECRETS`
  (`64`) unique names and uses `#[serde(deny_unknown_fields)]` so unknown keys
  under `secrets` fail validation. `check_value` accepts only 1 to
  `MAX_VALUE_BYTES` (`16_384`) UTF-8 bytes without NUL, `\r`, or `\n` bytes.
- **No value in settings, exports, sessions, or logs.** `Config::save`,
  `Config::export`, and `RuntimeState` write only names or panel metadata, never
  secret values. `NamedSecretError`, `Debug` implementations, and `tracing`
  events never include secret bytes.
- **Private local store on Unix.** `SecretStore` creates
  `<horizon_home>/secrets` at mode `0700` and `secrets.sqlite` at mode `0600`
  with `O_NOFOLLOW`. It checks `fstat` and `symlink_metadata` so symbolic links,
  non-regular files, foreign owners, and group or other permission bits
  (`mode & 0o077 != 0`) return `NamedSecretError::Unavailable` and clear
  published values. One process keeps one connection per canonical path with
  `PRAGMA journal_mode = DELETE` and `PRAGMA synchronous = FULL`.
- **Local agent panel isolation.** `receives_named_secrets` injects published
  values on initial launch and on `Panel::restart_inner` only when
  `kind.is_agent() && ssh_connection.is_none() && machine.is_none()`. Plain
  `Shell`, `Command`, `Ssh`, `Browser`, and `Device` panels, SSH-backed agent
  panels, and remote machine panels from `place_command`, get no named secrets.
  Horizon sets its own `HORIZON*` and work-ledger variables after
  `named_secrets::apply`.
- **UI thread and memory hygiene.** `NamedSecretWorkbench` runs local editor SQLite work
  on its `"horizon-named-secrets"` worker thread and wakes the window after each
  event. Startup session restore waits up to `PUBLISH_BOUND` (`2` s) on the
  startup worker thread, never on the UI thread, and replays
  `NAMED_SECRETS_LATE_LINE` if that wait times out. `SecretInputs` masks typed
  values, clears undo state, and zeroizes buffers on submit, cancel, save,
  revert, close, and drop.

## Edits from an away device

The [settings ADR](../../architecture/home-settings.md) specifies tests of
both directions. The away subscriber closes the connection if a hub asks
it to inspect or remove a local secret. A full subscriber can inspect home
metadata. A limited subscriber cannot get that list even if it sends a
well-formed request without the window.

The **Home** page sends only explicit writes. An away device can list names
and presence. A value from the away device stays in memory until the subscriber
seals it to the public key of the current home process. The home settings
worker opens the box. It checks the name, add or replace intent, revision and
value before a write. It uses the same home vault and publication rules as
the local editor. A stale operation cannot replace a newer row version.

The connection form binds the product choices and source to the selected
home page. Only a separate confirmation starts a keyring or local vault
read. A changed local source invalidates the form. A changed destination
or connection discards it. Local named reads require a configured test
pair and check both row versions before and after the read. A keyring
source needs both OS bindings on a supported profile at the fixed endpoint.
No field is prefilled with a stored value. A local draft never crosses on
pairing, inspection or cancellation.

Home test grants never change the original secret rows. On the home, only
configured matching names ending in `BROWSERSTACK_USERNAME` and
`BROWSERSTACK_ACCESS_KEY`, with the same optional prefix and underscore,
can supply the pair. The owner can instead send a pair sealed to this
process. No keyring is copied. The subscriber does not receive a value.
The workbench checks its generation and the live call before adoption.
Temporary grants end on withdrawal or process exit. This does not withdraw
an existing environment binding or a value from a child process.

Persistent access is opt-in. The vault holds one private row per node
outside the named namespace. The row contains only two name and version
references per approved product. Never publish this row, export it as a
setting, or turn a supplied pair into a saved credential. Check the
configured names, recorded revisions and dedicated pair rule at startup.
An unavailable vault or changed pair must not restore a grant. A local
writer with the same OS identity controls this vault and is trusted.

An app test decision on this channel can consume a grant. It cannot
read an account, select an account or update the vault. Only a Full
subscriber on the direct connection can answer the current review.
The host checks its settings revision and the single-use ticket against
the current workspace and account before an upload or paid session.
A lost reply can leave the outcome unknown. Inspect the same host again.

The workspace sidebar displays the selected host's typed app test review
to the owner. A stale snapshot can be visible until refresh. The home
checks the current ticket, session, phase and revision before accepting
a decision. Switching hosts discards the old view. The warning for an
unknown release never implies that capacity is free.

There is no automatic copy between devices. The user must trust the home, the
connection, and every device with **Full access**. Such a device can also
operate a terminal or an agent on the home. The settings interface does not
prevent a process from disclosing its environment. A backup of the home
still contains clear text. A crash can interrupt the separate name and value
writes. Inspect the home after a failure.

## What this boundary does not guarantee

- **Local agent processes read the values.** An agent panel and every child
  process that it starts can read, print, or send its environment variables.
  Give agents keys with the smallest scope.
- **Same-user OS processes share user access.** Another local process of the
  same OS user can read `<horizon_home>/secrets/secrets.sqlite` or the
  environment of a panel process.
- **Open panels keep their start environment.** A change in **Settings** applies
  only to local agent panels that start after that change.
- **Backups hold clear text.** A copy of `<horizon_home>` holds
  `secrets/secrets.sqlite` in clear text.
- **Active input lives in process memory.** While a person types a value before
  they submit or close **Settings**, those characters exist in the memory of the
  Horizon process.
