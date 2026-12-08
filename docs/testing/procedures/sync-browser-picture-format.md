---
procedure: sync-browser-picture-format
feature: mirrored browser panel picture format status
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Mirrored browser panel picture format status test procedure

## 1. Purpose

This procedure makes sure that `horizon-core` reports the picture format
(`H.264`, or `JPEG` with a reason in plain English) of mirrored browser panels
on the away side and on the home side, that `horizon home devices` prints the
status of the home, that `browser_list` shows the status on the home, and that
nothing is reported while `BROWSER_VIDEO_ADVERTISED` is `false`.

## 2. Applicability

- Candidate: commits that include `SYNC-126`, `SYNC-127`, `SYNC-128` and `SYNC-130`.
- Platforms: Linux and macOS (automated unit and loopback integration tests, no
  network access, no real `OpenH264` download).
- Note on the compile-time switch: while `BROWSER_VIDEO_ADVERTISED` is `false`,
  every public status getter returns `None` or an empty list and the output of
  `horizon home devices` does not change. The tests below
  use the internal test seams to turn the status on. A later pull request turns
  the switch on and adds the steps for the user interface and for two machines.
- This procedure does not test: the status in a user interface, a real
  `OpenH264` download, or a link between two machines.

## 3. Equipment and preconditions

- A Rust toolchain with `cargo` and `cargo-nextest` (or `cargo test`).
- A clean checkout of the candidate commit.

## 4. Setup

1. Open a shell in the repository root.

   Result: `git status` shows the candidate commit.

## 5. Tasks

### 5.1 BRPIC-01 - Shared picture status types and reason order

1. Run:

   ```bash
   cargo nextest run -p horizon-core -- sync::browser::picture_status
   ```

   Result: All `picture_status` tests pass, proving the format/reason invariant,
   the shared `DeviceVideoLibraryState` mapping, the check order (setting,
   library, home capability, received format), and plain-English descriptions.

### 5.2 BRPIC-02 - Away-side picture format status

1. Run:

   ```bash
   cargo nextest run -p horizon-core -- away_picture_status_covers_every_reason_and_switch_off away_picture_status_tracks_format_transitions_unwatch_and_decode_failures away_picture_status_updates_when_library_fails_without_frame_or_watch_change late_frames_after_unwatch_do_not_write_status_or_pollute_rewatch frame_for_unwatched_panel_leaves_watched_and_unwatched_statuses_unchanged
   ```

   Result: All five tests pass, proving every `AwayJpegReason`,
   `H.264 -> JPEG -> H.264` transitions, clearing on unwatch, `LibraryFailed`
   and `capabilities_are_stale` after three decode errors, status refresh on a
   library state change without a watch change or inbound frame, no status write
   or recorded format when a late frame arrives for an unwatched panel, and
   `None` when `BROWSER_VIDEO_ADVERTISED` is `false`.

### 5.3 BRPIC-03 - Home-side exporter and publisher snapshot status

1. Run:

   ```bash
   cargo nextest run -p horizon-core -- picture_statuses_cover_every_home_reason_and_switch_off_is_empty picture_statuses_report_encoder_failed_after_three_failures_and_clear_on_reset real_hub_browser_picture_status_writes_only_on_change_and_clears_on_stop
   ```

   Result: All three tests pass, proving every `HomeJpegReason`, `EncoderFailed`
   after three encode failures and clearing on reset, empty list when
   `BROWSER_VIDEO_ADVERTISED` is `false`, zero extra slot writes when frames
   arrive with unchanged status, and clearing on unwatch, publisher stop, and
   hub disconnect.

### 5.4 BRPIC-04 - Home CLI output and compatibility

1. Run:

   ```bash
   cargo nextest run -p horizon-ui -- home_cli::ipc::codec::tests home_cli::format::tests
   ```

   Result: All tests pass. They show that the answer to `horizon home devices`
   keeps its `browser_pictures` list through encode and decode, that a home
   without the list and a CLI that does not know the list still work together,
   that the CLI skips an entry that it cannot read and keeps the others, that
   the output is correct for zero, one and two panels, and that the CLI removes
   escape sequences from a page title and limits its length.

### 5.5 BRPIC-05 - Home manifest mirror stamp tests

1. Run:

   ```bash
   cargo nextest run -p horizon-core -- manifest_mirror
   cargo nextest run -p horizon-ui -- app::browser_mirror_stamp::tests
   ```

   Result: All eight tests pass. They prove that every `BrowserPictureFormat`
   and `HomeJpegReason` fits `ManifestMirror`, that watched panels stamp and
   update `mirror`, that unchanged ticks write nothing, that unwatched panels
   clear `mirror`, and that foreign, missing, and in-flight cases behave safely.

### 5.6 BRPIC-06 - MCP on the home

This task applies to a candidate that has `BROWSER_VIDEO_ADVERTISED` set to
`true`. While the switch is `false`, the home reports no status and `mirror`
is always absent. Use a home that runs as `horizon home`, one paired away
desktop, and generic test pages only.

1. Open a browser panel on the home. Do not start Horizon on the away device.
   Call `browser_list` from an agent panel on the home, or from an MCP client
   that uses the Horizon home folder of the home (`horizon --browser-mcp`).

   Result: The panel record has no `mirror` field.

2. Start Horizon on the away device and make sure that it shows the mirrored
   browser panel. Wait two seconds, then call `browser_list` again.

   Result: The panel record has `mirror` with `watchers: 1` and
   `picture_format: "H.264"`, and no `reason`.

3. Run `horizon home devices` on the home.

   Result: The block `Browser panels watched now:` shows the same panel with
   `1 device` and `H.264`.

4. Stop Horizon on the away device. Set `sync.device_mirror.video_codec` to
   `jpeg` on the away device. Start Horizon on the away device again and wait
   until it shows the mirrored browser panel.

   Result: The away device shows the browser panel.

5. Call `browser_list` again and run `horizon home devices` on the home.

   Result: `mirror` has `picture_format: "JPEG"` and
   `reason: "Not every watching device asked for H.264"`. The words are the
   same as in the output of `horizon home devices`.

6. Stop Horizon on the away device. Wait two seconds, then call `browser_list`
   again.

   Result: The panel record has no `mirror` field.

7. Set `sync.device_mirror.video_codec` back to `auto` on the away device.

   Result: The away device has its initial setting.

## 6. Pass criteria

- `BRPIC-01` through `BRPIC-05` all pass with zero failures.
- For a candidate that has `BROWSER_VIDEO_ADVERTISED` set to `true`, `BRPIC-06`
  passes.
- `./scripts/check-maintainability.sh` passes.

## 7. Cleanup

1. No persistent files or services are created by this procedure.

   Result: `git status` is unchanged.

## 8. Record of results

Put the command outputs and pass counts in the pull request body. Keep private
evidence out of the repository.
