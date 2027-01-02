# Browser panels

A browser panel shows a real browser page on the board. You and your agents use
the same page. This guide describes Horizon on `main`. Release v0.2.7 does not
have browser panels. To use them, build Horizon from source. See
[First steps](../first-steps.md) and [the platform support](../platform-support.md).

## Open a browser panel

1. Install a browser from [the engine table](#engines).
2. Hold Ctrl (Cmd on macOS) and double-click an empty area of the board.
3. Click **Browser**.

   Result: A browser panel opens.

4. Type an address in the address bar.
5. Push Enter.

You can also push Ctrl+Shift+K (Cmd+Shift+K on macOS) and type `web`. To open a
page in each new session, add a panel to the `terminals` list of a workspace in
the settings. The entry needs a `name`, `kind: browser` and the address in
`command`.

Put the YAML of this guide in **Settings** > **Advanced**, then click **Save**.
The editor shows your present settings. If a key is already there, change its
value or add the new lines below it. Do not write the same key two times. If
`{}` or `[]` follows the key, replace it with the new lines. Horizon keeps the
settings in `~/.horizon/settings.sqlite`.

## Engines

The engine picker in the toolbar selects the engine. The default is Chromium. If
your Mac has only Safari, select **Safari** in the engine picker.

| Engine | Platforms | What it needs |
|---|---|---|
| Chromium | Linux, macOS | Chrome, Chromium, Brave or Edge. Horizon looks on `PATH`, and on macOS also in `/Applications`. |
| Firefox | Linux, macOS | Firefox, and `geckodriver` on `PATH`. |
| Safari | macOS | `safaridriver`. Run `safaridriver --enable` one time. Horizon does not run it for you. |

Chromium starts without a window. On Linux, Firefox starts on a private display
when `Xvfb` is installed. For WebGL, see
[Linux browser WebGL on a private X11 display](linux-browser-webgl.md).

### Engine settings

Each key is optional and goes below `browser:`.

| Key | Default | Function |
|---|---|---|
| `backend` | `chromium` | The engine of a new panel: `chromium`, `firefox` or `safari`. |
| `command`, `firefox_command`, `geckodriver_command`, `safaridriver_command` | none | The path of each executable. Without a path, Horizon looks for it. |
| `extra_args` | `[]` | More command line arguments. Horizon refuses the arguments that it controls. |
| `headless` | `true` | `false` starts the browser with a window. Safari always has a window. Firefox on a private display never shows one. |
| `hide_native_window` | `false` | `true` minimizes the window of Chromium when `headless` is `false`. |
| `quality` | `60` | The JPEG quality of the Chromium picture, 1 to 100. |
| `profile_root` | none | The folder of the profiles. Without it, Horizon uses `~/.horizon/browser-profiles`. |
| `downloads_root` | none | The folder of the downloads. Without it, Horizon uses `~/Downloads/Horizon`. |

Some sites refuse a browser without a window. For these sites, use Chromium with
`headless: false` and `hide_native_window: true`. This needs a desktop. The
window can show for a moment and stays in the taskbar or the Dock.

## The toolbar

| Control | Function |
|---|---|
| **Back**, **Forward**, **Reload** | Move through the pages and load the page again. |
| **Record** | Record the page to a WebM file. |
| **Copy screenshot** | Copy the image of the panel to the clipboard. |
| Engine picker | Select **Chromium**, **Firefox** or **Safari**. Local panels only. |
| Route picker | Select **Direct** or a [network route](#send-the-traffic-through-an-ssh-host). It shows only when the settings have a route. |
| Zoom selector | Select **25%** to **400%**. Local Chromium and Firefox panels only. |
| **Portrait**, **Landscape** | Turn the phone. BrowserStack panels only. |
| **Isolated** | The panel does not use the shared profile. |
| Text at the right | `agent: <name>`, `waiting` or `passkey request waiting`. |

## Profiles and sign-ins

All local Chromium and Firefox panels use the profile `default`. Thus a sign-in
in one panel applies to all panels of the same engine. Each engine has its own
folder in the profile.

| Panel | Profile | When Horizon deletes it |
|---|---|---|
| A usual local panel | `default`, shared | Only on a request to `browser_profile`. It stays when you close the panel or delete the session. |
| An isolated browser | Its own | When you close the last panel that uses it, or delete its saved session. |
| A panel with a network route | Its own | As for an isolated browser. |
| Safari | A private Safari automation window | Horizon keeps no profile for Safari. |

The profiles are in `~/.horizon/browser-profiles`. If Horizon finds a Snap
Chromium or Firefox on Linux, all profiles are in `~/Horizon/browser-profiles`.
If a second Horizon process uses the profile `default` with the same engine, a new
panel gets its own profile and shows **Isolated**.

> **CAUTION:** COPY THE DATA THAT YOU WANT TO KEEP BEFORE YOU CLOSE AN ISOLATED BROWSER. Horizon deletes its cookies, its site data and its recordings.

To open an isolated browser, right-click the title bar of a browser panel and
click **New isolated browser**. To open the same page with the same profile, click
**Duplicate panel**. You cannot duplicate a Safari or BrowserStack panel.

### Remove the shared sign-ins

1. Close all browser panels that use the shared profile.

> **CAUTION:** MAKE SURE THAT YOU DO NOT NEED THE SIGN-INS OR THE RECORDINGS. This step deletes the cookies, the site data and the recordings of all shared panels.

2. Tell an agent to use `browser_profile` with the operation `clear` and the
   profile `default`.

   Result: The profile is empty. If a panel still uses it, the tool returns
   `profile_in_use`.

## Downloads and uploads

- **Downloads:** Chromium and Firefox save files without a prompt. The shared
  profile uses the folder `~/Downloads/Horizon/default`. Each other profile has its
  own folder beside it. An agent reads the list with `browser_downloads`.
- **Uploads:** click the file button of the page, select a file and click
  **Upload**. This works in local Chromium, and in a local Firefox with file
  dialog support. You can also drop files on a local Chromium or Firefox page. The
  file drop has no test on macOS. An agent uploads files with `browser_act`.

## Recordings and images

1. Click **Record**. To wait for a moment, click **Pause recording**.
2. Click **Stop recording**.
3. Point to **Record** to see the path of the last file.

Horizon keeps a maximum of 64 capture files and 1 GiB for each panel. A new
recording removes files that are older than 7 days. Move a recording that you
want to keep.

These keys go below `browser.video`:

- `quality`: 1 to 100. The default is 90.
- `compression_level`: 0 to 10. The default is 4. 10 gives the smallest file and
  needs the most processor time.
- `fps`: 1 to 30. The default is 10.
- `max_width`: the maximum of the longest side, 320 to 1920 pixels. Without it, the
  recording has the page size, with a maximum of 3840 pixels.
- `max_file_bytes`: 4096 to 1073741824. The default is 536870912.

## Page zoom and page size

- Select a value in the zoom selector, or hold Ctrl (Cmd on macOS) and turn the
  mouse wheel. Page zoom works in local Chromium and Firefox panels.
- An agent can set 25 to 500 percent with `browser_zoom`.
- An agent can set a fixed page size with `browser_resize`, 320 to 8000 CSS
  pixels for each side. The zoom selector then shows a disabled **Fit**.
- To remove the fixed size, tell the agent to use `browser_resize` with
  `reset: true`.

## Send the traffic through an SSH host

A network route sends the traffic of one panel through a proxy. An SSH host can
be the proxy.

1. In a terminal, start a SOCKS proxy:

   ```bash
   ssh -N -D 127.0.0.1:1080 dev@build-box
   ```

2. Open **Settings** > **Browsers**.
3. In **BROWSER NETWORK ROUTES**, click **Add route**.
4. Type the name `build-box` and the proxy `socks5://127.0.0.1:1080`.
5. Click **Save**.
6. In the route picker of a browser panel, select `build-box (socks5)`.

   Result: The browser starts again at the same address with its own profile.
   The picker shows `via build-box`.

To use the proxy for new local browser panels, select `build-box` in **Default route** and save.
This includes panels that agents open. Each panel with a proxy gets a separate profile.
Existing panels keep their routes. To stop using the proxy by default, select **Direct**.
Select a different default before you delete the selected route.

- When this computer is connected to a home with Device Sync, open **Settings** >
  **Browser routes** for that home. Select the default there and click **Save on home**.
  An older home can offer the list without the default selector.
- A proxy address starts with `socks5://`, `http://` or `https://`. Only Chromium
  uses `https://`. Safari has no routes.
- A proxy address does not contain a user name or a password.
- A SOCKS5 route also looks up the site names at the proxy.
- If the proxy does not answer, the page does not load. Horizon does not use the
  direct network in its place.
- In YAML, the routes are in the list `browser_routes`, each with `name` and `proxy`.
  Set `default: true` on at most one row. Without this field, new panels use **Direct**.
  Older versions ignore the default. If you remove or rename its route in an older version, select the default again.
- You can have 32 routes. A name has a maximum of 64 lowercase letters, digits,
  `.`, `_` and `-`. The name `direct` is not permitted.

## Use a browser on a remote host

Horizon can show pages from a browser that runs on another computer. The
connection uses SSH, and `ssh` must connect without a prompt.

1. On the remote host, install a browser.
2. Build [`browserctl`](https://github.com/peters/browserctl) there, at the
   revision that `Cargo.toml` of Horizon names.
3. Give `browserctl` the second name `horizon-browser` in a folder on the `PATH` of
   SSH commands. Horizon starts it with that name.
4. On your computer, make sure that SSH finds the program:

   ```bash
   ssh -o BatchMode=yes dev@build-box command -v horizon-browser
   ```

   Result: The command shows the path of the program.

5. On the remote host, write a host file with the profile `mail`:

   ```bash
   printf 'browser:\n  profiles:\n    mail:\n      backend: chromium\n' > ~/host.yaml
   chmod 600 ~/host.yaml
   ```

6. Start the profile host and let it run:

   ```bash
   browserctl host --config ~/host.yaml
   ```

> **CAUTION:** USE ONLY A HOST THAT YOU TRUST. After the next two steps, your agents and each new panel from the **Browser** preset use the sign-ins on that host.

7. On your computer, add the host in **Settings** > **Advanced** and click
   **Save**:

   ```yaml
   browser_host:
     ssh_target: dev@build-box
     profile: mail
   ```

8. Start Horizon again.
9. Open a browser panel from the **Browser** preset.

   Result: The toolbar shows the SSH target in place of the engine picker.

A panel keeps the host that it started with. **New isolated browser** still opens a
browser on your computer. **Upload** sends a local file to the page. You can have a
maximum of 4 browser panels on one host. The pages of your agents on that host are
separate from your panels.

A left click, a scroll and the characters of the US keyboard layout work. A drag,
the other mouse buttons and a click with a modifier key do not work. Page zoom, a
file drop, **Record** and the browser handoff also do not work. The panel does not
show the drop-down lists of a page.

## Use BrowserStack

A browser panel can show a desktop browser or a physical phone at
[BrowserStack](https://www.browserstack.com/). You need a BrowserStack account. On
Linux, you also need a Secret Service, for example `gnome-keyring-daemon`.

1. Add the account and a target in **Settings** > **Advanced** and click **Save**:

   ```yaml
   browser:
     remote:
       providers:
         browserstack:
           adapter: browserstack
           endpoint: https://hub-cloud.browserstack.com/wd/hub
           authentication:
             kind: basic
             username_ref: browserstack-user
             password_ref: browserstack-key
           credential_bindings:
             browserstack-user: { store: os_keychain, slot: remote-browser/browserstack/username }
             browserstack-key: { store: os_keychain, slot: remote-browser/browserstack/access-key }
       targets:
         ios_phone:
           provider: browserstack
           browser_name: safari
           platform_name: iOS
           device: { kind: physical, model: iPhone 16, os_version: "18" }
   ```

2. Open **Settings** > **Browsers**.

> **CAUTION:** TYPE THE ACCESS KEY ONLY IN THE CREDENTIAL FIELD. Horizon sends the user name and the access key to BrowserStack.

3. Type the user name at `browserstack-user` and click **Save to OS store**.
4. Type the access key at `browserstack-key` and click **Save to OS store**.
5. In **WEB AND APP TESTS**, click **Check access**.

   Result: The card shows **Slots free**. No device starts.

> **CAUTION:** MAKE SURE THAT YOUR BROWSERSTACK PLAN PERMITS THE SESSION. The next step starts a session that uses the time and the slots of your account.

6. Tell an agent to open an address on the target `ios_phone`.
7. When the work is complete, close the panel.

   Result: Horizon releases the device.

If a device stays in use after you close the panel, click **Reconcile** in
**Settings** > **Browsers** > **REMOTE ALLOCATIONS**. For a target without YAML, an
agent can find a device with `browser_provider_devices`. For all keys, desktop
browsers and other WebDriver services, see
[remote browser sessions](../architecture/remote-browser-sessions.md).

## Use passkeys

Horizon can send the passkey requests of a page to a program that you select.
This is off until you set the program and its arguments:

```yaml
browser:
  webauthn_command: ["/path/to/authenticator", "--profile", "work"]
```

- Write the full path. Horizon does not use a shell and does not expand `~`.
- The setting applies to panels that you open after the change.
- The program has a maximum of 120 seconds for one request.
- It works in local Chromium and Firefox panels. It has no test on macOS.
- Horizon refuses a request from a frame of another site, or from a page without
  HTTPS. `http://localhost` is permitted. An IP address is not permitted.

For the request format, see [the WebAuthn bridge](../architecture/browser-webauthn-bridge.md).

## Work with an agent

The MCP server `horizon-browser` gives the browser tools to an agent.

| Agent panel | Browser tools |
|---|---|
| Claude Code, Agy | Automatic |
| Codex, Grok | Automatic with the default command of the preset |
| Pi | Not automatic |

- An agent sees and controls only the browser panels of its own workspace.
- An agent opens one panel for each engine. It opens more panels only when you
  ask for them.
- When you use the page, Horizon refuses the actions of the agent. The agent can
  continue 5 seconds after your last action.

### Browser handoff

An agent uses `browser_handoff` when it needs you, for example for a sign-in. The
panel shows **Agent paused** and the reason.

1. Do the work in the page.
2. Click the **Done** button ("hand back to agent").

   Result: The agent continues.

The agent waits 15 minutes. It can ask for 1 second to 60 minutes, and it can
continue a wait that ended.

### The audit file

Horizon writes the actions of each panel to `~/.horizon/audit/browsers/`, with
one `.jsonl` file for each panel. The file stays after you close the panel. It
does not contain passwords or the text that the agent typed. An agent reads it
with `browser_audit` while the panel is open.

## Use a script or another MCP client

An MCP client that is not in Horizon can start the same server with the command
`horizon --browser-mcp`. The server uses standard input and output. Such a client
controls the panels that are open. It cannot open a new panel.

> **CAUTION:** GIVE THIS COMMAND ONLY TO A CLIENT THAT YOU TRUST. A client from outside Horizon can control the browser panels of all workspaces.

To use the browser of a remote host, add `--remote dev@build-box --profile mail`.
This needs the variable `HORIZON_BROWSER_ACTOR`, for example `horizon:my-client`.

For scripts, use the separate project
[`browserctl`](https://github.com/peters/browserctl). `browserctl run plan.json` does
the steps of a JSON plan in the browser panels that are open. Without Horizon,
`browserctl mcp` starts an MCP server with its own local browser.

## Limits of each engine

| Function | Chromium | Firefox | Safari | BrowserStack |
|---|---|---|---|---|
| Panels at the same time | No fixed limit | No fixed limit | 1 | The slots of your account |
| Shared profile | Yes | Yes | No | No |
| Downloads | Yes | Yes | No | No |
| Page zoom and fixed page size | Yes | Yes | No | No |
| Network route | Yes | Yes, not `https://` | No | No |
| Network capture | Yes | Yes | No | No |
| Passkeys through Horizon | Yes | Yes | No | No |
| Browser handoff | Yes | Yes | Yes | No |
