---
procedure: sync-conversation-pictures
feature: Device Sync conversation pictures (conversation-pictures-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync conversation pictures test procedure

## 1. Purpose

This procedure proves that `conversation-pictures-v1` sends conversation
pictures from a home to an away device safely across two operating systems. It
also proves that limits, file access rules, cancellation, and old-peer fallback
work as specified.

## 2. Applicability

- Candidate: any build that changes `conversation-pictures-v1` wire types, hub
  relay, home picture server, or away picture receiver.
- Platforms: Linux (home) and macOS (away device) over a private network, plus
  automated unit and integration checks on Linux.
- This procedure does not test: raw file downloads or video streams.

## 3. Safety

> **CAUTION:** USE AN ISOLATED `HORIZON_HOME` DIRECTORY ON EACH COMPUTER. If
> you use your default `HORIZON_HOME`, this procedure can change your real
> settings or paired devices.

> **CAUTION:** KEEP PRIVATE HOST NAMES, IP ADDRESSES, TAILNET NAMES, AND LOCAL
> PATHS OUT OF ANY REPORT. Public reports must contain only synthetic names
> such as `/home/demo/tide-pool`.

## 4. Equipment and preconditions

- One Linux computer (home) and one macOS computer (away device) on the same
  private network.
- The same candidate Horizon binary on both computers.
- One supported coding agent or a stand-in script on the home computer.
- One synthetic PNG picture (`1200 x 680`, opaque) and one synthetic PNG
  picture with transparency inside `/home/demo/tide-pool`.
- One plain text file renamed to `not-a-pic.png` and one symlink to a picture
  in `/opt/demo`, which is outside the home folder of the user.
- One synthetic PNG picture `.work/out.png` in `/home/demo/reef-wt/task`, which
  is the worktree of another repository.

## 5. Setup

1. Create an isolated `HORIZON_HOME` directory on the Linux home computer and
   on the macOS away device.

   Result: Each computer has an empty isolated settings directory.

2. Keep the default `features.conversation_view` setting (`true` by default) in
   the isolated settings store on both computers.

   Result: Both Horizon instances have Conversation view on and advertise
   `conversation-pictures-v1`.

3. Start Horizon in Home mode (or `horizon home` headless) on the Linux home
   computer.

   Result: The home listener starts and shows a pairing code.

4. Start Horizon on the macOS away device and pair with the home computer with
   the eight-character pairing code.

   Result: The away device connects and shows the home workspace catalog.

## 6. Tasks

### 6.1 CONVO-PIC-01: Protocol wire checks

1. Run the protocol unit tests on the candidate checkout:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol -- conversation_picture
   cargo nextest run --locked -p horizon-sync-protocol -- embed_index_lookup
   ```

   Result: All four protocol tests pass with zero warnings.

### 6.2 CONVO-PIC-02: Home picture server and dimension stamping checks

1. Run the home picture server tests on the candidate checkout:

   ```bash
   cargo nextest run --locked -p horizon-core --lib -- sync::conversation::pictures
   cargo nextest run --locked -p horizon-core --lib -- sync::conversation::publisher::pictures
   ```

   Result: All home resolver, downscale, cache, rate-limit, cancel, and
   dimension stamp tests pass. The tests show these properties of the
   dimension stamps:

   - `ConversationPublisher` keeps one strictly increasing published revision
     sequence in each stream epoch, also when a stamp changes between two
     worker outputs. Many results make at most one stamp revision in each
     `100 ms`.
   - A stamp stays when the file is not a picture for less than `250 ms`,
     when the allowed roots change, when a picture request fails, and when
     another panel shows many pictures.
   - A stamp goes away only after two observations found no picture, the
     second one `250 ms` or more after the first.
   - A picture that appears later, a file that was written again, and a link
     with a new target get the correct stamp.
   - A result for a closed panel, for an old terminal, or for old roots is
     dropped.

2. Run the model property tests of the dimension stamps with 20 times the
   default number of cases:

   ```bash
   PROPTEST_CASES=5120 cargo nextest run --locked -p horizon-core --lib -- sync::conversation::pictures::stamps::tests::model
   ```

   Result: The two property tests pass.

3. Run the agent output directory and colon-prefixed tool embed checks:

   ```bash
   cargo nextest run --locked -p horizon-conversation --lib -- tool_call_pictures_skip_patterns_and_bare_result_names
   cargo nextest run --locked -p horizon-core --lib -- default_agent_output_dirs_scopes_each_agent_kind_to_non_credential_subdirs agent_output_dirs_honors_claude_config_dir_and_codex_home_overrides desktop_and_home_picture_resolver_agent_output_dir_parity
   ```

   Result: All four tests pass. Supported coding agents resolve inline pictures
   inside their non-credential artifact/cache subdirectories (honoring absolute
   `CLAUDE_CONFIG_DIR` and `CODEX_HOME` overrides and ignoring relative
   overrides), while credential files in the root agent config folder, symlink
   escapes, non-image files, and transient/synced-mirror panels stay refused in
   both the desktop view and the home picture server. Colon-prefixed tool output
   lines (`Wrote:`, `Saved:`, `Created:`, `Generated:`) produce image embeds.

4. Run the checks of a tool call that names a picture while the agent works:

   ```bash
   cargo nextest run -p horizon-conversation --test claude_tool_pictures
   ```

   Expected result: All tests pass. A path below a tool group that still
   works makes no picture. A picture of an earlier call keeps its place while
   more calls come. A path in a command for another computer is only a guess.

5. Run the checks of a guess (`CONV-194`):

   ```bash
   cargo nextest run --locked -p horizon-core --lib -- guess
   ```

   Expected result: All tests pass. The home does not publish a guess before
   its file is found. A sent picture without a file stays in the document.

### 6.3 CONVO-PIC-03: Hub relay and limit checks

1. Run the hub picture relay integration tests on the candidate checkout:

   ```bash
   cargo nextest run --locked -p horizon-hub --test conversation_pictures_relay
   ```

   Result: All hub relay tests pass with zero SQLite writes.

2. Run the tests of the relay limits:

   ```bash
   cargo nextest run --locked -p horizon-hub --lib -- conversation::pictures
   ```

   Result: All tests pass. They include the idle limit, the total limit and small
   parts that arrive until the total limit (`SYNC-201`).

### 6.4 CONVO-PIC-04: Automated home-to-away, subscriber, and UI backend checks

1. Run the subscriber, end-to-end, and UI backend tests on the candidate
   checkout:

   ```bash
   cargo nextest run --locked -p horizon-core --lib -- sync::subscriber::conversation_pictures
   cargo nextest run --locked -p horizon-core --test sync -E 'test(conversation_pictures::)'
   cargo nextest run --locked -p horizon-ui --bin horizon -- remote_conversation_images
   ```

   Result: All tests pass. They include the late, duplicate, and malformed
   chunk checks, the in-flight and timeout bounds, the subscriber and content
   model property tests, the direct checks of each cell of the content table,
   the single-request checks, the first-stamp keep checks, the checks of one
   refetch when the delivered size is not the stamp, the transient retry
   checks, the painted-state checks for transient, `NotFound` and final
   failures, the refetch on a stamp change, and the capability fallback when
   `conversation-pictures-v1` is absent.

2. Run the checks of the phase tables of the picture cache on the candidate
   checkout:

   ```bash
   cargo nextest run --locked -p horizon-ui --bin horizon -- image_cache::phase_tests
   ```

   Result: All tests pass. They include the direct checks of each cell of the
   phase table and of the painted-state table.

### 6.5 CONVO-PIC-05: Live picture delivery, overwrite update, and lossy link

1. Open an agent panel in `/home/demo/tide-pool` on the Linux home computer.

   Result: The mirrored panel appears on the away device.

2. Emit a conversation reply that names the `1200 x 680` opaque PNG and the
   transparent PNG inside `/home/demo/tide-pool`.

   Result: The home probes original dimensions off the UI thread and stamps
   `embed.width` and `embed.height` onto the published document.

3. Open the mirrored panel in Conversation view on the away device.

   Result: The away device reserves each picture box from the stamp before
   bytes arrive and then renders both pictures with original dimensions in each
   caption and no layout jump.

4. Overwrite one picture file on the home with a picture of different
   dimensions, and emit one new line in the agent panel.

   Result: The home publishes the new stamp in a new revision, and the away
   device updates the box and shows the new picture.

5. Turn on the simulated link with the `lossy-mobile` profile on the away
   device.

   Result: The away device reconnects through the simulated link.

6. Emit a new picture embed on the home.

   Result: The away device keeps the reserved box while retries run, shows no
   failure tile in that time, and shows the picture when its bytes arrive.

### 6.6 CONVO-PIC-06: File boundary refusals and cancellation across machines

1. Emit a conversation reply that names `../outside.png`, the outside symlink,
   and `not-a-pic.png`.

   Result: The home refuses each path with `NotAllowed` or `NotAPicture`, and
   the away device shows a failure tile with zero leaked bytes.

2. Scroll a picture block out of view on the macOS away device while it loads.

   Result: The away device sends `ConversationPictureCancel` and drops any late
   chunk for that request.

### 6.7 CONVO-PIC-07: Terminal fidelity, service lifecycle, revocation, and old-peer fallback

1. Switch the mirrored panel to Terminal view on the macOS away device and
   print 16-color, 256-color, 24-bit RGB, Unicode, and box-drawing lines from
   the home shell, then type live input.

   Result: Colors, Unicode, box-drawing characters, and live input match the
   home terminal.

2. Restart the home service through `systemd --user` on Linux (or `LaunchAgent`
   on macOS when roles swap), then reconnect the away device.

   Result: The away device reconnects and renders conversation pictures again.

> **CAUTION:** REVOKE ONLY THE TEST AWAY DEVICE IN THE ISOLATED `HORIZON_HOME`.
> If you revoke a real device, that device loses access until you pair it
> again.

3. Run `horizon home revoke <device_id>` on the home computer while a picture
   panel is open on the away device.

   Result: The away device disconnects at once, and the hub sends
   `ConversationPictureCancel` to the home.

4. Run `horizon home stop` on the home computer.

   Result: The home service stops cleanly.

5. Pair the away device with an older peer or a home with
   `features.conversation_view = false`.

   Result: The away device sends zero picture requests and keeps the tile or
   terminal mirror.

6. On an away device, set **Settings > This device > Agents > Conversation view
   for agent panels** to off and save. Pair the device with a home that sends
   pictures, and open an agent panel with pictures.

   Result: The panel shows the terminal.

7. Set the same setting to on and save. Do not start Horizon again.

   Result: The device connects again one time. The panel shows the
   conversation, and the pictures load. No card says "Picture not loaded: home
   does not send pictures".

8. Turn the wheel up through the pictures and then to the first message.

   Result: The text moves evenly. It does not jump when a picture comes into
   view or leaves, and the scroll does not stop before the first message.

### 6.8 CONVO-PIC-08: Picture uploaded from an away device

1. Turn on `sync.allow_panel_file_fetch` on the Linux home computer and open two
   agent panels in `/home/demo/tide-pool`.

   Result: Both mirrored panels appear on the away device.

2. Upload a synthetic PNG picture to the first panel from the away device and
   send a message with its quoted home path.

   Result: The home saves the picture in the first panel's private upload
   folder, stamps its original dimensions, and shows the picture in Conversation
   view on both the away device and the home desktop.

3. Upload three different synthetic pictures to the first panel and send
   them together. Have the program echo them as a submitted person turn,
   wrapping the quoted paths every 88 characters. Repeat at 62 characters
   and with bare paths. Scroll up and down on the away desktop.

   Result: Each picture appears once. The paths in the person turn match
   the saved paths exactly. No extra spaces or line breaks enter the names.
   Each picture keeps its aspect ratio. On a mirror, a click on a picture
   opens it in the preview window of Horizon. The reader tests in
   `crates/horizon-conversation/tests/wrapped_uploads.rs` also cover a PDF,
   a change of width, partial output, literal spaces and links.

4. Reference the saved path of the first panel's upload inside a person message
   in the second panel.

   Result: The home refuses the request with `NotAllowed`, and both Conversation
   views show `Image unavailable` with zero leaked bytes.

5. Before subscribing, send a person message with three test pictures.
   Use two explicit attachments and a complete upload for this panel.
   Append 700 short turns. From a new subscription, load the page with
   the pictures. Request each preview by its block and embed index.
   Repeat with a second subscription that has only the live messages.

   The first reader gets all three pictures. The second gets no bytes
   until it loads the page. A file download at the same position returns
   no bytes. Remove an attachment, leave the file under the launch
   directory and retry. The cached image must no longer be served.
   Check the same case with
   `sync_history_attached_pictures_require_a_page_and_current_panel_access`.

### 6.9 CONVO-PIC-09: Picture in the worktree of another repository

1. Turn on `sync.allow_panel_file_fetch` on the home computer. Open an agent
   panel in `/home/demo/tide-pool`.

   Result: The mirrored panel appears on the away device.

2. Have the agent run `cd ~/reef-wt/task; ls .work/out.png`.

   Result: The picture shows in Conversation view on the home and on the away
   device. The terminal has only the relative name `.work/out.png`.

3. On the away device, open the original of the picture.

   Result: The original file opens.

4. Have the agent run `cd ~/reef-wt/task; ls gone.png`.

   Result: The home answers with `NotFound`, not with `NotAllowed`. The away
   device shows `Image unavailable`.

5. Put a synthetic PNG picture in `~/.config/gh/` of the test user. Have the
   agent run `cd ~/.config/gh; ls` with the name of that picture.

   Result: The home refuses the picture with `NotAllowed`. No bytes go to the
   away device.

6. Turn off `sync.allow_panel_file_fetch`. Have the agent do step 2 again with
   a copy of the picture that has a new name.

   Result: The home answers with `NotAllowed`. The away device shows `Image
   unavailable`. The home desktop continues to show the picture.

7. Remove the picture from `~/.config/gh/`.

   Result: The folder has no test picture.

The tests in `conversation_assets/tests/places.rs`,
`sync/conversation/tests/history/other_worktree.rs` and
`sync_conversation_picture_in_another_worktree_loads_and_opens_as_the_original`
examine the same cases.

### 6.10 CONVO-PIC-10: Large picture on a slow link

Use a disposable Linux computer or a network namespace for the away device.

1. Put a synthetic PNG picture of `1600 x 1000` with random noise in
   `/home/demo/tide-pool`.

   Result: The encoded picture has up to about 1.2 MB. A narrow panel gets a
   smaller one.

2. Pair the away device and open the mirrored panel in Conversation view.

   Result: The conversation shows.

> **CAUTION:** SHAPE ONLY THE INTERFACE OF THE DISPOSABLE COMPUTER OR OF THE
> NETWORK NAMESPACE. If you shape the interface of your own computer, you can lose
> the connection to it.

3. Shape the traffic to the away device to 100 kbit/s, for example with
   `tc qdisc` and `netem rate 100kbit`. Write the command in the record of
   results.

   Result: The away device stays connected.

4. Have the agent name the picture. Measure the time until the picture shows.

   Result: The placeholder keeps the reserved box for more than 20 seconds. Then
   the picture shows. The away device sends one request for the picture.

5. Name a second large picture. While its placeholder shows, stop all traffic of
   the away device for 10 seconds, and then start it again.

   Result: The picture shows without a second request, if the connection stayed
   open.

6. Remove the shape from the interface.

   Result: `tc qdisc show` gives no `netem` line for the interface.

### 6.11 CONVO-PIC-11: Picture of a message that shows only its number

1. On the home, open a Claude Code panel in `/home/demo/tide-pool`. From the
   away device, send a synthetic PNG picture and the text `What is this?`.

   Result: The terminal shows `[Image #1]` and no path. In less than 2 seconds
   after the message shows, Conversation view on the home and on the away
   device shows the picture below the text of the message.

2. Send a second picture that looks different, with no text. Then send the text
   `Compare them.`

   Result: Each message shows its own picture.

3. Send `/clear`. Then send a third picture that looks different and the text
   `What is this?`.

   Result: The new message shows the third picture. It does not show the first
   one. The messages above the clear can lose their pictures.

4. Do steps 1 and 2 with Codex. Send two pictures in one message in step 2.

   Result: Each message shows its own pictures, in the order of the numbers.

5. In the Codex panel, send a picture with no text. Send `/new`. Then send a
   different picture with no text, and then the text `Compare them.`

   Result: The message below `/new` shows its own picture. The message above
   `/new` shows no picture or its own picture, and not the later one.

6. In a Claude Code panel, send a picture while the agent works.

   Result: The message shows its text. It shows its own picture or no picture.

### 6.12 CONVO-PIC-12: Sent picture that moved

1. On the home, open a Claude Code panel in `/home/demo/tide-pool`. Do not open
   the panel on the away device. Have the agent make a synthetic PNG picture in
   `/home/demo/reef-wt/task/before/` and send it with its send tool.

   Result: The terminal shows a line that starts with `[image]` and the path.
   The cache folder of the test user has one file in
   `horizon/sent-pictures/panel-<digest>/`. Its mode is `0600`.

2. Move `/home/demo/reef-wt/task/before` to `/home/demo/archive`. Then open the
   panel on the away device.

   Result: The picture shows in Conversation view on the home and on the away
   device.

3. On the away device, open the original of the picture.

   Result: The original picture opens.

4. Have the agent send a second picture. Replace that file with a different
   picture.

   Result: Conversation view shows the different picture, not the copy.

5. Restart the home. Open the panel on the away device again.

   Result: The picture of step 1 shows.

6. Have the agent send a picture from `~/.config/gh/` of the test user. Then
   delete that picture.

   Result: The `sent-pictures` folder has no new file. The away device does not
   show the picture.

The tests in `conversation_assets/tests/kept.rs` and
`sync_conversation_file_serves_the_kept_copy_of_a_moved_picture` examine the
same cases.

## 7. Pass criteria

- `CONVO-PIC-01` through `CONVO-PIC-04` pass with zero warnings.
- `CONVO-PIC-05` renders both opaque and transparent pictures on the away
  device with original dimensions and no layout jump.
- `CONVO-PIC-06` refuses path traversal, symlink escape, and non-picture bytes.
- `CONVO-PIC-07` keeps terminal fidelity, service lifecycle, revocation, stop,
  and old-peer fallback intact.
- `CONVO-PIC-08` shows a picture uploaded from an away device in its own panel
  on both home and away Conversation views, and refuses it in any other panel.
- `CONVO-PIC-09` shows a picture from another worktree, opens its original, and
  refuses it when the place is refused or the file setting is off.
- `CONVO-PIC-10` shows a large picture on a slow link after one request.
- `CONVO-PIC-11` shows the picture of a message that shows only `[Image #1]`, and
  shows no wrong picture.
- `CONVO-PIC-12` shows a sent picture after its file moved, and keeps no copy
  from a refused place.

## 8. Cleanup

1. Stop Horizon on both computers.

   Result: Both Horizon processes exit cleanly.

2. Remove the temporary isolated `HORIZON_HOME` directories on both computers.

   Result: No test settings or test pairing records remain.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
