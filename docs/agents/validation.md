# Validate a change

Read this page before you run the full local matrix, reuse a result, push a candidate, or build on a rented pod. The routing table in [`AGENTS.md`](../../AGENTS.md#read-before-you-start) links to it.

## Validation by changed inputs

- During development, run the regression tests and checks that the change affects. Fix related findings together before another push.
- Run one crate and one module while you develop: `python3 scripts/test-focus.py` derives that selection from the changed paths, and `--print` shows the commands without running them. A whole workspace run builds the UI stack and runs every test in the workspace, which takes minutes; keep it for the candidate head.
- Keep a test fast enough for that loop. `scripts/test-focus.py` uses `cargo nextest` when it is installed (`cargo install cargo-nextest --locked`), and `.config/nextest.toml` names every test above 20 seconds. nextest runs the focused suites about three times faster than libtest and lists the slow tests, so a named slow test is a finding for its author, not a property of the machine.
- Before the PR opens, run the full local matrix below once on the stable candidate, except for documentation-only changes.
- For documentation-only changes, run the applicable repository and documentation checks. Rust tests, Clippy and UI smoke are unnecessary for prose-only edits.
  Examine changed examples and commands separately. Test them when the edit changes their behavior.
  A document that a build, test or application consumes is an executable input, even if its extension is `.md`.
- After a candidate passes, rerun only the checks whose inputs change. Reuse the other results under the rules below.
  Dependency, toolchain, build configuration and workflow changes can affect the full matrix. If the affected set is uncertain, run the full matrix.
- Before each push, account for every applicable check with a new result or a valid reused result.
  Before final readiness, the results together must cover the full applicable matrix for the current candidate.
  GitHub checks and the independent PR review must still pass on the exact head, under the [merge rules](pull-requests.md#pull-request-review-and-merge-strategy).

### Reuse of local results

- Record the checked commit, any uncommitted input changes, the command, its result and the log location.
  Record the toolchain, dependency versions, flags and relevant environment. Do not record secrets.
- Compare the candidate with the recorded inputs before reuse. Include untracked or generated files if the check consumes them.
  Reuse a passing result only when all inputs to that check match. If evidence is missing or uncertain, rerun the check.
- A message-only amendment or an empty commit does not require another local test run when these inputs match.
  If a check consumes commit identity or other Git metadata, rerun that check when the metadata changes.
- Preserve smoke evidence when the tested behavior and executable inputs match. A behavior change requires new evidence for the affected scenarios.
- Run checks in the task checkout. After a branch split or base update, examine the resulting inputs again.
  Do not transfer results from a combined change to a smaller branch without this comparison.
- Report new, reused and non-applicable results separately. A cache flag alone does not prove reuse; examine the step report.

### Full local matrix

The blocking and strict tiers must pass. The pedantic tier remains advisory, as defined under CI Tiers.
Use `localci` for equivalent workflow steps, or run these commands directly. Do not run both for the same inputs.

```bash
cargo fmt --all -- --check
./scripts/check-maintainability.sh
RUSTFLAGS="-D warnings" cargo test --workspace
cargo clippy --all-targets --features trace-profiling -- -D warnings
cargo clippy --workspace --lib --bins --examples -- -D warnings -D clippy::unwrap_used -D clippy::expect_used
cargo clippy --workspace --all-targets -- -D warnings -W clippy::pedantic
```

## CI Tiers (`.github/workflows/ci.yml`)

The Clippy commands of the three tiers are in the [full local matrix](#full-local-matrix). The blocking tier (`--features trace-profiling -D warnings`) and the strict tier (`-D clippy::unwrap_used -D clippy::expect_used`) must pass. The pedantic tier (`-W clippy::pedantic`) is advisory; it will become required later.

The ruleset of `main` requires the check `CI result`, which passes only when every other job of the workflow passes or has no inputs to check. It has no bypass, so it also stops a direct push without a green result. See [the ADR](../architecture/ci-required-result.md).

## Local CI with localci

[localci](https://github.com/peters/localci) runs the jobs of
`.github/workflows/ci.yml` that match your operating system, in the current
checkout. Install it and its agent skill one time:

```bash
curl -fsSL https://raw.githubusercontent.com/peters/localci/main/install.sh | sh
localci skill install
```

- Use `localci` for the checks selected under [Validation by changed inputs](#validation-by-changed-inputs).
  `localci list` shows all jobs. Select affected jobs or steps during development, for example `localci run repo-checks`.
  Use `localci plan --affected` to examine its selection before `localci run --fast`.
  If a shell wrapper hides the inputs, select the affected steps explicitly. The fast mode does not replace a complete candidate result.
- Each apt and video tool installer step has a condition with `!env.LOCALCI`,
  so localci does not run it. Install the packages that these steps name one
  time on your computer.
- Some setup commands still run locally: `rustup component add` for rustfmt
  and clippy.
- localci runs only the jobs for your operating system. The macOS jobs run on
  GitHub, or on a computer with macOS.
- A local result does not replace the CI result on GitHub.

## Builds and tests on a RunPod pod

- To run the full local matrix on a rented RunPod pod, use the job steps in [`scripts/runpod/`](../../scripts/runpod/README.md). The shared RunPod tool of the company rents and deletes the pod, and its rules apply. Its `runpod.toml` is a local file of the workstation, not a file of the repository. Rent only with the approval of the user: for each rent, or a standing approval in that local file.
- A result from a pod is a local result. Apply the reuse rules above to it.
- Do not run the code of an external contributor on a pod that has the network volume with the build cache. The boundary is in [`docs/review/trust-boundaries/runpod-build-cache.md`](../review/trust-boundaries/runpod-build-cache.md).
