---
applyTo: "crates/horizon-core/src/browser/remote_usage.rs,crates/horizon-core/src/browser/remote_usage/**,crates/horizon-core/src/browser/manifest/testing.rs,crates/horizon-ui/src/mcp/test_dispatch.rs,crates/horizon-ui/src/app/browser_provider_usage/testing.rs,crates/horizon-core/src/remote_browser_credential/workbench.rs,crates/horizon-core/src/remote_browser_credential/workbench/test_access.rs"
---

# Test access and capacity

The explicit test capability check is read-only. Its result describes the host where it ran.
A client must discard it on a change of host, account or credential generation.

## Inputs and guarantees

- Provider names and target definitions are data. Only a configured web
  profile for the supported adapter and a trusted hub origin can delegate its
  authorization to the fixed web plan URL. A generic grid cannot do this.
- An app check uses the existing mobile pair on that host. It cannot infer
  app permission from a web profile. A non-default mobile service override
  disables this check. It never sets the request destination.
- The two plan URLs are constants. The shared transport sends one GET with
  no redirects. Its timeout is ten seconds. It reads at most 64 KiB.
  Only numeric counts or a fixed failure cross the boundary. Device names,
  URLs, error bodies and authorization headers do not enter the public plan result.
- Host credential snapshots are bound to their origin and stored in
  zeroizing buffers. The capability check uses the bounded usage worker
  pool for keyring lookups and network requests. A late or unavailable answer cannot turn
  the other product into a success. The agent cannot name a secret or a URL.
- A configured provider name is a display alias. It must not be used as an
  executable command, terminal input or part of a URL.
- Credential resolution errors from `browser_provider_usage`,
  `browser_provider_devices`, and `browser_create` carry only public lookup
  metadata: the configured reference name, store kind (`Horizon host session
  store`, `OS credential store` with slot name, `environment variable` name, or
  unbound), and typed failure reason. When a separate BrowserStack profile fails
  credential lookup while `horizon-web-tests` is active and readable, usage and
  catalog errors may note `horizon-web-tests` as a diagnostic hint, but never
  fall back to or transmit `horizon-web-tests` credentials on behalf of another
  profile. No secret value ever enters an error message or UI label.

## App account handoff

The mobile pair can also leave this module as a process-local
`ProviderAuthorization` from `app_account`. Only the
[mobile launch worker](mobile-build.md#launch-worker) may use it, on
the fixed app plan, device list, upload, session creation, element
lookup, visibility, session deletion and session status routes. The
host may keep an opaque upload handle for approved reuse. No authorization,
app handle or session ID enters the agent or user report. A web profile
cannot supply this authorization.

The worker performs the read-only device and plan checks directly.
In particular, `app_capacity` runs synchronously on the thread calling
`Account::run`. That caller supplies a background worker outside the
usage pool and keeps the operation off the UI thread. Upload and a
billable session require a separate user decision for the exact check.
Discovering devices or reading the plan grants neither permission.

## Project requests

An `app_test` or `horizon app-test` request is untrusted. Decode only
the four project actions. A proposal gives an exact phone, platform and
accessibility ID. Neither interface accepts a decision or a raw driver
command. No agent operation alone can transfer a file or open a session.
Use the connected host's decision UI. The external command runs with
the caller's local user privileges on that host.

The same private queue can request a project inspection, a phone list,
a proposal or status. These calls have no path, key, upload control or
approval field. The host resolves the live actor again, requires an
eligible local workspace and checks the account and project before any
decision. An external caller cannot fall back to the first workspace.
See the [app boundary](mobile-build.md) for user decisions and evidence.

## Capacity requests

- The command and tool accept no arguments. The injected actor is bound to
  one live host. External clients require a single host. A local external
  caller looking at a home must check from the home instead.
- Queue files are untrusted. Check identity, destination, request id and
  deadline before use. Validate the actor again and discard results on a
  board or credential change. No request specifies a file path, service
  address, account or credential. Requests only share an in-flight check on
  the same host. Fixed instructions come from the client.
- The private runtime directory and the OS account form the local boundary.
  Sharing that account with an untrusted process is not isolation. Cancellation
  withdraws waiting requests. A check that already started can finish.

## Product access

- Session values are process-local. Only the two approved products can
  consume a pair. The app pair cannot appear in the web profile. Connecting
  the two together is an explicit choice. No new environment variable,
  launch argument, terminal text or persistent credential is created.
- Only the exact managed web profile is reusable. Reject a name collision
  or a shared session reference. Drop an active web grant when applying a
  configuration that removes or changes the profile or shares a binding.
  Leave unrelated sessions and pre-existing accounts intact.
- Withdrawal and clearing the session invalidate later checks. They cannot
  take back a request that has already gone to a provider. The standalone
  mobile script continues to use its own environment.
- Only an explicit Full approval for a home pair can survive restart.
  Bind it to that node, product and the exact saved names and versions.
  Recheck the fixed web profile before restoring it. Never recreate the
  profile on startup. A temporary replacement or withdrawal must clear
  the selected references durably. A stale write cannot undo a withdrawal.
  Preparation alone cannot create a durable grant. Check the live call
  and credential generation after preparation and before the worker
  commits. Never restore an approval that the home refused.
  Local session clearing does not remove a stored approval. Use
  **Disconnect** to withdraw access across restarts.

## Limits

A plan response cannot prove entitlement to a particular device, verify an
app build or authorize a paid run. The operating system controls access to the
host process environment. This check creates no new environment variables.
There is no background polling or check at application startup.
