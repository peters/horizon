# ADR: Scope `[profile.test]` optimization to dependencies

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

In `#1812`, the workspace added `[profile.test] opt-level = 1` alongside
`opt-level = 3` for `ring` and `sha2` because unoptimized third-party
dependencies (such as `egui` layout passes, deflate and base64 over frame data,
and Ed25519/SHA-256 verification) slowed down test execution.

Setting `opt-level = 1` on `[profile.test]` applies to every workspace crate as
well as every dependency. Every edit to `horizon-ui`, `horizon-core`, or
another workspace member therefore pays LLVM optimization cost during test
compilation on developer machines and in CI, even though the expensive CPU-bound
work lives in third-party dependencies that are built once and cached.

## Decision

Scope `opt-level = 1` in `Cargo.toml` to third-party dependencies using
`[profile.test.package."*"]`, and keep `[profile.test.package.ring]` and
`[profile.test.package.sha2]` at `opt-level = 3`:

```toml
[profile.test.package."*"]
opt-level = 1

[profile.test.package.ring]
opt-level = 3

[profile.test.package.sha2]
opt-level = 3
```

In Cargo's profile override model, `package."*"` matches all non-workspace
dependencies while leaving workspace members at the default `opt-level = 0`.
Specific package overrides (`ring`, `sha2`) take precedence over `"*"`.

Limits and consequences:

- Workspace crates compile faster for test targets because LLVM skips
  optimization passes on workspace code.
- Third-party dependencies retain `opt-level = 1` (and `opt-level = 3` for
  cryptography), keeping CPU-bound dependency work fast and cached across
  incremental edits.
- If a specific workspace crate ever contains CPU-bound test code that breaches
  the 60-second CI duration ceiling enforced by `scripts/check-test-durations.py`,
  add a targeted `[profile.test.package.<crate>] opt-level = 1` override for
  that crate rather than re-enabling optimization across all workspace crates.

## Verification

Run the checks below on Linux or macOS.

| ID | Case and expected result | Command |
|---|---|---|
| TP-1 | Normal case: Cargo resolves the workspace manifest and profile overrides cleanly, and the focused workspace library tests pass with workspace crates at `opt-level = 0` and dependencies at `opt-level = 1`. | `cargo nextest run --locked -p horizon-terminal` |
| TP-2 | Normal case (CI duration gate): Every test in the `libs` shard completes within the 60-second ceiling (and any listed allowances in `scripts/test-duration-allowances.toml`) on both Linux and macOS CI runners. | `HORIZON_CI_SHARD=libs bash scripts/ci-cargo-test-shard.sh` |
| TP-3 | Failure / boundary case: If a test exceeds the 60-second ceiling without an allowance, `scripts/check-test-durations.py` exits non-zero and prints an `::error::` diagnostic naming the offending test. | `python3 -B scripts/test_check_test_durations.py -v` |
