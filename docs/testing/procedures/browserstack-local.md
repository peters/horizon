---
procedure: browserstack-local
feature: BrowserStack Local target options for remote web browser panels
platforms: [linux, macos]
cost: paid device
destructive: no
secrets: configured BrowserStack provider credentials
owner: peters
---

# BrowserStack Local remote browser target test procedure

## 1. Purpose

This procedure checks that a configured `browserstack` remote target with
`local: true` and optional `local_identifier` validates cleanly, rejects
conflicting or unsupported configurations, and forwards `bstack:options.local`
and `bstack:options.localIdentifier` to BrowserStack for an externally started
`BrowserStackLocal` tunnel.

## 2. Applicability

- Candidate: a Horizon build pinning `peters/browserctl` at `9094c57` or newer.
- Offline unit tests cover serialization, validation, adapter gating, and
  `bstack:options` generation without spending BrowserStack minutes.
- Live verification requires a configured BrowserStack provider profile and an
  externally started `BrowserStackLocal` process.

## 3. Safety

> **CAUTION: LIVE SESSIONS USE BROWSERSTACK MINUTES AND EXPOSE LOCAL SERVICES
> REACHABLE THROUGH YOUR EXTERNAL TUNNEL.** Close the remote browser panel
> (`browser_close`) and stop `BrowserStackLocal` when finished.

## 4. Tasks

### 4.1 BL-1 — Offline request and validation checks

1. Run `cargo test -p horizon-core browser::remote_session::`.

   Result: `browserstack_local_target_options_flow_into_bstack_options_and_validate`
   passes: `bstack:options.local` is `true`, `bstack:options.localIdentifier`
   carries the configured identifier, and non-`browserstack` adapters refuse
   `local: true`.

### 4.2 BL-2 — Optional live BrowserStack Local web session

1. Start `BrowserStackLocal --key "$BROWSERSTACK_ACCESS_KEY" --local-identifier dev-1`
   externally alongside a local HTTP server (for example `http://127.0.0.1:8080`).
2. Configure a `browserstack` remote target with `local: true` and
   `local_identifier: "dev-1"`, then open it via `browser_create` with that
   `target` and `url: "http://127.0.0.1:8080"`.
3. Confirm the local page renders in the remote browser panel, then call
   `browser_close` and stop `BrowserStackLocal`.

   Result: The remote BrowserStack browser reaches the local server through the
   external tunnel without Horizon spawning `BrowserStackLocal`, and closing the
   panel releases the remote allocation.

## 5. Pass criteria

- BL-1 passes offline in the candidate checkout.
- When BL-2 is run, the local page loads and the remote allocation releases on
  `browser_close`.

## 6. Cleanup

Stop any external `BrowserStackLocal` process and local test server.
