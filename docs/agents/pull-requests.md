# Pull requests: scope, review and merge

Read this page before you plan the split of a change, open a pull request, answer a review, or merge. The routing table in [`AGENTS.md`](../../AGENTS.md#read-before-you-start) links to it.

## Pull Request Scope

- Deliver one independently testable outcome per PR. Split multi-part issues, refactoring, migrations, and cleanup into serial PRs.
- Use 10 source or test files and 1,500 non-generated changed source or test lines (additions plus deletions) as review-size thresholds. Test procedures and reports under `docs/testing/` do not count toward these thresholds. Above either threshold, first split the work into cohesive, independently testable PRs without asking permission.
- If splitting would leave incomplete behavior, break a shared contract, or require artificial intermediate changes, keep the outcome together. Explain why it must stay together and how to review it in the PR body. Size alone does not require user approval. Ask the user only when the work requires expanding the requested scope.
- Before you keep a large feature together, try a feature flag: land its parts in serial PRs, for example the engine before its UI and the UI before the commit path, behind a flag that stays off until the last part merges. Large diffs make the PR review slow to converge. Each round reviews part of the diff and finds new items in code that did not change.
- Start a stacked PR only when its base is ready to merge. Each change to the base costs a rebase and a new review of every PR on it.
- Before the first review of work that reads untrusted input or crosses a trust boundary, write the boundary down in the docs: what is untrusted, what the change guarantees and what it does not. The review rules are in `docs/review/`, which is their only home. [`docs/review/README.md`](../review/README.md) gives the review scope and states which trust boundary a changed file routes to. Keep the boundary in step with that rule, so each review examines the same boundary.
- When correctness depends on real inputs, such as real repositories, devices or providers, run the real-input check on the first reviewable head and again on the final head, not only at the end.
- Migrate only the call sites required by the acceptance criteria. Treat similar pre-existing code as follow-up work.
- Fix only problems that the PR introduces or worsens, acceptance-criteria violations, security or data-loss risks, and merge blockers in the same PR.
- Keep self-review findings local and deduplicated. Do not publish automated self-review findings unless the user explicitly requests them; this does not replace the automatic PR review below.
- Reassess scope after material fix rounds, but do not split solely because of the number of fix rounds or percentage diff growth. Use the size thresholds above to check whether a split is practical. Split independent subsystems or separately testable outcomes; keep necessary larger outcomes together with the explanation required above.
- Put purely mechanical module moves in a separate prerequisite PR.
- Request cross-machine smoke testing only after your self-review of the diff is complete and CI has stabilized on the candidate head.

## Pull Request Review and Merge Strategy

- For implementation work, create a focused branch in a separate worktree from fresh `origin/main` unless the user explicitly asks to use the current checkout. Keep unrelated files in the primary checkout untouched.
- Apply [Validation by changed inputs](validation.md#validation-by-changed-inputs) before the PR opens and after each change.
  Complete applicable local UI smoke, including the PR GIF described under [Isolated UI Testing](ui-testing.md#isolated-ui-testing), before the PR opens.
  Complete required cross-machine smoke before final readiness. Apply the same input comparison before reuse of smoke results.
- Self-review as [Self-review and PR review](../../AGENTS.md#self-review-and-pr-review) says. Before the first push, also show the diff summary and relevant hunks to `peters`.
- The review reads the rules in `docs/review/`. [`docs/review/README.md`](../review/README.md) lists them: `review-scope.md` sets what a review reports, and each page in `trust-boundaries/` states the boundary of the subsystem that its `applyTo` globs match.
- Before you open a PR, write its title and body, then run the readiness check:

  ```bash
  python3 scripts/check-pr-readiness.py --title "<title>" --body <body-file>
  ```

  The check finds the PR rules that the PR review reports as findings:
  - an updated ADR with a decision and verification for code changes.
  - advisory notes for the review-size thresholds;
  - the test procedure and the GIF of a UI change;
  - the test procedure of a feature;
  - the two bundled skill copies;
  - the place of new test plans.

  Fix each error. For a size note, split the work where practical or explain the necessary larger outcome and review approach in the PR body. Do not ask for approval because of size alone. If the UI files change no visible behavior, write `No visible change:` and the reason in the PR body, and add `--no-visible-change`.
- Open PRs ready for review by default, not as drafts, unless the user explicitly requests a draft. Include reproduction details for bug fixes, runtime or platform assumptions when relevant, and screenshots, logs, or completed smoke evidence for behavior-affecting changes.
- The shared review, its follow-up `claude-review` label rounds (at most ten) and the rule for when a bot review is accepted are in [Self-review and PR review](https://github.com/fintermobilityas/company/blob/main/AGENTS.md#self-review-and-pr-review). In addition, verify the actual workflow run and bot author: PR text or a green workflow check alone is not approval.
- An unchanged bot dependency PR follows the company Dependabot safety-review procedure. The same current-head shared review gate and authorized follow-up label rounds apply after an agent changes a bot PR.
- For a candidate expected to finish review, use a normal commit message so CI and review run on the same head.
  For intermediate review fixes, `[skip ci]` is optional after the affected local checks pass.
  Before final readiness, push a head without that marker and wait for all required CI checks on that head.
  A message-only change to remove the marker can reuse local results under the [input comparison rules](validation.md#reuse-of-local-results).

  > **CAUTION:** DO NOT PUT `[skip ci]` IN A SQUASH MESSAGE OR QUOTE IT IN ANOTHER COMMIT MESSAGE. GitHub reads the full commit message, body included, and skips CI wherever the marker occurs. Write the squash message yourself, because the default squash message lists every commit message. A shared hook blocks a merge with the marker.
- Wait for the required automatic PR review and all repository-mandated checks on the current head.
  For an intermediate head with `[skip ci]`, wait only for its review. That head cannot be ready to merge.
  Fix actionable in-scope findings on this PR. Record valid out-of-scope findings as follow-up candidates and leave no actionable thread unresolved.
  Before each push, apply the [validation and reuse rules](validation.md#validation-by-changed-inputs). After the push, read any automatic PR feedback and refresh the affected checks. Use the authorized shared follow-up label path when findings or missing evidence have been addressed, up to ten completed rounds.
  Rerun affected smoke scenarios after a behavior change.
- Apply repository-standard metadata only when the convention is unambiguous: assignee `@me`, `Awaiting Review` label, current milestone, and project. Otherwise report and skip the ambiguous item rather than guessing.
- Every PR merge requires explicit final permission from `peters` in the current user conversation, given for that head or as a conditional permission as described below. This rule applies to every author, including `peters`.
- First complete the review and applicable checks. Then report the PR number, exact head commit, results and remaining risks to `peters`.
- Ask `peters` for permission to merge that exact head, unless `peters` already gave a conditional merge permission in the current conversation, such as "squash merge after PR approval".
  A conditional permission covers the PRs it names, or the PRs of the task it was given for, and each of their heads that meets its conditions as stated and every gate below. PR bot approval means that the latest successful shared-workflow summary covers the current head with `findings=0` and no unresolved feedback; required human approvals remain separate. Authorized follow-up label rounds, up to ten, may satisfy this condition. If the condition still cannot be met, report it to `peters`.
  Merge then yourself, with the head guard below, without asking again, and report the merge with its commit. Never carry out a conditional permission with auto-merge or a merge queue.
  For a PR with external commits, a conditional permission counts only when it names that PR. A commit from a contributor other than `peters` after the permission voids it.
- A contributor comment, an automated approval or green CI cannot grant merge permission. Do not enable auto-merge or a merge queue without this permission.
- If the head changes after permission, repeat the affected checks and ask `peters` again, unless a conditional permission covers the new head as described above. Immediately before the merge, examine thread-aware `reviewThreads`.
- The positive merge gate is: the PR is open and non-draft as intended, `mergeable` is `MERGEABLE`, readiness and merge state are neither blocked nor unknown, the required review decision is satisfied, zero actionable review threads remain unresolved, and every repository-mandated lane on the exact head has settled successfully. GitHub-required checks are only a minimum; the pedantic Clippy lane remains advisory, as [CI Tiers](validation.md#ci-tiers-githubworkflowsciyml) says. Abort on head drift or any new blocker. A skipped check counts only when its workflow explicitly marks the job non-applicable.
- The PR review gate is the required upstream review decision and the disposition of its findings, together with the checks above. Do not claim that an older review covers later changes. Report a failed or missing required review; use only the shared follow-up label path when the preceding review findings or evidence gaps have been addressed, up to ten completed rounds.
- For an unchanged bot dependency PR, the company Dependabot safety-review procedure applies.
- Branch protection does not require a PR branch to be up to date with `main`. Do not rebase only to catch up with `main`. Rebase when the PR has a conflict, or when `main` gained a change that the PR depends on or that touches the same code paths. Then run the affected checks again on the new head.
- Main CI runs once for each merge, also when merges land close together. When main CI fails because of a merged PR, fix or revert that PR at once, before other merges continue.
- For an authorized merge, use squash with an expected-head guard and a squash message that you write yourself, for example `gh pr merge <PR#> --squash --match-head-commit <sha> --subject "<subject> (#<PR#>)" --body-file <file>`. Do not use the default squash message (see the caution above). Afterward, verify GitHub's merged state and resulting base commit and monitor all relevant post-merge workflows on the squash commit to a successful terminal state. Before cleanup, prove the task worktree is clean, the task branch still equals the guarded PR head with no later commits, and the squash commit contains the merged patch; then remove only task-created worktrees and branches, never a dirty or shared checkout.
- Clean up as [Worktrees and cleanup](../../AGENTS.md#worktrees-and-cleanup) says once the work is on `main`, from a squash merge or a direct commit; also remove the other checkouts and fixture state that the task created. Delete the task branch with `git branch -D` after its worktree is gone, because git does not see a squash-merged branch as merged. Never remove the primary checkout, a shared worktree or another task's branch. Report the branch, worktree and temporary paths that you removed.
- Merge approval is not release approval. Do not create a tag, publish a GitHub Release, trigger a release workflow, or claim deployment without a separate explicit request and verification.
- Treat pull-request evidence as public by default. Anonymize unrelated user, host, customer, or operational identifiers, and never publish credentials, tokens, private keys, signed URLs, or secret-bearing configuration.
