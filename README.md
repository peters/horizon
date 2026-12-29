<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/readme/wordmark-dark.svg" />
    <img src="assets/readme/wordmark-light.svg" alt="Horizon" width="327" />
  </picture>
</p>

<p align="center">
  <b>One canvas for everything you have running.</b><br/>
  Terminals, coding agents, browsers and remote machines, side by side on an endless board.<br/>
  The board lives on one computer, and you can open it from all the others.
</p>

<p align="center">
  <a href="https://github.com/peters/horizon/releases/latest"><img alt="Latest release" src="https://img.shields.io/github/v/release/peters/horizon?style=flat-square&color=6a90ff" /></a>
  <a href="https://github.com/peters/horizon/actions/workflows/ci.yml"><img alt="CI status" src="https://img.shields.io/github/actions/workflow/status/peters/horizon/ci.yml?branch=main&style=flat-square&label=CI" /></a>
  <a href="docs/platform-support.md"><img alt="Runs on Linux and macOS" src="https://img.shields.io/badge/Linux%20%C2%B7%20macOS-cba6f7?style=flat-square" /></a>
  <a href="LICENSE"><img alt="MIT license" src="https://img.shields.io/badge/license-MIT-a6e3a1?style=flat-square" /></a>
</p>

<p align="center">
  <img src="assets/demo.gif" width="100%" alt="The same Horizon board, live on several screens. A coding agent asks which accent color a web page should use. The answer comes from another screen, and the page turns dark on all of them at once." />
</p>

<p align="center">
  <a href="#get-horizon"><b>Get Horizon</b></a> ·
  <a href="#your-first-five-minutes">Your first five minutes</a> ·
  <a href="#guides">Guides</a> ·
  <a href="https://github.com/peters/horizon/discussions">Discussions</a>
</p>

## Why Horizon?

Tabs hide your work. Tiles box you in. Horizon gives you a canvas.

Every terminal, agent, browser and desktop is a live **panel** that you can put anywhere and make any size. Panels that belong together go in a **workspace**. Zoom out, and you see everything that is going on. Zoom in, and you are back at work.

Quit when you like. The next time you start Horizon, every panel is where you left it, and your agents pick up their conversations.

## One home, every screen

Make one computer the **home**. It runs your terminals and agents, and it keeps them running. Your other computers open the same live board: the same panels, the same output, at the same time. Type on the screen in front of you, and answer an agent from wherever you are.

With [Tailscale](https://tailscale.com) on both computers, it takes three steps:

1. On the computer that stays on, select **Sync** in the toolbar, and then **Use this computer as a home**.
2. Select **Add a device**, and choose what the device can do. You get a pairing code.
3. On the other computer, select **Sync**, and then **Connect to a home**. Choose your home, and type the code.

What makes it nice to live with:

- **There is only one board.** You have nothing to copy and nothing to merge. Close the laptop, and the work goes on at home.
- **You decide what each device can do.** With *Full access*, it can type, and open and close panels. With *View & approve*, it can look, and answer the agents. You can revoke a device at any time.
- **It stays on your own network.** Device Sync is off until you turn it on. The home then listens on your private Tailscale network, not on the open internet.
- **A home needs no screen.** `horizon home` does the same job as a background service, on a server or a spare computer.

[Set up Device Sync →](docs/guides/device-sync.md)

## A closer look

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="assets/readme/canvas.png" width="100%" alt="A Horizon board seen from above, with four workspaces of agents, terminals, a browser and a remote desktop" />
      <h3>A board without edges</h3>
      <p>Give each project its own workspace. Arrange its panels by hand, or in rows, columns or a grid. Zoom out for the overview, and fit one workspace to the window when it is time to work.</p>
      <p><a href="docs/guides/keyboard-and-mouse.md">Keyboard and mouse →</a></p>
    </td>
    <td width="50%" valign="top">
      <img src="assets/readme/agents.png" width="100%" alt="The sidebar marks one agent with Needs you, and its panel shows a question with two answers" />
      <h3>See who needs you</h3>
      <p>Run Claude Code, Codex, Grok, OpenCode, Agy, KiloCode and Pi, as a conversation or as a terminal. Most of them can tell Horizon that they wait for an answer. The sidebar shows it, and <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>G</kbd> takes you there.</p>
      <p><a href="docs/first-steps.md#open-an-agent-panel">Open an agent →</a></p>
    </td>
  </tr>
</table>

<table>
  <tr>
    <td width="50%" valign="top">
      <img src="assets/readme/browser.png" width="100%" alt="A web page in a browser panel, with the agent that checked it in a panel in front" />
      <h3>A browser you both use</h3>
      <p>Chromium, Firefox or Safari in a panel. Your agent clicks, types and takes screenshots in the same page that you see. It waits while you use the page, and it can hand the page to you when a site asks for a sign-in.</p>
      <p><a href="docs/guides/browser-panels.md">Browser panels →</a></p>
    </td>
    <td width="50%" valign="top">
      <img src="assets/readme/machines.png" width="100%" alt="The list of machines with running time and cost, and a terminal that shows a training job on a machine with a GPU" />
      <h3>More machines when you need them</h3>
      <p>Open any SSH host as a panel, or ask an agent to rent a server or a GPU with your own provider account. The sidebar shows what runs and what it costs so far. With tmux on the machine, the work goes on when you disconnect.</p>
      <p><a href="docs/guides/remote-hosts-and-device-panels.md">Remote hosts and machines →</a></p>
    </td>
  </tr>
</table>

And some more to discover:

- **Search every terminal at once** with <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>F</kbd>.
- **Use the second monitor.** Detach a workspace, and it gets its own window.
- **See another desktop.** A [Device panel](docs/guides/remote-hosts-and-device-panels.md#open-a-device-panel) shows a remote screen over VNC. Select **Interact** to use its mouse and keyboard.
- **Put the board on the TV.** [Cast](docs/casting.md) a panel, a workspace or the full window from Linux to an Apple TV.
- **Give your agents more tools.** Claude Code, Codex, Grok and Agy get skills and MCP tools for browser panels, machines, Device panels and casting.

## Get Horizon

> [!IMPORTANT]
> This page describes the `main` branch. The latest release, v0.2.7 from August 2026, is more than 2,000 commits older. It has the board, the terminals and most of the agents, but no Device Sync, browser panels, machine list, Device panels or casting. To get everything on this page, build from source.

### Build from source

You need Git LFS, CMake and Rust 1.95 or later. An x86_64 computer also needs NASM 2.15 or later, and Linux needs some system packages. The [prerequisites](docs/agents/build.md#prerequisites) have the commands for each platform.

```bash
git clone https://github.com/peters/horizon.git
cd horizon
git lfs install
git lfs pull
./horizon
```

The last command builds Horizon and starts it. The first build takes a while. To update later, run `git pull` and `git lfs pull`, and start `./horizon` again.

### Install the release

With Homebrew on macOS or Linux x64:

```bash
brew install peters/horizon/horizon
```

Or download the file for your computer from the [latest release](https://github.com/peters/horizon/releases/latest), extract it, and start `./horizon`:

| Computer | File |
|:--|:--|
| Linux x64 | [`horizon-linux-x64.tar.gz`](https://github.com/peters/horizon/releases/latest/download/horizon-linux-x64.tar.gz) |
| Mac with Apple silicon | [`horizon-osx-arm64.tar.gz`](https://github.com/peters/horizon/releases/latest/download/horizon-osx-arm64.tar.gz) |
| Mac with Intel | [`horizon-osx-x64.tar.gz`](https://github.com/peters/horizon/releases/latest/download/horizon-osx-x64.tar.gz) |

Packages built from current source include `horizon-desktop-host` beside `horizon`, plus `horizon-desktop-macos` on Mac. Keep these files together when you update. Installing them grants no screen access. Older releases such as v0.2.7 have only `horizon`.

The Linux file needs glibc 2.39 or later, for example Ubuntu 24.04. The Mac files are not signed, so macOS can block the first start. [First steps](docs/first-steps.md#install-a-release-binary-on-linux-or-macos) shows how to check the download, and what to do if macOS blocks it.

## Your first five minutes

1. **Start Horizon.** An empty board asks what you want to build. Select **Open a project**, and choose a folder or a GitHub repository to clone.
2. **Add a panel.** Hold <kbd>Ctrl</kbd> and double-click inside the workspace. Choose a shell, an agent or a browser. Do the same on an empty part of the board to make a new workspace.
3. **Move around.** Drag the empty board. Hold <kbd>Ctrl</kbd> and scroll, or pinch, to zoom.
4. **Learn one shortcut.** <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>K</kbd> opens the command palette. Use it to find panels, workspaces and actions.

Here are some more that are good to know. On macOS, use <kbd>Cmd</kbd> in place of <kbd>Ctrl</kbd>.

| Keys | What they do |
|:--|:--|
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>G</kbd> | Go to the next agent that needs you |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>9</kbd> | Fit the workspace in the window |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>A</kbd> | Tidy the workspaces |
| <kbd>Ctrl</kbd>+<kbd>Shift</kbd>+<kbd>H</kbd> | Open a remote host |
| <kbd>F11</kbd> | Show one panel in full screen |

### Good to know

- **Bring your own agents.** Horizon starts the command-line tools that you already have, with your own accounts. Install and sign in to them first.
- **Agents work on their own.** Claude Code, Codex, Grok and Agy start in automatic mode, so they do not ask you before each step. Do you want to approve each step? [Change the mode](docs/guides/configuration.md#automatic-mode-of-the-agents) before you start one.
- **Horizon adds skills and tools to those four agents** each time it starts. See [which files it writes](docs/guides/configuration.md#files-in-the-folders-of-the-agents) and how to turn that off.
- **Your board is in `~/.horizon`,** with your settings, sessions and browser profiles.
- **Most things work on both Linux and macOS.** Casting is only for Linux, and Safari panels are only for macOS. [Platform support](docs/platform-support.md) has the full list.

## Guides

| Guide | What is in it |
|:--|:--|
| [First steps](docs/first-steps.md) | Install Horizon, use the board, and start your first agent |
| [Device Sync](docs/guides/device-sync.md) | Homes, away devices, pairing codes and `horizon home` |
| [Keyboard and mouse](docs/guides/keyboard-and-mouse.md) | All shortcuts, and how to change them |
| [Configuration](docs/guides/configuration.md) | Settings, presets, launch flags and environment variables |
| [Browser panels](docs/guides/browser-panels.md) | Engines, sign-ins, recordings and work with an agent |
| [Remote hosts, machines and Device panels](docs/guides/remote-hosts-and-device-panels.md) | SSH, tmux, rented machines and VNC |
| [Casting](docs/casting.md) | Show the board on an Apple TV |
| [Platform support](docs/platform-support.md) | What works on Linux and on macOS |

## Contribute

Did you find a bug, or do you miss something? [Open an issue](https://github.com/peters/horizon/issues) or [start a discussion](https://github.com/peters/horizon/discussions). [AGENTS.md](AGENTS.md) has the development setup, the architecture and the checks for a pull request.

Horizon is written in [Rust](https://www.rust-lang.org) with [egui](https://github.com/emilk/egui), [wgpu](https://wgpu.rs) and [alacritty_terminal](https://github.com/alacritty/alacritty). Its browser, remote desktop and casting engines are separate projects that you can use on their own: [browserctl](https://github.com/peters/browserctl), [appctl](https://github.com/peters/appctl) and [castctl](https://github.com/peters/castctl).

<p align="center">
  <sub><a href="LICENSE">MIT license</a> · <a href="THIRD_PARTY_NOTICES.md">Third-party notices</a></sub>
</p>
