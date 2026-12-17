---
procedure: sync-agent-why
feature: Device Sync why and plan of an agent panel
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Device Sync why and plan test procedure

## 1. Purpose

This procedure proves that a home sends the asks of the person and the newest
lane plan of an agent panel in `PanelSummary` field `39` (`agent_why`), that
each hop sanitizes the value, and that an older peer ignores it (`SYNC-169`).

## 2. Applicability

- Candidate: a Horizon build that has `SYNC-169`.
- Platforms: Linux and macOS.
- This procedure does not test: how a Device Sync client shows the value. The
  desktop away view does not show it.

## 3. Safety

The tests use synthetic agent scripts and synthetic text in private temporary
folders. They do not read real agent transcripts or the Horizon home of the
person.

## 4. Equipment and preconditions

- A checkout of the candidate commit.
- The Rust toolchain and `cargo nextest`.
- A paired home and a Device Sync client that decodes field `39`, for `WHY-02`
  only.

## 5. Setup

1. Go to the root of the checkout.

   Result: `cargo metadata --no-deps` shows the workspace.

## 6. Tasks

### 6.1 WHY-01 — Automated wire, relay and catalog checks

1. Run `cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- agent_why`.

   Result: all tests pass. The list includes these tests:

   - the `sanitize_agent_why` tests in `horizon-sync-protocol`;
   - `panel_summary_agent_why_roundtrips_sanitized_and_old_peer_ignores_field_39`;
   - `hub_relays_panel_summary_agent_why`;
   - the `agent_why_from_summary` tests in `horizon-core`;
   - `the_catalog_of_a_home_carries_the_why_and_plan_of_an_agent_panel`.

2. Read the output of
   `the_catalog_of_a_home_carries_the_why_and_plan_of_an_agent_panel`.

   Result: the test starts a real PTY with a synthetic agent script. The
   catalog of the home carries the ask `Fix the tide-pool build`, the lane
   `tide` in the state `working`, and the first of three steps as done.

### 6.2 WHY-02 — A real home sends the value to a client

1. Start an isolated home. Open a Claude Code or Codex panel in a synthetic
   workspace.

   Result: the panel shows in the catalog of the home.

2. Send the ask `Write a short plan for the tide-pool fixture` in the panel.
   Tell the agent to end its reply with a lane line, for example
   `[lane tide] working | title: Tide fixture | plan: read; write; check | 1 done`.

   Result: the why strip of the home shows the ask and the plan.

3. Wait 15 seconds. Read the catalog on the paired client.

   Result: the panel summary has field `39`. `newest_ask` is the ask of step 2.
   The lane has the slug `tide`, the state `working`, three steps, and the
   first step is done.

4. Send a second ask in the panel and wait 15 seconds.

   Result: `newest_ask` is the second ask, `first_ask` is the ask of step 2,
   and the lane has `stale` set to true.

## 7. Pass criteria

- All tests of `WHY-01` pass.
- In `WHY-02`, the client receives each value in 15 seconds or less, and the
  values agree with the why strip of the home.

## 8. Cleanup

1. Close the synthetic panel and stop the isolated home and client.

   Result: no test process remains.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
