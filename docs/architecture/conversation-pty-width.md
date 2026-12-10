# Fixed PTY width for Conversation view

- **Status:** Accepted (2026-12-10). Rolls out in three serial pull requests
  behind `features.conversation_pty_width` (default `follow_panel`).
- **Scope:** `crates/horizon-core/src/config/features.rs`,
  `crates/horizon-core/src/terminal/resize.rs`,
  `crates/horizon-core/src/panel/`, and follow-up UI wiring in
  `crates/horizon-ui/`.
- **Related:** [Conversation view of an agent panel](conversation-view.md),
  [Conversation contract](conversation-contract.md) (`CONV-45` to `CONV-47`).

## Problem

Agent programs wrap output to the PTY width with hard line breaks. They also
repaint the screen from scrollback when the PTY gets `SIGWINCH`.

In a narrow panel of 62 columns or fewer, hard line breaks split start banners,
cards, tables, and option labels across rows. A live resize sends `SIGWINCH`,
which triggers a redraw and creates duplicate history in Conversation view.

Conversation view lays out text on its own and does not paint the raw grid.
While a panel shows Conversation view, its PTY does not need a narrow width.

## Decision

Horizon uses fixed minimum PTY dimensions with scaled Terminal view (Option A).
An agent panel that entered Conversation view keeps a PTY grid of at least 120
columns and 30 rows, regardless of panel size.

A switch between Conversation view and Terminal view sends no PTY resize. In
Terminal view, a narrow panel scales the wide grid down to fit the width, down
to a minimum scale of `0.50`. Below `0.50`, the grid keeps that scale and shows
a horizontal scrollbar.

Horizon rejected Option B (resize the PTY to the panel size on a switch to
Terminal view). Option B triggers `SIGWINCH` and agent redraws on every switch
in a narrow panel. No Option B enum variant or code exists in Horizon.

### Single policy and precedence order

One pure function in `crates/horizon-core/src/terminal/resize.rs` decides every
target PTY grid size: `resolve_pty_grid_size(panel_cells, policy)`.

The function uses two named constants:

- `CONVERSATION_MIN_PTY_COLS = 120`: gives agent programs room for banners,
  tables, diffs, and prompts without narrow hard wraps.
- `CONVERSATION_MIN_PTY_ROWS = 30`: gives interactive overlays room without
  truncation and stops height drags inside the floor from sending `SIGWINCH`.

The function applies a strict precedence order from highest to lowest:

1. `mirror_dimensions`: live grid dimensions of a mirrored panel on an away
   device. Away panels follow the home grid and never resize locally.
2. `locked_dimensions`: current grid dimensions while a remote
   Fit-to-This-Device lease locks local resize (`resize_locked`).
3. Local policy (`features.conversation_pty_width`):
   - `follow_panel` (default): returns the clamped panel size.
   - `fixed`: when `features.conversation_view` is on, the panel has a
     conversation reader, and the panel is in or entered Conversation view,
     returns `max(panel_rows, 30)` by `max(panel_cols, 120)`. Otherwise returns
     the clamped panel size.

Every returned dimension clamps to at least 1 row and 2 columns.

### Single conversation entry latch

One method on `Panel` owns `conversation_view_entered`:
`latch_conversation_view_entry`. It sets the flag to `true` whenever
`effective_view(conversation_view_enabled)` returns `Conversation`. Once set to
`true`, the latch never clears to `false` for the life of the panel.

`Panel::pty_size_policy` takes `&mut self` and calls the latch whenever a
caller reads the policy. `Panel::set_view` calls the latch before and after a
view change, so a switch from or to `Conversation` sets the flag.
`Panel::toggle_view` delegates to `Panel::set_view`, so every view path uses
the same latch. When `features.conversation_view` is off or the panel has no
conversation reader, `effective_view` returns `Terminal` and the latch stays
`false`.

### Setting and store compatibility

`features.conversation_pty_width` is a two-value enum (`follow_panel` or
`fixed`) with `#[serde(default)]` set to `follow_panel`. An existing settings
store without the key loads as `follow_panel` with no store version bump.

When the third pull request changes the default to `fixed`, it will bump the
settings store version and add a one-time migration, as in `#2467`.

### Zero redundant PTY resizes

After the first PTY resize, `Terminal::resize_immediately` sends zero
`Msg::Resize` updates when rows, columns, and cell size match and no debounced
resize waits. Narrow drags inside 40 to 119 columns therefore send zero
`SIGWINCH` signals.

`apply_panel_start` clears conversation generation tracking when it swaps in a
live terminal, because a fresh terminal starts at generation 0 and can match
the placeholder terminal's last submitted generation.

## Rollout plan

The work lands as three serial pull requests:

1. **Pull request 1 (core policy and setting):** adds
   `ConversationPtyWidthMode` (`follow_panel` default, `fixed`),
   `CONVERSATION_MIN_PTY_COLS`, `CONVERSATION_MIN_PTY_ROWS`,
   `TerminalGridSize`, `PtySizePolicy`, `resolve_pty_grid_size`,
   `Panel::conversation_view_entered`, `Panel::pty_size_policy`, the
   zero-resize fix in `Terminal::resize_immediately`, and the terminal-swap
   generation reset. No UI caller uses the policy yet.
2. **Pull request 2 (panel lifecycle wiring):** routes UI and headless panel
   resize, spawn, restore, detached window, and fullscreen paths through
   `resolve_pty_grid_size`, and adds the Settings control. The default stays
   `follow_panel`.
3. **Pull request 3 (scaled Terminal view and default flip):** adds scaled
   Terminal view down to `0.50`, horizontal scroll, cursor follow, and
   short-panel overflow support, then flips the default to `fixed` with a store
   migration.

### What stays off until the third pull request

Until pull request 3 merges, `features.conversation_pty_width` stays
`follow_panel` by default. Existing users see no behavior change in pull
requests 1 and 2.

## Stated limits

- **Panel never opened in Conversation view:** a panel that starts in Terminal
  view and never opens Conversation view keeps `conversation_view_entered` set
  to `false` and follows the panel size.
- **Entry latch across a restart:** Horizon does not save
  `conversation_view_entered` in `RuntimeState`. A panel restored with
  `view: None` or `view: Some(Conversation)` opens in Conversation view and
  latches the floor. A panel restored with `view: Some(Terminal)` starts with
  the latch set to `false` and follows the panel size until the person opens
  Conversation view. This applies even if the panel showed Conversation view
  before the restart.
- **Non-agent panels:** shell, SSH, and command panels have no conversation
  reader and always follow the panel size.
- **Panels wider or taller than the floor:** above 120 columns or 30 rows, the
  PTY grows to match the panel and shrinks back to the floor when the panel
  shrinks.
- **Narrow Terminal view readability:** below 60 columns, scale stops at `0.50`
  and the person scrolls horizontally (added in pull request 3).
- **Very short panels:** a panel shorter than 30 scaled rows needs vertical
  viewport scroll in Terminal view (added in pull request 3).
