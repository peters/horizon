# UI tests and smoke tests

Read this page before you start Horizon for a test, record a GIF, or ask another machine for a smoke test. The routing table in [`AGENTS.md`](../../AGENTS.md#read-before-you-start) links to it.

## Isolated UI Testing

- Run interactive Horizon UI tests on a task-owned isolated desktop with private application state so automation cannot interfere with the developer's active desktop or Horizon sessions. On Linux, use the [local isolated desktop fixture](../../scripts/device-smoke/README.md#isolated-desktop-fixture) (`python3 scripts/device-smoke/serve.py --native-view`) and connect an external VNC viewer to the `vnc_address` in `lab.json` when watching live. Unit tests, headless integration tests, and static checks do not need an isolated desktop.
- Run parallel application scenarios on distinct task-owned displays, ports, private state, and evidence directories. Freeze candidate executables before launching and verify the actual application child PID and executable hash.
- Keep internal application names, workflows, screenshots, videos, and operational details out of public issues, PRs, logs, and attachments. Public demonstrations use generic synthetic fixtures only.
- Browser-page interaction uses the `horizon-browser` skill's public `browser_*` tools.
- For visible feature additions or behavior changes, capture a short video or screenshots scoped to the isolated test desktop, keeping finalized evidence private until publication is authorized, except the PR GIF described next, and record the candidate binary/commit and scenario with it.
- Every PR whose work changes the UI shows the final feature as an animated GIF at the top of its body. Record it from the task-owned isolated desktop, never from the developer's desktop, on the final candidate binary, and record that binary's hash in the PR. Walk the whole feature end to end, convert it with a two-pass `ffmpeg` palette (`palettegen`, then `paletteuse`; about 6 fps and 1000 px wide, sped up as needed) and keep it under 10 MB. Inspect its frames before publishing: generic fixtures and synthetic content only, with no credentials, tokens, private repository content, customer data, or real network details. Upload it with `--attach` on `gh pr create` or `gh pr edit` (gh 2.99.0 or newer), which place it in the body, referencing it there as `![what it shows](./feature.gif)` so `gh` rewrites the link, then verify with `gh pr view <PR#> --json body` that the body holds a `github.com/user-attachments` URL. Never commit the GIF to the repository and never open github.com in a browser to attach it; if the upload fails, keep the file at its task-owned path and report the blocker. Attach screenshots the same way, or with `gh pr comment --attach` in a comment, when a still state needs a closer look. A PR without UI changes says in its body why no GIF applies. A push that changes what the GIF shows makes it stale: record and attach a new one on the new head.
- Close the exact test window normally and clean up only fixture-owned processes and state. Preserve the developer's Horizon, terminals, and desktop throughout the test.

## Cross-Machine Smoke-Test Handoff

Multi-machine validation (e.g. macOS/Metal on one box, Linux/CUDA on another) is coordinated **through PR comments**, so agents on different machines can hand work to each other asynchronously:

- The implementing agent opens the PR, adds or updates the STE procedure under `docs/testing/procedures/`, and posts a comment:
  `SMOKE-TEST REQUEST <machine/os> — plan: docs/testing/procedures/<file>.md — scope: <which lanes>`
- The executing agent on the target machine checks out the PR branch, runs its lane of the plan, **fixes what it can and pushes those commits to the PR branch**, then replies with a report:

  ```
  SMOKE-TEST REPORT (<machine/os>)
  - <step>: pass | fail — short note
  - ...
  Summary: <what was fixed, what remains, anything the next agent must know>
  SMOKE-TEST: DONE
  ```

  The final line must be exactly `SMOKE-TEST: DONE` — waiting agents poll the PR for that marker. Never put the marker in a REQUEST comment; only in a completed REPORT.
- Any agent may then post a further `SMOKE-TEST REQUEST` (more scope, another machine) and the loop repeats — request → report → request → report — until every requested lane passes and the PR is ready.
- An agent resuming work on a PR must read the newest `SMOKE-TEST REPORT` comment before continuing.

## Smoke Test Reliability

- Treat motion-sensitive UI bugs as motion-sensitive validation problems: detached-window drag, resize feedback, hover jitter, and oscillation bugs are not reliably caught by still screenshots alone
- When a bug depends on live movement, capture a short video from the isolated test desktop; use high-frequency native window position traces for precise movement assertions and screenshots as supporting evidence. Scope any native recorder to the test desktop, never the developer's active desktop.
- If multiple Horizon processes may be running, scope automation and inspection to the exact PID under test. Do not target windows by application name alone; mixed-process sampling can produce false passes and false failures
- For detached-window smoke tests, verify the exact path being fixed. If the bug is in restore/relaunch behavior, seed or inspect the persisted runtime state and relaunch into that state instead of only testing fresh detach flows
- Prefer repeatable native-window assertions over visual guesswork: sample outer window position before, during, and after drag/resize to confirm the window moves monotonically and does not snap back, alternate between coordinates, or keep replaying a saved restore position
- Validate the exact branch or commit that will be pushed. If you use a merge-test worktree or disposable checkout for diagnosis, rerun the decisive smoke pass in the final branch/worktree before concluding the PR is fixed
- Window titles may lag behind state changes or differ across restore paths. When automating detached-window tests, identify the root and detached windows by PID plus non-root window membership rather than by title string alone when possible

## UI Launch Troubleshooting

- If Horizon "doesn't launch", first distinguish a crash from an unmapped window: `ps -C horizon` then `xwininfo -root -tree | rg Horizon`
- When `xwininfo -id <window-id> -stats` reports `Map State: IsUnMapped`, the process created a root window but the desktop never surfaced it; inspect first-frame UI/input code before blaming PTY startup
- When the map state is `IsViewable`, treat it as a focus, placement, or window-manager issue instead of a launch failure
