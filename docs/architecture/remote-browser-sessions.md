# Remote browser sessions on real mobile devices

Status: accepted for [#628](https://github.com/peters/horizon/issues/628) phase 1
on 2026-09-14, informed by the real-device evidence in
[`docs/testing/2026-09-14-remote-mobile-webdriver-spike.md`](../testing/2026-09-14-remote-mobile-webdriver-spike.md).
The decision and phase list record the original implementation plan. Provider
profiles, credential binding, remote allocation and cleanup are implemented; the
shared usage and capacity behavior is described in the implementation notes below. Provider credentials are separate from the routine login
credentials in [`browser-routine-credentials.md`](browser-routine-credentials.md).

## Decision

Classic W3C WebDriver over HTTPS is the portable baseline for a remote
real-device session. The spike controlled a real iPhone 16 and a real Pixel 9
with nothing but standard HTTP requests: New Session allocated the device,
navigation, `execute/sync`, screenshots, element find, value and click, frame
switching and the Appium orientation extension all worked, and DELETE released
the device with the provider confirming `done`. The Horizon-internal client
therefore stays a WebDriver HTTP client. WebDriver BiDi, CDP and provider
streaming are optional negotiated enhancements, never prerequisites.

- `browser_create` with a remote `target` accepts `timeout_millis` from `5000`
  to `630000` milliseconds, with a `150000` millisecond default. That upper
  bound covers the maximum `allocation_timeout_seconds` value plus 30 seconds
  of startup headroom.
- If the create deadline expires before any panel opens, the host drops the
  slot lease and reports `create_timeout` without a provider call. If the
  create deadline expires after the remote driver starts, the host closes the
  unpublished panel and keeps the allocation hold. It then reports
  `remote_allocation_pending` with the safe allocation `reference` and
  instructs the caller to use `browser_remote_allocations`.
- `RemoteRecoveryStatus::Pending` is the status before a panel becomes
  controllable and after a panel closes while the driver still runs. Its
  message states that the local driver waits for a provider answer and that no
  panel is available to close. `RemoteRecoveryStatus::InUse` tells the caller
  to close the panel only while a controllable panel exists.
- When a late `POST /session` answer arrives after startup cancellation, the
  driver records the exact session ID and sends `DELETE /session/{id}` at once.
  It never replays `POST /session` and never publishes a panel. A confirmed
  delete sets `released` and frees the hold. An unconfirmed delete sets
  `unresolved` and keeps the hold for exact reconciliation. A provider timeout
  without a session ID sets `identity_unavailable` and keeps the hold. Horizon
  never infers release from a timer or from aggregate provider usage.
- `browser_credentials` (`status` and `unlock`) and `horizon browser-credentials`
  inspect OS credential store lock state and run Secret Service `Service.Unlock`
  and `Prompt.Prompt("")` on one D-Bus connection off the UI thread. `status`
  waits only for store open or in-flight probes (`CredentialWorkbench::is_probing`),
  never for an open unlock prompt (`is_unlocking`), so `status` returns an
  immediate snapshot with `unlock_in_progress: true` while a prompt waits.

Three responsibilities stay in three places:

| Responsibility | Lives in | Never contains |
| --- | --- | --- |
| Remote target configuration and provider adaptation: endpoint, authentication, device requirements to capabilities, optional allocation and cleanup hooks, artifacts | `horizon-browser` remote adapter module and `horizon-core` config | page semantics, panel state |
| Browser session transport: authenticated HTTPS, New Session, commands, typed transport errors, screenshots, actions | `horizon-browser` remote transport and session owner | provider branches, credential values in errors |
| Panel and MCP behavior: refs, ownership, navigation outcomes, handoff, audit, capability disclosure | existing `horizon-core` browser manifest and `horizon-browser-mcp` | provider names, endpoints, capability namespaces |

The existing loopback WebDriver transport in `crates/horizon-browser/src/webdriver/http.rs`
keeps its loopback-only rule. The remote transport is a second, separate
implementation built on the workspace's existing `ureq` with rustls, configured
like the Azure and RunPod transports: HTTPS only, no redirects, bounded response
size, global timeout, Horizon user agent.

## Configuration contract

Connection profiles, targets and limits live in the existing `browser:` section
of the settings store under a new `remote` key. The section is additive
and optional, so existing files need no migration step and the config version
stays at 10 until a later phase changes an existing key. Unknown keys are
rejected.

```yaml
browser:
  remote:
    providers:
      device_cloud:
        adapter: webdriver            # generic adapter; named adapters only for demonstrated differences
        endpoint: https://grid.example.net/wd/hub
        authentication:               # exactly one variant, tagged by kind
          kind: basic                 # basic: username_ref + password_ref
          username_ref: device-cloud-user
          password_ref: device-cloud-key
          # kind: bearer              # bearer: token_ref only
          # kind: none                # none: no other fields allowed
        credential_bindings:
          device-cloud-user: { store: os_keychain, slot: remote-browser/device-cloud/username }
          device-cloud-key: { store: session }
          # Unattended / container alternative (variable names only; values come
          # from the launching process, never from this file):
          # device-cloud-user: { store: environment, slot: REMOTE_BROWSER_USERNAME }
          # device-cloud-key: { store: environment, slot: REMOTE_BROWSER_ACCESS_KEY }
        limits:
          max_sessions: 1
          allocation_timeout_seconds: 120
          idle_release_seconds: 180
          max_session_seconds: 1800
    targets:
      ios_phone:
        provider: device_cloud
        browser_name: safari
        platform_name: iOS
        device: { kind: physical, model: iPhone 16, os_version: "18" }
        capability_extensions:        # namespaced only; device, browser, platform and credential keys are rejected
          appium:automationName: XCUITest
```

Rules the configuration PR enforces:

- `authentication` is a tagged variant with variant-specific fields: `none`
  has no fields, `basic` requires `username_ref` and `password_ref`, `bearer`
  requires `token_ref`. Unknown or cross-variant fields are rejected, and
  every reference named by the selected variant must have a binding.
- `endpoint` must be `https`, must not carry userinfo or a query string, and is
  the only origin that ever receives the provider credential. A loopback `http`
  endpoint is allowed only for a self-hosted local grid and is labelled as such.
- `capability_extensions` keys must be namespaced (`vendor:name`). Keys, or
  nested option keys, that duplicate a normalized field (browser, platform,
  device name, OS version, real-device flag, orientation, `local`,
  `localIdentifier`) or that carry a credential
  (user, access key, password, token) are rejected by name; the adapter
  derives those capabilities from the normalized fields and the bindings.
- `local` and `local_identifier` (optional target fields, default `local: false`,
  omitted when false) route a `browserstack` target through an externally
  started `BrowserStackLocal` tunnel by emitting `bstack:options.local: true`
  and optional `bstack:options.localIdentifier`. `local: true` is refused on
  non-`browserstack` adapters (`LocalUnsupportedByAdapter`); `local_identifier`
  requires `local: true` (`LocalIdentifierRequiresLocal`) and must be 1–128
  printable non-whitespace ASCII characters (`InvalidLocalIdentifier`). Neither
  Horizon nor `browserctl` downloads, spawns, or manages `BrowserStackLocal`.
  Because `local: true` lets agent-chosen URLs reach loopback and private
  services exposed by the external tunnel, the option lives strictly in
  user-configured target definitions — never in agent MCP arguments — and
  targets without `local: true` never attach to a local tunnel. See
  [`docs/review/trust-boundaries/remote-browser-sessions.md`](../review/trust-boundaries/remote-browser-sessions.md).
- `device.kind: physical` is a Horizon requirement, not a WebDriver capability.
  The adapter maps it to the provider's real-device request; comparing the
  allocated device against the requirement (provider session evidence, the
  spike's `realMobile` plus session record check) is lifecycle work that
  follows the wiring, and until it lands the requirement only shapes the
  request. The `webdriver` adapter sends the normalized
  device fields as `appium:deviceName` and `appium:platformVersion`; the
  `browserstack` adapter sends them inside `bstack:options` as `deviceName`,
  `osVersion` and `realMobile: "true"` for a physical requirement, merged with
  any other `bstack:options` keys the target's extensions carry.
- `credential_bindings` hold references only. `store: session` binds a value
  entered in Horizon and held in a scoped in-memory sink until explicit clear or
  exit. `store: os_keychain` uses `keyring-core` with the native store crates
  the routine-credential ADR selected (macOS Keychain, Linux Secret Service),
  under the distinct service name
  `horizon-remote-browser` and items keyed by endpoint origin plus slot. The
  `keyring` facade crate itself is not linked: its 4.x documentation directs
  applications that choose their stores to `keyring-core`. `store: environment`
  names a process environment variable in `slot` (for example
  `REMOTE_BROWSER_USERNAME`). Horizon copies that variable from the launching
  process into the in-memory sink at startup and does not look at session or
  OS-store values for the same reference. There is no implicit interpolation of
  arbitrary `$VARS` in YAML, and no silent fallback to another store. Spawned
  agent and terminal children inherit these variables normally. The Horizon
  process, its children, the container specification and process environment
  inspection can expose launch-time values. Use session or keychain bindings
  when credentials should not be delivered through the environment. No file store.
- Exported profiles carry providers, targets, limits and authentication
  references; machine-local `credential_bindings` are stripped, and whether a
  reference has a value on this machine is a live readiness query rather than
  part of the file. Import never overwrites an existing provider's endpoint or
  rebinds an existing reference to another origin without an explicit user
  confirmation: a conflicting file is refused whole and the local definition
  is left as it was.
- The portable profile is its own document, `horizon_remote_browser_profile: 1`
  followed by a `remote` map with the same `providers` and `targets` schema as
  `browser.remote` (`horizon_core::browser::remote_profile`). Settings > Remote
  browsers exports and imports it from a path next to the configuration file
  by default (`remote-browser-profile.yaml`); an import lands in the editing
  configuration and is written by Save. The same two operations are available
  without a window as `horizon --export-remote-profile <path>` and
  `horizon --import-remote-profile <path>`, which rewrite the configuration
  file atomically and exit, so a second computer reached over SSH can take a
  profile before its owner enters credentials. Documents are bounded at 256 KiB
  and rejected on an unknown key, another format number, any binding, or an
  endpoint or authentication conflict with a trusted local provider.
- Existing files without `browser.remote` load unchanged and local backends keep
  their defaults. Parsing and readiness checks never allocate.

### Unattended containers and CI

Every credential reference selects its own variable. Multiple providers may
use distinct variables simultaneously, even when their reference names match.
A provider may also mix environment, session and keychain bindings; only the
explicitly selected source is consulted. Settings changes capture newly bound
variables from the same launching process and drop unused snapshots.

Configuration names variables only. Values come from the invoking environment
or CI secret bindings; they do not belong in the image, the target profile, or
command-line arguments.

```yaml
browser:
  remote:
    providers:
      device_cloud:
        adapter: webdriver
        endpoint: https://grid.example.net/wd/hub
        authentication:
          kind: basic
          username_ref: device-cloud-user
          password_ref: device-cloud-key
        credential_bindings:
          device-cloud-user: { store: environment, slot: REMOTE_BROWSER_USERNAME }
          device-cloud-key: { store: environment, slot: REMOTE_BROWSER_ACCESS_KEY }
      second_cloud:
        adapter: webdriver
        endpoint: https://second-grid.example.net/wd/hub
        authentication: { kind: bearer, token_ref: api-token }
        credential_bindings:
          api-token: { store: environment, slot: SECOND_BROWSER_TOKEN }
    targets:
      ios_phone:
        provider: device_cloud
        browser_name: safari
        platform_name: iOS
        device: { kind: physical, model: configured-ios-model, os_version: "18" }
```

```bash
docker run --rm \
  -e REMOTE_BROWSER_USERNAME \
  -e REMOTE_BROWSER_ACCESS_KEY \
  -e SECOND_BROWSER_TOKEN \
  -v "$PWD:/config" \
  example/browser-test-runner \
  --config /config/config.yaml --ephemeral
```

Mount the folder, not the one file: the first start reads `/config/config.yaml`,
keeps it as `/config/config.yaml.imported-<time>`, and writes the settings to
`/config/settings.sqlite`. A later start reads that store only, so change a
setting there or start in a new folder.

GitHub Actions placeholder (the secret values stay in the runner's secret
store; the workflow file contains only names):

```yaml
jobs:
  remote-browser:
    runs-on: ubuntu-latest
    container: example/browser-test-runner
    env:
      REMOTE_BROWSER_USERNAME: ${{ secrets.REMOTE_BROWSER_USERNAME }}
      REMOTE_BROWSER_ACCESS_KEY: ${{ secrets.REMOTE_BROWSER_ACCESS_KEY }}
      SECOND_BROWSER_TOKEN: ${{ secrets.SECOND_BROWSER_TOKEN }}
    steps:
      # The first start imports /config/config.yaml into /config/settings.sqlite.
      - run: horizon --config /config/config.yaml --ephemeral
```

Remote sessions still use the public `browser_*` MCP tools (`browser_create`
with a configured `target`, then snapshot/actions, then `browser_close`). No
alternate control API is added for environment credentials.

### Standalone remote host

A server or CI host can drive remote device sessions without Horizon. It runs
standalone `horizon-browser` with a host file:

```bash
horizon-browser mcp --standalone --config /etc/horizon-browser/remote.yaml
```

`HORIZON_BROWSER_CONFIG` can name the host file instead of `--config`. It holds
a path, never a value, and it applies only when no `--backend`, `--visible` or
`--keep-alive` flag asks for a local browser. The host file uses the `browser.remote` providers and
targets of the desktop configuration. A provider has no `credential_bindings`.
`credential_files` names, for each provider, one file for each reference of its
authentication block:

```yaml
browser:
  remote:
    providers:
      device_cloud:
        adapter: browserstack
        endpoint: https://hub-cloud.browserstack.com/wd/hub
        authentication:
          kind: basic
          username_ref: device-cloud-user
          password_ref: device-cloud-key
    targets:
      ios_phone:
        provider: device_cloud
        browser_name: safari
        platform_name: iOS
        device: { kind: physical, model: configured-ios-model, os_version: "18" }
credential_files:
  device_cloud:
    device-cloud-user: /run/secrets/device-cloud/username
    device-cloud-key: /run/secrets/device-cloud/access-key
```

Each credential file holds one value. One final line break is removed. The
host reads the files each time it forms a header, so a changed or removed file
applies to the next session, usage sample or device list.

The host serves the public MCP contract over stdio. `browser_create` with a
configured `target`, or a target from `browser_provider_devices`, opens a
session. `browser_close` releases it. `browser_provider_usage` samples the
configured providers and `browser_remote_allocations` lists and reconciles the
holds of the host. The host starts no local browser: a create without a target
fails with `target_required`. Requests that need a Horizon host, such as the
cloud tools and the device viewer, fail with an `_unavailable` code.

Lifecycle:

- When MCP stdin closes, or the process gets an interrupt or a termination
  signal, the host releases every session. It waits up to 30 seconds for all
  releases, then stops the drivers that did not finish, and waits up to 15
  seconds for the provider checks of unconfirmed releases. The process exits
  with an error when a release of its own session stays unconfirmed. Give the
  process at least two minutes before a supervisor kills it.
- Before a driver starts, the host saves the hold under
  `<runtime root>/standalone-remote-holds/<host instance>/`. The host locks its
  folder while it runs. On Unix the folder gets its name only after the lock is
  held.
- A host that starts on the same runtime root takes over the folders of hosts
  that do not hold their lock any more, also after a kill. It checks each exact
  session at the original provider and lists the result in
  `browser_remote_allocations`. A hold without an exact session identity stays
  listed until a person verifies it at the provider and removes its two files
  from the hold folder. A hold whose journal was never saved had no driver, so
  the next host removes it.
- A provider with a local session limit shares its slot files with the other
  hosts of the same runtime root.

Trust boundary:

- Trusted: the host file and the credential files. The host file decides where
  the credentials go, so the host refuses a host file that the group or other
  users can write. It refuses a credential file that the group or other users
  can read or write.
- Untrusted: the MCP client. It can name a target and use the public tools. It
  can not supply an endpoint, a capability or a credential, and no tool returns
  a credential value or a credential file path.
- The runtime root is the private state of the user that runs the host. Each
  host claims only the requests of its own agent identity and host instance.
- Not protected: another process of the same operating-system user can read the
  credential files. Run the host as a user that the MCP client can not become,
  and give that user the only access to the credential files.

## Device identity and evidence

Requested versus actual identity is compared from provider session metadata or
an explicitly trusted self-hosted device map, never from a user-agent string or
viewport size. The spike showed a provider resolving `18` to `18.6`, so the
comparison is by version component prefix and the resolved version is shown.
Evidence is one of `physical`, `emulated` or `unknown`; a `physical` requirement
that resolves to anything else releases the session and reports the unmet
requirement instead of a ready panel.

Where the evidence comes from is the adapter's business. The `browserstack`
adapter reads the grid's own session record (`GET /automate/sessions/<id>.json`
at `api.browserstack.com`, with the hub's authorization and no redirects): the
record names the real device the session runs on and its resolved OS version,
and a record that cannot be fetched leaves the identity unknown. The generic
`webdriver` adapter reads the capabilities the endpoint echoes in its New Session
reply (`appium:deviceName`, `appium:platformVersion`, and a real-mobile flag when
the endpoint states one); a hosted grid that echoes nothing therefore cannot
satisfy a `physical` requirement through that adapter. The verified identity
reaches the manifest and the MCP panel as `remote_device`, and a rejection ends
the create with `remote_device_rejected` after an immediate release attempt
whose outcome the panel note states; a session that could not be allocated or
safely started ends it with `remote_allocation_failed` (nothing held); a refusal
is classified from the provider's answer so the agent learns which of the
credential (`remote_authentication_failed`), the account's automation
entitlement (`remote_not_entitled`) or the device request
(`remote_device_unavailable`: unknown device, none free, parallel limit) was
refused, with a fixed public text each and the provider's own words only in the
panel note. A failure status with a non-JSON body counts as a refusal by status
(`http 401`, `http 403`), never as an unknown outcome, since no session was
created. Successful allocation is its own event. A hosted grid may queue rather
than refuse when its parallel limit is reached; that shows as a slow allocation
bounded by the configured allocation timeout, and one
whose allocation or cleanup got no trustworthy answer with
`remote_allocation_unknown` (the slot stays counted).

## Session lifecycle and ownership

States: `validating`, `allocating`, `connecting`, `ready`, `releasing`,
`released`, plus the terminal outcomes `failed`, `allocation_unknown` and
`release_unknown`. Transitions are cancellable before and after allocation;
cancelling after allocation releases the owned session.

- Allocation timeout and command timeout are separate. Both spike platforms
  needed 16 to 19 seconds for New Session, so allocation reports progress and
  never pretends the first page is ready; navigation outcomes reuse the
  existing committed, pending, failed and superseded contract.
- New Session is never retried after an ambiguous timeout. The outcome is
  `allocation_unknown` with the provider build and session name retained for
  reconciliation through the adapter's optional lookup hook. Mutations (click,
  value, submit, actions) are likewise never replayed after an ambiguous
  response.
- Every allocation is bound to the Horizon instance, workspace, panel and a
  unique request id. For generic `webdriver` grids, concurrency is enforced across Horizon instances that
  share the same configured provider identity through a private lock keyed by
  endpoint and username reference; provider quotas stay authoritative. The
  lock is `max_sessions` slot files under the Horizon home
  (`remote-slots/<sha256 of endpoint and reference>/slot-N.lock`), each held
  with an exclusive advisory file lock from before New Session until the
  release is established; every slot file in the identity's directory counts
  whatever its index, so a quota reduced in configuration still counts leases
  taken under the larger one, and the scan and grant run under a per-identity
  coordination lock that is tried without blocking for at most twenty
  milliseconds (`remote_quota_contended` asks the agent to create again). The operating system frees a dead instance's slots, a
  host whose slot files cannot be used falls back to its own count, and holds
  a replaced board left unreleased stay leased by the host for the rest of the
  process.
- The `browserstack` adapter delegates capacity to the provider. It takes no
  local quota lease and does not enforce `max_sessions`; existing fields remain
  readable for compatibility. Allocation records still retain ownership and
  uncertain outcomes for exact-session cleanup. Allocation, idle, and lifetime
  timeouts remain enforced. Provider usage never decides local admission.
- Settings > Browsers shows each supported provider's shared running /
  allowed and queued sessions. `browser::remote_usage` normalizes provider APIs;
  its first adapter reads `GET /automate/plan.json` at `api.browserstack.com`
  with the configured session credentials. The displayed allowance is the
  smaller of the plan and team limits when both are returned. This snapshot
  includes competing clients and can change before the next allocation.
  Refresh runs on opening the view, every 30 seconds while open, or manually.
  Network and OS-store reads run on a worker; requests have a ten-second timeout,
  a 64 KiB response limit, and never follow redirects. Failures show an error
  and mark the last successful sample stale. Profile/binding changes and local
  credential edits invalidate cached results. Multiple provider rows refresh
  independently; unsupported adapters do not make usage API requests.
- DELETE that times out is `release_unknown`, retried in a bounded way for that
  exact session id and shown as unresolved cleanup. Release is `released` only
  when the provider reports a terminal status where such an API exists;
  otherwise the state is `released_unverified` and the documentation says so.
- A close decides its answer from provider evidence, not from the release
  request alone. The DELETE of one exact session path counts as absence when
  the provider answers 404, whatever error code or body it uses, because that
  answer says the provider does not have the session. When the release request
  is refused or unanswered, the host keeps the close open and checks the exact
  session record. A record that shows the session is gone answers `closed`, as
  reconciliation does. `release_failed` is reported only when that record still
  shows the session as active. Any other check result answers
  `release_unknown`, and its message names the cause, such as a rejected
  credential or a provider that gave no trustworthy answer. The close deadline
  bounds the wait; the provider slot stays held until a check confirms the
  release. Both hosts use the same rule
  (`horizon-browser-control/src/remote_release.rs`).
- Provider idle and lifetime expiry are requested where supported and a local
  hard-deadline and idle watchdog always runs on its own thread, started when
  allocation succeeds, so a driver blocked in a long classic command cannot
  delay release; the driver reads the settled outcome instead of deleting
  again. Keepalive traffic never extends the local lifetime or resets the
  user-activity idle policy.
- Minimal private recovery metadata (endpoint origin, credential reference,
  session id, request id, deadline) is persisted for owned sessions. Session ids
  and signed artifact links are sensitive; MCP exposes a correlation id.

## Capabilities

Capabilities are advertised individually from negotiated and verified behavior,
not from the backend enum. A remote panel reports at least: `dom`, `touch`,
`screenshot`, `live_view`, `network_capture`, `response_bodies`, `recording`,
`orientation`, each `supported`, `unsupported` or `unverified`. The spike fixes
the initial expectations:

- `dom`, `screenshot`, `orientation`, script scrolling and element value entry:
  supported on both spike targets.
- `touch`: verified per session by a probe, because a W3C touch swipe scrolled
  real iOS Safari but not the provider's Android Chrome path, and the wheel
  source is rejected or ignored on both. Script scrolling is the portable
  fallback the semantic `scroll` action uses when touch is not verified.
- `network_capture`, `response_bodies`, `recording`: unsupported on remote
  targets until a later phase verifies a transport; screenshot polling never
  implies them.
- `live_view`: adaptive screenshot polling with bounded rate, payload and
  memory, repainting on frame or state change. Richer streaming is optional.

## Remote orientation contract

Configured and catalog targets can select portrait/landscape at create time and
rotate through remote panel buttons, public MCP or the direct CLI command.
Explicit starts require matching geometry on the first committed document before
readiness; a pending, failed or unmeasurable first page is rejected with an exact
release attempt. Runtime acknowledgement checks device/page/frame agreement,
document identity and ownership. Physical viewport resize remains fixed.

The [orientation feature document](remote-browser-orientation.md) defines provider
mapping, optional defaults, safe support/status, startup and runtime failures,
interface examples and module boundaries. The permanent
[test procedure](../testing/remote-browser-orientation-smoke.md) covers BrowserStack
physical devices, UI/MCP/CLI parity, regressions for future changes and cleanup.

## Coordinates and screenshots

CSS pixels come from `visualViewport` and the element rect, never from
`window.innerWidth`, which the spike showed inflated by a constant factor on
the Android path. Screenshot pixels are visual-viewport CSS pixels times the
device pixel ratio, with a per-session origin offset: zero on Android, where the
screenshot is the page area, and the status bar plus browser chrome height on
iOS, where the screenshot is the whole screen. The offset is calibrated once
per session from a known element rect and re-derived after orientation or
keyboard changes. The physical device is never resized because the panel is.

## Evaluation contract

`browser_evaluate` sends one caller bound to both the page and the transport.
The bound covers queue time, every command and the time a returned promise
needs to settle. Expiry is the typed `evaluation_timeout`.

Classic `WebDriver` bounds a returned promise with the session script timeout,
so one evaluation sets that timeout to its own remaining bound. The setting of
the session afterwards depends on what the driver reports:

- A driver that reports `script` in `GET timeouts` is the normal case. The prior
  value goes back after the evaluation, including `null`, which is the
  `WebDriver` setting for no limit.
- Some drivers report no script timeout. `Appium`'s base driver answers with
  only `command` and `implicit`, and the iOS driver supports setting the value
  but not reading it. Horizon does not guess or claim to restore a value it did
  not read. It establishes the `WebDriver` default of 30 s for that session
  after each evaluation. A failed write is `evaluation_restore_failed` when the
  evaluation itself succeeded; after a failed evaluation the write failure is
  appended to that typed failure, which keeps its own code.
- The same drivers do not await a returned promise in `execute/sync`: they
  serialize the pending promise as an empty object. For those sessions the page
  keeps the returned promise under one private global, the `execute/sync` call
  answers with a pending marker, and one bounded `execute/async` call settles it.
  The expression runs once, in its own statement, so it still sees the page's own
  globals and its own `this`. A rejection is the typed `javascript_error` with the
  rejection text; a document that is replaced before the promise settles is a
  typed `javascript_error`; a promise that does not settle ends as
  `evaluation_timeout`. Every answer carries a settled marker, so a driver that
  drops a `null` member does not turn a settled `undefined` into a failure.

A driver that reports a script timeout keeps the plain `execute/sync` script,
because it awaits the promise itself. Page content, page globals and script
results are untrusted input: Horizon never interprets a page value as an
instruction. Each evaluation removes the private global before it runs the
expression and after it settles, and a page that keeps that name for itself
gives a typed `javascript_error` instead of another promise.

The permanent [test procedure](../testing/procedures/remote-ios-evaluation.md)
covers the promise cases, the deadlines, the cleanup and the desktop and Android
regressions.

## Failure outcomes

Every user-facing failure is typed and redacted:

`config_invalid`, `credential_missing`, `credential_locked`,
`authentication_failed`, `entitlement_missing` (authenticated but the account
cannot start automation sessions), `device_unavailable`, `allocation_timeout`,
`allocation_unknown`, `device_mismatch` (requested physical, got emulated or
unknown), `transport_error`, `session_expired`, `rate_limited`,
`release_failed`, `release_unknown`. Authentication success, entitlement, device
availability and allocation are reported separately, and none of them appears
as a ready state.

## Phases

1. This document and `scripts/remote-browser-spike/` (done in this PR).
2. Configuration and credential bindings, in three PRs: the `browser.remote`
   schema with validation, portable export and import (`horizon-browser-protocol::remote`);
   the session-only sink and the `keyring` adapter behind a fake-store seam;
   then credential entry and redacted readiness in the UI.
3. Remote transport and lifecycle: `ureq` transport, generic WebDriver session
   owner, timeouts, cancellation, limits, watchdog, ambiguous allocation and
   release handling, deterministic mock server tests.
4. Panel and MCP integration: `remote_target` on creation, target discovery,
   semantic actions with the scroll fallback, adaptive frames, coordinate
   mapping, per-session capability reporting, `browser_close`.
5. Provider compatibility: the same spike and contract tests against a
   self-hosted Appium endpoint and any second provider; adapter hooks only for
   demonstrated differences.
6. Evidence and documentation: setup examples, rotation, support matrix,
   measured latency, real-device smoke including provider-side release.


### Recovery after a panel disappears

`browser_remote_allocations` lists allocations owned by the calling agent in
its current workspace. `operation: reconcile` with a returned safe `reference`
checks the exact retired session using its original transport and authorization.
Settings > Browsers exposes the same operation for the host user.

The engine keeps private session identity in a shared `RemoteAllocation` handle,
including allocations rejected during startup. Driver completion makes the handle
eligible for a bounded asynchronous probe. Core's `RemoteAllocations` registry
associates each handle with its own quota lease and retained owner/workspace scope.
Board retirement and session switching retain the handle; no credentials or raw
provider session identifiers are written to the public request/result queue.

An exact invalid-session response frees that allocation's lease. Active sessions,
missing identity, rejected original credentials, outages, malformed responses,
and nonspecific HTTP 404s keep capacity held. Credential replacement never retargets
an old allocation to a new account or origin. Released entries remain idempotently
queryable in a bounded history of 128 records; unresolved records are never evicted.
Recovery does not reconstruct identities discarded by an older running binary.

## Provider usage across interfaces

The UI and the public `browser_provider_usage` MCP tool both use
`horizon_core::browser::remote_usage` for provider policy, credential snapshots,
API adaptation, and background reads. CLI plans call that same MCP tool. The host
serves requests with settings closed, validates the calling agent against its
live board, and returns only provider names, aggregate counts, sample timestamps,
and value-free failures. It neither allocates sessions nor reserves capacity.

`horizon-browser-control::manifest::provider_usage` owns the bounded private
host request/reply queue. The MCP controller transports the request and the UI
host bridge drives the shared usage model. These files are an internal transport;
agents must use the public MCP tool rather than reading the queue directly.
A standalone local-browser host has no configured remote-provider credentials,
so the tool reports that a live Horizon host identity is required. A standalone
remote host (see [Standalone remote host](#standalone-remote-host)) answers the
tool itself from its credential files.

## Secret Service unlock and relock readiness

### Context

On Linux, the Secret Service keeps application keys in collections such as
`login`. The `login` collection can start locked, or it can relock when the
Secret Service process restarts during a session. Earlier versions of Horizon
polled cached readiness only on a ten-second interval while Settings was open.
Horizon gave no control to unlock the collection, and `browser_create` did not
name the locked collection or an unlock action.

### Rules and limits

- **No automatic prompts during reads or probes.** Readiness checks,
  `browser_create`, usage reads and `browser_credentials` `status` never open a
  system password prompt automatically. When `browser_create` reads a locked
  store, it fails with `credentials_not_ready`, names the locked collection
  when known, and names the unlock actions.
- **One D-Bus connection for `Unlock` and `Prompt` on a worker thread.** An
  explicit unlock request runs on a `BackgroundWork` worker thread, never on
  the UI thread (`crates/horizon-core/src/remote_browser_credential/secret_service_dbus.rs`).
  The Secret Service binds each `org.freedesktop.Secret.Prompt` object to the
  caller connection. Horizon runs `Service.Unlock`, the `Completed` signal
  subscription, `Prompt.Prompt("")`, and `Prompt.Dismiss()` on one
  `zbus::Connection`. Concurrent unlock requests from Settings, MCP and the
  CLI share one active prompt. The wait limit is 5 s to 300 s (120 s by
  default), and a timeout calls `Prompt.Dismiss()` before Horizon returns
  `unlock_timeout`. On macOS, an unlock request returns `unlock_unsupported`.
- **Immediate relock readiness on `NameOwnerChanged`.** On Linux, Horizon runs
  a `BackgroundWork` service thread subscribed to `NameOwnerChanged` for
  `org.freedesktop.secrets`. When the Secret Service owner stops or changes,
  `CredentialWorkbench` increases its generation, clears cached timestamps,
  and polls all tracked store items on its worker thread. This update runs
  even when Settings is closed and before any session allocation.
- **Interface parity across UI, MCP and CLI.** Settings, the
  `browser_credentials` MCP tool (`status` and `unlock`), and
  `horizon browser-credentials` (`status` and `unlock`) share
  `CredentialWorkbench` and `crates/horizon-core/src/browser/manifest/credentials.rs`.
  Host `status` and post-unlock probe steps wait only on
  `CredentialWorkbench::is_probing()` (store open or in-flight probes) and keep
  `is_busy()` for UI repaint scheduling, so `status` answers at once with
  `unlock_in_progress: true` while an unlock prompt is open. When no Horizon
  window runs, `horizon browser-credentials` reads the settings store without
  writes (`Config::read`) and talks to the platform store directly.
- **Limits.** Horizon never accepts, caches or returns a Secret Service
  password. The system prompt is the only password input. When no session
  D-Bus exists, the watcher thread stops quietly without UI repaints.

## Verification

Run the automated checks on Linux or macOS with the Rust toolchain and
`cargo nextest`. They use a loopback `WebDriver` stub or fake credential stores
and need no provider account or secret.

```bash
cargo nextest run -p horizon-ui -- remote_create_timeout
cargo nextest run -p horizon-ui -- unpublished_startup_manifest_preserves_admitted_requester
cargo nextest run -p horizon-ui -- ready_remote_panel_shows_in_use_until_shutdown_clears_panel_availability
cargo nextest run -p horizon-ui -- settings::remote_recovery::tests
cargo nextest run -p horizon-core -- remote_browser_credential
cargo nextest run -p horizon-core -- manifest::credentials
cargo nextest run -p horizon-ui -- browser_credentials_requests
cargo nextest run -p horizon-ui -- browser_remote_credentials
cargo nextest run -p horizon-ui -- settings::tests::remote
cargo nextest run -p horizon-ui -- mcp::credentials_dispatch
```

Run the private Secret Service bus check on Linux with `dbus-run-session`,
`gnome-keyring-daemon` and `gdbus`:

```bash
./scripts/browser-smoke/credentials.sh
```

| ID | Input and expected result | Check |
|---|---|---|
| RBS-CT-01 | The create deadline expires before the provider answers, and the provider timeout then expires without a session ID. `browser_create` reports `remote_allocation_pending` with the safe `reference`, `browser_list` shows no panel, and `browser_remote_allocations` changes from `pending` (with no panel-close prompt) to `identity_unavailable` while the hold stays active and `POST /session` runs once. | `remote_create_timeout_closes_panel_reports_safe_reference_and_transitions_pending_to_identity_unavailable` and [RCT-01](../testing/procedures/remote-create-timeout.md#51-rct-01-delayed-allocation-past-create-and-provider-timeouts) |
| RBS-CT-02 | A late `200 OK` session answer arrives after a create timeout, and the provider accepts `DELETE /session/{id}`. The driver deletes that exact session once without a second `POST /session`, sets the record to `released`, and frees the slot lease and local hold. | `remote_create_timeout_with_late_session_response_releases_exact_session_and_frees_lease` and [RCT-02](../testing/procedures/remote-create-timeout.md#52-rct-02-late-session-answer-released-at-once) |
| RBS-CT-03 | A late session answer arrives after a create timeout and the provider refuses `DELETE /session/{id}`, or a create expires before panel launch or after initial manifest write. A pre-launch timeout drops the lease and sends no `POST /session`; an unpublished startup manifest keeps the admitted requester scope; a refused delete stays `unresolved` and keeps the hold until exact reconciliation proves session absence. | `remote_create_timeout_with_late_session_and_refused_delete_keeps_hold_until_exact_reconcile`, `prelaunch_slot_lease_timeout_drops_lease_and_records_no_hold`, `unpublished_startup_manifest_preserves_admitted_requester_on_timeout_and_publish_expiry`, and [RCT-03](../testing/procedures/remote-create-timeout.md#53-rct-03-refused-delete-and-boundary-timeouts) |
| RBS-CT-04 | A remote panel starts, becomes controllable, and then closes or stops, while **Settings** shows **REMOTE ALLOCATIONS**. The status is `pending` before publication, `in_use` while the panel is live, and `pending` when the panel closes; **Reconcile** stays disabled for `pending` and `in_use` and becomes enabled for `unresolved`. | `ready_remote_panel_shows_in_use_until_shutdown_clears_panel_availability`, `remote_recovery_card_disables_reconcile_while_pending_or_in_use_and_omits_close_prompt`, and [RCT-04](../testing/procedures/remote-create-timeout.md#54-rct-04-panel-close-prompt-and-settings-card) |
| CRED-1 | A locked store refuses `browser_create` with the collection name and unlock actions, and create succeeds after unlock. | `app::browser_remote_credentials::tests::locked_store_refuses_with_collection_and_unlock_hint_then_succeeds_after_unlock` |
| CRED-2 | A `NameOwnerChanged` event on `org.freedesktop.secrets` updates readiness to `locked` immediately without an allocation attempt. | `remote_browser_credential::tests::relock::service_owner_change_reprobes_immediately_without_waiting_for_ttl` and `remote_browser_credential::tests::native_keyring::daemon_restart_relocked_updates_readiness_via_name_owner_changed` |
| CRED-3 | `Unlock`, `Prompt("")`, `Completed`, `Dismissed` and timeout `Prompt.Dismiss()` share one D-Bus connection. | `remote_browser_credential::tests::native_keyring::unlock_and_prompt_share_one_dbus_connection_for_accept_dismiss_and_timeout` |
| CRED-4 | Settings shows **Locked**, names the `login` collection, unlocks on click without UI-thread waits, and clears stale notices on relock. | `app::settings::tests::remote::locked_os_store_shows_unlock_control_fits_narrow_layout_and_recovers_readiness_on_click` and `app::browser_credentials_requests::tests::a_waiting_unlock_prompt_never_stalls_the_ui_frame_that_drains_it` |
| CRED-5 | Dismissed prompts, timeouts, unsupported platforms, corrupt offline settings and live isolated-desktop smoke follow the contract. | [`docs/testing/procedures/remote-browser-credential-unlock.md`](../testing/procedures/remote-browser-credential-unlock.md) |
| CRED-6 | A `browser_credentials` `status` request while an unlock prompt is open answers at once with `unlock_in_progress: true` instead of waiting for the prompt or request deadline. | `app::browser_credentials_requests::tests::status_answers_immediately_with_unlock_in_progress_while_prompt_waits` |
