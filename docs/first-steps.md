# First steps

This guide tells you how to install Horizon and use it for the first time. It
describes Horizon as it is on `main`. Some functions work on Linux only. Read
[the platform support](platform-support.md) before you start.

The latest release is v0.2.7 from 2 August 2026. The `main` branch is more
than 2,000 commits newer. The release does not have browser panels, Device
panels, or Device Sync. Some steps in this guide can also be
different in the release. To do all procedures in this guide, build from source.

## What Horizon does

Horizon shows all of your terminals, coding agents, browsers and remote
desktops on one board. The board is a large surface that you can pan and zoom.
A workspace is a group of panels with one working directory. Horizon saves the
board when you close it.

These functions are available:

| Function | What it does | Platforms | In v0.2.7 |
|---|---|---|---|
| Shell panels | A terminal in the workspace directory. | Linux and macOS | Yes |
| Agent panels | Claude Code, Codex, Grok and other coding agents in a panel. On `main`, agent panels open in Conversation view by default with a **Terminal** tab in the title bar. | Linux and macOS | Yes, but not Grok or Agy |
| Browser panels | Chromium, Firefox or Safari on the board. You and an agent use the same page. | Linux and macOS. Safari on macOS only | No |
| Device panels | A VNC view of a desktop on this computer or on an SSH host. | Linux and macOS | No |
| Device Sync | One home runs your work, and away devices show its board over Tailscale. | Linux and macOS | No |
| Remote Hosts | SSH and VNC panels for your hosts and Tailscale devices. | Linux and macOS | SSH only |

## Select an install route

| Route | Use it when |
|---|---|
| Release binary | You want to start quickly, and v0.2.7 has the functions that you need. |
| Homebrew (macOS, Linux x64) | You use Homebrew. |
| Source build | You want the functions in this guide. |

Release builds use the default features. All release routes install v0.2.7.

## Install a release binary on Linux or macOS

1. Open the [latest release](https://github.com/peters/horizon/releases/latest).
2. Download the archive for your platform.

   | Platform | File |
   |---|---|
   | Linux x64 | `horizon-linux-x64.tar.gz` |
   | macOS arm64 | `horizon-osx-arm64.tar.gz` |
   | macOS x64 | `horizon-osx-x64.tar.gz` |

3. Download `SHA256SUMS.txt` from the same release to the same directory.

> **CAUTION:** DO NOT START A FILE WITH AN INCORRECT CHECKSUM. The checksum
> finds an incomplete or damaged download. It does not prove who made the
> file, because the release and `SHA256SUMS.txt` are not signed.

4. If you use Linux, examine the checksum:

   ```bash
   sha256sum -c --ignore-missing SHA256SUMS.txt
   ```

5. If you use macOS, examine the checksum:

   ```bash
   shasum -a 256 -c --ignore-missing SHA256SUMS.txt
   ```

   Result: The command shows `OK` for the file that you downloaded.

6. If the command does not show `OK`, delete the file.
7. Extract the archive into a new, empty directory.
   Replace `<file>` with its full path.

   ```bash
   tar -xzf <file>
   ```

8. Keep the executables together.

   Result: Older archives such as v0.2.7 have only `horizon`.
   Archives from the current source also have `horizon-desktop-host`.
   On macOS they also have `horizon-desktop-macos`.
   Installation does not start a service or give access to a screen.

9. Start Horizon.

   ```bash
   ./horizon
   ```

   Result: On a new installation, Horizon opens an empty board.

10. If macOS blocks an executable, stop and follow the security policy for your Mac.
    A checksum alone cannot authenticate the publisher.

The native worker needs an unlocked desktop, separate approval and system support.
For GNOME Wayland, see the [adapter requirements](../crates/horizon-desktop-host/platform/linux/VERIFY.md).
The macOS adapter needs macOS 15.2 or later.

## Install with a package manager

On macOS or Linux x64, install Horizon with Homebrew:

```bash
brew install peters/horizon/horizon
```

To update the package, close Horizon and run `brew upgrade horizon`.
Horizon has no in-app update prompt.

## Update an older installation

Horizon has no in-app updater. Use your package manager to update a package installation.
For an archive, close Horizon and extract the complete new version into a new directory.
Use the [release installation steps](#install-a-release-binary-on-linux-or-macos).
Do not combine a helper from one version with another version of Horizon.

Older Surge installations do not get new update packages.
Close the old application and install a release binary in a separate directory, or use a package manager.
Keep the files in `~/.horizon` or the corresponding user configuration directory.
The new executable uses the same configuration and session formats.
Do not put the new executable inside the old managed application directory.

Examine the old application shortcuts before you start Horizon again.

CAUTION: Remove only the shortcut. Keep the configuration and session files.

Change each shortcut to use the new installation, or remove the shortcut.
On macOS, examine the `Horizon.app` links in `~/Applications` and `~/Desktop`.
On Linux, examine desktop shortcuts and pinned launchers.
Start Horizon from the new installation to make sure you use the new executable.

## Build from source

1. Install the tools for your platform:
   - All platforms: Git, Git LFS, CMake and Rust 1.95 or later from [rustup](https://rustup.rs).
   - Linux: the system headers and build tools in [the build page](agents/build.md#prerequisites).
   - macOS: the Xcode Command Line Tools and CMake (`brew install cmake`).
   - x86_64 (Linux and Intel macOS): NASM 2.15 or later on `PATH` (for example `brew install nasm` on Intel macOS). ARM64 uses the assembler of the C compiler.
2. If you use macOS, install the Xcode Command Line Tools:

   ```bash
   xcode-select --install
   ```

3. Clone the repository:

   ```bash
   git clone https://github.com/peters/horizon.git
   ```

4. Go to the repository directory:

   ```bash
   cd horizon
   ```

5. Set up Git LFS:

   ```bash
   git lfs install
   ```

6. Get the Git LFS files:

   ```bash
   git lfs pull
   ```

7. Build and start Horizon:

   ```bash
   cargo run --release
   ```

   Result: Horizon opens an empty board.

If the build stops with a missing font, do step 6 again. On Linux, a
`pkg-config` or linker error usually tells you that a `-dev` package is missing.

## Use the board

On macOS, use Cmd instead of Ctrl in each step of this procedure. A shell
panel uses the shell in the `SHELL` variable. If `SHELL` is not set, Horizon
starts `/bin/bash` on Linux and `/bin/zsh` on macOS.

1. Hold Ctrl and double-click an empty area of the board.

   Result: A list of presets opens.

2. Select **Shell**.
3. Select a working directory.

   Result: Horizon makes a workspace with one shell panel in that directory.

4. Push Ctrl+Shift+N.

   Result: A second panel of the first preset opens.

5. Push Ctrl+Shift+K.

   Result: The command palette opens.

6. Type a workspace name, a panel title or `>`.

   Result: The command palette shows the matches.

7. On the workspace header, click **Rows**, **Cols** or **Grid**.

   Result: The panels move into that layout.

8. Close Horizon.
9. Start Horizon again.

   Result: The board, the layout and the terminal history are the same.

For all shortcuts and mouse actions, see
[Keyboard and mouse](guides/keyboard-and-mouse.md).

## Start a project on a home

Use the desktop app on Linux or macOS. The home needs the project,
the development tools and the agent you want to use. You can start
without a test account.

1. On the **Welcome** start page, select **Connect to a home** or
   **Choose a home**. If necessary, [pair the two computers](#connect-a-phone-or-second-computer-with-device-sync).
   Select a home with **Full access**. Check the computer name in the toolbar.
2. Select **Develop an app**. Choose the project folder on that home.
   If the agent is unavailable, read the message above the project.
   You can also use **Open a project** to start with a shell.
3. To check a test account, select **Test websites and apps** on
   Welcome. If the project is already open, go to **Settings → Home →
   Connections**. Select **Check access**. Check the two products
   separately. This check uses no phone.

   For each **Connected** product, read **Until restart** or **Until
   disconnected**. **Saved on home** means you can select the saved
   pair without entering it again. **Setup found** means the home has settings.
   **Check access** verifies the plan. If all
   slots are busy, wait for a free one. You can keep developing.

   **CAUTION** Check the home, products and duration before approving.
   The selected home will be able to use that account.

4. If access is missing, select **Connect account** or **Change access**.
   Select the account and products. For an unattended home, select a pair
   already saved in **Home → Secrets** and tick **Keep access after restart**.
   Leave it clear for temporary access. A pair from your laptop or the
   entry form is always temporary. Select **Allow** and check access again.
   **CAUTION** Disconnecting removes access for the selected products on this home.

5. To end access, choose **Disconnect** and confirm the products.
   This keeps the original account in Secrets. Other credentials can
   still apply. If you see **Needs access**, check or unlock Secrets on
   the home, reload, then approve the account again with **Change access**.

Keeping access never starts a test or approves an app upload.

## Ask the agent to test an app

1. Use a project with an [Android test build or a signed iOS device build](architecture/mobile-build.md).
   A macOS job can supply the signed build to a Linux home.
2. Ask the agent in that project to check the build and propose a phone.
   Give the accessibility ID of an element on the first screen. For example,
   “Check the Android build. Propose a phone test for `home.title`.”
3. Open **App test** beside the project. On a paired home, select
   **Refresh**. Check the device, file, revision and test environment.

   **CAUTION** Approval can upload the app and start a paid session.
   The provider can keep the file and recording.

4. Select **Decline**, **Upload and run** or **Reuse and run**.
   **Stop test** requests an early stop. Check the result and the
   release separately. Refresh the home view for the latest answer.
   If a transfer or release is unknown, check the provider dashboard
   before you authorize another test. Do the same if the host exits
   during a run. The host keeps test status only while it runs.

## Open an agent panel

1. Install the CLI of the agent, for example Claude Code or Codex.
2. Hold Ctrl (Cmd on macOS) and double-click an empty area of the board.
3. Select the preset of the agent.

   Result: The agent starts in a new panel.

Horizon starts Claude Code, Codex, Grok and Agy in automatic mode if the
installed version has that mode. In automatic mode, an agent does not ask you
before each step. To change the mode, see
[Automatic mode of the agents](guides/configuration.md#automatic-mode-of-the-agents).

## Open a browser panel

Browser panels need a source build from `main`. The **Browser** preset uses a
Chromium browser. A usual macOS installation has only Safari.

1. Install Google Chrome, Chromium, Brave or Microsoft Edge.
2. Hold Ctrl (Cmd on macOS) and double-click an empty area of the board.
3. Select **Browser**.

   Result: A browser panel opens.

Horizon gives the `horizon-browser` MCP tools automatically to Claude Code,
Codex, Agy and Grok panels. For the engines, the sign-ins and the work with an
agent, see [Browser panels](guides/browser-panels.md).

On a Linux host or headless `horizon home`, see
[Linux browser WebGL on a private X11 display](guides/linux-browser-webgl.md)
to enable WebGL 1 and WebGL 2 for local Firefox and Chromium panels.

## Connect a phone or second computer with Device Sync

Device Sync needs a source build from `main` and Tailscale on each device. One
computer is the **home**, and each phone or other computer is an **away
device**. The home computer must stay awake with Horizon open.

1. On the home computer, click **Use this computer as a home** on the
   **Welcome** start page. As an alternative, click **Sync** in the toolbar and
   select **Use this computer as a home**.

   Result: Horizon starts the hub in the process. If Tailscale is ready,
   Horizon shows the invitation with **Scan with Horizon on iPhone** above a QR
   code, **Copy link**, and an eight-character pairing code.

2. If Tailscale is missing, stopped, or signed out on the home computer, follow
   the Tailscale steps in the popover.

   Result: Horizon checks Tailscale in the background and shows the invitation
   automatically when Tailscale is ready, with no Horizon restart.

3. If you connect an iPhone, open Horizon on the iPhone.
4. Scan the QR code under **Scan with Horizon on iPhone**.

   Result: Horizon on the iPhone fills the home address and the pairing code.

5. Tap **Connect** on the iPhone.

   Result: The iPhone opens Inbox and appears as online on the home.

6. If you connect another computer, click **Copy link** on the home computer, or
   read the eight-character pairing code.

   Result: Each pairing code works one time and expires after 10 minutes.

7. On the away computer, click **Sync**.
8. Select **Connect to a home**.
9. If you use the pairing link, paste it in **Pairing code or pairing link**.
10. If you use the pairing code alone, select the home under **Home**.
11. If you did step 10, type the pairing code in **Pairing code or pairing link**.
12. Click **Pair & Connect**.

   Result: The away computer shows the home board.

For roles, multiple homes, `horizon home` on a computer with no display, and
error recovery, read [the Device Sync guide](guides/device-sync.md). For a
separate hub without a tailnet, read
[the self-hosted sync hub guide](guides/sync-hub.md).

## Get help

- [Keyboard and mouse](guides/keyboard-and-mouse.md)
- [Configuration](guides/configuration.md)
- [Browser panels](guides/browser-panels.md)
- [Remote hosts, machines and Device panels](guides/remote-hosts-and-device-panels.md)
- [Device Sync](guides/device-sync.md)
- [Platform support](platform-support.md)
- [Report a problem or ask a question](https://github.com/peters/horizon/issues)
