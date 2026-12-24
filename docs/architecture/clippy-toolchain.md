# ADR for Clippy with a new stable Rust version

Accepted on 2026-12-24. This decision applies to all crates of the workspace.

## Context

`rust-toolchain.toml` selects the `stable` channel without a version number.
A new stable Rust version can add Clippy warnings to code that did not change.
CI denies warnings. Thus a new version can stop each open PR when the CI
runners get it, also when the PR did not cause the warning.

## Decision

- Keep the `stable` channel. Correct the code for the new warnings in one
  small PR, before the CI runners change to the new version if possible.
- Use a form that passes with the new version and with the version that the
  CI runners have at that time. The two versions are in use together during
  the change.
- Keep the behavior. When a condition with a `false` branch becomes one
  logical expression, keep the evaluation order. An action on the right side
  of `&&` runs only when the left side is true, as before.
- Do not add an `#[allow]` for a new warning. The rule that corrects Clippy
  warnings also applies to a warning that came with a new version.

Limit: this decision does not pin a version and does not add a CI job for a
new version. The advisory pedantic tier does not block a change.

## Verification

| Row | Case | Expected result | Check |
|---|---|---|---|
| CT-1 | Normal case: the new stable version | The blocking and the strict commands give no warning. | `cargo clippy --locked --all-targets --features trace-profiling -- -D warnings` and `cargo clippy --locked --workspace --lib --bins --examples -- -D warnings -D clippy::unwrap_used -D clippy::expect_used` |
| CT-2 | Boundary case: the version before it | The same two commands give no warning. | The commands of CT-1 with `cargo +<version>` |
| CT-3 | Failure case: a link that points out of the home folder | The folder list does not contain the link. The change to one logical expression keeps the check of the target. | `sync_folder_list_enforces_home_confinement_and_symlink_rules` in `horizon-core` |
| CT-4 | Failure case: an hour that is not valid with `am` or `pm` | The text is not read as a clock time. | `codex_timestamp_token_accepts_12h_24h_and_dated_forms_and_rejects_invalid` in `horizon-conversation` |
