# Repository clone engine boundary

`horizon_core::repo_clone` parses clone sources, checks clone destinations,
lists the person's GitHub repositories through `gh`, filters them locally, and
clones a repository on a worker thread. The module runs no blocking work on the
UI thread.

## Untrusted input

- Text that a person types or pastes as a clone source or local filter query.
  It can contain flags, shell syntax, control characters, credentials, or
  disallowed transports.
- Standard output and standard error from `gh`. A repository name, description,
  timestamp, or URL field can be malformed, overlong, or hostile.
- Standard error from `git`. It can contain terminal escape sequences, control
  characters, overlong lines, or a URL with credentials.
- The destination path and existing entries at that path. A destination can be
  a link, a file, a folder inside `.git`, or an existing repository.
- Git configuration in an existing destination (`.git/config`). It can be a
  link, a pipe, a device, huge, or malformed.

## What the engine guarantees

- **Allowed transports only.** Source parsing accepts only `https` and `ssh`
  transports (`https://host/owner/repo`, `ssh://git@host/owner/repo`,
  `git@host:owner/repo`), pasted `git clone <url>` and `gh repo clone <target>`
  commands, and `owner/repo` shorthand only when the caller enables it.
- **No secrets or unsafe forms in parsed sources.** Parsing refuses any URL
  with a password or token, any text that starts with `-`, any control
  character, `ext::`, `file:`, `fd::`, `..`, and empty segments. Host, owner,
  and repository names pass strict character and length rules
  (`MAX_SOURCE_INPUT_LEN = 512`, `MAX_HOST_LEN = 253`, `MAX_OWNER_LEN = 100`,
  `MAX_REPO_LEN = 100`). The clone URL is rebuilt from the validated parts and
  never taken from raw input or `gh` JSON.
- **Destination safety.** `check_destination` requires an absolute path with a
  plain folder name, no `.git` path component in any letter case, and a parent that exists or
  that the job can create: at most `MAX_NEW_PARENT_FOLDERS` (8) missing folders below the
  nearest existing ancestor, which must be a directory. Existing symlinks and non-directories are reported as
  `Occupied`. Reading `.git/config` checks that both `.git` and `.git/config`
  are non-symlink directory and regular file entries, stops at 256 KiB, and
  validates the `[remote "origin"]` URL through `parse_clone_source`.
- **No tokens or HTTP calls in Horizon.** Repository listing uses the `gh`
  program that the person already signed in to. Horizon reads, stores, and logs
  no token, and makes no HTTP request.
- **Bounded `gh` runs and local filtering.** `gh auth status` probes and
  `gh api --method GET user/repos` calls run on a worker thread with separate
  command arguments and no shell. Listing requests pages 1 to 3 with
  `per_page=100`, `sort=pushed`, and
  `affiliation=owner,collaborator,organization_member`, stops early on a short
  page, and caps total rows at 300. Each `gh` call has a time limit (10 s by
  default) and a stdout cap (4 MiB per page by default). A timeout, an output
  overflow, or a dropped `RepoList` handle kills the child process group.
  Filtering runs locally in `match_repos` so keystrokes start no process.
- **Validated `gh` rows.** JSON output parses into strict structs. Each
  `full_name` passes the same owner and repository validation as source
  parsing. Rows that fail drop. Descriptions and timestamps have control
  characters stripped and lengths capped.
- **Non-interactive clones and non-blocking drop.** `CloneJob` runs on a worker
  thread in its own process group with null standard input and prompt-disabling
  environment variables (`GIT_TERMINAL_PROMPT=0`, `GIT_ASKPASS=""`,
  `SSH_ASKPASS=""`, `SSH_ASKPASS_REQUIRE=never`, `GCM_INTERACTIVE=never`). The job
  sets `GIT_SSH_COMMAND="ssh -o BatchMode=yes"` only when the person chose no
  SSH command: `GIT_SSH_COMMAND` and `GIT_SSH` are not set, and
  `git config --get core.sshCommand` reports no value. If the person chose an
  SSH command, the job does not change it, and a prompt from that command shows
  as a stalled clone that the person can cancel.
  `cancel()` and `Drop` only set the cancellation flag and detach so the UI
  thread never blocks; the worker thread kills the process group, waits for it,
  removes any destination folder created by this job, and sends
  `CloneEvent::Failed(CloneError::Cancelled)` as its last event.
  `cancel_and_wait()` is for tests and worker threads only, never the UI thread.
- **Sanitized errors and safe cleanup.** Clone error text has escape sequences
  and control characters stripped, credentialed URLs redacted, and length
  capped. Cancel, drop, and mid-clone failure remove the destination folder
  only when this job created it. The job makes each missing parent folder with
  `create_dir`, the topmost first, and records only the folders that it made.
  Cleanup removes those folders with `remove_dir`, the deepest first, so a
  parent folder that holds another file or is now a link stays. The job makes the folder itself before it
  starts the clone, with a call that fails if the folder exists, so two jobs or
  another process cannot both own one folder. A folder that existed before the
  job is never removed.
- **Stall reporting without an overall clone timeout.** Clones have no total
  time limit. If no output arrives for the stall window (120 s by default), the
  job emits `CloneEvent::Stalled` and keeps running.

## What is not guaranteed

- **Time-of-check to time-of-use changes on disk.** A folder or `.git/config`
  file can change on disk after `check_destination` returns. The clone job
  makes its own check when it starts, and that check is the one that decides.
- **Truth of an existing origin URL.** An existing checkout can record any
  valid `https` or `ssh` origin URL in its `.git/config` file.
- **Safety of cloned repository files.** Horizon does not inspect the files in a
  cloned repository. Git hooks do not run during clone, but the checked-out
  files are untrusted for any tool or person that opens them later.
- **Isolation from the user's own Git and SSH configuration.** The person's
  `~/.gitconfig`, `~/.ssh/config`, credential helpers, and `gh` sign-in apply
  during clone.
- **Truth of `gh` metadata.** A compromised `gh` binary or remote service can
  return false repository names, descriptions, or visibility flags within the
  validation bounds.
- **Coverage of the repository list.** The list covers up to 300 most recently
  pushed repositories where the signed-in account is an owner, collaborator, or
  organization member. A repository that the person can read only through a
  public page is not listed; the person can still paste its URL.
- **Cleanup on application exit.** The clone child runs in its own process
  group and `Drop` detaches the worker thread. Thus the caller that exits the
  process must call `CloneJob::cancel_and_wait_for` first. Horizon does this
  with a limit of 2 seconds. If the cleanup does not finish in that time, or
  if the process is killed, the clone child can continue and a partial folder
  can stay on disk. The next `check_destination` reports that partial folder
  as `Occupied`.

## Picker flow model

`horizon_core::repo_clone::flow` models the GitHub section and the clone step
of the New workspace picker as pure functions and a state machine. It runs no
file system, process or network I/O, with one exception: `suggested_clone_root`
examines a small set of folders below the home folder. The caller runs that
function on a worker thread and gives its result to the model.

The flow model decides these items from inputs that the caller gives it:

- Up to 8 GitHub rows from `match_repos`, with local checkouts of the same
  repository on the same host left out.
- One pasted clone row when the query parses as a clone source, with
  `owner/repo` shorthand permitted only when no local checkout matched.
- The status line of the GitHub section from `GhStatus` and the list result.
- The default clone root from the last clone folder in this run, or else the
  suggested root that the caller got from `suggested_clone_root`.
- The state transitions and display texts of the clone step (`Confirm`,
  `Cloning`, `Done`, `Failed`, `Cancelled`).

Each state transition returns an optional `CloneEffect` value
(`CheckDestination`, `StartClone`, `CancelClone` or `OpenWorkspace`). The
**New workspace** picker in `crates/horizon-ui/src/dir_picker/` now uses the
engine and the flow model for `WorkspaceFolder` and `NewWorkspace` pickers:

- `suggested_clone_root`, the `gh` status probe, and `RepoList` run on worker
  threads when the picker receives its first name query. The app caches the
  list for 5 minutes and refreshes it on reopen after a clone.
- `CheckDestination` runs on a worker thread (debounced when the person edits
  the destination field).
- The destination field reads its text with `resolve_destination_input`: `~`
  and `~/` expand against the home folder, an absolute path stays, and other
  text such as `accesspad` or `team/accesspad` is a path below the folder of
  the suggested destination. On a home, the folder of the destination that the
  home suggested is that folder, and the home folder is used until the
  suggestion arrives.
- `StartClone` starts `CloneJob::start` on a worker thread, polled with
  `try_recv` while the step is in `Cloning`.
- `CancelClone` calls `CloneJob::cancel` without blocking the UI thread.
- During a clone, the person can press `Escape`, click **Cancel**, click the
  backdrop, or close Horizon. Each action cancels the job, and the job removes
  only a folder that it created. `Escape`, **Cancel** and the backdrop do not
  block the UI thread. When Horizon closes, it waits for the cleanup for a
  maximum of 2 seconds (`CloneJob::cancel_and_wait_for`), because the exit
  stops the worker thread that does the cleanup.
- A repository list that loaded is kept for 5 minutes. A list that failed is
  not kept: the picker asks `gh` again the next time it opens.
- `OpenWorkspace` opens the cloned or existing folder as a workspace at once,
  records it in recent folders, and remembers its parent folder as the clone
  root for the run.

### Picker flow model for a clone on a home

`horizon_core::repo_clone::flow::remote` is the same model for a clone that
runs on a home (Device Sync, `repo-clone-v1`). It runs no I/O. Each text from
the home is untrusted. The model gives these guarantees:

- At most 8 repository rows from one reply of the home. A row whose name does
  not parse as `owner/repo` is dropped. A description is shown as one cleaned
  line of at most 200 characters. A local path of a row is kept only when it
  is absolute.
- `~` is shortened and expanded only against the home folder that the home
  reported. The model never reads the `HOME` variable of the local machine.
- The clone step for a home starts in `AwaitingSuggestion` with an empty
  destination. Only the first reply of the home (`RemoteDestinationProbed`
  with `fill_destination`) can set the destination. An edit of the destination
  ends that wait: a later suggestion is dropped, and a later reply applies
  only when its folder is the current destination.
- The states `ExistingOtherRepo` and `Error(String)` block the confirm action,
  as `Occupied` and `Invalid` do.
- `RemoteFailed` moves a running clone to `Failed` with the retry rule that
  the caller gives. The detail text of a failure is kept only for the cause
  `Other`, as one cleaned line of at most 200 characters.
- Each search error, probe error, destination state, refusal and clone error
  from a home maps to one fixed text.

## Remote clones through Device Sync

A home node runs this clone engine on request of an away device with the Full
access role over Device Sync capability `repo-clone-v1` through
`RepoCloneNodeService` (`crates/horizon-core/src/sync/repo_clone_node.rs`). The
home advertises `repo-clone-v1` in its `Hello`, caches one `gh` repository list
for 5 minutes on a worker thread, runs destination probes and pre-start checks
on worker threads, runs up to 2 `CloneJob` instances at one time with
rate-limited progress (at most 4 updates per second per clone), continues a
clone if the away device disconnects, creates the workspace and records the
recent folder through the same path as `CreateWorkspaceAction` on both desktop
and headless homes, cancels a clone on `RepoCloneCancel` and sends `CANCELLED`
after cleanup, and cancels running clones with a 2-second bounded wait when the
home stops. The **New workspace on home** picker
(`crates/horizon-ui/src/dir_picker/home.rs`, `home_clone.rs`, `clone_step.rs`,
`clone_step_driver.rs`) reuses the same clone step view and pure flow model
(`horizon_core::repo_clone::flow::remote`) behind a local/remote driver split
to search repositories on the home, probe and edit destinations, stream
progress, handle disconnect/reconnect probes, and select the created workspace
on the mirrored board. After a reconnect, an `OCCUPIED` reply means that the
clone still runs: the picker shows that and probes again each 3 seconds. When
the clone is complete, **Open existing folder** selects the workspace that the
home made for that folder (found by the folder in the board summary of the
home) and makes a new one only if there is none. A search that a disconnect
interrupted is sent again when the home is available again. The remote driver asks the home for a suggestion one
time only, when the step opens. After that, an empty destination field sends
no probe, shows the invalid text and cannot start a clone, and the reply of an
edit applies to the folder that the person typed. A failed sign-in or a
network failure shows a text that names the home. Read
`docs/review/trust-boundaries/sync-repo-clone.md` for the wire contract and
trust boundary.

`spawn_gh_call` in `crates/horizon-core/src/repo_clone/github.rs` is the one
place that starts `gh` on a worker thread for a list. The repository list and
the pull request list of a home
([Device Sync, section 24](device-sync.md)) both use it, so they find `gh`,
stop it and recognize a missing sign-in in the same way.
