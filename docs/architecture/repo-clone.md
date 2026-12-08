# Repository clone source and destination boundary

`horizon_core::repo_clone` parses clone sources and checks clone destinations.
Callers run `check_destination` off the UI thread because it reads directory
metadata and `.git/config`.

## Untrusted input

- Text that a person types or pastes as a clone source. It can contain flags,
  shell syntax, control characters, credentials, or disallowed transports.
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
  never taken from raw input.
- **Destination safety.** `check_destination` requires an absolute path with a
  plain folder name, no `.git` path component in any letter case, and a parent that exists or is
  creatable one level. Existing symlinks and non-directories are reported as
  `Occupied`. Reading `.git/config` checks that both `.git` and `.git/config`
  are non-symlink directory and regular file entries, stops at 256 KiB, and
  validates the `[remote "origin"]` URL through `parse_clone_source`.

## What is not guaranteed

- **No process execution yet.** No process is started by this module yet.
- **Time-of-check to time-of-use changes on disk.** A folder or `.git/config`
  file can change on disk after `check_destination` returns.
- **Truth of an existing origin URL.** An existing checkout can record any
  valid `https` or `ssh` origin URL in its `.git/config` file.
