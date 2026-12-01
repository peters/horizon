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
| [browser-passkey-bridge](procedures/browser-passkey-bridge.md) | Browser WebAuthn bridge to an external authenticator command | none |
| [browser-recording](procedures/browser-recording.md) | Browser panel video and toolbar icons | none |
| [browser-site-checks](procedures/browser-site-checks.md) | Browser key presses and page zoom for keyboard and reflow checks | none |
| [cast-window-button](procedures/cast-window-button.md) | The whole-window Cast button in the root toolbar | none |
| [remote-ios-click](procedures/remote-ios-click.md) | Trusted clicks and field entry on physical iOS browsers | paid device |
| [desktop-notifications](procedures/desktop-notifications.md) | Desktop notifications for unfocused agent transitions and Settings controls | none |
| [device-panel-interact](procedures/device-panel-interact.md) | Device panel Interact toggle and keyboard/pointer isolation | none |
| [device-panel-ssh-trust](procedures/device-panel-ssh-trust.md) | Device panel ssh route: untrusted host refusal, fingerprint comparison, trust and changed key | none |
| [device-smoke-extra-panels](procedures/device-smoke-extra-panels.md) | Extra panel fixture configuration for isolated desktop smoke runs | none |
| [horizon-mcp-skills](procedures/horizon-mcp-skills.md) | Horizon MCP skill coverage and installation | none |
| [keep-running-when-closed](procedures/keep-running-when-closed.md) | Main-window close modal, hidden keep-running mode, and second-start wake | none |
| [machine-mcp-and-sidebar](procedures/machine-mcp-and-sidebar.md) | Public machine MCP tool and live sidebar Machines section | none |
| [machine-tmux-sessions](procedures/machine-tmux-sessions.md) | Remote machine tmux session watcher, sidebar sub-rows, one-click attach, and unfocused notifications | none |
| [named-secrets](procedures/named-secrets.md) | Named secrets for local agent panels | none |
| [panel-zoom](procedures/panel-zoom.md) | Panel content zoom and gesture priority for Browser and Device panels | none |
| [session-pickup](procedures/session-pickup.md) | The Recent agent sessions window of the toolbar Menu | none |
| [settings-panel](procedures/settings-panel.md) | Settings panel layout | none |
| [sidebar-workspace-rows](procedures/sidebar-workspace-rows.md) | The workspace and panel rows of the sidebar | none |
| [toolbar-menu](procedures/toolbar-menu.md) | The toolbar Menu | none |
| [vnc-recording](procedures/vnc-recording.md) | Device panel video | none |
| [welcome-page](procedures/welcome-page.md) | Empty-board Welcome start page, four action tiles, keyboard focus, and Pick up where you left off rows | none |

## Reports

Retired cloud, tailnet, exposure, browser VM, image-publishing, and standalone
`horizon-browser` CLI procedures and their historical reports remain in
`docs/archive/testing/procedures/` and `docs/testing/reports/`.
