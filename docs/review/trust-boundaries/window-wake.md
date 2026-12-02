---
applyTo: "crates/horizon-core/src/window_wake.rs,crates/horizon-ui/src/app/keep_running.rs,crates/horizon-ui/src/app/device_request_pump.rs,crates/horizon-ui/src/app/headless.rs,crates/horizon-ui/src/app/headless/**,crates/horizon-ui/src/main.rs"
---

# Trust boundary of window wake requests

A second start of `horizon` asks a running Horizon window of the same
`HorizonHome` to show and raise itself when that window keeps running in the
background or holds a live session lease. The second process cannot reach the
running window in memory, so it writes one request file into the home and the
running window reads it. This boundary covers the request, the claim, the answer
and the worker that applies them.

## What is untrusted

Every file in the wake folder of the home, `<home>/runtime/window-wake/`:

- its name, its size, its type, its permissions and its owner;
- every field of the request record (`version`, `verb`, `requested_at_millis`)
  and of the answer record (`version`, `outcome`, `reason`).

Any process of the same user can write into this folder. The folder mode is
`0700` and every file mode is `0600`, so another user of this computer cannot
see or write the folder.

## What the code guarantees

1. **One verb only, with no arguments.** The request record holds `version`
   (`RECORD_VERSION = 1`), `verb` (`VERB_SHOW = "show"`) and
   `requested_at_millis`, with `#[serde(deny_unknown_fields)]`. A record with
   any other version, any other verb, or any extra field is rejected and removed
   without applying anything. No path, command, preset, or arbitrary string
   travels through this channel.
2. **Every request is bounded and fresh.** A record read opens the file with
   `O_NOFOLLOW`, verifies regular-file type, owner (`geteuid()`) and private
   mode (`0600`, no group or other bits) via `fstat`, and stops reading at
   `MAX_RECORD_BYTES` (`4_096` bytes). A request older than `REQUEST_MAX_AGE`
   (`10` seconds) is dropped and removed without an answer. One claim tick takes
   at most `MAX_REQUESTS_PER_TICK` (`4`) requests and deletes excess files.
3. **The channel folder must stay private.** When creating the folder, the code
   uses mode `0700`, verifies via `symlink_metadata` that it is a directory
   owned by the effective user with no group or other bits, and refuses
   (`WindowWakeError::NotPrivate`) otherwise. When reading or pruning, a
   non-private folder is ignored without removing any file.
4. **Atomic writes and exclusive claims.** Requests and answers are written to a
   new `0600` temporary file (`create_new`) and renamed into place. A running
   window claims a request by creating `<uuid>.claim` with `create_new` and mode
   `0600`, so only one window handles a given request.
5. **Bounded wait and lease gating.** A second start submits a request only when
   the home has a live session lease and neither `--ephemeral`, `--new-session`,
   nor `--blank` was passed. It waits at most `CALLER_WAIT` (`5` seconds),
   cleans up its own files, and exits `0` only on `Answer::Shown`. A window
   without a confirmed session lease written on disk by the session writer does
   not hide and does not claim wake requests; if a lease write or heartbeat
   fails, `holds_session_lease` becomes `false` until a later write succeeds. A
   visible window configured with `Quit` answers `Answer::Refused`
   (`KEEP_RUNNING_OFF`) so the caller opens its own window. A headless home
   runner (`crates/horizon-ui/src/app/headless.rs`) owns no window and answers
   `Answer::Refused` (`KEEP_RUNNING_OFF`, or `WINDOW_BUSY` during shutdown or a
   session switch).
6. **No wake directory I/O on the UI thread.** `has_pending` runs on the
   `DeviceRequestBridge` watcher thread and notifies the UI thread with an
   atomic flag; `claim`, `answer` and `prune` run on the background
   `horizon-window-wake` worker thread.

## What the code does not guarantee

- **It does not guarantee that a person started the second process.** Another
  process of the same user can write a valid `show` request, which can at most
  make the existing Horizon window visible and focused.
- **It does not guarantee which window answers when two persistent windows share
  one home.** The first window to create `<uuid>.claim` handles the request.
- **It does not guarantee an answer.** If the running window is suspended or
  exiting, the caller waits `CALLER_WAIT` and then proceeds with normal startup.
- **On macOS, POSIX permission checks do not inspect extended ACLs.**

## Review notes

- Keep the request schema limited to `version`, `verb = "show"`, and
  `requested_at_millis` with `deny_unknown_fields`. Adding any path, command, or
  payload field requires a new trust-boundary review.
- Keep `O_NOFOLLOW`, `fstat` ownership/mode verification, and `MAX_RECORD_BYTES`
  before parsing JSON.
- Do not call `has_pending`, `claim`, `answer`, or `prune` on the UI thread.
