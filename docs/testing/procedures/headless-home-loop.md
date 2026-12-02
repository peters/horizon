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

This procedure makes sure that `HeadlessHomeRunner` and `run_headless_home_loop`
operate `HorizonApp` with no display server. It examines session bootstrap, PTY
event reads, agent attention, `machine` MCP queues, `SyncNodeCatalog`
publication, idle `Condvar` waits, and bounded `RuntimeState` saves.

## 2. Applicability

- Candidate: a source build that includes `crates/horizon-ui/src/app/headless.rs`.
- Platforms: Linux and macOS.
- This procedure does not test the `horizon home` CLI subcommand or network
  quality over a remote hub.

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

   Result: All four tests in `app::headless::tests` pass.

### 5.2 HL-02 — Examine `undrawn` parity

1. Run the `undrawn` logic pass tests to make sure hidden-window behavior did
   not regress.

   ```sh
   cargo test -p horizon-ui app::undrawn::tests
   ```

   Result: All tests in `app::undrawn::tests` pass.

### 5.3 HL-03 — Examine strict Clippy on binary targets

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
  - The idle loop blocks on its `Condvar` instead of a busy loop.
  - `HeadlessStopHandle::stop` and `run_headless_home_loop` stop within `2 s`,
    save `RuntimeState`, and release both `LiveHostLease` and `SessionLease`.
- `HL-02` and `HL-03` exit with status `0`.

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
