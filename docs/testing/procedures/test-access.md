---
procedure: test-access
feature: Test account and capacity
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Check test access

## 1. Purpose

Check the web and app accounts separately. Check that the result shows the next
step for each account.

## 2. Applicability

Use the candidate source on Linux or macOS. These tests use test data.
They do not start a device or check a real subscription.

## 3. Safety

Use the test accounts in the unit tests. Do not enter a key.

## 4. Equipment and preconditions

Use the tools in the [build instructions](../../../AGENTS.md). Install
`cargo-nextest` on the test computer.

## 5. Setup

1. Open a terminal in the candidate checkout.

   Result: The directory contains `Cargo.lock`.

## 6. Tasks

### 6.1 TA1 — Check access and capacity

1. Run `cargo nextest run --locked -p horizon-core -- browser::remote_usage::`.

   Result: The tests pass. A new host has no account. A generic web service
   does not give access to a device cloud. Two web profiles keep their own
   bindings. Neither profile supplies the app account.

2. Check the results for the tests in `remote_usage::testing`.

   Result: Each product uses its own plan address. The result distinguishes
   a busy account, a plan with zero slots, a locked store, a missing key,
   refused access and an unknown count. No response contains a key.

### 6.2 TA2 — Discard an old result

1. Run `cargo nextest run --locked -p horizon-core -- a_different_profile_or_credential_revision`.

   Result: A change to a binding or a stored value makes the previous result
   invalid. The test needs no network connection to the provider.

## 7. Pass criteria

All tests pass. Neither test starts a device session.

## 8. Cleanup

No persistent account, build or device is necessary.
