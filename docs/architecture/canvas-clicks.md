# ADR for input after a Ctrl-click on the board

## Context

A Ctrl-double-click opens the panel menu. A single Ctrl-click can open a
link in a panel. The window must distinguish these actions before it sends
a click to the panel. This also applies to Command-click on macOS.

The click can wait for one more redraw. If each later event waits for the
same interval as its source frame, a late redraw adds time to the queue.
The delay can increase with each pointer movement, even when the window
draws quickly. The queue also holds keyboard input for the whole window.

## Decision

In the main window, `CanvasGesture` keeps a separate frame for the single
click that it sends after the wait. Only frames with a pointer button event
set the interval for the next button event. This keeps two separate clicks
apart after a slow redraw.

When no click is pending, the next frame can include consecutive groups
of events without a button. Keep every event in order. Stop at a frame
with a button so that a later pointer position cannot move the target of
a press. While a click is pending, keep the arrival times of all frames
for the click deadline.

This rule does not shorten the double-click interval. It adds no timer
to the normal input path. It does not set a limit on network or redraw time.

## Verification

Run the following command on Linux or macOS.

```sh
cargo test --locked -p horizon-ui --bin horizon app::canvas_gesture
```

| Case | Expected result | Check |
|---|---|---|
| One Ctrl-click, then continuous movement and text | Each redraw delivers all input in order, even after a slow redraw. | `continuous_motion_after_a_modified_click_does_not_delay_typing` |
| Two late clicks with movement and text between them | The movement and text arrive at once. The two clicks keep their interval. | `live_motion_and_text_between_late_clicks_preserve_click_spacing`, `a_second_stall_does_not_compress_the_remaining_queue` |
| A press, then movement | The press keeps its target. The release ends the drag. | `a_queued_press_keeps_its_own_hit_test_before_following_motion` |
| A Ctrl-double-click | The panel gets neither click. The menu opens once. | `raw_hook_prevents_panel_focus_and_title_rename_before_opening_the_menu` |
| An empty position or a missing file on the home | The desktop accepts input during pointer movement and after the error window closes. | [UI-07](../testing/procedures/desktop-latency-profile.md#ui-07--input-after-a-ctrl-click), [FOPEN-02](../testing/procedures/sync-mirror-file-open.md#62-fopen-02--files-that-the-home-does-not-send) |
