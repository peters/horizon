# ADR for keeping decisions and regression checks together

Accepted on 2026-12-12. This decision applies to all contributors.

## Context

A test can keep passing after the reason for it has been lost. A decision
can still promise an outcome after the test for it was removed. A reader
needs to be able to start with the expected behavior and find a way to
check it on the current code.

## Decision

Keep the architecture decision record (ADR) and its checks in the same PR
as the code. Update the record for the affected subsystem. Create one when
the decision has no home. A bug fix can add the missed condition to an
existing check. A refactor can identify the behavior that must stay the same
and the test that protects it.

Use these sections in a Markdown file under `docs/architecture/`.

- **Context** describes the problem, who is affected and why it matters.
- **Decision** states the rule and why the project chose it. Include the
  scope, limits and important consequences. An existing **Decisions**
  heading can stay.
- **Verification** pairs each affected rule with an observable result and
  a way to check it. Include the normal case and a failure or boundary case.
  Identify the required platform or fixture. Use a test name or command in
  backticks, a fenced command, or a link to a procedure under
  `docs/testing/procedures/`. Use stable row IDs when a procedure spans
  several cases.

Keep the instructions in the procedure and the decision in the ADR. A
result from one run, the tested commit and any limitations go in the PR
or a test report. When a rule changes, update the affected tests, procedure
and ADR together. Keep the reason for a superseded decision if it helps a
reader understand the change.

### Scope of the check

[PR readiness](../../scripts/check-pr-readiness.py) and **Repo checks** use
[the same check](../../scripts/check_adr.py). It examines committed files.
On a PR it compares the merge base with the proposed head. A commit on the
target branch cannot supply the record for a PR.

- Source and tests, scripts, executable files, workflows, build and package
  definitions, protocols and executable test fixtures count. The check
  includes the bundled plugins, feature specifications and architecture
  schemas. It checks both paths of a move, deletions and changes of mode.
- Prose alone, static images alone and a generated lockfile alone do not
  require a record. The title, the author and the visibility of the change
  do not change the rule.
- The check requires a regular `.md` file of at most 1 MiB. It looks for
  `## Decision` or `## Decisions` and `## Verification`. It compares their
  content with the records at the base. A rename, a copy, a date above the
  decision or a change to line wrapping alone cannot pass. An index, a
  README or a template cannot serve as the record.

### Existing dependency versions

A version update alone follows the dependency review procedure. It carries
no new design choice. This also applies when Dependabot opens the PR. The
check compares the files. It does not trust a branch name, title or author.

- In an existing `Cargo.toml`, a registry dependency can change its version
  number. Its name, version operator, source, features and all other fields
  must stay the same. A generated `Cargo.lock` can change with it.
- In an existing workflow, an action can change from one numeric `v` tag
  to another or from one full commit ID to another. The optional version
  comment after a commit ID can change. The action path and the rest of the
  workflow must stay the same. The check recognizes the job and step layouts
  in this repository.
- New dependencies, source edits, workflow commands, file moves and changes
  of mode still need an ADR. Unrecognized formats require a record. All
  other review and test requirements still apply.

### Review

The check establishes a minimum. The reviewer checks that each affected
decision is covered, that the results are explicit and that the named
checks exist and exercise the rule. A path list cannot identify every new
kind of code. Extend `code_input` and its tests when a new kind is added.
A change to the checker itself follows the same rule.

## Verification

Run the following command on Linux or macOS with Git and Python 3.11 or later. It uses
temporary repositories. It needs no service or credential.

```bash
python3 -B scripts/test_check_pr_readiness.py -v
```

| ID | Input and expected result | Regression test |
|---|---|---|
| ADR-1 | A new source file, a changed test or a workflow without a record fails. A change to prose alone passes. | `test_code_and_test_inputs_need_a_record` and `test_prose_static_image_and_lockfile_alone_pass` |
| ADR-2 | Moving source to a document or deleting it still requires a record. A mode change that makes a tool executable does too. | `test_move_out_of_code_and_delete_still_need_a_record` and `test_executable_bit_is_an_input` |
| ADR-3 | A copied or removed record, empty sections, a renamed template or example headings alone fail. A change to the decision or its checks passes. | `test_renamed_deleted_copied_and_reformatted_records_do_not_count`, `test_renaming_a_template_requires_a_real_edit`, `test_invalid_records_do_not_count` and `test_update_an_existing_decision_or_verification` |
| ADR-4 | A local file outside the commit and a declaration of no visible change cannot replace the ADR. | `test_no_visible_change_and_untracked_record_do_not_bypass_the_rule` |
| ADR-5 | CI uses the PR head even when the checkout has a different record. An unknown base fails. | `test_ci_compares_exact_head_to_merge_base` |
| ADR-6 | A test command in a record is text. The check never runs it. | `test_commands_in_a_record_are_just_text` |
| ADR-7 | An update to dependency versions alone passes. A change to features, the action owner, a workflow command or source needs a decision. | `test_only_existing_dependency_versions_are_exempt` and `test_action_pins_do_not_exempt_a_workflow_edit_or_code` |

For the current branch run `python3 -B scripts/check-pr-readiness.py` with
the PR title and body. For the ADR check alone run
`python3 -B scripts/check_adr.py origin/main HEAD`. With no applicable
record a code change must give `error adr` and a nonzero exit status.
