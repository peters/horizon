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
