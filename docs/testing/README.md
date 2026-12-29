# Horizon test documents

This directory holds the manual and agent test documents for Horizon.

## Layout

| Directory | Contents | Language |
|---|---|---|
| `procedures/` | Permanent test procedures. One procedure for each feature. | STE, mandatory |
| `reports/` | Records of runs that must be kept. | STE descriptive rules |
| `docs/testing/*.md` | Older plans and evidence records. | Not yet STE |

## Rules

1. Use [the procedure template](procedures/TEMPLATE.md) for a new procedure.
2. Use [the report template](reports/TEMPLATE.md) for a new report.
3. Obey [the STE rules](../style/ste-rules.md).
4. Use [the technical names](../style/technical-names.md).
5. Convert an older plan to a procedure when you change its feature.

[Issue #1265](https://github.com/peters/horizon/issues/1265) tracks the
documents that are not yet STE.

## Procedures

| Procedure | Feature | Cost |
|---|---|---|
| [agent-attention](procedures/agent-attention.md) | Agent attention states, lifecycle hook session rollover, sidebar badges, Mark as unread, and jump shortcut | none |
| [browser-engine-panels](procedures/browser-engine-panels.md) | One browser panel per engine for each agent | none |
| [browser-firefox-disclosure](procedures/browser-firefox-disclosure.md) | Firefox native webdriver getter and sign-in field | none |
| [browser-firefox-display](procedures/browser-firefox-display.md) | Local X11 display for Firefox and Chromium WebGL on Linux (`GL-01` to `GL-04`) | none |
| [browser-network-route](procedures/browser-network-route.md) | Network route (proxy) of a browser panel: browser_create route and browser_route | none |
| [browser-passkey-bridge](procedures/browser-passkey-bridge.md) | Browser WebAuthn bridge to an external authenticator command | none |
| [browser-recording](procedures/browser-recording.md) | Browser panel video and toolbar icons | none |
| [browser-site-checks](procedures/browser-site-checks.md) | Browser key presses and page zoom for keyboard and reflow checks | none |
| [cast-window-button](procedures/cast-window-button.md) | The whole-window Cast button in the root toolbar | none |
| [layout-switch-frame-budget](procedures/layout-switch-frame-budget.md) | Terminal resize budget for each frame during a layout switch with full scrollback | none |
| [remote-ios-click](procedures/remote-ios-click.md) | Trusted clicks and field entry on physical iOS browsers | paid device |
| [desktop-notifications](procedures/desktop-notifications.md) | Desktop notifications for unfocused agent transitions and Settings controls | none |
| [device-panel-interact](procedures/device-panel-interact.md) | Device panel Interact toggle and keyboard/pointer isolation | none |
| [device-panel-ssh-trust](procedures/device-panel-ssh-trust.md) | Device panel ssh route: untrusted host refusal, fingerprint comparison, trust and changed key | none |
| [device-smoke-extra-panels](procedures/device-smoke-extra-panels.md) | Extra panel fixture configuration for isolated desktop smoke runs | none |
| [device-sync-setup](procedures/device-sync-setup.md) | Device Sync guided setup, cross-machine Tailscale pairing, headless home, and upgrade continuity (`SYNC-43`–`SYNC-53`) | none |
| [headless-home-loop](procedures/headless-home-loop.md) | Windowless `HeadlessHomeRunner` loop, PTY draining, agent attention, and persistence (`SYNC-51`) | none |
| [home-agent-updates](procedures/home-agent-updates.md) | Nightly update of the agent programs on a home, and the count of agents on an older program (`AU-1` to `AU-4`) | none |
| [home-recovery](procedures/home-recovery.md) | Recovery of a cloud home: restart, unlock partners, restore drill, takeover, update and rollback, away devices (`REC-01` to `REC-32`) | rents compute |
| [restart-updated-agents](procedures/restart-updated-agents.md) | Restart of an idle agent panel after an update of its agent program, with the same conversation (`RUA-1` to `RUA-5`) | none |
| [horizon-mcp-skills](procedures/horizon-mcp-skills.md) | Horizon MCP skill coverage and installation | none |
| [network-share](procedures/network-share.md) | Relay of TCP streams through an away device that shares its local network (`SYNC-97`, `NETSHARE-01` to `NETSHARE-04`) | none |
| [keep-running-when-closed](procedures/keep-running-when-closed.md) | Main-window close modal, hidden keep-running mode, and second-start wake | none |
| [machine-mcp-and-sidebar](procedures/machine-mcp-and-sidebar.md) | Public machine MCP tool and live sidebar Machines section | none |
| [machine-tmux-sessions](procedures/machine-tmux-sessions.md) | Remote machine tmux session watcher, sidebar sub-rows, one-click attach, and unfocused notifications | none |
| [named-secrets](procedures/named-secrets.md) | Named secrets for local agent panels | none |
| [panel-zoom](procedures/panel-zoom.md) | Panel content zoom and gesture priority for Browser and Device panels | none |
| [session-pickup](procedures/session-pickup.md) | The Recent agent sessions window of the toolbar Menu | none |
| [settings-panel](procedures/settings-panel.md) | Settings panel layout | none |
| [sidebar-workspace-rows](procedures/sidebar-workspace-rows.md) | The workspace and panel rows of the sidebar | none |
| [workspace-tidy](procedures/workspace-tidy.md) | Tidy Workspaces (Ctrl+Shift+A) and the tidy at session load | none |
| [sync-away-screens](procedures/sync-away-screens.md) | Device Sync away pairing, Connected Away board list, dismissed mirrors reopen, and away toolbar control (`A1`, `A2`, `A3`) | none |
| [sync-board-actions](procedures/sync-board-actions.md) | Sync v2 remote board actions, Fit to this device leases, and remote machines (`SYNC-08`, `SYNC-20`, `SYNC-25`–`SYNC-27`) | none |
| [sync-contract](procedures/sync-contract.md) | Sync v2 board, terminal SGR/color/Unicode/scrollback, input, and lifecycle contract (`RIG-01`–`RIG-17`, `SYNC-01`–`SYNC-42`) | none |
| [sync-control-states](procedures/sync-control-states.md) | Device Sync `A4` toolbar control states, failure classification, and popover banners (`SYNC-50`) | none |
| [sync-home-discovery](procedures/sync-home-discovery.md) | Tailnet home discovery, prioritized progressive probing, and unauthenticated `/sync/probe` checks (`SYNC-48`) | none |
| [sync-home-screens](procedures/sync-home-screens.md) | Device Sync guided home setup screens (`H1`, `H2`, `H3`), pairing codes, revoke, and stop home (`SYNC-43`–`SYNC-46`) | none |
| [sync-homes-settings](procedures/sync-homes-settings.md) | Saved homes list, sync mode, per-home token files, and separate-hub upgrade compatibility (`SYNC-40`, `SYNC-49`, `SYNC-53`) | none |
| [sync-hub-v2](procedures/sync-hub-v2.md) | Standalone and embedded `horizon-hub` v2 pairing, auth, SQLite storage, and revocation | none |
| [sync-protocol-v2](procedures/sync-protocol-v2.md) | `horizon-sync-protocol` v2 wire schema, validation bounds, and SGR sanitizer | none |
| [sync-publisher-v2](procedures/sync-publisher-v2.md) | Sync v2 publisher worker, grid/scrollback export, and input execution | none |
| [sync-subscriber-v2](procedures/sync-subscriber-v2.md) | Sync v2 subscriber worker, SQLite cache, and PTY-less mirror convergence | none |
| [sync-ui-v2](procedures/sync-ui-v2.md) | Sync v2 UI pairing, identity, Workspaces/attention sync, View & approve prompts, and idle guarantees | none |
| [sync-v2-qualification](procedures/sync-v2-qualification.md) | Sync v2 network impairment qualification (latency, loss, reconnect) | none |
| [toolbar-menu](procedures/toolbar-menu.md) | The toolbar Menu | none |
| [vnc-recording](procedures/vnc-recording.md) | Device panel video | none |
| [unattended-desktop](procedures/unattended-desktop.md) | Open the locked desktop of your own computer and lock it again (`UNATT-01` to `UNATT-05`) | none |
| [welcome-page](procedures/welcome-page.md) | Empty-board Welcome start page, four action tiles, keyboard focus, and Pick up where you left off rows | none |

## Reports

Retired cloud, tailnet, exposure, browser VM, image-publishing, story, and
standalone `horizon-browser` CLI procedures and their historical reports remain in
`docs/archive/testing/procedures/` and `docs/testing/reports/`.
