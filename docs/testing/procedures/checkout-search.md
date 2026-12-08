---
procedure: checkout-search
feature: Search for the Git checkouts on this computer
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Checkout search test procedure

## 1. Purpose

This procedure proves that `horizon_core::dir_search` finds the Git checkouts
below a home folder inside its limits, reads their branch and `origin` name from
files only, and matches them to a typed query.

## 2. Applicability

- Candidate: each build that changes `crates/horizon-core/src/dir_search.rs` or
  a file in `crates/horizon-core/src/dir_search/`.
- Platforms: Linux and macOS.
- This procedure does not test: the folder picker. No window shows the checkout
  search yet. When the folder picker uses it, add the window tasks to the
  procedure of the folder picker.

## 3. Equipment and preconditions

- A checkout of the candidate with the Rust toolchain of `AGENTS.md`.
- `cargo nextest` (`cargo install cargo-nextest --locked`).
- The tests make their own temporary folders. They do not read the home folder
  of the user.

## 4. Setup

1. Open a terminal in the checkout of the candidate.

   Result: `git status` shows the candidate commit.

## 5. Tasks

### 5.1 CS-01: the walk and its limits

1. Run `cargo nextest run -p horizon-core dir_search::checkouts`.

   Result: all tests pass. The tests show that the search finds checkouts one to
   four folders below the home folder and not at five, does not search hidden
   folders or build folders, ends on a loop of links, counts a linked checkout
   one time, stops at the entry limit and at the checkout limit, and stops when
   the caller cancels it.

### 5.2 CS-02: Git metadata and the guarded folders

1. Run `cargo nextest run -p horizon-core dir_search::guard dir_search::checkouts`.

   Result: all tests pass. The tests show that the search reads a `.git` folder
   and a `.git` file of a worktree, reads a branch and a detached `HEAD`, does
   not use a file larger than 256 KiB, does not open a pipe, and reads nothing
   in the folders that macOS guards.

### 5.3 CS-03: the `origin` name

1. Run `cargo nextest run -p horizon-core dir_search::remote`.

   Result: all tests pass. The tests show that an `https`, `ssh` or `git@host:`
   address gives the host, owner and repository, that a user, password or token
   part is dropped, and that other text gives no name.

### 5.4 CS-04: the match of a query

1. Run `cargo nextest run -p horizon-core dir_search::matching`.

   Result: all tests pass. The tests show the order of the results: the same
   name, the start of the name, the start of the repository name, a word in the
   name, then the path.

## 6. Pass criteria

- Each task passes on Linux and on macOS.
- No test reads a folder outside its temporary folder.

## 7. Cleanup

1. No cleanup is necessary. The tests remove their temporary folders.

   Result: `git status` shows no new file.

## 8. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request.
