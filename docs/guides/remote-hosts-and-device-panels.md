# Remote hosts, machines and Device panels

Horizon opens terminals and desktops of other computers as panels on your board. This
guide describes Horizon on `main`. Release v0.2.7 has Remote Hosts with SSH panels only.
It does not have the Machines list, workspaces on a machine, or Device panels. Build a
source build until the next release. See [First steps](../first-steps.md) and
[the platform support](../platform-support.md).

On macOS, use Cmd instead of Ctrl and Option instead of Alt in this guide.

## Open a host

You need the `ssh` program and a login that works for the host.

> **CAUTION:** DO NOT ACCEPT AN UNKNOWN HOST KEY. At the first SSH connection, compare the
> fingerprint with the fingerprint from the owner of the host.

1. Push Ctrl+Shift+H, or click **Menu** and then **Remote Hosts**.

   Result: The Remote Hosts overlay opens.

2. Type a part of the host name, for example `build`.
3. Push Tab to change between **SSH** and **Desktop**. **SSH** is the default.
4. In the **in** list, select the workspace for the new panel.
5. Push Enter.

   Result: SSH mode opens a terminal. Desktop mode opens the
   [screen of the host](#open-the-screen-of-a-host).

### Open the screen of a host

In **Desktop** mode, the button at the end of the row tells what Enter or a click on the selected row does.

| Button | Function |
|---|---|
| **Open desktop** | Opens the screen in Horizon, also when it is locked. |
| **Allow desktop** | Asks you one time for permission. |
| **Open VNC** | Opens a [Device panel](#open-a-device-panel) through SSH. |

> **CAUTION:** THE PERMISSION IS FOR ALL YOUR DEVICES WITH FULL ACCESS. They can then see
> and control the host until you select **Stop allowing desktop** in the right-click menu.

After **Allow and open**, Horizon examines the host and opens its screen. If you close the
overlay before the end, Horizon keeps the permission but does not open the screen. If a
step fails, Horizon shows the reason and keeps no permission.

The host and your computer need Linux on the same type of processor. The host needs
Tailscale SSH and a user who is signed in to GNOME 50 on Wayland. The network must permit
TCP port 33589 from your devices to the host. **Open VNC** shows for a host that is not on
your Tailscale network, has a different system, or has a tag for a different processor.

### Where the hosts come from

Horizon reads `machines.json` in the Horizon folder, `~/.ssh/config` and
`tailscale status --json`. It refreshes the list each minute while the overlay is open.

To add a host, write a `Host` entry in `~/.ssh/config`. Horizon ignores `Include` lines and
names with `*` or `?`. From an entry, it reads only `HostName`, `User`, `Port`,
`IdentityFile`, `ProxyJump` and `RemoteCommand`.

Tailscale is optional. Horizon finds it only if the `tailscale` command is on `PATH`. If
Tailscale is installed, it must run. If it does not run, the complete list can stay empty
or old.

The table shows the alias, IPv4 address, tags, hostname, online status and last seen time.
Only Tailscale gives the status and the last seen time. Click the arrow of a row to see its
details and **Connection history**.

### Search and keys

The filter ignores uppercase and lowercase. It compares your text with the name, SSH host,
hostname, system (OS), source, status, tags and IP addresses.

| Input | Function |
|---|---|
| `dev@build` | Finds `build` and uses `dev` as the SSH user. |
| `build:5901` | Finds `build` and uses VNC port 5901. |
| Up, Down, Enter | Select a host and connect. |
| Alt+Up, Alt+Down | Select a different workspace. |
| Alt+D | Do **Set default** for the selected workspace. The name of the workspace must be unique. |
| Alt+P | Add the host to the Machines list, or remove it. |
| Escape | Close the overlay. |

### Right-click menu of a host

| Action | Function |
|---|---|
| **Open over SSH**, **Open over VNC** | Opens the host in that mode. |
| **Open tmux Shell** | Opens a shell in a tmux session on the host. |
| **Open Claude Code in tmux**, **Open Codex in tmux** | Starts the agent in a tmux session on the host. |
| **Place workspace here** | Puts the workspace in the **in** list on this host. |
| **Pin to Machines**, **Remove from Machines** | Adds the host to `machines.json`, or removes it. |
| **Open desktop**, **Allow desktop**, **Stop allowing desktop** | Opens the screen, or changes its permission. |
| **Save SSH shortcut**, **Save VNC shortcut** | Saves a preset with the name `SSH: <host>` or `VNC: <host>`. |

A saved shortcut replaces a preset with the same name. You can then open the host from the
command palette (Ctrl+Shift+K). A VNC shortcut keeps the port that you used.

### Defaults

Edit these settings as text in **Settings** > **Advanced**. Then click **Save**.

| Setting | Default | Function |
|---|---|---|
| `remote_hosts.default_workspace` | `Remote Sessions` | The workspace for new remote panels. Horizon makes it at first use. |
| `remote_hosts.vnc_port` | `5900` | The VNC port of each host that has no entry in `vnc_ports`. |
| `remote_hosts.vnc_ports` | Empty | The VNC port for one host alias or SSH host name, for example `build: 5901`. |

A port in the filter has priority over these settings. If you changed Settings, click
**Save** or **Revert** before you use **Set default** or save a shortcut.

## Keep a terminal open with tmux

A tmux panel runs in a tmux session on the machine. The machine must have tmux. Agents
also need their own program and login on the machine.

- **When you quit Horizon:** The session continues. The next start attaches to it.
- **When the connection fails:** Horizon connects again after 3, 6, 12 and 24 seconds, and
  then each 30 seconds. To connect now, push Ctrl+Shift+R.

A plain SSH panel does not connect again after a failure or a restart of Horizon. Push
Ctrl+Shift+R to start a new connection. The programs in the old connection can stop.

> **CAUTION:** CLOSE A TMUX PANEL ONLY WHEN ITS WORK IS COMPLETE. When you close the
> panel, Horizon stops the tmux session that it made and the programs in it.

Horizon cannot stop the session if the machine is offline or if the SSH login asks for a
password. The session then continues on the machine.

## Put a workspace on a machine

New shell, command and agent panels of the workspace then open in tmux on the machine.
Panels that are already open stay where they are. Browser panels and Device panels do not
move to the machine. You can select each host that the Remote Hosts overlay shows.

1. Right-click the workspace in the sidebar.
2. Below **Place**, select the machine.

   Result: New terminal and agent panels open on the machine.

To set the folder where new panels start:

1. Right-click the workspace again.

   Result: A check mark shows at the machine.

2. Type an absolute path in **Remote folder**.
3. Click **Apply**.

To go back, select **This computer** below **Place**. The text **(gone)** shows that the
machine is not in the host list. New terminal and agent panels then do not open until the
machine is in the list again or you select a different place.

## Use the Machines list

The **MACHINES** list is at the bottom of the sidebar. It shows when it has one machine or
more. A machine comes from one of these sources:

- **Pin to Machines** in the Remote Hosts overlay.
- An agent that uses the `machine` MCP tool.
- A paired home in [Device Sync](device-sync.md).

Horizon keeps your machines in `~/.horizon/machines.json`, or in the folder that
`HORIZON_HOME` gives. The file can hold 64 machines. It has no field for a password.

| Part of the row | Information |
|---|---|
| Dot | Green: connected. Yellow: Horizon connects. Red: disconnected. No color: no terminal is open. |
| Second line | The task and size. Without a task: the size and place, the provider or the SSH address. |
| Badge | The time since the start and the cost to now, or the hourly price. |
| **Idle** badge | The rented machine is connected, but no agent works or waits for you. |
| Session rows | The tmux sessions, with **Needs you**, **Working** or **Done** for agents. |

Horizon calculates the cost from the price in `machines.json`. It does not read the bill
of the provider.

Click a machine to go to its open panel. If no panel is open, Horizon opens a tmux shell.
Click a session row to attach to that session. A session that Horizon did not make
continues when you close its panel.

Right-click a machine for the tmux actions, **Place active workspace here** and the
actions below. A machine of a paired home has only the tmux actions.

Horizon watches the tmux sessions of a maximum of eight machines. The SSH login must work
without a password prompt, and the host key must already be in `known_hosts`. To stop this,
set **Watch remote tmux sessions** to off in **Settings** > **Agents**.

### Forward a port to a browser panel

Use this procedure to see a web server that runs on the machine. The SSH login must work
without a password prompt, and you must already trust the host key. You also need a browser
for [browser panels](browser-panels.md#engines).

1. Right-click the machine.
2. Select **Forward port to Browser…**.
3. Type the port of the web server, for example `3000`.
4. Click **Forward & Open**.

   Result: A browser panel shows the web server.

The forward listens only on `127.0.0.1` of your computer. It uses the same port number if
that port is free, or a different free port. You can have 16 forwards at the same time.
Click `×` on the forward to stop it. All forwards stop when Horizon closes.

### Remove a machine

**Remove machine** removes the machine from `machines.json` and stops its port forwards.
It does not stop tmux sessions, and it does not delete the machine at the provider.

> **CAUTION:** DELETE A RENTED MACHINE AT THE PROVIDER. **Remove machine** does not stop
> the cost. A machine that you remove only from the list continues to cost money.

## Let an agent rent a machine

Horizon installs the `horizon-machines` skill for Claude Code, Codex, Agy and Grok. The
skill uses the command-line tool and the account that you have at the provider. Horizon
does not call the provider and does not keep its credentials.

The skill supports Hetzner Cloud (`hcloud`), AWS (`aws`), Google Cloud (`gcloud`), Azure
(`az`) and RunPod (`runpodctl`).

> **CAUTION:** A RENTED MACHINE COSTS MONEY UNTIL YOU DELETE IT. Read the type and the
> price before you approve. A stopped machine can also cost money.

1. Install the tool of your provider.
2. Log in with the tool from a terminal.
3. Tell the agent what you need, for example "Rent a small Linux machine for builds".
4. Read the provider, region, type, price and name that the agent shows.
5. If the agent shows no price, find the price at the provider.
6. If the data is correct, tell the agent to continue.

   Result: The agent makes the machine and adds it to the Machines list.

The skill tells the agent to wait for your approval before it makes or deletes a machine.
This is an instruction to the agent, not a lock in Horizon. Set a cost limit at the
provider if you need one.

> **CAUTION:** COPY YOUR DATA BEFORE YOU DELETE A MACHINE. The deletion removes the
> machine and the files on it. You cannot get them back.

1. Tell the agent to delete the machine, and give its name.
2. If the agent shows the correct name, approve the deletion.

   Result: The agent deletes the machine and removes it from the Machines list.

3. Examine the provider console for resources that remain.

## Open a Device panel

A Device panel shows a desktop from a VNC server. The address must be a loopback IP
address and a port, for example `127.0.0.1:5900` or `[::1]:5900`. Horizon refuses host
names and other IP addresses.

The VNC server must accept a connection without a VNC password. For a different computer,
Horizon connects with `ssh -W` to `127.0.0.1` of that host. Thus, the VNC server does not
need an open network port. The SSH login must work without a password prompt.

> **CAUTION:** LET THE VNC SERVER LISTEN ONLY ON `127.0.0.1`. Without a password, each
> person who can connect to its port can control the desktop.

| Method | Procedure |
|---|---|
| Remote Hosts | Trust the host key with one SSH connection. Then right-click the host and select **Open over VNC**. |
| Preset | In **Settings** > **Presets**, click **New preset**. Select the kind **Device**. Type the **VNC address**. Click **Save**. Open the preset from the command palette. |
| Agent | Ask Claude Code, Codex, Agy or Grok in the workspace to open the desktop. The agent uses the `device_panel` MCP tool. |

The preset shows a desktop on this computer. For a remote desktop, use
**Save VNC shortcut** in the Remote Hosts overlay.

### Control the desktop

A Device panel is read-only when it opens.

1. Set **Interact** to on.
2. Click the image.

   Result: Your mouse and keyboard control the desktop.

3. To release the keyboard, click outside the image.
4. To stop all input, set **Interact** to off.

The desktop also gets the Escape key. Horizon cannot see if a VNC server ignores input. If
your input has no effect, examine the settings of the server.

### Change the view

The zoom selector has **Fit** and steps from 25% to 400%. You can also pinch, or hold Ctrl
and scroll, over the panel. Open **View controls** for these settings:

| Control | Range | Function |
|---|---|---|
| **Maximum fps** | 1 to 30 | Limits the frame rate of the image. |
| **Image limits** | 1 to 8192 pixels for each side | Limits the size of the image in Horizon. |
| **Viewport** and **Apply viewport** | A part of the desktop | Shows only that part. |
| **Whole desktop** | Not applicable | Shows the full desktop again. |

These controls do not change the resolution of the remote desktop.

### Make a screenshot or a recording

- **Copy screenshot** copies the full desktop to your clipboard.
- **Record video** starts a recording of the full desktop. **Stop recording** stops it.
- **Copy video path** copies the path of the WebM file.

A recording has a maximum of 5 frames each second and no sound. It stops after five minutes,
at 256 MiB, or when the connection stops. Horizon keeps the last four recordings of the
panel. Copy a recording to a different folder before you close the panel or quit Horizon.

### Connect again

After a restart of Horizon, a Device panel shows **Stopped**. Click **Reconnect** to show
the desktop. Use the same button after a connection failure.

### What an agent can do

| An agent can | An agent cannot |
|---|---|
| Open, list, show, hide and close Device panels in its workspace. | Set **Interact** to on, or send input through the panel. |
| Make screenshots and recordings. | Change a panel that a different agent owns. |
| Read the connection status and connect again. | Trust a host key. |

When an agent closes the panel, the remote desktop continues to run. Horizon keeps the last
eight screenshots that agents make of each panel. It deletes them when the panel closes or
when you quit Horizon.

### Limits

- Horizon does not send a user name or a password to a VNC server.
- A Device panel has no sound.
- Horizon does not share clipboard text with the desktop.
- A desktop can have a maximum of 8,294,400 pixels, for example 3840 × 2160.
