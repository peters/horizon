# Fixed PTY width for Conversation view

- **Status:** Accepted and enabled by default (2026-12-10, config version 18).
  Controlled by `features.conversation_pty_width` (default `fixed`) and the
  **Keep a wide terminal in agent panels** switch in **Settings > Agents**.
- **Scope:** `crates/horizon-core/src/config/features.rs`,
  `crates/horizon-core/src/config_migration.rs`,
  `crates/horizon-core/src/terminal/resize.rs`,
  `crates/horizon-core/src/panel/`, `crates/horizon-ui/src/terminal_widget/`,
  `crates/horizon-ui/src/input/mouse.rs`,
  `crates/horizon-ui/src/app/actions/interaction.rs`,
  `crates/horizon-ui/src/app/actions/search.rs`,
  `crates/horizon-ui/src/app/panels/`, `crates/horizon-ui/src/app/panel_starts.rs`,
  `crates/horizon-ui/src/app/settings/`, and
  `crates/horizon-ui/src/app/headless/grid_fit.rs`.
- **Related:** [Conversation view of an agent panel](conversation-view.md),
  [Conversation contract](conversation-contract.md) (`CONV-45` to `CONV-47`,
  `CONV-53` to `CONV-57`, `CONV-60`, `CONV-62`),
  [Settings store](settings-store.md),
  [Fixed PTY width test procedure](../testing/procedures/conversation-pty-width.md).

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
   - `fixed` (default): when `features.conversation_view` is on, the panel has a
     conversation reader, and the panel is in or entered Conversation view,
     returns `max(panel_rows, 30)` by `max(panel_cols, 120)`. Otherwise returns
     the clamped panel size.
   - `follow_panel`: returns the clamped panel size.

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

### Scaled Terminal view and horizontal scroll

One pure function in `crates/horizon-ui/src/terminal_widget/grid_viewport.rs`
computes every cell-to-pixel and pixel-to-cell map: `grid_viewport`. Rendering,
pointer hit-tests, mouse reports, selection, link clicks, IME placement, and
scrollbars all read the same `GridViewport` value.

For a fixed-width agent panel in Terminal view, Horizon calls `grid_viewport`
with `GridFit::FitWidthThenScroll { floor: 0.50 }`:

- **Width-only scale:** scale comes from the body width only, never from body
  height. Font size quantizes downward in `0.25 pt` steps from `13.0 pt` to
  `6.5 pt` (27 sizes total, all inside one egui glyph atlas). If measured cell
  width times column count exceeds body width, font size steps down by `0.25 pt`
  once without dropping below `6.5 pt`.
- **Whole-cell horizontal scroll:** below `0.50` scale (fewer than 60 panel
  columns for a 120-column PTY), font size stays at `6.5 pt`. The viewport shows
  `floor(body_width / cell_width)` whole columns (at least 1) and scrolls by
  whole-column offset `col0` in `0..=max_col0`.
- **Horizontal scrollbar:** when `max_col0 > 0`, the layout reserves 14 canvas
  points at the bottom of the body (10 pt track plus 4 pt gap) and stops the
  track short of the bottom-right resize grip by `scrollbar_bottom_clearance`.
  PTY sizing calls `terminal_viewport_size` with base cell metrics before the
  horizontal bar reserve, so toggling the bar sends zero `SIGWINCH` signals.
- **Scroll state ownership:** `TerminalScrollState` lives in
  `PanelRenderCaches::terminal_scroll_state` as a sibling of
  `terminal_grid_cache`, removed only on panel close, start, or restart.
  Terminal output removes `terminal_grid_cache` without resetting manual
  horizontal or vertical scroll offsets.

### Short-panel vertical viewport scroll and cursor follow

When a fixed-width panel is shorter than its scaled grid height (`visible.rows
< grid.rows`, `max_row0 = grid.rows - visible.rows > 0`), Horizon scrolls rows
through one combined vertical position `v` in `0..=history + max_row0`:

- **Single combined coordinate:** `v = 0` sits at the bottom of the live screen
  (`display_offset = 0`, `row0 = max_row0`). Positions `0..=max_row0` move
  `row0` across the live screen (`display_offset = 0`, `row0 = max_row0 - v`).
  Positions above `max_row0` hold `row0 = 0` and scroll into scrollback
  (`display_offset = v - max_row0`).
- **One vertical writer:** `crates/horizon-ui/src/terminal_widget/scroll_state.rs`
  owns every production scrollback and `row0` write (`scroll_rows`, `set_rows`,
  `reset_scrollback_for_input`, and `scroll_terminal_to_search_match`). A
  source guard forbids direct `set_scrollback` or `scroll_scrollback_by` calls
  in production UI files outside `scroll_state.rs`.
- **Vertical scrollbar and navigation:** the vertical scrollbar shows a thumb
  for `visible.rows` out of `history + grid.rows` over `0..=history + max_row0`.
  Wheel deltas, scrollbar drags, vertical selection autoscroll, keyboard scroll
  commands (with page size `visible.rows - 1`), and `panel_scroll_exhausted`
  all use the combined range. A search jump sets `v` to center the target row
  inside `visible.rows` and sets `v_follow = false`.
- **Vertical cursor follow:** `vertical_follow_step` reads `cursor.point.row`
  regardless of cursor visibility (`CursorShape::Hidden` included) on input and
  when `Terminal::content_generation()` changes. While `v_follow` is `true` and
  `display_offset == 0`, it moves `row0` by the smallest band move with margin
  `M = min(4, (visible.rows - 1) / 2)`. Manual vertical scroll sets `v_follow =
  false` while `v > max_row0` or while scrolled away from the band, so streamed
  output never pulls the view away. A key or paste returns to the live screen
  and restores `v_follow = true`; a manual scroll back to `v <= max_row0`
  also reattaches follow when the cursor sits inside the visible window.
- **Horizontal bar interplay:** when a panel is both narrower and shorter than
  its grid, `visible.rows` uses the body height left above the 14-point
  horizontal bar reserve while PTY size stays on base cell metrics with zero
  `SIGWINCH`.

### Input-armed horizontal cursor follow

Horizontal follow is a pure state transition (`follow_step` in
`crates/horizon-ui/src/terminal_widget/scroll_state.rs`) with no timer:

1. **Arm:** `h_armed` becomes `true` when the person writes a key or paste to
   the panel PTY, or on the first Terminal view frame with `max_col0 > 0` (new
   state, view switch, or panel narrowed below the floor). Local scroll commands
   and mouse reports do not arm follow.
2. **Sample:** while `h_armed` is `true` and either input armed this frame or
   `Terminal::content_generation()` changed, follow reads `cursor.point.column`
   regardless of cursor visibility (`CursorShape::Hidden` included) and applies
   a hysteresis band move with margin `M = min(4, (visible_cols - 1) / 2)`. When
   generation changed, follow sets `armed_saw_output` and requests one follow-up
   frame.
3. **Disarm:** on the first quiet frame where `h_armed && armed_saw_output` and
   `content_generation()` did not change, `h_armed` becomes `false` with zero
   further repaint requests.
4. **Output alone:** while disarmed, program output never moves `col0`, whether
   the cursor is shown or hidden.
5. **Manual scroll:** wheel scroll, horizontal scrollbar drag, or horizontal
   selection autoscroll sets `col0` and sets `h_armed = false`. The next key or
   paste arms follow again and returns the view to the caret.

### Wheel and trackpad routing

When `max_col0 > 0`:

- Mouse reporting on (no `Shift`): both wheel axes go to the program at the
  scrolled cell.
- Alternate screen with alternate scroll (no `Shift`): vertical wheel sends
  up/down arrows; native horizontal delta scrolls `col0`.
- `Shift` + wheel under mouse reporting or alternate scroll: vertical delta
  scrolls local scrollback; native horizontal delta scrolls `col0`.
- Plain Terminal view (no mouse reporting or alternate scroll): native
  horizontal delta scrolls `col0`; `Shift` + vertical-only delta scrolls `col0`;
  plain vertical delta scrolls scrollback; diagonal trackpad deltas move both
  axes.
- `panel_scroll_exhausted` checks horizontal limits (`col0 == 0` / `col0 ==
  max_col0`) alongside scrollback limits before chaining wheel input to the
  board.

### Setting, Settings control, and store compatibility

`features.conversation_pty_width` is a two-value enum (`fixed` or
`follow_panel`) with `#[serde(default)]` set to `fixed` at config version 18
(`CURRENT_CONFIG_VERSION = 18`).

- **Settings control:** **Settings > Agents** (card `LOCAL AGENTS`) shows a
  toggle switch titled **Keep a wide terminal in agent panels** directly under
  **Conversation view for agent panels** only when `features.conversation_view`
  is `true`. Search matches the keywords `wide terminal width columns scaled`
  only when `features.conversation_view` is `true`.
- **Runtime switch:** turning the switch off (`fixed -> follow_panel`) resizes
  each latched agent panel smaller than `120x30` once to match its panel cells
  and resets scaled scroll offsets. Turning it back on (`follow_panel -> fixed`)
  resizes each latched narrow panel once up to `120x30`. Panels at or above the
  floor receive zero resizes both ways. Turning `features.conversation_view` off
  hides the row and behaves like `fixed -> follow_panel`.
- **Store migration (`v17 -> v18`):** existing stores below config version 18
  are moved once to `fixed` because earlier builds wrote the old default
  `follow_panel` on save. An explicit `follow_panel` saved at version 18 or
  above stays `follow_panel` across reloads and restarts. Stores written by a
  newer config version (above 18) are not modified. The SQLite store stays at
  schema version 1.

### Zero redundant PTY resizes

After the first PTY resize, `Terminal::resize_immediately` sends zero
`Msg::Resize` updates when rows, columns, and cell size match and no debounced
resize waits. Narrow drags inside 40 to 119 columns therefore send zero
`SIGWINCH` signals.

`apply_panel_start` and `apply_panel_restart` clear conversation generation
tracking when they swap in a live terminal, because a fresh terminal starts at
generation 0 and can match the previous terminal's last submitted generation.

## Rollout plan

The work lands in serial pull requests:

1. **Core policy and setting (done):** adds `ConversationPtyWidthMode`
   (`follow_panel` default, `fixed`), `CONVERSATION_MIN_PTY_COLS`,
   `CONVERSATION_MIN_PTY_ROWS`, `TerminalGridSize`, `PtySizePolicy`,
   `resolve_pty_grid_size`, `Panel::conversation_view_entered`,
   `Panel::pty_size_policy`, the zero-resize fix in
   `Terminal::resize_immediately`, and the terminal-swap generation reset.
2. **Panel lifecycle wiring (done):** routes every UI and headless panel resize,
   spawn, restore, detached window, and fullscreen path through one helper
   module (`crates/horizon-ui/src/terminal_widget/pty_size.rs`) that calls
   `resolve_pty_grid_size`.
3. **Scaled Terminal view part A (`grid_viewport`, done):** routes every
   Terminal view cell-to-pixel and pixel-to-cell map through `grid_viewport`
   with `Exact` and `FitBoth` modes and a source guard (`CONV-55`).
4. **Scaled Terminal view part B (done):** adds
   `GridFit::FitWidthThenScroll { floor: 0.50 }`, width-only quantized scaling,
   whole-cell horizontal scroll, the horizontal scrollbar, input-armed
   horizontal follow, the horizontal wheel table, and horizontal selection
   autoscroll (`CONV-56`, `CONV-57`). Default stays `follow_panel`.
5. **Scaled Terminal view part C (done):** adds short-panel vertical viewport
   scroll, combined scrollback plus `row0` navigation, vertical cursor follow,
   and search row jumps (`CONV-60`; `CONV-47` moves to `Pass`).
6. **Settings control and default flip (done):** adds the **Settings > Agents**
   control (hidden when `features.conversation_view` is off), changes the
   default to `fixed`, and adds the `v17 -> v18` store migration (`CONV-62`).

## Stated limits

- **Tall narrow panel:** a tall, narrow panel shows the scaled grid at the top
  and empty space below it, because PTY rows follow the base cell so width drags
  never send `SIGWINCH`.
- **Small text at the floor:** text at `6.5 pt` on a 1x display is small.
  Conversation view is the primary view for a narrow agent panel.
- **Search jumps:** a search jump reveals the row, not the column.
- **Pointer reports:** mouse reports use whole cells only. Horizon does not emit
  SGR pixel-mode (1016) reports.
- **Pagers and hidden-cursor full-screen programs in a fixed agent panel:**
  pagers (`less`, `man`) park the cursor at the bottom left, so a key returns a
  horizontally scrolled view to column 0. Hidden-cursor programs (`htop`) never
  move without a key and move on a key only when the parked cell sits outside
  the band. Shell, SSH, and command panels use `Exact` mode and never scroll
  horizontally.
- **Panel never opened in Conversation view:** a panel that starts in Terminal
  view and never opens Conversation view keeps `conversation_view_entered` set
  to `false` and follows the panel size.
- **Entry latch across a restart:** Horizon does not save
  `conversation_view_entered` in `RuntimeState`. A panel restored with
  `view: None` or `view: Some(Conversation)` opens in Conversation view and
  latches the floor. A panel restored with `view: Some(Terminal)` starts with
  the latch set to `false` and follows the panel size until the person opens
  Conversation view.
- **Non-agent panels:** shell, SSH, and command panels have no conversation
  reader and always follow the panel size.
- **Panels wider or taller than the floor:** above 120 columns or 30 rows, the
  PTY grows to match the panel and shrinks back to the floor when the panel
  shrinks.
