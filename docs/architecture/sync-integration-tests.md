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
- All 24 former `sync_*.rs` integration test binaries now live under
  `crates/horizon-core/tests/sync/main.rs` (including nested submodule trees
  `home_service/` and `subscriber_e2e/`). No top-level `sync_*.rs` binaries
  remain in `crates/horizon-core/tests/`.
- This rule is for integration tests. The unit tests of a hub module stay with
  the module. When a file with its inline tests has more than about 600 lines,
  the tests move to `<module>/tests.rs`, as in
  `crates/horizon-hub/src/conversation/outbound/tests.rs`. The test names do not
  change, because the module path is the same.
- A test that needs an address without a listener uses `127.0.0.1:1`. A test
  listener binds port 0, and the system never gives it port 1. The system
  refuses each connection to port 1 immediately. Do not bind a listener, drop it
  and use its port: another test process can take the port immediately. Do not
  use a bound socket that does not listen: on macOS, a connection to it ends
  only at the time limit. This rule is also for unit tests.
- A test that starts a home again at the same address does not use a port that
  the system selected. While the home is stopped, the system can give that port
  to another test. The restart then fails, or the away device finds a wrong home.
  The restart fixture (`start_paging_home`) selects a port from 20000 to 29999,
  because Linux and macOS select from higher ports by default. The process number
  and a counter give each home a different first port. If a program uses that
  port, the fixture tries another one. It is 6181 numbers away, because the next
  number is the first port of a test process that can run at the same time.
  Each of the first 12 ports that it tries after a busy port is at least 552
  numbers away from the first one. Thus two processes with nearer numbers do not
  get the same port in these tries.
  An exclusive lock on a file in `horizon-test-home-ports`, in the temporary
  directory of the system, reserves the port until the test process ends. A
  process that finds a locked port takes the next one. Without the lock, the home
  of another test can take the port while the home is stopped. The restart then
  fails. If the link of the away device stays, the device connects to that wrong
  home, gets the answer of a removed device (`401`), and does not connect again.
  The lock protects only against tests that use this fixture and the same
  temporary directory. A computer with a changed port range, where the system
  also selects from 20000 to 29999, does not have the protection against other
  programs.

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
| SIT-3 | Boundary case (Unix-only gating and Clippy strictness): All `#[cfg(unix)]` modules (`conversation`, `conversation_qualification`, `dead_link_probe`, `echo_latency_profile`, `ended_program_input`, `home_input_hold`, `home_service`, `input_latency`, `model_switch_input_hold`, `netem_qualification`, `publisher_pty`, `simulated_link`, and `subscriber_e2e`) compile cleanly under blocking Clippy with `trace-profiling` enabled and zero warnings. | `cargo clippy -p horizon-core --test sync --features trace-profiling -- -D warnings` |
| SIT-4 | Normal case (module-scoped execution and nested submodules): Individual consolidated suites and nested submodule trees (`home_service::settings::*`, `subscriber_e2e::input_status::*`) run via nextest module filter without compiling separate binaries. | `RUSTFLAGS="-D warnings" cargo nextest run -p horizon-core --test sync -E 'test(home_service::settings::) \| test(subscriber_e2e::input_status::) \| test(panel_file::)'` |
| SIT-5 | Normal case (netem qualification script): `scripts/qualify-sync-netem.sh --dry-run` emits `--test sync netem_qualification::external_hub_netem_qualification_harness` rather than a retired `--test sync_netem_qualification` target. | `bash scripts/qualify-sync-netem.sh --dry-run \| grep -F -- '--test sync netem_qualification::external_hub_netem_qualification_harness'` |
| SIT-6 | Boundary case (unit tests in a file of their own): The tests of the hub's conversation queue run under the same names as before the move. | `cargo nextest run -p horizon-hub -E 'test(conversation::outbound::tests::)'` |
| SIT-7 | Boundary case (an address without a listener): The simulated link connects to the first address that accepts, and a list with only the closed address `127.0.0.1:1` gives an error. The home probe finds no home at that address. | `cargo nextest run -p horizon-core -E 'test(simulated_path_targets_the_first_reachable_address) \| test(probe_home_endpoint_distinguishes_valid_hubs)'` |
| SIT-8 | Normal case (a home starts again at the same address): All restart tests pass. | `cargo nextest run -p horizon-ui -E 'test(conversation_paging_matrix_tests::restart::)'` |
| SIT-9 | Boundary case (many restarts at the same time): Run 48 copies of the test program at the same time, until each of the two tests ran 1200 times. No run fails. | `<test program> --exact <full name of a test in restart::late>` |
| SIT-10 | Boundary case (ports in use): While another program listens on each second port from 20000 to 29999, all restart tests pass in 25 runs. With a step of 1 in `next_candidate`, most runs fail. | the command of SIT-8 |
| SIT-11 | Boundary case (the port of a stopped home): Run 60 copies of the test program at the same time, until the tests in `restart::send_during_return` ran 900 times. No run fails. Without the lock in `next_home_port`, about 12 runs fail with `AddrInUse`, or because the return does not start. | `<test program> restart::send_during_return` |
