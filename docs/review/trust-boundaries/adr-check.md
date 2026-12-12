---
applyTo: "scripts/check_adr.py,scripts/check-pr-readiness.py,scripts/test_check_pr_readiness.py,.github/workflows/ci.yml"
---

# Architecture decision check

Use [the decision and its checks](../../architecture/living-adrs.md) for
the expected results.

## Input

Treat file names, modes and document contents in a PR as untrusted. The
workflow supplies the base and head commit IDs in environment variables.
The job uses the ordinary pull request checkout. It needs no deployment
credential or privileged event.

## Guarantees

- The check compares the proposed head with the merge base. A Git error
  must fail the step. An unrelated change on the base cannot count.
- Use Git records with a zero byte between fields. Read record contents by
  blob ID from the commit. Only regular files of at most 1 MiB can qualify.
- Pass arguments as separate values. The check must not execute a command
  from an ADR, open a link, follow a symbolic link or put a file name from
  the PR into a workflow command.

- Determine an update of dependency versions from the two committed files.
  Do not use the author or PR title for this decision. A change to source
  code or to other workflow steps still needs an ADR.

## Limits

The repository supplies the checker itself. Review changes to the script,
the path list and the workflow. The check cannot decide that a change
explains the right rule, prove that a test passed or replace code review.
The byte limit applies to one record. Git and the runner still limit the
size and time of the job.
