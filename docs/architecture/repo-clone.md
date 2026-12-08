# Repository clone source, destination, and GitHub list boundary

`horizon_core::repo_clone` parses clone sources, checks clone destinations,
lists the person's GitHub repositories through `gh`, and filters them locally.
Callers run `check_destination` off the UI thread because it reads directory
metadata and `.git/config`. `gh` calls run on a worker thread.

## Untrusted input

- Text that a person types or pastes as a clone source or local filter query.
  It can contain flags, shell syntax, control characters, credentials, or
  disallowed transports.
- Standard output and standard error from `gh`. A repository name, description,
  timestamp, or URL field can be malformed, overlong, or hostile.
- The destination path and existing entries at that path. A destination can be
  a link, a file, a folder inside `.git`, or an existing repository.
- Git configuration in an existing destination (`.git/config`). It can be a
  link, a pipe, a device, huge, or malformed.

## What this module guarantees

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
  plain folder name, no `.git` path component in any letter case, and a parent that exists or is
  creatable one level. Existing symlinks and non-directories are reported as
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

## What is not guaranteed

- **No clone execution yet.** This build starts no clone.
- **Time-of-check to time-of-use changes on disk.** A folder or `.git/config`
  file can change on disk after `check_destination` returns.
- **Truth of an existing origin URL.** An existing checkout can record any
  valid `https` or `ssh` origin URL in its `.git/config` file.
- **Truth of `gh` metadata.** A compromised `gh` binary or remote service can
  return false repository names, descriptions, or visibility flags within the
  validation bounds.
- **Coverage of the repository list.** The list covers up to 300 most recently
  pushed repositories where the signed-in account is an owner, collaborator, or
  organization member. A repository that the person can read only through a
  public page is not listed; the person can still paste its URL.
