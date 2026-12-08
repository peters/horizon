---
procedure: headless-home-loop
feature: Windowless home run loop (SYNC-51)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Windowless home run loop test procedure

## 1. Purpose

This procedure makes sure that `HeadlessHomeRunner`, `run_headless_home_loop`,
and `horizon home` operate `HorizonApp` and `SyncHomeService` with no display
server (`SYNC-51`). It examines session bootstrap, PTY event reads, agent
attention, `machine` MCP queues, `SyncNodeCatalog` publication, pairing code
generation, away device pairing and revocation, user service file generation,
idle `Condvar` waits, and bounded `RuntimeState` saves.

## 2. Applicability

- Candidate: a source build that includes `crates/horizon-ui/src/app/headless.rs`
  and `crates/horizon-ui/src/home_cli/`.
- Platforms: Linux and macOS.
- This procedure does not test network quality over an external relay.

## 3. Equipment and preconditions

- Rust stable 1.95 or newer and the system libraries in `AGENTS.md`.
- A clean checkout of the repository.

## 4. Setup

1. Open a shell in the repository root.

   Result: `Cargo.toml` is in the current directory.

## 5. Tasks

### 5.1 HL-01 — Run the windowless loop tests with no display variables

1. Run the headless module tests with `DISPLAY` and `WAYLAND_DISPLAY` unset.

   ```sh
   env -u DISPLAY -u WAYLAND_DISPLAY cargo test -p horizon-ui app::headless::tests -- --nocapture
   ```

   Result: All tests in `app::headless::tests` pass.

### 5.2 HL-02 — Examine `undrawn` parity

1. Run the `undrawn` logic pass tests to make sure hidden-window behavior did
   not regress.

   ```sh
   cargo test -p horizon-ui app::undrawn::tests
   ```

   Result: All tests in `app::undrawn::tests` pass.

### 5.3 HL-03 — Run the `horizon home` CLI, IPC, and user service tests

1. Run the `home_cli` unit and end-to-end daemon tests with `DISPLAY` and
   `WAYLAND_DISPLAY` unset.

   ```sh
   env -u DISPLAY -u WAYLAND_DISPLAY cargo test -p horizon-ui home_cli -- --nocapture
   ```

   Result: All tests in `home_cli::tests` pass, such as `H4` output text,
   `systemd` and `launchd` file rules, control socket symlink refusal, live
   `SyncSubscriber` pairing, terminal echo, device revocation, and clean stop.

2. Run the `horizon home` binary integration test with `DISPLAY` and
   `WAYLAND_DISPLAY` unset.

   ```sh
   env -u DISPLAY -u WAYLAND_DISPLAY cargo test -p horizon-ui --test home_cli -- --nocapture
   ```

   Result: Two tests pass. Each home writes its own service file, and
   `horizon home stop` on one home keeps the second home in operation.

### 5.4 HL-04 — Examine strict Clippy on binary targets

1. Run strict Clippy on library, binary, and example targets.

   ```sh
   cargo clippy --workspace --lib --bins --examples -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
   ```

   Result: The command exits with status `0` and zero warnings.

## 6. Pass criteria

- `HL-01` passes with `DISPLAY` and `WAYLAND_DISPLAY` unset:
  - PTY output and `DSR` cursor queries settle into the `Terminal` grid.
  - `next_sync_catalog` exports the workspace, panel, `SyncTerminalHandle`, and
    `NeedsYou` attention state.
  - The idle loop runs one pass for each idle wait of `200 ms`: at most the time
    of the window divided by `200 ms`, plus 2.
  - `HeadlessStopHandle::stop` and `run_headless_home_loop` stop within `2 s`,
    save `RuntimeState`, and release both `LiveHostLease` and `SessionLease`.
- `HL-03` passes with `DISPLAY` and `WAYLAND_DISPLAY` unset:
  - `horizon home` prints the `H4` address, pairing code, pairing link, device
    state, and subcommands.
  - An away `SyncSubscriber` pairs with the printed pairing link, reads live
    terminal output, sends terminal input, shows as `Online` in `devices`, and
    disconnects at once when revoked.
  - `horizon home stop` stops the home within `5 s` and removes `ctl.sock`.
- `HL-02` and `HL-04` exit with status `0`.

## 7. Cleanup

1. Examine `git status` in the repository root.

   ```sh
   git status --short
   ```

   Result: Temporary test directories leave no files in the checkout.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
