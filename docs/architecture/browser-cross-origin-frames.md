# Input in cross-origin frames of local browser panels

## Context

Many web pages put sign-in forms, payment forms and human checks inside a
cross-origin frame or a nested cross-origin frame. In Firefox, site isolation
runs each cross-origin frame in its own content process.

Horizon sends three kinds of viewport input to the top-level context of a local
Firefox panel through `input.performActions`:

- an agent point click from `browser_act` `click` with `x` and `y`;
- a local pointer move, click, drag or wheel scroll from a person in the panel;
- a pointer move, click, drag or wheel scroll from an away device on a mirror
  panel.

In Firefox 162, `remote.events.async.mouse.enabled` and
`remote.events.async.wheel.enabled` are `false` by default. With those
defaults, Firefox sends top-level pointer and wheel actions to the top-level
content process. That process stops hit-tests at the `<iframe>` element and
does not send the event to the cross-origin frame. A semantic action on a
document reference (`ref`) from `browser_snapshot` or `browser_query` works
because `browserctl-core` sends that action directly to the frame context.

## Decision

Every local Firefox launch in `browserctl-core` sets two preferences in
`moz:firefoxOptions.prefs` at session start:

- `remote.events.async.mouse.enabled = true`
- `remote.events.async.wheel.enabled = true`

With these two preferences on, Firefox converts top-level viewport coordinates
and wheel deltas to the top-level browser window. Firefox then sends the widget
event through the parent process. The parent compositor hit-tests across all
child processes. Mouse clicks, drags, wheel scrolls and focus transfers then
reach a cross-origin frame and a nested cross-origin frame.

Keep `remote.events.async.touch.enabled` at the Firefox default. Local Firefox
panels send only mouse pointer sources (`pointerType: "mouse"`) and wheel
sources (`type: "wheel"`), never touch pointer sources.

In Firefox `BiDi`, key actions have no parent-process widget path and stay
scoped to one context. When the top document reports an `<iframe>` or `<frame>`
as active, `browserctl-core` finds the focused child context from cached scan
contexts or `browsingContext.getTree`. Both `browser_act` `press` and
`BrowserCommand::Input` key actions send keys to that focused child frame. Each
`KeyUp` stays paired with the context of its `KeyDown`.

Keep one shared `BrowserCommand::Input` pipeline for a person on the local
panel and a person on an away device. On the home,
`BrowserPanelState::drain_sync_publisher_actions` converts each wire
`BrowserAction` into `BrowserCommand::Input` at the CSS viewport coordinates of
the panel. Thus the same `perform_input` path serves local mouse input,
away-device mouse input and wheel scroll.

Keep semantic actions on a document reference (`ref`) on their frame-context
path in `browserctl-core`. `moz:firefoxOptions.prefs` runs at each session
start and replaces stale `false` values in persistent browser profiles and
profile-host profiles.

### Limits

- Safari and remote sessions do not use local Firefox `BiDi`. They scan only
  the top-level document for document references.
- A browser panel on a remote profile host forwards an unmodified left click as
  `browser_act` `click` with `x` and `y`. That click reaches a cross-origin
  frame on a remote Firefox host. Drags, right-clicks and modified clicks keep
  the documented refusals of a remote profile host.
- This decision makes the click reach the widget in the cross-origin frame.
  Whether an external service accepts the browser session is a separate
  property of the site and the display setup.

## Verification

Run the unit checks without a live browser on Linux or macOS:

```bash
cargo test -p horizon-core sync::browser::tests::mirrored_pointer_click_and_wheel_roundtrip_into_viewport_input_commands
```

In a checkout of `peters/browserctl` at the pinned revision, run the capability
and live browser checks on Linux with Chromium, Firefox and geckodriver:

```bash
cargo test -p browserctl-core firefox_screenshot_session_keeps_scrollbars_visible
cargo test -p browserctl-mcp --test cross_origin_point_input_live -- --ignored --nocapture
cargo test -p browserctl-mcp --test cross_origin_frames_live -- --ignored --nocapture
cargo test -p browserctl-core --test native_select_live -- --ignored --nocapture
cargo test -p browserctl-core --test scrollbar_live -- --ignored --nocapture
```

Use [the child-frame input test procedure](../testing/procedures/browser-cross-origin-frames.md)
for full repeatable qualification.

| ID | Observable result (normal and boundary cases) | Regression test or procedure |
|---|---|---|
| BCF-01 | Every headless or visible local Firefox session sets `remote.events.async.mouse.enabled` and `remote.events.async.wheel.enabled` to `true` in `moz:firefoxOptions.prefs`. Safari capabilities contain no `moz:firefoxOptions`. | `firefox_screenshot_session_keeps_scrollbars_visible` and `safari_bidi_capability_can_fall_back_to_classic` in `peters/browserctl` (`crates/browserctl-core/src/webdriver/session.rs`) |
| BCF-02 | `browser_act` `click` with `x` and `y` checks a checkbox in a cross-origin frame and in a nested cross-origin frame on Chromium and Firefox. The parent `<iframe>` element does not consume the click. A seeded `prefs.js` with `false` values is replaced at start. | `mcp_point_click_and_typing_reach_cross_origin_and_nested_frames_on_both_backends` (`crates/browserctl-mcp/tests/cross_origin_point_input_live.rs`) and [6.9 FRAME-POINT](../testing/procedures/browser-cross-origin-frames.md#69-frame-point--check-viewport-clicks-mouse-input-and-wheel-scroll) |
| BCF-03 | A point click or a mouse click on a text input in a cross-origin frame or a nested cross-origin frame focuses that input. Keyboard presses and text insertion then reach that focused input. | `mcp_point_click_and_typing_reach_cross_origin_and_nested_frames_on_both_backends` and `user_mouse_and_wheel_steering_reach_cross_origin_and_nested_frames_on_both_backends` |
| BCF-04 | Wire pointer and wheel actions from an away device convert to `BrowserCommand::Input` at the CSS viewport coordinates. Those clicks and wheel scrolls reach cross-origin and nested cross-origin frames, and the top document does not scroll. Wheel scroll continues to work after navigation and across windows of a shared Firefox session. | `mirrored_pointer_click_and_wheel_roundtrip_into_viewport_input_commands` (`crates/horizon-core/src/sync/browser.rs`) and `user_mouse_and_wheel_steering_reach_cross_origin_and_nested_frames_on_both_backends` |
| BCF-05 | Double-click, word selection, right-click `contextmenu` and pointer drag continue to work in Firefox with the async preferences on. Native size-1 `<select>` popups and top-level and nested panel scrollbars also continue to work. | `user_mouse_and_wheel_steering_reach_cross_origin_and_nested_frames_on_both_backends`, `firefox_click_on_a_native_select_publishes_a_host_popup` (`native_select_live.rs`) and `firefox_publishes_and_drags_a_nested_scrollbar` (`scrollbar_live.rs`) |
| BCF-06 | Semantic `ref` clicks, fills, staleness checks and obstruction refusals in cross-origin and nested frames continue to match on Chromium and Firefox. | `mcp_cross_origin_form_roundtrip_and_staleness_on_both_backends` and `mcp_frame_actions_verify_that_the_target_received_them_on_both_backends` (`cross_origin_frames_live.rs`), [6.1 to 6.7](../testing/procedures/browser-cross-origin-frames.md#6-tasks) |
