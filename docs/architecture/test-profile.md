# ADR: Scope `[profile.test]` optimization to dependencies

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

In `#1812`, the workspace added `[profile.test] opt-level = 1` alongside
`opt-level = 3` for `ring` and `sha2` because unoptimized third-party
dependencies (such as `egui` layout passes, deflate and base64 over frame data,
and Ed25519/SHA-256 verification) slowed down test execution.

Setting `opt-level = 1` on `[profile.test]` applies to every workspace crate as
well as every dependency. Every edit to large workspace members (`horizon-ui`,
`horizon-core`, and the other crates) therefore pays LLVM optimization cost
during test compilation on developer machines and in CI, even though most of
the CPU-bound work lives in third-party dependencies that are built once and
cached.

## Decision

Scope `opt-level = 1` in `Cargo.toml` to third-party dependencies using
`[profile.test.package."*"]`, keep `[profile.test.package.horizon-conversation]`
at `opt-level = 1`, and keep `[profile.test.package.ring]` and
`[profile.test.package.sha2]` at `opt-level = 3`:

```toml
[profile.test.package."*"]
opt-level = 1

[profile.test.package.horizon-conversation]
opt-level = 1

[profile.test.package.ring]
opt-level = 3

[profile.test.package.sha2]
opt-level = 3
```

In Cargo's profile override model, `package."*"` matches all non-workspace
dependencies while leaving workspace members at the default `opt-level = 0`.
Specific package overrides (`horizon-conversation`, `ring`, `sha2`) take
precedence over both the default profile and `"*"`.

Why `horizon-conversation` keeps `opt-level = 1`:

- `horizon-conversation` is a small workspace crate whose SGR and differential
  stress tests (`reader_2000_lines_4096_distinct_sgr_cells_stays_bounded_in_time_and_memory`,
  `every_manifest_fixture_matches_full_build_line_by_line`) and downstream
  `horizon-core` conversation paging tests
  (`class_model_2400_interleaved_sequences_preserve_atomic_status_doc_and_generation`)
  are CPU-bound inside the crate itself. At `opt-level = 0`, those tests breach
  the SGR frame budget and the 60-second `libs` CI duration ceiling.
- Keeping `horizon-conversation` at `opt-level = 1` keeps those tests fast
  while leaving `horizon-ui`, `horizon-core`, and all other workspace crates at
  `opt-level = 0`.

Limits and consequences:

- Large workspace crates (`horizon-ui`, `horizon-core`, and the remaining
  workspace members) compile faster for test targets because LLVM skips
  optimization passes on workspace code.
- Third-party dependencies retain `opt-level = 1` (and `opt-level = 3` for
  cryptography), keeping CPU-bound dependency work fast and cached across
  incremental edits.
- Scope of the CI duration gate: `scripts/check-test-durations.py` (60-second
  ceiling) runs on the `libs` shard (`--workspace --exclude horizon-ui`), which
  uses `cargo nextest` libtest-json output. It does not cover `horizon-ui`.
  If a `libs` workspace crate ever breaches the 60-second ceiling, add a
  targeted `[profile.test.package.<crate>] opt-level = 1` override for that
  crate rather than re-enabling optimization across all workspace crates.
- `horizon-ui` runs in the `ui` shard via `cargo test --locked -p horizon-ui`
  (with `egui` kept at `opt-level = 1` via `package."*"`). Its own timing
  regression test (`virtualized_4096_block_document_paints_fast_after_warmup`)
  guards the 4,096-block frame budget under test-profile settings.

## Verification

Run the checks below on Linux or macOS.

| ID | Case and expected result | Command |
|---|---|---|
| TP-1 | Normal case (`libs` build): Cargo resolves the workspace manifest and profile overrides cleanly, and workspace tests pass with `horizon-conversation` and dependencies at `opt-level = 1` and other workspace crates at `opt-level = 0`. | `cargo nextest run --locked -p horizon-terminal -p horizon-conversation` |
| TP-2 | Normal case (`libs` CI duration gate): Every test in the `libs` shard completes within the 60-second ceiling (and any listed allowances in `scripts/test-duration-allowances.toml`) on both Linux and macOS CI runners. | `HORIZON_CI_SHARD=libs bash scripts/ci-cargo-test-shard.sh` |
| TP-3 | Failure / boundary case (`libs` duration gate): If a test exceeds the 60-second ceiling without an allowance, `scripts/check-test-durations.py` exits non-zero and prints an `::error::` diagnostic naming the offending test. | `python3 -B scripts/test_check_test_durations.py -v` |
| TP-4 | Normal case (`ui` shard and frame budget): The `horizon-ui` test suite passes at `opt-level = 0` (with `egui` at `opt-level = 1`), including `conversation_view::tests::virtualized_4096_block_document_paints_fast_after_warmup` staying under its 50 ms frame budget. | `HORIZON_CI_SHARD=ui bash scripts/ci-cargo-test-shard.sh` |
