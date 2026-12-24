# Configuration

Horizon keeps its settings in one file on your computer. You change them in the
Settings window. This guide describes Horizon on `main`. Release v0.2.7 keeps its
settings in `~/.horizon/config.yaml` and does not have the settings store. See
[First steps](../first-steps.md) and [the platform support](../platform-support.md).

The commands in this guide use the name `horizon` for the program. After a source
build, the program is `target/release/horizon` in the repository folder.

## Change a setting

1. Push **Ctrl+Shift+Comma**, or **Cmd+Shift+Comma** on macOS. As an alternative,
   select **Menu** and then **Settings**.

   Result: The Settings window opens.

2. Select a page.
3. Change the setting.

   Result: The window shows **Unsaved changes, previewing live**.

4. Select **Save**, or select **Revert** to go back to the saved settings.

| Page | Contents |
| --- | --- |
| **General** | Theme, notifications, and window |
| **Workspaces** | Board layout, sidebar, and minimap |
| **Shortcuts** | Keyboard shortcuts |
| **Agents** | Agent panels and remote tmux sessions |
| **Presets** | Templates for new panels |
| **Secrets** | Secrets for local agent panels |
| **Browsers** | Remote browser providers and network routes |
| **Devices** | Apple TV receivers for a cast (Linux only) |
| **Developer** | Test of slow or unstable network links |
| **Advanced** | All settings as YAML text, and the reset |

On an away device with an active home, the window also shows pages of that home. For
your own pages, the button can then be **Save on this device**.

## Where the settings live

The settings store is `~/.horizon/settings.sqlite`. Horizon reads its settings
only from this file. The first change that you save creates it.

- The **Advanced** page shows the store as YAML text. You can edit the text there.
- `horizon --export-config settings.yaml` writes the settings to a YAML file. An
  export replaces an existing file at that path. If there is no store, the command
  stops with an error.
- Horizon does not read the export. To use it again, put its text on the **Advanced**
  page and select **Save**.
- If there is no store, Horizon imports an old `config.yaml` one time. It then
  keeps the old file as `config.yaml.imported-<time>`.
- If there is a store, a change in `config.yaml` has no effect.

To go back to the default settings:

> **CAUTION:** EXPORT YOUR SETTINGS FIRST. The reset removes all your settings, for
> example presets, browser providers, saved homes, and the names of your secrets.

1. On the **Advanced** page, select **Reset defaults**.
2. Select **Save**.

## Example

This text is a complete configuration for the **Advanced** page. Horizon uses the
default value for each key that you leave out. It ignores an unknown top-level key.
Keep the `version` line, because Horizon migrates a text without it.

```yaml
version: 19

appearance:
  theme: auto # auto, dark, or light

window:
  width: 1600 # normal size of a new session
  height: 1000

shortcuts:
  new_terminal: Ctrl+Shift+N
  zoom_in: Ctrl+Plus # use key names such as Plus, Minus, and Comma

features:
  start_maximized: true
  sidebar_accordion: false
  notifications: needs_you_and_done # off, needs_you, or needs_you_and_done
  when_window_closes: ask # ask, keep_running, or quit
  conversation_pty_width: fixed # fixed or follow_panel

remote_hosts:
  default_workspace: Remote Sessions
  vnc_port: 5900
  vnc_ports:
    build-box: 5901 # a different port for one host

presets: # the first preset is the default for a new panel
  - name: Shell
    alias: sh
    kind: shell
  - name: Claude Code
    alias: cc
    kind: claude
    args: ["--permission-mode", "auto"]
  - name: Build box
    alias: bb
    kind: ssh
    ssh_connection:
      host: build-box
      user: dev

workspaces: # templates for a new session
  - name: Backend
    cwd: ~/projects/api
    terminals:
      - name: Shell
        kind: shell
      - name: App
        kind: browser
        command: http://127.0.0.1:3000
```

Your `presets` list replaces the default list. For a text of version 12 or older, the
migration can add agent and browser presets that are not in it.

## Settings and defaults

### Window and appearance

| Key | Default | Function |
| --- | --- | --- |
| `appearance.theme` | `auto` | **Theme**: `auto` uses the theme of the system. |
| `window.width`, `window.height` | `1600`, `1000` | **Size on launch** for a new session. |
| `window.x`, `window.y` | not set | **Position on launch** for a new session. |
| `overlays.minimap_width`, `overlays.minimap_height` | `320`, `180` | Size of the minimap. |
| `features.start_maximized` | `true` | **Start maximized**. |
| `features.when_window_closes` | `ask` | **When the window is closed**: `ask`, `keep_running`, or `quit`. On Wayland, Horizon always quits. |
| `features.notifications` | `needs_you_and_done` | **Desktop notifications**: `off`, `needs_you`, or `needs_you_and_done`. On Linux, the program `notify-send` is necessary. |
| `features.zoom_text_boost` | `true` | **Readable panel text when zoomed out**. |

### Workspaces

| Key | Default | Function |
| --- | --- | --- |
| `features.organize_workspaces_on_session_load` | `true` | **Organize workspaces on session load**. |
| `features.sidebar_accordion` | `false` | **Accordion sidebar**: the sidebar expands one workspace at a time. |
| `features.sidebar_workspace_order` | `by_last_activity` | Order in the sidebar: `by_last_activity` or `manual`. |

### Agents

| Key | Default | Function |
| --- | --- | --- |
| `features.conversation_view` | `true` | **Conversation view for agent panels**. |
| `features.conversation_pty_width` | `fixed` | **Keep a wide terminal in agent panels**: see the text below. |
| `features.conversation_why_strip` | `true` | **Show why strip** above the conversation. |
| `features.conversation_auto_save_files` | `true` | **Save sent files automatically** in `Downloads/Horizon` on an away device, while the conversation is open. Pictures and files above 25 MB are not included. |
| `features.keep_agents_through_restart` | `false` | **Keep agent programs running when Horizon restarts**. |
| `features.restart_updated_agents` | `false` | **Restart agent panels after an agent update**, after two idle minutes. Linux only. |
| `features.watch_machine_sessions` | `true` | **Watch remote tmux sessions**. |

With `fixed`, an agent panel that uses the Conversation view keeps a terminal of at
least 120 columns and 30 rows. A narrow panel shows the terminal smaller. With
`follow_panel`, the terminal gets the size of the panel.

### Remote hosts, browser, and sync

| Key | Default | Function |
| --- | --- | --- |
| `remote_hosts.default_workspace` | `Remote Sessions` | Workspace for new SSH and VNC panels from the Remote Hosts overlay. |
| `remote_hosts.vnc_port` | `5900` | VNC port on the remote host. |
| `remote_hosts.vnc_ports` | empty | VNC port for one host. The key is the name in the Remote Hosts overlay or the SSH host name. |
| `browser.backend` | `chromium` | Browser engine: `chromium`, `firefox`, or `safari` (macOS only). |
| `browser.headless` | `true` | Chromium and Firefox have no window of their own. Safari always shows its window. |
| `browser.quality` | `60` | Picture quality of Chromium panels, 1 to 100. |
| `sync.enabled` | `true` | Device Sync is available. |
| `sync.mode` | `off` | Role of this computer: `off`, `home`, or `away`. Use the Device Sync setup to change it. |

For the browser settings, read [the browser panels guide](browser-panels.md). For
the sync settings, read [the Device Sync guide](device-sync.md).

### Shortcuts

The `shortcuts` section holds one key for each action. For the keys and their
defaults, read [the keyboard and mouse guide](keyboard-and-mouse.md).

- Use key names such as `Plus`, `Minus`, `Comma`, `Escape`, and `F11`.
- On macOS, `Ctrl` in the text is the Command key.
- Each shortcut must be different. If two shortcuts are the same, Horizon does not
  accept the text.

## Presets

A preset is a template for a new panel. The first preset in the list is the one that
**Ctrl+Shift+N**, or **Cmd+Shift+N** on macOS, opens. To change the order, move the
entries on the **Advanced** page.

| Field | Function |
| --- | --- |
| `name` | Name of the preset. This field is necessary. |
| `alias` | Short name for the command palette. |
| `kind` | Type of the panel. The default is `shell`. |
| `command` | Program for the panel. For a browser it is the address. For a device it is a loopback address with the VNC port, for example `127.0.0.1:5900`. |
| `args` | Arguments for the program. |
| `resume` | For agents only. `fresh` is the default. With `last`, a restored panel without a known session continues the last session in its folder. A new panel from a preset always starts a new session. |
| `ssh_connection` | `host`, `port`, `user`, `identity_file`, `proxy_jump`, `remote_command`, and `extra_args`. Only `host` is necessary. |

The kinds are `shell`, `ssh`, `command`, `browser`, `device`, `codex`, `claude`,
`open_code`, `agy`, `kilo_code`, `pi`, and `grok`.

These are the default presets, in their order:

| Preset | Alias | Arguments |
| --- | --- | --- |
| Shell | `sh` | none |
| Codex | `cx` | `--approve-for-me --no-alt-screen` |
| Claude Code | `cc` | `--permission-mode auto` |
| OpenCode | `oc` | none |
| Agy | `ag` | `--mode auto` |
| KiloCode | `kc` | none |
| Pi | `pi` | none |
| Grok | `gb` | none |
| Browser | `web` | none |

Horizon also adds a preset `SSH: <alias>` for each host in your SSH configuration,
unless a preset for that host exists.

## Automatic mode of the agents

In automatic mode, an agent does not ask you before each step. Horizon starts these
agents in that mode:

| Agent | Arguments that Horizon uses |
| --- | --- |
| Codex | `--approve-for-me`, if the installed Codex has this option |
| Claude Code | `--permission-mode auto` |
| Agy | `--mode auto` |
| Grok | `--permission-mode auto`, if the installed Grok has this option |

For Codex and Grok, Horizon adds the mode only if your shell is `bash`, `zsh`, `sh`,
`dash`, or `ksh`. OpenCode, KiloCode, and Pi start with their own defaults.

If you only remove these arguments from the preset, the agent still starts in
automatic mode. The preset must name a different mode:

> **CAUTION:** DO NOT USE AN OPTION THAT TURNS OFF THE CHECKS. With such an option,
> the agent can change or delete files and does not ask you.

1. Open the **Advanced** page.
2. Find the preset of the agent below `presets`.
3. Replace the mode in `args`.
4. Select **Save**.

   Result: New panels from this preset start in the mode that you set.

```yaml
presets:
  - name: Claude Code
    alias: cc
    kind: claude
    args: ["--permission-mode", "default"]
  - name: Codex
    alias: cx
    kind: codex
    args: ["--ask-for-approval", "on-request", "--no-alt-screen"]
```

Horizon does not add a mode if `args` already selects one, for example with these
options:

| Agent | Options |
| --- | --- |
| Codex | `--ask-for-approval`, `--sandbox`, `--profile`, `--full-auto`, `--yolo` |
| Claude Code | `--permission-mode`, `--dangerously-skip-permissions` |
| Agy | `--mode`, `--dangerously-skip-permissions` |
| Grok | `--permission-mode`, `--always-approve`, `--yolo` |

Horizon also adds no mode if the preset has a `command` of your own. For Codex, a
value for `approvals_reviewer` in the Codex `config.toml` has the same effect.

## Files in the folders of the agents

At each start, Horizon installs its skills for Claude Code, Codex, Grok, and Agy. It
also connects these agents to its browser tools. OpenCode, KiloCode, and Pi do not get
them. The skills are `horizon-browser`, `horizon-cast`, `horizon-device`,
`horizon-machines`, `horizon-mobile`, and `horizon-sync`.

| Agent | What Horizon writes |
| --- | --- |
| Claude Code | No skills and no settings. The plugin is in the state folder of Horizon. |
| Codex | `skills/horizon-*`, hooks in `hooks.json`, and the trust for these hooks in `config.toml`. All are in `~/.codex`. |
| Grok | `skills/horizon-*` and the server `horizon-browser` in `config.toml`. Both are in `~/.grok`. |
| Agy | `skills/horizon-*`, the server `horizon-browser` in `mcp_config.json`, and hooks in `hooks.json`. All are in `~/.gemini/config`. |

Horizon also makes lock folders with the name `.horizon-leases` in the folders of all
agents. When the last Horizon stops, it removes its skills and its hooks. If agent
programs continue without Horizon, the hooks stay. The lock folders and the server
entries for Grok and Agy stay.

To switch this off:

1. Select **Menu** and then **Quit Horizon**.
2. Start Horizon with this variable:

   ```bash
   HORIZON_AGENT_INTEGRATIONS=off horizon
   ```

   Result: Horizon writes nothing in the folders of the agents.

Claude Code panels then have no Horizon plugin. On Linux, Horizon also adds no desktop
entry. Horizon does not remove files from an earlier start.

## Launch flags

| Flag | Function |
| --- | --- |
| `--config <path>`, `-c <path>` | Use the store beside this path. For `work.yaml` the store is `work.settings.sqlite`. |
| `--new-session` | Start a new saved session from the settings. |
| `--ephemeral` | Do not save this session. |
| `--blank` | Start with an empty board. |
| `--profile-ui` | Record how long the operations of the user interface take. |
| `--profile-ui-file <path>` | Record the same data in a new file at this path. |
| `--export-config [<path>]` | Write the settings as YAML and stop. The default is the path of the configuration. |
| `--export-remote-profile <path>` | Write the remote browser profile without credentials and stop. |
| `--import-remote-profile <path>` | Add a remote browser profile to the settings and stop. |

`horizon home` has its own commands. Read [the Device Sync guide](device-sync.md).
Horizon ignores an unknown flag, and it has no `--help` flag.

## Environment variables

| Variable | Function |
| --- | --- |
| `HORIZON_HOME` | Absolute path of the state folder. The default is `~/.horizon`. |
| `HORIZON_AGENT_INTEGRATIONS` | `on` (default) or `off`. With a different value, Horizon does not start. |
| `HORIZON_WORK_RESUME_LIMIT` | Linux only: how many Claude Code panels continue their work without your action after a start. It applies to panels with **Continue work after restart**. The range is 0 to 32, and the default is 3. |
| `HORIZON_CHROMIUM_X11_DISPLAY` | X11 display for Chromium on Linux, for example `:99`. |
| `HORIZON_FIREFOX_X11_DISPLAY` | X11 display for Firefox on Linux. |
| `HORIZON_SYNC_ENABLED` | `1` or `0`. It replaces `sync.enabled`. |
| `RUST_LOG` | Log level. The default is `horizon=info,horizon_core=info`. The log goes to standard error. |
| `SHELL` | Program for shell panels. Without it, Horizon uses `/bin/zsh` on macOS and `/bin/bash` on Linux. |
| `CODEX_HOME`, `GROK_HOME`, `CLAUDE_CONFIG_DIR` | Folders of the agents, if they are not in the default place. |

For the X11 displays, read [the WebGL guide](linux-browser-webgl.md). For the
variables of a sync hub, read [the sync hub guide](sync-hub.md). Horizon sets
`HORIZON=1` in its shell, command, and agent panels.

## State folder

Horizon keeps its data in `~/.horizon`. To keep the data in a different folder, set
`HORIZON_HOME`:

```bash
HORIZON_HOME="$HOME/horizon-test" horizon
```

- If the folder does not exist, Horizon creates it with the mode `0700`.
- Horizon does not start if the path is relative, is not a folder, or is a symbolic
  link.
- Horizon does not start if the folder belongs to a different user, or if other users
  have access to it.
- Your home folder stays the same. Horizon still writes in the folders of the agents,
  unless `HORIZON_AGENT_INTEGRATIONS` is `off`.

| Path in the folder | Contents |
| --- | --- |
| `settings.sqlite` | The settings |
| `machines.json` | Your registered machines |
| `recent-folders.json` | The last folders that you used, 50 at most |
| `sessions/<id>/` | One saved session: `meta.yaml`, `runtime.sqlite`, and `transcripts/` |
| `browser-profiles/` | Browser profiles |
| `audit/browsers/` | Audit logs of browser panels |
| `runtime/` | Data of the Horizon that runs now |
| `integrations/` | Files for the agents |
| `diagnostics/ui/` | Records from `--profile-ui` |
| `sync-home.sqlite` | Data of a Device Sync home |
