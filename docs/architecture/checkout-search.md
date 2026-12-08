# Checkout search boundary

`horizon_core::dir_search` finds Git checkouts on this computer by folder name
and by `origin` remote name (`spawn_checkout_search`, `checkouts`,
`match_checkouts`), and lists the folders of a typed path (`lookup`,
`spawn_lookup`). The **New workspace** picker uses the checkout search for the
**ON THIS COMPUTER** section; the folder picker and the file chooser use the
typed-path lookup.

## Untrusted input

- Every entry below the home folder: names, links, file types and sizes. A
  folder can be a link, a loop, a mount that hangs, or hold very many entries.
- A checkout's Git metadata: `.git` (folder, file or link), `HEAD`, `commondir`
  and `config`. Any program or a checked-out repository can write them, and they
  can change while Horizon reads them.
- The `origin` address in a checkout's config. It is text to show and to match,
  never a trusted identity.

The home folder is `HOME`, else `USERPROFILE`, the first that is set and not
empty, on every platform. Without one, nothing is searched.

## What the search guarantees

- It runs on a worker thread and starts no process: Git metadata is read from
  files only, so no configured Git program runs.
- It reads at most 50,000 folder entries (`VISITS`), with an entry that fails to
  read counted too, keeps at most 2,000 checkouts (`LIMIT`) and goes at most
  four folders below the home folder (`DEPTH`). Each folder is read one time,
  also when links lead to it again.
- Hidden folders are not searched, and build folders (`SKIP_NAMES`) are not
  searched below. Once a folder is a checkout, the search does not descend into
  it.
- Only regular files are opened, never a pipe or a device. A metadata file is
  read to at most 256 KiB, and a longer one is not used.
- `parse_remote_url` accepts only `https://`, `ssh://` and scp-like
  `git@host:owner/repo(.git)` URLs. Any user, password or token part is dropped
  before anything is kept or shown. Any other scheme or malformed input gives
  `None`.
- On macOS nothing inside the home folders that macOS guards with a privacy
  prompt (`GUARDED`) is opened, also through links: each link is followed one
  step at a time and refused when a step enters a guarded folder. A checkout
  whose repository lies there is listed with nothing read.
  The guarded folders are those of the real home folder, also when a search
  starts in a folder below it.
- At most two searches run at the same time. If a caller drops the search handle
  or sets the cancel flag, the walk stops at the next folder or entry check.
- Incremental batches go out while the walk runs, and a final `Done` event
  reports the deduplicated result and whether `VISITS` or `LIMIT` stopped the
  walk.

## The folders of a typed path

- `dir_search::lookup` and `dir_search::spawn_lookup` list typed paths on a
  worker thread.
- `checkout_in` reads one folder as a checkout. On macOS a guarded folder
  itself, or a link into one, is not read as a checkout. A path typed into a
  guarded folder is looked at there (its `.git` entry only), and a link in it
  that leads into another guarded folder is not followed. A path with a `..`
  part is not read as a checkout on macOS, because `..` after a link leads where
  the link goes.
- `may_look_in` applies the same macOS guard rule to a list of paths.

## What is not guaranteed

- A single `read_dir`, `metadata` or open on a mount that hangs can block that
  worker thread. The cap on simultaneous searches limits the count of blocked
  threads.
- A file swapped for a pipe between its check and its open can still be opened.
- A checkout nested inside another checkout, or a worktree or repository deeper
  than four folders below the home folder, is out of scope and is not found.
- `dir_search::lookup` checks each entry with a call that follows links, and a
  typed path through a link is listed where the link leads. On macOS a link from
  the home folder into a guarded folder can therefore be looked at, though no
  checkout is read there.
- The `origin`, branch and folder names are shown as parsed from local files. A
  checkout can claim any `origin`, so a remote name is never a trusted identity.
- Repositories that keep refs in reftable show `None` for the branch because
  `HEAD` holds the placeholder `.invalid`.
