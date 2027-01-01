# Require one CI result before a change reaches main

Accepted on 2027-01-01.

## Context

The ruleset of `main` had a rule for required status checks, but its list was
empty. A pull request with a failed macOS test job was merged.

The ruleset cannot name the test jobs directly. A change with no Rust inputs skips
the matrix of `rust-test`, so its checks never get their names, and a pull request
that requires them waits for ever.

## Decision

The job `CI result` (`ci-result` in `.github/workflows/ci.yml`) waits for every
other job of the workflow. The ruleset of `main` requires only this check, and only
from GitHub Actions.

- A job that failed, was cancelled or is missing makes the result fail.
- `clippy` and `rust-test` can skip only when `Detect changed inputs` passed and
  reported no Rust inputs. `Artifacts` can skip, because a pull request never builds
  them.
- The job runs also after a failure. GitHub accepts a skipped required check, so a
  result that skips would let a red change through.
- The ruleset has no bypass, because the branch protection lets an administrator
  merge without its requirements.

Limits:

- The rule also stops a direct push to `main` of a commit that has no green result.
  Use a pull request.
- The shared PR review is a different workflow, and this check does not include it.
- If you rename the job, change the ruleset at the same time. If you do not, each
  pull request waits for a check that never comes.

## Verification

- `python3 -B scripts/test_check_ci_result.py -v` runs in **Repo checks**. Normal
  case: a green change passes, with or without Rust inputs. Failure case: each job
  that fails, is cancelled, is missing or skips without a reason blocks. The test
  also fails when a new job is not in the list of `ci-result`.
- `gh api repos/peters/horizon/rules/branches/main` shows `CI result` in
  `required_status_checks`.
- `gh pr view <PR#> --json mergeStateStatus` shows `BLOCKED` for a pull request with
  no green `CI result`.
