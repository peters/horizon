# Real Claude Code recordings

This directory contains 433 snapshots of the terminal text of real Claude Code
2.1.340 sessions. Each snapshot is the full screen and scrollback at one moment
of a session: after a turn, after a local command (`/model`, `/effort`,
`/config`, `/status`) that the person confirmed or cancelled, and after a
resize between 40 and 200 columns. All content is synthetic. The sessions ran
in a demo directory with test prompts.

## Format

The snapshots share most of their rows, so the corpus stores each row one time.

- `lines.txt` contains each different row one time. The row index is the
  zero-based line number. The text `\x1b` is the escape character.
- `recordings.json` contains these fields:
  - `recordings`: one entry for each snapshot. `rows` lists the row indexes of
    the snapshot in order, as single indexes and inclusive ranges with a space
    between them. `mainPerson` lists the person turns that the reader of `main`
    shows for the snapshot, as indexes into `personTexts`.
  - `prompts`: the prompts that the person sent, in addition to the prompts of
    the form `Reply with only: <TOKEN>`.
  - `mainCommit`: the commit of `main` that gave the `mainPerson` baseline.

## Use

`tests/claude_real_recordings.rs` reads each snapshot with the Claude Code
reader. The test fails if the reader shows a person turn that the reader of
`main` does not show for the same snapshot, or more person turns than `main`.
The test also pins the number of person turns that are not a sent prompt.

Do not edit these files by hand. If the reader changes a pinned total, examine
the changed snapshots before you update the constant in the test.
