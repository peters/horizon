---
name: horizon-ui-profiling
description: Diagnose Horizon desktop startup and input latency from local UI timing captures.
---

Start a fresh window with `./horizon --profile-ui` or observe an existing profiled
window with `python3 scripts/ui-stalls.py --follow`. Use `--file PATH` on the
reader to select a run when a developer and an isolated test use different windows.

Compare open-menu and closed-menu pass summaries under the same input workload.
Match panel events with the UI phase at the same application time. UI callbacks,
native redraw and input-to-redraw durations overlap. A redraw ends when the
native handler returns. It cannot establish when the compositor presented a
frame. Check dropped sample counts before attributing a missing event.

Use the repository's desktop profiling procedure for a repeatable isolated
test. Keep real workstation captures local.

If input falls behind after a Ctrl-click, use [UI-07](../../../docs/testing/procedures/desktop-latency-profile.md#ui-07--input-after-a-ctrl-click).
Compare a plain click and a Ctrl-click with continuous pointer movement.
Check when the terminal gets each key. A fast redraw can still show old
input. Keep focus on the window until the measurement ends. A focus
change clears the timing state of the click queue. For a missing file on
a home, also check [FOPEN-02](../../../docs/testing/procedures/sync-mirror-file-open.md#62-fopen-02--files-that-the-home-does-not-send).

For a delay after a **Text size** choice, use
[CV-84](../../../docs/testing/procedures/conversation-view.md#63-drawing).
Compare the message and the draft in the frame that selects the size
with the next frame. Repeat with **Turns** in view. Keep the same
history and panel width for each pair of measurements.

If workspace rows appear to flash, record two seconds of the isolated sidebar
while two terminals write output. Under `By last activity`, rows that show
`<1m` keep board order. Compare their positions frame by frame. Use
[the sidebar procedure](../../../docs/testing/procedures/sidebar-workspace-rows.md#69-stable-rows-during-terminal-output)
to check the transition when one terminal stops.
