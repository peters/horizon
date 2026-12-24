# Device Sync

Device Sync lets you run your work on one **home** and use it from one or more
**away devices** on Linux and macOS. This guide describes Horizon on `main`.
Release v0.2.7 does not have Device Sync; build a source build until the next
release. See [First steps](../first-steps.md) and
[the platform support](../platform-support.md).

## The home and away model

One computer is the **home**. It stays on and runs the terminals, the agents,
the machines, and the hub in the Horizon process. You do not need a separate
`horizon-hub` program, a URL, a manual token, or a device ID. A home can be a
Linux desktop, a Mac, or a computer with no display. A desktop home must stay
awake with Horizon open.

Each phone or other computer is an **away device**. It connects to a home, shows
the home board, and sends your actions to that home. An away device keeps a list
of paired homes and shows one board at a time. Your local workspaces stay on the
away device while you view a home board.

Horizon does not merge two boards, and it does not move a home to another
computer. To move work between computers, use Git. For the full list of sync
requirements, read [the sync contract](../architecture/sync-contract.md).

Both computers join the same tailnet with Tailscale. The home stores its hub
state in `~/.horizon/sync-home.sqlite` (`0600`) and listens only on `127.0.0.1`
and on the tailnet address of the computer. The tailnet encrypts the `ws://`
link between your devices.

Before you choose a role in **Device Sync**, Horizon starts no sync worker
thread and writes no sync file. If your computers cannot join the same tailnet,
use **Advanced setup** with [the self-hosted sync hub guide](sync-hub.md).

## Prerequisites

- A source build from `main` on the home and on each away device.
- Tailscale active in the same tailnet on the home and on each away device.

## Set up Device Sync in three steps

### Step 1: Use this computer as a home

You can start a desktop home from three places. Each entry shows the hint
*Access your local workspaces from your phone or another computer.*:

- The **Welcome** start page on an empty board.
- The **Device Sync** role chooser (**Sync** in the toolbar -> **Use this
  computer as a home**).
- The **Homes** list in **Device Sync** on an away device.

The home computer must stay awake with Horizon open while away devices use it.

1. On the home computer, click **Use this computer as a home** on the
   **Welcome** start page. As an alternative, click **Sync** in the toolbar and
   click **Use this computer as a home**.

   Result: Horizon starts the hub in the Horizon process and shows `Home` in
   the toolbar. If Tailscale is ready, Horizon shows the invitation card.

2. If Tailscale is not ready, follow the Tailscale recovery guidance in the
   popover.

   Result: Horizon hides the invitation card until this computer has a usable
   tailnet address. When Tailscale becomes ready, Horizon binds the tailnet
   address in the background and shows the invitation card automatically, with
   no Horizon restart.

3. Under **Add a device**, select **Full access** or **View & approve**:
   - **Full access** can type in terminals and can open, close, rename, and
     move panels.
   - **View & approve** can read the board and answer an active agent prompt.

   Result: If you change the role, Horizon cancels the previous pairing code
   and makes a new code for that role.

4. Examine the invitation card:
   - **Scan with Horizon on iPhone** appears above the QR code.
   - **Copy link** and the eight-character pairing code appear beside it.
   - The card shows the role and the 10-minute single-use expiry.
   - When the pairing code expires or pairs a device, the QR code goes away
     with it.

5. If you want to send one link to another computer, click **Copy link**.

   Result: Your clipboard holds a single-use pairing link
   (`horizon://pair?home=<host>&code=<code>`) that stops after 10 minutes.

#### Tailscale recovery states on a desktop home

Horizon checks the local Tailscale state, shows the `Tailscale needed` pill,
and shows guidance for each non-ready state:

- `Missing`: Tailscale is not installed. Click **Open tailscale.com/download**
  and install Tailscale on this computer.
- `Stopped`: The Tailscale service is stopped. Click **Start Tailscale** to
  start it.
- `SignedOut`: Tailscale is not signed in to a tailnet. Click **Sign in to
  Tailscale** to sign in.
- `LoopbackOnly`: Tailscale reports no usable tailnet address, so the home
  binds `127.0.0.1` only. Check Tailscale on this computer and click **Retry
  tailnet listener**.

Horizon hides the invitation card until a usable tailnet address is available.
Horizon checks Tailscale in the background (or when you click **Check again**)
and rebinds its listeners automatically when a tailnet address appears, with no
Horizon restart. If you switched from an away home and Tailscale is not ready,
click **Back to previous home** to return.

### Step 2: Connect the away device

> **CAUTION:** SEND A PAIRING CODE OR PAIRING LINK ONLY TO YOUR OWN DEVICE. A
> person with a **Full access** pairing code can type in the terminals of your
> home.

#### Connect an iPhone

1. Open Horizon on the iPhone.
2. Scan the QR code under **Scan with Horizon on iPhone**.

   Result: Horizon on the iPhone fills the home address and the pairing code.

3. Tap **Connect**.

   Result: Horizon opens Inbox on the iPhone, and the home lists the phone as
   `Online` under **Devices**.

#### Connect another computer

In guided setup, you can open a pairing link in a Horizon terminal. This
also works in a mirror panel. If the link is in another application, you can
paste it into **Device Sync**.

1. On the away computer, Ctrl-click the `horizon://pair` link. On macOS,
   use Command-click.

   Result: **Pair with this home?** shows the full address and the name of
   your device. The code stays hidden. An invalid link shows an error.

2. Check the address. If you do not recognize it, click **Cancel** or press
   Escape.

   Result: If you cancel, the current board stays open. Horizon does not
   send the code.

> **CAUTION:** **Pair & Connect** sends the code and your device name to
> that address. If you pair with a saved home again, the new access replaces
> the previous access for this device.

3. To open the home board, click **Pair & Connect**.

   Result: The home board opens, even if it has no workspaces. A green
   **Connected to _home name_** message confirms the live connection after
   Horizon saves the access token.

To paste a link or type a code, use the steps below.

1. On the away computer, click **Sync** in the toolbar. If you have a saved
   home, click the board name instead.

   Result: The **Device Sync** popover opens.

2. Click **Connect to a home** or **Add a home**.

   Result: The popover shows **Pairing code or pairing link**.

3. Paste the link into this field or type the eight-character code.

   Result: A link opens the same confirmation as a terminal click. A code
   lets you select the home under **Home**. If the home is absent, click
   **Type an address instead** and type the address.

4. Check the home address and **Name of this device**.

   Result: A link keeps its address even if the list of homes changes.
   You can change the name of this device.

> **CAUTION:** Continue only if this is your home. A new pairing replaces
> the previous access for this device at the same address.

5. Click **Pair & Connect**.

   Result: Horizon saves a private `0600` token file and shows the live
   home board. If the home refuses the code, get a new link from the home.

### Step 3: Work on the home board

The toolbar shows one Device Sync control. Its left part names the board that
the window shows (`<home>`, for example `cloud-node`, or **Local**). Its right
part shows the state of the connection. Each mirror panel shows `On <home>` in
its header.

A mirror panel scales the full source terminal screen to fit the panel without
a size change on the source terminal. That rule keeps agent panels on the home
from a full redraw when you view them on a smaller display.

- **Search across all terminals** finds text inside mirror panels on the home
  board.
- The Workspaces sidebar and the panel headers show the agent panels and
  attention states (`Needs you`, `Working`, `Done`) of the home.
- The **Machines** section in the sidebar shows the machines of the home. With
  **Full access**, you can open a panel on a home machine without SSH keys on
  the away device.
- A panel kind without a live mirror shows a read-only placeholder on the home
  board.

## Work on an away device

### Read the hub latency graph

On a connected away device, the Device Sync control in the toolbar shows the round-trip time to the hub in milliseconds while the window shows the home board. Click the control to see the **CONNECTION TO `<HOME>`** section.
Select **2m** for recent pings or **15m** for a longer view. The left side shows the current round-trip time and the count of missed pings. The right side shows a sparkline of the history. Point at a dot to read its time and latency.
A cross marks an unanswered ping. A hatched band shows when the hub connection was offline.
The missed count includes completed pings. TCP can retransmit a packet before the hub replies.

Horizon keeps the graph in memory while this device monitors the same hub.
An automatic reconnect or **Retry** keeps the history. Switching homes or restarting Horizon starts a new graph.

### Switch between the home board and the local board

1. Click the Device Sync control in the toolbar.

   Result: The list **Show in this window** shows one row for each saved home
   and one row for **Local**. A mark shows the row of the board on screen.

2. Click **Local** to view the local workspaces of the away device.

   Result: The control shows **Local**, then the name of the home with the
   state of its connection.

3. Click the row of the home to return to the home board.

### Move or resize a home panel

With **Full access**, drag a mirror panel or its resize corner as you do with a
local panel. When you release the pointer, the home panel gets the same
position and size, and the home terminal gets the rows and columns of the new
size. With `features.conversation_pty_width` set to `fixed` (default) and
`features.conversation_view` on, an agent panel that entered Conversation view
keeps at least 120 columns by 30 rows. All away devices then show the new
layout. The terminal grid does not depend on the screen resolution of the
device.

### Fit one terminal to the away device

1. Click **Fit** in the mirror panel header (or open the menu of the mirror
   panel and select **Fit to this device**).

   Result: The source terminal on the home takes the size of the mirror panel
   while you work, and the header control shows **Fitted**.

2. Click **Fitted** (or select **Release fit** in the panel menu) to release
   the terminal.

   Result: The source terminal on the home gets its original size back.

### Close a mirror panel

- On a **Full access** device, each close control of a mirror panel closes the
  panel on the home: the close button in the title bar, the close button in
  the sidebar, **Close on home** in the panel menu, and **Close all panels** of
  a mirror workspace. The home stops the terminal or agent session, and the
  panel goes away on the home and on every device. The home and the devices
  thus keep the same panels.
- When the home is offline, the close button on a **Full access** device hides
  the mirror panel on this device only. It shows under **Dismissed mirrors**,
  and the panel continues to run on the home. The hide lasts until Device Sync
  starts again on this device.
- On a **View & approve** device, the close button hides the mirror panel on
  this device only. To show all dismissed mirror panels again, open the Device
  Sync popover and click **Reopen all** in the **Dismissed mirrors** row. To
  show one mirror panel, click **Dismissed mirrors**, the count pill, or the
  chevron button to open the list, then click **Reopen**.
- Each time Device Sync starts on a **Full access** device, at the start of
  Horizon or after a change to the sync settings, all hidden mirror panels show
  again. This includes the mirror panels that an older build hid.

> **CAUTION:** ON A **FULL ACCESS** DEVICE, CLOSE A MIRROR PANEL ONLY WHEN YOU
> WANT TO STOP THAT PANEL ON THE HOME. The close stops the source terminal or
> agent session on the home for every device.

### Restart a mirror panel

The program of a mirror panel runs on the home. **Restart** of an agent panel
and **Reconnect** of an SSH panel thus run on the home, not on this device.

- On a **Full access** device, open the menu of the mirror panel and select
  **Restart** (or **Reconnect**). The home stops the program and starts it
  again in the same panel. An agent resumes its saved conversation. The mirror
  panel shows the new program on every device.
- On a **View & approve** device, the command changes nothing. A notice tells
  you that the device can only view.
- When the home is offline, the command changes nothing. A notice tells you to
  restart the panel when the home is connected again.
- A home with an older Horizon version refuses the command. Update Horizon on
  the home.
- When the hub has an older Horizon version, the command changes nothing. A
  notice tells you to update Horizon on the hub.

### Answer prompts with View & approve

An away device with the **View & approve** role cannot send terminal keystrokes
or change panels and workspaces. When an agent panel on the home waits on an
active prompt, you can approve or reject that prompt from its mirror panel.

### Switch homes, add a home, or unpair a home

Open **Device Sync** on a connected away device. The list **Show in this
window** shows the saved homes:

- The connected home shows `Home · N workspaces · N panels` and the hub
  latency. Each other home shows `Ready · last used <time>` or
  `Not reachable · last used <time>`.
- Click the row of another home to disconnect from the current home and
  connect to that home.
- Click **Add a home** below the list to pair an additional home.
- Click **Use this computer as a home** (*Access your local workspaces from
  your phone or another computer.*) to turn this away device into a local home.

Before Horizon switches an away device to a local home, it identifies the local
board and asks for approval. The local home shares only the local board of this
computer. Horizon keeps your saved homes so you can connect to them again after
**Stop being home**. If you cancel, or if home setup fails, Horizon leaves the
previous board available.

> **CAUTION:** UNPAIR A HOME ONLY WHEN THIS DEVICE NO LONGER NEEDS IT.
> **Unpair** deletes the saved token for that home on this away device.

1. Open **Device Sync** on the away device.
2. Click **Unpair `<home>`** (for example **Unpair cloud-node**).

   Result: Horizon deletes the local token file for that home and removes the
   home from the list.

## Manage the home

On the home, the toolbar control shows `Home` (or `Home · N` when `N` away
devices are online), and the **Device Sync** pill shows `Home` or
`Home · N online`.

Each row under **Devices** shows the device name, the role (**Full access** or
**View & approve**), the state (`Online` or `Last seen <time>`), and
**Revoke**.

- Click **Add a device** to show a new eight-character pairing code.
- Click **New code** to cancel the active pairing code in view and make a new
  one.
- After 20 failed attempts with a pairing code, the home cancels all active
  pairing codes at once. Click **New code** on the home to make a fresh code.

> **CAUTION:** REVOKE OR STOP THE HOME ONLY WHEN AWAY DEVICES CAN DISCONNECT.
> **Revoke** removes access for that device at once, and **Stop being home**
> disconnects all online away devices.

- To remove one away device, click **Revoke** on its row. Horizon disconnects
  its session at once and removes its row.
- To turn off home mode, click **Stop being home** and then **Stop home**.
  Horizon disconnects online away devices and stops the hub in the process. If
  this computer has saved homes, **Device Sync** shows **Homes** in `Not
  connected` state so you can connect again; otherwise it returns to `Not set
  up`. Paired device records remain in `~/.horizon/sync-home.sqlite`.

## Keep the name of the home and its devices

### Keep the tailnet name of the home

A pairing link holds the tailnet name of the home (for example
`cloud-node.example.ts.net`), and each away device saves that address. Set the
final name before the first device pairs.

> **CAUTION:** DO NOT CHANGE THE TAILNET NAME OF A HOME THAT HAS PAIRED DEVICES.
> Each away device then shows the home as `Not reachable`.

1. In the Tailscale admin console, open the **Machines** page.
2. Open the menu of the home and select **Edit machine name**.
3. Clear **Auto-generate from OS hostname**, type the name, and save.

   Result: The name stays the same when the host name of the computer changes.

If the name changed by accident, give the home its old name again. The saved
pairings then work again. As an alternative, pair each device again with a
new pairing code at the new name. Then unpair the saved home that has the old
name on each device ([Switch homes, add a home, or unpair a home](#switch-homes-add-a-home-or-unpair-a-home)).

### Pair a device again

The home keeps the device ID of each away device that it paired. A device
with a device ID that the home holds can pair again with a new pairing code,
also after **Revoke**. The home then does these things:

- It keeps one row for the device and gives the row the role of the new code.
- It cancels the earlier token of the device at once and closes a session
  that uses that token.

A pairing code gives access to the home. Show a pairing code only to a person
who can use the home with that role. A wrong, expired or used pairing code
changes nothing on the home.

### Remove a lost away device

> **CAUTION:** REMOVE ONLY THE DEVICE THAT IS LOST. These steps remove its
> access to the home at once.

1. In the Tailscale admin console, remove the device on the **Machines** page.

   Result: The device has no network path to the home.

2. On the home, click **Revoke** on the row of the device, or run
   `horizon home revoke <device>`.

   Result: The home cancels the token of the device. The device cannot
   connect again without a new pairing code from the home.

3. If the device has an SSH key for the home, remove its public key from the
   home.

Use an away device only if its disk is encrypted. A device with **Full
access** can type in the terminals of your home.

## Run a home on a computer with no display

On a Linux or macOS node with no display (for example `cloud-node`), `horizon
home` runs the Horizon state loop with no window and no GPU. It keeps panels,
agents, attention states, machines, and sync active. For architecture details,
read [Home workstation with no window](../architecture/headless-home.md).

### Start and manage `horizon home`

1. On the computer with no display, start the home:

   ```bash
   horizon home
   ```

   Result: Horizon starts the home on `127.0.0.1` and on the tailnet address
   (for example `cloud-node.example.ts.net`), and prints a **Full access**
   pairing code and pairing link.

2. To make a new **Full access** pairing code while the home runs, run:

   ```bash
   horizon home code
   ```

   Result: The command prints a new eight-character pairing code, the pairing
   link, and a QR code as text blocks so another device with a camera can read
   it.

3. To make a **View & approve** pairing code instead, run:

   ```bash
   horizon home code --view-and-approve
   ```

   Result: The command prints a single-use **View & approve** pairing code, the
   pairing link, and a QR code as text blocks.

4. To list paired devices with their roles and online states, run:

   ```bash
   horizon home devices
   ```

   Result: The command prints each paired device, its role, and its state.

> **CAUTION:** REVOKE ONLY THE DEVICE THAT YOU WANT TO DISCONNECT. The command
> cancels that device's token and closes its live connection at once.

5. To revoke a paired device, run:

   ```bash
   horizon home revoke travel-laptop
   ```

   Result: The home revokes `travel-laptop` and disconnects it at once.

6. To stop the home process cleanly, run:

   ```bash
   horizon home stop
   ```

   Result: The home saves its runtime state, disconnects away devices, and
   exits.

### Pair an away device from a shell

Use `horizon home join` on an away device when no person can click **Pair &
Connect**, for example in an SSH session.

1. Close Horizon on the away device.
2. Run the command with the pairing link from the home. Put the link in single
   quotes.

   ```bash
   horizon home join 'horizon://pair?home=<host>:<port>&code=<code>' --name travel-laptop
   ```

   Result: The command prints `Paired travel-laptop with <home> (Full access).`
   in less than 30 seconds. It does not print the pairing code or the token.
   On a slow link, `<home>` can be the address of the home. The command then
   waits at most five seconds more and prints `The name of the home is <name>.`
   If no name comes, the pairing is complete and Horizon sets the name later.

3. Start Horizon on the away device.

   Result: Horizon shows the home board with no pairing step.

You can use `--home <host>[:<port>] --code <code>` as an alternative to the
link. The command stops before it uses the pairing code in these conditions:

- A Horizon window or a `horizon home` uses the same settings.
- The computer is a home.
- The computer is already paired with that home address. `--replace` skips
  this check. Use it to pair the computer again with a new pairing code, for
  example after a revoke. The home then replaces the token of the computer.
- Other users can open the Horizon folder. Run `chmod 700 ~/.horizon`.

### Restart a home

A restart of the home service ends the agent programs, unless the setting
`features.keep_agents_through_restart` is on. Read
[the holder of a panel](../architecture/panel-holder.md) for the rules of that
setting. A restart of the computer always ends each program on the home. After
the start, each agent panel resumes its saved conversation and waits for
input. Tell each agent session that the restart occurred and that it must
continue.

### Keep `horizon home` active after logout and restart

When a user service manager is available, `horizon home` installs and starts a
user service automatically:

- On Linux, `horizon home` writes
  `~/.config/systemd/user/horizon-home.service` (or
  `horizon-home-<hash>.service` when `HORIZON_HOME` or `--config` points
  outside `~/.horizon`) running `horizon home run`, enables and starts it with
  `systemctl --user`, and attempts `loginctl enable-linger`. If your account
  requires manual linger approval, run:

  ```bash
  loginctl enable-linger "$USER"
  ```

  Result: Your `systemd` user manager stays active after logout and starts the
  home service after a reboot.

- On macOS, `horizon home` writes
  `~/Library/LaunchAgents/io.horizon.home.plist` (or
  `io.horizon.home.<hash>.plist` for a non-default home) running
  `horizon home run` with `RunAtLoad` and `KeepAlive`, and loads it with
  `launchctl`.

- On computers without a user service manager (such as minimal containers), or
  when you pass `horizon home --no-service`, Horizon starts a detached
  background process instead.

- `horizon home stop` stops the home cleanly and removes its installed user
  service file.

## Let an agent rent and set up a home

Horizon bundles the `horizon-sync` and `horizon-machines` skills for Claude
Code, Codex, Agy, and Grok. An agent inside Horizon can prepare a home for you
from your already-authenticated cloud CLI (`hcloud`, `aws`, `gcloud`, or `az`)
or on an existing Linux or macOS machine over SSH:

1. Ask your agent in Horizon to rent a Linux VM and set it up as a Horizon Home
   over Tailscale (or to set up an existing SSH host as a home).
2. Confirm the provider, region, machine size, reported price, and host name
   before the agent creates a paid cloud VM.
3. If your shell does not export Tailscale OAuth credentials, click the
   one-time Tailscale login link that the agent returns so the VM joins your
   tailnet under your account.
4. When the agent finishes, it verifies `http://<tailscale-ip>:8787/sync/probe`
   and gives you the eight-character pairing code and `horizon://pair?...`
   link.
5. Open **Device Sync** → **Connect to a home**, select the discovered home,
   enter the code, and click **Pair & Connect**.

The agent never copies your local SSH private keys, cloud credentials, or
`.env` files onto the rented home, never opens port `8787` on a public cloud
firewall, and verifies `SHA256SUMS.txt` before installing a downloaded release
binary.

A home on a rented VM holds your live agent sessions.
[The home recovery ADR](../architecture/home-recovery.md) gives the backup
and unlock design and its limits. Ask your agent to do the tests of
[the home recovery procedure](../testing/procedures/home-recovery.md) after
the setup and before a planned absence.

## Control states and error recovery

A failed connection never shows as a neutral `Sync`. Every state of the toolbar
control and **Device Sync** popover has one clear meaning:

| Toolbar control | State | Popover pill | Popover text and action |
|---|---|---|---|
| `Sync` | **Not set up** | `Not set up` | No home and no pairing. Horizon starts no sync thread and writes no sync file. |
| `Sync` | **Not connected** | `Not connected` | Saved homes exist on this device after **Stop being home**. Select a saved home in **Homes** to connect again. |
| `Sync...` | **Connecting** | `Connecting...` | Pairing or a reconnect is in progress. |
| `Home` or `Home · N` | **Home** | `Home` or `Home · N online` | On the home. `N` is the count of online away devices. |
| `<home>` | **Connected to a home** | `Connected` | On an away device. The label is the name of the home (for example `cloud-node`). |
| `<home> · Offline` | **Home is offline** | `Offline` | The board stays, with the last output of each panel. Start Horizon or `horizon home` on the home. |
| `Sync · Error` | **Code is expired or wrong** | `Error` | "This code does not work. Make a new code on the home." Click **New code** (or run `horizon home code`) on the home and pair again. |
| `Sync · Error` | **Home removed this device** | `Error` | "The home removed this device. Pair again to connect." Make a new pairing code on the home and pair the device again. Read [Pair a device again](#pair-a-device-again). |
| `Sync · Error` | **Home is not reachable** | `Error` | "Cannot reach `<home>`. Make sure that Tailscale is on." Start Tailscale on both computers and click **Retry**. |

The popover also shows these status banners below its header when attention is
needed:

- **Cannot reach `<home>`** ("Make sure that Tailscale is on.") — start
  Tailscale on this away device and on the home, then click **Retry**.
- **`<home>` is offline** ("You see its last output. The board connects again
  when the home starts.") — start Horizon or `horizon home` on the home.
- **Tailscale needed** (`Missing`, `Stopped`, `SignedOut`, or `LoopbackOnly`)
  — follow the Tailscale recovery guidance in the popover. Horizon hides the
  invitation card until a usable tailnet address appears, then rebinds
  automatically with no Horizon restart.

Horizon handles `horizon://pair` clicks inside its terminals. It adds no URL
handler to the platform. For a link outside Horizon, paste the link into
**Pairing code or pairing link** in **Device Sync** or use `horizon home join`.

## Advanced setup with a separate hub

If your computers cannot share a tailnet, open **Device Sync** and click
**Advanced setup** at the bottom of the first view. **Advanced setup** opens
the form for a separate `horizon-hub` program reached through an SSH tunnel or
a TLS reverse proxy. A setup with a separate hub continues to work after an
update with no extra step. Read [the self-hosted sync hub guide](sync-hub.md).
