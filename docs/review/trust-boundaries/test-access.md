---
applyTo: "crates/horizon-core/src/browser/remote_usage.rs,crates/horizon-core/src/browser/remote_usage/**,crates/horizon-core/src/browser/manifest/testing.rs,crates/horizon-ui/src/mcp/test_dispatch.rs,crates/horizon-ui/src/app/browser_provider_usage/testing.rs,crates/horizon-core/src/remote_browser_credential/workbench.rs,crates/horizon-core/src/remote_browser_credential/workbench/test_access.rs"
---

# Test access and capacity

A check is explicit and read-only. The result describes the host where it ran.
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
  URLs, error bodies and authorization headers do not enter the result.
- Host credential snapshots are bound to their origin and stored in
  zeroizing buffers. Keyring lookups and all network requests use the
  existing bounded worker pool. A late or unavailable answer cannot turn
  the other product into a success. The agent cannot name a secret or a URL.
- A configured provider name is a display alias. It must not be used as an
  executable command, terminal input or part of a URL.

## Requests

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

## Temporary access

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

## Limits

A plan response cannot prove entitlement to a particular device, verify an
app build or authorize a paid run. The operating system controls access to the
host process environment. This check creates no new environment variables.
There is no background polling or check at application startup.
