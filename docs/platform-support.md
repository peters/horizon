# Platform support

Horizon supports Linux and macOS. Windows is not a supported platform: the
workflows build and test Linux and macOS only, and a release publishes no
Windows asset. The Windows build, test and release lanes are gone, and the
platform gate that chose a Windows code path is gone with them.

Two kinds of Windows value stay. A BrowserStack target device is a remote
device, not the platform Horizon runs on. Horizon also reads `USERPROFILE` when
`HOME` is unset. A normal Linux or macOS start sets `HOME`, so this fallback
does not change it. The Docker restart plan and the OpenCode lookup hold no
Windows value.

This document tells which Horizon functions work on Linux and macOS. It
describes the code on `main`. It does not give a plan. Each note gives the code,
workflow or document that causes a limit. The "Unknown" section lists the items
that no test examines.

The latest release, v0.2.7 from 2 August 2026, is older than this code. It
does not have browser panels, Device panels, Device Sync, or casting. The
tables describe a source build from `main`.

Many functions work on Linux only. If you change the platform support of a
function, update this document in the same PR.

## Values in the tables

| Value | Meaning |
|---|---|
| Yes | The function works. |
| Partial | Part of the function works. The note tells which part. |
| No | The function is not available. Horizon shows an error or hides it. |
| Not tested | No code blocks the function, but no test or procedure examines it. |

## Panels and the board

| Function | Linux | macOS |
|---|---|---|
| Board, workspaces, sessions | Yes | Yes |
| Shell panels | Yes | Yes |
| Agent panels | Yes | Yes |
| Browser panels: Chromium and Firefox | Yes | Yes |
| Browser panels: Safari | No (note 1) | Yes |
| File drops into local Chromium and Firefox panels | Yes | Not tested |
| Passkey bridge in local Chromium and Firefox panels | Yes | Not tested |
| BrowserStack browsers and phones | Yes | Yes |
| Device panels (VNC viewer) | Yes | Yes |
| Apple TV casting | Yes | No (note 3) |
| Remote Hosts: SSH, VNC and Tailscale | Yes | Yes |
| Native image paste into a terminal | Yes | Partial (note 2) |
| Panel screenshot and image copy | Yes | Yes |
| Text in Latin, Greek, Cyrillic, Chinese, Japanese and Korean | Yes | Yes |
| Text in Hebrew, Arabic and other right-to-left scripts | No (note 4) | No (note 4) |
| Emoji | Partial (note 4) | Partial (note 4) |

1. Safari WebDriver is available only on macOS. The limit is in the `browserctl`
   dependency (`Cargo.toml`).
2. A file drop uses the usual window file drop. The native positioned image
   paste is a Linux function (`crates/horizon-ui/src/app/file_drop.rs`).
3. Casting (`castctl-airplay`, casting UI, and the `cast` MCP tool) is
   Linux-only (`crates/horizon-ui/src/app/casting/`,
   `crates/horizon-ui/src/mcp.rs`). See [Linux casting](casting.md).
4. Horizon draws text with the same fonts on each platform, and does not use
   the fonts of the operating system. The fonts are Inter, JetBrains Mono,
   Noto Sans CJK SC and Noto Sans Symbols 2
   ([the font families](design/guidelines.md#families)), and behind them the
   default fonts of the UI library: Ubuntu Light, Hack, a Noto Emoji subset
   and an emoji icon font (`configure_fonts` in
   `crates/horizon-ui/src/app/bootstrap.rs`). These fonts have no Hebrew or
   Arabic letters, and Horizon does not shape right-to-left text, so each
   such letter shows as an empty box in the Terminal view and in the
   Conversation view. An emoji that the fonts have shows as a symbol in one
   color. An emoji that the fonts do not have shows as an empty box, and an
   emoji sequence (for example with a skin tone or a joiner) can show as
   separate symbols or boxes.

A shell panel starts the program in the `SHELL` variable. Without `SHELL` it
starts `/bin/zsh` on macOS and `/bin/bash` on Linux
(`crates/horizon-core/src/panel/spawn.rs`). Horizon starts each agent
through `$SHELL -ic` (`crates/horizon-core/src/panel/spawn.rs`).

## Device Sync

| Function | Linux | macOS |
|---|---|---|
| Home in the Horizon process (**Use this computer as a home**) | Yes | Yes |
| Away device (**Connect to a home**, mirror panels, multiple homes) | Yes | Yes |
| Tailnet home discovery (`tailscale status --json` and `/sync/probe`) | Yes (note 1) | Yes (note 1) |
| Home with no display (`horizon home`) | Yes (note 2) | Yes (note 2) |
| Separate `horizon-hub` program (**Advanced setup**) | Yes (note 3) | Yes (note 3) |

1. Standard Device Sync requires Tailscale in the same tailnet on each computer
   (`crates/horizon-core/src/sync/discover.rs`). In a local or mirrored Horizon
   terminal, Ctrl-click a pairing link (Command-click on macOS). Check the
   address before you [connect to a home](guides/device-sync.md#connect-another-computer).
   Outside Horizon, paste the link into **Device Sync**. Neither platform
   registers a URL handler for `horizon://pair`.
2. `horizon home` runs the state loop with no window on both platforms
   (`crates/horizon-ui/src/app/headless.rs`,
   [Home workstation with no window](architecture/headless-home.md)). It
   installs and starts a `systemd` user service on Linux (run
   `loginctl enable-linger` so it stays active after logout) or a `launchd`
   user agent (`~/Library/LaunchAgents/io.horizon.home.plist`) on macOS, or
   falls back to a background process when `--no-service` is passed or no user
   service manager is running. See [Device Sync](guides/device-sync.md).
3. `crates/horizon-hub` builds and runs on Linux and macOS. The service unit
   and install script in `deploy/horizon-hub/` target `systemd` on Debian or
   Ubuntu Linux. Computers without a tailnet can reach a separate hub through
   an SSH tunnel in **Advanced setup**. See
   [the self-hosted sync hub guide](guides/sync-hub.md).

## Install and update

| Function | Linux | macOS |
|---|---|---|
| Release binary (note 1) | x64 | arm64 and x64 |
| Homebrew | x64 | Yes |
| Code signing and notarization in the release | n/a | No (note 2) |

1. The release assets and the Homebrew tap come from the release workflow. See
   [the release flow](release-flow.md).
2. The release workflow and the packaging scripts have no signing or
   notarization step.

## Agent skills

Horizon installs the `horizon-browser`, `horizon-cast`, `horizon-device`,
`horizon-machines`, `horizon-mobile`, and `horizon-sync` skills on both platforms.

## Unknown

These items have no test and no clear code limit:

- File drops and passkey bridge in local Chromium and Firefox panels on macOS.
