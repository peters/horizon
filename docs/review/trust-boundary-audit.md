# Trust boundary audit

This page records the audit of issue #1787. The audit read each trust boundary
against the code at its `applyTo` paths on 2026-10-24. It gives the result and
the untrusted input, the guarantee and the limit of each boundary.

The boundaries moved from `.github/instructions/` to
[`trust-boundaries/`](trust-boundaries/) in the same change. The review workflow
reads them at the new path.

## Method

1. Resolve each entry of the `applyTo` front matter. Each entry must match at
   least one file, and no entry may use a brace list.
2. Read each boundary page against the code at its matched paths.
3. Examine each path that the text names in backticks: each one must exist.
4. Examine each section that the text names in a design page: each one must
   exist.
5. Examine each symbol, flag, limit, format version and contract marker that the
   text names: each one must exist in the code.
6. Compare the claims of the boundary with the code. Correct or remove a claim
   that the code contradicts.

The checks in [`README.md`](README.md) repeat steps 1 and 3 for every boundary.

## Result

- 35 boundary pages, 1,688 lines. The issue counts 34. The tree held 35 files
  on 2026-10-24 09:57, when the issue opened, so the audit covers all 35.
- Each `applyTo` entry matches at least one file.
- No claim contradicts the code at its matched paths.
- One routing defect was found and is corrected: `tailnet-node-cleanup` had the
  brace list `production/{cards*,close*,lifecycle.rs}`. A plain glob reader does
  not match a brace list, so the boundary did not route to those UI files. The
  six plain globs `cards.rs`, `cards/**`, `close.rs`, `close/**`,
  `lifecycle.rs` and `lifecycle/**` replace it.
- No page uses a design page or a section that is absent.
- No page names a limit, a format version or a contract marker that differs from
  the code. Examples: the marker `horizon-tailnet-contract=4` in
  `worker_contract.rs`, deployment format 7 with paired allocation format 5 in
  `state/exposure/mod.rs`, deployment format 5 with paired allocation format 3
  for a publication record, exposure ports 600–663 in `exposure/ingress.rs`, and
  the limits 20 KiB and 144 KiB of a control frame.
- Three names in the text are defined just outside the `applyTo` paths of their
  boundary. No claim changes, and each caller is inside the paths:
  - `set_files`, an attachment action in
    `crates/horizon-browser-protocol/src/control.rs`.
  - `app_tunnel_unconfigured`, the message of `Error::TunnelUnconfigured` in
    `crates/horizon-app-host/src/lib.rs`, which `bootstrap.rs` raises.
  - `HostIo`, in `crates/horizon-ui/src/app/browser_host_io.rs`.
- No boundary is left without a group.

## What the audit does not show

- It examines the named mechanisms, paths, symbols, limits and versions. It
  does not derive each guarantee from each line of the code again.
- It cannot show that one review succeeds with the new paths. Only a pull
  request after this change can show that.
- It does not examine the design pages in `docs/architecture/`. A boundary cites
  the design page, and the design page keeps its own text.

## The boundaries

Each entry gives the boundary page, the input that it must not trust, the
guarantee that the code gives, and what the code does not guarantee.

### Local host and private files

- [`agent-session-pickup`](trust-boundaries/agent-session-pickup.md) (added
  after this audit)
  - Untrusted: local Claude Code, Codex and Pi session store files, folder
    paths, titles, timestamps and `<home>/.claude/sessions/` live-registry
    entries.
  - Guarantees: only canonical 36-character UUID session IDs for
    `READ_PROGRAMS` (`Claude`, `Codex`, `Pi`) reach panel resume arguments,
    with `cwd` passed only as the child working directory and existing-directory
    checks (`FolderGone`); titles and folder labels pass through `one_line` and
    character caps (`MAX_TITLE_CHARS = 160`, `MAX_FOLDER_CHARS = 48`); store and
    live-registry reads enforce file, line, row and byte bounds (`MAX_SESSION_ROWS = 24`,
    `MAX_SESSION_AGE_DAYS = 14`, `MAX_CLAUDE_SESSION_FILES = 64`,
    `MAX_CODEX_SESSION_ROWS = 200`, `MAX_PI_SESSION_FILES = 128`,
    `MAX_REGISTRY_ENTRIES = 4096`, `MAX_REGISTRY_ENTRY_BYTES = 65_536` with
    `O_NONBLOCK` and `O_NOFOLLOW`), omits non-interactive sessions, pending
    deletions and sessions already open in a panel, runs all store and path I/O
    read-only on the `agent-session-pickup` worker thread, and requires a second
    **Open anyway** press for live Claude sessions.
  - Does not guarantee: CLI resume success if a store file changed after scan,
    unchanged repository contents in `cwd`, truthfulness of agent-written
    titles, or an exclusive lock on an external CLI between scan and open.
- [`agent-work-ledger`](trust-boundaries/agent-work-ledger.md)
  - Untrusted: agent lifecycle hook JSON inputs on `<candidate> --agent-work-hook`,
    work records under `<home>/agent-work`, `<home>/.claude/sessions/<pid>.json`
    live-registry entries, and `Codex` terminal title strings.
  - Guarantees: launch tokens and `1..=128` ASCII IDs gate per-panel records
    capped at `262_144` bytes (`0700` dirs, `0600` atomic files) with metadata
    only; `TurnLedger` enforces session, in-launch session rollover (`clear`,
    `compact`, `resume`, `SessionEnd`, `deliberate_exit`, and idle interactive
    `SessionStart`/`UserPromptSubmit` gated by `from_interactive_session` and
    bounded `1` MiB `codex_session_is_interactive` checks), prompt (including
    same-session queued-prompt adoption gated by an open turn, `queued_prompt`,
    a fresh non-empty `prompt_id` different from `previous_prompt_id`, and
    `!from_subagent`), generation, and monotonic-time checks, and drops stale
    `handoff` records;
    `HookContext::record` invalidates launch health before it removes
    `.pending.` markers on error, and `WorkStore::reconcile_live_session` keeps
    invalidated health markers vetoed; `snapshot_live_claude_sessions_in`
    (`O_NONBLOCK` + `O_NOFOLLOW`, `MAX_REGISTRY_ENTRIES = 4096`,
    `MAX_REGISTRY_ENTRY_BYTES = 65_536`, `MAX_PROCESS_TREE_DEPTH = 16`, canonical
    UUID, matching `<pid>.json` stem, Linux `/proc/<pid>/stat` start time, and
    `folder_identity` `cwd`), `poll_watched_agent_panels`,
    `Board::apply_polled_agent_sessions`, `AttentionJob::PrepareRestart` +
    `Board::restart_panel_presynced`, `Board::begin_async_shutdown_with_homes`,
    and `RuntimeState::repair_drifted_bindings_from_work_store` +
    `RuntimeState::finish_agent_binding_bootstrap` keep `session_binding` and
    `PanelResume::Session` aligned across live operation, panel restart, fast
    shutdown, and validated startup recovery without duplicating
    `AgentSessionKey` or claiming `foreign_claude_sessions` / `busy_session_ids`;
    `WorkLaunch::continues_work` stays separate from `is_observed` and
    `WorkStore::read_report`; `Codex` title claims cap at `512` bytes with a
    `400` ms plain-title settle window; `AttentionWorker` keeps all `WorkStore`
    and live-registry reads and closed-panel deletes off the UI thread.
  - Does not guarantee: protection against another process of the same OS user,
    protection against a nested interactive Codex session or a nested
    `resume`/`clear`/`compact` start moving the ledger, binding, and restart
    session (or health-marker truncation on refused nested events), hook or
    registry read latency below 500 ms during steady operation, separate sidebar
    words for blocked and failed turns, or hook or title state inside plain
    `Shell` panels.
- [`browser-display`](trust-boundaries/browser-display.md) (added after this audit)
  - The host controls an explicit display, GPU devices, and Vulkan drivers. Pages and tool callers cannot select them.
  - `x11_display::launch_config` checks the local X11 display number,
    the authority path and conflicting options for local Firefox and
    local Chromium independently. Without an explicit Firefox setting, it
    requests a private display from `browserctl-core`, which uses a private
    authority file and never changes the host environment. For headless Linux
    Chromium, `browserctl-core` checks for a non-virtual GPU device,
    `libvulkan.so.1`, and a bounded (`<= 64 KiB`) hardware Vulkan ICD on the
    driver worker thread, falls back to SwiftShader if WebGL is unavailable,
    and caps `graphics_renderer` strings at 256 characters.
  - The operator controls access to an explicit X server and host GPU drivers.
    Horizon cannot establish display isolation or driver safety from a display
    number or device node. The default Firefox system access setting grants
    Firefox UI privileges to local clients that reach the driver port.
- [`browser-network-route`](trust-boundaries/browser-network-route.md) (added
  after this audit)
  - Untrusted: `browser_route` inputs, the `route` of a `browser_create`
    request, files under `<runtime-root>/runtime/browser-route-requests/` and
    `<runtime-root>/routed-sessions/`, and the pages of a routed panel.
  - Guarantees: agents name routes only (no proxy address in a request, an
    answer or a manifest); `BrowserRoutes::validate` refuses credentials,
    `socks5h` and duplicate names; unknown names, Safari, remote targets,
    browser-host pages and Firefox `https://` proxies are refused, never sent
    direct; routed creates use their own queue; one route for each profile
    browser (`shared_profile`); the old browser stops before the replacement;
    SOCKS5 names resolve at the proxy and WebRTC stays behind it.
  - Does not guarantee: where the proxy sends traffic, no local lookup for an
    HTTP proxy, traffic outside the panel's browser, or a live panel that
    follows a changed route address.
- [`browser-remote-bridge`](trust-boundaries/browser-remote-bridge.md) (added
  after this audit, with #1780)
  - Untrusted: the remote host and its record, the results of that host, and the
    files of this computer that an attachment call names.
  - Guarantees: the settings entry refuses a target that `ssh` reads as an
    option, a space and a control character, and a profile off the host-file
    rule; only an authorized path is staged, with a 512 MiB limit for one file
    and for one call; the bridge removes the staging folder of a call after its
    answer and after a failure; the host instance always comes from the record
    of the remote machine; a `browser_create` that names no target gets the
    profile of the entry, and a create that names one keeps it; a capture
    crosses inline only up to 8 MiB; the bridge starts no listener and holds no
    credential.
  - Does not guarantee: a staged file is readable on the remote machine for the
    duration of the call; a process of the operating-system user on that machine
    can read the staged copies and the runtime root; the bridge does not check
    the profile of its entry against the host file, so an unknown profile is
    reported by the host as `target_unknown`.
- [`browser-remote-panel`](trust-boundaries/browser-remote-panel.md)
  - Untrusted: the record and the results of the remote browser host, and the
    input of the person that a panel sends there.
  - Guarantees: the actor of every page of a panel is the constant
    `horizon:person:browser-panel`; the host instance always comes from the
    record of the remote machine; a frame is a bounded inline PNG and the panel
    reads no remote path; a left click crosses as one click at its point and a
    drag does not; another mouse button, a local dropped file, a video capture
    and a handoff are refused with a typed reason and never sent as page script;
    one line of the channel is bounded to 24 MiB.
  - Does not guarantee: the host decides which profile and which page an actor
    sees; one profile of the host shares its cookies with every page of that
    profile; a compromised remote machine can send any PNG as a frame; a process
    of the same operating-system user on the remote machine can write a request
    as any actor.
- [`casting`](trust-boundaries/casting.md) (restored with `castctl-airplay`)
  - Untrusted: the `cast` MCP requests of a caller (`operation`, `receiver_id`,
    `source`, `orientation`, `resolution`, `pin`), `<horizon-home>/runtime/live-hosts/`
    lease files, and local-network receiver announcements/replies handled by
    `castctl-airplay`.
  - Guarantees: Linux-only execution with non-Linux refusal before queueing;
    workspace-scoped actor and host-instance queue isolation with
    `MAX_PENDING_REQUESTS`, plus private `0700`/`0600` `O_NOFOLLOW` single-live-host
    lease verification for external MCP sessions (refused when zero or multiple
    windows run); PIN zeroization on `Drop` and unclaimed request cancellation on
    timeout or drop; typed `panel`, `workspace` and `application` sources with
    volatile, user-only UI approval for agent application capture; capture
    restricted to visible, unobscured regions of the main Horizon window; private
    per-device pairing files without exposing keys through `paired` and refusing
    `forget` while busy.
  - Does not guarantee: frame counters prove transmission from Horizon rather
    than physical TV display; another process of the same OS user can read
    private queue/pairing files or write requests; receiver names are
    network-supplied mDNS labels.
- [`checkout-search`](trust-boundaries/checkout-search.md)
  - Untrusted: each home-folder entry and each Git metadata file, which can be a
    link, a loop, a pipe, a device, huge, or change while it is read.
  - Guarantees: the search starts no process, stays on its background thread,
    and applies its visit, depth, checkout and file-size bounds to the bytes
    that it reads; on macOS it opens nothing inside a guarded home folder.
  - Does not guarantee: one `read_dir`, `metadata` or open on a mount that hangs
    can block that background thread; a file swapped for a pipe between its
    check and its open can still be opened; a checkout can claim any origin.
- [`claude-live-sessions`](trust-boundaries/claude-live-sessions.md) (added
  after this audit, with #2125)
  - Untrusted: `<home>/.claude/sessions/<pid>.json` directory entries and JSON
    fields (`pid`, `sessionId`, `cwd`, `kind`, `name`, `status`, `startedAt`,
    `updatedAt`, `statusUpdatedAt`), links, pipes, oversized files, and stale
    records from crashed processes.
  - Guarantees: selects `<home>/.claude/sessions/<pid>.json` as the single
    off-UI-thread source gated by `watch_external || !claude_probes.is_empty()`
    with zero per-poll child processes on Linux (and `ps` skipped when
    `!watch_external && claude_probes.is_empty()` or no `.json` entry exists on
    other Unix systems), enforcing regular-file checks, `O_NONBLOCK` + `O_NOFOLLOW`,
    `MAX_REGISTRY_ENTRIES = 4096`, `MAX_REGISTRY_ENTRY_BYTES = 65_536`,
    `MAX_EXTERNAL_CLAUDE_SESSIONS = 64`, `FOLDER_BRANCH_CACHE_TTL` (`2` s) per-`cwd`
    branch caching, canonical 36-character UUIDs, live non-zombie `<pid>.json`
    stem and `startedAt` vs OS process start-time verification
    (`START_EARLY_TOLERANCE_MILLIS = 5_000`, `START_LATE_TOLERANCE_MILLIS = 120_000`),
    `MAX_PROCESS_TREE_DEPTH = 16` exclusion of Horizon Claude panel subtrees,
    `one_line` / control-character sanitization (`MAX_TITLE_CHARS = 160`,
    `MAX_EXTERNAL_STATUS_CHARS = 64`, absolute `cwd` `<= MAX_EXTERNAL_CWD_BYTES = 4096`),
    deduplication against open panels and `NotOpen`, and no duplicate `--resume`
    or PTY attach when clicking an external row.
  - Does not guarantee: visibility of Claude processes outside
    `<home>/.claude/sessions/` or on remote hosts, truthfulness of same-UID
    registry `name`/`status` values within length bounds, or non-Linux dead-PID
    filtering inside `live_claude_session_ids`.
- [`desktop-capture`](trust-boundaries/desktop-capture.md) (added after this audit)
  - Check the output name and the frame layout from the compositor.
    `WaylandCapture` requires one match. `Layout` bounds the shared buffer.
    `CaptureLease` identifies frames that a pause invalidated.
  - The caller controls the display and permission to share it.
    The caller must discard private frames after a pause.
- [`desktop-notifications`](trust-boundaries/desktop-notifications.md)
  - Untrusted: agent-controlled terminal titles and user-supplied panel or
    workspace names passed into desktop notifications.
  - Guarantees: direct `Command::new` execution of `notify-send` or `osascript`
    with no shell, `--` option termination (and `argv` parameter passing in
    AppleScript), control-character removal and `MAX_NAME_CHARS` (`60`) length
    cap, `&`/`<`/`>` markup escaping on Linux, no prompt/tool/transcript text,
    focus suppression plus `GROUP` (`2` s), `SPACING` (`2` s) and `CAPACITY`
    (`20` per `600` s) rate bounds with `SILENCE` cap, and off-UI-thread
    execution with a minimal environment and `BOUND` (`5` s) kill/reap
    timeout.
  - Does not guarantee: whether the desktop notification daemon displays or
    mutes the notice, literal `&amp;`/`&lt;`/`&gt;` display on non-markup Linux
    servers, truthfulness of agent-chosen titles within `60` chars, or notices
    sent directly by other same-user processes.
- [`push-alerts`](trust-boundaries/push-alerts.md) (added after this audit)
  - Untrusted: agent-controlled panel/workspace labels and incoming snooze or
    handling commands for away-device push alerts.
  - Guarantees: sanitized single-line labels capped at `MAX_LABEL_CHARS` (`60`),
    no terminal/prompt/tool content, bounded durable state (`MAX_UNHANDLED`,
    `MAX_SNOOZES`, `MAX_PENDING_CLEARS` all `256`, coalesced per panel),
    separate `12/h` alert digest cap and `60/h` silent clear/badge ceiling, and
    disabled until a push target is registered.
  - Does not guarantee: mobile OS background push delivery, truthfulness of
    agent-chosen titles within `60` chars, or relay reachability.
- [`device-panel`](trust-boundaries/device-panel.md) (added after this audit,
  with #2084)
  - Untrusted: the `device_panel` requests of a caller (`endpoint`, `ssh` route,
    `identity` labels), `<horizon-home>/runtime/live-hosts/` lease files, and the
    RFB frames, server name and desktop size of an arbitrary VNC server decoded
    by `appctl-vnc`.
  - Guarantees: endpoints are numeric loopback addresses with nonzero ports;
    `ssh.host` (at most 253 chars) and `ssh.user` (at most 64 chars) reject
    leading `-`, `%`, `@`, whitespace and shell metacharacters, and `ssh -W`
    pins `-o StrictHostKeyChecking=yes` with no operation trusting host keys or
    passing credentials; board panels use injected host/workspace identity and
    external MCP sessions verify one live host in `<horizon-home>/runtime/live-hosts/`
    with per-session `horizon:external:<nonce>` ownership (refused when zero or
    multiple windows run); agents cannot enable Interact or change another
    owner's viewer; restored viewers stay stopped and `reveal` preserves
    navigation after first display; framebuffers, screenshots (8 max, 8,294,400
    pixels) and recordings (4 max, 5 fps, 300 s, 256 MiB, file I/O off the UI
    thread) are bounded and cleaned on close and normal exit.
  - Does not guarantee: `identity` labels are creator-supplied and unverified;
    a probed host-key fingerprint must be verified out of band; a process of
    the same operating-system user can read private files or write requests;
    local view controls do not reduce VNC wire bandwidth.
- [`machine-port-forwarding`](trust-boundaries/machine-port-forwarding.md)
  (added after this audit)
  - Untrusted: sidebar port prompt input, `<home>/machines.json` and
    `RemoteHostCatalog` SSH route fields, `ssh -N` stderr bytes, HTTP bytes from
    the forwarded service, and other local loopback listeners.
  - Guarantees: `parse_forward_port` and `PortForwardTarget` accept only
    `NonZeroU16` ports (`1..=65535`) and format `-L` on `127.0.0.1` only (never
    `0.0.0.0`), with `<remote_port>` when free and an ephemeral `127.0.0.1` port
    when busy; `ssh -N` pins `ExitOnForwardFailure=yes`, `BatchMode=yes`,
    `StrictHostKeyChecking=yes`, `ConnectTimeout=10`, `ServerAliveInterval=15`,
    `ServerAliveCountMax=3`, `-i` / `IdentitiesOnly=yes` / `IdentityAgent=none` /
    `UserKnownHostsFile` / `GlobalKnownHostsFile=/dev/null`, and `Stdio::null()`
    on stdin/stdout while `build_tail_args` refuses unsafe SSH options; active
    tunnels cap at `MAX_PORT_FORWARDS` (`16`), stderr caps at
    `MAX_FORWARD_ERR_BYTES` (`512`) with control/bidi replacement and fixed
    failure strings, readiness (`CONNECT_TIMEOUT = 10` s) and stop
    (`STOP_TIMEOUT = 5` s) stay off the UI thread, `retain_hosts` and exit reap
    `ssh -N` children when a machine leaves `machines.json` or its SSH route
    changes, and `open_or_focus_local_browser_url` opens a local
    Browser panel (`follows_browser_host: false`) with exact origin checks.
  - Does not guarantee: loopback access isolation from other local processes on
    this computer, safety of remote HTTP content inside the Browser sandbox, or
    lock-free port reservation between `pick_local_port` and `ssh` bind beyond
    `ExitOnForwardFailure=yes` and up to three ephemeral retries.
- [`machine-watch`](trust-boundaries/machine-watch.md)
  - Untrusted: every stdout and stderr byte returned by the per-machine `ssh`
    watcher child, including `tmux` session names, pane commands, folders,
    titles, `@horizon_state` values, `ps` command lines, and bottom screen rows.
  - Guarantees: `WatchTarget` pins `BatchMode=yes`, `ConnectTimeout=10`,
    `ServerAliveInterval=15`, `ServerAliveCountMax=3`, omits `-t`, pins `-i` /
    `IdentitiesOnly=yes` / `IdentityAgent=none` / `UserKnownHostsFile`, rejects
    unsafe SSH options, invokes the single word `sh` (`REMOTE_PROGRAM`), and
    streams constant `REMOTE_TEXT` on stdin; `parse_report` and the reader
    enforce `WATCH_FORMAT_VERSION` (`1`), `MAX_LINE_BYTES` (`8192`),
    `MAX_REPORT_BYTES` (`262144`), `MAX_REPORT_LINES` (`768`), `MAX_SESSIONS`
    (`64`), `MAX_PANES` (`64`), `MAX_ROWS` (`6`), `MAX_COMMAND_LINES` (`3`),
    `MAX_WATCHED_MACHINES` (`8`), and `MAX_REFUSAL_BYTES` (`1024`), dropping
    malformed reports whole and malformed session names via
    `validate_session_name`; raw screen rows, titles, and `ps` args never enter
    `MachineWatchSnapshot`; reconcile and teardown (`STOP_TIMEOUT = 5` s) stay
    off the UI thread; 1-click attach uses only the validated session name in
    `tmux -u new-session -A -s <session> \; set-option status off`; unfocused
    remote notifications flow through `HorizonApp::note_panel_changes`.
  - Does not guarantee: truthfulness of remote state claims, visibility of
    processes outside `tmux`, latency below `WATCH_INTERVAL_SECS` (`2` s), or
    isolation from another same-user local process.
- [`mobile-session`](trust-boundaries/mobile-session.md)
  - Untrusted: the phone screen XML and JSON responses from the device cloud,
    the app file or upload URL, and CLI arguments (`--local`,
    `--local-identifier`, selectors).
  - Guarantees: XML parsed with `xml.etree.ElementTree` (no DTD/XXE) with
    bounded rows (80 chars, 60 rows default) and `json.dumps` selector quoting;
    multipart filenames sanitized and upload URLs checked for line breaks;
    `./.mobile-session.json` created atomically with `O_CREAT | O_EXCL | O_NOFOLLOW`
    at mode `0600` (symlinks refused on read/start) with no credentials stored;
    `--local` / `--local-identifier` validated before calling the provider and
    never spawn `BrowserStackLocal`; credentials read only from env vars and
    scrubbed to `<hidden>` in all errors; non-2xx, invalid JSON, and malformed
    XML return typed `{"error": ...}` answers.
  - Does not guarantee: the provider and app see credentials and the uploaded
    app; `HORIZON_MOBILE_HUB` / `HORIZON_MOBILE_API` test overrides are trusted
    env inputs; an external `BrowserStackLocal` tunnel exposes local services
    configured by the user; unstopped sessions bill device minutes until the 90
    second idle timeout.
- [`named-secrets`](trust-boundaries/named-secrets.md)
  - Untrusted: secret names and values entered in **Settings** (**Secrets** or
    `YAML`), `secrets` entries in `settings.sqlite` or `config.yaml`, and
    `<horizon_home>/secrets` or `secrets.sqlite` paths on disk.
  - Guarantees: `SecretName::parse` enforces `1..=64` `[A-Z][A-Z0-9_]*`
    identifiers (`MAX_NAME_CHARS`) and `is_reserved` refuses `RESERVED_NAMES`
    and `RESERVED_PREFIXES`; `SecretsConfig` caps at `MAX_NAMED_SECRETS` (`64`)
    with `deny_unknown_fields`, and `check_value` enforces `1..=16_384`
    single-line UTF-8 bytes (`MAX_VALUE_BYTES`) with zero secret bytes in
    errors, `Debug`, `tracing`, `settings.sqlite`, `--export-config`, or
    `RuntimeState`; `SecretStore` enforces `0700` directory and `0600`
    `O_NOFOLLOW` regular user-owned `secrets.sqlite` (`journal_mode = DELETE`,
    one connection per file); `receives_named_secrets` restricts injection to
    local agent panels (`kind.is_agent() && ssh_connection.is_none() &&
    machine.is_none()`); `NamedSecretWorkbench` keeps all SQLite I/O off the UI
    thread, bounds startup waits to `PUBLISH_BOUND` (`2` s) on the startup
    worker, and masks and zeroizes UI input buffers.
  - Does not guarantee: secrecy from local agent child processes, isolation from
    other processes of the same OS user, live environment updates inside
    already-running panels, encryption of unencrypted `<horizon_home>` backups,
    or elimination of in-memory characters while a value is actively typed.
- [`remote-browser-sessions`](trust-boundaries/remote-browser-sessions.md)
  - Untrusted: agent-supplied `target` names and navigated URLs, portable
    remote-profile YAML imports, and remote WebDriver provider responses.
  - Guarantees: `local` and `local_identifier` live only on user-configured
    `RemoteTargetProfile` entries (never agent MCP inputs); `local: true` is
    restricted to `adapter: browserstack` (`LocalUnsupportedByAdapter`),
    `local_identifier` requires `local: true` (`LocalIdentifierRequiresLocal`)
    and 1–128 printable non-whitespace ASCII characters
    (`InvalidLocalIdentifier`), and raw `local` / `localIdentifier` inside
    `capability_extensions` are rejected (`ConflictsWithNormalizedField`);
    neither Horizon nor `browserctl` spawns or manages `BrowserStackLocal`;
    portable imports stay bounded to 256 KiB and refuse credential bindings or
    provider endpoint/authentication conflicts.
  - Does not guarantee: a configured `local: true` target allows agent-chosen
    URLs to reach loopback and private services exposed by the user's external
    `BrowserStackLocal` process; portable imports may include targets with
    `local: true` that the user must review before saving; another process of
    the same OS user can read the settings store or local services.
- [`remote-machine-panels`](trust-boundaries/remote-machine-panels.md)
  - Untrusted: `<home>/machines.json` metadata and JSON fields, `machine` MCP
    inputs and `<runtime-root>/runtime/machine-requests/` files, SSH/Tailscale
    host discovery strings, persisted `WorkspacePlace` / `SshConnection` state,
    and `ssh` child exit codes.
  - Guarantees: `<home>/machines.json` reads and atomic locked `0600` writes
    refuse symlinked parent folders and use `O_NOFOLLOW` + `O_NONBLOCK` +
    `fstat` regular user-owned `0600` (`mode & 0o077 == 0`) checks capped at
    `MAX_MACHINES_FILE_BYTES` (`65_536`) and `MAX_REGISTERED_MACHINES` (`64`)
    with `deny_unknown_fields`; `runtime/machine-requests/` enforces `0700`
    owner-only directory, `0600` atomic files, `MAX_MACHINE_IPC_BYTES`
    (`131_072`), `MAX_PENDING_REQUESTS` (`32`), host/actor binding, and
    single-live-host routing (`open` refuses `host_unavailable` /
    `ambiguous_host` / `session_not_open`, while `set`/`remove`/`list` fall back
    atomically with `live_host_notified: false`); host, user, local
    key/known-hosts paths, remote folder, display facts, port, and `tmux`
    session names reject leading `-`, control/NUL bytes, option delimiters
    (`=`, `,`), `..` segments, and shell metacharacters with single-quote POSIX
    escaping (`upsert_registered_machine_patch` preserves omitted optional
    fields and clears `""` text fields to `None` before disk validation, and
    `MachineOperation::Open` checks optional `folder` overrides and does not
    write `<home>/machines.json`); `identity_file` pins `IdentitiesOnly=yes` and
    `IdentityAgent=none`; catalog discovery, `machines.json` I/O, IPC queue
    claims/answers, sidebar and Remote Hosts overlay pin/remove actions
    (`pin_registered_machine_async`, `remove_registered_machine_async`), and
    bounded `SessionKill` (`SESSION_KILL_TIMEOUT = 10` s,
    `MAX_INFLIGHT_SESSION_KILLS = 8`) run off the UI thread.
  - Does not guarantee: protection against another local process of the same OS
    user, behavior of the remote account's `tmux`/shell after SSH
    authentication, or remote `tmux` cleanup when the host is unreachable.
- [`repo-clone`](trust-boundaries/repo-clone.md) (added after this audit)
  - Untrusted: typed or pasted clone source text and filter queries, `gh`
    stdout and stderr, `git` stderr, the destination path, and an existing
    `.git/config` file.
  - Guarantees: `parse_clone_source` and `parse_clone_source_with_shorthand`
    accept only `https` and `ssh` transports, refuse credentials, leading `-`,
    control characters, `ext::`, `file:`, `fd::`, `..`, and empty segments
    within `MAX_SOURCE_INPUT_LEN` (`512`), `MAX_HOST_LEN` (`253`),
    `MAX_OWNER_LEN` (`100`), and `MAX_REPO_LEN` (`100`), and rebuild URLs from
    validated parts; `check_destination` requires an absolute path, a plain
    folder name, no `.git` component in any letter case, and a parent that exists or has at most
    `MAX_NEW_PARENT_FOLDERS` (8) missing folders below an existing directory, treats symlinks as `Occupied`, and reads `.git/config` only as a
    non-symlink regular file up to 256 KiB; `GhClient` runs `gh auth status`
    and `gh api --method GET user/repos` (`per_page=100`, `sort=pushed`,
    `affiliation=owner,collaborator,organization_member`, pages 1 to 3,
    stopping early on a short page, `DEFAULT_GH_MAX_REPOS = 300`,
    `DEFAULT_GH_MAX_OUTPUT_BYTES = 4 MiB`, `DEFAULT_GH_TIMEOUT = 10` s) off the
    UI thread with process-group kills and local `match_repos` filtering;
    `CloneJob` runs non-interactive clones in their own process group, sanitizes
    errors, never blocks on `cancel()` or `Drop`, and removes a partial folder
    only when this job created it.
  - Does not guarantee: entries on disk can change after `check_destination`
    returns; an existing checkout can claim any valid origin URL in
    `.git/config`; safety of cloned repository files, isolation from the
    user's own Git/SSH/`gh` config, truthfulness of `gh` metadata within bounds,
    listing repositories readable only through a public page, or cleanup of a
    running clone child and partial folder if Horizon exits abruptly (the next
    `check_destination` reports a remaining partial folder as `Occupied`).
- [`sync-folder-list`](trust-boundaries/sync-folder-list.md) (added after this audit)
  - Untrusted: `FolderListRequest` from an away device (`node_id`, `request_id`,
    `path`, `show_hidden`), `FolderListReply` from a node, and home directory
    entries read during listing.
  - Guarantees: protocol validation enforces `MAX_PATH_BYTES` (`1_024`),
    non-zero `request_id`, empty or absolute paths without NUL or control
    characters, at most `500` entries with UTF-8 names up to `255` bytes, and at
    most `12` `recent` paths; the hub forwards only from connected
    `DeviceRole::Full` away devices to connected nodes advertising
    `CAPABILITY_FOLDER_LIST_V1` (`"folder-list-v1"`), refuses
    `DeviceRole::ViewAndApprove` with `RoleDenied`, enforces one in-flight
    request per device, a rate limit (`30` per `60` s), and a `5` s timeout to
    `Unavailable`, and routes replies only to the requesting device in RAM; the
    home node lists one directory level off the UI thread and off the publisher
    loop with a `3` s timeout, returns directory names only (sorted
    case-insensitively, hidden folders opt-in, `.git` presence check), and
    confines canonicalized paths and symbolic links to the user home folder.
  - Does not guarantee: secrecy of home folder names from a `DeviceRole::Full`
    away device, confinement of `CreateWorkspaceAction.cwd`, race-free listing
    while folders change on disk, or one uniform refusal outcome across
    `NotFound`, `NotADirectory`, and `Denied`.
- [`sync-hub`](trust-boundaries/sync-hub.md) (added after this audit)
  - Untrusted: TCP sockets, HTTP upgrade headers (`Authorization`,
    `X-Horizon-Pairing-Code`, `X-Horizon-Device-Id`, `X-Horizon-Device-Name`),
    bearer token and pairing code candidates, binary WebSocket frames handled by
    `crates/horizon-hub`, `<db_path>` filesystem entries, and CLI arguments to
    `deploy/horizon-hub/install-hub.sh` and `deploy/horizon-hub/provision-hetzner.sh`.
  - Guarantees: `UpgradeCallback` verifies valid credentials first while
    `AuthRateLimiter` tracks failed upgrades per peer IP
    (`MAX_TRACKED_AUTH_IPS = 256`, `MAX_AUTH_FAILURES_PER_WINDOW = 20` per
    `AUTH_RATE_WINDOW_MS = 10_000`, `MAX_CONCURRENT_SESSIONS = 64`), and
    `ws_transport_config` refuses unmasked or oversized frames; `devices` and
    `pairing_codes` store only 32-byte `sha256_digest` hashes checked via
    `digest_matches` (`MAX_REGISTERED_DEVICES = 128`,
    `MAX_ACTIVE_PAIRING_CODES = 32`, `DEFAULT_PAIRING_TTL_MS = 600_000`,
    `MAX_PAIRING_TTL_MS = 3_600_000`, single-use redemption, no duplicate
    `device_id`), with `set_sensitive(true)` token headers and
    `recordable_log_target` filtering; `start_hub` runs
    `HubStore::reset_presence` once at startup while `HubStore::revoke_device`
    and `HubHandle::revoke_device` disconnect only that `device_id` and recheck
    `is_device_active` per frame; `Hello` and session frames enforce exact
    `(device_id, role, node_id)` ownership (`MAX_SYNC_NODES = 32`);
    `scrollback_lines` stores sanitized SGR lines one row per line within
    `RetentionPolicy`, `panel_screens` keeps only newest `(epoch, screen_rev)`
    with 1-slot subscriber coalescing and epoch cursor resets, `SessionSlot`
    bounds cursors to `MAX_TRACKED_CURSORS`
    (`MAX_SYNC_TOTAL_PANELS + MAX_SUBSCRIBED_PANELS` = `320`) over known or
    visible panels via `PanelHead`, and `input_queue` enforces `i64::MAX`
    range checks, `(device_id, input_seq)` deduplication,
    `authorize_input_for_role`, `MAX_PENDING_INPUTS_PER_DEVICE` (`64`), and
    `MAX_HUB_INPUT_TTL_MS` (`30_000`) expiry without running shell commands;
    `HubStore::open` refuses symlinks and checks `0700`/`0600` Unix modes,
    `deploy/horizon-hub/horizon-hub.service` and `deploy/horizon-hub/Caddyfile`
    bind `127.0.0.1:8787` behind TLS `443/tcp` `/sync` under a hardened
    `horizon-hub` service user, `deploy/horizon-hub/install-hub.sh` validates
    paths/FQDNs/symlinks, and `deploy/horizon-hub/provision-hetzner.sh` defaults
    to `--dry-run` unless `--confirm-create` is passed.
  - Does not guarantee: built-in TLS on non-loopback `--bind` addresses without
    Caddy or an external TLS terminator, per-remote-IP failed-upgrade buckets
    behind a loopback proxy (though valid credentials still verify first),
    truthfulness of bounded publications under an authenticated node's own
    `node_id`, or isolation from another local process of the same
    operating-system user.
- [`sync-protocol`](trust-boundaries/sync-protocol.md) (added after this audit)
  - Untrusted: every binary protobuf v2 wire frame decoded by
    `crates/horizon-sync-protocol` (`Hello`, `Welcome`, `BoardSummary`,
    `NodePublish`, `SetSubscription`, `PanelSyncRequest`, `LineLogBatch`,
    `ScreenSnapshot`, `ScrollbackPageRequest`, `ScrollbackPageResponse`,
    `ClientInput`, `InputAck`, `InputStatus`, `ProtocolError`), terminal lines,
    identifiers, labels, coordinates, and bearer token candidates.
  - Guarantees: `decode_envelope` and `encode_envelope` enforce `MAX_FRAME_BYTES`
    (`1_048_576`) before protobuf allocation, and `decode_hello_frame` enforces
    `MAX_HELLO_BYTES` (`4_096`). `validate_token_format`, `token_matches`, and
    `RedactedToken` enforce `MIN_SYNC_TOKEN_BYTES` (`16`) to
    `MAX_SYNC_TOKEN_BYTES` (`512`) printable ASCII bytes with constant-time
    comparison, redacted `Debug`, and zeroization on drop. `validate_sync_id`,
    `sanitize_label`, `sanitize_path_display`, and `validate_and_sanitize_envelope`
    bound IDs (`MAX_ID_BYTES = 128`), labels (`MAX_LABEL_CHARS = 128`), paths
    (`MAX_PATH_BYTES = 1_024`), counts, screen dimensions, input byte sizes, and
    finite coordinates, and map unknown enum numbers to `Unspecified`.
    `sanitize_ansi_sgr_line` removes OSC 52, aborted CSI sequences, C0/C1
    control strings, terminal queries, and non-SGR controls within
    `MAX_SYNC_LINE_BYTES` (`4_096`) and adds `\x1b[0m` to open SGR styles.
    `authorize_input_for_role` and `evaluate_node_input` restrict
    `DeviceRole::ViewAndApprove` to `PromptAction` with active `prompt_id` and
    TTL checks (`DEFAULT_INPUT_TTL_MS = 30_000`, `MAX_INPUT_TTL_MS = 120_000`).
  - Does not guarantee: transport confidentiality or socket authentication
    outside a network server, truthfulness of an authenticated peer within wire
    bounds, or isolation from another local process of the same operating-system
    user.
- [`sync-publisher`](trust-boundaries/sync-publisher.md) (added after this audit)
  - Untrusted: WebSocket frames received from a sync hub (`Welcome`,
    `BoardSummary`, `Ping`, `Pong`, `PanelSyncRequest`, `ClientInput`,
    `ProtocolError`) by `crates/horizon-core/src/sync` and raw PTY cell state
    read by `crates/horizon-core/src/terminal/ansi_export.rs`.
  - Guarantees: `SyncPublisherConfig::validate` checks `ws://` URLs,
    `validate_token_format`, `validate_sync_id`, and non-zero timer bounds while
    redacting and zeroizing `bearer_token` and setting `set_sensitive(true)` on
    `Authorization`; `connect_node_ws` caps frames at
    `MAX_FRAME_BYTES + 4_096` with `socket2` TCP keepalive and bounded timeouts;
    `SyncTerminalHandle` and `GridScrollTracker` export SGR lines off the UI
    thread (`MAX_COMBINING_CHARS_PER_CELL = 4`, `MAX_SYNC_LINE_BYTES = 4_096`,
    `MAX_EXPORT_BATCHES_PER_STEP = 4`) using the terminal grid as the outbox,
    bumping `epoch` on resize or history clear and resetting watermarks when
    `Welcome.store_id` changes; `handle_client_input` deduplicates
    `(device_id, input_seq)` (`MAX_RECENT_INPUTS = 256`) and runs
    `evaluate_node_input` so expired, missing, or stale-prompt inputs return
    `Expired`, `TargetMissing`, or `PromptStale` without touching the PTY.
  - Does not guarantee: built-in `wss://` TLS without an external tunnel,
    isolation against a compromised hub sending `RawBytes` to registered live
    PTYs, or clock-skew immunity on TTL checks.
- [`sync-subscriber`](trust-boundaries/sync-subscriber.md) (added after this audit)
  - Untrusted: HTTP upgrade headers and binary WebSocket frames from a sync hub
    (`Welcome`, `BoardSummary`, `Ping`, `Pong`, `LineLogBatch`, `ScreenSnapshot`,
    `ScrollbackPageResponse`, `InputAck`, `InputStatus`, `ProtocolError`) and
    SQLite rows/blobs read back from `SyncSubscriberCache`.
  - Guarantees: `SyncSubscriberConfig::validate` checks `ws://` URLs,
    `validate_token_format`, `validate_sync_id`, non-zero timer bounds, and
    explicit `DeviceRole` while redacting and zeroizing credentials and marking
    auth/pairing headers sensitive (`set_sensitive(true)`); single-use pairing
    redemption validates `X-Horizon-Device-Token` and switches to bearer auth
    immediately after HTTP 101 without writing plaintext tokens to disk;
    `SyncSubscriberCache::open` enforces private `0600` regular files, `WAL`
    mode, `5_000` ms `busy_timeout`, `decode_and_sanitize_envelope` on stored
    blobs, offline `online = false` clearing, atomic `Welcome.store_id` rollover
    wipes, `MAX_PENDING_INPUTS_PER_DEVICE = 64`, `authorize_input_for_role`,
    local TTL expiry before transmission, and `MAX_COMPLETED_RECORDS = 256`
    pruning; `set_visible_panels` caps active subscriptions at
    `MAX_SUBSCRIBED_PANELS = 64` and `request_scrollback_page` bounds
    `MAX_PAGE_QUEUE = 64` and `MAX_SCROLLBACK_PAGE_LIMIT = 512`;
    `Terminal::spawn_synced_mirror` runs with no PTY (`event_sender: None`,
    `child_pid: None`), clamped grid dimensions, and `MODE_RESET` resets before
    `ansi::Processor` renders SGR-sanitized lines; `SyncConfig` defaults to
    `enabled: true` (`HORIZON_SYNC_V2` / `HORIZON_SYNC_ENABLED` overrides) with
    zero worker threads or sync disk I/O while `hub_url` is empty,
    `Config::read_sync_token` / `Config::write_sync_token` keep bearer tokens in
    `0600` non-symlink files outside `settings.sqlite` and `runtime_state.yaml`, `SyncController` runs start/stop/token I/O on
    `horizon-sync-ctrl` off the UI thread, and mirror panels set
    `panel.transient = true` while `RuntimeState::from_board_with_detached_workspaces`
    excludes transient-only mirror workspaces and `SyncController::reap_closed`
    prunes empty sync workspaces and surfaces rejected inputs.
  - Does not guarantee: built-in `wss://` TLS without an external tunnel,
    isolation against another local process of the same OS user, or authenticity
    beyond what the configured hub publishes.
- [`recent-folders`](trust-boundaries/recent-folders.md)
  - Untrusted: `recent-folders.json` in the active Horizon data folder and every `.git` or `.git/HEAD` file inside a recent folder.
  - Guarantees: all reads, writes, canonicalizations, existence checks, and `HEAD` reads run on `RecentFoldersWorker` off the UI thread; `recent-folders.json` uses `O_NOFOLLOW | O_NONBLOCK`, owner-only `0600` checks, `deny_unknown_fields`, atomic `0600` writes, a `256` KiB read cap (`MAX_RECENT_FOLDERS_BYTES`), and a `50`-entry cap (`MAX_RECENT_FOLDERS`); `--ephemeral` runs never read or write disk; `Board` buffers at most `64` pending events (`MAX_PENDING_RECENT_FOLDER_EVENTS`) with duplicate merging; `.git` and `HEAD` reads refuse symlinks, pipes, and devices, allow one `gitdir:` step, cap reads at `4` KiB (`MAX_GIT_HEAD_BYTES`), and never start `git`.
  - Does not guarantee: protection against another local process of the same OS user, non-Unix path-swap TOCTOU, or a hanging network mount behind a worktree `gitdir:`.
- [`runpod-build-cache`](trust-boundaries/runpod-build-cache.md)
  - Untrusted: the build cache archive on the network volume, and the code of
    an external contributor.
  - Guarantees: a run writes the archive only when the operator gives
    `--write-cache`; the scripts put no credential on a pod.
  - Does not guarantee: protection of the volume against other code on a pod
    that has it, or an examination of an archive before the restore. This
    boundary was added after the audit of 2026-10-24.
- [`terminal-click-targets`](trust-boundaries/terminal-click-targets.md) (added
  after this audit)
  - Untrusted: terminal text and OSC 8 URIs from any local program, log, or
    remote host.
  - Guarantees: `open_gate::decide` classifies targets by text alone, allowing
    only `http://`, `https://`, local `file:` URLs (empty host or `localhost`),
    and local paths; other URI schemes are refused and logged by scheme only;
    relative paths resolve only for local panels with `local_working_directory`
    and are filtered on synced mirrors; `open_gate::check_file` runs on a named
    worker thread (`terminal-open-target`), requires a regular file, passes
    canonical absolute paths, and reveals files with execute bits or launcher
    extensions (`desktop`, `command`, `app`, `exe`, `appimage`, `jar`, `terminal`,
    `workflow`, `action`, `scpt`) instead of
    executing them; hover underlines do no file I/O.
  - Does not guarantee: what the default desktop program does with a file or
    web page, that a relative path printed inside a nested `ssh` session names
    a local file, or that a hovered path exists on disk.
- [`terminal-picture-preview`](trust-boundaries/terminal-picture-preview.md) (added after this audit)
  - Untrusted: terminal text in a local panel (any local program or remote host
    reached over `ssh` can print any path).
  - Guarantees: only an explicit Ctrl/Cmd+click on a panel that is not a mirror,
    not an SSH panel and not on a machine starts a preview; only plain `/` (not `//`) or `~/`
    paths with an extension in `SUPPORTED_IMAGE_EXTENSIONS` qualify (no `file:`
    URL or scheme URI); `file_open/local.rs` submits the expanded path to
    `ConversationImageWorker` with `attached_files` confinement and
    `MAX_CONVERSATION_ASSET_BYTES`, enforcing regular-file checks, parent-folder
    symlink confinement, `horizon_core::picture` decode limits, off-UI-thread
    I/O and decode, no network, display only, and no desktop-opener fallback on
    failure.
  - Does not guarantee: that a path printed by a remote program inside a local
    shell names a remote file rather than a file at that path on this computer
    (the window shows the path), content truthfulness of local pixels, or
    behavior of the system viewer if the person clicks **Open in the image
    viewer**.
- [`window-wake`](trust-boundaries/window-wake.md)
  - Untrusted: every file and JSON field in `<home>/runtime/window-wake/`.
  - Guarantees: only `version = 1`, `verb = "show"`, and `requested_at_millis`
    with `deny_unknown_fields` are accepted; channel directory must be private
    `0700` owned by `geteuid()`; reads use `O_NOFOLLOW` + `fstat` ownership and
    `0600` mode checks capped at `MAX_RECORD_BYTES` (`4_096`); stale requests
    older than `REQUEST_MAX_AGE` (`10` s) are pruned and at most
    `MAX_REQUESTS_PER_TICK` (`4`) are claimed per tick via `create_new`; a
    second start waits at most `CALLER_WAIT` (`5` s) only when a live session
    lease exists; all channel directory I/O runs off the UI thread.
  - Does not guarantee: that a human started the second process (another
    process of the same user can ask the window to show itself), which window
    claims when multiple persistent windows share a home, or an answer from a
    suspended/exiting window.

### Repository checks added after the audit

- [The ADR check](trust-boundaries/adr-check.md) treats the proposed paths,
  file modes and Markdown as data. It reads regular files by Git object ID
  and never runs the commands in a record. Review must still verify that the
  decision and tests cover the change.

## Retired and extracted boundaries

The cloud, tailnet, browser VM, exposure, image-publishing, setup-agent, and
native-app-testing boundaries were removed when those subsystems were retired
from Horizon.

The standalone browser engine, MCP and CLI boundaries (`browser-profile-host`,
`standalone-remote-host`, `browser-webauthn`, `browser-semantic-actions`, and
`browser-downloads`) moved with those crates to `peters/browserctl` when
Horizon switched to pinned `browserctl-*` dependencies.

## Follow-up work

- Closed: `AGENTS.md` named `.github/` as the home of the review instructions,
  in the bullet that starts "Before the first review of work that reads
  untrusted input". That bullet now names `docs/review/` and [`README.md`](README.md),
  and the review section of `AGENTS.md` points to the same folder.
- `scripts/test_detect_ci_build_inputs.py` uses `.github/copilot-instructions.md`
  as a non-Rust fixture path. The fixture is synthetic and still passes. A later
  change can use another non-Rust path, as the issue says.
- One review must succeed with the new paths. Only a pull request after this
  change can show that.
