# ADR: Consolidate `horizon-core` sync integration tests into one binary

- **Status:** Accepted
- **Date:** 2026-12-21

## Context

`crates/horizon-core/tests/` accumulated 24 separate `sync_*.rs` integration
test binaries. Cargo compiles and links every top-level file under `tests/` as
an independent test executable against `horizon-core`, `horizon-hub`,
`horizon-sync-protocol`, and their transitive dependencies.

In CI (`libs` shard on Linux and macOS) and during local full-workspace test
runs, compiling and linking 24 separate binaries adds repeated codegen and link
work and inflates the `target/debug/deps` build cache.

## Decision

Consolidate the `sync_*.rs` integration tests in `crates/horizon-core/tests/`
into a single directory-based Cargo integration test target at
`crates/horizon-core/tests/sync/main.rs`, with each former `sync_<name>.rs`
file moved to `crates/horizon-core/tests/sync/<name>.rs` and registered as
`mod <name>;` in `crates/horizon-core/tests/sync/main.rs`.

Rules and conventions:

- Keep each consolidated suite in its own module file under
  `crates/horizon-core/tests/sync/` so test names stay scoped by module
  (for example `board_actions::*`, `browser::*`, `discovery::*`).
- Gate Unix-only suites on the `mod <name>;` declaration in
  `crates/horizon-core/tests/sync/main.rs` with `#[cfg(unix)]` instead of
  crate-level `#![cfg(unix)]` inside submodule files.
- Keep `scripts/test-focus.py` aware of directory-based integration test
  targets (`tests/<target>/main.rs`): editing `tests/<target>/main.rs` or a
  non-Rust fixture under `tests/<target>/` selects `--test <target>`, editing
  a submodule file selects `--test <target>` filtered to that module path, and
  editing a helper directory without `main.rs` (such as `tests/common/mod.rs`
  or `tests/support/mod.rs`) still selects `--tests`.
- Migrate the existing `sync_*.rs` files in serial PRs that respect the
  repository pull-request size thresholds (at most 10 source or test files per
  PR).

Limits and consequences:

- Commands that previously passed `--test sync_<name>` now target `--test sync`
  with a module filter (for example `cargo nextest run -p horizon-core --test sync -E 'test(browser::)'`
  or `cargo test -p horizon-core --test sync browser::`).
- `cargo nextest run` still schedules every test function across the worker
  pool in parallel; consolidating binaries reduces compile/link units and cache
  footprint without serializing test execution.

## Verification

Run the following checks on Linux or macOS.

| ID | Case and expected result | Command |
|---|---|---|
| SIT-1 | Normal case (consolidated binary builds and passes): All consolidated modules under `crates/horizon-core/tests/sync/` compile with `-D warnings` and pass. | `RUSTFLAGS="-D warnings" cargo nextest run -p horizon-core --test sync` |
| SIT-2 | Normal case (focused test selection for directory-based integration targets): `scripts/test-focus.py` maps `tests/sync/main.rs` to `--test sync`, `tests/sync/<mod>.rs` to `--test sync` with `<mod>::`, nested submodules to their full module path, and helper directories without `main.rs` to `--tests`. | `python3 -B scripts/test_test_focus.py -v` |
| SIT-3 | Boundary case (Unix-only gating and Clippy strictness): `#[cfg(unix)]` modules (including `conversation`, `conversation_qualification`, `dead_link_probe`, `echo_latency_profile`, `input_latency`, and `model_switch_input_hold`) compile cleanly under blocking Clippy with `trace-profiling` enabled and zero warnings. | `cargo clippy -p horizon-core --test sync --features trace-profiling -- -D warnings` |
| SIT-4 | Normal case (module-scoped execution): Individual consolidated suites run via nextest module filter without compiling separate binaries. | `RUSTFLAGS="-D warnings" cargo nextest run -p horizon-core --test sync -E 'test(conversation_files::) \| test(network_proxy::) \| test(repo_clone_client::)'` |
