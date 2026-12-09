---
procedure: sync-repo-clone
feature: Device Sync repository clone on a home (repo-clone-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync repository clone test procedure

## 1. Purpose

This procedure proves that the `repo-clone-v1` wire contract accepts only
valid messages. Later changes add the hub relay, the home clone service, the
away client and the picker. Each of them adds its tasks to this procedure.

## 2. Applicability

- Candidate: any build that changes the `repo-clone-v1` wire types or their
  validation.
- Platforms: Linux and macOS, automated checks only.
- This procedure does not test: a clone on a home. No peer declares
  `repo-clone-v1` at this time.

## 3. Safety

This procedure runs automated tests only. It does not change settings, paired
devices or files outside the build directory.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 REPO-CLONE-01: Protocol wire checks

1. Run the protocol tests:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test repo_clone_v1
   ```

   Result: All six tests pass. They prove the round trip of the seven
   messages, the wire bytes of envelope fields `100` to `106`, each limit, the
   refusal of invalid values, and that an older peer decodes an empty
   envelope.

2. Run the check of the limits against the clone engine:

   ```bash
   cargo nextest run --locked -p horizon-core -- protocol_wire_bounds_cover_core_source_bounds
   ```

   Result: The test passes. The wire limits are not smaller than the limits
   of the clone engine.

## 7. Pass criteria

- `REPO-CLONE-01` passes with zero warnings.

## 8. Cleanup

No cleanup is necessary.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request.
