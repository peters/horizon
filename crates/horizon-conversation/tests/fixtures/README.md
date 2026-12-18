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

## Agy 1.6 running command

`agy-running-task.txt` and `agy-ran-task.txt` are two screens from Agy
1.6.0 at 110 columns, with the SGR colors of `tmux capture-pane -e`. The
synthetic request asked Agy to run a counting loop in the foreground. The
first screen shows the `● Running` tool row and the task strip
`● [18:07:26] <command> running` between the composer and the footer
rule. The second screen shows the `● Ran` row after the command ended,
without the task strip. The start banner with the account and the folder
is omitted, and the credit count in the footer is changed. Keep the
control bytes and line endings. See `CONV-143`.

## Codex 0.178 background terminals

`codex-background-queue-previews.txt` and
`codex-background-queue-status.txt` are two screens from Codex 0.178.0
at 120 columns and 30 rows, with the SGR colors of `tmux capture-pane -e`.
The synthetic request asked two questions and started a long `sleep`.
The status row has the note ` · 1 background terminal running · /ps to
view · /stop to close` after the interrupt hint. The first screen shows
the previews directly above the status. On the second screen, replies
are between the previews and the status. The two status rows of the
footer with the model and the folder are omitted.

## Codex 0.178 with a color theme

The `codex-themed-*.txt` screens follow the layout of Codex 0.178.0 in a
terminal with a color theme, at 126 columns. The text is synthetic. The
program writes its bold keys (`esc`, `shift+←`, `›`) in the theme's
neutral text color `224;230;241`, not in the default color. The input
field is a band with the background `43;47;55`; the `-rule` screen
draws it between two horizontal lines. `-working` screens show only the
live status. `-detail` screens add the dim command row
`  └ /bin/bash -lc '…` below the status. `-queue` screens show a queued
group with only the count `? 3 questions` and the hint `shift+← to
answer`, without question previews. A tool result is directly above the
status. Two footer rows follow the field. See `CONV-127`.

## Codex 0.178 compaction and a single question

`codex-compaction-queue-previews.txt`,
`codex-compaction-queue-hidden.txt` and `codex-queue-opened-one.txt`
are screens from Codex 0.178.0 at 120 columns, with the SGR colors of
`tmux capture-pane -e`. A low automatic compaction limit made Codex
compact its context while one question waited. The synthetic request
asked one question, `Which fruit?`, with the choices Apple and Pear,
then ran short `seq` commands. The first screen has the preview, many
compaction rows and the two-row compaction status above the queue. The
second screen is the last rows of the same capture, without the
preview. The third screen shows the form after `Shift+Left`. The two
status rows of the footer with the model and the folder are omitted.
One unrelated agent row and its empty row are omitted from the first
screen. See `CONV-127` and `CONV-128`. The bold reverse-video selected
row and the bold `enter` hint of the third screen are the styles that
the choice card of `CONV-128` requires.

## Claude Code 2.1.351 question form

`claude-ask-tabs-2-1-351.txt` is a question form of Claude Code
2.1.351 with two tabs, with the SGR colors of `tmux capture-pane -e`.
The synthetic request asked for a color and a shape. The excerpt omits
the start screen.
