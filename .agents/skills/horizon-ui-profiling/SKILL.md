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

If workspace rows appear to flash, record two seconds of the isolated sidebar
while two terminals write output. Under `By last activity`, rows that show
`<1m` keep board order. Compare their positions frame by frame. Use
[the sidebar procedure](../../../docs/testing/procedures/sidebar-workspace-rows.md#69-stable-rows-during-terminal-output)
to check the transition when one terminal stops.
