---
procedure: sync-device-picture-format
feature: mirrored device panel picture format status (core, CLI, home UI, and MCP)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Mirrored device panel picture format status test procedure

## 1. Purpose

This procedure makes sure that `horizon-core` reports the picture format
(`H.264`, or `JPEG` with a reason in plain English) of watched device panels on
a home, that `horizon home devices` prints the `Device panels watched now:`
block, that `device_panel` reports `mirror`, and that `Connection details` on a
desktop home shows the `Watched by` row.

## 2. Applicability

- Candidate: commits that include `SYNC-131` to `SYNC-134`.
- Platforms: Linux and macOS.
- This procedure tests: the home CLI output, the `device_panel` MCP `mirror`
  field, and the home UI `Watched by` row.
- This procedure does not test: an away-side indicator.

## 3. Equipment and preconditions

- A Rust toolchain with `cargo` and `cargo-nextest` (or `cargo test`).
- A clean checkout of the candidate commit.
- For `DEVPIC-04` and `DEVPIC-05`: a home that runs as `horizon home` with one
  device panel that is connected to a VNC server, and one paired away device.
- For `DEVPIC-06`: an isolated test desktop that runs a desktop Horizon home
  with one connected device panel, and one paired away device.

## 4. Setup

1. Open a shell in the repository root.

   Result: `git status` shows the candidate commit.

## 5. Tasks

### 5.1 DEVPIC-01 - Shared device status type and decision helper

1. Run:

   ```bash
   cargo nextest run -p horizon-core -- sync::device::picture_status
   ```

   Result: All tests pass. They prove the format and reason invariant of
   `HomePanelPicture` (aliased as `HomeDevicePicture`) and the reason priority
   order of `DeviceEncodeDecision`.

### 5.2 DEVPIC-02 - Home-side device exporter and publisher snapshot status

1. Run:

   ```bash
   cargo nextest run -p horizon-core -- sync::device::tests::picture_status real_hub_device_picture_status_writes_only_on_change_and_clears_on_disconnect
   ```

   Result: All four tests pass. They prove that status format matches the wire
   frame format for every decision case, that `picture_statuses` sorts and
   filters watched panels, that three encode failures report `EncoderFailed` and
   clear on reset, and that the publisher writes only on change and clears on
   disconnect.

### 5.3 DEVPIC-03 - Home CLI codec and formatter

1. Run:

   ```bash
   cargo nextest run -p horizon-ui -- home_cli::ipc::codec::tests home_cli::format::tests
   ```

   Result: All tests pass. They prove `device_pictures` round trip, omission when
   empty, unreadable entry skipping, `Device panels watched now:` formatting
   alone and after the browser block, and control-character removal.

### 5.4 DEVPIC-04 - Live CLI output on a home

Use a home that runs as `horizon home` with one connected device panel and one
paired away device. The home starts with `sync.device_mirror.video_codec` set to
`auto`.

NOTE: Horizon on a desktop asks for JPEG for each mirrored device panel, because
it has no H.264 decoder for device panels. Thus a desktop away device gives
`JPEG (Not every watching device asked for H.264)` in step 2. An away device
that asks for H.264 gives `H.264` in step 2.

1. Start Horizon on the away device and open the workspace that contains the
   mirrored device panel.

   Result: The away device shows the picture of the device panel.

2. Wait two seconds, then run `horizon home devices` on the home.

   Result: The output shows `Device panels watched now:` with one line for the
   device panel. The line shows the panel title, `1 device`, and the format:
   `JPEG (Not every watching device asked for H.264)` for a desktop away device,
   or `H.264` for an away device that asks for H.264.

3. Stop `horizon home`. Set `sync.device_mirror.video_codec` to `jpeg` in
   `settings.sqlite` of the home. Start `horizon home` again.

   Result: The home starts with `jpeg` active, and the away device connects
   again.

4. Wait until the away device shows the picture of the device panel again, then
   run `horizon home devices` on the home.

   Result: The line of the device panel shows `JPEG (This home is set to JPEG)`.

5. Stop Horizon on the away device and wait two seconds.

   Result: No away device watches the device panel.

6. Run `horizon home devices` on the home.

   Result: The output does not show `Device panels watched now:`.

7. Stop `horizon home`. Set `sync.device_mirror.video_codec` back to `auto` on
   the home. Start `horizon home` again.

   Result: The home has its initial setting.

### 5.5 DEVPIC-05 - Live `device_panel` MCP output on a home

Use a home with one connected device panel and one paired away device. The home
starts with `sync.device_mirror.video_codec` set to `auto`.

1. Start Horizon on the away device and open the workspace that contains the
   mirrored device panel.

   Result: The away device shows the picture of the device panel.

2. Wait two seconds, then call `device_panel` with `operation: "list"` on the
   home.

   Result: The panel record includes `mirror` with `watchers: 1`,
   `picture_format`, and `reason` for JPEG (`Not every watching device asked for
   H.264` for a desktop away device, or `H.264` without `reason` for an away
   device that asks for H.264).

3. Stop Horizon on the away device and wait two seconds.

   Result: No away device watches the device panel.

4. Call `device_panel` with `operation: "list"` on the home.

   Result: The panel record does not include `mirror`.

### 5.6 DEVPIC-06 - Home desktop UI `Watched by` row

Run this check on an isolated test desktop that runs a desktop Horizon home with
one connected device panel and one paired away device.

1. Start Horizon on the away device and open the workspace that contains the
   mirrored device panel.

   Result: The away device shows the picture of the device panel.

2. Wait two seconds, then open `Connection details` on the watched device panel
   on the home.

   Result: `Connection details` shows a `Watched by` row with `1 device · JPEG
   (Not every watching device asked for H.264)` for a desktop away device, or
   `1 device · H.264` for an away device that asks for H.264.

3. Stop Horizon on the away device and wait two seconds.

   Result: The `Watched by` row goes away from `Connection details`.

## 6. Pass criteria

- `DEVPIC-01`, `DEVPIC-02`, `DEVPIC-03`, `DEVPIC-04`, `DEVPIC-05` and
  `DEVPIC-06` pass with zero failures.
- `./scripts/check-maintainability.sh` passes.

## 7. Cleanup

1. Make sure `sync.device_mirror.video_codec` is `auto` on the home.

   Result: The home has its initial setting.

## 8. Record of results

Put the command outputs and pass counts in the pull request body. Keep private
evidence out of the repository.
