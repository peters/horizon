---
applyTo: "crates/horizon-core/src/browser/remote_panel.rs,crates/horizon-core/src/browser/remote_session.rs,crates/horizon-core/src/browser/remote_profile/**,crates/horizon-core/src/browser/manifest/credentials.rs,crates/horizon-core/src/remote_browser_credential/**,crates/horizon-ui/src/app/browser_remote_create.rs,crates/horizon-ui/src/app/browser_remote_credentials.rs,crates/horizon-ui/src/app/browser_remote_slots.rs,crates/horizon-ui/src/app/browser_create_dispatch.rs,crates/horizon-ui/src/app/browser_create_lifecycle.rs,crates/horizon-ui/src/app/browser_recovery.rs,crates/horizon-ui/src/app/settings/remote_recovery.rs,crates/horizon-ui/src/app/browser_credentials_requests.rs,crates/horizon-ui/src/mcp/credentials_dispatch.rs"
---

# Trust boundary of remote browser sessions and BrowserStack Local

Horizon translates configured remote targets into `RemoteSessionRequest` values
in `crates/horizon-core/src/browser/remote_session.rs` and imports/exports
portable definitions in `crates/horizon-core/src/browser/remote_profile/`. The
architecture contract is in
`docs/architecture/remote-browser-sessions.md`.

## Untrusted inputs

- **Agent MCP requests:** the `target` name, navigation `url` values, and page
  actions sent to a remote browser panel.
- **Portable remote browser profile files:** YAML documents imported through
  Settings or `--import-remote-profile`.
- **Remote provider answers:** session metadata and pages returned by the remote
  WebDriver grid.

## Guarantees

- **Agents cannot enable `local` or pass tunnel options.** `local` and
  `local_identifier` exist only on user-configured `RemoteTargetProfile`
  definitions in `browser.remote.targets`. `browser_create` accepts a target
  name only and never accepts `local`, `local_identifier`, endpoints,
  credentials, or raw capability extensions from an agent.
- **Strict validation before session allocation.** Both
  `RemoteBrowserConfig::validate_definition` and
  `browserctl_core::remote_config::configured_remote_request` enforce:
  - `local: true` is accepted only on providers with `adapter: browserstack`
    (`RemoteConfigError::LocalUnsupportedByAdapter` otherwise).
  - `local_identifier` requires `local: true`
    (`RemoteConfigError::LocalIdentifierRequiresLocal`).
  - `local_identifier` must be 1 to 128 printable non-whitespace ASCII
    characters (`RemoteConfigError::InvalidLocalIdentifier`).
  - Raw `local` or `localIdentifier` keys inside `capability_extensions` (at any
    nesting depth) are rejected as
    `ExtensionProblem::ConflictsWithNormalizedField`.
  - When `local` is `false` (the default), neither `bstack:options.local` nor
    `bstack:options.localIdentifier` is emitted.
- **No tunnel binary management.** Neither Horizon nor `browserctl` downloads,
  spawns, or manages `BrowserStackLocal`. When `local: true` is configured,
  Horizon only sends the capability flags that attach the remote session to a
  `BrowserStackLocal` process the user already started externally.
- **Portable imports stay credential-free and cannot redirect trusted providers.**
  `remote_profile` bounds imports to 256 KiB, rejects credential bindings, and
  refuses endpoint or authentication changes for existing providers.
- **Create timeouts disclose only a safe reference and never infer release.**
  When a create deadline expires after a remote driver starts, `remote_allocation_pending`
  returns fixed text and the opaque allocation `reference`. It never returns raw
  provider session IDs, endpoints, provider error text, or credentials. The host
  closes the unpublished panel so a late `POST /session` answer triggers an exact
  `DELETE /session/{id}` without a second `POST /session`. Capacity stays held
  until the provider reports exact release or session absence.
- **Credential readiness and unlock stay value-free, explicit, and bounded.**
  `browser_credentials` (`status` and `unlock`), `horizon browser-credentials`,
  and Settings never accept or return passwords, endpoints, or secret bytes.
  Input parsers reject unknown JSON fields (`deny_unknown_fields`). Collection
  names from Secret Service object paths allow at most 64 printable ASCII
  characters without `/` or backticks. Background checks and `browser_create`
  never open a system unlock prompt automatically. Only an explicit unlock
  request runs `Service.Unlock` and `Prompt.Prompt("")` on one D-Bus
  connection, coalesced to one active prompt and bounded to 5 s to 300 s with
  `Prompt.Dismiss()` on timeout.
- **Private host coordination queue for `browser_credentials`.** Queue files
  live under `runtime/browser-credentials-requests/` with `0600` permissions,
  actor and `host_instance` checks, a queue limit (`MAX_PENDING_REQUESTS`),
  and atomic claim and result writes. Offline fallback reads the settings
  store with `Config::read` and writes nothing.

## What the guarantees do not cover

- **Local and private network exposure through an external tunnel.** Configuring
  `local: true` on a BrowserStack target authorizes agent-chosen URLs navigated
  in that panel to reach loopback and private-network services exposed by the
  user's external `BrowserStackLocal` process. Responses cross the tunnel to the
  remote BrowserStack browser. Restrict `local: true` to dedicated targets meant
  for local testing and stop `BrowserStackLocal` when finished.
- **Imported target definitions.** A portable profile import can add or update
  targets that set `local: true` for a `browserstack` provider; the user must
  inspect imported target definitions before saving or importing.
- **Same-user local processes.** Another process running as the same OS user can
  read Horizon's settings store or reach local services exposed to
  `BrowserStackLocal`.
