# Horizon Design Guidelines

This document describes how Horizon's interface looks and behaves today, in
both the dark and the light theme. It is a description of the current system,
not a redesign: every value below was read from the source (mainly
[`crates/horizon-ui/src/theme.rs`](../../crates/horizon-ui/src/theme.rs)) and
the widgets that consume it. When the code and this document disagree, the code
wins; fix the document in the same PR that changes the code.

Horizon is a terminal board built on egui. Its look is a calm, low-chrome
surface stack: a canvas, terminal panels and overlays that differ mostly by
lightness, one blue accent, and per-workspace accent colors used as tints.

- [Principles](#principles)
- [Themes](#themes)
- [Color tokens](#color-tokens)
- [Derived colors (blend recipes)](#derived-colors-blend-recipes)
- [Contrast](#contrast)
- [Typography](#typography)
- [Shape, spacing and elevation](#shape-spacing-and-elevation)
- [Components](#components)
- [Terminal](#terminal)
- [States, focus and keyboard](#states-focus-and-keyboard)
- [Motion and repaint rules](#motion-and-repaint-rules)
- [Do and don't](#do-and-dont)
- [Reproducing the numbers](#reproducing-the-numbers)

## Principles

1. **Tokens, not literals.** Widgets take colors from `theme::*()` accessors
   and derive tints with `theme::blend` / `theme::alpha`. The accessors read
   the active theme, so a widget written against tokens is correct in dark and
   light without a branch.
2. **Depth by lightness, emphasis by accent.** Surfaces are separated by small
   steps in lightness and a 1 px border. Selection, focus and primary actions
   use `ACCENT` (or a workspace accent), never a new hue.
3. **Both themes are first-class.** Light mode is warm paper, not an inverted
   dark mode. Its state colors and terminal palette are deliberately deeper so
   they keep their contrast on light surfaces.
4. **The terminal is the content.** Chrome stays quiet, small and dim so that
   terminal output carries the visual weight.
5. **Idle is free.** Passive polish must not cause repaints. See
   [Motion and repaint rules](#motion-and-repaint-rules).

## Themes

The `appearance.theme` setting is one of `auto` (default), `dark` or `light`.
`auto` follows the operating system theme and falls back to dark when the
system reports none. `theme::apply` installs a complete egui style for both
themes on every apply, resolves the preference, and stores the result in a
process-wide atomic that the token accessors read. Code that must differ per
theme (rare) asks `theme::current_theme()` and matches on `ResolvedTheme`.

Character of each theme:

| | Dark | Light |
|---|---|---|
| Feel | Deep navy ink, cool | Warm off-white paper |
| Canvas vs panel | The canvas backdrop is the darkest layer; panels and raised fills are progressively lighter | Panels are the lightest (near white); the canvas is a warmer, slightly darker paper tone |
| Accent | Bright periwinkle `#6A90FF` | Deeper royal blue `#3A56D4` |
| State colors | Light pastels | Deep, saturated |
| Window shadow | Alpha 128, offset (0, 10), blur 28, spread 2 | Alpha 36, same geometry |
| Popup shadow | Alpha 118, offset (0, 6), blur 22 | Alpha 24, same geometry |

Surface lightness order, darkest to lightest:

- Dark: `BG`, `TITLEBAR_BG`, toolbar fill, `BG_ELEVATED`, `PANEL_BG`,
  `PANEL_BG_ALT`.
- Light: `PANEL_BG_ALT`, `BG`, `TITLEBAR_BG` / toolbar fill, `BG_ELEVATED`,
  `PANEL_BG`.

So `PANEL_BG_ALT` is the lightest surface in dark mode and the darkest in light
mode: it always reads as a raised control sitting on a panel, which is why it is
the base for button, tab and chip fills. Treat the token names as roles, not as
a lightness ranking.

## Color tokens

Values are the exact `Color32::from_rgb` constants in `theme.rs`.

### Surfaces

| Token | Dark | Light | Role |
|---|---|---|---|
| `BG` | `#070A10` | `#F3F0EA` | Canvas fill under the [backdrop](#canvas-backdrop), text-input well (`extreme_bg_color`), text color on solid accent fills |
| `BG_ELEVATED` | `#0C1018` | `#FAF8F3` | Modal and side-panel fill, overlay input well, code background, noninteractive widget fill |
| `PANEL_BG` | `#10141E` | `#FCFBF7` | Terminal panel body, window fill, overlay cards (command palette, pickers), settings section cards |
| `PANEL_BG_ALT` | `#161B27` | `#F0ECE4` | Raised control fill (buttons, tabs, chips), titlebar base, faint/striped background, base for accent blends |
| `TITLEBAR_BG` | `#080B11` | `#F6F3EC` | Root toolbar strip |
| toolbar fill (no accessor) | `#0B0F16` | `#F6F3EC` | egui `panel_fill` for built-in panels |

### Text

| Token | Dark | Light | Role |
|---|---|---|---|
| `FG` | `#E4E9F4` | `#1A1E26` | Primary text, titles, focus outlines, selected text |
| `FG_SOFT` | `#AEB9CD` | `#505964` | Secondary text, unselected titles, control labels |
| `FG_DIM` | `#707D96` | `#7C8693` | Tertiary text: captions, hints, placeholders, disabled-looking chrome |
| `ACCENT` (as text) | `#6A90FF` | `#3A56D4` | Links (`hyperlink_color`), emphasized inline actions |

### Accent, borders and canvas decoration

| Token | Dark | Light | Role |
|---|---|---|---|
| `ACCENT` | `#6A90FF` | `#3A56D4` | Primary action fill, selection, focused-panel fallback, spinner, links |
| `CURSOR` | `#B2C8FF` | `#405CD2` | Terminal cursor (drawn at 0.8-0.9 opacity) |
| `BORDER_SUBTLE` | `#273042` | `#DBD4C7` | Default 1 px outlines: cards, inputs, dividers |
| `BORDER_STRONG` | `#445470` | `#B2A893` | Modal outline, strong control outline, base for accent-tinted borders |
| `GRID_DOT` | rgba(190, 200, 230, 41) | rgba(120, 105, 80, 56) | Canvas dot grid |
| `CANVAS_SKY_TOP` | `#04060B` | `#F7F5F0` | Canvas backdrop, top of the sky |
| `CANVAS_SKY_MID` | `#080D1B` | `#F3EFE8` | Canvas backdrop, 46 percent of the height |
| `CANVAS_SKY_HORIZON` | `#131A36` | `#F3E6D8` | Canvas backdrop, the horizon at 72 percent of the height |
| `CANVAS_GROUND` | `#05070C` | `#E6DDCF` | Canvas backdrop, the ground at the foot of the canvas |
| `CANVAS_GLOW_WARM` | rgba(255, 150, 92, 51) | rgba(240, 150, 86, 61) | Canvas backdrop, the centre of the glow |
| `CANVAS_GLOW_COOL` | rgba(150, 110, 235, 26) | rgba(120, 130, 225, 26) | Canvas backdrop, the outer glow |
| `CANVAS_HORIZON_LINE` | rgba(255, 196, 150, 61) | rgba(214, 120, 60, 71) | Canvas backdrop, the horizon line |

### Canvas backdrop

The canvas backdrop is one sheet of colour behind the dot grid. It has three
layers, from the back to the front:

1. The sky and the ground: one vertical gradient over the whole canvas
   rectangle. The stops are a share of the canvas height:

   | Share | Token |
   |---|---|
   | 0 percent | `CANVAS_SKY_TOP` |
   | 46 percent | `CANVAS_SKY_MID` |
   | 72 percent | `CANVAS_SKY_HORIZON` |
   | 100 percent | `CANVAS_GROUND` |

2. The glow: an ellipse that the middle of the horizon line holds. Its
   horizontal radius is 1.30 times the canvas width and its vertical radius is
   0.26 times the canvas height. Its alpha runs from its centre outward:

   | Share of the radius | Colour |
   |---|---|
   | 0 | `CANVAS_GLOW_WARM` |
   | 46 percent | `CANVAS_GLOW_COOL` |
   | 76 percent and outward | the cool colour at alpha 0 |

   The glow is a mesh of 24 rings and 96 segments, so its alpha falls with no
   visible edge. The canvas clips it to the canvas rectangle.

3. The horizon line: one horizontal line of 1 point at 72 percent of the canvas
   height, in `CANVAS_HORIZON_LINE`. Its alpha is 0 at the left edge and at the
   right edge of the canvas. The alpha rises to its full value at 20 percent of
   the width and it stays there to 80 percent of the width.

A measure is a share of the canvas rectangle of the window, so the horizon
stands at the same share of every canvas: the canvas of the root window, the
canvas of a detached workspace window and the canvas behind the empty-board
card. The canvas starts under the toolbar and beside the sidebar. The backdrop
does not show under the sidebar, the Settings panel or the settings bar.

The backdrop is fixed to the screen. A pan or a zoom of the canvas moves the
dot grid and it does not move the backdrop.

The shapes depend only on the canvas rectangle, the pixels per point and the
theme. `canvas_backdrop.rs` keeps them, and a frame where none of the three
changed paints the shapes of the frame before and builds nothing.

### State colors

| Token | Dark | Light | Role |
|---|---|---|---|
| `PALETTE_GREEN` | `#A6E3A1` | `#128654` | Success, in stock, active agent work, healthy frame rate |
| `PALETTE_YELLOW` | `#E9BE6D` | `#A35C00` | Warning, low stock, caution banners, agent needs you |
| `PALETTE_RED` | `#F38BA8` | `#C71636` | Error, out of stock, destructive text |
| `PALETTE_CYAN` | `#66D4D6` | `#007492` | Informational highlight |
| `BTN_CLOSE` | `#EB6058` | `#CF3742` | Close control hover, destructive confirm fill |

State colors are used three ways: as text or a mark (always beside words or a
shape, see [Do and don't](#do-and-dont)), as a translucent fill plus outline
(`alpha(color, 24-34)` fill, `alpha(color, 90)` 1 px outline), and as a blend
tint on a neutral fill.

#### Sidebar agent attention states

Workspace rows, panel rows, and
machine session rows all use one shared table (`sidebar/state_marks.rs`), with
the shared attention word-color rule in `theme.rs` (`theme::attention_word_color`
and `theme::attention_word_color_for`), reused by conversation lane rows and the
conversation why strip (`theme::lane_state_word_color_for`). Among
attention marks, `ACCENT` means only `Done` (finished and not seen). Selection
and focus keep `ACCENT` as before.

| State | Color token | Mark | Word & surface |
|---|---|---|---|
| `Needs you` | `PALETTE_YELLOW` | Filled circle with `PANEL_BG` cutout `!` | `Needs you` (darkened 0.16 toward `FG` in light theme); only state with a tinted card (`blend(PANEL_BG_ALT, PALETTE_YELLOW, 0.12)`, `0.18` hovered) |
| `Working` | `PALETTE_GREEN` | Ring (1.5 px stroke) with filled center dot; turns when animation is allowed | `Working` (`PALETTE_GREEN` in dark, darkened 0.10 toward `FG` in light for 4.5:1 contrast) |
| `Background` | `PALETTE_GREEN` (`alpha 150` dark, `alpha 200` light) | Static ring with filled center dot, no turning | `Background` (muted green in dark, secondary text in light) |
| `Done` (not seen) | `ACCENT` | Filled circle with `PANEL_BG` cutout check | `Done` in `ACCENT` |
| `Idle` (or done and seen) | `FG_DIM` | Small hollow ring | No word; also used for open idle machine sessions |

### Workspace accents

Each workspace has one of eight accent colors. Dark mode uses the pastel set
defined in `horizon-core` (`WORKSPACE_COLORS`); light mode uses a deeper set in
`theme.rs` (`WORKSPACE_ACCENTS_LIGHT`) so blends into paper-white fills keep
contrast. Use `theme::workspace_accent(idx)` and never pick from either table
directly.

| Index / name | Dark | Light |
|---|---|---|
| 0 blue | `#89B4FA` | `#316CEB` |
| 1 green | `#A6E3A1` | `#188F58` |
| 2 yellow | `#F9E2AF` | `#BC8000` |
| 3 red | `#F38BA8` | `#D62454` |
| 4 pink | `#F5C2E7` | `#C957A0` |
| 5 teal | `#94E2D5` | `#0092A8` |
| 6 mauve | `#CBA6F7` | `#8B58E2` |
| 7 peach | `#FAB387` | `#DB6F28` |

The dark accents and the dark `PALETTE_GREEN` and `PALETTE_RED` are Catppuccin
Mocha pastels. The surface, text, border and accent tokens are Horizon's own
navy and paper palettes, not Catppuccin.

### Terminal palette (ANSI 0-15)

| Index | Name | Dark | Light |
|---|---|---|---|
| 0 | black | `#2D313E` | `#232630` |
| 1 | red | `#E36B75` | `#D20F39` |
| 2 | green | `#8FD582` | `#15803D` |
| 3 | yellow | `#E9BE6D` | `#925E00` |
| 4 | blue | `#74A2F7` | `#1B60E8` |
| 5 | magenta | `#CA97EA` | `#8334E3` |
| 6 | cyan | `#66D4D6` | `#007A9E` |
| 7 | white | `#C4CCDB` | `#373C4E` |
| 8 | bright black | `#4A5061` | `#686E82` |
| 9 | bright red | `#F28287` | `#E71A44` |
| 10 | bright green | `#AAE09E` | `#0D6F35` |
| 11 | bright yellow | `#F4CF85` | `#B26500` |
| 12 | bright blue | `#93BBFF` | `#144AD1` |
| 13 | bright magenta | `#E0B2F7` | `#982AE8` |
| 14 | bright cyan | `#8DE1E3` | `#006885` |
| 15 | bright white | `#E7ECF5` | `#11141C` |

In light mode "white" is a dark gray and "bright white" is near black: the
palette names describe intent (normal versus emphasized), not literal color, so
that text the program marks as emphasized reads as stronger on paper.

Indices 16-255 use the standard xterm 6x6x6 cube and grayscale ramp (or the
color the application sets through OSC). Default terminal foreground is `FG`
and default background is `PANEL_BG`.

## Derived colors (blend recipes)

Most interactive colors are not tokens but a `theme::blend(base, tint, amount)`
of a neutral and an accent, sometimes wrapped in `theme::alpha(color, a)`.
`blend` mixes linearly per sRGB channel with the amount clamped to 0-1. The
resulting hex values below are computed from the token values above.

| Use | Recipe | Dark | Light |
|---|---|---|---|
| Widget hover fill (egui `hovered.bg_fill`) | `blend(PANEL_BG_ALT, ACCENT, 0.16)` | `#232E4A` | `#D3D4E1` |
| Widget pressed fill (egui `active.bg_fill`) | `blend(PANEL_BG_ALT, ACCENT, 0.22)` | `#283557` | `#C8CBE0` |
| Text selection fill (egui) | `alpha(ACCENT, 54)` with 1 px `ACCENT` stroke | | |
| Selected tab fill | `blend(PANEL_BG_ALT, ACCENT, 0.20)` | `#273252` | `#CCCEE1` |
| Selected tab outline | `blend(BORDER_SUBTLE, ACCENT, 0.5)` | `#4960A1` | `#8B95CE` |
| Selected worker card fill | `blend(PANEL_BG_ALT, ACCENT, 0.14)` | `#222B45` | `#D7D7E2` |
| Selected chip fill | `blend(PANEL_BG_ALT, ACCENT, 0.22)` | `#283557` | `#C8CBE0` |
| Chip hover fill | `blend(PANEL_BG_ALT, FG, 0.06)` | `#222733` | `#E3E0D9` |
| Primary button fill (toolbar) | `blend(PANEL_BG_ALT, ACCENT, 0.28)` | `#2E3C63` | `#BDC2E0` |
| Primary button outline | `blend(BORDER_STRONG, ACCENT, 0.72)` | `#5F7FD7` | `#5C6DC2` |
| Selected list row (palette, pickers, search results) | `alpha(blend(PANEL_BG_ALT, ACCENT, 0.28), 200)` | | |
| Active search toggle (`Aa`, `.*`) | `blend(PANEL_BG_ALT, ACCENT, 0.35)` | `#334473` | `#B0B8DE` |
| Hovered list row | `alpha(PANEL_BG_ALT, 160)` | | |
| Danger button fill | `blend(PANEL_BG_ALT, PALETTE_RED, 0.22)` | `#473443` | `#E7BDBE` |
| Danger button outline | `blend(BORDER_STRONG, PALETTE_RED, 0.68)` | `#BB7996` | `#C04554` |
| Focused panel border | `blend(BORDER_SUBTLE, panel accent, 0.52)` (accent shown for `ACCENT`) | `#4962A5` | `#8993CE` |
| Unfocused panel border | `BORDER_SUBTLE` | `#273042` | `#DBD4C7` |
| Terminal selection | `alpha(ACCENT, 76)` over `PANEL_BG`, text `FG` | | |
| Checked checkbox fill (dialog) | solid `ACCENT`, `BG` check mark | `#6A90FF` | `#3A56D4` |
| Conversation muted text (`muted_text`) | `blend(FG_DIM, FG_SOFT, 0.40)` dark; `blend(FG_DIM, FG_SOFT, 0.66)` light | `#8995AC` | `#5F6874` |

The messages above a `Conversation cleared` line have an opacity of 0.60 (dark)
or 0.65 (light), from `cleared_opacity`. Body text keeps 4.5:1 with these values.
The line itself is solid `ACCENT`, 2 points thick. All other lines in a
conversation are thin and use the quote bar color.

Accent-tint amounts follow a ladder: about 0.05-0.10 for a resting tint
(workspace label, panel titlebar unfocused at 0.10), 0.12-0.22 for a hover or
active tint, 0.28-0.35 for a selected row or primary button. New tints should
sit on this ladder.

## Contrast

Ratios are WCAG 2.x relative-luminance contrast, computed from the hex values
in this document (see [Reproducing the numbers](#reproducing-the-numbers)).
Thresholds: 4.5:1 for normal text, 3:1 for large text (about 24 px, or 18.7 px
bold) and for non-text UI components such as control outlines and focus
indicators. A ratio below 4.5 is marked with `*`.

### Text tokens on surfaces

**Dark**

| Foreground | `BG` | `BG_ELEVATED` | `PANEL_BG` | `PANEL_BG_ALT` | `TITLEBAR_BG` |
|---|---|---|---|---|---|
| `FG` | 16.28 | 15.65 | 15.13 | 14.15 | 16.19 |
| `FG_SOFT` | 10.02 | 9.63 | 9.31 | 8.70 | 9.96 |
| `FG_DIM` | 4.78 | 4.59 | 4.44 `*` | 4.15 `*` | 4.75 |
| `ACCENT` | 6.65 | 6.39 | 6.18 | 5.77 | 6.61 |
| `PALETTE_GREEN` | 13.33 | 12.81 | 12.38 | 11.58 | 13.25 |
| `PALETTE_YELLOW` | 11.37 | 10.93 | 10.56 | 9.88 | 11.30 |
| `PALETTE_RED` | 8.56 | 8.22 | 7.95 | 7.43 | 8.51 |
| `PALETTE_CYAN` | 11.28 | 10.84 | 10.48 | 9.80 | 11.21 |
| `BTN_CLOSE` | 5.99 | 5.75 | 5.56 | 5.20 | 5.95 |
| `CURSOR` | 11.89 | 11.42 | 11.04 | 10.33 | 11.82 |

**Light**

| Foreground | `BG` | `BG_ELEVATED` | `PANEL_BG` | `PANEL_BG_ALT` | `TITLEBAR_BG` |
|---|---|---|---|---|---|
| `FG` | 14.68 | 15.73 | 16.13 | 14.17 | 15.07 |
| `FG_SOFT` | 6.25 | 6.70 | 6.87 | 6.03 | 6.41 |
| `FG_DIM` | 3.25 `*` | 3.48 `*` | 3.57 `*` | 3.13 `*` | 3.33 `*` |
| `ACCENT` | 5.33 | 5.72 | 5.86 | 5.15 | 5.47 |
| `PALETTE_GREEN` | 4.05 `*` | 4.34 `*` | 4.44 `*` | 3.91 `*` | 4.15 `*` |
| `PALETTE_YELLOW` | 4.52 | 4.84 | 4.96 | 4.36 `*` | 4.64 |
| `PALETTE_RED` | 5.13 | 5.50 | 5.64 | 4.96 | 5.27 |
| `PALETTE_CYAN` | 4.72 | 5.06 | 5.18 | 4.55 | 4.84 |
| `BTN_CLOSE` | 4.32 `*` | 4.62 | 4.74 | 4.17 `*` | 4.43 `*` |
| `CURSOR` | 5.02 | 5.38 | 5.51 | 4.84 | 5.15 |

What this means:

- `FG` and `FG_SOFT` pass 4.5:1 on every surface in both themes. Use `FG_SOFT`,
  not `FG_DIM`, for any secondary text a person needs to read to finish a task.
- `FG_DIM` is a de-emphasis tier, not a readable-text tier. It reaches 4.5:1
  only on the darkest dark surfaces and never in light mode (3.1 to 3.6). Keep
  it to captions, hints, placeholders and decorative labels whose loss would not
  block a task, and pair it with a clearer control (an icon, an outline) when
  the item is interactive. Do not use it for a value, an error or a required
  instruction.
- In light mode the state colors sit between 3.9 and 5.6 on common surfaces.
  Green is the weakest (3.91 to 4.44): always write the state in words
  ("In stock", "Done") and treat the color as reinforcement, never the sole
  carrier. Yellow, red and cyan meet 4.5 on every light surface except the
  yellow on `PANEL_BG_ALT` marked above; `BTN_CLOSE` is close to the line.
- Dark-mode state colors are all well above 4.5 and can be used as text
  freely; the text-versus-fill pairs in the next table cover tinted fills.

### Component pairs

| Pair | Dark | Light |
|---|---|---|
| `FG` on primary button fill (`blend .28`) | 8.88 | 9.51 |
| `BG` on solid `ACCENT` (dialog "Start" button label, checkbox mark) | 6.65 | 5.33 |
| `FG` on solid `ACCENT` (do not use) | 2.45 `*` | 2.75 `*` |
| `FG` on danger button fill | 9.38 | 9.88 |
| `FG` on selected tab fill (`blend .20`) | 10.37 | 10.72 |
| `FG_DIM` unselected tab label on `BG_ELEVATED` | 4.59 | 3.48 `*` |
| `FG` on selected list row (`blend .28`) | 8.88 | 9.51 |
| `FG_SOFT` on selected list row (`blend .28`) | 5.47 | 4.05 `*` |
| `FG` on active search toggle (`blend .35`) | 7.79 | 8.55 |
| `FG` / `FG_SOFT` / `FG_DIM` on selected worker card | 11.51 / 7.08 / 3.38 `*` | 11.69 / 4.98 / 2.59 `*` |
| `FG_SOFT` on hovered widget fill (`blend .16`) | 6.80 | 4.83 |
| `ACCENT` text on `+ Add` button fill (`blend .08`) | 5.17 | 4.61 |
| `FG` / `FG_DIM` on a menu search field (`BG`) | 16.28 / 4.78 | 14.68 / 3.25 `*` |
| Menu search focus outline `alpha(ACCENT, 200)` on `BG` | 4.44 | 3.58 |
| `FG` on terminal selection (`alpha(ACCENT, 76)` over `PANEL_BG`) | 9.28 | 10.31 |

Rules that follow:

- On a solid `ACCENT` fill, the label is `BG` (dark ink in dark mode, paper in
  light mode). `FG` fails there in both themes.
- On accent-tinted selected states, use `FG` for the selected label. In light
  mode `FG_SOFT` drops to 4.05 on a selected row and `FG_DIM` to 2.59 on a
  selected card, so promote text to a stronger token when a row becomes
  selected (the command palette already does this).
- An unselected tab label in light mode (`FG_DIM`, 3.48) is below 4.5: the tab
  bar relies on size, position and the selected tab's fill and outline. Do not
  copy that pattern to labels that carry unique information.

### Non-text contrast

| Element | Dark on `PANEL_BG` | Light on `PANEL_BG` |
|---|---|---|
| `BORDER_SUBTLE` | 1.39 | 1.42 |
| `BORDER_STRONG` | 2.41 | 2.27 |
| `GRID_DOT` on `BG` | 1.26 | 1.36 |
| `ACCENT` outline / focus | 6.18 | 5.86 |
| `FG` focus ring | 15.13 | 16.13 |
| Primary button outline on `BG_ELEVATED` | 4.99 | 4.47 |

`BORDER_SUBTLE` and `BORDER_STRONG` are separators and grouping cues, below the
3:1 needed to identify a control on their own. Controls are therefore
identified by fill, label and icon as well, and the states that must not be
missed (selected, focused, invalid) use `ACCENT`, `FG` or a state color, all
above 3:1 on every surface. Do not make a state visible through a border
between two neutrals alone.

### Terminal palette

Each palette color against `PANEL_BG` (default terminal background):

| Index | Dark | Light |
|---|---|---|
| 0 black | 1.42 | 14.58 |
| 1 red | 5.81 | 5.24 |
| 2 green | 10.53 | 4.84 |
| 3 yellow | 10.56 | 5.30 |
| 4 blue | 7.23 | 5.22 |
| 5 magenta | 8.00 | 5.69 |
| 6 cyan | 10.48 | 4.74 |
| 7 white | 11.40 | 10.57 |
| 8 bright black | 2.29 | 4.90 |
| 9 bright red | 7.29 | 4.38 |
| 10 bright green | 12.15 | 6.07 |
| 11 bright yellow | 12.37 | 4.27 |
| 12 bright blue | 9.46 | 6.92 |
| 13 bright magenta | 10.41 | 5.29 |
| 14 bright cyan | 12.28 | 6.11 |
| 15 bright white | 15.53 | 17.78 |
| default `FG` | 15.13 | 16.13 |

Two mechanisms keep terminal text legible:

- The light palette is held to at least 4.2:1 against the light `PANEL_BG` by a
  unit test in `theme.rs`.
- At render time `ensure_terminal_text_contrast` lifts any foreground that has
  less than 3.6:1 against the actual cell background toward near-white (on a
  dark cell) or near-black (on a light cell). This is why the dark palette's
  black (1.42) and bright black (2.29) are acceptable: they are intended as
  background and dim-text colors, and the floor rescues them when a program
  prints them as foreground.

Workspace accents against `PANEL_BG`: dark 7.95 to 14.49 (all readable as
text); light 3.21 to 4.78 (blue 4.53, red 4.78 and mauve 4.42 come close to
text contrast, while green 3.97, yellow 3.26, pink 3.79, teal 3.57 and peach
3.21 are graphic-object colors). In light mode use workspace accents for dots,
bars, outlines and tints, and put label text in `FG` or `FG_SOFT`.

## Typography

### Families

| Family | Font | Fallbacks |
|---|---|---|
| Proportional (UI) | Inter (variable upright and italic, bundled) | Noto Sans CJK SC, Noto Sans Symbols 2 |
| Monospace (terminal, code, keys, numbers) | JetBrains Mono Regular, Bold, Italic and Bold Italic (bundled) | Noto Sans CJK SC, Noto Sans Symbols 2 |

JetBrains Mono is the metrics source for the terminal grid; the CJK and symbol
fonts only fill glyphs it lacks. Do not add another UI family.

Inter is drawn without hinting, and JetBrains Mono is drawn with hinting. See
[the ADR for interface text](../architecture/interface-text-rendering.md). Do not use
10, 12 or 13.5 for new Inter text that has lower-case letters: the dots run into
the stems at those sizes.

### Scale

Horizon does not override egui's named text styles (defaults for egui 0.36:
Body and Button 13, Heading 18, Small 9, Monospace 13). Widgets that need a
specific size set it explicitly with `RichText::size` or `FontId`, so the
sizes actually used form this scale. Size is in logical points; weight is
egui's normal or `.strong()` (a bolder rendering of the same family).

| Size | Weight | Where it is used | Color |
|---|---|---|---|
| 28 | strong | Startup session screen product name | `FG` |
| 26 | strong | Dialog and page titles ("New cloud", cloud name), loading-screen product name | `FG` |
| 20-23 | strong | Summary and detail titles inside a dialog or device details | `FG` |
| 18 | strong | Window and panel titles ("Settings", "Sessions"), large stat values | `FG` |
| 16 | strong or normal | Section titles inside a dialog, sub-section labels | `FG` / `FG_SOFT` |
| 15 | strong or normal | Card titles, input text, dialog sub-headings, overlay input | `FG` |
| 14 | strong or normal | Field labels (strong), dialog buttons, body copy in dialogs, brand in toolbar | `FG` / `FG_SOFT` |
| 13 | normal or strong | Settings section headings (13 strong, `FG_SOFT`), palette rows, help lines, checkbox labels | `FG` / `FG_SOFT` |
| 12.5 | normal | Dense body: settings rows, secondary lines, chips, detail lines | `FG_SOFT` |
| 11 - 11.5 | normal | Chrome buttons, hints under fields, badges | `FG_SOFT` / `FG_DIM` |
| 10 - 10.5 | strong for captions | Upper-case section captions ("STORAGE"), monospace key hints, palette section headers | `FG_DIM` |
| 8.5 - 9 | normal or strong | Micro labels: fps unit | state color / `FG_DIM` |

Permission cards, plan cards and question cards in the conversation use the
sizes of this table at 15-point conversation text. Above 15 points they grow in
the same proportion as that text.

Terminal and code fonts:

| Surface | Family and size |
|---|---|
| Terminal grid | JetBrains Mono 13, line height 1.3 x font size |
| Text editor panel | JetBrains Mono 14 |
| Git changes / diff | JetBrains Mono 11 for file rows, summary and diff lines; 10 and 9.5 for meta |
| Panel titlebar title | Inter 14 Semibold; session id and history readout JetBrains Mono 10.5 |
| Key hints in overlays | JetBrains Mono 10 in a `BG_ELEVATED` chip |
| Toolbar frame-rate readout | JetBrains Mono 11.5 |

Rules of thumb:

- Titles are `FG`, strong. Secondary lines under a title are `FG_SOFT`.
- Field labels sit above their field at 14 strong, `FG`; hints under a field at
  11.5 or 12.5 in `FG_DIM` or `FG_SOFT`.
- Upper-case captions are 10.5 strong `FG_DIM` and only for short section names.
- Use monospace for anything the person may copy or compare: paths, commands,
  hashes, numeric readouts. Use proportional for everything else.
- Long single-line text truncates with an ellipsis (`Label::truncate` or the
  `single_line_label_job` helper) rather than wrapping inside chrome.

## Shape, spacing and elevation

### Corner radii

| Radius | Used for |
|---|---|
| 22 / 20 | Overlay cards (command palette, directory picker; 22 is the outer glow ring), workspace frames on the canvas, session manager |
| 16 | Large form dialogs' modal frame, egui windows, file-drop highlight on a panel |
| 14 | Search dropdown (15 for its outer ring), upload dialog, session manager card |
| 12 | Default widget radius in the egui style, overlay input wells, summary cards |
| 11 | `Needs you` status chip in a panel head |
| 10 | Terminal panel body and head (top corners only on the head), buttons (primary, chrome, danger, 40 px dialog buttons), section cards, selector cards, workspace labels, sidebar workspace rows, pills, toolbar search input shell |
| 8 | Tabs, chips, toggle buttons, status frames, palette rows, preset cards |
| 6 | Search result rows, panel head close and head tool hover fills |
| 4 | Key-hint chips, checkbox box |
| 1-2 | Thin indicator bars, cursor |

Nested shapes step down: an outer 16 modal holds 10 cards, which hold 8 chips.

### Spacing

| Value | Used for |
|---|---|
| 8 x 8 | Global egui `item_spacing` |
| 12 x 6 | Global egui `button_padding` |
| 10 x 8 | `item_spacing` inside dialogs |
| 24 | Large form dialogs' `inner_margin`; dialog column gutter; settings panel horizontal margin |
| 16 | Vertical gap after a dialog heading or settings heading; settings section-card margin; settings panel vertical margin |
| 12 | Gap between a scroll body and its action bar; gap after a settings card |
| 8 | Gap between form rows in a dialog; sidebar row horizontal inset |
| 6 | Gap between preset cards |
| 4 | Gap between tabs in the tab bar |

Fixed metrics:

| Metric | Value |
|---|---|
| Root toolbar height | 46 |
| Toolbar buttons | 30 high, 8 gap, 14 horizontal padding |
| Sidebar width | 210 fixed |
| Panel head height | 40 for one row; 76 for two rows (row 1 is 40, row 2 is 36 when view tabs are visible) |
| Panel padding | 8 |
| Panel resize handle | 32 screen points, independent of canvas zoom (bounded by panel extent). The painted mark is six dots in the corner. Those dots keep the same screen size when the corner can hold them. The square is the hit target and has no fill. A terminal scrollbar stops above this square, so the foot of its track stays reachable. A panel too short for both keeps a 24 point track and gives the gap up. |
| Canvas dot grid | 22 spacing and 2.3 dot diameter at 100% zoom. Both scale with zoom; the spacing doubles until it is at least 14 on screen (so zooming out shows a coarser grid, not none) and the dot diameter is clamped to 1-5. The colour is `GRID_DOT` |
| Canvas horizon line | 1 point thick, at 72 percent of the canvas height |
| Text field in a dialog | 38 high, text margin (12, 10) |
| Menu search field | 32 high, radius 8, text inset 28 left and 10 right |
| Dialog buttons | creation dialog: at least 120 x 40; accounts dialog: the primary ("Save settings", "Save and start" while continuing a first cloud, or "Save and return" for registry edits) 148 x 40, `Cancel` at least 80 x 40 |
| Overlay text input | 44 high |
| Command palette | 500 wide, 36 row, 28 section header, at most 12 visible rows |
| Search dropdown | 600 wide, 36 high toolbar input, 32 row, 24 section header, at most 12 visible rows |
| Directory picker | 520 wide, 34 row, at most 460 tall |
| Dialog width | viewport width minus 64, up to 1180 (1480 while a setup agent shows its output); two columns from 800 (summary column 330, gutter 24) |

### Strokes

| Width | Used for |
|---|---|
| 0.5 | Row separators in overlays (`BORDER_SUBTLE` alpha 180) |
| 1.0 | Default: card, input and button outlines, dividers, toolbar bottom edge |
| 1.0 / 1.5 | Panel border, unfocused (`BORDER_SUBTLE`) / focused (`blend(BORDER_SUBTLE, accent, 0.52)`) |
| 1.5 | Overlay card outline (`ACCENT` alpha 80), checkbox edge, focus ring on a checkbox, waiting panel outline (`PALETTE_YELLOW`) |
| 2.0 | Selected card outline (`ACCENT`), keyboard-focused card (`FG`), focus glow ring on an overlay (alpha 25), drop indicator, mirrored panel attention border |
| 2.5 | File-drop highlight outline |

Strokes are drawn inside the shape for controls (`StrokeKind::Inside`) and
outside for large frames and glows.

### Elevation

There are four levels, from back to front:

1. **Canvas**: the backdrop of the canvas (the sky and the ground, the glow and
   the horizon line, see [Canvas backdrop](#canvas-backdrop)) and the dot grid.
   The window fills `BG` under the backdrop.
2. **Workspace frame and panels**: workspace frame at radius 20 with a faint
   accent tint (`alpha(blend(PANEL_BG, accent, 0.12), 24)` active or 14 idle)
   and a 1 px accent outline (alpha 110 active, 55 idle); panels at radius 10
   on flat `PANEL_BG` with a flat `PANEL_BG_ALT` head.
3. **Chrome**: toolbar and sidebar, drawn over the canvas.
4. **Overlays and modals**: dimmed backdrop (`black` alpha 140 for pickers),
   then the card. Overlay cards use `PANEL_BG` with a 1.5 px `ACCENT` alpha-80
   outline and a soft 2 px alpha-25 outer ring; large form dialogs use
   `BG_ELEVATED` with a 1 px `BORDER_STRONG` outline. Shadows come from the egui style
   ([Themes](#themes)).

## Components

### Form dialog and the New cloud surface

The cloud accounts dialog (up to 1060 wide) is a modal dialog. The New cloud form
is not a modal: it is a surface on the workspace that holds its draft. Both share
one frame. Small confirmations (such as closing a cloud) and the browser file
chooser keep egui's default modal frame from the theme instead: window fill
`PANEL_BG`, 1 px `BORDER_SUBTLE` outline and the popup shadow, without the 24 px
margin below.

Shared by both forms:

- Frame: fill `BG_ELEVATED`, stroke 1 px `BORDER_STRONG`, corner radius 16,
  inner margin 24.
- Heading at 26 strong, then a one-line description in `FG_SOFT`, then 16 of
  space.
- Body scrolls; the action bar stays pinned below it.
- Footer: right-aligned primary and `Cancel`, 40 high, primary radius 10.

Modal dialog (cloud accounts):

- Raise it above the toolbar with `Order::Tooltip`.
- Escape and a click on the backdrop dismiss it.

New cloud surface:

- An `egui::Area` of `Order::Middle`, so the sidebar and toolbar stay above it and
  usable. It takes no backdrop, no top layer and no `move_to_top`, so it is never
  a modal and holds no input that the person did not aim at it.
- Its rect is the on-screen frame of the draft workspace: `workspace_focus_frame`
  for the scene rect, then `canvas_scene_transform`. A pan moves the form with its
  workspace, and a workspace that leaves the canvas parks the draft in it; its card
  is then the way back. A form that opens on a workspace that is off the canvas
  brings that workspace into view instead of parking.
- The workspace that **+ New cloud** makes is large enough to hold the form
  (`WS_CLOUD_FORM_SIZE`); a workspace the person made keeps its own size.
- While the form is drawn, the frame of the workspace that holds it is drawn
  around the form, with the strip of its name badge above it. The form takes its
  size from the window and the frame is board geometry, so a frame of a fixed
  size cannot hold it at every window size and zoom. The frame follows the form
  instead. The frame is drawn earlier in a frame than the form, so it is settled
  from the same inputs the form uses and never trails the form through a pan;
  only the size the form's content gives it comes from the last draw, and another
  size asks for one more frame. Where the form reaches the top of the canvas, the
  badge strip falls outside the canvas and the name shows in the sidebar only.
- Size from that rect and the canvas together, so a small workspace never crops a
  form the window has room for: width `(room.width - 64).clamp(640, 1180)` and
  body height `(room.height - 270).max(320)`, where `room` is the union of the two
  rects. The form moves back inside the canvas at an edge, so it never leaves the
  screen.
- The width stops where the content stops gaining: every line of the form fits
  from 1056 on, so a wider form only stretches its fields and moves the summary
  away from them. A setup agent's output takes half the form, so it gets 1480. The
  body keeps following the window, because a form with a repository, its profiles,
  a place and its storage fills every row a tall screen can give it.
- A canvas that changes, from a window resize or from the sidebar, brings the
  draft's workspace back to the middle of the canvas with the person's own zoom,
  so the form stays in front of them instead of against an edge. A pan of their
  own is kept: only a change of the canvas moves the view. It moves only while
  that workspace is the one they work in, and it takes focus from nothing, so a
  panel they type in keeps the keyboard.
- A click outside it does nothing. Escape closes nothing and loses no choice: it
  only ends the search of an open folder picker. **Cancel** ends the draft, and the
  setup view's **Close** parks it.
- While the form shows, the minimap does not, and the canvas HUD shows only where
  the form does not cover it, so no overlay takes a click aimed at the form.

Cloud creation form specifics:

- `item_spacing` (10, 8); the heading has a `PANEL_BG_ALT` info chip on the
  right (radius 8, margin 12 x 6, 13 `FG_SOFT`); the description is 14.
- 12 of space between the scroll body and the action bar. Keep the dialog height
  steady as choices change so it does not jump.
- Footer buttons are at least 120 x 40 with a 14 label; the primary is a solid
  `ACCENT` fill. A short reason or hint (13 `FG` or 11.5 `FG_DIM`) sits to the
  left when the primary is disabled.
- Enter in the first text field submits when the form is valid.
- While the repository picker is open above it, the form is disabled and the
  picker owns Escape and the clicks on the board.
- The setup view's **Close** parks the draft, also while the setup agent works; the
  form says so and points at **Show agent** for an interrupt.
- A parked draft shows a card in its workspace: title, repository, one status line,
  and **Continue** and **Cancel**. It uses the cloud panel frame and the accent
  stroke of a cloud that is not deployed yet.

Cloud accounts dialog specifics:

- One page, no tabs. Heading 24 strong, a 13 `FG_SOFT` description, then a pinned
  readiness banner above the scrolling cards. The banner is an `alpha(state, 24)`
  fill with an `alpha(state, 90)` outline, radius 12: yellow while something is
  left to do and the first thing is named, green ("Settings complete") when keys are
  saved, the SSH identity is ready and every image repository has a saved pull-access
  validation. Provider accounts are still checked when a cloud starts.
- Cards (provider, agents, container registry, workspace) are `PANEL_BG`, 1 px
  `BORDER_SUBTLE`, radius 12, margin 16, 16 apart, in two columns from 760 wide and
  stacked below. A card has a 15 strong title, a 12.5 `FG_DIM` note and a status at the
  right: a dot plus a word (`PALETTE_GREEN` saved or verified, `PALETTE_YELLOW` needs
  something, `FG_DIM` off or optional). Color never stands alone.
- A saved key is a masked well (`BG`, radius 8) with Replace; a key is never shown
  back. Fields are 36 high with a 12.5 `FG_SOFT` label above.
- A separator sits above the footer. The primary ("Save settings", "Save and start" while continuing a first cloud, or
  "Save and return" for registry edits) is 148 x 40 with a
  `blend(PANEL_BG_ALT, ACCENT, 0.35)` fill and the default label; `Cancel` is
  at least 80 x 40.
- Dismissal is ignored while a save is running.

### Overlay card (command palette and pickers)

- Card: `PANEL_BG`, radius 20, 1.5 px `ACCENT` alpha 80 outline, plus a 2 px
  alpha 25 ring at radius 22. Placed a quarter of the way down the window,
  centered horizontally.
- Heading (pickers): 15 strong `FG`, then 10 of space.
- Input: `BG_ELEVATED` well, radius 12, 44 high, 1 px `ACCENT` alpha 70 outline,
  typed text 14 (proportional in the command palette, monospace in the
  pickers), 13 `FG_DIM` hint, no frame on the inner text edit.
- Rows: 34-36 high, radius 8. Selected row `alpha(blend(PANEL_BG_ALT, ACCENT, 0.28), 200)`
  with `FG` label; other rows `FG_SOFT`, with an `alpha(PANEL_BG_ALT, 160)` hover
  fill. Label 13, detail 11 `FG_DIM`. A 4.5 px dot in the workspace accent may
  lead a row.
- Section headers 10.5 `FG_DIM`. Key hints at the bottom are 10 monospace in
  `BG_ELEVATED` chips (radius 4, margin 5 x 2, 1 px `BORDER_SUBTLE` alpha 160)
  followed by a 10.5 `FG_DIM` description.

### Search overlay

Toolbar search is a separate pattern, not the overlay card above. The input
lives inline in the toolbar (36 high, monospace 13 text, radius 10 shell with
a radius 9 `BG_ELEVATED` core, a 3 px accent glow ring and a 22 px icon badge at
the left; the border blends toward `ACCENT` by 0.32 idle, 0.5 hovered and 0.78
focused). Its results open in a dropdown right-aligned below it, with no
backdrop dimming:

- Frame: `PANEL_BG`, radius 14, 1 px `ACCENT` alpha 60 outline, plus a 1.5 px
  alpha 18 ring at radius 15. 600 wide, at most 12 rows, inner padding 12 x 10.
- Header: `Aa` and `.*` toggles (22 high, radius 5, 10 label; active fill
  `blend(PANEL_BG_ALT, ACCENT, 0.35)` with `FG`, inactive `BG_ELEVATED` with
  `FG_DIM`), then an 11 `FG_DIM` status line.
- Rows 32 high, radius 6, with a 24 high section header in 9.5 monospace
  `FG_DIM`; panel title 12.5 proportional (`ACCENT` when selected, `FG_SOFT`
  otherwise), matching line 10.5 monospace `FG_DIM`, and a 9.5 monospace count
  badge (radius 4, 0.5 px `BORDER_SUBTLE` alpha 180 outline). The selected row
  fill is `alpha(blend(PANEL_BG_ALT, ACCENT, 0.28), 200)` and the hover fill is
  `alpha(PANEL_BG_ALT, 160)`, as in the overlay card.

### Text field

- In dialogs: 38 high, full width, text 15, margin (12, 10), hint text in
  `FG_DIM`, label above at 14 strong `FG`. The fill is egui's text-edit
  background (`BG`), so a field reads as a well in the surface behind it.
- A field that opens a picker looks the same but is a button with a right-side
  "Browse..." label (13 `FG_SOFT`); an empty value shows the placeholder in
  `FG_DIM`.
- Overlay inputs (above) draw their own well and disable the built-in frame.
- A menu search field does the same. See [Menu search field](#menu-search-field).

### Buttons

| Kind | Fill | Outline | Label | Radius | Where |
|---|---|---|---|---|---|
| Primary (emphasized chrome) | `blend(PANEL_BG_ALT, ACCENT, 0.28)` | 1 px `blend(BORDER_STRONG, ACCENT, 0.72)` | `FG` 11.5 | 10 | Toolbar "update available" |
| Primary (creation dialog) | solid `ACCENT` | none | `BG` 14 strong | 10 | Dialog confirm ("Start cloud"), min 120 x 40 |
| Primary (accounts dialog) | `blend(PANEL_BG_ALT, ACCENT, 0.35)` (`#334473` dark, `#B0B8DE` light) | egui default | `FG` (default) | 10 | Accounts dialog save ("Save settings" / "Save and start" / "Save and return"), 148 x 40; `FG` contrast 7.79 dark, 8.55 light |
| Secondary / chrome | `PANEL_BG_ALT` | 1 px `alpha(BORDER_SUBTLE, 210)` | `FG_SOFT` 11 | 10 | Toolbar and sidebar actions, 30 high |
| Secondary (creation dialog) | egui default widget fill | egui default | 14 | 10 | "Cancel", min 120 x 40 (the accounts dialog's `Cancel` is min 80 x 40 with egui's default radius) |
| Danger | `blend(PANEL_BG_ALT, PALETTE_RED, 0.22)` | 1 px `blend(BORDER_STRONG, PALETTE_RED, 0.68)` | `FG` 11 | 10 | Destructive actions in chrome |
| Destructive confirm | `BTN_CLOSE` | default | default | default | Final "Close ..." confirmation |
| Quiet text button | none (`frame(false)`) | none | `FG_DIM` / `FG_SOFT`, `PALETTE_RED` for destructive | none | Sidebar row actions, "x" close (16, `FG_DIM`) |
| Accent text button | `blend(PANEL_BG_ALT, ACCENT, 0.08)` | 1 px `blend(BORDER_SUBTLE, ACCENT, 0.3)` | `ACCENT` 11 | 8 | "+ Add ..." in settings |

Use one primary per view. Buttons are never wider than their content plus the
12 x 6 padding unless a `min_size` gives them a consistent rhythm (toolbar 30
high; creation dialog 120 x 40). Icon-only buttons need a tooltip.

Remote browser orientation uses two 26 px device-outline buttons immediately
after the recording controls, with a 6 px radius matching those media controls.
The portrait icon is 10 x 16 px; landscape is 16 x 10 px. A short inset home
indicator reinforces the orientation. Selected styling uses egui's existing
accent selection; disabled controls use egui's disabled scope. Tooltips and
accessible button names identify Portrait and Landscape. Status remains in words
below the toolbar, and the toolbar wraps to preserve the address field on narrow
panels.

A mirrored browser panel, which shows a page of a home, has a shorter toolbar:
Back, Forward, Reload, Copy screenshot, one view menu button and the address
field. It does not draw Record or the page zoom picker, because this device
cannot do those for a page of another machine. The view menu button uses the
secondary chrome look at 22 px height and radius 6, with an 11.5 `FG_SOFT`
label that says the current state in words, for example `Chromium · Balanced`,
and a small down triangle. Its menu is 300 px wide with 6 px padding and has
one upper-case caption for each section (`BROWSER ENGINE`, `PAGE SIZE`,
`PICTURE QUALITY`),
with a separator between the sections. Each section is a row of plain choice
buttons that share the row width in equal parts with 6 px gaps (28 high,
radius 8, 12.5 text, the choice chip fills and outlines, label `FG` for the
current choice and `FG_SOFT` for the others) and one or two 11 `FG_SOFT` hint
lines below it. The hint lines align left and are not justified. A wait is one 11 `PALETTE_YELLOW` line and a refusal is one 11
`PALETTE_RED` line. A section that has no choice shows one hint line that gives
the reason, not disabled buttons. Reload is a painted mark on the 22 px icon
button on every browser panel, because the bundled fonts have no reload glyph.

### Segmented control / tabs

Segmented controls use a row with 4 px gaps of buttons at radius 8, 12.5 text.
Selected: fill `blend(PANEL_BG_ALT, ACCENT, 0.20)`, 1 px outline
`blend(BORDER_SUBTLE, ACCENT, 0.5)`, label `FG`. Unselected: transparent fill,
no outline, label `FG_DIM`. Choice toggles inside forms (for example storage
tier) use `Button::selected(true)` at radius 8 and 12.5 text, which takes
egui's selection styling (`alpha(ACCENT, 54)` fill, `ACCENT` outline).

### Chips, pills and status frames

- **Choice chip**: radius 8, padding 10 x 6, `PANEL_BG_ALT` fill and 1 px
  `BORDER_SUBTLE` outline. Selected: `blend(PANEL_BG_ALT, ACCENT, 0.22)` and a
  1 px `ACCENT` outline. Hover: `blend(PANEL_BG_ALT, FG, 0.06)`. Primary line 12.5
  `FG`, secondary line 10.5 `FG_DIM`, optional status dot in a state color.
- **Pill** (read-only tag): radius 10, margin 8 x 2, fill `alpha(color, 34)`,
  11 strong text in the same color (`color` is a state color).
- **Status frame**: radius 8, margin 10, fill `alpha(color, 24)`, 1 px outline
  `alpha(color, 90)`, title 14 strong in the state color, body 12.5 `FG_SOFT`.
- **Selectable card**: radius 10, margin 12, `PANEL_BG_ALT` fill with 1 px
  `BORDER_SUBTLE`. Hover: outline `FG_DIM`. Selected: fill
  `blend(PANEL_BG_ALT, ACCENT, 0.14)` and a 2 px `ACCENT` outline. Keyboard
  focus: 2 px `FG` outline. The whole card is the click target with a pointing
  hand cursor.
- **Checkbox** (dialogs): 16 px box, radius 4. Unchecked: 1.5 px `FG_DIM` edge
  (`FG_SOFT` on hover). Checked: solid `ACCENT` with a 2 px `BG` check mark.
  Disabled uses `FG_DIM` in place of `ACCENT`.
- **Section card** (settings): `PANEL_BG`, 1 px `BORDER_SUBTLE`, radius 12,
  11 pt strong uppercase heading in `FG_SOFT` (because `FG_DIM` on `PANEL_BG`
  is below 4.5:1 in both themes) with an optional right-aligned action or tag
  slot. Setting rows use 14 x 18 padding (12 x 14 in narrow mode) with 1 px
  `BORDER_SUBTLE` dividers between rows, 13 pt strong `FG` label and 12.5 pt
  wrapped `FG_SOFT` description on the left, and the control right-aligned or
  stacked underneath when narrow. Compact rows (used in `Shortcuts`) use 9 pt
  vertical padding. Note rows render wrapped 12.5 pt `FG_SOFT` text. Cards lay
  out in a responsive grid of columns at least 460 pt wide with 16 pt gaps up
  to 1680 pt max width (or a single full-width card up to 1100 pt for
  `Presets` and 760 pt for `Devices`).
- **Key-binding chip** (settings): 28 pt high monospace 12 pt single-line input
  in a `BG` well with radius 7 and 1 px `BORDER_SUBTLE` stroke. Hover and focus
  use `ACCENT` stroke; invalid bindings use `PALETTE_RED` stroke and text with
  the error message below the row.
- **Settings action buttons and input well**: Settings buttons are 32 pt high
  with radius 8 (`PANEL_BG_ALT` fill and 1 px `BORDER_SUBTLE` stroke for
  secondary with `FG` text and danger with `PALETTE_RED` text; solid `ACCENT`
  fill with strong `BG` text for primary). Settings input wells are 32 pt high
  with `BG` fill, radius 8, 10 pt horizontal inset, and 1 px stroke
  (`BORDER_SUBTLE` at rest, `BORDER_STRONG` on hover, `alpha(ACCENT, 200)` on
  focus, `PALETTE_RED` when invalid).
- **Toggle switch** (settings): 40 x 24 track, radius 12, 18 pt knob. Off uses
  `PANEL_BG_ALT` fill, 1 px `BORDER_STRONG` stroke, and `FG_SOFT` knob. On uses
  solid `ACCENT` fill and `BG` knob. Keyboard focusable (Space/Enter toggles)
  and exposed as a checkbox.
- **Segmented choice** (settings): `BG` track with 1 px `BORDER_SUBTLE` stroke,
  radius 9, 2 pt padding. Options are 28 pt high with radius 7. Selected option
  uses `PANEL_BG_ALT` fill, 1 px `BORDER_STRONG` stroke, and strong `FG` text.
  Unselected options use transparent fill and `FG_SOFT` text. Disabled options
  keep a hover reason and options are exposed as radio buttons.
- **Settings panel**: 60 percent of the viewport width, between 444 and 1680
  points. It keeps one width across every section, and the canvas ends at its
  left edge. At 760 points and wider it shows a 248 point `BG_ELEVATED` side
  menu with search and four groups (`APP`, `PANELS`, `REMOTE`, `MORE`). Below
  760 points it switches to a top header with a horizontal scrolling chip row.
  The content header shows a 22 pt title, a `FG_SOFT` lead line, and a 32 x 32
  close button (`X`). Escape and `X` close the panel and discard unsaved edits
  unless a popup or overlay above it takes Escape first. The footer bar shows a
  status dot plus label on the left and `Revert` (only when dirty, without
  shifting `Save`) plus primary `Save` on the right.

### Panels and workspaces

- Terminal panel: body is flat `PANEL_BG` with corner radius 10. The head is
  flat `PANEL_BG_ALT` with rounded top corners (radius 10) and square bottom
  corners. The head has one row (height 40) by default, and adds row 2
  (height 36, total height 76) when the panel shows view tabs (`Conversation`
  and `Terminal`). Horizontal padding in both rows is 16 (12 when the panel is
  narrower than 360). An unfocused panel has a 1 px `BORDER_SUBTLE` border; a
  focused panel has a 1.5 px `blend(BORDER_SUBTLE, accent, 0.52)` border.
  Row 1 holds the workspace accent dot (radius 3.5), the Inter 14 Semibold
  title (`FG` focused, `FG_SOFT` unfocused), an optional plain JetBrains Mono
  10.5 `FG_DIM` session id after a 10 px gap, an optional context readout of
  an agent panel in the same type after one more 10 px gap, or after the
  title when the panel shows no session id, as a mirrored panel does (the context size
  of the agent's last request, for example `231k`, in `FG_DIM`; the size and
  the word `cold`, for example `231k cold`, in `PALETTE_YELLOW` when the prompt
  cache lifetime of that request ended; the readout drops before the session
  id when the two do not fit), at most one warning word group of an agent panel
  in the same type and in `PALETTE_YELLOW` after one more 10 px gap (for example
  `rules cut` or `compacts often`; it drops last of the three, and the other two also drop
  when the title would have less than 140 px), one unified attention or SSH status element, and a 28 x 28 close button (`FG_DIM` 9 x 9 cross, `BTN_CLOSE`
  with a `blend(PANEL_BG_ALT, FG, 0.08)` radius 6 fill on hover). When row 2
  exists, a single 1 px pixel-snapped `BORDER_SUBTLE` hairline separates row 1
  and row 2 inside the row padding. Row 2 holds word-only `Conversation` and
  `Terminal` tabs (Inter 12.5 Regular, 18 px gap, `FG` active or hovered,
  `FG_SOFT` inactive) with a 2 px accent segment on the hairline matching the
  active word width and a 15 px vertex-colored glow mesh beneath it (44 px
  wider than the word, 20 percent alpha at top center falling to 0). The tools
  cluster (plain JetBrains Mono 10.5 `FG_DIM` history readout, the row-2 Text
  size tool while Conversation view shows with label `Auto` or `<N> %` plus
  chevron at width 420 or more and compact `Aa` below 420, on Linux the
  Cast glyph plus word `Cast` at width 420 or more and glyph-only below 420,
  and the Details three-dot glyph plus word `Details` at width 420 or more and
  glyph-only below 420) sits right-aligned in row 2, or in row 1 left of the
  status when there is no row 2.
- Attention status in row 1 uses `Attention::word()` for both local and
  mirrored panels: `Working` shows a 9 px ring (1.5 px stroke, quarter arc in
  the panel accent over `alpha(accent, 70)`) and `Working` in `FG_SOFT`; `Done`
  shows a 6 px `PALETTE_GREEN` dot and `Done` in `FG_SOFT`; `Background` shows
  a 6 px hollow dot and `Background` in `FG_SOFT`; `Needs you` shows a filled
  `PALETTE_YELLOW` chip (height 22, radius 11) with a 5 px diamond and 12
  Semibold text in `BG` (at least 4.5:1 contrast in both themes); `Idle` shows
  nothing.
- Mirrored panel head controls sit in row 1 left of the status and row-1 tools
  using the same plain tool language as Cast (14 px 1.5 px-stroke glyph, Inter
  12.5 label, 4 px tools gap, no frame or filled capsule): a device glyph and
  plain `FG_SOFT` device name (long names truncate with an ellipsis and keep
  the full `On <device>` text in the tooltip and accessible name), a Fit tool
  with four corner brackets (`FG_SOFT`, `FG` on hover, `ACCENT` when `Fitted`),
  an upload glyph and short progress text (keeping the 2 px `ACCENT` progress
  line along the bottom edge of the head), and a clickable directional link
  tool in `PALETTE_CYAN` (falling back to `FG_SOFT` text when a semantic color
  is below 4.5:1 on `PANEL_BG_ALT`). When row-1 space runs out, words drop
  before glyphs in the order: upload word, Fit word, origin name, then linked
  word, while the status stays visible.
- Panel Details tool and drawer: every panel head includes a plain `Details`
  tool (14 px three-dot glyph plus Inter 12.5 `Details` at width 420 or more,
  glyph-only below 420) to the right of History, Find (a 28 x 28 square
  magnifier button in row 2 while Conversation view shows on a local non-mirrored
  panel, using the shared head-tool chrome with an `ACCENT` outline while the
  find bar is open), Text size (in row 2 while Conversation view shows), and
  (on Linux) Cast. When space runs out, History drops first, Find drops next,
  Text size drops after that, Cast drops after that, and the Details glyph
  drops last while status and close stay visible. While the drawer is open, the
  tool uses `ACCENT`. In the drawer, the value of a pair that warns uses
  `PALETTE_YELLOW` Medium. The note that explains a warning stands on its own
  row after the pairs: an Inter 12.5 Semibold `PALETTE_YELLOW` title above an
  Inter 12.5 `FG_SOFT` text that wraps.
- Conversation find bar: docked edge to edge inside the 1 px panel outline
  flush below the panel head (or below the why strip when present), sharing the
  why strip's band geometry and aligning the search well left edge with the
  head tab label and Close right edge with the `Details` tool. Uses the row-2
  `PANEL_BG_ALT` fill and 1 px `BORDER_SUBTLE` top and bottom rules, 48 pt high
  at view width 620 or more and 84 pt high in two rows below 620 pt (fixed
  chrome sizes independent of panel text size). The search well follows the
  [Menu search field](#menu-search-field)
  recipe (32 high, radius 8, `BG` fill, 15 pt search mark, 13 proportional
  text, 12.5 `FG_DIM` hint, minimum width 140 pt in one row) with a right-aligned
  monospace 11.5 counter (`FG_SOFT`, or `PALETTE_RED` for `No matches`) and the
  22 high `Aa` toggle from [Search overlay](#search-overlay). Previous and Next
  are 28 x 28 radius 7 controls; scope chips (`All`, `You`, `Agent`, `Code`,
  `Tools`) use the Choice chip recipe (28 high, radius 8) and drop all five
  counts to labels only when counts would narrow the well below 140 pt or
  overflow the narrow chip row; Close is 28 x 28 with no rest fill at the right
  edge. Match washes use `alpha(PALETTE_YELLOW, 77)` (radius 3) behind text;
  the current match uses solid `PALETTE_YELLOW` with a 1.5 px outer ring and
  `PANEL_BG` glyphs; closed tool runs with matches show a monospace `11.0 * zoom`
  pill badge (`FG` on `find_match_wash_color()`, or `PANEL_BG` on solid
  `PALETTE_YELLOW` when dismissed while holding the current match). At most one drawer is open on the board; opening it focuses
  the panel and `Escape` closes it. The drawer sits directly below the head over
  the panel body without changing the body rectangle or PTY size. It uses a
  subtly accented `PANEL_BG_ALT` fill, a 1 px `BORDER_SUBTLE` bottom rule,
  padding matching the head horizontally (16, or 12 below 360) and 10
  vertically, and swallows pointer input. Pairs wrap with 28 px horizontal and
  8 px vertical gaps, using Inter 11.5 muted labels (at least 4.5:1 contrast in
  both themes) and Inter 12.5 Medium `FG` values (JetBrains Mono for the
  clickable `Session` id, which copies on click and shows `Copied` for 1.5 s).
- Panel Goal line: when an agent panel (local or away mirror) has a non-empty
  brief `Goal`, a 26 px strip sits directly under the titlebar with a 1 px
  `BORDER_SUBTLE` bottom rule. The strip shows the `Goal` label in `FG_DIM`
  (12 px) and one truncated plain-text line in `FG_SOFT` (12.5 px), with the full
  text in a hover tooltip. Single-line galleys are cached per panel by text,
  width, scale, font size, and color. A panel without a `Goal` omits the strip
  and keeps its full terminal height. In Conversation view, when
  `features.conversation_why_strip` is on and the why strip has a non-empty
  summary, the why strip replaces the Goal line so messages regain 26 px (while
  PTY rows, PTY columns, and sync fit geometry stay unchanged) and the open
  sheet shows the goal in `STARTED WITH`. Terminal view, flag-off, and
  empty-summary panels keep the Goal line unchanged.
- Conversation why strip: when `features.conversation_view` and
  `features.conversation_why_strip` (default `true`) are on and the session
  summary from `horizon_conversation::why` is non-empty, a 34 px fixed row sits
  flush below the panel title bar (replacing the panel Goal line and sitting
  above the scrolled list, not part of it)
  with a 3 px left edge bar (`ACCENT` when the agent asks or a fresh lane is in
  `needs_you`, `PALETTE_GREEN` while working or a fresh lane is in `working`,
  `BORDER_STRONG` otherwise), a 7 % tinted `PANEL_BG` fill, and a 1 px
  `BORDER_SUBTLE` bottom rule. Left to right it shows `WHY` (monospace, muted,
  at least 4.5:1 contrast), the newest person message in guillemets, optional
  `to «question»` for short answers, optional right-aligned status, and a vector
  chevron. Without a lane summary, the right side shows `Asked you` (`ACCENT`)
  and the active question. With `WhySummary::lane`, the right side shows plan
  ticks (`16 x 5` px, radius 2.5, gap 3, capped at 110 px and at least 6 px per
  segment; `PALETTE_GREEN` done, `ACCENT` working, `PALETTE_YELLOW` waits,
  muted label at 42 % alpha over strip fill unmarked), mono `<done> of <steps>`
  (11.5 px), sentence-case semibold state word (`Working`, `Needs you`,
  `Waiting`, `Parked`, `Done`) from the shared `theme::lane_state_word_color_for`
  table (`theme::attention_word_color_for` for `Working`, `Needs you`, and
  `Done`, and `FG_SOFT` for `Waiting` and `Parked`; at least 4.5:1 on resting
  strip fill and sheet fill, and at least 4.3:1 on strip hover fill with lowest
  4.31:1 for light `Working`), and elided `now_text()` in `FG_SOFT`. A live permission prompt keeps ticks and count and shows `Asked
  you`; a stale lane hides the state word and keeps ticks and count. The quote
  keeps at least 40 % of the middle width and right items drop in order: text,
  count, state word, ticks. Clicking or activating the strip opens an elevated
  overlay sheet (`BG_ELEVATED`, shadow, bottom border, max 60 % of body height,
  never pushing the list). When the panel has a non-empty `AgentBrief::goal`
  that does not match the newest ask, a `STARTED WITH` section sits at the top
  of the left column above `WHY` (same heading typography as `EARLIER IN THIS
  SESSION`, natural wrapping up to 2 lines with trailing `…` when cut, no box
  or icon); when it matches an earlier ask, that row is omitted from the
  earlier list (hiding the earlier heading if empty) and `STARTED WITH` becomes
  the first jump link in sheet keyboard order; otherwise it shows as plain
  text. The quote box spans the column width with
  `blend(PANEL_BG_ALT, ACCENT, 0.10)` fill, a 1 px
  `blend(BORDER_SUBTLE, ACCENT, 0.28)` border, 9 px radius, and 10 x 13 px
  padding (vertical x horizontal), followed by optional `to «question»`,
  `Go to the message`, and up to 8 earlier single-line entries with jump links.
  When a lane is present, the sheet adds a `PLAN` section (`PLAN`, `from the
  agent`, optional right-aligned elided title in `FG_SOFT`, 19 px step circles
  with 1.5 px ring and a two-line vector `PALETTE_GREEN` check mark for done,
  waits step digits darkened 10 % toward `FG` in light theme for 4.5:1 contrast,
  wrapped semibold step text, optional 12.5 px `FG_SOFT` notes, a 10 % `ACCENT`
  row fill at radius 8 with a mono 10.5 px pill of 28 % `ACCENT` fill and `FG`
  text on `now_step()`, and a 1 px `BORDER_STRONG` radius-9 `NOW` box when
  fresh). From 700 px content width the sheet splits into two columns (Started
  with, Why, and Earlier left, Plan right, ratio `1 : 1.15`, gap 30 px); below
  700 px it uses one column in order Started with, Why, Plan, Earlier. Plan
  rows are plain display text, not links. Panels with an empty summary or with
  the flag off omit the strip and keep their exact layout.
- Conversation width: the transcript, the status line, the cards and the
  composer fill the panel. The side padding is 1.5 em. Do not center a narrow
  column in a wide panel.
- Conversation turn outline: in wide Conversation views (at least 81 em wide,
  1,458 pt at 100 % text size), an outline of at most 14.5 em sits at the left
  padding, with a gap of at most 3 em before the reading column. Header `Turns` uses the code
  header label style (`0.72 * body_size` proportional Medium, `muted_text`),
  with its top aligned to `scroll_pad_top`. Each loaded `Person` turn renders
  at `0.83 * body_size`, line height `1.45`, row gap `0.9 * body_size`, capped
  at two lines with an ellipsis. The current row (last `Person` block at or
  above `first_visible_block`) uses `FG` text and a 2 px `ACCENT` bar at its
  left edge with no filled box behind it; hovered rows use `FG` text and a
  pointing hand; other rows use `FG_SOFT`. Focused rows draw a 1.5 px `FG`
  inside stroke. The outline scrolls independently with no visible scroll bar
  at rest.
- Conversation lane row: when `features.conversation_view` and
  `features.conversation_why_strip` are on, a trailing top-level lane-line
  paragraph in an agent message renders as one quiet selectable text row
  aligned to the left edge of the text column, with no fill, border, pill,
  icon, link, or click action. It wraps naturally to the column width with no
  ellipsis at `metrics.body_line_height`, separated by 0.5 em spacing on single
  spaces: state word (`0.83 * body_size` proportional Medium in the shared
  `theme::lane_state_word_color_for` color that the why strip uses:
  `theme::attention_word_color_for` for `Working`, `Needs you`, and `Done`, or
  `FG_SOFT` for `Waiting` and `Parked`), slug (`0.72 * body_size`
  monospace `muted_text`), and one optional detail (`0.83 * body_size`
  proportional Regular in `FG` for `Needs you` and `FG_SOFT` otherwise; `next:`
  for `Working`, `waits:` for `Needs you` and `Waiting`, none for `Parked` and
  `Done`). Every part keeps at least 4.5:1 contrast on `PANEL_BG` in both
  themes. With the flag off, the raw `[lane ...]` paragraph renders unchanged.
- Waiting panel prompt bar: when an agent panel (local or away mirror) waits in
  `Needs you`, the panel adds a 1.5 px `PALETTE_YELLOW` outline and a bottom
  prompt bar (`blend(BG_ELEVATED, PALETTE_YELLOW, 0.08)` fill, 1 px
  `PALETTE_YELLOW` top rule, taking height from the terminal body and leaving
  room for the bottom-right resize grip). A permission prompt shows one 46 px
  row with the sanitized prompt detail (or fallback label) at the left, full
  `tool: detail` in a hover tooltip, and `Deny` (outlined `PANEL_BG_ALT`) plus
  `Allow` (`PALETTE_YELLOW` fill, `BG` text) at the right. Both local and away
  approvals resolve bytes through the same shared prompt-action path. A
  question or free-text prompt shows a 66 px two-row bar with the prompt text
  above and the `Reply…` field plus `Send` button below, with no `Allow` or
  `Deny` buttons.
- The accent is the workspace accent when the panel belongs to a workspace and
  `ACCENT` (focused) or `BORDER_STRONG` (unfocused) otherwise.
- Workspace labels on the canvas use `blend(PANEL_BG_ALT, accent, t)`
  with `t` = 0.08 rest, 0.14 active, 0.18 hover, 0.22 dragging, radius 10, and a
  1 px accent outline (alpha 90 rest, 160 active or hover).
- The sidebar stays fixed at 210 wide across window sizes. At the top sits an
  uppercase tracked `WORKSPACES` caption (Inter 10 at weight 620, 1.1 extra
  letter spacing, `FG_DIM`), a monospace count beside it, and right-aligned
  22 x 22 vector icon controls (radius 7) for New workspace (`+`) and Fit
  active workspace (`Fit`).
- A 22 px `Order` row sits directly below the `WORKSPACES` caption with a
  right-aligned toggle (`By last activity` default or `Manual`, persisted in
  `settings.sqlite` under `features.sidebar_workspace_order`). In
  `By last activity` mode, non-empty groups appear in fixed order: `NEEDS YOU`
  (with the `Needs you` mark, oldest wait first), `ACTIVE NOW` (under 1 hour),
  `EARLIER TODAY` (1 to 24 hours), `THIS WEEK` (1 to under 8 days), and `OLDER`
  (8 days or more inactive, folded by default behind a clickable disclosure
  chevron). Within each time group, newest activity appears first. Rows that
  show `<1m` keep their manual board order as the terminals write output. In
  `NEEDS YOU`, the wait time still takes priority. `Manual` mode hides the
  group headers and preserves drag-and-drop board order.
- Sidebar workspace rows are 46 high with an 8 px horizontal card inset and
  radius 10. At rest an inactive row has no card fill; hover is
  `alpha(PANEL_BG_ALT, 128)`, dragging is `blend(PANEL_BG_ALT, accent, 0.22)`,
  and the active workspace uses a subtle workspace tint (`alpha(accent, 23)`)
  paired with a 3 px left-edge accent bar (`alpha(accent, 220)`, 10 px vertical
  inset).
- Each workspace row has a 30 x 30 tile in the workspace accent, radius 9, fill
  `blend(PANEL_BG_ALT, accent, 0.26)` or 0.42 for the active workspace, showing
  the first letters of the first two words in Inter weight 700.
- The workspace name is Inter 13 at weight 620 (`FG` when active or showing an
  agent attention badge, otherwise a 0.35 blend toward `FG_SOFT`). When the
  workspace has a recorded activity timestamp and room permits, its short
  relative age (`<1m`, `3m`, `2h`, `5d`, in JetBrains Mono 10 `FG_DIM`,
  refreshed at most once per minute) sits right-aligned on the first line.
  Beneath it sits a factual second line. When any agent in the workspace is
  non-idle, the second line shows each non-zero state count in order
  (`needs you`, `working`, `done`) as an 8 px mark from the attention table
  beside its count number, followed by the panel facts (`1 panel`, `N panels`,
  or `<machine> · N panels` in Inter 11.5 secondary text) when there is room.
  When all counts are zero, only the facts text appears (or empty so the name
  centers vertically) — never scraped terminal screen text.
- With **Accordion Sidebar** off, workspaces with panels start expanded unless
  the user folds them with the chevron. With **Accordion Sidebar** on, Horizon
  expands the active workspace automatically when the active workspace changes
  and folds all other workspaces. Every workspace with panels registers a
  right-edge fold chevron button (`>` / `v`, 18 x 18 hit target) for keyboard
  and screen-reader access. The row paints `v` when open, and paints `>` when
  hovered, keyboard-focused, or when the active workspace is folded. The chevron
  expands or folds panel rows without a change to the active workspace.
- Panel rows hang from a 1 px tree guide (`BORDER_STRONG` alpha 200) under the
  tile. An agent row shows the agent's task (its terminal title without the
  spinner or approval prefix) next to the kind label, plus its state text:
  `Needs you` in `PALETTE_YELLOW` when waiting, the brief's `Now` text in
  secondary text when working or in the background (falling back to `Working` or
  `Background`), the brief's `Result` text in `ACCENT` when done (falling back
  to `Done`), and no state text when idle. The focused row is
  `blend(PANEL_BG_ALT, accent, 0.20)` with radius 8; an unfocused `Needs you`
  row uses the `Needs you` tinted card
  (`blend(PANEL_BG_ALT, PALETTE_YELLOW, 0.12)`). The close button shows only on
  the hovered or focused row; otherwise every non-idle panel and every idle
  agent panel shows its 13 px attention mark from the shared table in its place.
- Panel titlebar and sidebar "Move to Workspace" menus focus a search field
  once on open. Names filter case-insensitively; a bounded scroll list keeps
  other menu actions reachable as the workspace count grows. Rows use 12 pt
  `FG_SOFT` labels, `FG` for the keyboard selection, and workspace-colored dots.
  The current workspace has a disabled row labeled "(current)". Arrow keys
  select eligible destinations, Enter moves the panel, and Escape cancels.
  Long names truncate with a full-name tooltip. Sidebar menus are sublayers
  above the sidebar chrome, so search fields and results remain clickable.
  The search control is a menu search field.
- The **MACHINES** section pins at the bottom of the sidebar outside the main
  scroll area, separated by a 1 px `BORDER_SUBTLE` top rule. The section caps at 40 % of the sidebar height
  and scrolls inside itself above that limit. Its header shows `MACHINES · N` on
  the left, the total hourly rate and today's cost in monospace `FG`, and a fold
  chevron that collapses the section to the header row only. A connected rented
  machine with a price and no session in `Working` or `Needs you` replaces its
  right-side badge with `Idle <duration>` in `PALETTE_YELLOW`.

### Menu search field

A menu search field is the search control at the top of a menu. The **Move to Workspace**
menu uses this field. Paint the well in the menu code. Do not use the default text frame.

The default text frame paints `selection.stroke` when the field has focus. That
stroke is 1 px of `ACCENT` at full opacity. The stroke is the color of selected
text. On a menu, the stroke shows as a hard blue ring. Do not use that ring as
the outline of a control.

The menu fill is `PANEL_BG`. The well is an inset on that fill.

- The well is 32 high and as wide as the menu. The corner radius is 8.
- The fill is `BG`.
- The rest outline is 1 px `alpha(BORDER_STRONG, 200)`, on the inside of the well.
  This outline is only a separator. The inset fill and the search mark identify the control.
- The hover outline is 1 px `alpha(ACCENT, 160)`, on the inside.
- The focus outline is 1 px `alpha(ACCENT, 200)`, on the inside. Contrast of this
  outline on `BG` is 4.44 in the dark theme and 3.58 in the light theme.
- The search mark is 15 from the left edge, at the vertical center. The mark is
  `FG_SOFT`. The mark is `FG` when the field has focus or the query is not empty.
- The text edit uses `Frame::NONE`. Typed text is 13 proportional `FG`. The hint is 12.5 `FG_DIM`.
- Set `weak_text_color` on the text-edit child to `FG_DIM`. egui replaces a hint
  color with `weak_text_color`, so a color on the hint text has no effect.
- Text starts 28 from the left and stops 10 from the right.
- A click on the mark or on the padding focuses the field. The click does not close the menu.
- The well is not a keyboard focus target. The text edit is the only focus target of the field.
- The menu focuses the field one time, when the menu opens.
- A 1 px line of `alpha(FG, 28)` crosses the top of a focused well. The line
  starts 12 from each side. At rest and on hover the line is `alpha(FG, 16)`.
  The line matches the toolbar search highlight. The line does not replace the focus outline.

## Terminal

- Background is `PANEL_BG`; default foreground is `FG`. Cells whose color is the
  default take a fast path with no color conversion.
- Colors come from the [palette](#terminal-palette-ansi-0-15) unless the
  application sets its own (indexed or true color). Dim text is drawn at 0.82
  brightness (`gamma_multiply`); "dim" named colors at alpha 196. Inverse swaps
  foreground and background; hidden text is drawn in the background color.
- Selection replaces the cell colors with `alpha(ACCENT, 76)` over `PANEL_BG`
  and `FG` text. The cursor is `CURSOR`: block at 0.8 opacity, underline and
  beam at 0.9, hollow (1.2 px stroke at 0.82) when the panel is unfocused.
- Every foreground is passed through `ensure_terminal_text_contrast` (3.6:1
  floor) against its actual cell background, unless the cell is hidden.
- Grid is 13 px JetBrains Mono at line height 1.3. Do not change metrics in
  chrome code; terminal layout, resize and PTY size all derive from them.

### Terminal scaling model

Horizon separates four coordinate units when it renders a terminal panel on the canvas:

- **Layer points** are the panel-local logical units before the canvas transform. Base terminal text is `13.0` layer points (`FONT_SIZE`).
- **Canvas zoom** (`canvas_view.zoom`) is applied once to the whole canvas layer (`apply_canvas_layer_transform`). Logical screen size is `layer points * canvas zoom`.
- **`pixels_per_point`** is the display DPI scale from the operating system. Physical pixel size on screen is `layer points * canvas zoom * pixels_per_point`.
- **Physical pixels** are the final framebuffer pixels after both transforms.

When `features.zoom_text_boost` is on and `canvas zoom < 1.0`, both local terminal text and panel chrome (the title bar, row-2 view tabs, buttons, status marks, Goal strip, and bottom prompt bar) apply the same boost curve `min(zoom^-0.65, 1.5)` in layer points:

- Local terminals multiply the base `13.0` font size by the boost (quantized to `0.25 pt` steps) in layer points, so the PTY adopts fewer columns and text stays readable.
- Canvas panels of all kinds (terminal, agent, mirror, browser, device) scale their title bar and status line text, icons, hit targets, and bar heights by the boost while keeping their outer canvas size fixed; the panel body takes the remaining height. Existing title-bar overflow rules apply (the panel name truncates first and buttons never overlap).
- While zoom changes, PTY resizes (from both font size and boosted bar height) defer for `200 ms` and the current grid draws with `GridFit::FitBoth`, committing one resize after the gesture stops.
- Mirrors and remote fit leases keep their home terminal grid and unboosted terminal text (while their title bar and status line still boost, and the body draws fitted with `GridFit::FitBoth` into the smaller body rect). A mirrored panel's fit lease grid is always computed with unboosted chrome height (`1.0`), so canvas zoom on an away device never sends a new `FitPanel` resize to the home. Hidden terminals behind Conversation view stay unboosted so canvas zoom never sends `SIGWINCH` to a hidden agent. Full-screen panels, workspace headers, the minimap, the sidebar, the top bar, and the Conversation view body are not boosted.

## States, focus and keyboard

| State | Treatment |
|---|---|
| Rest | Neutral fill and `BORDER_SUBTLE` outline, `FG_SOFT` label |
| Hover | Fill steps toward the accent: egui widgets `blend(PANEL_BG_ALT, ACCENT, 0.16)` with `FG` label; rows `alpha(PANEL_BG_ALT, 160)`; cards outline `FG_DIM`; whole-card click targets set a pointing-hand cursor |
| Pressed | egui widgets `blend(PANEL_BG_ALT, ACCENT, 0.22)` |
| Selected | Accent-tinted fill (0.14-0.35, see the ladder) plus an `ACCENT` outline or edge; label promoted to `FG` |
| Keyboard focus | High-contrast outline: 2 px `FG` on cards, `FG` 1.5 px ring expanded 2 px on checkboxes; focused panels get the accent border and glow |
| Disabled | Use egui's disabled rendering (`add_enabled`, `add_enabled_ui`, `ui.disable()`); do not hand-mix a gray. Dialogs disable their whole body while a picker or a pending action owns input |
| Error | `PALETTE_RED` text beneath the field or dialog body; erroneous cards use `blend(BORDER_SUBTLE, PALETTE_RED, 0.5)` as the outline |
| Success / warning | `PALETTE_GREEN` / `PALETTE_YELLOW` dot, pill or status frame with words |
| Busy | Rotating arc spinner in `ACCENT` (radius 12, 2 px stroke) with an optional label and a `FG_DIM` detail line |

Focus behavior:

- Overlays focus their text field on open, counted in frames rather than time
  (`focus_once`): a slow first frame still focuses, and once the person moves
  focus elsewhere the field never takes it back. Do not use a fixed timer.
- A dialog with a title field focuses it once when it opens, unless a pointer
  press is in flight. Focus returns to the launching field when a child picker
  closes.
- Escape closes the top-most overlay, dialog, or open panel Details drawer on
  the focused panel and is consumed so it does not also reach a panel beneath
  or the terminal. The New cloud form has no Escape action: the setup
  view's **Close** parks its draft, and that draft's card is the way back. Enter in
  a dialog's title field submits a valid form.
- Keep every action reachable with the keyboard as well as the pointer:
  custom-drawn controls such as selectable cards take keyboard focus and
  respond to Enter and Space.
- Give a custom-drawn control an accessible name and role through
  `widget_info` (the selectable card reports its role, selected state, label
  and price).

## Motion and repaint rules

Horizon is quiet at rest. Motion is meant to report a state or follow the
person's input. Examples in the current UI:

- Canvas pan and zoom the person drives, and egui's own short hover and collapse
  transitions.
- The loading spinner (1.2 s per turn, repainting about every 32 ms while
  visible).
- The `Working` ring in a panel head (9 px ring, quarter arc turning once per
  1.1 s from frame time with no extra `request_repaint`; drawn still when
  reduced motion is active).
- The conversation picture loading placeholder (rounded-8 skeleton fill blending
  `PANEL_BG_ALT` toward `FG` from `0.03` to `0.09` over a 1.4 s period, shown
  after 120 ms for at least 250 ms, repainting every 32 ms only while queued or
  loading and visible on screen; static `0.05` blend with zero shimmer repaints
  when reduced motion is active; captions use `FG_SOFT` for at least 4.5:1
  contrast in both themes).
- The conversation scroll animation (`190 ms` cubic ease-out, travel capped at
  `1.5` viewports for **Jump to live**, `End`, `Ctrl+End`, `Home`, and
  `Ctrl+Home`; `PageUp` and `PageDown` stay instant; tracks a live growing
  bottom target while streaming; cancels in 1 frame on scrolling user input;
  stops repainting once landed or cancelled; jumps immediately when reduced
  motion is active).

Motion is not decoration: a new animation needs a state to report and a redraw
budget, and must stop repainting when that state ends.

Rules from the [UI Feature Perf Checklist](../agents/performance.md#ui-feature-perf-checklist)
that apply to design decisions:

- Identify the redraw surface before building: what pointer movement, hover,
  animation, terminal output or config change updates the feature.
- Pointer-only frames are a budget. A hover effect must not add unconditional
  per-frame work across every panel or workspace; compute lazily on interaction,
  gate by on-screen visibility, or cache by stable keys.
- Cache repeated static decoration (grids, minimap, badges, panel chrome) as
  meshes or shapes rather than rebuilding them per frame.
- Do not add broad `request_repaint` or animation loops for passive polish. Use
  `request_repaint_after` with a real reason and interval, and only while the
  thing is visible and active.
- Avoid eager text layout, string building or list construction for every
  visible panel each frame in menus, tooltips, badges and summary labels.
- Any new always-visible overlay must be included in the perf trace and the live
  screenshot check.
- Off-screen culling is fine; do not skip rendering a panel just because its
  workspace is not the active one if it can still be on screen.

## Do and don't

Do:

- Take every color from `theme::*()` and derive tints with `theme::blend` and
  `theme::alpha`; add a token only when a color is reused across unrelated
  widgets.
- Check a new color pair in both themes against the [contrast](#contrast)
  tables before merging; a pair that works in dark can fail in light.
- Use `FG` for anything that must be read, `FG_SOFT` for supporting text, and
  `FG_DIM` only for optional hints and captions.
- Label state in words and shape as well as color (a dot beside "In stock", an
  icon plus "Error").
- Use `BG` as the label color on a solid `ACCENT` fill.
- Use one accent (`ACCENT`) for selection and primary action; use the workspace
  accent for things that belong to a workspace.
- Reuse the radius ladder (8, 10, 12, 16, 20) and the spacing values above.
- Truncate long text with an ellipsis and keep dialog layouts steady as content
  changes.
- Keep chrome text at 11 pt or larger except for fixed micro labels (tags and
  units), and never below 8.5.
- Verify UI changes in both themes with a live screenshot, plus a resize pass,
  as described in AGENTS.md.

Don't:

- Don't hard-code `Color32::from_rgb` values, hex strings or a second palette in
  widgets. A few legacy call sites exist; do not copy them.
- Don't put `FG_DIM` on a tinted or selected fill, or use it for values, errors
  or required instructions.
- Don't put `FG` on a solid `ACCENT` fill (2.45 and 2.75).
- Don't rely on `BORDER_SUBTLE` or `BORDER_STRONG` alone to show a control or a
  state.
- Don't invent extra blend amounts; snap to the ladder (0.05-0.10, 0.12-0.22,
  0.28-0.35).
- Don't use color as the only carrier of meaning, particularly light-mode green.
- Don't pick a workspace accent by index from a raw table; call
  `theme::workspace_accent`.
- Don't hand-mix a disabled color; use egui's disabled rendering.
- Don't add a repaint loop, a per-frame per-panel scan, or an eager layout in
  hover paths for polish.
- Don't add a new modal or overlay style; reuse the modal, overlay and search
  recipes above.
- Do not give a menu search field the default text frame. That frame paints a
  1 px full-opacity `ACCENT` ring when the field has focus.

## Reproducing the numbers

Token values come straight from the `DARK_THEME` and `LIGHT_THEME` constants in
`crates/horizon-ui/src/theme.rs`; workspace accents come from
`WORKSPACE_COLORS` in `crates/horizon-core/src/workspace.rs` and
`WORKSPACE_ACCENTS_LIGHT` in `theme.rs`. Contrast ratios use the same formula as
`contrast_ratio` in `theme.rs` (WCAG 2.x relative luminance). To recompute any
ratio:

```python
import math


def lin(c):
    s = c / 255
    return s / 12.92 if s <= 0.04045 else ((s + 0.055) / 1.055) ** 2.4

def lum(rgb):
    r, g, b = rgb
    return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)

def contrast(a, b):
    hi, lo = sorted((lum(a), lum(b)), reverse=True)
    return (hi + 0.05) / (lo + 0.05)

def blend(base, tint, amount):  # same as theme::blend
    amount = min(max(amount, 0.0), 1.0)
    # Rust's f32::round rounds halves away from zero; Python's round() does not.
    mix = lambda b, t: min(max(math.floor(b * (1 - amount) + t * amount + 0.5), 0), 255)
    return tuple(mix(base[i], tint[i]) for i in range(3))

# Example: FG_SOFT on PANEL_BG_ALT in light mode
print(round(contrast((80, 89, 100), (240, 236, 228)), 2))  # 6.03
```

When a token in `theme.rs` changes, recompute the affected tables in this
document in the same PR.
