---
procedure: conversation-real-agents.md
candidate_commit: ab0515002c21fb07347b9f0088f3e6b839720f00
candidate_sha256: 0bc34ee611cf84a3fd34f002d1b43828e50334adb32fde99a782eb30cd29fa76
date: 2026-12-09
lanes: [claude-code-2.1.340, codex-0.174.0]
issue: https://github.com/peters/horizon/issues/2306
---

# Conversation view real-agent test report, 2026-12-09

## 1. Summary

Four real-agent rounds ran on 2026-12-08 and 2026-12-09 against real Claude
Code 2.1.340 and real Codex 0.174.0 on isolated Linux desktops. The rounds
found and drove merged fixes for single and multi-question cards, permission
cards, unlabeled code blocks, Codex working detection, missing pictures, Stop
restored-prompt recovery, stale Claude Code badges and scroll tail release.

Four follow-up pull requests remain open after Round 4 verification:
`#2436` (narrow-wrap chrome and diagrams), `#2437` (Claude Code redraw
deduplication and local-command hiding), `#2463` (composer Stop control) and
`#2464` (working state by position and positive structure). Agy, Grok, Pi,
OpenCode and Kilo Code were not checked with real programs in these rounds.

## 2. Candidate builds tested

Each build used a frozen Linux debug candidate of `horizon` on an isolated
`Xvfb` desktop with private state and synthetic `tide-pool` repositories.

| Round / lane | Date | Commit | Candidate SHA-256 | Pull request |
|---|---|---|---|---|
| Round 1 (baseline) | 2026-12-08 | `origin/main` | `39ee561ae3c19f828d28a63df9c9bdb83e01834dcc9959a927ce906c83d0b1ad` | Baseline |
| Round 2 (post `#2406`, `#2407`) | 2026-12-09 | `6428f24eb` | `1b8099cecd91952ebc557b3983fe3944ca0b7b0d43f78395c74c5a9be5969355` | `#2399`, `#2402`, `#2406`, `#2407` (merged) |
| Round 3A (post `#2408`-`#2411`) | 2026-12-09 | `6a3b0d966` | `bb3b5a35b5b71ee71e2a2580f13547a1ae0ecc4322d06cb46c0ed0dc5bbb6560` | `#2408`, `#2409`, `#2410`, `#2411` (merged) |
| Round 3B (post `#2415`, `#2416`) | 2026-12-09 | `5121260fd14a705894fb8b86e906987c959c4f3c` | `1c8d923e05ec1070e1bbf61d50283eaafe11dcda769c552726f31d5f72e71577` | `#2415`, `#2416` (merged) |
| Round 4: Badges Run 1 | 2026-12-09 | `f7adbcfca` | `0c114fd3a104c6723cec0917ccd024248a1290e32355a5428f7f3e9da9a03c8f` | `#2422` (superseded) |
| Round 4: Badges Run 2 | 2026-12-09 | `f166aa855` | `534f4ca328656e5fb29bb5d40825f3bf378554d7468869b224fc8d9910186e69` | `#2422` (merged) |
| Round 4: Stop recovery | 2026-12-09 | `b3d64f1b8` | `cf8882f4c013b586efa33c7d5757b02659229c1f75f30d872de02c83dd2a88ed` | `#2451` (merged) |
| Round 4: Narrow wrap Run 1 | 2026-12-09 | `ee467d1d0` | `d0d4b73ea22167d80d97f6d8347d299294e518762fab821e0e853268e7ac8fef` | `#2436` (open) |
| Round 4: Narrow wrap Run 2 | 2026-12-09 | `0c71cdb1d` | `83bd347eb8772641b4070cc4656694dc0ee44abb553a1f30b87f4ff9137229b4` | `#2436` (open) |
| Round 4: Claude history Run 1 | 2026-12-09 | `9d38f805b` | `26607638b74174cf32de7e6a178141fd8dc5c4860d33eaffc121ef7c8d795ac5` | `#2437` (open) |
| Round 4: Claude history Run 2 | 2026-12-09 | `e4fb196ed` | `132c84e09128a05fd2525f833690d469708ac6062e439fa99311d7e23cc2fa94` | `#2437` (open) |
| Round 4: Claude history Run 3 | 2026-12-09 | `f4d8fcfd8` | `95ec08c84936229ce054333ba783a51f46f0618f36e2955717140fa2e1df918a` | `#2437` (open) |
| Round 4: Claude history Run 4 | 2026-12-09 | `765000423` | `e30ebe61354a456969e1bb57fc5d4a385c71e8016abcc039fdd6ed6188bdcde9` | `#2437` (open) |
| Round 4: Composer Stop Run 1 | 2026-12-09 | `e10ebe9d4` | `0fc11a57e555bf9a227e25d64c942785ed0ded695bb555e0ebfc878828de5c30` | `#2463` (open) |
| Round 4: Composer Stop Run 2 | 2026-12-09 | `06a07d355` | `2b51c9bacf01444a063c91d0719c9ff9c4518f609cf667d0c6bcedca50b481ee` | `#2463` (open), `#2464` (open) |
| Round 4: `origin/main` baseline | 2026-12-09 | `ab0515002` | `0bc34ee611cf84a3fd34f002d1b43828e50334adb32fde99a782eb30cd29fa76` | `#2458` (merged) |

## 3. Results

### 3.1 Results per task and program

| Task ID | Program | Result | Note | Defect / PR |
|---|---|---|---|---|
| `CRA-01` | Claude Code 2.1.340 | fail | Plain Markdown, tools, idle FPS, 17/17 badge cases (`#2422`), false Working and `kill -9` passed. On `#2463`/`#2464` Run 2, the ASCII `*` spinner frame with a 5-line draft in Claude's own input box caused 9/32 false Idle dropouts. | `#2407` (merged), `#2422` (merged), `#2463` (open), `#2464` (open) |
| `CRA-01` | Codex 0.174.0 | pass | With default preset `--no-alt-screen`, Markdown, `Explored`/`Ran` tools, false Working (Run 2 fixed Run 1 stuck Stop), 0/239 false Idle dropouts across all turns and `kill -9` passed. Without `--no-alt-screen`, Codex enters alternate screen. | `#2409` (merged), `#2463` (open), `#2464` (open) |
| `CRA-02` | Claude Code 2.1.340 | fail | All 10 Stop recovery cases (`#2451`: early Stop, streaming Stop, tool Stop, draft Swap/Dismiss/history, wrapped prompts, 3-line UTF-8) passed. On `#2463`/`#2464` Run 2, rapid trailing `Esc` presses after fast idle return opened Rewind. | `#2443` (merged), `#2448` (merged), `#2451` (merged), `#2463` (open), `#2464` (open) |
| `CRA-02` | Codex 0.174.0 | fail | All 10 Stop recovery cases (`#2451`) passed with zero doubled prompts and ignored placeholder text. On `#2463`/`#2464` Run 2, rapid trailing `Esc` presses after fast idle return opened Codex Rewind. | `#2443` (merged), `#2448` (merged), `#2451` (merged), `#2463` (open), `#2464` (open) |
| `CRA-03` | Claude Code 2.1.340 | fail | `/model` chip, `/status`, `/config`, Rewind overlay, spoof resistance, inline `/model`/`/effort` and cut-off fence passed on `#2437` Run 4 (318/322 recordings better or equal to `origin/main`). Four `61 -> 120` resize recordings regressed (`cand=6 > main=5`) by leaking `/effort low` and a second `/model`. | `#2406` (merged), `#2437` (open) |
| `CRA-03` | Codex 0.174.0 | pass | Fresh model chip from footer, neutral `/model` **Agent menu** card and chip update after confirmation passed at 120, 80, 62 and 40 columns on `#2409` and `#2436` Run 2. | `#2409` (merged), `#2436` (open) |
| `CRA-04` | Claude Code 2.1.340 | pass | Bash, Edit, Write-outside, WebFetch, Plan approval, Enter guard, single-question, multi-select, tabbed multi-question and unfocused `Esc` badge clear passed. Review cursor mismatch from Round 3 was fixed in `#2433`. | `#2406`, `#2407`, `#2410`, `#2415`, `#2422`, `#2433` (all merged) |
| `CRA-04` | Codex 0.174.0 | fail | Bash and Edit permission cards, `Environment:`/`Reason:` separation, Enter guard and click/key `1` approval passed at 120, 80 and 62 columns. At 40 columns (`#2436` Run 2), the permission title and body still mixed into the command box. | `#2409` (merged), `#2436` (open) |
| `CRA-05` | Claude Code 2.1.340 | pass | Existing `sample.png`, newly created `tide_chart.png` and composer `+` file attachment read-back all passed. | `#2408` (merged) |
| `CRA-05` | Codex 0.174.0 | pass | Existing `sample.png` and newly created `tide_chart.png` both embedded cleanly after `#2408` fixed missing-picture re-check. | `#2408` (merged) |
| `CRA-06` | Claude Code 2.1.340 | pass | 60+ turns kept Turn 1 intact, wheel and thumb scroll stayed pinned while streaming, **Jump to live** worked, `/compact` and `/clear` passed. Keyboard scroll keys (`Page_Up`, `Page_Down`, `Home`, `End`) did not scroll. | `#2411` (merged), `#2457` (merged), `#2458` (merged) |
| `CRA-06` | Codex 0.174.0 | pass | 60+ turns kept Turn 1 intact, wheel and thumb scroll stayed pinned, `/compact` and `/new` passed. Keyboard scroll keys (`Page_Up`, `Page_Down`, `Home`, `End`) did not scroll. | `#2409` (merged), `#2458` (merged) |
| `CRA-07` | Claude Code 2.1.340 | fail | Dark/light themes, dual concurrent panels, zoom 0.6 to 1.5 and live resize during streaming passed. At 62 and 40 columns (`#2436` Run 2), a box-drawing code block became an empty table and live resize duplicated turns. | `#2436` (open), `#2437` (open) |
| `CRA-07` | Codex 0.174.0 | fail | Dark/light themes, dual concurrent panels and zoom 0.6 to 1.5 passed. Wrapped `Tip:` leaked at 40 to 100 columns, 50-column update box leaked, `Edited` diff did not fold and box-drawing code blocks lost borders at 62 and 40 columns. | `#2436` (open) |
| `CRA-08` | Claude Code 2.1.340 | pass | Reopen with `--resume` started cleanly in Conversation view, hid start notices, kept the model chip and recalled `BARNACLE_42`. | `#2411` (merged) |
| `CRA-01` to `CRA-07` | Agy, Grok, Pi, OpenCode, Kilo Code | blocked | Not checked with real programs: Agy needed the operator's own sign-in, Grok requested browser approval and entered alt-screen, Pi lacked its executable on the test machine, and OpenCode and Kilo Code were not installed. | None |

## 4. Defects and pull request status

### Fixed and merged on `origin/main`

- `#2399`, `#2402`, `#2406`, `#2407`: fixed single-question cards, neutral
  **Agent menu** cards, permission card layout, unlabeled SGR code blocks,
  start-screen fallback tab highlight and idle FPS readout.
- `#2408`, `#2409`, `#2410`, `#2411`: stopped per-frame focus bytes, added
  missing-picture re-check, fixed Codex working state, `/model` overlay,
  initial model chip, `Explored`/`Ran` tool folds and permission fields, and
  fixed Claude Code Plan approval, WebFetch, `/clear` and `/compact`.
- `#2415`, `#2416`, `#2433`: added Claude Code multi-question tab cards, fixed
  Review cursor alignment and clickable tabs, and fixed background agent count.
- `#2422`: cleared stale Claude Code `Needs you` and `Working` badges after
  interrupted questions and tools, both focused and unfocused, without dropping
  `Working` during streamed prose.
- `#2443`, `#2448`, `#2451`: recovered stopped prompts on Claude Code without
  doubling or losing drafts, added the non-empty terminal input guard, and
  split the Codex interrupt notice outside the person bubble.
- `#2457`, `#2458`: cleared Claude Code history when notices or an open fence
  precede `/clear`, and fixed scroll tail release, revision anchoring, canvas
  wheel leak and the **Jump to live** strip.

### Open pull requests

- `#2436` (open): narrow-wrap handling for Codex and Claude Code. Remaining
  failures from Run 2: Codex wrapped `Tip:` continuation at 40 to 100 columns,
  Codex 50-column update box, Codex 40-column permission title and body, Codex
  unfolded `Edited` diff, and box-drawing code blocks swallowed or stripped at
  40 and 62 columns in both agents.
- `#2437` (open): Claude Code overlay redraw deduplication, scrolled start
  notices and Rewind overlay. Remaining failure from Run 4: 4 recordings after
  `61 -> 120` resize leaked `/effort low` and a second `/model` (`cand=6` vs
  `origin/main` `5`).
- `#2463` (open) and `#2464` (open): composer Stop control and working state
  by position and positive structure. Remaining failures from Run 2: Claude
  Code ASCII `*` spinner frame with a 5-line draft caused 9/32 false Idle
  dropouts, and rapid trailing `Esc` presses after fast idle return opened
  Rewind on both agents.

## 5. Known limits that remain

- **Doubled agent or turn blocks on redraw or streaming**: full-screen Ink
  redraws on resize or mid-banner repaints on Claude Code can still duplicate
  blocks in Conversation view (tracked in open PR `#2437`).
- **Narrow panels**: at 40 to 62 columns, wrapped start-screen tips, split
  50-column Codex update boxes, Codex 40-column permission headers, unfolded
  Codex `Edited` diffs and box-drawing code blocks need the fixes in open PR
  `#2436`.
- **Stale badges after Stop**: fixed for Claude Code in `#2422`, but agents
  that emit no post-interrupt hook (for example Codex `request_user_input`
  cancelled with `Esc`) can still keep a stale badge until the next turn.
- **Codex alternate screen default**: Codex 0.174.0 enters alternate screen by
  default. Horizon's default Codex preset passes `--no-alt-screen`; custom
  Codex presets without that flag fall back to Terminal view.
- **Keyboard scroll keys**: `Page_Up`, `Page_Down`, `Home` and `End` do not
  scroll the Conversation view yet; wheel scroll, thumb drag and
  **Jump to live** work.
- **Unchecked agent kinds**: Agy, Grok, Pi, OpenCode and Kilo Code were not
  checked with real programs.

## 6. Deviations from the procedure

- Round 1 launched Codex from a bare panel config without the default preset's
  `--no-alt-screen` argument. Rounds 2 to 4 used the default preset with
  `--no-alt-screen` checked in `/proc/<pid>/cmdline`.
- Several Round 4 runs tested single pull requests against targeted subsets of
  `CRA-01` to `CRA-08` plus an `origin/main` baseline binary on the exact same
  recordings.

## 7. Cleanup

- All test processes (`horizon`, agent child processes, `openbox`,
  `dbus-daemon`, `Xvfb`) were stopped by exact PID after each run.
- All private homes holding sign-in copies, temporary build directories,
  frozen candidate copies and temporary logs were deleted on the test machine
  after each run.

## 8. Evidence

Sanitized screenshots and terminal recordings from all four rounds live in the
private review workspace outside this repository. No host names, user names,
private paths, pod names or tokens appear in this report.
