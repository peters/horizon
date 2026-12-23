---
procedure: sync-pull-requests
feature: Device Sync pull request list of a home (pull-requests-v1)
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync pull request list test procedure

## 1. Purpose

This procedure proves that the `pull-requests-v1` wire contract accepts only
valid messages, and that the hub relays them with its limits.

## 2. Applicability

- Candidate: any build that changes the `pull-requests-v1` messages, their
  validation or the hub relay.
- Platforms: Linux and macOS, automated checks only.
- This procedure does not test: a view of the list. Horizon desktop has none.

## 3. Safety

This procedure runs automated tests only. It does not change settings, paired
devices or files outside the build directory. It does not connect to GitHub.

## 4. Equipment and preconditions

- One computer with the candidate checkout and the Rust toolchain.
- `cargo-nextest` is installed.

## 5. Setup

1. Open a shell in the candidate checkout.

   Result: `git rev-parse HEAD` shows the candidate commit.

## 6. Tasks

### 6.1 PR-LIST-01: Protocol wire checks

1. Run the protocol tests:

   ```bash
   cargo nextest run --locked -p horizon-sync-protocol --test pull_requests_v1
   ```

   Result: All six tests pass. They prove the wire bytes of envelope fields
   `119` and `120`, the round trip of each state, the text limits, the refusal
   of invalid values, and that the largest reply fits in one frame.

### 6.2 PR-LIST-02: Hub relay checks

1. Run the hub relay tests:

   ```bash
   cargo nextest run --locked -p horizon-hub --test pull_requests_relay
   ```

   Result: All four tests pass. They prove the route to the device that asked,
   the refusals for the role, the capability and an absent home, the direction
   checks, the replacement of an older request, the time limit, the rate limit,
   and zero writes to the store.

## 7. Pass criteria

- `PR-LIST-01` and `PR-LIST-02` pass.

## 8. Cleanup

No cleanup is necessary.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request.
