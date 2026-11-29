---
applyTo: "crates/horizon-core/src/browser/remote_session.rs,crates/horizon-core/src/browser/remote_profile/**,crates/horizon-ui/src/app/browser_remote_create.rs"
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
