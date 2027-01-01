---
applyTo: "crates/horizon-conversation/**,crates/horizon-core/src/panel/conversation/**,crates/horizon-core/src/sync/agent_model_switch.rs,crates/horizon-sync-protocol/src/conversation/**,crates/horizon-ui/src/conversation_view/**,crates/horizon-core/src/conversation_assets/**,crates/horizon-core/src/picture.rs,crates/horizon-ui/src/app/panels/conversation_body.rs,crates/horizon-ui/src/app/panels/conversation_body/**,crates/horizon-ui/src/app/panels/conversation_paging.rs,crates/horizon-ui/src/app/panels/conversation_paging/**,crates/horizon-ui/src/app/panels/conversation_paging_tests.rs,crates/horizon-ui/src/app/panels/conversation_why.rs,crates/horizon-ui/src/app/panels/conversation_why/**,crates/horizon-ui/src/app/panels/remote_conversation_images.rs,crates/horizon-ui/src/app/panels/remote_conversation_images/**,crates/horizon-ui/src/app/panels/conversation_image_tests.rs,crates/horizon-ui/src/app/panel_chrome/view_toggle.rs,crates/horizon-ui/src/conversation_composer/**,crates/horizon-ui/src/app/conversation_composer.rs,crates/horizon-ui/src/app/sync/actions/model_switch.rs,crates/horizon-ui/src/app/file_drop.rs,crates/horizon-ui/src/clipboard_image.rs,crates/horizon-ui/src/app/conversation_attachment_stager.rs,crates/horizon-ui/src/app/conversation_attachment_stager/**,crates/horizon-ui/src/input/native_files.rs,crates/horizon-ui/src/terminal_widget/input/keyboard.rs,crates/horizon-core/src/sync/conversation/**"
---

# Trust boundary of the conversation reader and renderer

The crate `horizon-conversation` reads the terminal text of an agent panel and
makes the blocks of the conversation view. The module tree
`crates/horizon-ui/src/conversation_view/` draws a `ConversationDocument` in
the desktop UI. The design is in `docs/architecture/conversation-view.md`. The
requirements are in `docs/architecture/conversation-contract.md`.

## Untrusted: the terminal text of an agent

Each line that the reader gets is untrusted input: the text, its styles and its
OSC 8 links. An agent prints text from files, from web pages and from tools, so
a third party can write any line.

The same applies to each block that an away device gets from a home
workstation. The receiver examines the block again.

## What the crate guarantees

- **Agy progress is display text (`CONV-172`, `CONV-176`).** A program
  can imitate a count, a description or a task. Require a tool row
  after a timed description or a count. Directly before the count,
  require an open tool or its result. Require a live step count and a
  task list above the input box for the `Now` line. Read the complete
  line after the terminal joins its wrapped rows. Skip labels with
  links. Escape controls and use the status byte limit. A label cannot
  add a call, change the status, give permission or send input.

- **Hook notices are display text (`CONV-44`).** For Codex, require
  the exact two rows, the bold red bullet alone and default style
  elsewhere. Reject links, soft wraps and examples in code fences.
  A program can imitate both the text and the style. Keep each detail
  in the existing background notice. The notice cannot prove delivery,
  identify a hook, authorize an action or send input.
- **Terminal activity changes presentation only (`CONV-141`).** The reader
  checks the layout, styles and position of a pending section or a status
  near the input field. A folded tool count needs an indented dim program
  row. A program tip needs a timed status and the live input position.
  Before the input box appears, require a blank row and a complete
  timer at column zero. Require a dim tip directly after `Working` or
  the exact dim detail after `Compacting context`. Only the detail
  can precede an optional dim tip with at most one blank row between
  them. Reject links and message bands on the activity rows. Check the
  original terminal rows for text below them. A later prompt or other
  text prevents this match. The same text with the same style at this
  position can look like a live timer. Terminal keeps all the rows.
  For a shortened hint ending in an ellipsis above a tip, require a
  known prefix of the interrupt label, equal top and bottom rules around
  the live prompt and a timer row as wide as those rules. Keep the visible
  timer text. This evidence only affects presentation.
  The compaction variant needs its exact dim detail. A partial footer
  needs the placeholder, layout and complementary colored percentages.
  If both labels are missing, require the working timer and tip as well.
  A pair of single digits must total ten. For a colored continuation,
  also require the same color across all tip text and both counters,
  a blank row before the complete timer and a blank row before the
  prompt. The reader checks at most 32 rows for controls. It checks
  the original rows below the controls for any text other than spaces
  and for links. Either keeps the example visible.
  The reader keeps explicit links and tool results. An exact
  copy of the layout and style can still match. The counters alone
  cannot prove activity or give access to a file.
  No label authorizes a call. A count does not supply missing tool
  data. A visible last action stays in the same bounded plain divider.
  A control character or a line or paragraph separator drops the detail.
  The reader never treats that label as a link, a file grant, a tool call
  or a result. Rows with explicit links stay outside this recognizer.
  Two colored labels can affect paragraph layout. They cannot create a
  link target. Terminal keeps all the text. An exact copy of program
  output with the same styles in the same position can look identical.

- **Tool output stays with its command (`CONV-17`).** The reader accepts
  up to 256 calls per block. The next command starts a new block.
  A file count in one structured read can supply the desktop label.
  It cannot create more calls, verify file access or supply an action.
  A literal argument with the same spelling can give the same label.
  A command on the first row of the next page cannot add a call or
  a picture to this page. Check its line number before grouping.
  Two commands with the same text can belong to different rows.
  Each result uses the 64-line limit of its own call. A continuation
  block supplies text only. It cannot start another scan for pictures
  or add to `agent_sent_files`. A later series after a reply has its
  own first block. The terminal text cannot prove that a command ran.
  A long name can change the height of an open row. The desktop wraps
  the name and the argument for display only. This gives the text no
  permission to run a command or open a link.
  To show a soft wrap, match the line number and the end of the
  prefix. For a command that joins lines with spaces, match the name
  and all consecutive prefixes before the next block. A key hint can
  be part of the text if the same line continues. The prefix must
  still match after the original hint check. The extra text comes after
  command and image detection. It cannot supply a control. Reserve
  each existing result and argument. Limit the added bytes to the
  space left in one text limit for the group. A cut has a notice.
  The terminal can omit rows, so this cannot prove completeness.

- **Punctuation changes layout only.** A semicolon in untrusted terminal
  text can separate clauses of a colored sentence under `CONV-134`. The
  reader needs evidence on both sides and keeps statement and command
  syntax as code evidence. This heuristic cannot establish the intent of
  a command printed exactly like a sentence. It grants no permission to
  execute text, open a link or load a file.

- **One reply field on a mirrored panel (`CONV-135`).** The question
  text and the prompt details come from the home. They cannot change
  the device role. The view selects a field without copying its draft,
  pressing a key or converting ordinary text into a prompt action.
  A **View & approve** device keeps the existing prompt action with
  the home’s prompt ID. The home still decides whether it applies.
  The height limit for a mirrored question changes only the space used
  by the panel controls. A smaller panel cannot enable a choice, turn
  the question into a permission or submit an answer.

- **One painted card gets one answer (`CONV-250`).** After an answer, no
  key or click answers a prompt that no card has shown yet. The limits are
  a prompt with the same content and an agent that needs more than one
  second to show its next prompt.

- **Pending lines.** `queued_previews` is bounded plain text about the live
  tail. Keep equal lines in order. Never parse a line as an instruction,
  attachment, prompt, link or delivered message. An older page drops all
  live previews. Eviction of an old prefix keeps the current live list.
  Accept previews only from a proved trailing section outside a code
  fence. Escape deceptive characters, flatten line separators and bound
  the result in bytes. Even a perfect copy of the layout proves only
  what the terminal displays. It grants no action or delivery state.
  A mirror must have the same current document in the same stream and
  no resync pending. Render previews as inert labels. Expanding the row
  changes only the local view, and on a local panel the `×` control removes
  only an entry of that panel's own in-memory `PanelMessageQueueHandle` and
  restores its own local draft when the field is empty; a terminal-parsed or
  mirrored preview never gets a removal control or copies peer text into the
  draft (`CONV-354`). For Pi, `reader/pi/queue.rs` accepts only dim
  `Steering:` and `Follow-up:` rows directly above `↳ … to edit all queued
  messages` and a live paired Pi composer.
  The follow-up list can have plain message rows. Require the full live
  group above the input box. Only the exact edit hint with `shift+←`
  or `⇧←` qualifies. Both the shortcut and the timer key must be bold
  in a neutral color.
  Reject links and full background bands. Leave question controls and
  editing in their existing paths. A preview never sends a key.

  In the separate prompt format, require a background band on each
  message. Keep the submitted prompt and any reply before the muted
  group. Require the exact queue control, both input borders, the cursor
  and the footer. Match the fixed colors to one palette. When the
  mode control confirms the queue, reject mixed label colors and
  check the muted style on both rows. A plain space between dim
  words in a hint does not change its role. Without
  a spinner, require reply text and the interrupt hint. A typed draft
  with its cursor can use the exact colored mode control instead.
  The pause symbol alone cannot identify a mode. Check every
  visible label character against one color in the prompt palette.
  Manual mode has a muted label and no mode shortcut. Plan mode
  and automatic mode can omit the draft shortcut at 38 and 39
  columns respectively. In all cases require a spinner or visible
  reply text. A mode name cannot change access or choose a mode.
  The muted effort shortcut must pair the symbol with its observed
  level on either row. Only that shortcut can occupy the next row.
  Verify its right margin and the mode and navigation hints above it.
  A cut above this row must match a known prefix through the full
  interrupt label. The ellipsis must end at that same margin and the
  full hint must exceed the space. A clipped hint can confirm a queue
  during a visible reply. It cannot change the working state.
  Keep the fence and style checks.
  Reject a link, a partial group or a change of style inside the message.
  The same row break can occur inside a word or between words. Show the
  first row with an ellipsis.
  A preview cannot change the active draft or the permission to send.

- **Mirrored prompt status.** The desktop checks the original terminal,
  subscriber, writable role and target before the delayed Enter. Only
  the two matching [write receipts](sync-subscriber.md) can establish
  terminal delivery. Ignore identical text, aggregate acknowledgements
  and results from another session. Retain at most 64 pending summaries
  per composer. Use the same bounded preview as a local send. Never
  replay, clear the editor or persist text because of a receipt. A
  refused key can return its original draft for a deliberate decision.
  The terminal may already contain the paste.

- **Fixed limits.** The crate has one place for its limits: the lines of one
  reader pass, the blocks of one document, the bytes of one text node, the
  rows and columns of one table, the items of one list and the nesting depth.
  The panel extraction layer in `horizon-core` reads at most
  `CONVERSATION_MAX_SNAPSHOT_ROWS` (2,048) grid rows and at most
  `CONVERSATION_MAX_LOCK_CELLS` (100,000) grid cells (`conversation_lock_row_budget`)
  under the terminal lock on each update, regardless of scrollback history size,
  and drops the lock before hashing anchors, matching column-resize reflows, or
  joining `WRAPLINE`-connected rows into logical lines. Even on the first
  burst, use the same row budget to check whether the copied history starts
  inside a wrapped line. Leave that fragment for the older page and keep
  the check that rejects a page ending inside a line. The extraction layer
  enforces the same
  logical-line window (`CONVERSATION_PARSE_WINDOW`, 2,000 lines), cell,
  combining-mark, and link-byte limits plus a snapshot link-table cap, a
  bounded scrollback row cache (`CONVERSATION_MAX_SNAPSHOT_ROWS`), and a
  bounded worker queue before text reaches the reader. Row growth pulls up to
  the added row count from history onto the screen without restarting IDs, even
  when history holds fewer rows than the growth. After a column resize, a
  simultaneous row and column resize, a row shrink past a small history limit,
  or a round-trip resize while in alternate screen, anchor matching searches
  near the expected position newest-first and falls back only inside the copied
  parse window; if no anchor matches inside that bound (or when scrollback is
  cleared or reset while history is non-empty), tracking starts a new monotonic
  base instead of scanning older history. Only `WRAPLINE` joins physical
  rows. Use at most 4,096 cells and 16 KiB per part. Only the first part
  supplies input for speaker, prompt and control detection. The other
  parts can supply text and styles to the same message paragraph, up to
  the existing text and style limits. If styles fill the inline limit,
  keep the text without the styles. Mark a cut at the text limit.
  Mask later parts for attachment checks. Only the original text can
  supply upload paths or sent-file markers. Accept a local image only
  when the source offsets still match the message.
  This rule cannot recover rows outside the bounded copy. Discard a
  partial line at the top of scrollback if its start is gone.
  Input above a limit is cut. The reader does not panic, does not loop without
  an end and does not allocate in proportion to input above a limit.
- **Local history start (`CONV-69`, `CONV-92`).** A terminal can clear
  scrollback and print arbitrary repeated text before the next update.
  The local view compares a row at a fixed offset from the top and
  the surviving screen by identity and content. A full initial copy
  can reuse its history anchor. The same row can hold identical text
  again after a clear. Seeing the old screen at the top then proves
  loss independently. These stamps stay in memory and give no
  authority over the transcript. The same `GridRowReader` charges the
  probe and the tail copy to one row budget. A screen too large for
  proof cannot justify a complete start. Show a break only at a
  verified new block, never from matching words alone. The break
  cannot change agent input, the session floor, Find or wire data.
- **Hidden lines in a prompt (`CONV-124`).** Only the visible count and
  rule in a submitted message are evidence. The number is untrusted text.
  Never allocate by that number, reconstruct missing lines or treat the
  marker as an action. A separator in a reply has no such meaning.
- **Clipped leading rows (`CONV-126`).** The physical row positions in a
  bounded copy and the cut points of the parser and pages establish whether
  earlier rows were omitted. A logical line number alone proves no such
  cut. The worker marks the copies after it releases the lock and reads
  zero extra cells. A changed start invalidates incremental reuse even when
  all row hashes match. Before conversion, hold back leading
  `PreMarker` blocks at a known cut. If the first row at that cut is a
  result and the next block is a command, wait for the earlier page to
  supply its header. Keep the same result at a true start.
  Untrusted text cannot become a continued reply merely because an
  earlier build displayed it as code.
  The builder must have seen a reply marker and matching lines of the same
  stream. Prompt bands, explicit later blocks and true starts retain their
  usual rules. A gap, a clear or a limit can prevent recovery. The terminal
  still owns its retained rows.
- **Start of a live replay.** A full ring cannot establish a true start.
  A matching parameter tail, visible run and subsequent style change at
  the byte boundary count as a possible cut. So does a synchronized
  redraw missing its leading escape byte, with a matching cursor hide,
  cursor show and end in the same 256-byte prefix. A literal in an
  otherwise ordinary reply is insufficient. The client keeps a length
  and a non-cryptographic fingerprint for display only. Matching text
  can occur by chance. Neither that evidence nor its absence grants a
  file, a permission or an input action. The reader does no extra grid
  work and treats later marked blocks independently.
- **No I/O.** The crate opens no file, starts no process and makes no network
  request. It has no dependency on the UI.
- **Text stays text.** A character of the terminal that has a meaning in
  Markdown is written with an escape, so the content of an agent cannot make a
  heading, a link, a table or an embed that the reader did not find. Raw HTML
  in Markdown becomes plain text. In unstyled agent prose only, the reader can
  turn literal `**bold**` and `` `code` `` into inline styles. Markdown in person
  messages and tool output stays literal.
- **Wrapped cells (`CONV-11`).** Only matching column boundaries in
  the heavy and light rules identify the groups of rows. A continuation
  can add existing text and link spans to its own column. It cannot
  supply a new destination. Keep the table and text limits. A final
  record needs a matching heading within the existing input box
  lookback. The draft detection rules still take precedence.
- **Styled reply headings (`CONV-11`).** A terminal can give an example
  the same bold style as a title. This can change the layout of a single
  prose paragraph. The marker must have no link or code style. The normal
  inline filter and Markdown writer still handle title text and links.
  If plain text follows the first row of a reply, the reader must
  have a separate row boundary. A change of style alone is insufficient.
  The builder can move one complete bold span without a link into a
  heading after all file checks. It does not parse the text again.
  A full block keeps its original nodes. A heading gives no access
  to a file and cannot create an input action.
- **Expressions in code (`CONV-91`).** A minus sign or a number does
  not grant a code role. Require an adjacent colored code row, an
  unquoted reply, no link and complete color evidence for the next row.
  This changes only the presentation of existing text.
- **Wrapped continuation rows stay in their parent block (`reader/wrap.rs`).**
  Block kind is decided at the row where a block starts. One function
  (`is_wrapped_continuation`) checks non-blank continuity, exact continuation
  indent, and Unicode display width (`prev_width + 1 + first_word_width >=
  wrap_cols`, using the turn's padded prompt band width or the window maximum
  floored at 40) across every reachable reader, layout, banner, tail-trim, and
  fence pass, and `is_pipe_table_row` requires pipe table rows to start and end
  with `|`. A hard-newlined continuation row that happens to start with `|`,
  `- `, `* `, `+ `, `1. `, `> `, `▎`, `# `, ```` ``` ````, `───`, colored
  words, single-space `⎿`, or a collapsed tool phrase stays text in its active
  block. Stated limits: (1) a tight unspaced block (bullet list, numbered list,
  syntax-colored code block, or separator-free pipe table) with no blank row
  right after a full-width prose row renders as prose; (2) in unstyled plain
  text across a resize to a wider column width with no padded prompt band,
  earlier narrow turns use the wider window maximum.
- **Question titles in a reply (`CONV-129`).** Terminal text, style and
  background bands are untrusted. A Codex title with a choice list or an
  answer can become plain text within the current turn. Keep the mark and
  words. Only a submitted title in the answer band may use dim text.
  The arrow and its space can stay at normal intensity in the same color.
  Require one style from `Re:` through the final word across all rows.
  Bound the lookahead to 40 rows and the text to the paragraph
  limit. A submitted title with its answer in the first column ends a
  tool, and the answer rows lose their text color. A matching example can
  lose its color or leave a tool preview. This gives no input
  rights and creates no card, action or link. Fences and linked titles
  keep their existing treatment.
- **Indented examples (`CONV-125`).** Read only rows already identified
  as unquoted reply text outside tables. Color alone proves nothing.
  The extra indentation, label and matching style can preserve a
  printed example. They cannot create actions, targets or permissions.
- **List columns have a limit (`CONV-123`).** In a reply from Claude Code
  or Codex, only a separate list row can add a level. The reader keeps
  at most one column per source row within the limit of 2,000 rows.
  A list can continue after 1,024 items in a new node under the same
  parent. This uses one of the 1,024 slots in that parent. Only list
  rows can continue past the paragraph row limit. Those extra items
  cannot grant file access. The document builder uses a fixed array
  of `DocumentLimits::MAX_NESTING_DEPTH` columns. A large indent adds at most one level. A move back to the
  left always consumes the row. At the depth limit, deeper items stay
  at that level within the existing item and text limits. The marker
  cannot change a wrapped row into a list or add a link or an embed.
  A blank line can join list items only when the next marker is
  indented. A heading or a hard prose row left of the item text
  prevents the next group from inheriting that item as its parent.
  A checkbox without a bullet needs a preceding item.
  Keep the printed values of separate numbered items. A gap or a
  repeat starts another list within the existing node limits. Use
  only a decimal number with one to nine digits as a list start.
  A zero before another digit or a longer number stays text. Keep
  the file rules for those rows. A marker beyond the range of
  `u64` remains ordinary prose.
  If another numbered list exceeds the space left at the top level of
  a reply, the last slot can hold plain text. Use only consecutive,
  complete lists of single plain lines. Plain closing paragraphs can
  extend the same text. Stop at links, addresses with `://`, styles,
  tasks, embeds, child nodes or the existing text limit.
  Preserve earlier complete groups. Never parse the new text as
  Markdown, a file marker or an action. This adds no file grants.
- **An embed names only a panel file.** An asset reference is an opaque value
  for the panel file path. It is never a URL. Embed discovery in
  `horizon_conversation::embeds` runs only on structured sources (attached file
  markers, explicit sent-file markers of the exact form `(chevron '›' or line
  start) [letters] <path> (<size>)` (where `<size>` is a number with optional
  decimal part plus optional space and `B`, `KB`, `MB`, or `GB`, or an integer
  plus space and `byte` or `bytes`), tool call arguments and preview lines
  naming image files, and Markdown images with `asset:` or valid local file
  paths) and never scans bare paths in free prose. When a tool call or its
  preview lines break a path over rows, the scan joins the parts only when
  the result is one complete Device Sync upload path, and never across a
  break in the user-controlled part of the root. The joined path is still
  only a request for the resolver, which grants nothing from the text. One function
  (`split_agent_sent_file_line`) decides sent-file markers for both the agent
  prose path and `collect_agent_sent_files`, and one shared pass applies
  `DocumentLimits::MAX_EMBEDS_PER_BLOCK` (16) and
  `DocumentLimits::MAX_EMBEDS_PER_DOCUMENT` (512) so the set of markers removed
  from agent prose always equals `doc.agent_sent_files`. Real code blocks
  (`CODE_MARK` and `is_monospace`), quotes (`QUOTE_BAR` and leading `>`, `│`,
  `┃`), pipe-prefixed paragraphs, list items, person messages, and tool calls or
  results never populate `agent_sent_files`. A marker whose terminal runs carry
  an OSC 8 link (any scheme), a non-base foreground color, or emphasis is
  eligible; the link target is never trusted or used, and the asset path comes
  only from the visible marker text. One shared extension table
  (`SUPPORTED_IMAGE_EXTENSIONS`: `png`, `jpg`, `jpeg`, `gif`, `webp`, `bmp`)
  classifies raster images; `svg` and all other extensions map to
  `EmbedKind::Other` regardless of the bracket word. A surface gets the content
  through the panel file path, which has its own boundary and its own limits.
- **Document links.** One shared rule in `horizon_conversation::links::is_allowed_link_target`
  checks every link target. A target passes only when it uses the `https`
  scheme (ASCII case-insensitive), has a non-empty host, stays within the model
  length limit, and contains no control characters (C0 or C1), no whitespace,
  and no bidi or invisible format characters (`U+200B`..`U+200F`,
  `U+202A`..`U+202E`, `U+2060`..`U+2069`, `U+FEFF`). Both the Markdown parser
  and `ConversationDocument::validate` enforce this rule. Other targets become
  plain text in the parser and fail validation in the model. A surface opens a
  link only after a click. In a submitted prompt, the visible text of a link
  must equal its target byte for byte (`CONV-133`). It is an OSC 8 link or a
  complete HTTPS address that passes `is_visible_address`. An OSC 8 link with a
  different label stays plain text. The reader never uses the target to replace
  the text.
- **Links to files.** In a reply, a label of a `file://` link gets the style of
  inline code when it is the path of the target (`CONV-345`). The target must
  pass `is_valid_embed_path_syntax` after the percent decoding, which refuses
  control and bidi characters and network paths. The document gets no target and
  no text that the terminal does not show, and the reader opens no file.
- **Turn outline rows.** Each row label in the wide-mode turn outline
  (`conversation_view/outline.rs`) comes from untrusted `Person` block nodes
  and passes through one shared sanitiser
  (`horizon_conversation::sanitize_outline_row_text`, backed by
  `BoundedTextCollector` in `horizon-conversation/src/why.rs`, bound 160
  characters). Control, bidi, and invisible characters become visible escapes,
  whitespace collapses to single spaces, and no second sanitiser exists.
- **Text is never a command.** No block and no field of a block is written to
  a terminal. Only the composer functions make bytes for the terminal, from
  the text that the person typed and from the paths of the files that the
  person attached. The Stop-restore path uses `extract_agent_input_field` only
  under the separate input-field trust boundary below.
- **Composer bytes.** A message of more than one line is sent as a bracketed
  paste. The end marker of a bracketed paste and other control characters,
  except the line feed and the tab, are removed from the text first.
- **Bounded chrome removal, submitted-turn proof, and redraw cleanup.** Tail
  trim stops at a live input box (Claude Code, including unclosed half-drawn
  boxes and a 24-line footer-scan cap that stops at transcript markers), a live
  Codex composer span (paired borders or borderless shaded `BOLD`-only `›`
  input band, plus attached slash, `@` file, queued-input, bottom-band overlay,
  and footer chrome), or paired composer borders (Agy, Grok,
  Pi). Answer text above that box stays in the
  conversation. A Codex status line of two rows is footer chrome only directly
  below the shaded box, with a break that the width of the window forces
  (`CONV-192`). Other rows below the box are footer chrome only by their place:
  at most six indented rows without a band, at the end of the screen, directly
  below a box whose `›` is `BOLD` and not `DIM`, with no open question or list in
  them (`CONV-339`). An open search below the box is the text of the input field,
  because it reads the keys. A person turn exists only when the program shows it as
  submitted (`CONV-73`): in Codex, submitted status is decided once at the first
  row of the turn by the structure only a submitted turn has (`› ` with
  `BOLD | DIM` on a neutral or default background). The marker has the
  default foreground or the same neutral RGB foreground as the start of the
  prompt text. For the RGB form, require a neutral RGB band and a reset of
  both attributes at the start of the text. Whole `[Image #n]` pictures at the
  start of the text can have another color. The first other text after them must
  have the color of the marker. If the row cuts the last picture, require its
  rest at the start of the next row, in the same band and style. A reply can have
  the same characters, so the characters alone never start a turn. A link alone
  cannot start a turn.
  Keep numbered `1. ` submitted prompts. Reject `BOLD`-only live drafts and
  chromatic popup highlights. The live RGB exception is confined to the
  shaded tail of a full row with neutral RGB background. Require a bold-only
  chevron and an unstyled space with the same neutral RGB foreground, and
  reject links on that row. This is evidence for the live input field only.
  It cannot authorize queue input, identify a submitted prompt or relax
  validation of queue controls. After that first row, the turn runs in every
  color mode until the next row that starts an agent marker, tool row, chrome
  row, or live input box; a blank row never ends a submitted person turn by
  itself, and the background band where present is extra extent evidence rather
  than the only evidence. Startup welcome commands before the first real marker
  and `esc again to edit` footers are stripped. In Claude Code, styled unshaded
  `❯\u{00A0}` live drafts are rejected, and an open live input box (in Claude
  Code or Codex) suppresses blocking question and permission detectors. Stated
  limits: (1) when a frame is ambiguous (caught mid-redraw), the reader emits
  nothing for that region and waits for the next frame so an unsubmitted draft
  or popup never switches a panel out of Terminal view or steals keyboard focus;
  (2) in completely unstyled plain text (`!has_ansi()`), no structure separates
  a submitted prompt from a live draft, so an unstyled Codex tail without paired
  borders, a Codex footer, or a following marker emits zero turns and an
  unstyled `› 1. ...` / `  2. ...` prompt stays indistinguishable from an
  embedded cursor menu (Horizon panels never see unstyled plain text because
  `open_pty` calls `alacritty_terminal::tty::setup_env()`, real Codex emits
  `BOLD | DIM` vs `BOLD`-only under `TERM=xterm` and `NO_COLOR=1`, and refuses
  `TERM=dumb`).
  A standalone opening fence just below a reply marker row can look like
  a continuation because the terminal width is inferred. Give the fence
  priority only for a bare delimiter or one with a simple language tag.
  Further words still use the wrap test. A terminal can imitate that syntax
  and change how its own output is grouped. This grants no file access and
  sends no input.
  Inside the body, fenced code blocks and quoted lines keep literal chrome text
  in the line-format and Pi readers. When an unlabeled code block carries
  ANSI/SGR colors, those runs map to bounded `TokenClass` tokens capped at
  `DocumentLimits::MAX_CODE_TOKENS` without changing code text. An unclosed
  outer-bordered boxed table fragment that is immediately abutted (zero blank
  lines) by a boxed table with the identical top border whose rows start with
  the fragment's rows is dropped; blank-line separated tables and repeated code
  lines are never dropped. In Claude Code, footer hint lines drop
  only when no block is active, not inside an active answer, quote, or code
  block. Claude Code startup/redrawn banners (column 0 or 1 with styled
  block-drawing logo cells, or column-0 boxed/leading banners) and their
  immediately following notices (`⚠ ... · run /...` at column 0 with warning
  color, muted `<N> more notice(s) hidden (ctrl+o to expand)`, indented banner
  notices, column-0 muted italic `∷ Auto mode ...` blocks, and bounded generic
  start-screen notices up to `MAX_GENERIC_BANNER_NOTICE_LINES` = 8 non-empty
  lines and 16 scanned lines) drop only when they appear outside active prose
  and outside closed fenced code blocks.
  A welcome divider is eligible only in row two of an uncut start with no
  continuing reply. The terminal must show a colored welcome title, 58
  unstyled periods, a blank row, the full colored logo with a matching
  muted version, and a shaded first prompt within 11 rows after the logo.
  Only blanks and up to eight matching left-bar callouts can intervene. A program
  can reproduce the entire pattern and hide its own divider in Conversation.
  This changes no terminal cells and sends no input.
  A proved 3-row styled redrawn banner
  (`Claude Code v<digit>` at column 0 or 1 with non-default foreground ANSI
  color on block-drawing cells on all three rows and no closing fence within
  `MAX_FENCED_BANNER_CLOSE_LOOKAHEAD` = 24 lines before the next non-`/clear`
  conversation marker) breaks out of an unclosed old-session code fence so a
  subsequent `/clear` still gives its line and restarts fence state;
  equal text quoted on unfenced continuation lines or inside a closed fenced
  code block of an agent reply stays intact, and an oversized generic notice
  block (> 8 non-empty lines) is left untouched. The reader gives a clear line
  only at a row for which `TerminalLine::is_clear_mark` is true (a bounded
  `BlockBody::Divider` capped at `DocumentLimits::MAX_STATUS_BYTES`). The core
  sets that value only when each cell of the row has the link with the random
  value of this terminal. No program gets the value, so no text can give a
  line, also not a `❯ /clear` row below a banner. A program in the panel can
  print the marker of Claude Code with its own launch token. Horizon then writes
  the row, which dims older messages and ends the **Why** strip. No message goes
  away. The earlier turns stay in the view, dimmed. The reader removes the controls of the copied screen directly
  above the row, with fixed limits for the number of rows. A program can draw
  text that looks like these controls before a clear, and that text then does
  not show in Conversation. The **Terminal** view keeps it. A `Conversation compacted` divider fires only on column-0
  `∷ Conversation compacted` with muted `∷` and muted italic body cells
  immediately after a redrawn banner while no prose block is active (skipping
  only an immediately following muted `Earlier messages are saved in ...` line),
  and `/compact` + `⎿ Compacted` echoes drop only at column 0 outside code
  fences with muted/dim cells. A Claude Code local command echo (`❯ /model`,
  `❯ /effort`, `❯ /config`, `❯ /status`) and its result row are hidden, and the
  result changes the model chip, only when the echo is a column-0 row on the
  prompt band with a known command and the result row has the recorded hook
  structure. The reader relies on the layout of the program here: Claude Code
  indents each row of tool output and each continuation row of an answer, so
  quoted or tool-printed text cannot be at column 0 on the prompt band. The same
  text on those indents, in a code fence, or in a person message stays visible
  and does not change the chip.

  For `CONV-116`, a stop notice must be a complete muted upright hook
  with the exact program wording and padding below a submitted prompt.
  Require the shaded prompt band on every visible prompt row, a normal
  prompt marker, no command, no links and no open code fence. Check at
  most 24 prompt rows. Keep the submitted request. Keep tool results on
  their existing path. An older notice cannot clear current work. A
  terminal program can imitate the complete display. A match proves
  neither who wrote the text nor permission to send input.

  For `CONV-114`, a result hook alone cannot identify a local control.
  The reader checks for a column-zero `❯ /rename <name>` or `❯ /remote-control`
  and an immediate result. Only this exact remote control command can also
  occur without a result. A column-zero `! <command>` with an immediate
  result gives one `Shell (you)` call. The reader checks the prompt band,
  the accent on `!` and the muted hook in styled input. A plain recording
  must have the full hook indent and padding. A plain rename confirmation
  must repeat the name. Plain text cannot distinguish an exact copy of
  these rows at the same position. Indented text and fenced examples stay
  visible. The shell output gives no model evidence. A picture name in
  the command or its output gives no image in a reply. The reader never
  executes a command.

  Ink viewport redraw deduplication drops an
  earlier turn frame only when every block of the earlier frame is preserved in
  order in the later frame and a proved redraw signal holds (an incomplete turn
  with no completion status, a shared completion status, or a tool-only
  multi-turn replay after a redraw seam), never deleting genuine repeated user
  turns. During one read-only search over overlapping turns, the reader
  retains at most one normalized signature list per turn. Comparisons use
  the full signatures. No index or signature survives a change to the turn
  sequence or a later reader pass.

  For adjacent copies of one growing reply require an identical full-width
  shaded question, identical empty input fields with both horizontal rules,
  inverse cursors and the shortcuts hint. Compare complete rows including
  styles. The later reply must contain each earlier row in order and add a
  nonblank continuation. Keep partial, equal or changed replies. Reject
  commands, tool rows, code fences, wraps with hidden text and hyperlinks.
  A terminal program can imitate both complete frames. This affects display
  only. The original rows stay available in Terminal. No comparison changes
  permissions, sends input or establishes who wrote a row.

  In Codex, an agent cannot hide arbitrary answer text with a dim style
  alone. A dropped Codex dim line must have `DIM` or `Ansi(8)` on every visible
  character and match `Worked for <duration>` (including `<1s`, seconds,
  minutes and seconds, and hours, with or without a `•` or `·` 12-hour,
  24-hour, or date-prefixed clock timestamp). It must also
  sit outside fenced code and quotes, stand alone between blank lines or window
  edges, with at most 2 spaces before it. In all supported readers
  (`horizon_conversation::reader::live_status`), working state is derived only
  by position and positive structure in each program's live region directly
  above or below the input box, never by matching status text mid-body. Live
  status rows count only at the isolated final non-empty row directly above the
  input box or at its position before the box appears (`CONV-141`).
  They must be outside code fences, quotes, answers and tool results and match
  that program's recorded positive structure (in Claude Code, including any
  contiguous indented `⎿` or todo sub-lines under the column-0 spinner row,
  ended by a blank or column-0 row, and accepting ASCII `*` when it carries a
  Unicode ellipsis `…` and either ends there or carries a parenthesised timer,
  token, interrupt, thinking, or hook clause), and a completed turn marker
  (`Worked for <duration>` with optional `•` or `·` timestamp,
  `▸ Worked for ...`,
  `✻ Worked for ...`, `▸ Thought for ...`, `○ Thought for ...`) or
  idle `? for shortcuts` footer below it always wins. Stated limit: a bare
  column-0 `* Loading…` (Unicode ellipsis with no parenthesised clause) or
  `* Loading… (5s)` placed directly above an idle Claude Code input box with no
  completed summary below is structurally identical to a real `*` spinner frame
  and reports `Working` (**Send** returns 2 s after a **Stop**, see below), whereas
  indented `* ` bullets, `* Working...`, and `* Loading… (see below)` stay idle
  and remain in the transcript. In Claude Code and Codex, footer busy detection
  (`has_claude_interrupt_footer`, `has_codex_interrupt_footer`) inspects only
  lines below the input box (below `codex_footer_start` for Codex, never inside
  a multi-paragraph live composer band) when `has_conversation_form` is true, `doc.status`
  is `None`, no completed turn marker ends the body, and no trailing permission
  prompt or question is open. It sets active `Working…` status only when a
  footer segment (split on `"  "` or `·`, case-insensitive) equals
  `esc to interrupt`, no footer segment equals `? for shortcuts`, and the line
  does not start with a conversation or prompt prefix (`• `, `● `, `⏺ `, `› `,
  `❯ `, `└`, `⎿`). Wrapped drafts inside the input box and idle answers
  containing spinner glyphs or `esc to interrupt` in prose, quotes, tool
  results, or code blocks stay idle and keep their text verbatim. In
  `horizon-core`, `detect_agent_status_from_bottom_lines` scans the bottom
  visible terminal rows in reverse and stops before any completed turn marker so
  spinner glyphs inside an already-finished answer cannot flip `AgentStatus` to
  `Working`.

## What the crate does not guarantee

- It does not prove that a block says what the agent meant. A reader guesses
  the structure from the screen. The Terminal view is the source of truth.
- It does not prevent content loss when a hostile screen mimics dropped chrome
  in form and position. At the tail, a fake composer box or footer-hint lines
  can hide text below them. Outside fenced code blocks, a hostile screen can
  also drop lines that match an in-body chrome rule:
  - A lone dim Codex `Worked for <duration>` line (with or without a `•` or `·`
    timestamp), a border,
    or an empty prompt.
  - A line-format timed progress marker, an Agy `esc to dismiss` rail block, or
    a Grok `╶╶ ` or `▾ ` line.
  - A Claude Code full thinking (`CONV-321`): from a muted `∴ ` at column 0 below
    a blank row to the next row that is not blank and not in the text column, or
    to a result row. The number of rows has no limit. A row at column 0 or 1
    ends it, thus the rule and the text of an approval of Claude Code end it.
  - The Claude Code footer `Showing detailed transcript` with the rule directly
    above it, at the end of the screen.
  - A Claude Code collapsed thinking preview (italic muted `(ctrl+o to expand)`
    row, `∴` thinking preview, or standalone muted `Thought for <duration>`
    row), program notice span (a column-0 `∷ ` row with a colored glyph and
    italic text or a fully muted `› Message from ` row, with its indented
    continuation rows that have no cell in the default upright text style,
    up to the first empty row), program-
    appended muted parenthesised key hints on tool headers/results, or
    a boxed startup banner.
    Chromatic Claude Code `●` or `⏺` background completion notices become tool
    events (`BlockBody::ToolRun`) rather than agent prose.
  - A Claude Code recap between blank rows (`CONV-115`). The reader
    needs a muted upright `✻` time summary two rows above the recap.
    The symbol, lowercase label and body must have the program style. The
    reader checks the indentation and style of each continuation before
    it drops any row. A link or an incomplete span keeps the text visible.
    A program can imitate the summary, the style and both blank rows.
  The Terminal view stays the source of truth.
- It does not guarantee immediate emission on a half-drawn or ambiguous redraw
  frame, or on completely unstyled plain-text Codex recordings (`!has_ansi()`)
  that lack paired borders, a Codex footer, and any following agent or tool
  marker (or that start with `› 1. ...` above `  2. ...`): when a screen region
  lacks positive submitted-turn proof or an input box is caught mid-redraw, the
  reader fails closed and emits nothing for that region so a draft never becomes
  a false turn.
- It does not hide secrets that an agent prints. The conversation shows what
  the terminal shows.
- It does not protect the files that the panel file path serves. That is the
  boundary of the panel file path.

## Untrusted: terminal screen input for `extract_agent_input_field`

`extract_agent_input_field` in `crates/horizon-conversation/src/reader/input_field.rs`
reads the terminal screen to observe the input field of the agent. Every byte
of the terminal screen is untrusted input. The agent program and any tool
output control every byte on that screen.

## What input-field extraction guarantees

- **Bounded work and size.** `extract_agent_input_field` reads at most the last
  `ReaderLimits::MAX_PARSED_LINES` (2,000) lines. It clamps each line to
  `ReaderLimits::MAX_LINE_BYTES` (16 KiB) and caps extracted text at
  `ReaderLimits::MAX_TEXT_BYTES` (256 KiB). It strips C0, DEL and C1 control
  characters except tab, and ANSI escape sequences stay out of the text.
- **Fail closed to `Unavailable`.** The parser returns
  `AgentInputField::Unavailable` when the input is empty or when a question or
  permission prompt is open. It also returns `AgentInputField::Unavailable`
  when the agent kind has no parser or when no recognized input box is proved.
- **Queue hint in a Claude Code input box.** An inverse first letter
  alone cannot prove the field empty. The single row must have the known
  muted prompt, the exact `Press up to edit queued messages` hint in
  the default foreground, the cursor on the first letter and dim text
  after it. Spaces can be plain. A link, a background color, a wrapped
  message or added text invalidates this match. The application can
  still draw an exact copy of the hint.
- **Mode on the current screen.** `extract_agent_controls` reads the same
  bounded input as the field reader. It can return one of three labels for
  a complete Claude Code box with a cursor and a known footer. The box and
  the footer must be on the active screen. The panel withholds the label
  while a new snapshot is pending or the session is unavailable.
- **Prompt suggestion on the current screen.** `extract_agent_controls` can
  extract a dim prompt suggestion only from an empty on-screen Claude Code,
  Codex or Agy input box where every non-space body cell is dimmed/ANSI-8
  (with an optional inverse cursor on cell 0 followed by dimmed cells). It
  rejects lines with OSC 8 hyperlinks or wrapped messages, strips C0/DEL/C1
  control characters and deceptive display characters (`is_deceptive_display_char`),
  collapses whitespace, filters static placeholders, and bounds the result to
  `MAX_PROMPT_SUGGESTION_BYTES` (1,024 bytes). The local panel withholds the
  suggestion unless the terminal is live and settled, and `ConversationPublisher`
  forwards it over `conversation-v1` (`SYNC-171`) only while the panel is live
  and waiting for input. Both local and away composers treat the suggestion as
  untrusted display text that copies into the local draft only on explicit
  `Tab` or `Space` and never writes directly to a PTY or grants access.
- **Pure read with no side effects.** The parser does no I/O, executes no
  command and sends no bytes to any terminal.

## What input-field extraction does not guarantee

- **A mode label can be forged.** Even an exact match cannot prove access,
  an approval policy or the available modes. Use it only to describe what
  the screen shows. It must never authorize an action or a mode change.
  **Agent access** can show only a fixed phrase for a known label.
  Never copy terminal text into its instructions. **Open Terminal** can
  only switch the view. Wait for the release of `Enter` to keep repeats
  out of the terminal. Keep the draft and write no bytes, even if an
  approval or a role change closes the page.
- **Extracted text can be forged.** An agent or tool output can draw a fake
  input box with arbitrary text. It can also hide an input box to force
  `AgentInputField::Unavailable` or `AgentInputField::Empty`.
- **Consumer rules.** A consumer may use the result only to refuse or delay a
  composer send, or to offer text back to the person's composer. The person
  must see the offered text in the composer before any send. A consumer must
  never send extracted text automatically, never treat it as a command and
  never use it to approve a prompt.
- **Worst case for core Stop recovery (`horizon-core`).** A forged non-empty
  field can make `check_input_field_for_composer_send` refuse composer sends
  with `ComposerError::TerminalInputNotEmpty`. After Stop, a forged field equal
  to the last sent prompt can emit at most `MAX_CLEAR_ROUNDS` (8) rounds of
  `MAX_CLEAR_PRESSES_PER_ROUND` (16) `Ctrl-U` (`0x15`) bytes.
  `StopPromptRecovery` never returns arbitrary screen text, never emits Enter
  and never approves a prompt.
- **Worst case for the desktop composer (`horizon-ui`).** A forged non-empty
  field can block desktop composer submits with
  `ComposerError::TerminalInputNotEmpty` until the person clears the field or
  uses Terminal view. After Stop, a forged field equal to the last sent prompt
  places that prompt into the local composer draft or stashed banner. Horizon
  then sends only bounded `Ctrl-U` (`0x15`) bytes. Restored text stays inert in
  the composer until the person explicitly sends it. A forged dim prompt
  suggestion can only replace the empty-field placeholder and, if the person
  presses plain `Tab` or `Space`, populate the local editable draft with zero
  PTY writes; the person sees the full text and must explicitly press `Enter`
  or click **Send** to transmit it.

## Untrusted: the ConversationDocument input of the renderer

The renderer in `crates/horizon-ui/src/conversation_view/` treats each
`ConversationDocument` as untrusted input. A document can come from an agent
terminal or from an away device, and it can fail `ConversationDocument::validate`.

## What the renderer guarantees

- **Divider labels (`CONV-117`).** The home can supply a label up to
  `DocumentLimits::MAX_STATUS_BYTES` bytes in a [marked block](sync-protocol.md).
  Draw it as plain text. Measure the wrapped label and reserve its full
  height so it cannot cover other messages. The label cannot open
  links or send input. A marked clear can limit the **Why** summary.
- **No panic on invalid documents.** The renderer tolerates any
  `ConversationDocument`, also a document that fails `validate`. It ignores
  out-of-bounds, inverted or mid-character token ranges, clamps heading levels
  and limits nesting depth and table columns.
- **Bounded work per frame.** The virtual list lays out and draws only the
  blocks in view and an overscan band. Slot prefix sums accumulate in `f64`
  without allocating per frame. Before paint, `premeasure.rs` measures only
  unmeasured or embed-changed slots in the visible and overscan window,
  capped at `MAX_PREMEASURE_PASSES` (4) off-screen passes using read-only
  `EmbedPainter::known_image_size` and `EmbedPainter::measure_embed_height`
  probes with no file, network, or texture side effects. If a painted height still shifts during pass 0, the frame calls
  `ctx.request_discard` at most once (on pass 0 only) and never requests
  continuous idle repaints. The block layout cache has two bounds:
  an entry limit (`DEFAULT_CACHE_CAPACITY`, 256 entries) and a byte budget
  (`DEFAULT_CACHE_MAX_BYTES`, 8 MiB). It evicts the least recently used
  entries above either bound. It does not evict an entry that the current
  frame used, so the cache can exceed a bound while more than that amount is
  in view. That excess is limited to the blocks in view and the overscan band,
  and the cache goes back below both bounds when the view shrinks.
  A repaint can move a reply to another line ID. A single remembered
  ID can point into that cache without keeping any layout alive.
  A matching hash across IDs cannot establish text identity. Check
  the complete current text layout job before sharing glyphs and build
  links and chunk boundaries from the new block.
- **Open a document link only on a click.** The renderer checks
  each link target again with `horizon_conversation::links::is_allowed_link_target`
  before styling it as a link and before it emits `ConversationAction::LinkClicked`.
  Targets that fail the rule render as plain text and emit no action. The widget
  emits `ConversationAction::LinkClicked` as pure data only after a click on a
  glyph of that link, and the application decides how to open the URL.
  The space after the text in a reply line can select the end of that line.
  A click in this space or a drag across a link must never open the link.
  Keep the click area and the text inside the panel when the canvas moves.
  Use the visible area in screen coordinates only to find the end of a drag.
- **Wrapped reply addresses.** The two adjacent OSC 8 labels must
  have the same permitted HTTPS target. Only omit a wrap space if the
  combined text equals that target byte for byte. This changes neither
  the target nor the click rules. Never join arbitrary address fragments.
- **Visible addresses.** In a reply, the reader makes a complete visible HTTPS
  address without an OSC 8 link a link of the document. The visible text is the
  target. The text must stand in one style run, outside inline code. An address
  at a row end or across a row end stays text, because the program can have cut
  it there. In a reply paragraph, heading or table cell, the reader
  can show the destination of a local OSC 8 link after the label as plain
  text. The renderer can offer a click on the visible address. There is no
  HTTP target field in the document. An explicit link owns its whole label.
  Check the whole displayed word across style runs. Require HTTP, one ASCII
  host label that starts with a letter, a decimal port from 1 to 65535
  without leading zeros, and an optional path and fragment. Exclude
  `localhost`, IDN prefixes, user information, escapes, query strings,
  spaces within the address and invisible suffixes. Ignore surrounding
  punctuation. Recheck the syntax and the exact visible characters on a
  click. The name does not establish that the destination is local or
  trusted. Do not fetch a preview or follow the address automatically.
- **One visible Markdown address.** Treat the entire reply as untrusted.
  Only a complete, top-level, plain paragraph can add a click area for
  the address in `[label](address)`. Require simple words in the label.
  Reject styles and explicit links. Keep every character. Check local
  addresses with the same rule as above. For HTTPS, require the document
  link check, ASCII host labels, a valid port if present, and simple URL
  characters. Exclude escapes and user information. Never join parts of
  a destination across a space. Check the exact visible characters and
  the address again on a click. This rule cannot create a document link,
  an embed or an automatic action.
- **No file or network access.** The widget opens no file, starts no process
  and makes no network request. It never mutates domain state or writes to a
  terminal.
- **Navigation-key isolation in Conversation view.** `conversation_view::nav_keys`
  assigns one owner per frame to `PageUp`, `PageDown`, `Home`, `End`, and their
  `Ctrl` (or `Cmd` on macOS) variants without `Alt` or `Shift`, and
  `app/panels/conversation_body/input.rs` filters those eight chords (including press,
  repeat, release, and standalone keypad functional events) before forwarding
  keyboard events to `TerminalView::sync_for_conversation_view`. Zero nav-key
  bytes reach the PTY in Conversation view even when a card is open or the
  composer is unfocused, while `Escape` and `Ctrl+C` remain under `StopGuard`
  and Terminal view keeps its direct PTY forwarding unchanged.
- **Bounded scroll animation and zero idle repaints.** `conversation_view::scroll_anim`
  drives **Jump to live**, `End`, `Ctrl+End`, `Home`, and `Ctrl+Home` with a
  fixed `190 ms` cubic ease-out (`SCROLL_ANIM_DURATION_SECS`) capped at `1.5`
  viewports (`SCROLL_ANIM_MAX_TRAVEL_VIEWPORTS`), clamping non-finite inputs,
  moving strictly through `ScrollAnchor`, `scroll_to_block`, and
  `jump_to_latest` with zero per-frame heap allocations, cancelling within 1
  frame on scrolling user input, bypassing animation under reduced motion
  (`style.animation_time <= 0.0`), and requesting zero repaints once landed or
  cancelled.
- **Embeds go through EmbedPainter.** The widget draws embeds only through the
  `EmbedPainter` trait that the application supplies. The default placeholder
  paints fallback text and emits `ConversationAction::EmbedOpenRequested` only
  on click.
- **Text stays plain text.** The renderer never parses block text as Markdown
  or HTML. Special characters in `Inline` text stay literal characters.

## What the renderer does not guarantee

- It does not validate a destination or subsequent redirects after the
  application receives `ConversationAction::LinkClicked`.
- It does not decode or validate image bytes. The `EmbedPainter` of the
  application owns image decoding and file access.
- It does not hide secrets or offensive text that a document contains. The
  renderer shows the text that the document holds.

## Untrusted: local file paths and image bytes for embeds

`crates/horizon-core/src/conversation_assets/`, `crates/horizon-core/src/picture.rs`,
`crates/horizon-ui/src/conversation_view/image_budget.rs`, and
`crates/horizon-ui/src/conversation_view/image_cache/` resolve and decode
local files named by `Embed::asset`. Because an agent can print arbitrary paths
or write malformed image files, every asset reference and every file byte is
untrusted input.

Row breaks in the first paragraph of a submitted person turn are
untrusted too. The reader can remove its own inserted separators in a
leading image or PDF path only if the result matches the current upload
layout, both complete folder digests, the exact file name shape and
the usual local asset syntax. Keep literal spaces, other paths, links
and reply examples unchanged. A root may break inside a known
cache suffix (`/.cache` or `/Library/Caches`). Otherwise a break in the root
needs a match with the root established by the first path. A perfect textual copy can
produce an embed. This never grants access or marks the file as sent
by the agent. The same panel and file checks apply to every request.

## What the asset resolver and image loader guarantee

- **No network access.** `horizon_conversation::embeds::is_network_or_url_ref`
  and `horizon_core::conversation_assets::resolve_asset` reject every URL scheme
  (`http://`, `https://`, `file://`, `data:`, and other `scheme:` prefixes) and
  network/UNC paths (`//`, `\\`) before touching the filesystem.
- **Root confinement, own panel uploads, agent-sent files, symlink safety, and
  no existence oracle.** `resolve_asset` and `open_resolved_asset` accept a
  file only when it matches one of the panel's allowed sources:
  1. `panel_cwd`, explicit `attached_files`, or `agent_output_dirs` (confined
     within the canonical directory root or, for an attached file, its canonical
     parent directory).
  2. `panel_upload` (`PanelUploadScope`, in
     `crates/horizon-core/src/conversation_assets/upload.rs` and
     `dir_identity.rs`): complete Device Sync uploads (`is_upload_name`)
     directly inside this panel's own private upload folder below
     `horizon/panel-files/node-<digest>/panel-<digest>/` in the user cache
     folder or legacy `.horizon-panel-files/panel-<digest>/`. Both private
     upload tree isolation and own-panel ownership are decided by the identity
     of opened directories (`(st_dev, st_ino)` from opened handles via
     `MetadataExt`), never by path spelling, `Path::starts_with`, string
     comparison, `canonicalize` of a request path, or case folding. Before the
     walk, the resolver opens the current and legacy upload roots (when they
     exist) without following symlinks below the cache or home folder and
     records their `(st_dev, st_ino)` identities. Every directory handle opened
     during `walk_confined_in_dir` (including root ancestors and `agent_sent_files`
     parent walks) is compared against those identities. To qualify as own
     upload, the asset path must be absolute or start with `~/`, must contain
     no `..` component, must open a parent directory handle with the same
     `(st_dev, st_ino)` as this panel's own opened private upload folder
     (checked for owner UID, `0700` mode, and `O_NOFOLLOW`), and must open as a
     user-owned regular file with `O_NOFOLLOW | O_NONBLOCK` and `fstat` device,
     inode, owner, and size checks. Every other path that enters either private
     upload tree (another panel's upload folder, changed letter case on
     case-insensitive APFS, NFC/NFD folder normalization variants, symlinked
     ancestors, bind mounts or firmlinks, unfinished `.part` files, non-upload
     names, subdirectories, and symlinks) is refused even when `panel_cwd` is
     `$HOME` or `agent_sent_files` names the path.
  3. `agent_sent_files` (files the agent sent in this conversation): a path is
     allowed only when it appeared in an explicit sent-file marker in a
     non-code, non-quote AGENT block of this panel's own conversation (never
     from a PERSON block, tool output, or quoted output), contains no `..`
     segments, expands `~/` only to the home directory of the user that runs
     the panel (never `~otheruser/`), stays outside other panels' private upload
     folders, and passes every other check (regular file, no symlink escape from
     its own canonical parent directory, size cap, no device or FIFO, no URL).
     This source is used locally to show a downscaled picture in that panel and
     for **Open**. Over Device Sync, a home that declares `conversation-files-v1`
     can also serve an `agent_sent_files` entry to a subscribed `DeviceRole::Full`
     away device through `horizon-hub`; the
     local conversation view itself never sends the file anywhere.
  4. `places` (`PanelPlaceScope`, in
     `crates/horizon-core/src/conversation_assets/places.rs`): a picture in a
     place that the panel file preview of this panel serves. This source is the
     last one. It uses the place rule of the preview (`panel_file_place` in
     `crates/horizon-core/src/sync/panel_file.rs`), not a copy: the working
     folder of the panel, the user temporary folder, and the home folder minus
     the refuse list. Thus a picture that the agent makes in the worktree of
     another repository loads. The source adds these limits:
     - The path in the document and the real path must have the extension of a
       picture. The decoder then accepts only raster image data.
     - A path with a `..` component does not use this source.
     - A symlink can lead out of the working folder only when its real target
       is in a served place. After the place rule, the confined walk opens the
       real path. The resolver refuses the file if the walk came to another
       path, or if another user owns the file.
     - The private upload folders of other panels stay closed. The place rule
       and the directory identity guard of the walk both refuse them.
     - The panel must run on this computer. An SSH, remote workspace, machine,
       transient or synced-mirror panel does not have this source.
  A kept copy is not one more source. When a path of source 3 has no file, the
  resolver can open the copy that the home made when the agent sent that picture
  (`crates/horizon-core/src/conversation_assets/kept/`). These rules apply:
  - The paths of the copies come from the session log of the agent. A log line
    can thus make Horizon copy a picture that the user owns. The copy goes only
    to a private folder of the same user. The refuse list, the size limit, the
    owner check and the check of the picture header come before the copy.
  - A copy needs the same sent-file marker as its original. The panel ID and the
    full path select the copy. A refused path never gets a copy.
  - The folder `horizon/sent-pictures/` is a private tree, as the upload trees
    are. The identity guard of the walk refuses each path into it.
  - A picture that the user deleted can stay there for 30 days. Refer to
    [the decision](../../architecture/sent-picture-copies.md).
  The session log of Claude Code or Codex can name the picture of a message that
  shows only `[Image #n]` (`agent_work/sent_pictures.rs`). This name goes in the
  document as an embed of a person turn. It is not a source and it gives no
  access: do not add its path or its folder to a permitted source.
  Every allowed source resolves the path component by component starting from
  the canonical allowed directory using relative `openat`/`statat`/`readlinkat`
  calls with `O_NOFOLLOW` on Unix (and equivalent component-by-component
  `symlink_metadata` + `read_link` steps on other platforms). The resolver
  decides inside-source membership from data inside the source only and never
  touches any path outside the source. The `places` source is the one exception:
  it reads the metadata of the named path and of its links to find the real path
  before it decides. Its answer for a refused place is the same `Refused` with a
  file and without one.
  - Any path that does not start inside an allowed source, any `..` step that
    leaves the source, any symlink with an absolute target or a relative target
    that leaves the source, and any symlink chain above `MAX_SYMLINK_HOPS` (16)
    returns `Refused` (`"File refused"`) immediately before any outside
    filesystem call.
  - `Missing` (`"Missing file"`) is returned only when every existing component
    stays inside the allowed source, the remaining path stays inside the source,
    and the next component does not exist inside it.
  - Permission denied, not a directory, name too long, symlink loops, special
    files, and handle verification mismatches all map to `Refused`
    (`"File refused"`). Thus, any path outside the allowed sources produces the
    same `Refused` state and label whether or not a file exists at that path.
- **Regular files only and TOCTOU verification.** `open_resolved_asset` checks
  symlink metadata before opening, refuses directories, FIFOs, sockets, and
  device files without blocking (`O_NONBLOCK` + `O_NOFOLLOW`), opens the final
  file through the same confined walk, and verifies handle metadata (`fstat`
  device and inode match and regular-file type) before reading. Control and
  bidi/invisible format characters are rejected.
- **Hard size and decompression-bomb caps.** Files above
  `MAX_CONVERSATION_ASSET_BYTES` (20 MiB) are refused before reading and checked
  again on the opened handle. Header probes and decodes in
  `horizon_core::picture` enforce `MAX_PICTURE_SIDE` (16,384 px),
  `MAX_PICTURE_PIXELS` (64M pixels), and `MAX_DECODE_BYTES` (768 MiB) across
  PNG, JPEG, GIF (first frame), WebP, and BMP, and downscale decoded RGBA pixels
  to at most the target panel width at the current scale.
- **Off-UI-thread bounded work, prompt stop, and fixed-point texture budget.**
  `ConversationImageWorker` runs all file I/O and decoding on one background
  thread with a bounded queue (`MAX_PENDING_IMAGE_REQUESTS = 32`), purges
  cancelled entries before checking queue capacity so rapid scroll cancellations
  cannot starve new requests, and supports cooperative cancellation when a block
  leaves view. Dropping the worker sets the stop flag, drains queued jobs
  without running them, wakes the worker, and returns immediately without
  waiting for an in-flight decode. The stop flag is checked between jobs and
  inside bounded file reads and decode stages. `ConversationImageCache` requests
  decodes only for visible blocks, caps in-flight jobs
  (`MAX_IN_FLIGHT_DECODES = 8`), caps submissions per frame
  (`MAX_DECODE_REQUESTS_PER_FRAME = 4`), caps re-decodes per image in a sliding
  window (`MAX_REDECODES_PER_IMAGE_PER_WINDOW = 3` per `REDECODE_WINDOW = 2 s`),
  caps GPU uploads (`MAX_TEXTURE_UPLOADS_PER_FRAME = 2`), clamps targets to the
  active GPU/egui `max_texture_side`, remembers failures without re-probing
  every frame inside a bounded entry table (`MAX_CACHED_IMAGE_ENTRIES = 512`)
  without evicting visible failure entries (re-probing only visible `Missing`
  entries off the UI thread on each `doc.revision` advance, or at most
  `MAX_MISSING_REPROBES` (`4`) times in sequence after bounded exponential
  backoff from `2 s` to `30 s` on active frames, subject to the sliding
  per-image rate limit and requesting no repaint at rest; when that rate limit
  delays the re-probe of a new revision, the cache requests one repaint at the
  end of the rate window; a visible `DecodeError` entry, which can be a file
  that is not complete, is requested again one time on each `doc.revision`
  advance, with the same rate limit, no retry after a wait and no repaint at
  rest; `Refused` and `TooLarge` entries are never requested again unless
  panel roots change), and evicts only
  off-screen least-recently-used textures (never a texture drawn in the current
  or previous frame) to stay within both `DEFAULT_IMAGE_TEXTURE_BUDGET_BYTES`
  (64 MiB) and `MAX_UPLOADED_TEXTURES` (128). When the visible set exceeds the byte budget,
  `plan_visible_targets` scales all visible targets down by one discrete common
  factor (`BUDGET_SCALE_STEPS` on `TARGET_SIDE_STEPS` with
  `REDECODE_HYSTERESIS_RATIO = 1.35`) to reach a fixed point; any request that
  still cannot fit waits as a placeholder without requesting idle repaints until
  room appears. One total pure function (`visual_for` in
  `image_cache/entry.rs`, with no wildcard arm) decides the painted visual for
  every `(entry state, gate phase, dimensions, motion)` combination, and
  `sync_visible_loading_gates` derives its loading check directly from it.
  Visible on-screen pictures queued for probe (`QueuedForProbe`, including
  unknown-size pictures when the probe budget is full), queued for decode
  (`QueuedForDecode`), `Probing`, `Decoding`, or awaiting upload
  (`HandoffFrame`, excluding `ReprobingMissing`) run `PlaceholderLoadingGate`
  so no picture paints an empty `AntiFlashDelay` body for longer than `120 ms`
  plus one frame, and `sync_visible_loading_gates` schedules at most one
  bounded `request_repaint_after` per frame (`120 ms` anti-flash delay, `32 ms`
  shimmer cadence while queued or loading and visible, or one-shot `250 ms`
  minimum dwell completion), requesting zero gate repaints when missing,
  settled, failed, `WaitingForBudget`, `RetryWait`, off screen,
  overscan-clipped, or under reduced motion.
  The UI shows the same unavailable label (`"Image unavailable"`)
  without **Open** for both `Missing` and `Refused` paths, and strips control
  and bidi/invisible characters while bounding displayed embed file names and
  fallback text to `MAX_EMBED_DISPLAY_TEXT_CHARS` (120) characters.

## What the asset resolver and image loader do not guarantee

- They do not sanitize image pixels beyond decoding to RGBA8; the GPU texture
  upload displays the decoded pixels inside the embed frame.
- They do not prevent an agent from writing valid image files inside its own
  working directory.
- Because private upload tree isolation is decided by the identity of opened
  directories (`(st_dev, st_ino)`), it does not block a hard link to an
  uploaded file placed inside another allowed root (the hard link shares the
  file inode in a different directory outside the upload trees). A local
  process running as the home user already has full read and write access to
  every upload folder and can copy, hard-link, modify, or replace files anyway.
- `places` trusts the paths in the conversation document of the panel. An agent,
  or a program whose output the agent shows, can name a picture that the user
  owns anywhere below the home folder, apart from the refuse list. The panel
  then shows that picture. A symlink that a same-user process makes can lead to
  such a picture too. The refuse list cannot name each program that keeps
  private pictures in the home folder.
- Because `agent_sent_files` trusts explicit sent-file markers printed in an
  AGENT block of that panel, terminal output in an AGENT block can name any
  readable file of the user that runs the panel. Locally, the panel shows a
  downscaled copy for picture files and opens a file only when the person clicks
  **Open**. Over Device Sync, a home that declares `conversation-files-v1` can
  serve an `agent_sent_files` entry to a subscribed `DeviceRole::Full` away
  device through `horizon-hub` (subject to the home refuse list, regular-file,
  owner, and size checks; the refuse list does not apply to the panel's own
  upload, which the resolver matched by the identity of its opened folder, or to
  the kept copy of a sent picture, which passed the list before the copy). The rule never grants
  access from PERSON blocks, tool output, or quoted output.
- **Panel sources and non-blocking resolver-gated Open.** One shared source in
  `horizon-core::conversation_assets` (`PanelConversationAssetSource`, reached
  through `panel_conversation_asset_roots_for_node` on desktop and
  `SyncPanelRegistration::conversation_assets` on the home publisher) builds a
  panel's `ConversationAssetRoots` from real panel data:
  1. `panel.launch_cwd` (agent panels keep their original launch directory even
     if the agent changes directory),
  2. `agent_output_dirs` (`default_agent_output_dirs` for local non-transient
     agent panels only: `~/.gemini/antigravity-cli/{brain,scratch,media_cas}`
     and `~/.gemini/tmp` for Agy; `${CLAUDE_CONFIG_DIR:-~/.claude}/{image-cache,paste-cache,downloads}`
     for Claude Code; `${CODEX_HOME:-~/.codex}/{generated_images,attachments,cache,.tmp}`
     for Codex; relative env overrides are ignored, and always empty for
     transient, synced-mirror, and non-agent panels;
     root agent configuration folders holding sign-in files stay excluded, and
     every file still undergoes confined `openat`/`O_NOFOLLOW` traversal,
     private upload tree isolation, size caps, and raster image decoding for
     inline pictures),
  3. `panel.attached_files()` (local file paths dropped, picked, or pasted into
     that panel through `app/file_drop.rs` or submitted through the conversation
     composer in `app/conversation_composer.rs`, deduplicated and bounded at
     `MAX_PANEL_ATTACHED_FILES = 128`; a **Send** on a synced-mirror panel
     records nothing here, because its paths are paths that the home saved
     and name no file of this device),
  4. `panel_upload` (`PanelUploadScope` for `(local_node_id, panel.local_id)`
     only, always `None` for transient and synced-mirror panels),
  5. `doc.agent_sent_files` (explicit sent-file markers recorded by
     `horizon_conversation::document::build` from non-code, non-quote AGENT
     blocks only), and
  6. `places` (`PanelPlaceScope`, pictures only, for a panel that runs on this
     computer). The home publisher does not keep the `places` of the
     registration. It sets them itself while
     `SyncConfig.allow_panel_file_fetch` is `true` and the registration has a
     `file_working_dir`.
  Each agent panel in Conversation view constructs its `ConversationImageCache`
  lazily only when its document contains an embed, backed by one shared lazy
  application-wide `ConversationImageWorker`. Closing a panel, switching to
  Terminal view, turning `features.conversation_view` off, or moving a panel
  off-screen cancels in-flight jobs and releases uploaded GPU textures. Clicking
  **Open** on a file row, or on a picture that Horizon cannot decode, enqueues `ConversationImageWorker::open_asset`
  on the background worker thread, which validates the path with
  `resolve_asset_for_open` (enforcing syntax, no network/URL, root confinement,
  symlink safety, and regular-file checks without blocking the UI thread) before
  invoking the application's non-blocking system opener (`horizon_core::open_url`).
- A click on a picture or on **Open** emits
  `ConversationAction::EmbedOpenRequested` as pure data. Only a click of the
  person makes this action. The panel integration selects one of these routes:
  - **Picture of a local panel:** the preview window decodes the file on the
    image worker with the same `ConversationAssetRoots` as the picture card.
    The click gives no wider access than the card has.
  - **Picture of a mirrored panel:** no program or file of the away desktop
    gets the path. `file_open/conversation.rs` sends the path in a panel file
    fetch, and the home applies its rules for that fetch without a change. If
    the home does not send the original, the window asks for the copy of the
    picture card by stream epoch, revision, block and embed index, so this
    request carries no path. The reply goes through the same private folder,
    decode limits and type check as a fetched file.
  - **File row of a local panel, or a local picture that does not decode:**
    `resolve_asset_for_open` validates the path on the image worker thread
    before an external program starts.
  - **File row of a mirrored panel** (`EmbedOpenPolicy::RemoteHomeOnly`): the
    shared `embed_open_button` helper draws **Open** disabled with hover and
    assistive text `"This file is on the home device"` and emits no action.
    `handle_conversation_actions` also keeps its `is_remote` guard.

## Device Sync (`conversation-v1`)

When a home workstation streams a `ConversationDocument` over Device Sync,
`crates/horizon-sync-protocol/src/conversation/` and
`crates/horizon-core/src/sync/conversation/` enforce the same `DocumentLimits`,
`is_allowed_link_target`, and `is_valid_embed_path_syntax` rules on both sides
of the wire. `ConversationFull` (field `11` on the final chunk) and
`ConversationDelta` (optional field `10` when changed) carry
`ConversationDocument.agent_sent_files` so the away document stays equal to the
home document, bounded by `DocumentLimits::MAX_EMBEDS_PER_DOCUMENT` (`512`) and
`DocumentLimits::MAX_ASSET_REF_BYTES` (`512`) with control, bidi,
line-separator, and invisible characters and URL/UNC paths rejected by the
shared rule. On the away device, `agent_sent_files` are paths of the home
workstation's file system named by terminal text and are untrusted display data
and opaque identifiers only: the away side must never open them as local files
(`RemoteConversationState` offers no local file resolution for them, and
`panel_conversation_asset_roots` returns empty `ConversationAssetRoots` for
transient and synced-mirror panels). A home can serve an `agent_sent_files`
entry by document identity over `conversation-files-v1` through `horizon-hub`
to a subscribed `DeviceRole::Full` away device. On a mirrored panel where the home declares `conversation-files-v1` and the
device holds `DeviceRole::Full`,
`crates/horizon-ui/src/conversation_view/embed_download.rs` and
`crates/horizon-ui/src/app/sync/file_download/` draw non-picture sent-file
rows with a **Download** button and, when
`features.conversation_auto_save_files` (default `true`) is on, save newly
arrived non-picture sent files up to `25 MiB` automatically while the
Conversation view is open. The document, the asset text, the size text, the
revision order, and the times of arrival all come from the home and are
untrusted; both the file name and the size text pass through
`sanitize_embed_display_text`. This change guarantees that no older row saves
automatically (each full document is baselined and a delta is live only within
`2 s` of `unobserved_since`), automatic saves are bounded to at most `20` files
and `256 MiB` per panel in a run and `25 MiB` per file (enforced by the home
through `max_bytes` and again by the save engine), every automatic-save failure
is quiet and leaves **Download**, nothing is opened or run without a click on
**Open**, the file name on disk comes only from the save engine
(`sanitize_conversation_file_name`), the saved file has mode `0600` and no
execute bit, and **Open** checks off the UI thread that the path is a regular
file before calling `horizon_core::open_url`. This change does not guarantee
what the default program of the system does with the content of the file; a
home with **Full access** pairing can send up to those bounds of unwanted files
into `Downloads/Horizon` while the Conversation view is open (the setting
`features.conversation_auto_save_files` turns automatic save off), and Linux
has no OS quarantine mark (macOS sets `com.apple.quarantine` on best effort).
See `docs/review/trust-boundaries/sync-protocol.md`, `sync-hub.md`,
`sync-publisher.md`, and `sync-subscriber.md`.

## Untrusted: composer input, dropped file names, and clipboard images

The composer widget (`crates/horizon-ui/src/conversation_composer/`) and its
panel integration (`crates/horizon-core/src/panel/conversation/composer.rs`,
`crates/horizon-ui/src/app/conversation_composer.rs`, and
`crates/horizon-ui/src/app/file_drop.rs`) accept pasted text, dropped or picked
file paths, and clipboard image payloads. Each of these inputs is untrusted
until validated.

## What the composer integration guarantees

- **A click does not authorize terminal input.** When the active desktop
  panel shows a message field, loss of focus alone cannot route a text,
  paste, image paste or input method event through the hidden terminal.
  The terminal reads a separate snapshot of the same keys. Protect that
  path even if a widget has already handled the event. A deliberate
  `Ctrl+Escape` handoff leaves the existing write checks in place.
- **A Wayland paste keeps its destination.** A clipboard source can
  supply unusable file data with plain text and delay either format.
  Record the panel and the input destination before reading the data.
  Deliver a file to the draft only through the usual attachment checks.
  A text result for that field can only edit the draft within its byte
  limit. Discard a pending field result when the destination changes.
  Discard an earlier terminal result when that panel returns to field
  input. An open choice form cannot register the hidden terminal as
  a paste destination. A paste already delivered to the terminal cannot
  be recalled.
  While a source delays the reply, keep Send and Enter from submitting
  the partial draft. Limit the hold to the receiving field. Expire a
  stalled request after 15 seconds. Ignore a late reply. The hold
  cannot grant write access or queue a send.
- **A picture accepted by a draft stays there.** Saving the pixels and
  checking the file size both take time. Match each result to the
  original field and pending picture. A view change cannot turn the
  result into terminal input or a remote upload. Ignore results after
  expiry or removal of the field. Keep the existing size, count and
  send checks. Saving the file grants no permission to send it.
- **The text cursor moves only the view inside the draft.** Use the
  position in the text layout of that field. A change in the field
  height cannot change the draft, its selection or its files.
  It cannot send input to the terminal.
- **No PTY write during paint.** The composer widget emits `ComposerAction`
  values as pure data. Only `HorizonApp::execute_composer_actions` writes
  planned bytes to the panel PTY after paint finishes.
- **Sanitized paste and delayed Enter.** Every submission passes through
  `plan_panel_submit` and `plan_submit_bytes`, which strip C0, DEL, and C1
  control bytes (keeping only `\n` and `\t`), enforce `ComposerLimits::MAX_DRAFT_BYTES`,
  wrap in bracketed paste when the terminal has `BRACKETED_PASTE` enabled, and
  schedule `\r` on `DelayedTerminalWrites` after `PROMPT_SUBMIT_ENTER_DELAY`.
  Pending delayed writes are cancelled when the panel closes or restarts.
  A second composer send on this panel cannot insert a paste before a
  pending Enter. The field keeps the second draft. The panel checks
  again at dispatch. This local guard makes no claim about delivery
  or concurrent input from another device.
- **Outgoing preview (CONV-23).** The desktop can read the original
  draft for its own pending submit. Limit the input before escaping
  control and direction characters. Bound the resulting plain text
  again. Count attachments without reading their names or paths.
  The row cannot open links or files, send input, claim delivery or
  alter the program's queue.
- **New sends from an away desktop (CONV-23).** Use the live subscriber
  and the last board summary for this panel's own home. Text in a
  terminal or a conversation cannot establish a connection. Check
  before taking the draft and again before dispatch. A known outage
  leaves the draft and ready files out of the input queue. A refusal
  after paint cannot replace a newer draft. This check grants no
  permission and cannot detect a silent network failure. Input already
  accepted can still replay after a disconnect (SYNC-113).
- **Draft while the agent works (CONV-28).** The tooltip on the disabled
  arrow and the refusal for the arrow or Enter describe the local draft.
  They make no claim about when the agent will finish. A blocked press
  cannot send, add a pending item, or interrupt the agent. A later
  state change cannot turn that press into a send on release. An earlier
  gesture cannot arm a new press, even when the inactive button
  missed the earlier release. If work starts after the paste and stops
  the final Enter, a fixed notice tells the person to check **Terminal**.
  This notice cannot confirm delivery or cause a retry. The composer
  never replaces a newer draft or its files with the first draft.
- **Kept draft after a mirrored exit (CONV-140).** The home supplies an
  untrusted fallback reason. Only `AgentExited` selects the fixed exit
  notice. The docked field still takes local text, including a key in the
  frame of the switch. The composer cannot submit, send a command, change
  models or stage files in this state. A kept field that holds focus
  continues to consume the frame's keyboard events before the terminal.
  Recheck the latest conversation state at dispatch and before a delayed
  Enter. An exit or a wait for a new document can precede the terminal
  update. In either state, refuse the write and keep the draft. A new
  document cannot replay a cancelled action. The notice grants no
  terminal input rights.
- **Untrusted file names and bounded attachments.** File paths from drops or
  the file picker have control characters stripped and shell-significant paths
  single-quoted by `format_attachment_ref`. At most 10 files of at most 20 MiB
  each are accepted, and file size checks run off the UI thread. A file size
  check that hangs (for example on a network mount that does not answer)
  costs only itself: it loses its worker slot after 100 ms, shows the inline
  message that the file cannot be read after 10 s, and at 56 hung checks each
  new file fails at once with that message (CONV-24). Clipboard
  images reuse `ClipboardImages` to write private PNGs off the UI thread.
  Picture attachment thumbnails and full previews decode off the UI thread
  through the shared `ConversationImageWorker`, confined strictly to the
  panel's staged `attached_files` and `MAX_CONVERSATION_ASSET_BYTES`.
- **Single total write decision and checked multi-step writes.** Every PTY
  write from the composer passes through `plan_composer_action_with_prompt`,
  which matches exhaustively over `PanelAgentState`, `QuestionCardForm`,
  `PermissionPromptForm`, `AgentKind`, and `ComposerAction` with no wildcard
  fallthrough arms. Free-text submission is refused (keeping the draft and
  showing an inline reason) while the agent is working, in alternate screen,
  exited, showing a permission prompt, or showing a question card without a
  reachable free-text option digit (`1`..`9`), including Review and Fallback
  cards. Multi-step writes execute through the checked state machine in
  `crates/horizon-core/src/panel/conversation/write_machine.rs`
  (`CheckedWriteSequence`, `ExpectedPanelStates`, and
  `DelayedTerminalWrites::advance_due_guarded`): before a delayed step fires,
  `validate_step` checks the live terminal state against that step's expected
  states (`WaitingForInput` for plain prompts and model commands;
  `FreeTextQuestionEdit` accepting
  the original parsed card form or the named transitional `Fallback` form while
  the typed text replaces `"Type something."`; `MultiSelectQuestion` for
  multi-select toggles and Submit). If the live state is not expected (including
  when a permission prompt opens before the delayed `\r` fires), the remaining
  steps are dropped with a visible inline reason and the snapshotted
  `ComposerDraft` (text and attachments) is restored so typed text is never
  lost silently. `derive_agent_state_with_status` derives
  `PanelAgentState::Working` from three sources: a position-verified live
  status row directly above the input box, a live `esc to interrupt` footer
  below the input box with no spinner row, or panel `AgentStatus::Working`
  when no higher-precedence state (`Exited`, `AlternateScreen`,
  `PermissionOpen`, `OverlayOpen`, or `QuestionOpen`) or completed turn summary
  is active. `AgentStatus::Idle` does not promote `WaitingForInput` to
  `Working`, and `detect_agent_status_from_bottom_lines` stops before completed
  turn markers. Clicking **Stop** keeps keyboard focus where it was (the
  composer stays focused if it held focus). While `Working`, clicking **Stop**
  or pressing plain `Esc` (with or without a draft) emits
  `ComposerAction::Interrupt` and keeps the draft. One per-panel `StopGuard`,
  which `ConversationSource` in `horizon-core` owns, holds the record of the
  last Stop: the last interrupt-like key (the **Stop** control, `Esc` in any
  encoding, or `Ctrl+C`) that the composer wrote while it showed `Working`.
  The pure function `decide_interrupt` makes the decision for each
  interrupt-like key from the time, the time of the last Stop, and the path
  (`InterruptPath`), with a total match. `classify_interrupt_like_action`
  gives each key class the same path value, so the decision cannot be
  different for `Esc`, `Ctrl+C`, and the **Stop** control. For
  `STOP_POST_COOLDOWN` (600 ms) after a Stop, (a) each further `Esc`,
  `Ctrl+C`, and **Stop** writes zero bytes on every local input path of the
  panel (composer key dispatch, the **Stop** control, and the panel terminal
  keyboard handler in Conversation view and in Terminal view, including Kitty
  `Esc` and `Ctrl+C` press and release sequences), for every agent kind, while
  the agent works and after it returns to idle. A key that writes zero bytes
  does not move the window. `Esc` or `Ctrl+C` to an open permission card,
  question card, or agent overlay (`InterruptPath::CardOrOverlay`) is written
  at once, and keys that are not interrupt-like are not changed. The card of
  waiting Codex questions takes no key: a composer key uses the working path
  when the document has an active status and the idle path when it has none.
  (b) The
  **Send** button is painted disabled and ignores clicks, so a click on the
  place of **Stop** cannot send a restored prompt. (c) `Enter` sends, unless
  Stop restored the stopped prompt in that window. A text edit by the person
  permits **Send** and `Enter` again at once and does not end (a). After the
  window, the next interrupt-like key is written again, and only a Stop
  starts a new window. The guard has no phases and reads no derived agent
  state after the Stop. No code must advance it for each frame, so a view
  that does not render, a view switch, or a turn that starts in Terminal view
  cannot make **Stop** write zero bytes after the window. With no Stop from
  the composer, the guard changes no key. If the document shows the same
  working status text and the panel is quiet (`AgentStatus::Idle`)
  `STOP_FALLBACK_RELEASE_AFTER` (2 s) after a Stop,
  `StopGuard::effective_agent_state` gives `WaitingForInput` (**Send**), so a
  wrong working state does not prevent a send. This rule is a pure function of
  the record of the last Stop. It changes the shown state only and never makes
  a key write zero bytes. Stated limits: (1) a second **Stop** more than
  600 ms after the first is written while the composer still shows `Working`,
  also when the working state is wrong and the agent is idle; (2) keys through
  the terminal keyboard handler with no Stop from the composer are not
  guarded, which is the usual terminal behavior; (3) the **Send** rule
  compares the working status text with the text at the last Stop, so a later
  turn that shows the same text while `AgentStatus` is `Idle` also shows
  **Send** until the text changes. While `Idle` with a draft, plain
  `Esc` writes zero bytes. Stop, forwarded keys, question-card
  actions, and permission-card answers emit only the fixed bytes permitted by
  that state and card form.
- **Queued Codex questions (CONV-127).** The preview text and the question
  fields from a home are untrusted. Only a complete queue immediately
  above a live input box, with matching previews in the last 80 rows,
  gives the reader a waiting card. A change to the activity label
  does not prove a question. Check the duration and interrupt hint.
  Reject a link or a tool header in place of that status. An exact
  copy of the complete group at this position can look the same.
  If the previews disappear, the full status, a colored count and bold
  keys above the live box can give a divider with a fixed shortcut.
  The keys can be bold in the default color or a neutral theme gray.
  Previews directly after a tool result give the card only when the
  first row of each preview is in one chromatic color from the first
  column, without a link. Tool output is indented. An unindented copy
  in the same color can look the same.
  A perfect copy of the controls can also trigger that notice. The
  status row stays the document status, so the panel is working: Send
  waits and Stop or Esc sends only the usual interrupt, the same as a
  live status directly above the box. On a desktop the divider adds no
  key and no action. The document holds the count as
  `BlockBody::QuestionsWaiting`, and only the home can use it to open
  the form for a Device Sync client (SYNC-170). A copy of the controls
  can then get the fixed `Shift+Left` key, which selects no answer. Up to three dim detail rows without links below a status are
  removed with it. Their text is not read.
  Never expose a queued action, permission, default choice or free-text
  answer on that evidence. The open form can name an existing unknown
  prompt only after its full menu passes the checks outside a fence.
  That title changes no permissions.
  The complete waiting card leaves the main input box available for
  ordinary messages. A status row with the bold `esc` of the program
  between the previews and the queue stays the document status with
  the card. A copy of that row can look the same. It adds only the
  **Stop** control and the Stop path for Esc in the message field: one
  interrupt key and the usual Stop window. It does not change the
  state, the card, Send or **Answer**. A status row without that proof
  adds nothing. The terminal input guard and the
  delayed Enter check still apply. Reject a submit or its delayed Enter
  if the original group is no longer current or the local reader has
  unread bytes. Question labels are plain text with
  deceptive characters escaped. They supply no key bytes. Only a click
  on **Answer** for the current Codex queue can send the fixed
  `Shift+Left` sequence through the composer. It sends no choice or Enter.
  During a local redraw (CONV-137), an unsent click can survive for
  up to 250 ms on the same terminal instance and content generation.
  Never infer safety from a spinner or a timer. Require consecutive
  focused frames, unchanged questions and a settled current read.
  Intervening input cancels the check. The normal dispatch guard still
  rejects a stale document, delayed message or stopped program.
  Check the group on press, release and dispatch. A countdown change
  does not change the group. Reject duplicate clicks and a stale or
  read-only target. The away check requires a complete current stream
  with no pending resync and compares the epoch and question block.
  The subscriber checks the live panel and document under its queue lock.
  Pending input for this panel blocks the action. The subscriber drops
  the key after 500 ms or on disconnect. It rechecks the group before
  dispatch. The key never approves a request or submits a choice.
  Wait up to one second for the form to open. If the same group stays
  visible, return the draft and button to use. Expiry itself sends
  nothing. A retry requires a fresh click and all the same checks.
  Terminal output can imitate the entire structure. This check cannot
  authenticate a question or prevent a change of screen in transit.
- **Open Codex question form (CONV-128).** Terminal output can imitate
  a complete form. Only deduplicate rows preserved verbatim in an
  untruncated fallback with a valid counter, choices and final hints.
  Check the adjacent queue marker and the existing turn and fence
  rules. Keep unmatched previews. A convincing imitation can affect
  presentation. The read-only card sends no input. A form that proves the
  position, the question color, the consecutive choices, the bold cursor row
  and the bold keys gives a question card. A click there writes one digit of a
  choice that the card shows, or the own answer of the person, and only while
  the same question is open. Terminal output that imitates all of this can get
  that digit or that text, the same as for the question cards of the other
  agents. The card never approves an action. Inspect the original rows in
  **Terminal**.
- **Permission menu above a message field with text.** The words of the Claude Code
  layout can stand in terminal output. The reader accepts them only directly above
  the live message field and below a complete permission form. Output that imitates
  all of this can show a card without choices. The prompt has no options, so no
  digit and no `Esc` goes out for **Allow** or **Deny**, and Horizon does not change
  the text in the field. See
  [the ADR](../../architecture/permission-prompt-close.md).
- **Permission prompt display and unknown-prompt safety net.** Terminal text
  inside a permission prompt (command, environment, agent description, diff,
  structured fields, plan Markdown, path, title, option labels) is untrusted
  input. `PermissionPrompt` enforces fixed limits (`MAX_TEXT_BYTES`,
  `MAX_PERMISSION_CODE_LINES`, `MAX_PERMISSION_FIELDS`,
  `MAX_PERMISSION_OPTIONS`, `MAX_PERMISSION_KEY_BYTES`,
  `MAX_PERMISSION_SEND_BYTES`) on every field including `environment` and never
  silently elides the middle of a command or diff: when content exceeds a limit,
  `truncated` is set to `true` and the UI displays a truncation warning with an
  **Open terminal view** button. The command code block shows only the exact
  command with all line breaks intact; outer column-0 dashed separator rules
  (`╌`, `┄`, `┈`) bracketing a command, diff, tool payload, or plan are dropped
  while interior lines stay verbatim, right-aligned header key hints (a key
  prefix such as `ctrl+`, `ctrl-`, `shift+tab`, `esc`, `tab`, or `enter` with
  ` to ` separated by at least 4 spaces) are stripped from line 0 of prompt
  headers only (never from commands, edit filenames, or field values),
  structured `url` and `prompt` fields are extracted only from the proved
  `Fetch`/`WebFetch` form (header, fetch question, paired column-0 dashed rules,
  and base-column `url:`/`prompt:` lines with `url` present) while other tool
  payloads stay verbatim in a monospace code box, `PermissionPromptKind::Plan`
  is classified only from the proved plan-approval form structure (recorded
  header lines, paired column-0 dashed rules, question line, and plan-approval
  option labels, or the empty-body `Ready to code?` form with plan-approval
  options) so words inside a command, description, or diff can never turn a
  command card into Markdown prose (proved plan bodies pass through
  `escape_untrusted_display_text` and `horizon_conversation::markdown::to_nodes`
  before rendering as wrapped Markdown prose), leading Codex `Environment:` and
  `Reason:` metadata lines above `$ ` are separated into
  `PermissionPrompt::environment` (rendered as a quiet metadata field) and
  `PermissionPrompt::description` (stopping at `$ ` so literal `Environment:` or
  `Reason:` text inside a command stays verbatim), and any agent-supplied
  description (whether above the opening dashed rule, from `Reason:`, or in
  `DIM`/`Ansi(8 | 240..=250)` style below the command) is separated into
  `PermissionPrompt::description` and rendered outside the code block in
  proportional prose style labelled as `Agent description:` so a command-like
  description can never read as part of the command. `permission/frame.rs` finds
  the start of a long Claude Code form. From the end of the terminal it follows
  only indented rows, empty rows and rules in the first column, at most
  `FORM_SCAN_LIMIT` (2000) rows, up to the solid opening rule. It also needs
  both dashed rules. Without this proof, the prompt has only the last
  `TAIL_SCAN_LIMIT` (80) rows. The proof depends on Claude Code, which indents
  each row of the payload. A form that asks `Do you want to proceed?` must also
  have its opening rule (`CONV-323`). Below the heading `Tool use`, the name and
  the description come from an MCP server and the arguments come from the model.
  All three are untrusted. `permission/proceed.rs` accepts only the full recorded
  form with zero or two dashed rules, and each other row gives the fallback card
  without answers. The marks of Claude Code for a cut name or description stay on
  the card. A note of Claude Code below a command quotes the command, so its text
  is untrusted too. It must have the gutter ` │` before each row and stand below
  the lower dashed rule (`CONV-338`). An agent process that draws the full screen
  itself
  can draw any form. A prompt whose options have no numbers gets no options, so
  no button can send a key for it. Before painting any
  permission prompt text, `escape_untrusted_display_text` renders C0, DEL, C1,
  bidi override/isolate, and invisible format characters as visible escapes
  (`\xNN` or `\u{NNNN}`) so hidden characters cannot disguise a command, field,
  plan, or path. Option lists and key hints of a prompt or question never become
  a user turn or agent prose while open or in scrollback after an answer.
  The multi-question `Ask  <tab1>  <tab2>  Submit` tab bar is recognized only
  with two spaces after `Ask`, two spaces before `Submit`, at least two
  multi-space-separated tab labels, a tab-switch footer, and never across a
  horizontal form border; the header never leaks. A single-select tab is a
  typed question card only when the strict parser accepts its question, its
  numbered options in order and its `Type something` row. Two forms do not have
  that row: a form that Claude Code shortens, and a form with an own answer
  that is already typed. The parser accepts them only with the `Ask` row at the
  top and the keys of a question at the end. A shortened form offers only a
  list of visible options that starts with option 1. It offers no option of a
  scrolled list or of a multi-select question, and no free text. The rule in
  the first column above the cursor is the top of the form, so text of the
  reply cannot add an option (`CONV-245` to `CONV-247`). The review screen is
  a review card only when every tab ends with ` ✔` and the options are exactly
  `Submit answers` and `Cancel`, and its answers are kept only when the rows are
  `<tab title>: <answer>` in tab order. The card's highlighted option always
  matches the terminal's unique `❯` cursor row (never a stale local UI choice);
  when the cursor row is missing or ambiguous, no option is highlighted and
  `Enter` is neither offered nor forwarded. The active tab is set only when
  `←/→ to switch` is present and SGR inverse styling uniquely marks one tab or
  `Submit`; clicking an inactive tab emits only the exact repeated `Left` or
  `Right` bytes from the proved active tab, and unproved tab bars stay static.
  A multi-select tab never gets option buttons: it shows the read-only agent
  menu card, and every other form maps to `QuestionCardForm::Fallback`; both
  offer **Open terminal view**.
- **Option keys in a short panel (CONV-112).** Treat labels, descriptions,
  prompt fields and option bytes as untrusted. A keyboard mark is a local
  request to show a choice. It does not set the terminal cursor, establish
  a default, grant a role or store a command for later execution. Its
  content hash only invalidates a layout measurement and the mark. It
  cannot authenticate a prompt or distinguish two identical permission
  screens. A partial or unmeasured choice requires a new key press after
  the choice comes into view. A choice taller than the viewport must
  show its start first. A key repeat or a simultaneous pointer press
  cannot confirm a mark. A confirmed choice goes through the current
  form and composer rules and the existing write checks. A direct click
  on a readable option remains a single action. Check the first nonblank
  label line against the list clip after layout and against the preceding
  measurement of this card. An edge, badge or description alone cannot
  answer by pointer, option key, Enter or Space. This check is local to
  the renderer. It cannot establish that the person read a long choice
  or that a remote terminal still offers the same action.
- Interactive
  agent overlays and pickers
  (such as Claude Code `/model`, expanded `More models`, `/status`, and
  bordered navigation overlays like `Rewind` with `to navigate`,
  `Enter to continue`, and `Esc to cancel`, and Codex `/model` `Select Model
  and Effort` and `Select Reasoning Level`) map to
  `PermissionPromptKind::AgentOverlay` (`PanelAgentState::OverlayOpen`), which
  trims the overlay lines out of the conversation body, refuses free text,
  digits, Enter, slash popup, model control, and away composer submits, allows
  `Esc` (even with draft text, keeping the draft) and `Ctrl+C` (empty draft),
  and offers **Open terminal view** on a neutral card. Bordered navigation
  overlays require a horizontal rule above the title and a non-question title;
  unbordered prompts or prompts whose title ends with `?` stay
  `PermissionPromptKind::Unknown` or map to the typed permission classifier.
  State-blocking composer refusals clear automatically when the panel leaves that
  state. Any other prompt-like screen whose exact form is not recognized maps to
  `PermissionPromptKind::Unknown`
  (`PanelAgentState::PermissionOpen(PermissionPromptForm::Unknown)`), which
  refuses free text, digits, and Enter and offers **Open terminal view** as the
  only card action.
- **Static command list and model control.** Slash command suggestions come
  only from a static per-agent table of recorded commands in
  `horizon_conversation::composer::commands` with no filesystem or network I/O.
  `PanelAgentState::allows_slash_popup` blocks the popup while the agent is
  working, showing a question or permission prompt, on the alternate screen, or
  exited. Model and effort labels come primarily from terminal lines on the
  conversation worker thread (`horizon_conversation::reader::model_info`),
  bounded in length and sanitized before display, with transcript-based
  `AgentModelInUse` (`horizon_core::agent_work`) used only as a fallback when
  the screen has no model or lacks an effort level for the same catalog model.
  A final `persistent` in a Codex status label can be part of a name.
  Match the longest catalog name before interpreting a remaining level.
  This reader supplies display text only. The switch runner checks
  the requested values and confirmation separately.
  The anchored model picker popup reads only the home-driven
  `AgentModelCache` (`crates/horizon-core/src/sync/agent_models.rs`, read in
  Device Sync home mode through its lock-isolated `AgentModelReader` outside
  `Mutex<SyncHomeService>` so a busy home lock never reads as absent data and
  stopping the home clears the reader; the cache validates model and effort
  identifiers with `is_valid_agent_model_id` and `is_valid_agent_effort`,
  sanitizes and bounds labels on UTF-8 character boundaries, and bounds entry
  counts). Every model or effort selection for
  both the local picker and remote `SetAgentModel` actions
  (`crates/horizon-ui/src/app/sync/actions/model_switch.rs`, see
  `docs/review/trust-boundaries/sync-subscriber.md`) passes through the pure
  total function `decide_model_switch` in
  `crates/horizon-core/src/panel/conversation/model_picker.rs`, which refuses
  any non-idle state, open card, in-flight switch, active Stop-restore clear,
  or foreign terminal input text with zero PTY bytes. For a remote action, the
  input text comes from a read of the live terminal directly before the first
  key (`SYNC-195`), not from the stored read. Every byte emitted by a
  switch plan (`plan_model_switch`, `plan_claude_effort_switch`, or
  `plan_pi_effort_switch` in
  `crates/horizon-core/src/sync/agent_model_switch.rs`) flows through the
  single guarded composer write path (`HorizonApp::write_composer_pty_bytes`)
  and `classify_interrupt_like_action`, checks live panel state before every
  step (`model_switch_step_state_allowed`), cancels on Stop, keeps any composer
  draft, and restores Claude Code (`settings.json` keys `model`,
  `modelSettings`, `effortLevel`) and Agy defaults off the UI thread so
  switches stay session-only (Pi `/model <provider/id>` and `/thinking <level>`
  commands do not write saved defaults). Pressing `Esc` or clicking outside closes the
  popup without writing to the PTY. Away panels read `BoardSummary.agent_models`
  and `PanelSummary.agent_model` / `agent_effort` and send `SetAgentModelAction`
  to the home. One pure total function (`model_chip_click_state`) governs chip
  clicks: when no catalog is loaded or the panel is busy, blocked, read-only, or
  ended, the chip is drawn disabled with a reason and writes zero bytes
  (`OpenModelPicker` always emits `NoWrite`; Horizon never types `/model` as a
  side effect of opening the picker). While a Horizon-started model switch is
  pending, `ModelSwitchComposerGate::derive` keeps view-selection coercion
  separate from the send gate: Conversation view stays in place, every
  user-originated composer write path (local and away) is refused before
  mutation with `ComposerError::ModelSwitchInFlight` /
  `ModelSwitchRefusal::SwitchInFlight` (leaving the draft unchanged and writing
  zero PTY bytes, except Stop when the raw state is `Working`), and when the
  switch finishes or times out, any real permission prompt on screen shows again
  in the same frame (`CONV-83`). Stated limit: a catalog entry whose identifier passes syntax
  validation can still be rejected at runtime by the agent program; Horizon
  surfaces the refusal when confirmation does not arrive, restores saved
  defaults, and leaves the session usable.
- **Device Sync safety while a permission prompt is open.** The encoders
  refuse documents with an active `permission_prompt`. The home sends
  `Unavailable` with `approval_open` so the away device can explain the
  terminal mirror. A complete question form that the reader labels for
  Terminal leaves the flag clear. The form stays read-only. The label
  cannot change input checks. The flag selects a local notice only. It carries no
  prompt content and gives no authority to answer. The next full document
  clears the notice. The home publisher checks inbound away composer
  submissions (`RemoteTerminalInputKind::ComposerSubmit`: bracketed pastes
  starting with `ESC[200~`, continuation chunks of refused or in-flight pastes,
  their paired follow-up Enter within `PASTE_ENTER_GRACE`, and
  `PromptDecision::ReplyText`) via `validate_remote_raw_bytes`, refusing them
  with zero PTY bytes while a permission prompt is open. While a question is
  open, the home accepts text only for the own-answer row (`SYNC-172`). Direct terminal input
  (option keys, bare Enter not paired with a paste, Escape, arrow keys, and
  typed characters in the terminal mirror) and hook-based `PromptAction`
  decisions retain their existing keys. Two keys are different: the home refuses
  one time an Enter that comes directly after one character without a name, and an
  unmarked Enter behind a marked paste (`SYNC-172`). `RawBytes` with
  `ClientInput.direct_terminal_input` (`SYNC-167`) came from typing or a
  paste in the Terminal view of a Full mirror: the home writes it as direct
  terminal input. An unmarked Enter behind a marked paste must not answer a prompt
  that opened after it (`SYNC-172`). The detailed transcript view of an agent gets no
  text (`SYNC-220`) and, while the agent can have work, no unmarked Escape or `Ctrl+C`
  (`SYNC-221`). The mark gives no
  role or prompt authority. The protocol clears it on other payloads.
  Unmarked input, from the composer, the phone or an older peer, keeps the
  byte classification. A screen decision without a hook
  needs a live matching proof (`CONV-130`) and a single-use ID. It sends
  only the one-time confirmation or final refusal digit, with no Enter.
- **Stop restored-prompt recovery and non-empty input-field guard.** The
  desktop composer (`plan_composer_action_with_context` and
  `HorizonApp::poll_stop_recoveries_at`) uses `StopPromptRecovery` and
  `check_input_field_for_composer_send` in `horizon-core`, driven by
  `extract_agent_input_field`. Clearing bytes (`Ctrl-U`, `0x15`) are emitted
  only after Stop, only when the observed field matches the last composer-sent
  prompt (normalized for line wrapping) or its prefix during an active clear,
  and only in bounded screen-confirmed rounds (at most `MAX_CLEAR_ROUNDS = 8`
  rounds of at most `MAX_CLEAR_PRESSES_PER_ROUND = 16` presses). Foreign text
  typed in Terminal view is never cleared and causes desktop composer submits
  to be refused with `ComposerError::TerminalInputNotEmpty` and local or remote
  model switches to be refused with `ModelSwitchRefusal::TerminalInputNotEmpty`
  and zero PTY bytes.

## What the composer integration does not guarantee

- It does not inspect the contents of attached files or restrict which local
  files the user chooses to attach.
- It does not prevent a user from deliberately typing a command into the
  composer and sending it to the agent.
- It does not verify the name and the description of a tool of an MCP server.
  Both are text of the server, and the card shows them as plain text. A server
  can give a tool a name or a description that does not agree with its function.
- It does not verify that a command approved in a permission prompt is safe to
  run; the user must inspect the displayed command or open Terminal view before
  choosing an option.
- It does not clear an agent's terminal input field if the reader cannot locate
  a recognized input box (`AgentInputField::Unavailable`), or if the text in
  the field does not match what the composer last sent.

## Untrusted: document text for conversation find

The find engine in `crates/horizon-core/src/panel/conversation/find.rs` and its
background worker in `crates/horizon-core/src/panel/conversation/find_worker.rs`
read a `ConversationDocument` to count literal matches and return byte ranges.
The document text is untrusted input because an agent or a tool can print any
text, including tool call names, arguments, and output previews. The query that
the person types is trusted input after `FindQuery::new` checks it.

## What the conversation find engine guarantees

- **Checked query.** `FindQuery::new` accepts only a non-empty string with at
  most `FIND_QUERY_MAX_CHARS` (256) characters and no line break (`\n` or `\r`).
- **Literal match only.** `count_matches` and `text_matches` call
  `horizon_terminal::search_lines` with `regex: false`. Special
  characters in the query stay literal characters.
- **Divider labels.** Find treats each label in `BlockBody::Divider` as
  untrusted text in the **Agent** scope. It searches only the displayed
  label. It does not read the original terminal row.
- **Bounded work.** Each call to `search_lines` returns at most `MAX_MATCHES`
  (200) matches for one block. `block_lines` stops nested node traversal above
  `DocumentLimits::MAX_NESTING_DEPTH`. `ConversationFindWorker` runs one pass at
  a time on the `conversation-find` thread with a bounded per-panel queue
  (`CONVERSATION_WORKER_QUEUE_LIMIT`). A newer request for a panel replaces an
  older pending request for that panel.
- **No terminal write and no side effects.** The find engine and its worker
  write nothing to a terminal and send nothing to an agent. They do no file or
  network I/O. They do not log, save or sync the query or the document text.

## What the conversation find engine does not guarantee

- It does not count more than 200 matches in one block.
- It does not find a match across a line break.
- It does not search closed tool-run summary rows (the count label, the
  collapsed names list, or the background notice header), questions
  (`BlockBody::Question`), embeds (`Node::Embed`) or the status line.

## Untrusted: terminal transcript slices for the paged document

The paged document layer in `crates/horizon-conversation/src/document/paged.rs`
and `crates/horizon-conversation/src/document/paged/` reads logical terminal
lines and builds a multi-page `PagedDocument`. Every line, style, and link in a
page slice is untrusted input from an agent terminal or from tool output.

## What the paged document guarantees

- **Bounded page size and count.** One place defines the constants:
  `CONVERSATION_HISTORY_PAGE_LINES` (`512`, provisional),
  `MAX_LOADED_HISTORY_PAGES` (`16`, provisional), and `MAX_HISTORY_PAGE_LINES`
  (`1,999`, equal to `ReaderLimits::MAX_PARSED_LINES - 1`).
  `parse_older_history_page` clamps input above `MAX_HISTORY_PAGE_LINES`, so
  one reader pass never reads more than `ReaderLimits::MAX_PARSED_LINES` lines.
  `build_paged_document` clamps `page_lines` to `1..=MAX_HISTORY_PAGE_LINES`.
- **Window release rule.** `select_pages_to_release` and
  `PagedDocument::enforce_window` bound loaded older pages around a caller
  keep-range on both sides instead of a block cap. They never release a page
  that overlaps the keep-range, and they never release the live tail page.
- **No panic and stable IDs.** Every public function in `document/paged`
  handles arbitrary bytes, empty input, `u64::MAX` base lines, and shrunk
  histories without a panic. `BlockId` values stay unique, stay in strict line
  order, and never change on join or eviction.
- **One-shot parity within `ReaderLimits::MAX_PARSED_LINES`.**
  `check_page_join` examines each seam against `ReaderStability`. When a seam
  is not safe, `build_paged_document` reparses across the seam within
  `ReaderLimits::MAX_PARSED_LINES` so the joined document equals a one-shot
  `document::build` of the same lines.
- **`/clear` in loaded and released pages.** A page above a
  `Conversation cleared` divider joins under the same checks and limits as each
  other page (`CONV-334`). The divider is no access limit: the same rows are in
  the scrollback of the Terminal view.
- **Pure computation only.** The module does no file or network I/O, starts no
  thread, and writes nothing to a terminal (`horizon-core` wires it through
  `ConversationSource` paging and `horizon-ui` renders it through
  `conversation_paging` below).

## What the paged document does not guarantee

- A single turn or a cross-edge reparse longer than `MAX_HISTORY_PAGE_LINES`
  cannot fit in one bounded reader pass. The builder stops at that line bound,
  splits at a line edge, and sets `HistoryPage::truncated_turn`.
- Across more than `ReaderLimits::MAX_PARSED_LINES` lines, `PagedDocument` does
  not drop the oldest blocks above `DocumentLimits::MAX_BLOCKS`. Callers keep
  memory bounded through `enforce_window` and `evict_before_line`.
- It does not extract lines from a terminal grid, schedule background workers,
  or draw blocks in the UI. Extraction and worker paging belong to
  `ConversationSource`, and desktop UI integration belongs to
  `conversation_paging` and `scrollbar_estimate` below.

## Untrusted: scrollback page reads and worker paging in ConversationSource

The paging modules in `crates/horizon-core/src/panel/conversation/paging.rs`
and `crates/horizon-core/src/panel/conversation/paging/` read older rows from
the live terminal scrollback grid on demand and compose a multi-page
`ConversationDocument` through `horizon_conversation::document::paged`. Every
scrollback cell, style, and hyperlink is untrusted input from an agent terminal
or from tool output.

## What ConversationSource paging guarantees

- **Bounded terminal lock reads.** `extract_older_history_page_raw` reads older
  scrollback rows through the same single `GridRowReader` budget
  (`conversation_lock_row_budget(cols)`, capped by
  `CONVERSATION_MAX_SNAPSHOT_ROWS` and `CONVERSATION_MAX_LOCK_CELLS`) as tail
  snapshots. A generation sampled before locking cannot prove a stable row
  position. For nonempty history the copy checks the row token and content
  hash under this lock, counting each probe against the same budget. A missing
  or evicted anchor defers the copy until the next snapshot. An unchanged
  empty history has no row to verify. The calling thread drops the terminal
  lock before unpacking rows,
  and never runs parsing, `check_page_join`, `PagedDocument` mutations, window
  release, or `to_document` composition.
- **Worker-only composition and idle accounting.** All older-page parsing,
  turn-boundary joining, sliding-tail bridging, scrollback-cap eviction, window
  release, and document composition run on the background
  `horizon-conversation` worker thread in a bounded per-panel page queue beside
  the tail queue. The calling thread only swaps in a finished
  `Arc<ConversationDocument>`. `ConversationWorker::wait_until_idle` reports
  busy while any page job or its trailing repaint hook is queued or running.
- **One-shot parity across live updates.** For any contiguous loaded span
  within `ReaderLimits::MAX_PARSED_LINES`, `ConversationSource::history_view()`
  equals a one-shot `document::build` of the lines `[oldest_loaded_line,
  live_end)` across streaming tail slides, scrollback eviction at the cap,
  `/clear` boundaries at any distance from the tail, and page release and
  reload.
- **Atomic history snapshot and worker-side epoch gate.** What
  `ConversationSource` holds about history is one atomic `HistorySnapshot` that
  pairs `Arc<ConversationDocument>` with its matching `PagingStatusSnapshot`
  (loaded ranges, oldest loaded line, page count, and
  top-reached flag) and monotonic `snapshot_seq`, built in one place on the
  worker thread. `PageJobOutcome` carries `Option<PageSnapshotUpdate>`, so a
  status update without a matching document is unrepresentable and a no-op
  outcome sends no update. The worker tracks per-panel live `reset_epoch` and
  `page_load_epoch` values updated synchronously on submission and invalidation
  and checks them before mutating `PanelPagedState` (both before parsing and
  again immediately before committing), so stale jobs never mutate worker state.
  Every change of the loaded page set bumps `history_generation`. A page
  boundary that lands next to the marked row of a clear stays reachable.
- **Composite view key and generation rule.** `history_view()` returns
  `HistoryViewKey { tail_revision, history_generation }` and never invents a
  synthetic `ConversationDocument::revision`. Every older-page load, release,
  cap eviction, width reflow, monotonic restart, or reset bumps
  `history_generation` monotonically. Stale page job results arriving after
  `release_outside`, a width reflow, or `reset` are dropped on both
  the worker and UI sides. A page job that is in flight at a `/clear` stays
  valid, because the older rows and their line numbers do not change.
- **Mirrored reading position.** A fallback can discard older pages
  between frames. The view can use the full document generation to
  resume the search for the top message. It requests validated pages
  for the active stream. The saved position grants no access to files
  and supplies no actions or text to the new document.
- **Width reflow and restart invalidation.** A PTY column width change
  (`cols != prev_cols`) or a monotonic restart bumps `history_generation`,
  cancels in-flight page jobs, and drops loaded older pages so the view returns
  to the post-resize tail. `last_history_generation_change()` records whether
  `BlockId`s stayed in the same coordinate space (`coordinates_preserved`).
  Row-only resizes (`cols == prev_cols`) and scrollback eviction at the cap
  keep surviving older pages.
- **Bounded resident memory.** `PanelPagedState` bounds resident older pages
  through `PagedDocument::enforce_window` around the caller keep-range (at most
  `MAX_LOADED_HISTORY_PAGES` older pages, provisional default `16`). The live
  tail is never released, and the top of the 24,000-line scrollback stays
  reachable page by page. The worker keeps at most one command start
  per source line in each parsed history page. It sends only starts in
  the loaded ranges to the publisher. They follow the same page window
  and reset as the document. They give no access to the terminal or files.
- **Away-device sync bytes unchanged.** `ConversationSource::current()` stays
  the live tail document only. `ConversationPublisher` reads the tail pipeline
  directly, so an away device receives the exact same wire bytes whether or not
  older pages are loaded locally.

## What ConversationSource paging does not guarantee

- When the terminal column width changes while older history is loaded,
  `ConversationSource` drops the loaded older pages and returns
  `history_view()` to the post-resize tail (newest messages). Position restore
  is performed in the desktop UI (`crates/horizon-ui/src/app/panels/conversation_paging.rs`)
  through bounded `request_page_containing` calls when `coordinates_preserved`
  is true.
- A single turn or cross-edge reparse longer than
  `ReaderLimits::MAX_PARSED_LINES` cannot fit in one reader pass and stops at
  the pure paged layer's line bound.
- If a single terminal update bursts past the entire tail window (`> 2,000`
  lines in one step), loaded older pages are released and the view returns to
  the live tail rather than leaving an unbridged gap.

## Untrusted: desktop UI paged history prefetch and scrollbar estimate

`crates/horizon-ui/src/conversation_view/scrollbar_estimate.rs`,
`crates/horizon-ui/src/conversation_view/viewport.rs`,
`crates/horizon-ui/src/conversation_view/virtual_list/`, and
`crates/horizon-ui/src/app/panels/conversation_paging.rs` consume atomic
`HistorySnapshot` row counts and `ConversationDocument` values produced from
untrusted terminal scrollback and drive on-demand page loading, top-reserve
sizing, and width-reflow scroll restore on local panels.
`crates/horizon-ui/src/app/panels/conversation_paging/remote_restore.rs`
also reads untrusted blocks and history counts from the home. See the
[older history receiver](sync-subscriber.md#conversation-older-history-receiver-conversation-history-v1)
for the request limits.

## What desktop UI paged history guarantees

- **Bounded reserve and finite math.** `HistoryScrollbarEstimate` clamps
  estimated row height and caps the unloaded top reserve at
  `MAX_UNLOADED_SPACER_HEIGHT` (`4_000_000.0` logical points), checks finite
  values, and clears the top reserve to exact `0.0` whenever
  `unloaded_older_rows == 0` or `has_more_above == false`. Untrusted terminal
  content cannot trigger unbounded layout height, `NaN`, or `inf`.
- **Non-blocking scroll and bounded prefetch.** Scrolling loaded content never
  waits for the worker or network. Prefetch requests are deduplicated once per
  `(tail_revision, history_generation, target)` so top-of-history states never
  spin, and PTY width-reflow restoration is bounded by
  `MAX_REFLOW_RESTORE_STEPS` (`64`) worker steps and cancels immediately on user
  scroll or return to live bottom. On a local panel, the view calculates
  the fraction of the block above the viewport. Only the same block ID
  in preserved coordinates can receive this fraction after a width change.
  A nearby block cannot supply the position inside the saved message.
- **Short page on an away panel.** An untrusted transcript can have
  many physical rows and few visible messages. When the history row
  fits, an upward scroll can request one page. Idle frames cannot start
  a request or repeat one while it is pending. Use the measured height
  and the validated page extent to keep a complete page above the live
  tail. A gap, a pending request or a live jump prevents this exception.
  The page limit and the live document stay the same.
- **Static history status.** The source can report more rows without a pending
  request. Only a pending request, including a scheduled retry, can show a
  loading message. Without paging support the view offers no scroll hint.
  Both labels come from the view. Neither can start a request. The row
  reuses its cached galley without hashing the text on steady frames and
  requests zero repaints. At the oldest page, the view fits only a
  fixed label to the top padding. The size of this text cannot change
  the evidence of loss or the position of a message.
- **Away-device and live-tail isolation.** Away panels issue no local page
  requests. A mirror uses the history extent from the home. A restore
  requests one page at a time while the home reports more history. The view
  keeps the loaded pages if it searched the gap without a match.
  A line number from a previous stream cannot identify a message.
  If the new stream has no match, the mirror can follow live output
  without an extra page request. Only the new document can supply
  the message. A wheel movement takes precedence over the restore.
  A changed history generation refreshes the two bounded fingerprints of
  the visible message and its predecessor even when the tail revision
  stays the same. Recording that position requests no page.
  If only the fraction at the top differs, the view applies the saved
  fraction once per document. A limit on the scroll distance must not
  cause a loop of repaints.
  It loads a gap that contains the message or lines it did not search. Local panels
  keep `ConversationSource::current()` isolated for composer cards, working
  state, `StopGuard`, and `ConversationPublisher`.

- **Previously painted history on a disconnected mirror.** The view checks
  the page against a weak reference. Text equality, equal block numbers
  or equal revisions do not establish identity. The page gives the view
  no authority over questions, permission prompts, files or input. Only
  the subscriber owns the page. A revoked or replaced page cannot be
  recovered from this reference. The reader can edit the local draft,
  add or remove a file through the normal attachment checks and switch
  views. No composer command can reach the agent from this page.

## What desktop UI paged history does not guarantee

- Unloaded scrollback height is an estimate calibrated from loaded physical rows
  and can differ from exact rendered height when unloaded turns have a very
  different line density from loaded turns (smoothed to keep single-page thumb
  shifts bounded).
- A home without `conversation-history-v1` supplies only the live tail.
  A mirror cannot restore a message that the home no longer has. The view
  stops the search after 90 seconds.
- This layer draws a static history row. It does not animate a wait.

## Untrusted: terminal text and agent brief goal in the session why strip

`crates/horizon-ui/src/conversation_view/why_strip/` (`mod.rs`, `layout.rs`,
`paint.rs`, `plan.rs`, and `started_with.rs`) and
`crates/horizon-ui/src/app/panels/conversation_why.rs` display a `WhySummary`
(including `WhySummary::lane`) derived from `ConversationDocument` blocks
(local terminal output or synced blocks from a home workstation) plus the
session's initial `AgentBrief::goal` (from local transcript files or from a
synced home over Device Sync) in the sheet's `STARTED WITH` section. The
summary derivation, goal matching, bounds, and deceptive-character sanitisation
live in `crates/horizon-conversation/src/why.rs`,
`crates/horizon-conversation/src/lane.rs`, and
`crates/horizon-conversation/src/started_with.rs`. Every byte of text shown in
the strip, plan ticks, `PLAN` section, `STARTED WITH` section, and overlay
sheet comes from untrusted terminal, transcript, or synced brief input.

## What the why strip guarantees

- **One local update per paint.** The active tab, fallback notice, tools,
  optional summary and body on the local board use the same reader update
  (`CONV-139`). The tab can reflect untrusted terminal output. It does
  not grant permission, change the saved view or send input.
- **Bounded, sanitised plain display text.** The strip UI displays only the
  bounded, display-escaped strings produced by
  `crates/horizon-conversation/src/why.rs`,
  `crates/horizon-conversation/src/lane.rs`, and
  `crates/horizon-conversation/src/started_with.rs` (`sanitize_started_with`
  bounds `AgentBrief::goal` to `WHY_ASK_MAX_CHARS` and escapes control,
  bidirectional, and invisible format characters before caching or layout). It
  renders all text (including `STARTED WITH`, lane titles, plan steps, step
  notes, and `NOW` lines) as plain text and never parses Markdown or HTML.
- **Display-only with no side effects.** Neither `why_strip/` nor
  `conversation_why.rs` performs file or network I/O, starts threads, modifies
  `ConversationDocument` or sync wire messages, or writes bytes to a terminal.
  Jump links (including a matched `STARTED WITH` link) call only
  `ConversationView::scroll_to_block` with a `BlockId`, `NotLoaded` entries and
  `Standalone` goals do nothing on click, and plan rows are not links or focus
  stops.
- **Off-UI-thread and cached work.** Local panels consume the summary that
  `ConversationWorker` builds off the UI thread and the `AgentBrief::goal` that
  the attention worker reads off the UI thread. Remote panels cache the summary
  by `(node_id, remote_panel_id, stream_epoch, doc.revision, agent_active)`.
  Strip and sheet text galleys (including `STARTED WITH`, keyed by
  `GoalFingerprint`) cache across hover and idle frames and request zero idle
  repaints.

## What the why strip does not guarantee

- It does not prove that a shown prompt or question is genuine. Hostile
  terminal output that mimics a person prompt, an agent question, or a clear
  divider can change what the strip shows. The Terminal view stays the source
  of truth.
- It does not hide secrets or offensive text that already appear in the
  conversation blocks.
- It does not load evicted or unloaded history pages when a jump target returns
  `ScrollToBlock::NotLoaded`.

## Untrusted: terminal text in lane lines

`crates/horizon-conversation/src/lane.rs` (`parse_lane_line`,
`lane_line_in_block`, `derive_lane_summary`, `is_lane_row_candidate`,
`lane_row_at`, and `LaneLine::row_text`),
`crates/horizon-core/src/panel/conversation/find.rs`, and
`crates/horizon-ui/src/conversation_view/lane_row.rs` read plain-text lane lines
from `BlockBody::Agent` blocks of a `ConversationDocument`, store the folded
`LaneSummary` on `WhySummary::lane`, and render eligible trailing paragraphs as
quiet rows in the message list. Every byte of a lane line comes from untrusted
terminal output.

## What lane-line derivation and display guarantee

- **Fixed input, scan, and output bounds.** `parse_lane_line` rejects input
  above `LANE_LINE_MAX_BYTES` (4,096 bytes) in one forward pass with no regex
  crate and allocates nothing before the prefix, slug, state, and separator
  checks pass. `lane_line_in_block` calls `lane_row_at(nodes, last_index)` on
  `BlockBody::Agent` blocks, so the why strip and quiet lane rows share one
  standalone last-paragraph rule and zero-allocation prefix gate. `lane_row_at`
  accepts only top-level trailing
  paragraphs whose first inline is plain text starting with `[lane ` and whose
  full flattened text parses through `parse_lane_line` within
  `LANE_LINE_MAX_BYTES`. `is_lane_row_candidate` and `lane_row_at` examine only
  the last `LANE_ROW_MAX_TRAILING_PARAGRAPHS` (8) nodes of a block and reject
  each earlier node in constant time, so one block costs at most 36 paragraph
  parses for each layout miss or find pass, whatever the length of its trailing
  run of lane lines. `derive_lane_summary` scans at most `LANE_MAX_SCAN_BLOCKS`
  (4,096 blocks). It stops at `Conversation cleared`, or at the newest `plan:`
  line of the active slug when a title is known. If no collected line has a
  title, the same walk continues inside those limits for the title only. It
  stops at the first title of that slug. Every stored field has a fixed
  cap (slug 48 ASCII characters, title 120, at most 10 steps of 120, at most 10
  marks per line with 200-character notes, `next` and `waits` 240), and
  `LANE_SUMMARY_MAX_TEXT_BYTES` is included in `WHY_SUMMARY_MAX_TEXT_BYTES`.
- **Shared deceptive-character sanitisation.** Every stored text field passes
  through `why::sanitize_and_bound` so control, bidirectional, and invisible
  format characters become visible escapes and whitespace runs collapse to one
  ASCII space. Empty text after sanitisation becomes `None`. The quiet row
  renders only the bounded, sanitised strings returned by `parse_lane_line` via
  `LaneLine::row_text`.
- **Display-only data with no links or actions.** Horizon never executes a lane
  line, never opens a file or URL that a lane line names, and never fetches
  content from a network because of it. A rendered lane row carries no link and
  emits no `ConversationAction` on click; it supports plain text selection and
  find only. The modules perform no I/O, start no threads, and write nothing to
  a terminal.

## What lane-line derivation and display do not guarantee

- A wrong or hostile lane line in an agent message can change the plan, state,
  or status text shown in the strip or the quiet trailing row. The effect is
  display text only, and the Terminal view stays the source of truth.
- The quiet row shows only the state, the slug, and one detail text; title,
  plan, and step marks stay in the why strip.
- Only the last 8 paragraphs of an agent message can be quiet rows. An earlier
  lane paragraph of a longer trailing run shows as raw text.
- Literal backticks and `**` inside a field lose their delimiter characters when
  the reader parses inline styles, `[lane` split across two styled inlines
  gives no lane line, and a lane line directly after a sentence with no empty
  line before it gives no row and no strip update.

## Conversation find bar (UI)

### Untrusted and trusted inputs

- **Untrusted:** the conversation document text rendered in the view, including
  tool call names, arguments, and output preview lines.
- **Trusted:** the literal query string typed by the person in the find field.

### Guarantees

- **Zero PTY bytes and zero draft mutation.** No key that the find bar handles
  and no key typed into the find field reaches the PTY or changes the composer
  draft, including while the agent works, while a permission card is open, while
  the draft is empty, or while DECSET 1004 focus reporting is active. A picture
  pasted while a widget of the find bar has focus does not target the composer.
- **Bounded query and transient state.** The query is at most 256 characters,
  contains no line breaks, and is not saved, logged, or synced.
- **Literal matching and bounded work.** Matching is literal (no regular
  expressions). On the UI thread, only galleys painted in the current frame are
  matched and cached (capped at 512 entries per panel, cleared on query, case,
  scope, font-atlas, or text-size changes). On the worker thread, counts are
  capped at 200 matches per block and the newest request per panel wins.
- **Visual-only highlights.** A highlight draws rectangles behind painted text
  and repaints the current match glyphs in `PANEL_BG` inside a clip rect; no
  text is parsed again or shown in a new location.

### What conversation find does not guarantee

- Counts above 200 in a single block.
- Matches across a line break.
- Matches in history outside the loaded document. Local and mirror panels
  show "Older messages are not searched" when the history has unloaded
  older pages or a gap, subject to space in the bar. A mirror uses the
  receiver's history state. An older peer can omit the history extent.

### Stated behaviour changes

1. `Ctrl+F` (`Cmd+F` on macOS) in Conversation view opens or focuses the find
   bar instead of forwarding byte `0x06` to the agent program when the composer
   is not focused. Terminal view keeps forwarding `0x06` as before.
2. While the find bar is open (and no details drawer, Text size menu, why strip
   sheet, slash popup, or model picker is open), the first `Escape` closes the
   find bar and writes zero bytes instead of interrupting a working agent. The
   next `Escape` behaves as before.
3. The `All` scope count now includes tool call matches (`FindRole::Tool`), and
   the find bar switches to two rows below 620 pt view width (dropping all five
   chip counts to labels only when counts would leave the search well narrower
   than 140 pt or overflow the narrow chip row).
