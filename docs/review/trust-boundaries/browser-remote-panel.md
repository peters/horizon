---
applyTo: "crates/horizon-core/src/browser/remote_host.rs,crates/horizon-core/src/browser/remote_host/**,crates/horizon-core/src/panel/spawn.rs,crates/horizon-core/tests/remote_host_panel.rs,crates/horizon-ui/src/browser_widget/chrome.rs"
---

# Trust boundary of the remote browser panel

A browser panel shows the page of a browser host on another machine and sends the
input of the person there, over one SSH channel that carries the MCP contract of
that host. The design is in the module comment of
`crates/horizon-core/src/browser/remote_host.rs`, and the procedure is
`docs/testing/procedures/remote-browser-panel.md`.

This boundary adds one client to the channel of
`docs/review/trust-boundaries/browser-remote-bridge.md`. That channel owns the SSH
transport, the probe of the record of the host and the command line of the remote
server (`browserctl-control::remote_host` in `peters/browserctl`). This page adds the
rules of the panel that uses that channel.

## Trusted: the SSH target and the actor

The SSH target comes from the settings entry `browser_host`. The panel takes it
as one value and refuses a target that `ssh` reads as an option, that holds a
space or a control character, and that is longer than 255 characters.

- `crates/horizon-core/src/panel/spawn.rs` creates a new browser panel on that
  entry through `start_remote_host`, with the profile of the entry as the target
  of its first page. A target that the rule above refuses gives no panel and no
  channel, so a value of the settings never becomes an argument of `ssh`.
- Only the preset path of a person sets `PanelOptions::follows_browser_host`, so
  only a panel that a person picks follows the entry. A page that an agent asks
  for stays on the browser of this computer, and the entry of that agent reaches
  the host over the bridge instead, so a signed-in profile of the person takes no
  page that an agent asked for.
- A panel that already exists keeps the backend that it was created with: a page
  of a local profile that a panel duplicates takes the path it took before the
  entry existed, so a change of the entry moves no live page between machines.
- A duplicated panel opens on the host and profile of its source panel, not on the
  host of today's settings. The source must be ready, a provider remote page is
  refused, and the host limits the pages of one profile (`MAX_PAGES`) and of one
  actor (`MAX_ACTOR_PAGES`), so a refusal comes from the host that owns the limit.
- A saved panel restores on the browser host and the profile that served it. The
  saved state carries the target and the profile, and the restore validates the
  target with the same rule as a new panel, so a value that `ssh` reads as an
  option gives no panel and no channel. The entry of today's settings decides no
  saved panel.
- The actor of every page of a panel is the constant `horizon:person:browser-panel`.
  A person never supplies it, and no agent identity uses it.
- The panel uses the OpenSSH client of this computer. The host key is the host key
  that OpenSSH checks, and the panel adds no trust of its own.
- The panel holds no credential. A key, an agent and an SSH config belong to
  OpenSSH and to the person.

## Untrusted: the remote host, its record and its results

The remote machine writes the record of its profile host, and it answers every
call of the panel.

- The panel reads `host_instance` from `profile-host.json` over the SSH transport,
  through `manifest::valid_host_instance`, and it never takes the instance of this
  computer. The channel of the bridge holds that read, and the panel calls it.
- A result of a call is data, not a command. A frame is a PNG block that the host
  inlines, and the panel never reads a path on the remote machine: a private
  remote path in a result is ignored.
- A frame is decoded into the frame slot of the panel, and the bytes of that frame
  are the bytes that the page produced. The size of one line of the channel is
  bounded to 24 MiB, so one result can not grow the memory of the panel without
  end.
- The reason that the host gives for a refused call reaches the panel note
  unchanged. The panel shows that text and does not run it.
- The URL and the title of the page come from the host. They are text in the panel
  chrome, and the panel uses them for no path, no command and no decision.

## Untrusted: the input of the person

The input of the person becomes the calls of the contract, which are semantic:
a key press on the focused element, a page scroll, a navigation, a viewport.

- A left click of the person crosses as one click at its point: the release of
  the pointer becomes one `browser_act` click with `x` and `y` in CSS pixels of
  the page and the count one, and the press alone becomes nothing. A drag
  therefore does not cross, and its release clicks where the pointer let go. A
  mouse move and a key release change nothing. The host refuses a point outside
  the page viewport, and the panel states the drag limit in its note.
- The count of the call is always one, because the contract presses again for
  every click of its own count. A double click of the person is two releases, so
  it crosses as two single clicks and the page gets as many presses as the person
  made. The page gets no double click of its own.
- Only a release of the person crosses. The widget also ends a capture by
  itself, when it loses the pointer or the panel stops taking it, and that
  release never crosses: the channel holds no pressed button to end, and the
  point of such a release is the last point it saw, or `(0, 0)` while the panel
  draws no body.
- Only a release inside the page crosses. A release outside it is no click on
  the page: the widget clamps a point to the page for a local engine, so that
  release would click the left or the top edge of the page, at a point that the
  person never chose. The right and the bottom edge count as outside, as they do
  for the viewport that the host checks.
- A release of another mouse button does not cross. The channel refuses it with
  the typed reason `remote_host_button_unsupported`, and the person sees one line
  that names the device panel of the machine as the way to use that button. The
  contract clicks with the left button only, so a right-button release that
  crossed would act as a left click on the page.
- A left click with a keyboard modifier (`Control`, `Alt`, `Meta` or `Shift`) does
  not cross. The channel refuses it with `remote_host_modified_click_unsupported`,
  and the person sees one line that names the device panel of the machine as the
  way to use a modified click. `browser_act` click carries no modifiers, so
  forwarding the release without them would turn a `Control`/`Meta` link click or a
  `Shift` range click into an unmodified left click on the page.
- Text crosses as one key press for each character that the US layout holds. A
  character that the layout does not hold is refused with
  `remote_host_text_unsupported`, and it is never sent as page script.
- A wheel event becomes a page scroll. The point in the event does not cross.
- The panel toolbar shows disabled **Fit** because the host bridge carries no
  zoom command. Zoom-modifier wheels over the body stay consumed locally and
  send no coordinates to the host.
- A dropped local file onto the page (`DropFiles`), a video capture, a page zoom
  (`SetZoom`), a handoff and the native select are refused with
  `remote_host_command_unsupported`.
- A manual file choice (clicking a visible `<input type="file">` on the page or
  clicking **Upload** in the panel toolbar) queries `input[type=file]` over the
  MCP channel and opens Horizon's local file chooser modal via
  `frame_slot.file_chooser().relay_open(...)`. Page code never supplies local
  paths and never sees local host paths; only files explicitly confirmed by the
  person in Horizon's modal leave this computer.
- Before any byte leaves this computer, the pump thread (never the UI thread)
  verifies that each chosen path is a regular file (never a directory, FIFO,
  socket or device), respects the input's `multiple` and non-truncated `accept`
  policy, and stays within the 32-file and 512 MiB per-file and total staging
  limits.
- Confirmed files are streamed over SSH into a fresh `0700` directory
  `<remote_root>/browser-staging/panel-<pid>-<count>-<nanos>/<index>/<safe_name>`,
  where the directory name uses no untrusted page text or filename and
  `<safe_name>` sanitizes characters to ASCII alphanumerics, `.`, `-`, `_`
  (capped at 120 characters, mapping `.`/`..`/empty to `file`).
- After `browser_act` `set_files` returns — whether it succeeds, is refused by
  the host, or fails on transport — and on any mid-stage failure, the panel
  immediately removes the remote staging directory. Navigation or channel stop
  closes any open chooser so a stale element ref is never reused.

## What the panel does not protect

- A restored panel opens the host and the profile that the saved state names, and
  it verifies neither that the profile still exists on that host nor that the
  host still answers. A host that is gone, or a profile that the person deleted
  there, gives the typed reason of the channel and the Retry of a person, not a
  panel on the local browser.
- The saved target and profile are the record of a previous run of this computer.
  A person who edits `~/.horizon/session.sqlite` moves the page of a panel to
  another host, the same way that any saved panel state is theirs to edit.
- The remote host decides which profile a page belongs to and which page an
  actor sees. The panel adds no scope of its own, and it does not verify that the
  page of its frame is the page that the create asked for.
- One profile of the host shares its cookies and its storage with every page of
  that profile, including a page of an agent.
- A process of the operating-system user on the remote machine can read the
  runtime root of the host and write a request as any actor. Run the host as a
  user that untrusted processes can not become.
- The frames of the identity of the host are not authenticated beyond the SSH
  transport. A compromised remote machine can send any PNG as a frame.
- A staged upload file is readable by the remote operating-system user for the
  duration of the `set_files` call. A hard crash or lost SSH connection during
  the call can leave one staging folder behind containing only files the person
  confirmed in Horizon's file chooser.

## Lifecycle that a review must keep

- A panel starts one `ssh` process for its channel and no listener.
- No `ssh` of the channel runs on the UI thread. Creating a panel and the Retry of
  a person start a worker thread that reads the record and starts the server, and
  the panel draws the outcome as a state.
- Every `ssh` of the channel carries `-o BatchMode=yes`, a bounded
  `-o ConnectTimeout`, and a bounded server-alive setting, so a host that drops
  packets or asks a question fails in seconds and never waits for a prompt.
- The probe of the record has its own deadline, and the process is killed when the
  deadline passes. A host that stops answering is a typed reason, never a wait.
- The page of the host closes with the panel, and the profile of the host stays.
- A replacement channel closes the page of the channel that it replaces before it
  creates its own page, on the worker thread. A host takes one page of an engine
  at a time, so the order is what makes the Retry and the restart of a panel work.
- A stopped channel leaves the panel with a typed reason and one line that gives
  the SSH target. It retries only when the person asks for a retry.
- A local panel takes none of these paths: its backend, its capabilities and its
  pointer stay local.
