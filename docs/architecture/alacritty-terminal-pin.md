# ADR: Pin `alacritty_terminal` to upstream commit `5421470`

- **Status:** Accepted
- **Date:** 2026-12-02
- **Tracking issue:** [#2010](https://github.com/peters/horizon/issues/2010)

## Context

`alacritty_terminal` `0.26.0` (released 2026-04-06) panics when a terminal receives more than 4096 Kitty keyboard mode pushes (`CSI > <flags> u`). In `alacritty_terminal/src/term/mod.rs`, `push_keyboard_mode` checks `self.keyboard_mode_stack.len() >= KEYBOARD_MODE_STACK_MAX_DEPTH` (4096) and then removes from `self.title_stack` instead of `self.keyboard_mode_stack`:

```rust
if self.keyboard_mode_stack.len() >= KEYBOARD_MODE_STACK_MAX_DEPTH {
    let removed = self.title_stack.remove(0);
```

When `title_stack` is empty, the 4097th push panics with `removal index (is 0) should be < len (is 0)`, terminating either the PTY event loop thread or `Terminal::spawn` during saved-transcript replay (`replay_terminal_bytes`).

Upstream fixed this defect in `alacritty/alacritty` commit [`542147067dd016fc5f49120ef0ba605a98a4e3a7`](https://github.com/alacritty/alacritty/commit/542147067dd016fc5f49120ef0ba605a98a4e3a7) on 2026-10-16 (closing `alacritty#9071`), changing `self.title_stack.remove(0)` to `self.keyboard_mode_stack.remove(0)`. As of 2026-12-02, `0.26.0` remains the latest published release on crates.io and `v0.17.0` remains the latest upstream tag.

## Decision

Pin the workspace `alacritty_terminal` dependency in `Cargo.toml` to the exact upstream git revision containing the fix:

```toml
alacritty_terminal = { git = "https://github.com/alacritty/alacritty.git", rev = "542147067dd016fc5f49120ef0ba605a98a4e3a7" }
```

Locking to a full 40-character commit SHA keeps builds reproducible and avoids pulling unreviewed upstream commits.

## Removal criteria

Remove the git pin and switch back to a crates.io version constraint as soon as any release of `alacritty_terminal` strictly newer than `0.26.0` (for example `0.26.1` or `0.27.0`) is published on crates.io containing commit `542147067dd016fc5f49120ef0ba605a98a4e3a7`. Keep the 8200-push replay regression tests in `crates/horizon-core/src/terminal/replay.rs` after removing the pin.
