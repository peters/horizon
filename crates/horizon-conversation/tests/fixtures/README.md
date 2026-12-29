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
screen. See `CONV-127` and `CONV-128`.

## Claude Code 2.1.351 question form

`claude-ask-tabs-2-1-351.txt` is a question form of Claude Code
2.1.351 with two tabs, with the SGR colors of `tmux capture-pane -e`.
The synthetic request asked for a color and a shape. The excerpt omits
the start screen.

## Claude Code 2.1.355 question rows

The `claude-2-1-355-*.txt` files are question forms of Claude Code
2.1.355 at 100 columns, with the SGR colors of `tmux capture-pane -e`.
The synthetic requests asked for fruits and colors. The excerpts omit
the start screen. The name tells where the terminal cursor is.

- `multi-*` is one multi-select question: on an option (`open`), on the
  empty own-answer row (`own-empty`), on the typed answer (`own-filled`),
  after `Up` from the typed answer (`own-left`) and on the `Submit` row
  (`submit-row`).
- `single-own-empty` is a single-choice question with the cursor on the
  empty own-answer row.
- `tabs-*` is a form with two multi-select questions: the first question,
  its typed answer, its `Next` row, the second question and the last page
  with the answers.
- `review-empty`, `tabs-review-empty` and `tabs-review-partial` are the last
  page when one question, two questions or one of two questions have no answer.
- `command-60-columns` is a permission prompt for a long shell command at 60
  columns. The second answer has five rows.

## Codex 0.179.0 questions

The `codex-0-179-0-*.txt` files are screens of Codex 0.179.0 with the SGR
colors of `tmux capture-pane -e`. The capture writes a color one time for
many rows, so each row here repeats the color that is active at its start.
The width is 60 columns when the name says so, and 100 columns otherwise. The
synthetic requests asked for a color or a fruit. The excerpts omit the start
screen.

- `queue-after-message` is a waiting question directly below the message.
- `queue-long-60-columns` is a waiting question with choices of several rows.
- `form*` is the form after `Shift+Left`. In `form-other-*` the cursor is on
  the `Other` row, which is empty or holds typed text of one or two rows.
  `form-first-of-two` and `form-last-of-two` have a position row.
  `form-answered` is the screen after the answer. See `CONV-128`.

## Claude Code 2.1.355 code blocks

The `claude-2-1-355-code-*.txt` files are replies of Claude Code 2.1.355 at
120 columns, with the SGR colors of the terminal. A local test server sent
synthetic Markdown. The excerpts omit the request and the input field.

- `code-blocks` has 40 sentences, each with one code block. The languages are
  different, and many rows have no color. See `CONV-151`.
- `code-touching` has code blocks directly above and below text and lists.
- `code-on-marker-row` starts with code on the marker row.

## Codex 0.179.0 and Claude Code 2.1.355 text and code

The files are replies at 120 columns, with the SGR colors of the terminal. A
local test server sent synthetic Markdown. The excerpts omit the request and
the input field. See `CONV-152`.

- `codex-0-179-0-text-and-code` has paragraphs and lists with much inline
  code directly before and after code blocks.
- `codex-0-179-0-list-like-code` and `claude-2-1-355-list-like-code` have the
  same reply with YAML and a diff between text and a list.

## Claude Code 2.1.357 answered plans

The `claude-2-1-357-plan-*.txt` files are the history of Claude Code 2.1.357
after the answer to a plan, at 120 columns, with the SGR colors of the
terminal. A local test server sent synthetic plans. See `CONV-183`.

- `rejected-long` and `approved-long` have a plan that is longer than the
  panel. The first rows of the form are above the answer.
- `rejected-own-menu` is the same with a plan that has its own list, rules,
  table and menu.
- `rejected-short` has a plan that fits in the panel, so no row stays.

## Claude Code 2.1.358 answered command and file forms

The `claude-2-1-358-remnant-*.txt` files are the history of Claude Code 2.1.358
after the answer to a form that is longer than the panel, at 120 columns and 30
rows, with the SGR colors of `tmux capture-pane -e`. Each row has its full style.
The requests are synthetic, and the folder is `~/work`. See `CONV-342`.

- `command` is a refused command. `command-heading` and `command-three-rows` are
  shorter commands: only the heading, or the heading and three rows, stay.
- `command-of-agent` is a refused command of a background agent. The form stands
  in the middle of a reply.
- `create`, `create-wrapped` and `edit` are approved changes of files.
  `create-wrapped` has long lines and empty lines.

## Agy 1.6.2 forms

The `agy-1-6-2-*.txt` files are forms of Agy 1.6.2 with the SGR colors of
`tmux capture-pane -e`. The width is 60 columns when the name says so, and
100 to 120 columns otherwise. The synthetic requests asked for harmless
commands, for edits of a scratch repository and for a choice of fruits and
colors. The excerpts omit the start screen, and the folder is
`/home/demo/work`. One row of the model list is omitted.

- `command*`, `edit*` and `file-access*` are permission prompts. In
  `command-amend` the text field of the first answer is open.
- `question*`, `two-questions*` and `multi-select*` are question forms. In
  `multi-select-own-answer` the cursor is on the `Write-in` row, and in
  `own-answer-open` the text field of this row is open.
- `two-questions-answered` is the history after the answers.
- `model-menu` is the menu of `/model`, and `trust` is the question for a new
  folder. See `CONV-160`.

## Claude Code 2.1.357 and Codex 0.180.0 pastes in the input field

The `claude-2-1-357-field-*.txt` and `codex-0-180-0-field-*.txt` files are
screens with colors, in a window of 60 rows and 120 columns. A synthetic text
was pasted into an empty input field and not sent. The folder names are
synthetic and have the length of the recorded names. See `SYNC-183`.

- `field-empty` is the screen before the paste.
- `field-paste-7-lines`, `field-paste-4-lines` and `field-paste-1-line` have the
  placeholder of Claude Code with the number of line breaks.
- `field-paste-1100-chars` has the placeholder of Codex with the number of
  characters.
- `field-two-pictures` and `field-one-picture` have one placeholder for each
  picture. The pasted text was the quoted paths of the pictures. Codex got one
  paste for each path.

## Claude Code 2.1.358 clear command in the input field

The `claude-2-1-358-clear-menu-*.txt` files are screens with colors. The text
`/clear` stands in the input field, and no Enter was sent. The folder name is
synthetic. See `CONV-335`.

- `100-columns` and `50-columns` have the menu of the program below the field.
- `own-commands` has two more rows for the commands `/clear-notes` and
  `/a-clear` of the person.

Two more screens show the command after its Enter, with a slow `SessionEnd` hook:

- `claude-2-1-358-clear-waits-for-hook.txt` shows the program while it waits for
  the hook. The field is empty.
- `claude-2-1-358-clear-left-in-field.txt` is the screen after an Escape in that
  time. The context is clear, and `/clear` stands in the field again with a hint
  for a name.

## Claude Code 2.1.357 long forms

The `claude-2-1-357-*.txt` files are screens of Claude Code 2.1.357 at 120
columns, with the scrollback and without colors. A local test server sent
synthetic requests. See `CONV-182`.

- `plan-long` is a plan approval with 32 steps that is longer than 80 rows.
- `plan-own-menu` is a plan with its own numbered list, rules, table and menu.
- `command-long` is a command with a long body that has the text of a plan.
- `create-long` is a new file that is longer than 80 rows.
- `command-unnumbered` is the prompt with **No** and **Yes** without numbers.
- `auto-check-notice` is the notice that auto mode cannot check actions.

## Codex 0.180.0 menu of a command

The `codex-0-180-0-clear-menu-*.txt` files are screens with colors, at 100 and 50
columns. The text `/clear` stands in the input field, and no Enter was sent. The
menu of the program is above the field. The folder name and the model name are
synthetic. See `CONV-335`.

The `codex-0-180-0-ruled-*.txt` files are screens with colors, at 120 columns.
Codex draws its input field between two lines when the terminal answers the question
for its colors late. It keeps this form until it ends. `ruled-field-empty` has an
empty input field. `ruled-clear-menu` has the text `/clear` in the field and the menu
directly above the upper line. The time, the folder name and the model name are
synthetic.

## Codex 0.180.0 wrapped status line

The `codex-0-180-0-status-*.txt` files are screens of Codex 0.180.0 with colors,
in windows of 80, 60 and 45 columns. The input box holds synthetic text that was
not sent, and the status line below it has two rows. The folder names are
synthetic and have the length of the recorded names. The window with 45 columns
also shows the context in its status line. See `CONV-192`.

## Codex 0.180.0 sent pictures

The `codex-0-180-0-sent-pictures*.txt` files are screens of Codex 0.180.0 with
colors, in a window of 120 columns. Codex drew the messages and the replies of a
local test server. The input field at the end is empty. The folder names are
synthetic and have the length of the recorded names. See `CONV-73`.

- `sent-pictures` has messages with one, two and three pictures. Some have words
  before, between or after the pictures.
- `sent-pictures-wrapped` starts with eleven pictures. Its first row ends inside
  `[Image #11]`. The other two messages have no blank between their pictures, as
  after a paste from the clipboard.

## Claude Code 2.1.358 questions in plan mode

The `claude-2-1-358-plan-*.txt` files are screens of Claude Code 2.1.358 with
colors and with the scrollback. The start screen is not in the files. The name
of the home folder and the identifier in the path are synthetic and have the
length of the recorded text. See `CONV-193`.

- `plan-question` is an open question at 150 columns.
- `plan-question-60-columns` and `plan-question-40-columns` have the path on more
  than one row.
- `plan-question-tabs` has two questions below a reply, at 100 columns.
- `plan-answered-60-columns`, `plan-answered-100-columns` and
  `plan-answered-redraw` are histories after the answer. The panel had 10 or 12
  rows, so the label and the start of the path stay in the scrollback. In
  `plan-answered-redraw` the end of the message is there two times.

## Claude Code 2.1.358 expanded MCP calls

The `claude-2-1-358-mcp-calls-*.txt` files are screens of Claude Code 2.1.358
with colors, in verbose mode, at 60 and at 100 columns. The start screen is not
in the files. A local test server gave the replies, and a small local MCP server
with the name `demo` gave the results. The first five prompts have calls. The
last four prompts have replies with the same words as a call. See `CONV-317`.

## Claude Code 2.1.358 call arguments

The `claude-2-1-358-call-arguments-*.txt` files are screens of Claude Code
2.1.358 with colors, in verbose mode, at 60 and at 100 columns. The start screen
is not in the files. A local test server gave the replies, and all names and
addresses are synthetic. The first five prompts have calls with an argument of
some rows. The last three prompts have replies that start with a name and a
bracket. See `CONV-318`.

## Claude Code 2.1.358 message times

The `claude-2-1-358-message-times-*.txt` files are screens of Claude Code 2.1.358
with colors, in the detailed transcript, at 60 and at 100 columns. A right-aligned
row with the time and the model is above each text message. The start screen and
some prompts are not in the files. The footer of the detailed transcript is
replaced by the empty input field of the same program at the same width. A local
test server gave the replies. The reply to `[stamp]` and the command of
`[stampout]` write the same words themselves. See `CONV-319`.

## Claude Code 2.1.358 thinking

The `claude-2-1-358-thinking-*.txt` files are screens of Claude Code 2.1.358 with
colors, in the detailed transcript, at 60 and at 120 columns. The full text of
each thinking is below a prompt, a reply or a tool result. The 60-column file ends
with the footer of the detailed transcript. In the 120-column file, the empty
input field of the same program replaces it. The start screen and some prompts are
not in the files. A local test server gave the replies. The turns with `quote` in
their name write the marker of a thinking themselves. See `CONV-321`.

## Claude Code 2.1.358 forms that ask to proceed

The `claude-2-1-358-mcp-prompt-*.txt`, `claude-2-1-358-web-search-prompt-*.txt`,
`claude-2-1-358-read-file-prompt-*.txt` and
`claude-2-1-358-command-with-heading-*.txt` files are screens of Claude Code
2.1.358 with colors and with an open form. The screens without a width in the
name have 110 columns. A local test server gave the requests, and a small local
MCP server with the name `demo` has the tools. The start screen is not in the
files. In `command-with-heading`, most rows of the long command are not in the
file. See `CONV-323`.

- In `mcp-prompt-form-in-argument`, an argument has the rows of a form.
- In `mcp-prompt-option-text` and `mcp-prompt-rule-text`, the description has
  them. In `mcp-prompt-odd-name`, the name has `(MCP)` and ` - `.

## Claude Code 2.1.358 activity rows that start with the thinking

The `claude-2-1-358-joined-thinking-*.txt` files are screens of Claude Code 2.1.358
with colors, at 60 columns. A local test server gave the replies, and a small
local MCP server with the name `demo` has the tools. The start screen is not in
the files. `marker` and `blank` are the two frames of the blinking marker of one
group. The reply in `reply` writes the words of an activity row itself. See
`CONV-325`.

The `claude-2-1-358-thinking-alone-*.txt` files are screens from the same server.
Their row has a thinking and no call. `marker` and `blank` are the two frames of
the blinking marker. `ansi-theme` is a finished row in a theme with ANSI colors.
See `CONV-326`.

Record a screen of Claude Code with `tmux capture-pane -e -p -N`. Then remove
only the empty cells without a color at the end of each row, as Horizon does.
Without `-N`, tmux removes the painted cells too, and a colored band looks
shorter than in the program.
