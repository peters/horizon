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

Use the test accounts in the unit tests. Do not enter a key. Start with
no mobile account variables. The fresh-host fixture skips its lookup if
either variable is present.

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

### 6.3 TA3 — Check the host

1. Run `cargo nextest run --locked --workspace -- test_capabilities browser::manifest::testing`.

   Result: An expired request, an unknown agent or a request for a different
   host cannot start a lookup. A cancelled request leaves no pending work.

2. Use a new private Horizon profile with no running host and no account
   variables. Run `horizon test-capabilities`.

   Result: The host is `offline`. The product list is empty.

### 6.4 TA4 — Compare the three clients

1. Start one Horizon host in that profile. Keep Settings closed. In the
   same profile, run `horizon test-capabilities`. On the native Horizon MCP
   server (`horizon --browser-mcp`, without a remote browser target),
   find `test_capabilities` in the tool list. Call it with `{}`.

   Result: Both replies show `checked`, a check time, and two separate
   `not_connected` rows. The next step is to connect an account.

2. Select **Settings**, **Browsers**, then **Check access** on this computer.

   Result: The web and app rows agree with the command and tool. The page
   opens without a network lookup. No new panel or device appears.

### 6.5 TA5 — Keep the destination

1. Select the board of a paired home on the client. Outside any panel, run
   the command in the client profile.

   Result: The reply shows `use_home`. It does not describe the local accounts
   as accounts on the home. Run the check in the project on the home.

### 6.6 TA6 — Separate two temporary grants

1. Run `cargo nextest run --locked -p horizon-core -- remote_usage::testing::tests::grants`.

   Result: Each product uses the approved test account. Replacing a grant
   invalidates a previous check. Revoking web access keeps app access. A
   conflict leaves both accounts unchanged. A change that shares the web
   binding removes the web grant. A new process has no temporary grants.
   Configuration contains the profile and no account values.

### 6.7 TA7 — Check access on a different computer

1. Run `cargo nextest run --locked -p horizon-core -p horizon-hub -p horizon-sync-protocol -- sync_home_settings`
   with no provider variables in the test environment.

   An explicit request returns rows for web and apps from the
   paired home. An inspection returns no plan rows. Older peers, stale
   accounts and invalid rows cannot supply a result. The ten outcomes
   give the same next steps on either side.

2. Check `sync_home_settings_reply_budget_starts_on_receipt` and
   `sync_home_settings_plan_pending_uses_the_remaining_call_budget` in the same run.
   Simulate eight seconds spent in the settings queue and one pending product.
   The reply keeps the completed web result and marks only the app result unknown.

## 7. Pass criteria

The three clients agree for the same host. No test starts a device session.

## 8. Cleanup

Close the private clients and host. No persistent account, build or device is necessary.
