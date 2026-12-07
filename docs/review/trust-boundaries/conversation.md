---
applyTo: "crates/horizon-conversation/**"
---

# Trust boundary of the conversation reader

The crate `horizon-conversation` reads the terminal text of an agent panel and
makes the blocks of the conversation view. The design is in
`docs/architecture/conversation-view.md`. The requirements are in
`docs/architecture/conversation-contract.md`.

## Untrusted: the terminal text of an agent

Each line that the reader gets is untrusted input: the text, its styles and its
OSC 8 links. An agent prints text from files, from web pages and from tools, so
a third party can write any line.

The same applies to each block that an away device gets from a home
workstation. The receiver examines the block again.

## What the crate guarantees

- **Fixed limits.** The crate has one place for its limits: the lines of one
  reader pass, the blocks of one document, the bytes of one text node, the
  rows and columns of one table, the items of one list and the nesting depth.
  Input above a limit is cut. The reader does not panic, does not loop without
  an end and does not allocate in proportion to input above a limit.
- **No I/O.** The crate opens no file, starts no process and makes no network
  request. It has no dependency on the UI.
- **Text stays text.** A character of the terminal that has a meaning in
  Markdown is written with an escape, so the content of an agent cannot make a
  heading, a link, a table or an embed that the reader did not find. Raw HTML
  in Markdown becomes plain text.
- **An embed names only a panel file.** An asset reference is an opaque value
  for the panel file path. It is never a URL. A surface gets the content
  through the panel file path, which has its own boundary and its own limits.
- **Links.** The crate keeps a link target only when its scheme is `https`.
  Other targets become plain text. A surface opens a link only after a click.
- **Text is never a command.** No block and no field of a block is written to
  a terminal. Only the composer functions make bytes for the terminal, from
  the text that the person typed and from the paths of the files that the
  person attached.
- **Composer bytes.** A message of more than one line is sent as a bracketed
  paste. The end marker of a bracketed paste and other control characters,
  except the line feed and the tab, are removed from the text first.

## What the crate does not guarantee

- It does not prove that a block says what the agent meant. A reader guesses
  the structure from the screen. The Terminal view is the source of truth.
- It does not hide secrets that an agent prints. The conversation shows what
  the terminal shows.
- It does not protect the files that the panel file path serves. That is the
  boundary of the panel file path.
