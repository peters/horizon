---
procedure: repository-clone
feature: Repository clone engine
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Repository clone test procedure

## 1. Purpose

This procedure proves that `horizon_core::repo_clone` accepts only safe clone
sources, gives the correct state of a clone destination, lists and filters
the person's GitHub repositories through `gh`, and clones a repository on a
worker thread.

## 2. Applicability

- Candidate: each build that changes `crates/horizon-core/src/repo_clone.rs` or
  a file in `crates/horizon-core/src/repo_clone/`.
- Platforms: Linux and macOS.
- This procedure does not test: a window. No window uses the engine yet. Add
  window tasks to this procedure in the change that adds them.

## 3. Equipment and preconditions

- A checkout of the candidate with the Rust toolchain of `AGENTS.md`.
- `cargo nextest` (`cargo install cargo-nextest --locked`).
- The tests make their own temporary folders. They use no network.

## 4. Setup

1. Open a terminal in the checkout of the candidate.

   Result: `git status` shows the candidate commit.

## 5. Tasks

### 5.1 RC-01: clone sources

1. Run `cargo nextest run -p horizon-core repo_clone::tests::source`.

   Result: all tests pass. The tests show that an `https` address, an `ssh`
   address, a `git@host:` address, a pasted `git clone` command and a pasted
   `gh repo clone` command give the host, owner and repository. They show that
   `owner/repo` is accepted only when the caller permits it.

2. Read the names of the tests that start with `refuses_` in the output.

   Result: each one passed. An address with a password or token, text that
   starts with `-`, a transport that is not `https` or `ssh`, a control
   character, a `..` part and too long text give no source.

### 5.2 RC-02: clone destinations

1. Run `cargo nextest run -p horizon-core repo_clone::tests::destination`.

   Result: all tests pass. The tests show the states `Free`, `EmptyFolder`,
   `ExistingCheckoutOf` and `Occupied`, that a path that is not absolute or that
   lies in `.git` is refused, and that a link at the destination or at its
   `.git/config` gives `Occupied`.

### 5.3 RC-03: the list of repositories

1. Run `cargo nextest run -p horizon-core repo_clone::tests::github`.

   Result: all tests pass. The tests show the states of `gh` (`NotInstalled`,
   `Ready`, `NotSignedIn` and `Unknown`), three pages and a short page that
   stops early, the row cap, hostile rows dropped, a slow page stopped with its
   child process group, and the local match in `match_repos`.

### 5.4 RC-04: the clone job

1. Run `cargo nextest run -p horizon-core repo_clone::tests::job`.

   Result: all tests pass. The tests show a clone of a local repository made by
   the test, progress lines, that cancel stops the process group and removes
   only the folder that the job made while a folder that was there before stays,
   and that error texts are cleaned.

### 5.5 RC-05: the picker clone flow model

No window uses the flow model in this build.

1. Run `cargo nextest run -p horizon-core repo_clone::tests::flow`.

   Result: all tests pass. The tests show remote identity comparison, GitHub
   row deduplication and cap, the pasted source shorthand rule, each GitHub
   section status, each state transition and wrong-order event, each display
   text, and the default clone root choice.

## 6. Pass criteria

- Each task passes on Linux and on macOS.
- No test uses the network or a folder outside its temporary folder.

## 7. Cleanup

1. No cleanup is necessary. The tests remove their temporary folders.

   Result: `git status` shows no new file.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request.
