---
applyTo: "crates/horizon-core/src/browser/manifest/profile.rs,crates/horizon-core/src/browser/manifest/profile/**,crates/horizon-ui/src/app/browser_profile_requests.rs"
---

# Trust boundary of browser profile session-state control

Horizon lets a person or an agent inspect, clear, and delete the stored session
state (cookies, site storage, caches, and sign-ins) of local browser profiles
through the public `browser_profile` MCP tool. Local direct Chromium and
Firefox panels share one persistent `default` profile under `<profile_root>`
unless a panel sets `isolated: true` or uses a network route. Panel close and
saved Horizon session deletion preserve `default`, so only explicit
`browser_profile` `clear` or `delete` removes its state. This boundary covers
the profile root under `<horizon_home>/browser-profiles/` (or a configured
`browser.profile_root`), the `browser_profile` IPC queue under
`<runtime-root>/runtime/browser-profile-requests/`, and the host worker that
applies profile requests without file I/O on the UI thread.

## What is untrusted

1. Every input to the public `browser_profile` MCP tool (`operation`,
   `profile_id`, `backend`) and every file under
   `<runtime-root>/runtime/browser-profile-requests/`.
2. Directory entries, file types, symbolic links, and sizes inside the browser
   profile root `<profile_root>`.

## What the code guarantees

1. **Identifier validation and confinement inside `<profile_root>`.**
   `validate_profile_id` requires a non-empty string of at most 256 bytes with
   no control characters. Profile lookup resolves `safe_local_id(profile_id)`
   first (pure `%`-hex encoding, one path component, no path separators or
   `..`). A literal fallback directory name is accepted only when it begins
   with `profile-`, is at most 128 bytes, contains only ASCII alphanumeric
   characters plus `-`, `_`, and `.`, and contains no `..`. Arbitrary paths
   cannot escape `<profile_root>`.
2. **No symbolic link traversal.** `list_profiles`, `clear_profile_state`, and
   `delete_profile` examine `<profile_root>`, the target profile directory, and
   each engine subdirectory with `symlink_metadata`. A symbolic link at
   `<profile_root>`, at a profile directory, or at an explicit engine
   subdirectory is refused with `symlink_refused` before any file is removed.
   Size measurement uses `symlink_metadata` with bounded depth (`32`) and
   bounded entry count (`100_000`) and never follows symbolic links.
3. **Active-profile, cross-process advisory lock, and multi-host refusal.** When
   a single live Horizon host runs (or the caller runs inside a Horizon panel),
   requests route through the private host queue (`0700` directory, `0600`
   atomic files, `O_NOFOLLOW` reads bounded to `128 KiB`, exclusive queue lock).
   The live host collects all browser profile directories held by open or
   disconnected browser panels on the board and checks
   `board.has_pending_browser_cleanup()`. `list_profiles`,
   `clear_profile_state`, and `delete_profile` also check
   `shared_session::is_profile_dir_closing` for in-flight persistent-profile
   browser shutdowns and probe/lock the cross-process advisory lock files
   `<profile_root>/.<safe_local_id(profile_id)>-<engine>.lock` (`O_NOFOLLOW`,
   never creating lock files during `browser_profile` operations). Active and
   closing persistent profiles are therefore protected across multiple Horizon
   processes even when `browser_profile` runs with `live_host_notified: false`
   or through another Horizon window. While a panel holds a profile, a
   persistent-profile shutdown is in flight, or another Horizon process holds
   its advisory lock, `list` reports `active: true` and `clear` or `delete`
   refuses with `profile_in_use`. When multiple Horizon windows run for an
   external caller, `clear` and `delete` also refuse with `ambiguous_host`.
4. **Persistent `default` profile preservation.** Panel closure
   (`close_permanently`) and saved Horizon session deletion
   (`remove_browser_profiles`) never remove the persistent `default` directory
   under `<profile_root>`. Ephemeral per-panel profiles still delete when their
   last panel closes or when their saved session deletes.
5. **Private IPC files.** Queue files require `uid == geteuid()` and
   `mode & 0o077 == 0` on Unix, reject oversized payloads above
   `MAX_PROFILE_IPC_BYTES`, and check `actor` and `host_instance` identity on
   cancellation and result consumption.

## What the code does not guarantee

1. **External non-Horizon browser processes.** Horizon's own persistent
   profiles are protected across Horizon processes by the advisory `.lock`
   files even when `live_host_notified: false`, but `clear` and `delete` cannot
   detect an independent browser process launched outside Horizon against the
   same directory.
2. **Remote browser hosts.** This tool manages local browser profile
   directories only. Remote browser hosts on other machines manage their own
   profile storage.
3. **Filesystem ACLs or concurrent root modification.** On Unix, mode bits and
   ownership checks do not inspect extended ACLs and do not defend against a
   privileged local attacker modifying files concurrently.
