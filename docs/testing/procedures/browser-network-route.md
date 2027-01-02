---
procedure: browser-network-route
feature: Network route (proxy) of a browser panel through the panel toolbar, the panel menu, the Settings window, browser_create route and browser_route
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Browser network route test procedure

## 1. Purpose

This procedure tests that one local browser panel sends its traffic through a
configured proxy while other panels stay direct. It tests that a SOCKS5 route
also resolves the host names of the pages at the proxy, that an agent can set
and change a route by name, and that Horizon refuses a route that it cannot
apply instead of opening the panel direct.

## 2. Applicability

- Use the exact candidate for the pull request.
- Platforms: Linux and macOS. The steps use Linux; on macOS use an isolated
  desktop session that you expose through VNC.
- This procedure does not test: a real remote exit, Safari, remote targets and
  pages of a browser host. A route refuses those; task R06 tests the refusal.

## 3. Safety

> **CAUTION:** USE A PRIVATE HOME FOLDER AND THE SYNTHETIC PROXY OF THIS
> PROCEDURE. Do not route a panel through a proxy of another person or a
> proxy that you do not control.

## 4. Equipment and preconditions

- A Linux computer with Xvfb, openbox, x11vnc, Python 3, Chromium, Firefox and
  geckodriver. Use the isolated desktop fixture
  (`python3 scripts/device-smoke/serve.py --native-view`) or the display setup
  of [the browser engine panels procedure](browser-engine-panels.md).
- An external VNC viewer to watch the isolated desktop live.
- The candidate `horizon` binary and its SHA-256.
- An empty home folder, for example `/home/<user>/route-home`, and an empty
  work folder `<work>`.
- The fixture `docs/testing/fixtures/socks5-route-fixture.py`. It is a SOCKS5
  proxy that resolves the name `routed.horizon.test` itself, and a web page on
  `127.0.0.1`. The resolver of the computer does not know that name.

## 5. Setup

1. Start the fixture:
   `python3 docs/testing/fixtures/socks5-route-fixture.py --socks-port 18080 --http-port 18089`.

   Result: The fixture shows `socks5 127.0.0.1:18080 page 127.0.0.1:18089`.

2. Make sure that the computer itself cannot resolve the name:
   `getent hosts routed.horizon.test`.

   Result: The command shows nothing and gives exit status 2.

3. Write the agent probe of
   [the browser engine panels procedure](browser-engine-panels.md) (setup step
   1) to `<work>/probe.py`.

   Result: The file exists.

4. Write this configuration to `<work>/config.yaml`. Use your paths. The first
   start imports it into `<work>/settings.sqlite`:

   ```yaml
   version: 15
   browser:
     profile_root: <home folder>/profiles
     firefox_command: /usr/lib/firefox/firefox
     geckodriver_command: <path to geckodriver>
   browser_routes:
     - name: fixture
       proxy: socks5://127.0.0.1:18080
     - name: tls-only
       proxy: https://127.0.0.1:18443
   workspaces:
     - name: Route
       terminals:
         - name: Agent
           kind: codex
           command: /usr/bin/python3
           args: ["<work>/probe.py", "<work>/identity.json"]
         - name: Browser
           kind: browser
   ```

   Result: The file exists.

5. Start the candidate on the isolated display with `HOME=<home folder>` and
   `--config <work>/config.yaml`. Connect the VNC viewer.

   Result: The Horizon window shows the workspace `Route`.
   `<work>/identity.json` contains `HORIZON_BROWSER_ACTOR` and
   `HORIZON_BROWSER_HOST_INSTANCE`.

6. From a stdio MCP client, start `horizon --browser-mcp` with
   `HOME=<home folder>` and the two variables from `<work>/identity.json`.
   Remove all `CLAUDE_CODE_*` variables from its environment.

   Result: `browser_list` shows only the panel `Browser`, with no `route`
   field and no owner.

## 6. Tasks

### 6.1 R01 — List the configured routes

1. Call `browser_route` with `operation: list`.

   Result: `ok: true`. `routes` holds `fixture` with `kind: socks5` and
   `tls-only` with `kind: https`. The answer shows `default_route: direct`.
   The answer holds no address and no port.

### 6.2 R02 — Open a routed Chromium panel

1. Call `browser_create` with `backend: chromium`, `route: fixture` and
   `url: http://routed.horizon.test:18089/`.

   Result: `navigation: committed`. The panel shows `reached as
   routed.horizon.test:18089`. The fixture shows
   `CONNECT routed.horizon.test:18089 kind=name`.

2. Call `browser_list`.

   Result: The panel shows `route: fixture`. Because `route` is set, the panel
   uses an isolated profile instead of the shared `default` profile, so the
   direct `Browser` panel stays separate.

### 6.3 R03 — Keep a direct panel direct

1. Call `browser_create` with `backend: firefox` and
   `url: http://routed.horizon.test:18089/`. Do not set `route`.

   Result: The panel opens. `navigation: failed` and `navigation_error` names
   an unknown host. The fixture shows no new `CONNECT` line.

2. Call `browser_list`.

   Result: The Firefox panel has no `route` field.

### 6.4 R04 — Change the route of a live panel

1. Call `browser_route` with `operation: set`, the Firefox `panel_id` and
   `route: fixture`.

   Result: `ok: true`, `route: fixture`, `restarted: true`. The panel restarts.
   The answer comes after the restarted browser shows its page.
   `browser_panel` shows the calling agent as the owner of the panel.

2. Immediately after step 1, in the same MCP session and with no wait, call
   `browser_navigate` on the Firefox panel with
   `url: http://routed.horizon.test:18089/`.

   Result: The navigation passes. It does not fail with `lost browser
   ownership while waiting`. The page shows `reached as
   routed.horizon.test:18089`. The fixture shows a
   `CONNECT routed.horizon.test:18089 kind=name` line.

3. Call `browser_route` with `operation: set`, the same `panel_id` and
   `route: fixture` again.

   Result: `ok: true`, `restarted: false`. The panel does not restart.

4. Start a second fixture with
   `python3 docs/testing/fixtures/socks5-route-fixture.py --socks-port 18081 --http-port 18090`.
   In the Settings window, change the proxy of the route `fixture` to
   `socks5://127.0.0.1:18081` and save. Call `browser_route` with
   `operation: set`, the same `panel_id` and `route: fixture` again.

   Result: `ok: true`, `restarted: true`. The panel restarts behind the new
   address. A navigation to `http://routed.horizon.test:18089/` shows a
   `CONNECT` line in the second fixture. Change the proxy back to
   `socks5://127.0.0.1:18080`, set the route again and stop the second fixture.

5. Call `browser_route` with `operation: set`, the same `panel_id` and
   `route: direct`. Then navigate the panel to
   `http://routed.horizon.test:18089/` again.

   Result: `route: direct`, `restarted: true`. The navigation fails with an
   unknown host, and the fixture shows no new `CONNECT` line. The Firefox
   profile does not keep the proxy of the earlier session.

6. Call `browser_route` with `operation: set`, the Chromium `panel_id` of R02
   and `route: direct`. Immediately after the answer, call `browser_navigate`
   on that panel with `url: http://127.0.0.1:18089/`. Then set
   `route: fixture` on the same panel again.

   Result: Each set gives `ok: true` and `restarted: true`. The Chromium panel
   restarts and stays open; it does not show `shared browser process
   configuration does not match`. The navigation after the first set passes
   and shows `reached as 127.0.0.1:18089`. The fixture shows no `CONNECT`
   line for it. After the second set, `browser_list` shows `route: fixture`
   for the panel.

### 6.5 R05 — Report a proxy that does not answer

1. Stop the fixture. Call `browser_navigate` on the Chromium panel of R02 with
   `url: http://routed.horizon.test:18089/`.

   Result: The navigation fails with `egress_unreachable`. The message names
   the route `fixture` and not the proxy address. The panel does not load a
   page through the direct network.

2. Start the fixture again with the setup step 1 command.

   Result: The fixture shows its start line.

### 6.6 R06 — Refuse a route that cannot apply

1. Call `browser_create` with `route: unknown` and `allow_additional: true`.
   Without `allow_additional`, the create refuses a second Chromium panel
   before it reads the route.

   Result: The create fails with `unknown_route`. The message names `fixture`
   and `tls-only`. No panel opens.

2. Call `browser_create` with `route: fixture` and `backend: safari`, then with
   `route: fixture` and a `target`.

   Result: Each call fails with `unsupported_backend` before Horizon receives
   it. No panel opens.

3. Call `browser_create` with `backend: firefox` and `route: tls-only`, and set
   `allow_additional: true`.

   Result: The create fails with `unsupported_backend`. The message says that
   Firefox reads a `socks5://` or an `http://` proxy. No panel opens.

4. Call `browser_route` with `operation: set`, the Chromium `panel_id` and
   `route: socks5://127.0.0.1:18080`.

   Result: The answer has `ok: false` and `code: invalid_input`. The route of
   the panel does not change.

### 6.7 R07 — Keep the route of a duplicate and of a restored panel

1. Call `browser_duplicate` on the Chromium panel of R02.

   Result: The duplicate shows `route: fixture` in `browser_list`.

2. Call `browser_route` with `operation: set`, the `panel_id` of the duplicate
   and `route: direct`.

   Result: `ok: false` and `code: shared_profile`. Both panels keep
   `route: fixture`.

3. Stop the candidate normally. Start it again with the setup step 5 command
   and open the saved session. Navigate the restored Chromium panel to
   `http://routed.horizon.test:18089/`.

   Result: The page loads through the fixture, and `browser_list` shows
   `route: fixture`.

### 6.8 R08 — Choose a route in the panel toolbar

1. Find the panel `Browser` of the configuration. It has not opened an
   address yet. Do not type an address.

   Result: The toolbar shows `Direct` to the right of the engine picker. The
   page is `about:blank`.

2. Open the `Direct` picker.

   Result: The list shows `Direct`, `fixture (socks5)` and
   `tls-only (https)`.

3. Select `fixture (socks5)`. Type `http://routed.horizon.test:18089/` in the
   address bar and push Enter.

   Result: The picker shows `via fixture` in the accent color. The page shows
   `reached as routed.horizon.test:18089`, and the fixture shows a `CONNECT`
   line.

4. Set the engine picker to Firefox, then open the route picker.

   Result: The panel stays `via fixture`. `tls-only (https)` is disabled, and
   its tooltip says that Firefox reads a `socks5://` or an `http://` proxy.

### 6.9 R09 — Change the route from the panel menu

1. Right-click the title bar of the panel of R08 and open `Network route`.

   Result: The submenu shows the same items. `fixture (socks5)` is selected.

2. Select `Direct`. Navigate the panel to `http://routed.horizon.test:18089/`
   again.

   Result: The toolbar shows `Direct`. The navigation fails with an unknown
   host, and the fixture shows no new `CONNECT` line.

3. Right-click the title bar of the duplicate of R07 and open
   `Network route`.

   Result: The submenu says that the panel shares its browser with other
   panels and shows no route items.

### 6.10 R10 — Edit the routes in the Settings window

1. Open the Settings window, select `Browsers`, and scroll to
   `Browser network routes`.

   Result: The section shows the rows `fixture` and `tls-only` with their
   proxies.

2. Click `Add route` in the `Browser network routes` card heading. Change the
   new proxy to `socks5://user:secret@127.0.0.1:1080`.

   Result: A red message says that an egress proxy holds no credential.

3. Click `Delete` on the new row.

   Result: The red message goes away. The settings keep `fixture` and
   `tls-only` only.

### 6.11 R11 — Answer `browser_route` in a headless home

1. Stop the candidate. Start the candidate as a headless home:

   ```bash
   HOME=<home folder> ./horizon --config <work>/config.yaml home run
   ```

   Result: No window opens. `<home folder>/home-ctl/ctl.sock` exists.

2. Read the new identity in `<work>/identity.json`. Start a stdio MCP client
   with `horizon --browser-mcp`, `HOME=<home folder>`, and the two variables
   from `<work>/identity.json`. Remove all `CLAUDE_CODE_*` variables from its
   environment.

   Result: The MCP client starts. The headless home answers `browser_list`.

3. Call `browser_route` with `operation: list`.

   Result: `ok: true` before the tool timeout. The answer is not `host_timeout`
   and `routes` holds `fixture` with `kind: socks5` and `tls-only` with
   `kind: https`.

4. Call `browser_route` with `operation: set`, the `panel_id` of the `Browser`
   panel, and `route: fixture`.

   Result: `ok: true`, `route: fixture`, and `restarted: true`. `browser_list`
   shows `route: fixture` for the panel.

5. Stop the headless home.

   Result: The process stops and removes `<home folder>/home-ctl/ctl.sock`.

### 6.12 R12 — Select the default route

1. Start the window and MCP client again as in section 5. Keep a direct Chromium panel open.
2. In **Settings** > **Browsers**, select `fixture` in **Default route**. Save the settings.

   Result: **Delete** is disabled on that row. The open panel stays direct.

3. Call `browser_route` with `operation: list`.

   Result: `default_route` is `fixture`. The reply contains no proxy address.

4. Repeat R02 without `route`.

   Result: The first navigation gives the same `CONNECT` line. The panel has its own profile.

5. Repeat R03 with `route: direct`.

   Result: The new panel stays direct. The saved selection stays `fixture`.

6. Open a local browser panel from the workspace. Restart Horizon with the same settings and session.

   Result: The new panel uses `fixture`. Each restored panel keeps its previous route.

7. Rename `fixture` to `lab`. Narrow the window and then fit the workspace.

   Result: The selector shows `lab`. The controls do not overlap.

8. Select `tls-only`, save and repeat R03 without `route`.

   Result: Firefox refuses the proxy. The page makes no direct request.

9. Change `lab` back to `fixture`. Select **Direct** and save. Repeat R01.

   Result: The list and the default match R01. The panels that were already open keep their routes.

10. Run `cargo test -p horizon-core --lib browser_routes_refuse_incompatible_template_panels`.

    Result: The test passes. The template keeps the terminal when the engine refuses the proxy.
    A compatible Firefox panel has the selected SOCKS5 route in both workspaces.

### 6.13 R13 — Read the routes with an older build

1. Use the private home of R12. Select `fixture` and save. Close the candidate.
2. Use a build from before the default selector with the same configuration path.
   Run `horizon --config <path> --export-config <work>/legacy.yaml`.

   Result: The export lists the same route names and proxy addresses. Each row has only `name` and `proxy`.

3. Start the candidate from the same private home. Open **Settings** > **Browsers**.

   Result: The selector still shows `fixture`.

4. Select **Direct**, save and restart. Check the selector again.

   Result: The selector shows **Direct**. The route list still contains `fixture`.

## 7. Pass criteria

- R01 to R13 give the specified results.
- No answer, log line or panel title shows the proxy address to an agent.
- No step loads `routed.horizon.test` without a `CONNECT` line in the fixture.

## 8. Cleanup

1. Close the panels with `browser_close`, stop the MCP client and close the
   VNC viewer.

   Result: The panels leave `browser_list`.

2. Stop the candidate, the fixture and the isolated display.

   Result: The processes stop.

> **CAUTION:** DELETE ONLY THE HOME FOLDER AND `<work>` THAT YOU MADE FOR THIS
> PROCEDURE. Do not delete your own home folder or a folder that another test
> uses.

3. Delete the home folder and `<work>`.

   Result: No browser profile from this procedure remains.

## 9. Record of results

Put the results in the pull request. Keep private evidence out of the
repository.
