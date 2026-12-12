# Conversation terminal fixtures

The files in `terminal/` contain recorded terminal text of the seven supported
agent kinds. Each file uses synthetic content only.

Later tests compare conversation readers against these files. Do not edit a
fixture file unless the test contract changes.

## Codex questions that can wait

`codex-queued.pty` has four synchronized output frames from Codex 0.177.3
in default mode. The synthetic request asked for a badge color and shape.
Two runs of `script -q -c` recorded the same request. The first pair of
frames shows the full redraw at 120 columns and 30 rows and the update
from 20 to 19 seconds. The second pair shows a redraw after the countdown
and the form that opened with `Shift+Left`. The excerpts omit the start
screen, folder, request and unrelated footer. Empty rows keep the cursor
positions of the recording. Keep the control bytes and line endings.
See [CV-132](../../../../docs/testing/procedures/conversation-view.md).
