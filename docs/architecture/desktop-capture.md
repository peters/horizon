# Capture of one Wayland output

## Context

A desktop source needs a complete first frame on a static screen. A slow
capture can finish after the caller stops one watch and starts another.
The source must keep those frames separate.

## Decision

Use `horizon-desktop` as a read-only source. The Linux worker connects to
an explicit Wayland socket on demand. It selects one exact `wl_output`
version 4 name. It requires `wl_shm` and `wlr-screencopy` version 2 or later.
This crate supplies no viewer, input, network transport or VNC selection.

The worker serves a headless consumer. It sends no events to a window
and has no repaint callback. The background work guard classifies
`Stream::start` as `NotWindow`.

Keep one copy in progress. Reuse an anonymous shared buffer for the same
layout. Deliver a complete top-down RGBA8 frame of at most 3840 × 2160 pixels.
Limit requests to 60 frames per second. The actual rate depends on damage,
the compositor and the caller.

Allow three seconds for discovery and three seconds for a full copy.
After the first copy, use `copy_with_damage` for the same layout. A static
screen can wait without a timer. A mode change ends that wait. A new
layout requires a full copy.

A rate of zero invalidates the watch and wakes the worker to release the
connection. A new watch starts with a full copy. Check
`CaptureLease::is_current` under the lock that protects publication and
removes old frames. A failure from an old watch cannot stop a new watch.
A failure on the current watch stops the stream.

## Verification

Run the [Linux procedure](../testing/procedures/desktop-capture.md).
Run `cargo test -p horizon-ui --test background_work_guard`. The guard
must find one classified capture worker and no unclassified worker.

| Case | Expected result | Check |
|---|---|---|
| First frame and resume | Each watch gets a frame on a static output. | DC-1 |
| Output selection | A missing or unknown name gives no frame. | DC-2 |
| Layout | Padded, inverted rows give packed RGBA8. Invalid sizes fail before the copy. | `padded_inverted_bgrx_rows_produce_packed_opaque_rgba`, `invalid_formats_and_sizes_are_rejected_before_copy` |
| Pause | Pause interrupts the idle wait. A late copy cannot enter a new watch. | `static_output_waits_without_a_timer_but_pause_interrupts_it`, `pause_discards_stale_copy_and_resume_reopens_source` |
| Failure | The current watch stops once. A stale error has no effect. | `capture_failure_is_terminal`, `zero_rate_invalidates_in_flight_work_even_after_resume` |
