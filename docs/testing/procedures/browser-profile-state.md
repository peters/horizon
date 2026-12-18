---
procedure: browser-profile-state
feature: Shared persistent default browser profile, isolated browser panels, and browser_profile MCP session-state control
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Browser profile session-state test procedure

## 1. Purpose

This procedure makes sure that local direct browser panels share the persistent
`default` profile across workspaces and restarts, that isolated panels stay
separate and delete on close, and that the `browser_profile` MCP tool lists,
clears, and deletes local browser profiles while it refuses active profiles or
symlinks.

## 2. Applicability

- Candidate: a source build or release build with the `browser_profile` MCP
  tool.
- Platforms: Linux and macOS.
- This procedure does not test: remote browser hosts on other machines.

## 3. Safety

> **CAUTION:** USE ONLY A PRIVATE `HORIZON_HOME` AND SYNTHETIC PROFILE DATA.
> Do not run `clear` or `delete` against your personal `~/.horizon` profile
> directory.

## 4. Equipment and preconditions

- A frozen candidate and its SHA-256.
- A private temporary directory exported as `HORIZON_HOME` with mode `0700`.
- A local HTTP fixture page on `127.0.0.1` that sets and reads a persistent
  cookie and a `localStorage` item (for tasks 6.5 to 6.8).
- No running Horizon window in that private `HORIZON_HOME` before setup.

## 5. Setup

1. Create two synthetic profile folders under `<HORIZON_HOME>/browser-profiles/`
   using `safe_local_id` encoding (`%70616e656c2d31` for `panel-1`) and a
   literal `profile-demo` folder, each containing `chromium/Default/Cookies`
   and `firefox/cookies.sqlite`.

   Result: Both profile directories exist with synthetic cookie files.

## 6. Tasks

### 6.1 LIST — Inspect local browser profiles offline

1. Call `browser_profile` with `operation: "list"` on
   `<candidate> --browser-mcp` with the private `HORIZON_HOME`.

   Result: The tool returns `ok: true`, `live_host_notified: false`, and two
   profile entries (`panel-1` and `profile-demo`) with `active: false`,
   `has_session_state: true`, `backends: ["chromium", "firefox"]`, and
   `size_bytes > 0`.

### 6.2 CLEAR — Clear one backend and then all state of a profile

1. Call `browser_profile` with `operation: "clear"`, `profile_id: "panel-1"`,
   and `backend: "chromium"`.

   Result: The tool returns `ok: true`, `cleared_entries: 1`, and
   `removed_bytes > 0`. The `chromium` directory is gone, `firefox/cookies.sqlite`
   still exists, and the `panel-1` profile directory stays present with mode
   `0700`.

2. Call `browser_profile` with `operation: "clear"` and `profile_id: "panel-1"`
   (omitting `backend`).

   Result: The tool returns `ok: true`, `cleared_entries: 1`, and the `panel-1`
   directory is now empty while still present on disk.

### 6.3 DELETE — Remove a profile directory permanently

1. Call `browser_profile` with `operation: "delete"` and
   `profile_id: "profile-demo"`.

   Result: The tool returns `ok: true` and `removed_bytes > 0`, and
   `<HORIZON_HOME>/browser-profiles/profile-demo` no longer exists.

2. Call `browser_profile` with `operation: "delete"` and
   `profile_id: "profile-demo"` a second time.

   Result: The tool returns `ok: false` with `code: "profile_not_found"`.

### 6.4 SAFETY — Refuse active profiles, symlinks, and traversal

1. Start the candidate with the private `HORIZON_HOME`, open a local browser
   panel, and call `browser_profile` with `operation: "list"`.

   Result: The tool returns `ok: true`, `live_host_notified: true`, and the
   open panel's profile reports `active: true`.

2. Call `browser_profile` with `operation: "clear"` for that active profile.

   Result: The tool returns `ok: false` with `code: "profile_in_use"`, and the
   profile files stay untouched.

3. Close the browser panel with `browser_close` and call `browser_profile` with
   `operation: "delete"` for that profile.

   Result: The tool returns `ok: true`, `live_host_notified: true`, and the
   profile directory is removed.

4. Create a symbolic link inside `<HORIZON_HOME>/browser-profiles/` pointing to
   an outside directory, and call `browser_profile` with `operation: "delete"`
   for that link's profile id.

   Result: The tool returns `ok: false` with `code: "symlink_refused"`, and the
   outside directory stays untouched.

### 6.5 SHARED — Share cookies and storage across workspaces in default

1. Start the candidate with the private `HORIZON_HOME`.

   Result: The candidate window opens on an empty board.

2. Create two workspaces named `Alpha` and `Beta`.

   Result: Both workspaces appear on the board.

3. Open a local browser panel in `Alpha` on the HTTP fixture URL.

   Result: The panel loads the HTTP fixture page in the `default` profile.

4. Set a persistent cookie and a `localStorage` item on that page.

   Result: The page reads back both stored values in `Alpha`.

5. Open a local browser panel in `Beta` on the same HTTP fixture URL.

   Result: The panel in `Beta` reads the same cookie and `localStorage` item
   without a second sign-in.

### 6.6 PERSIST — Keep default profile cookies and storage after all panels close

1. Close every open `default` browser panel in `Alpha` and `Beta`.

   Result: No browser panel stays open on the board, and
   `<HORIZON_HOME>/browser-profiles/` keeps the `default` directory.

2. Wait until `browser_profile` with `operation: "list"` reports
   `active: false` for `default`.

   Result: Browser teardown finishes cleanly.

3. Open a new local browser panel on the same HTTP fixture URL.

   Result: The new panel reads the saved cookie and `localStorage` item from
   `default`.

### 6.7 ISOLATED — Open an isolated browser panel and remove its state on close

1. Call `browser_create` with `isolated: true`, `allow_additional: true`, and
   the HTTP fixture URL.

   Result: The isolated panel opens logged out without the `default` cookie or
   `localStorage` item.

2. Set a separate cookie on the isolated panel page.

   Result: The isolated panel stores its own cookie while the `default` panel
   keeps its original cookie.

3. Call `browser_profile` with `operation: "list"`.

   Result: `list` reports an active profile entry for the isolated panel
   separate from `default`.

4. Close the isolated panel with `browser_close`.

   Result: The isolated panel leaves `browser_list`.

5. Call `browser_profile` with `operation: "list"`.

   Result: The isolated profile entry disappears from `list`, while `default`
   stays present.

6. Open the panel picker in the UI and click **New isolated browser**.

   Result: A new isolated browser panel opens on the board.

7. Navigate that UI isolated panel to the HTTP fixture URL.

   Result: The page loads logged out without the `default` cookie or
   `localStorage` item.

8. Close that UI isolated panel and call `browser_profile` with
   `operation: "list"`.

   Result: Its ephemeral profile folder disappears, while `default` stays
   intact.

### 6.8 DEFAULT-RESET — Refuse default clear or delete while active, then reset after close

1. Open a second local `default` browser panel so two `default` panels are open.

   Result: Two `default` browser panels run on the board.

2. Call `browser_profile` with `operation: "clear"` and
   `profile_id: "default"`.

   Result: The tool returns `ok: false` with `code: "profile_in_use"`, and
   `default` cookies stay untouched.

3. Close one `default` browser panel while the second `default` panel stays
   open.

   Result: One `default` panel remains active.

4. Call `browser_profile` with `operation: "delete"` and
   `profile_id: "default"`.

   Result: The tool returns `ok: false` with `code: "profile_in_use"`.

5. Close the last open `default` browser panel.

   Result: Browser teardown starts, and `browser_profile` with
   `operation: "list"` reports `active: false` for `default` once teardown
   ends.

6. Call `browser_profile` with `operation: "clear"` and
   `profile_id: "default"`.

   Result: The tool returns `ok: true` with `removed_bytes > 0`, and the
   `default` directory stays empty on disk.

7. Call `browser_profile` with `operation: "delete"` and
   `profile_id: "default"`.

   Result: The tool returns `ok: true`, and the `default` directory no longer
   exists.
