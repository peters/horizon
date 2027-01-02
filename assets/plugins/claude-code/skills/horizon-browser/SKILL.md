---
name: horizon-browser
description: Control, inspect, or audit Horizon browser panels through public browser_* MCP tools.
---

# Horizon browser control

Use the `browser_*` MCP tools as the only agent-facing browser contract. Do
not inspect Horizon runtime files, connect to raw CDP/BiDi/WebDriver endpoints,
or invoke a browser-control CLI. If the MCP tools are unavailable, report that
the Horizon browser MCP server is not connected.

For a remote website or app test, first call `test_capabilities` with `{}`
on the project's host. This read-only account check does not control a browser
or start a session. Check `host` and the `automate` row for the web profile.
Follow `next_step` if access or capacity is missing. Confirm the target and
cost before a paid start. For an installed app use `app_automate` and
`horizon-mobile`. The two products have independent access. Never ask for a
key in the conversation.

If a new browser panel closes at once, check the launch notice. Install
or repair the named browser on the computer that runs the panel. For a
home panel, check the home. A notice that the home is still starting the
browser confirms panel creation only. Check `browser_list` in the same
workspace before you open another panel. A provider session uses its own
status and access checks.

Start with `browser_list` when the panel id is unknown. If it returns no panels,
call `browser_create`; this opens a panel in the current agent's Horizon
workspace and returns its ready panel id once the backend is ready and, when
you passed a `url`, once that page committed (`navigation: committed`). A
`navigation: pending` result means the panel is controllable but the first
page had not committed within the bounded startup wait, so use `browser_wait`
or `browser_panel` before reading it; `navigation: failed` means that page
failed to load (`navigation_error` says why) and you must navigate again or
fix the URL; `navigation: superseded` means the user navigated the panel
first, so read `panel.url` before acting. If `browser_list` returns a usable panel, reuse
that panel for iframe, popup, dialog, and consent interactions. Never create or
reveal a helper panel as a workaround. You may hold one panel per browser
engine: to run the same check in another engine, call `browser_create` with an
explicit `backend` (`chromium`, `firefox` or `safari`) beside your open panel.
Only when the user explicitly requests another independent browser session may
you call `browser_create` with `allow_additional: true`; a second panel of the
same engine, a create without `backend` while you own a panel, and a remote
`target` while you own a panel need it. A create that is still pending counts
as a panel of its engine. Omit `backend` to use Horizon's
configured browser, or select `chromium`, `firefox`, or `safari` when the
platform supports it. Local direct Chromium and Firefox panels default to one
shared persistent profile (`default`) across all workspaces and Horizon
sessions, so cookies, site storage, and sign-ins carry across panels and
survive panel close. Pass `isolated: true` to `browser_create` when you need a
clean, logged-out local Chromium or Firefox session (in the UI, **New isolated
browser** opens one); its ephemeral profile is removed when its last panel
closes. A named route, including the default route of the home, gives the panel
an isolated profile behind that proxy. Read `automation_disclosure` on `browser_list` and
`browser_panel`. In the UI, hover the local backend picker or the remote identity
header to read the same status. `common_signals_minimized` means the native
`navigator.webdriver` getter is still native. On Firefox that result needs
the default `firefox_system_access: true` and geckodriver 0.37 or newer. The
option passes geckodriver `--allow-system-access`. Mozilla documents that flag
as full system access for any local client that can reach the driver port. Set
`firefox_system_access: false` to refuse that privilege. `preload_fallback`
means Firefox installed a script getter that returns false. Sign-in pages can
reject that getter. Chromium does not install it. A remote Firefox or Chromium session reports
`unsupported_by_backend` for minimization. Remote Firefox does not clear the
native flag or install the preload. Remote Chromium does not receive the
local automation flag. `unreported` means an older manifest omitted the
field. That is not an established result. `automation_disclosure` describes
`navigator.webdriver` handling only; it does not report the graphics renderer.
Read `graphics_renderer` next to `automation_disclosure` on `browser_list` and
`browser_panel` before running a flow that is sensitive to software rendering:
`kind` is `hardware` (host GPU active), `software` (a software rasteriser such
as SwiftShader or Mesa `llvmpipe`, which protected pages such as Cloudflare
Turnstile commonly treat as an automation signal even when
`automation_disclosure` is `common_signals_minimized`), `unavailable` (no WebGL
context), or `unreported` (older manifest, masked renderer strings, remote
target, or probe unavailable), with `vendor` and `renderer` holding the
sanitized WebGL strings when reported. To run at a configured remote target instead of a
local browser, pass `target` with its name and omit `backend`; Horizon
resolves the provider and credentials from its configuration, and a
refusal carries a typed code and at most the target, provider or credential
reference name, never a credential value. Such a panel reports
`remote_target`, `remote_device` (the model, OS version and hardware
evidence the provider itself reported, verified against the target before
the panel became ready), classic WebDriver and no network capture. A target
that requires a physical device is refused as `remote_device_rejected` unless
that evidence confirms it, after Horizon attempts to release the session; a
`remote_allocation_pending` failure means the create deadline expired while the
driver was still waiting for a provider response and no panel is available (the
message carries a safe allocation `reference`, any late session response is
released automatically, and you check that reference with
`browser_remote_allocations` before creating again; targeted `browser_create`
accepts `timeout_millis` up to `630000`, default `150000`); a
`remote_allocation_unknown` refusal means a device may still be held, so check
with the user before creating again; `remote_authentication_failed`,
`remote_not_entitled` and `remote_device_unavailable` say which of the
credential, the account's automation access or the device request the provider
refused, with nothing held. Cite `remote_device`, not the target
name, as real-device evidence. Set `visible: false` for background automation; use
`browser_visibility` to show or hide the live panel later without stopping its
session, capture, ownership, or MCP control. Call `browser_close` on a panel
you own when the user is done with it or a remote device session must be
released now; it stops the session, releases any remote allocation, and the
panel leaves `browser_list`. Closing a `default` panel preserves the persistent
`default` profile on disk; closing an isolated or routed panel removes its
ephemeral profile once its last panel closes. Read anything you still need from
`browser_audit` before closing: it answers only for a live panel. An optional bare-host `url`
defaults to HTTPS while explicit HTTP remains available. Use `browser_panel`
for a known panel. Discovery and control are scoped to the workspace that
contains your agent panel: `browser_list` never shows panels from other
workspaces, every other tool rejects their ids, and a panel's `visible` field
is host presentation state, not proof that the panel is in your workspace. If
nothing usable is listed, create a panel rather than guessing an id. Before
interacting, call `browser_snapshot` or `browser_query` and prefer its
short-lived `ref` in `browser_act`. Remote iOS clicks and field entry use
synchronous target checks before trusted native input. Verify the visible result
after each action. `browser_evaluate` works on a driver that omits its script
timeout, and it awaits a returned promise: a rejection is a `javascript_error`
and an unsettled promise is an `evaluation_timeout`.
Navigation, another snapshot or query, and
`browser_wait` can invalidate earlier refs, so reacquire a ref immediately
before an action when the page may have changed.

On a Linux host with an accessible hardware GPU device (`/dev/dri/renderD*` or
`/dev/nvidiactl` with `/dev/nvidia*`), `libvulkan.so.1`, and a non-software
Vulkan ICD manifest, local headless Chromium panels automatically enable Vulkan
ANGLE hardware acceleration (`--use-gl=angle`, `--use-angle=vulkan`, `Vulkan`
in `--enable-features`, `--disable-vulkan-surface`, `--ignore-gpu-blocklist`)
on the driver worker thread unless `browser.extra_args` overrides GPU, ANGLE,
GL, Vulkan, or Ozone switches. When no usable hardware GPU or Vulkan driver is
available, or if Vulkan startup reports WebGL unavailable, Chromium falls back
to `--enable-unsafe-swiftshader` software WebGL. Check `graphics_renderer` on
`browser_panel` or `browser_list` to see whether a panel is `hardware` or
`software` rendered.

A local Firefox or Chromium panel on a Linux host can also use WebGL on a
private X11 display. Local Firefox starts its own private Xvfb display when
`Xvfb` is installed and `HORIZON_FIREFOX_X11_DISPLAY` is not set. The host
operator can also set `HORIZON_FIREFOX_X11_DISPLAY` (for Firefox) and/or
`HORIZON_CHROMIUM_X11_DISPLAY` (for Chromium) with an absolute `XAUTHORITY`
path before the host starts. Use the usual `browser_create` with `backend:
firefox` or `backend: chromium`. The host selects the display, and the panel
keeps its configured `automation_disclosure` policy. No tool argument
selects a display. A display does not guarantee a WebGL context. Local
Chromium always allows the SwiftShader software WebGL fallback unless
`--disable-gpu` is configured. On a `HORIZON_CHROMIUM_X11_DISPLAY` display it
uses the hardware or Mesa GL driver first. `browser_panel` reports the renderer
in `graphics_renderer`. Some pages, for example with an embedded Cloudflare
Turnstile widget, can refuse a SwiftShader renderer; report that to the
operator. Check that the page draws its content. If the
browser cannot open the display, report the launch error to the operator.
Keep the person's profiles and settings intact.

When the user explicitly requests another panel at the same page and login, call
`browser_duplicate` with the source `panel_id`. Local direct Chromium and
Firefox panels already share the persistent `default` profile across workspaces;
`browser_duplicate` opens another tab in the same workspace at the source
panel's current URL and keeps the source panel's profile (`default`, isolated,
or routed) and network route. The source must be a ready local
Chromium or Firefox panel, or a ready page of a browser host, in your workspace;
ownership and handoff guards still apply. A page of a browser host opens on that
host and in that profile, which serves 16 pages and 4 for each actor; a call
through the bridge states that its server has no Horizon host instance, so the
person duplicates such a page in Horizon. The panels share cookies and persistent site storage, so logging out in
one affects the others. Duplicating a non-default (isolated or routed) panel
ties those panels together in a shared non-persistent profile (`shared_profile`
refuses independent backend or route changes), whereas `default` panels can
still switch engines independently and detach onto a network route individually. Navigation and input are independent; forms, history,
and live JavaScript state are not copied. This does not authorize helper panels
as a workaround for iframe, popup, dialog, or consent interactions.

Snapshots expose iframe boundaries as `iframe` nodes. On local Chromium and
Firefox, snapshots and queries also return child-frame nodes, including nodes
inside cross-origin frames. Use their returned refs with `browser_act` `click`
or `fill`. A frame navigation makes its old refs stale. If a frame changes during
a scan, the scan returns `stale_reference`; take a new snapshot or query.
Context events from unrelated pages do not invalidate this scan.
Chromium ignores destruction of isolated execution contexts during a scan.
Nested session retirement processes each tracked parent link once and preserves siblings.
A child-frame `click` hit-tests the target inside its own frame before it
dispatches: `element_obstructed` means another element covers the target and
`element_not_hittable` means the point is outside the frame viewport. After the
click the frame document must show that it took the click; `input_failed` means
it never took focus. The target's own focus is not required, because a handler
can hide or disable the control it was clicked on. A verified frame click moves
focus into the frame, so a following `press` reaches the focused element there. Direct selector actions, `browser_wait`, and `browser_evaluate` target the
top-level document. Child-frame
refs do not support `scroll` or `set_files`. Safari and remote sessions scan only
the top-level document. If these tools cannot reach the embedded frame content,
use `browser_handoff` on the original panel only when its capabilities include
`handoff`. Remote sessions and a page behind the bridge do not advertise
`handoff` and return `unsupported_backend`; report that limitation. Do not open a separate panel for
the frame.

Local fills support contenteditable elements, textareas, and input types `text`,
`search`, `tel`, `url`, `email`, `password`, and `number`. Other controls and
read-only fields return `element_not_editable`; use `set_files` for file inputs.
A local fill types the value as trusted key events, so a widget that enables its
control from `keydown` sees typing. It types at most 256 characters that way; a
longer remainder, and characters a key cannot type without another effect, are
inserted as trusted text. A fill then reads the field back and returns
`input_failed` when the page did not keep the requested value. An editable host
is compared by its rendered text, so a line break or a repeated space that the
editor stored as an element or a no-break space still matches.
If an onfocus handler redirects focus or an inert ancestor prevents focus, the
fill returns `element_not_focused` before it clears the value or sends an input
event. If an input handler moves focus during clearing, the fill stops before
it sends the requested text to the field that receives focus. The check retains
the original element even if the handler transfers its selector to another field.
The focus and clearing checks wait for queued microtasks, including nested microtasks.
If a focus or clearing handler disables the target, fill returns `element_disabled`.
These checks cover native and ARIA disabled state, including queued changes.

`browser_navigate` returns a typed outcome: by default it waits until the
document committed and reports `committed_url`, `title` when known, `loading`,
`redirected`, and `state`. Check `completed`; a `timed_out` state carries the
latest page state so you can inspect or retry, and `wait: dom_content_loaded`
or `wait: dispatched` (handed to the backend, browser acceptance not awaited)
change how long it waits; `timeout_millis` is raised to
at least 1000 ms, and on Safari every wait returns once the page loaded or the
bound elapsed. After navigation or
interaction, verify the visible outcome with `browser_wait`, `browser_query`,
or a new snapshot. `browser_wait` is one audited engine-side action that
observes the page itself: it returns the matched nodes and `elapsed_millis`,
and fails with a typed code (`wait_timeout`, `wait_navigation_invalidated`,
`wait_ownership_lost`, `wait_handoff_pending`, `wait_superseded`,
`browser_unavailable` when the backend stops) instead of looping on queries,
so do not poll it in a tight loop; pick a `timeout_millis` that covers the
expected change. Use `browser_evaluate` only when the semantic tools cannot
answer the question.

`browser_http_auth` operations are `set` and `clear`.
If a page presents HTTP Basic or Digest authentication, call
`browser_http_auth` with `operation: set`, the username and password the user
supplied, and `origin` (`http://host[:port]` or `https://host[:port]`) when
known, before `browser_navigate`, or set then reload if the protected page is
already open. If origin is omitted, it binds to the current page origin and
fails when the page has none. If the user has not supplied credentials, ask for
a username and password instead of guessing. The engine provides those
credentials only to matching server challenges for that origin on local
Chromium and Firefox. Do not put the password in
`browser_evaluate` or audit commentary. Safari and remote sessions return
`unsupported_backend`. Call `operation: clear` to drop live-session credentials
for later intercepted challenges; it does not revoke Authorization values the
browser already cached, so open a new panel with `isolated: true` for a clean
unauthenticated session.

Passkeys: when the user configured `browser.webauthn_command`, local
Chromium and Firefox panels send a page's passkey request to that external
authenticator command, and the person approves it there. Click the site's
passkey button as usual, then wait for the signed-in page with `browser_wait`.
A human approval can take up to two minutes, so wait again after a
`wait_timeout`. Meanwhile `browser_panel` reports `passkey_pending: true`
and the panel chip shows **passkey request waiting**. Do not retry in a
loop: the bridge allows six requests a minute per panel. While a request
must start or is waiting, do not call `browser_evaluate` with an expression
that awaits a promise (for example a `setTimeout` delay). On a local Chromium
panel such a call holds the panel driver until the promise settles, so the
driver does not handle the passkey request and `passkey_pending` stays
`false`. Read `browser_panel` or use `browser_wait` instead. Without the setting,
or on Safari and remote sessions, the browser's own passkey behavior applies,
so ask the user to sign in with `browser_handoff` instead.

`browser_network` operations are `start`, `status`, and `stop`.
For HTTP or WebSocket observation, first inspect the panel's
`network_capture` field from `browser_list` or `browser_panel`. When supported,
call `browser_network` with `operation: start` **before navigation** so open,
frames, errors, and close are all observed. Use URL filters and payload/file
limits for busy streams. To capture HTTP response content, set both
`include_http: true` and `include_http_bodies: true`, and check
`http_response_body_transport` first. Bodies appear as bounded
`http_response_body` records; they may contain sensitive page data and never
belong in the action audit. The result returns live connection counters and one
private NDJSON export path. Prefer `browser_network_watch` for event-driven
monitoring: filter by URL and event kind, leave payloads excluded unless needed,
then pass the returned `capture_id` and `next_sequence` into the next call. It
reports timeout, capture stop/replacement, gaps, drops, truncation, file limits,
and writer failure explicitly. For sustained local analysis, it is also safe to
inspect the exact path returned by `browser_network` with read-only tools such
as `tail -f`, `jq`, or `rg`; never infer or inspect another Horizon runtime
path. Call `operation: status` to inspect the active or last capture without restarting it.
Call `operation: stop` to flush the capture.

For page-pixel recording, inspect `video_capture` then call `browser_video`
with `operation: start`. Optional start-only knobs: `quality` (1-100),
`compression_level` (0-10, higher is slower/smaller), `fps` (1-30),
`max_width` (320-1920, caps the longest encoded side), `max_file_bytes`.
Omitted options keep the host `browser.video` settings. The host defaults are
quality 90 and source-frame sizing with codec-block alignment, bounded by a
3840-pixel longest side and 8,294,400 pixels (4K); larger frames are downscaled
proportionally. An explicit
host size cap remains active when a recording omits `max_width`. These
encoding settings do not resize the page viewport. Pause skips time in the file;
resume continues the same WebM; stop finalizes a private `.webm` path.
Use `operation: status` to inspect the active or last recording without changing it.
`browser_video` operations are `start`, `pause`, `resume`, `status`, and `stop`.
Page pixels never enter the action audit. The recording samples the existing
decoded frame slot on Chromium, Firefox, and Safari.

`browser_downloads` reports the panel's download folder and the downloads that
this session observed, newest last. A local Chromium or Firefox panel saves
every download of its page into that one panel folder without a prompt,
including a download that the person starts, so a page-initiated download never
ends silently: after the click, call `browser_downloads` instead of guessing
where the file went. Each row gives `file_name`, `state` (`in_progress`,
`completed` or `canceled`), `received_bytes`, `total_bytes` when the response
stated it, and the absolute `path` once the browser named the file it wrote. A
row whose browser reports no counts, such as a Firefox transfer, states the
bytes written so far, measured beside the file the browser will save. A
download that the browser still writes has no `path` yet: call the tool again.
Inspect the panel's `downloads` capability first, and read `reporting`: when it
is false this session could not observe downloads, so an empty list is not proof
that nothing was saved. Rows are bounded and `dropped` counts reports that this
session forgot; their files stay in the folder. A page that downloads two files
of one name replaces the first under Chromium and saves the second beside it
under Firefox, so trust the `path` in each row. Read a saved file with ordinary
read-only tools, or name one completed row in `fetch` and the answer also carries
its bytes as an `application/octet-stream` resource block: that is how you reach a
file saved on a browser host of another computer. The bound is 8 MiB, and a
larger file stays there with `inline_withheld: true`. The tool starts no
download, writes no file, and returns no download URL, because a download URL
can carry a credential. Safari and remote sessions return `unsupported_backend`.

Chromium HTTP bodies and WebSocket frames are protocol-native, but CDP cannot
return a `fetch()` body the page drained with `response.blob()`; that
`http_response_body` record carries an `error` and no `payload`, so when the
bytes matter, read `text()` or `arrayBuffer()` or leave the body unread. A
top-level navigation to a PDF is different: it captures the viewer's HTML
shell as a normal successful body, never the PDF bytes. Firefox HTTP
bodies are native WebDriver BiDi, while WebSocket frames use page
instrumentation because standard BiDi does not expose them; the panel
advertises both distinctions. Safari network capture is currently unsupported.
Do not describe Firefox WebSocket instrumentation as undetectable.

When the user must steer, first check that the panel advertises `handoff`.
Remote sessions, and a page that runs on another machine behind the bridge,
return `unsupported_backend` without a handoff or wait. A local browser on a
Device Sync home can still offer `handoff`. The person can use the local
panel or its mirror with **Full access**. The home, the hub and the away
desktop must all support hand-back. A **View & approve** device shows the
restriction. The mirror omits the private reason, so tell the person what to
do in a progress message. Call `browser_handoff` with a concise reason.
Keep this turn active until
the user selects **Done — hand back to agent**. Omit `timeout_millis` for the
15-minute human wait; do not substitute a short page-action timeout such as
60000 ms. Leave `wait` true (the default) and stop issuing page actions while
the user steers. Set `wait: false` only for an explicitly nonblocking script.

A yielded or backgrounded tool invocation is still running: keep awaiting that
same invocation using the client's wait mechanism until its result arrives.
Do not send a final response saying you are waiting: ending the turn leaves no
pending call for the Done button to resume.

The control is below the toolbar on the original panel. A timeout or the loss
of the waiter leaves the person in control. Keep the panel open to preserve
the session. If the control is absent on a mirror, check the device role and
the versions of all three components. Use the local panel if available.

If the handoff times out, call `browser_panel` once. If `handoff_pending` is
still true, call blocking `browser_handoff` again
with `resume_request_id` from the timeout and the default timeout. This resumes
that request without undoing a concurrent Done click; it renews an expired lease
only if the recorded owner and request still match. Keep waiting in this turn.
If handoff completed,
or the call returns `handoff_pending: false`, take a fresh snapshot and resume
the task without requiring another chat message. If you stopped waiting and
nobody watches or steers the panel (`browser_panel` reports
`handoff_pending: true`, no `mirror` field, and `user_active: false`), call
`browser_handoff` with `cancel: true` (and optional `resume_request_id`) to end
the abandoned handoff while keeping the panel, its browser session, and
ownership; cancellation is refused with `handoff_active` while any mirrored
device watches the panel or `user_active` is true, and records a
`handoff_cancelled` audit entry when it clears a pending request. Stop on explicit cancellation,
panel closure, lost ownership, or an unrecoverable connection failure and report
the actual condition. Do not poll `browser_list` for hand-back.

Use `browser_audit` to review the
redacted ordered action history or to verify a specific action id. The default
page is the newest matching records (`limit` 1-500, default 100). To iterate
every retained record, call with `from_start: true` and reuse `next_event_id`
as `after_event_id` until `has_more` is false. Treat `cursor_lost`,
`malformed_records`, and `older_records_dropped` as explicit loss.


For remote devices, set `orientation: portrait` or `orientation: landscape` on
a configured target, or supply `orientation` with `target` in `browser_create`
for a session-only override. Configured and catalog targets use the same option.
An explicit configured or per-call orientation requires matching measured geometry
on the first committed document before readiness. A pending, failed or unmeasurable
first page is rejected with a typed orientation error and exact-session release
attempt; default creates without an explicit orientation keep the pending contract
above.
Check `orientation_support` (`supported`, `unsupported`, or `unverified`) and
`remote_orientation`, then call `browser_orientation` with `panel_id` and
`orientation` to rotate a supported session. The tool waits for the device and
measured page geometry and returns requested/applied orientation and CSS viewport
dimensions. Reacquire refs after rotation. An unsupported endpoint returns
`orientation_unsupported`; an ignored start request returns
`remote_orientation_mismatch` after Horizon attempts release. Inspect uncertain
release before creating again, and inspect the page before retrying a runtime
timeout because the device may already have rotated. Remote resize remains
`remote_viewport_fixed`; orientation does not emulate arbitrary dimensions.

For a configured BrowserStack target that must reach a service on this computer
or private network, the user configures `local: true` (and optional
`local_identifier: "<id>"`, 1–128 printable non-whitespace ASCII characters) on
the target profile and starts `BrowserStackLocal` externally. Select that
configured `target` by name in `browser_create`; agents never pass tunnel flags
or raw `bstack:options.local` / `localIdentifier` capabilities, and Horizon
never spawns or manages `BrowserStackLocal`.

For responsive layouts, inspect the panel's `resize` capability, then call
`browser_resize` with `panel_id`, `width` and `height` (320-8000 CSS pixels per
axis). Chromium and local Firefox support this; Safari returns
`viewport_unsupported` and remote devices return `remote_viewport_fixed`.
The result contains `requested` and browser-measured `applied` width/height.
The pin survives host layout, visibility changes and navigation in that live
session; the canvas panel letterboxes it. Call `browser_resize` with
`reset: true` and no dimensions to resume the latest host panel size; its
`requested` is null and `applied` is measured too. Session replacement/restart
clears the pin. A timeout/failure may follow a backend mutation: inspect the
page or retry rather than assuming no change. `browser_video` max_width and
codec alignment affect encoding only. Reacquire semantic refs after resizing.

For a zoom or reflow check (for example "zoom to 200 percent, nothing
clipped"), inspect the panel's `zoom` capability, then call `browser_zoom` with
`panel_id` and `percent` (25-500), or `reset: true` for 100. Local Chromium and
Firefox support it; Safari and remote sessions return `unsupported_backend`.
The panel's toolbar zoom selector and body zoom gestures control this same page
zoom, so UI zoom and `browser_zoom` never stack.
The page lays out in a CSS viewport of the panel size, or the `browser_resize`
pin, divided by the zoom, and the panel magnifies the frame, as a browser zoom
level does; `devicePixelRatio` does not change, so resolution media queries and
`srcset` do not follow the zoom. The result gives `requested_percent`,
`applied_percent` and the measured `css_viewport`. Resize and zoom combine: pin
1280x800 and zoom 400 for a 320 CSS pixel reflow check; `browser_resize` then
reports `zoom_percent`. A zoom whose CSS viewport would exceed 8000 pixels per
axis is refused with `invalid_input`; if the panel grows later, the zoomed
viewport stops at 8000 pixels on that axis. The zoom survives navigation until reset
or session replacement. Judge clipping from `browser_screenshot` and from
`document.documentElement.scrollWidth` against its `clientWidth`.

`browser_remote_allocations` operations are `list` and `reconcile`.
For pending remote allocations without a panel or capacity retained after a
remote panel disappears, use `browser_remote_allocations` with
`operation: list`, then `operation: reconcile` and one returned `reference`.
`pending` means the local driver is still waiting for a provider response and
no panel is available to close; `in_use` means a live panel exists to close
first. Reconciliation checks only the exact retired allocation at its original
provider. Active, pending, unidentified, or uncertain sessions retain their
holds. Repeated reconciliation is safe; never infer release from an empty panel
list, a timer, or account-wide session counts. The user can also reconcile in
Settings > Browsers.

## Provider discovery and usage

A home web test grant uses the `horizon-web-tests` profile on the
test computer. **Until restart** leaves only the public profile after
restart. For **Until disconnected**, the owner must select a saved pair
on the home and choose **Keep access after restart** in **Home → Connections**.
After a rotation, the owner must approve the pair again. Check access
before using it. When there are no configured web targets, query
`browser_provider_devices` for `horizon-web-tests` on the same host and use
the catalog entry with the person's approval. An app grant is separate.
If `browser_provider_usage` or `browser_provider_devices` cannot read a
credential, check the store, slot or variable in the error. A separate
BrowserStack profile can fail while **Connections** shows an active web
grant. In that case the error names `horizon-web-tests`. Query that profile
for the managed account. The two profiles keep their own bindings.

Call `browser_provider_devices` with a configured provider and optional search
words. Read at most 50 returned combinations per page, then use `next_offset`
for another page. Pass the returned target reference to `browser_create` with
`backend` omitted. A catalog entry proves neither entitlement nor capacity.
Call `browser_provider_usage` without a provider for all profiles, or with a
configured provider name. Read sample time, running/allowed counts, queues, and
per-profile errors. Profiles use their own credential bindings; names alone do
not provide isolation. Usage does not reserve a device. Never pass credentials
or raw provider capabilities.

`browser_credentials` operations are `status` and `unlock`.
Use `browser_credentials` (or the matching CLI `horizon browser-credentials status`
and `horizon browser-credentials unlock`) when a remote browser target uses the
OS credential store:
- `status` (optional `provider`) inspects live OS-store lock state (`opening`,
  `available`, `locked`, or `unavailable`), `locked_collection` (for example
  `login` on GNOME Keyring), `can_unlock`, `unlock_in_progress`, and
  per-provider reference readiness (`present`, `missing`, `locked`,
  `store_unavailable`, or `checking`) without allocating or prompting. On Linux,
  Horizon watches `NameOwnerChanged` on `org.freedesktop.secrets` so `status`
  reflects a relocked store after a Secret Service daemon restart without an
  allocation attempt.
- `unlock` (optional `timeout_millis`, 5000–300000 ms, default 120000) asks the
  person to unlock the locked Secret Service collection on one D-Bus
  connection (`Unlock` + `Prompt`), coalescing concurrent prompts and refreshing
  readiness on completion. The person can also click **Unlock credential store**
  in **Settings > Browsers**. Refusal codes are `unlock_dismissed`,
  `unlock_timeout`, `unlock_unsupported` (for example on macOS),
  `store_unavailable`, `provider_unknown`, `config_invalid`, `host_timeout`, and
  `ambiguous_host`. Never ask for or pass passwords or secret values.

Outside Horizon, `horizon-browser mcp --standalone --config <host-file>` serves
the same tools for the remote targets of a host file. It starts no local
browser, so `browser_create` needs a `target`. Close each session when the task
ends; the host also releases every session when the MCP client disconnects.

A profile host (`horizon-browser host --config <host-file>`) keeps named,
persistent browser profiles on its computer for `horizon-browser mcp --connect`
clients. There, `browser_create` needs a profile name as `target` and takes no
`backend`; `browser_duplicate` opens your page again in the same profile. As for
any target, a second `browser_create` needs `allow_additional: true`. The pages
of one profile share its cookies and sign-ins with every agent of the host, but
`browser_list` shows only your own pages. One agent holds at most 4 pages, and a
page with no action for 60 minutes closes. Close each page when the task ends;
the profile and its sign-ins stay. `browser_screenshot` returns the path of a
private PNG on the host's computer; a client started with
`mcp --connect --inline-screenshots` also gets the PNG as an image block. A
screenshot counts as an action of the page.

A host file names the egress of a Chromium profile in the `egress` block of that
profile, `egress: {proxy: socks5://host:port}`, and the engine starts that
profile's Chromium behind the proxy. A navigation of such a profile answers
`egress_unreachable` when the proxy does not answer, with the proxy in the text,
so a page that never loads is not reported as a slow page. A profile with `egress` holds no argument
that selects or bypasses a proxy (`--proxy-server`, `--no-proxy-server`,
`--proxy-pac-url`, `--proxy-auto-detect`, `--proxy-bypass-list`), and an egress
address holds no credential. A Firefox
profile states its proxy in `firefox_prefs`.

A profile host on another computer is reachable over SSH. Horizon writes the
`browser_host` entry with the SSH target, or you start the bridge yourself:

```bash
horizon-browser mcp --connect --inline-screenshots --remote <ssh-target>
```

The bridge runs `ssh -T <ssh-target> horizon-browser mcp --connect
--inline-screenshots` and forwards the MCP lines of both directions unchanged.
A refusal of the transport carries the words of `ssh`, so a name that does not
resolve, or a connection that is refused, states that reason.
The pages, the profiles and the cookies stay on that machine. Your actor
identity crosses, so the host stamps each page for you, and the host instance
comes from the `profile-host.json` of that machine.

- The bridge refuses with `remote browser host <target> is not running` when no
  host runs on the runtime root of that machine. It takes no profile and refuses
  none: name a profile of the host as the `browser_create` target, and the host
  itself refuses a profile that its host file does not name with
  `target_unknown`.
- For `set_files` and `drop_files`, the bridge stages each local path on the
  remote machine under `<remote root>/browser-staging/call-<id>/` and forwards
  the remote path, so the page reads a copy. Only a file under the work root or a
  permitted attachment root is staged, at most 512 MiB in one call. The copy
  exists on that machine for the duration of the call, and the bridge removes it
  when the answer arrives.
- A `browser_video` or `browser_network` result carries its bytes as an MCP
  resource block up to 8 MiB. A larger capture stays a path on the remote
  machine, which you cannot open from here, and its answer states
  `inline_withheld: true` with a text block that names the bound and the path.
- `HORIZON_BROWSER_REMOTE_ROOT` names another runtime root on that machine, and
  `HORIZON_BROWSER_REMOTE_EXECUTABLE` names another `horizon-browser` program.
  The SSH target must answer without a prompt.

## Actions, attachments, and screenshots

`browser_act` operations are `click`, `fill`, `press`, `scroll`, `reload`, `back`,
`forward`, `set_files`, and `drop_files`. A click accepts `count: 1..3`, including
a trusted double-click with 2. Use a fresh ref or selector and examine the visible
result.

A click also takes a point with `x` and `y` in CSS pixels of the page, and then
takes no ref and no selector. Use the point when the page has no element to name:
a canvas, a map, a video control or a picture. A point outside the page viewport
is refused with `invalid_input`, and the message names the point and the size of
the viewport. A point click is one trusted press and release for each click.

On a page that a browser host on another machine serves, an unmodified left
click of the person in the panel crosses as one click at its point — except on
a visible `<input type="file">`, which is intercepted to open Horizon's local
file chooser modal instead of sending `browser_act` `click`. The panel toolbar
also offers an **Upload** button that queries `input[type=file]` (including
hidden/styled inputs) and opens the same local file chooser modal. Confirmed
files (regular files only, up to 32 files and 512 MiB per file and total,
respecting `multiple` and non-truncated `accept` policies) are streamed over
SSH into a private `0700` staging directory under the remote runtime root,
attached with `browser_act` `set_files`, and removed immediately after the call
completes. Dropping files directly onto the page (`DropFiles`) remains refused
with `remote_host_command_unsupported`. A drag does not cross: the release of a
drag clicks where the pointer let go, and a release outside the page clicks
nothing. A double click of the person crosses as two single clicks, a modified
left click is refused with `remote_host_modified_click_unsupported`, and a
click of another mouse button is refused with `remote_host_button_unsupported`.
A page that needs a drag, a modified click, a right click or a real double
click needs the display of that machine in a device panel.

For keyboard checks, `press` sends trusted key presses to the element that has
focus: `key` is a named key (`Tab`, `Enter`, `Escape`, `Space`, `Backspace`,
`Delete`, `Home`, `End`, `PageUp`, `PageDown`, arrows such as `ArrowDown`,
`F1`..`F12`) or one printable US-layout character, optionally with `Shift`,
`Control`, `Alt` or `Meta` (`Shift+Tab`, `Control+a`), and `count: 1..100`
repeats it. It takes no ref or selector: click or fill a field first to move
focus there. Local Chromium uses CDP key events, local Firefox WebDriver BiDi
actions, and Safari and remote targets classic WebDriver actions; a real mobile
device may ignore focus keys such as `Tab`. Audit records name non-printable
keys and record printable ones and `Space` only as `printable`; use `fill` for
text. After
the presses, read `document.activeElement` (and `:focus-visible`) with
`browser_evaluate` or take a `browser_screenshot` to judge focus order and the
focus ring.

For `set_files`, target the actual `input[type=file]`, even when hidden.
Use its `file_input` metadata for accept and multiple-file policy.
For `drop_files`, target a visible drop element on local Chromium or Firefox.
Supply 1..32 absolute regular-file paths under the configured agent work root
or an explicitly permitted attachment root. These paths are on the server host.
Do not widen roots or upload private files without task authorization.
Read attached names and sizes for `set_files`, then examine page acceptance.
A dispatched drop does not prove that an application accepted the files.

`browser_screenshot` returns retained viewport pixels as a private PNG path and
original dimensions. It requires a ready panel and a live supporting Horizon
host or profile host. It takes no fresh navigation or full-page capture. Optional
`copy_to_clipboard` defaults false; `clipboard_requested` proves host dispatch,
not OS acknowledgement. Capture claims ownership and refuses another live owner,
human steering, or pending handoff. It changes no focus, visibility, or canvas.
Copy needed evidence before panel close or host exit; only eight exports remain.

`browser_profile` operations are `list`, `clear`, and `delete`.
Use `browser_profile` to inspect, clear, or permanently remove the stored
session state (cookies, site storage, caches, and sign-ins) of local Horizon
browser profiles under `<horizon_home>/browser-profiles`. Local direct Chromium
and Firefox panels share the persistent `default` profile across workspaces and
sessions. Closing browser panels or deleting a saved Horizon session preserves
`default`, while ephemeral isolated or routed profiles delete when their last
panel closes; only explicit `browser_profile` `clear` or `delete` removes
`default` state.
- `list` reports each local profile's `profile_id`, detected `backends`,
  `active` flag, `has_session_state`, and `size_bytes`.
- `clear` removes cookies, site storage, caches, and sign-in state inside one
  profile (`profile_id`, optional `backend`: `chromium`, `firefox`, or `safari`;
  omit `backend` to clear all engines) while keeping the empty private profile
  directory intact.
- `delete` permanently removes the entire profile directory and all of its
  state.
When a single live Horizon host runs in this Horizon home (or you run inside a
Horizon panel), requests route to the live host (`live_host_notified: true`).
While any open browser panel or in-flight persistent-profile browser teardown
still holds a profile, `list` reports `active: true` and `clear` or `delete`
refuses with `profile_in_use`; close all panels using that profile first with
`browser_close` and wait for teardown to settle. When zero Horizon hosts run, all three operations run
directly against the profile root (`live_host_notified: false`). When multiple
Horizon windows run for an external caller, `clear` and `delete` refuse with
`ambiguous_host` while `list` still runs. Symlinks and invalid identifiers are
refused with typed codes (`symlink_refused`, `invalid_input`,
`profile_not_found`).

## Network routes

Use a network route when a site is region-locked or blocks the network of this
machine (for example a cloud provider's addresses): the panel then sends its
traffic through a proxy that the person configured. Existing panels keep their routes. The person names the routes in the Horizon settings (`browser_routes`,
for example `fintermac` = `socks5://127.0.0.1:1080`); agents see and pass the
names only, never a proxy address. The person edits the routes in Settings,
Browsers, `Browser network routes`, and picks the route of a panel in its
toolbar (next to the engine picker) or in the `Network route` item of its panel
menu; `browser_list` shows a route that the person picked too.

`browser_route` operations are `list` and `set`.
- `list` returns each configured route's `name` and proxy `kind` (`socks5`,
  `http` or `https`). Check `default_route` for the name or `direct`. An older
  host omits the field and starts new panels on the direct network.
- `set` with `panel_id` and `route` (a configured name, or `direct`) restarts a
  local Chromium or Firefox panel behind that route. The old browser stops
  before the replacement starts, and the page reloads at the same URL, so
  reacquire refs. When a `default` panel switches onto a network route, Horizon
  stops its old tab/driver first and detaches only that panel into an isolated
  routed profile so sibling direct `default` panels stay untouched. `set` answers when the replacement is ready and you own the
  panel, so the next action can follow at once. `restarted: false` means the
  panel already had that route. A restart that does not finish answers
  `restart_failed` or `restart_timeout` with the route that the panel now has;
  call `browser_panel` before you continue.

For a new local panel, omit `route` in `browser_create` to use **Default route**
from the settings of that host. Use `route: "direct"` for a direct connection
only when the task calls for it. A named default must work with the selected
engine. A duplicate keeps the source route. A remote target uses its provider.
The person can change the default in **Browsers** or **Browser routes** on a
connected home. The tools change individual panels only.
A CLI plan on an existing panel keeps its route.

Prefer `browser_create` with `route: "<name>"` when you open a panel for a
routed site: it automatically opens in an isolated panel profile behind that
proxy instead of sharing `default`, and the first request already goes through
the proxy. `browser_list`
and `browser_panel` report a routed panel's `route`; a panel without `route` is
direct. A SOCKS5 route also resolves page host names at the proxy, so no name
lookup leaves this machine around it; Chromium and Firefox also keep WebRTC
traffic behind the proxy. A route never falls back to the direct network: a
proxy that does not answer makes navigation fail with `egress_unreachable`;
report that to the person instead of switching the panel to `direct`.

Refusals carry a code: `unknown_route` (the message lists the configured
names), `invalid_route`, `unsupported_backend` (Safari, a remote `target`, a
page of a browser host, or a Firefox panel with an `https://` proxy),
`shared_profile` (a non-default duplicated panel shares its browser with
sibling panels, which keep that browser's route), `panel_outside_workspace`, `owned_by_other_agent`,
`user_active` and `teach_mode`. `browser_duplicate` keeps the source panel's
route.

On a Device Sync home, `browser_list` and `browser_panel` report `mirror` on
each panel that an away device watches now. `mirror` carries `watchers`,
`picture_format` (`H.264` or `JPEG`), and, for JPEG, `reason` in plain words.
No `mirror` means that no away device watches the panel. The field is read-only
and can be up to one second old. It appears on the home side only (a mirrored
panel on an away device is not in `browser_list`).

Native VNC Device panels use `horizon-device`; Apple TV casting uses `horizon-cast`.
