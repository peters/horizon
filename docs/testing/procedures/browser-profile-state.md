---
procedure: browser-profile-state
feature: Typed browser profile session-state list, clear, and delete via browser_profile MCP
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Browser profile session-state test procedure

## 1. Purpose

This procedure makes sure that the `browser_profile` MCP tool lists local
browser profiles, clears cookies and site storage of one profile while keeping
its private directory, deletes a profile directory completely, and refuses to
mutate a profile held by an open browser panel or symlink.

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
