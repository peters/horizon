---
procedure: conversation-pty-width
candidate_commit: 1c57157b7 (branch feat/conversation-pty-width-default, base 96cb2998f)
candidate_sha256: 0b958229dfca5500986ef2ecd729450493255da53da29d4f856ed1f1d24d2bc7
candidate_sha256_macos: fd91e25fc8bbb29501d70a0aaa00b2edcaec34343c8cf8ce9e0d426ca86a3db7
date: 2026-12-10
lanes: [linux, macos]
issue: https://github.com/peters/horizon/issues/2306
---

# Fixed PTY width release gate report, 2026-12-10

## 1. Summary

All 8 steps of `CPW-12` passed on both Linux and macOS ARM64 with real Claude
Code and real Codex against the frozen candidates on commit `1c57157b7` (Linux
SHA-256 `0b958229dfca5500986ef2ecd729450493255da53da29d4f856ed1f1d24d2bc7`,
macOS ARM64 SHA-256
`fd91e25fc8bbb29501d70a0aaa00b2edcaec34343c8cf8ce9e0d426ca86a3db7`, plus the
earlier macOS build/test/migration candidate
`ac48ccc1cc89a35826d699eeb9383cea67d357b4d0b4ea73d5c4440e0d0e117c`) with
`features.conversation_pty_width` set to `fixed` in a version 18 settings store.
Linux ran real Claude Code (`2.1.340`, Haiku 4.5) and real Codex (`0.174.0`,
`gpt-5-mini`). macOS ARM64 ran real Claude Code (`2.1.341`, Haiku 4.5) and real
Codex (`0.175.0`, `gpt-5-mini`) in private `0700` homes with API keys passed
only in child agent process environment variables and deleted afterwards. No
defect appeared in Parts A through D, and secret scans of all logs and result
files reported zero matches.

## 2. Results

### 2.1 Automated and migration tasks (`CPW-01` to `CPW-11`)

| Task ID | Result | Note | Defect |
|---|---|---|---|
| CPW-05 | pass | Default `fixed`, `v1 -> v17` migration table (absent, `follow_panel`, `fixed` to `fixed` at v18), v18 `follow_panel` preservation and idempotence, newer-version (>18) store untouched, and YAML import/export rules passed on Linux and macOS, plus live frozen-binary migration check on macOS. | - |
| CPW-11 | pass | **Settings > Agents** rendered **Keep a wide terminal in agent panels** only when `features.conversation_view` was `true`, matched search keywords `wide terminal width columns scaled` only when on, persisted to `settings.sqlite`, resized latched narrow panels live on toggle, and requested zero sub-second idle repaints over 60 frames (open and closed). Verified in tests and in the isolated desktop recording. | - |
| CPW-01 to CPW-10 | pass | Full Linux workspace `nextest` (`5,394` passed, `0` failed, `21` skipped), `horizon-ui` suite (`2,376` unit plus `11` integration passed, `0` failed, `1` ignored), both Clippy tiers (`0` warnings), and macOS ARM64 suites (`config_migration` `48/48`, `config::store` `23/23`, `pty_width` `3/3`, `search` `2/2`, `scaled_view_tests` `8/8`, `short_panel_tests` `10/10`, `panel_width` `2/2`, `grid_fit` `5/5`, `grid_viewport` `6/6`, `scroll_state` `11/11`, `terminal_cache_tests` `6/6`) all passed. Shell, never-entered agent, `follow_panel`, and mirror oracle tests stayed unchanged. | - |

### 2.2 Release gate (`CPW-12`): Linux and macOS ARM64 real agents

| Step | Linux Claude Code (`2.1.340`) | Linux Codex (`0.174.0`) | macOS Claude Code (`2.1.341`) | macOS Codex (`0.175.0`) | Defect |
|---|---|---|---|---|---|
| 1. Narrow drag `119 -> 40 -> 119` cols while streaming | **pass**: `0` `SIGWINCH`, `30x120`, width `336 px`, active stream (`4,402 -> 5,502 -> 6,524 B`), horizontal thumb fixed at `[294, 589]` across all 3 frames (`0` sideways jump), `2` person / `2` agent blocks (`0` dup, `0` missing). | **pass**: `0` `SIGWINCH`, `30x120`, width `336 px`, active stream (`9,233 -> 12,137 -> 14,342 B`), horizontal thumb fixed at `[294, 589]` across all 3 frames (`0` sideways jump), `2` person / `2` agent blocks (`0` dup, `0` missing). | **pass**: `0` `SIGWINCH`, `30x120`, width `340 px`, active stream (`302,111 -> 308,715 B`), horizontal thumb fixed at `[362, 649]` across all 3 frames (`0` sideways jump), `2` person / `2` agent turns (`0` dup, `0` missing). | **pass**: `0` `SIGWINCH`, `30x120`, width `340 px`, active stream (`69,454 -> 78,416 B`), horizontal thumb fixed at `[273, 582]` across all 3 frames (`0` sideways jump), `2` person / `2` agent turns (`0` dup, `0` missing). | - |
| 2. View switch Conv <-> Term 10 times in 50-col panel | **pass**: `0` `SIGWINCH`, `30x120`, width `456 px`, `2` person / `2` agent blocks (`0` dup, `0` missing). | **pass**: `0` `SIGWINCH`, `30x120`, width `470 px`, `2` person / `2` agent blocks (`0` dup, `0` missing). | **pass**: `0` `SIGWINCH`, `30x120`, width `455 px`, `2` person / `2` agent turns (`0` dup, `0` missing). | **pass**: `0` `SIGWINCH`, `30x120`, width `455 px`, `2` person / `2` agent turns (`0` dup, `0` missing). | - |
| 3. Long session (30 short turns, tool calls, history > 2,000 lines, scrollback) | **pass**: `0` `SIGWINCH`, `30x120`, `30/30` transcript prompts, history `2,320` lines, Terminal scroll up (`24,057/248,640` px diff) and return to bottom (`247/248,640` px diff), `0` duplicate and `0` missing turns in the `831`-line extraction window (`11/11` turns `20..30`). Approx. tokens: `680` input, `25,034` output, `2,168,430` cache read. | **pass**: `0` `SIGWINCH`, `30x120`, `30/30` transcript prompts (`Read` + `Bash` tool calls), history `2,767` lines, Terminal scroll up (`27,411/218,880` px diff) and return to bottom (`248/218,880` px diff), `0` duplicate and `0` missing turns in the `832`-line extraction window (`11/11` turns `20..30`). Approx. tokens: `711,780` input, `16,959` output, `676,864` cache read. | **pass**: `0` `SIGWINCH`, `30x120`, `30/30` unique transcript turns (`0` dup, `0` missing), `9` tool calls (`Read` + `Bash`), `3,077` emitted lines, Terminal scroll up (`9,464/313,152` px diff, `log_30_95` to `log_23_33`) and return to bottom verified. Approx. tokens: `744` input, `17,602` output, `2,527,960` cache read. | **pass**: `0` `SIGWINCH`, `30x120`, `30/30` completed rollout turns (`0` dup, `0` missing), `9` tool calls (`Read` + `Bash`), `1,863` payload lines (> `2,000` terminal lines with TUI frames), Terminal scroll up (`53,644/242,060` px diff) and return to bottom verified. Approx. tokens: `795,377` input, `11,387` output, `751,232` cache read. | - |
| 4. Permission card in each view, and mouse click in Terminal at `col0 > 0` | **pass**: `0` `SIGWINCH`, `30x120`, Conversation card detected and approved (`ok_conv`), Terminal narrowed to 40 cols and scrolled right (`2,861/76,736` px diff) then approved (`ok_term`), `4/4` blocks intact. Inline Claude Code disabled terminal mouse mode (`?1000h` absent); live SGR mouse-menu check on the same frozen binary at scrolled `col0 = 42` selected `OPTION_2` under the pointer (`col = 80, row = 13`, `0` `SIGWINCH`). | **pass**: `0` `SIGWINCH`, `30x120`, Conversation card detected and approved (`ok_conv`), Terminal narrowed to 40 cols and scrolled right (`10,535/148,680` px diff) then approved (`ok_term`). Inline Codex (`--no-alt-screen`) disabled terminal mouse mode (`?1000h` absent); live SGR mouse-menu check on the same frozen binary at scrolled `col0 = 42` selected `OPTION_2` under the pointer (`col = 80, row = 13`, `0` `SIGWINCH`). | **pass**: `0` `SIGWINCH`, `30x120`, Conversation card approved (`ok_conv`), 40-col Terminal scrolled right (`1,147/102,384` px diff) and approved (`ok_term`). Inline mode kept `?1000h` off; live SGR mouse-menu check on the same frozen macOS binary at `col0 > 0` selected `OPTION_2` under the pointer (`col = 81, row = 13`, `0` `SIGWINCH`). | **pass**: `0` `SIGWINCH`, `30x120`, Conversation card approved (`ok_conv`), 40-col Terminal scrolled right (`5,686/102,384` px diff) and approved (`ok_term`). Inline `--no-alt-screen` kept `?1000h` off; live SGR mouse-menu check on the same frozen macOS binary at `col0 > 0` selected `OPTION_2` under the pointer (`col = 81, row = 13`, `0` `SIGWINCH`). | - |
| 5. Restart restore in each view | **pass**: Conversation restore started at `30x120` with `0` `SIGWINCH` and resumed blocks intact. Terminal restore followed the documented entry-latch rule (`27x75`) until switching back to Conversation view latched `30x120` (`1` resize). | **pass**: Conversation restore started at `30x120` with `0` `SIGWINCH`. Terminal restore followed the documented entry-latch rule (`21x75`) until switching back to Conversation view latched `30x120` (`1` resize). | **pass**: Conversation restore started at `30x120` with `0` `SIGWINCH` and resumed blocks intact. Terminal restore followed the documented entry-latch rule (`13x118`) until switching back to Conversation view latched `30x120`. | **pass**: Conversation restore started at `30x120` with `0` `SIGWINCH`. Terminal restore followed the documented entry-latch rule (`13x118`) until switching back to Conversation view latched `30x120`. | - |
| 6. Detach, resize detached window narrow, reattach | **pass**: `0` `SIGWINCH`, `30x120`, detached window created, resized narrow, and reattached cleanly (`1` window), `4/4` blocks intact. | **pass**: `0` `SIGWINCH`, `30x120`, detached window created, resized narrow, and reattached cleanly (`1` window), blocks intact. | **pass**: `0` `SIGWINCH`, `30x120`, detached window created (`2` windows), resized narrow (`1088 -> 828 px`), and reattached cleanly (`1` window), blocks intact. | **pass**: `0` `SIGWINCH`, `30x120`, detached window created (`2` windows), resized narrow (`1088 -> 828 px`), and reattached cleanly (`1` window). | - |
| 7. Fullscreen in and out | **pass**: exact `2` resizes (`30x120 -> 56x200` on `F11`, `56x200 -> 30x120` on `Escape`), `4/4` blocks intact. | **pass**: exact `2` resizes (`30x120 -> 56x200` on `F11`, `56x200 -> 30x120` on `Escape`), blocks intact. | **pass**: exact `2` resizes (`30x120 -> 50x180 -> 30x120`), blocks intact. | **pass**: exact `2` resizes (`30x120 -> 50x180 -> 30x120`). | - |
| 8. Model picker overlay in a 15-row panel | **pass**: `0` `SIGWINCH`, `30x120`, body shortened to `782x258 px`, `/model` overlay visible, navigated, and dismissed cleanly, `1/1` blocks intact. | **pass**: `0` `SIGWINCH`, `30x120`, body shortened to `794x156 px`, `/model` overlay visible, navigated, and dismissed cleanly, `1/1` blocks intact. | **pass**: `0` `SIGWINCH`, `30x120`, body shortened to `957x260 px`, `/model` overlay visible (`29,166/226,719` px diff), navigated, and dismissed cleanly. | **pass**: `0` `SIGWINCH`, `30x120`, body shortened to `957x260 px`, `/model` overlay visible (`145,166/226,719` px diff), navigated, and dismissed cleanly. | - |

## 3. Defects

- None found.

## 4. Deviations from the procedure

- **Step 4 mouse reporting in inline agent modes:** Real Claude Code (with
  `CLAUDE_CODE_DISABLE_ALTERNATE_SCREEN=1`) and real Codex (with
  `--no-alt-screen`) did not enable terminal mouse reporting (`?1000h` /
  `?1006h`) during permission prompts on either platform. Both prompts were
  answered in Terminal view at `col0 > 0` via the waiting prompt bar, and a
  separate SGR mouse-reporting 3-option picker on the same frozen Linux binary
  (`col = 80, row = 13`) and the same frozen macOS binary (`col = 81, row = 13`)
  confirmed that clicking `OPTION_2` under the pointer at `col0 > 0` selected
  `OPTION_2` with `0` `SIGWINCH`.
- **Owner settings store:** No real user settings store was modified during
  either run. The orchestrator must sync the hub settings store after the pull
  request merges.

## 5. Cleanup

- Disposable Linux private homes, synthetic repositories, Xvfb and openbox
  sessions, and temporary gate logs: deleted after verification.
- Disposable macOS build checkouts, private homes, private tool directories,
  synthetic repositories, and gate logs: deleted after verification; the
  pre-existing Horizon server process and real user settings store stayed
  untouched.
- Linux seed directory: untouched (modification timestamp verified unchanged).

## 6. Evidence

- Frozen Linux candidate binary SHA-256:
  `0b958229dfca5500986ef2ecd729450493255da53da29d4f856ed1f1d24d2bc7`.
- Frozen macOS ARM64 candidate binary SHA-256 (real-agent gate):
  `fd91e25fc8bbb29501d70a0aaa00b2edcaec34343c8cf8ce9e0d426ca86a3db7`
  (build/test/migration candidate:
  `ac48ccc1cc89a35826d699eeb9383cea67d357b4d0b4ea73d5c4440e0d0e117c`).
- Synthetic PR GIF (`feature-pty-width-default.gif`, `2,515,637` bytes, 6 fps,
  1000 px wide) SHA-256:
  `98643da2a4cee86b9783f11f88132fd2c9adae5dbadfb88c7e39488a070ef2ea`.
- All private screenshots, JSON gate outputs, and raw PTY traces were inspected
  locally and kept out of the repository; secret scans on both platforms found
  `0` matches.
