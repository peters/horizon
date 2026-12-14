---
applyTo: "crates/horizon-core/src/mobile_build.rs,crates/horizon-core/src/mobile_build/**,scripts/verify-ios-test-build.py,scripts/test_ios_build_receipt.py"
---

# App build identity

The selected Git checkout, its profile and local packages are untrusted
input. Use a user-selected checkout under the caller's OS account. A
trusted selection includes the commit and the CI key pinned by that
commit. The party choosing a public key also chooses who can issue a
receipt. Do not select an untrusted branch as a trusted release source.

- Accept the bounded profile from the checked commit. Read only the
  supported package names under the fixed output directory. Walk it with
  directory handles, refuse links and special files and bound the read.
  Check the commit again. Do not invoke builds or project hooks.
- Inspect a private snapshot. Bound the ZIP directory and entry count
  and read limited metadata in memory. An invalid archive is a failed
  check. Never install, run, log or return app bytes to a tool client.
- The protected macOS verifier works on a private copy, validates paths
  and sizes before extraction, and checks the signed device app and
  expected identity. Run it in an isolated CI job on a trusted runner.
  The signing job and its receipt identity are outside Horizon. The
  home verifies the exact digest against the committed receipt key.
- The Android marker and iOS environment fields are build declarations.
  They do not prove which host a running app will contact. Neither a
  successful import nor a receipt proves that an app is safe or matches
  a clean source tree. Device compatibility is the provider's decision.
- This check cannot approve a transfer. Any uploader must require a
  separate user decision, recheck all fields for the same selected
  checkout and send the verified snapshot itself. Empty or stale
  evidence must never authorize a substitute package.

## Workspace decisions

Only the selected home's direct settings channel may send a review to a
Full subscriber. Validate the build, digest, device, ticket and evidence
before displaying the action. An inconsistent transfer or an unconfirmed
release cannot be a successful result. No encoded view can create a job.
It can only describe the proposal or result that the host already owns.

One host job can hold a user decision at a time. Never return the host
ticket to a tool. An approval must match the current ticket, project,
account generation, phase and decision lifetime. A change while running
requests cancellation. A lost worker cannot report a confirmed release.
Agents can neither acknowledge uncertain charges nor dismiss a warning.
Users sharing an OS account or Full home access share the host trust
boundary. The ticket prevents stale decisions. It does not authenticate
the operator by itself.

## Launch worker

The host must construct an approval from the user's action. A tool request
never decodes into an approval or a cached handle. A handle stays in host
memory and can expire sooner than its local one-hour limit. A host must
drop it when the owner, project or account changes.

The transport accepts only the app product account. Use the fixed HTTPS
API and driver origins with no redirects, proxy selection, arbitrary
targets, vendor scripts or provider URLs in tool output. Limit JSON replies
and restrict response IDs before inserting them into fixed paths. The
test name is fixed. The provider receives the package, device selection
and accessibility ID. It can retain app data and recordings under its own
policies. Do not send sensitive builds, selectors or production data.

An in-flight upload or start cannot be recalled. Cancellation prevents
subsequent work and still requests closure of a known session. A crash,
lost start response, unexpected session ID or unreachable status leaves
the outcome unknown. A timeout is not proof of release. Never retry
either chargeable request automatically or expose raw driver errors.
