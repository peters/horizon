---
procedure: home-settings
feature: Settings on this device and on a home
platforms: [linux, macos]
cost: none
destructive: yes
secrets: disposable pairing code and synthetic values
owner: peters
---

# Settings on this device and on a home

## 1. Purpose

This procedure checks where Horizon saves each setting. It tests SYNC-161 and SYNC-162.

## 2. Applicability

Use the candidate on the home and on the away device. A separate hub has
no settings of a home. For discovery and transport, use
[Device Sync setup](device-sync-setup.md).

## 3. Safety

> **CAUTION:** USE ONLY PRIVATE TEST PROFILES. A device with **Full access**
> can change a home and start programs on it.

Keep device details and pairing codes out of screenshots. Use synthetic values
that have no access to a service.

## 4. Equipment and preconditions

- An [isolated desktop](../../../scripts/device-smoke/README.md#isolated-desktop-fixture)
  with the candidate binary on the away device.
- A second private `HORIZON_HOME` for the home.
- A trusted direct loopback or tailnet connection.
- An empty profile on each side.

## 5. Setup

1. Start the away device with Sync off.

   Result: **Settings** shows only local sections.

2. Open **Secrets**.

   Result: The blue banner specifies this device.

3. Start the candidate home with the name **Studio Hub**.

   Result: The home shows its address in Device Sync.

> **CAUTION:** PAIR ONLY THE TEST DEVICES. A pairing code gives access to the home.

4. Pair the away device with **Full access** as in [Device Sync setup](device-sync-setup.md).

   Result: The toolbar shows the name of the home.

## 6. Tasks

### 6.1 HS-01 — Select a destination

1. Open **Settings** in a wide window.

   Result: The menu shows **This device** and **Home · Studio Hub**.

2. Enter `secrets` in the search field.

   Result: Each group has a **Secrets** item.

3. Select each item in turn.

   Result: A blue banner identifies the device. A green banner identifies the home.

4. Clear the search field.

   Result: Both groups show all their items.

5. Decrease the width of the window until the menu moves to the top.

   Result: Two buttons select the computer. The **Secrets** page stays open on a change of computer.

6. Select the light theme under **This device**.

   Result: Text, selection and status stay legible in the light theme.

7. Return to the dark theme.

   Result: The title and destination stay visible.

### 6.2 HS-02 — Use the same name on both computers

> **CAUTION:** USE A TEST VALUE. The store keeps the value in clear text.

1. Store a synthetic value under `DEMO_TOKEN` in **This device** > **Secrets**.

   Result: The row shows a mask.

2. Save the settings on this device.

   Result: The status shows **Saved**.

3. Open **Secrets** under **Home · Studio Hub**.

   Result: The list is empty.

4. Select **+ Add secret**.

   Result: The form shows a name field and a masked value field.

5. Enter `PATH` and a synthetic value.

   Result: The form refuses the reserved name.

> **CAUTION:** CHECK THE HOME NAME FIRST. The next step sends a test value to the home.

6. Save a different synthetic value under `DEMO_TOKEN` on the home.

   Result: The home shows **Configured**. No value appears in the list.

> **CAUTION:** USE A NEW TEST VALUE. Replacement removes the previous value on this home.

7. Use **Replace** to save a third value on the home.

   Result: The value field starts empty. The home reports **Saved** after the change.

8. Restart both instances with their original test profiles.

   Result: Both lists still contain `DEMO_TOKEN`.

9. Examine each private store with a check that returns only a match count.

   Result: The first value exists only on the away device. The third exists only on the home.
   Neither value appears in `settings.sqlite`, the subscriber cache or logs.

10. Select **Remove** on the home.

    Result: The question includes the target name.

11. Select **Cancel**.

    Result: The name stays in the list.

> **CAUTION:** REMOVE ONLY THE TEST SECRET. New agents on the home lose that value.

12. Select **Remove** and then **Confirm removal**.

    Result: The row disappears from the home. The local row stays in the list.

### 6.3 HS-03 — Check home options

1. Change **Keep agents running** on the home.

   Result: The footer shows **Saved** and the home name.

2. Open **Device streaming** under **Home**.

   Result: The **Use JPEG only** row shows “OpenH264 Video Codec provided by Cisco Systems, Inc.”

3. Make the Settings window narrower.

   Result: The full credit stays visible. It does not cover the switch or **Frame rate limit**.

4. Change **Use JPEG only** to the opposite position.

   Result: The same credit stays visible. The footer shows **Saved**.

5. Restore the initial switch position.

   Result: The credit stays visible after the save.

6. Select a different frame rate in **Device streaming**.

   Result: The banner tells you to restart the home service.

7. Select **Reload**.

   Result: The new limit stays in the list.

8. Examine **Agents** under **This device**.

   Result: The local option keeps its original value.

9. Open **Browser routes** under **Home** and select **Add route**.

   Result: A route row shows `route-1` and `socks5://127.0.0.1:1080`. The heading shows the route count.

10. Change the name to `fixture` and the proxy to `socks5://127.0.0.1:18080`, then select **Save on home**.

   Result: The footer shows **Saved on home**. The button shows **Saved on home**.

11. Set the name to `fixture` and the proxy to `127.0.0.1:18080`, then select **Save on home**.

   Result: The card shows a proxy error and sends no request. The last saved route stays on the home.

12. Restore the valid proxy `socks5://127.0.0.1:18080`.

   Result: The proxy error clears. **Save on home** is disabled because the draft matches the saved route. The footer shows **Saved on home**.

13. Select `fixture` in **Default route** and select **Save on home**. Reload the page.
    Open a new local browser panel on the home.

    Result: The selector keeps `fixture`. **Delete** is disabled. The new panel shows `via fixture`.
    **This device** keeps its own selection. On an older home, the list has no selector.

14. Select **Direct**. Select **Delete** on the route and **Save on home**.

   Result: The list is empty after the save and the panel menu no longer lists the route.

15. In another Full client, add and save a route named `other` on the same home. In the first Settings window, select **Add route**, change the proxy to `socks5://127.0.0.1:18082`, then select **Save on home**.

    Result: The card shows the stale revision error and keeps the unsaved `route-1` draft and its proxy. The footer shows **Unsaved changes**. The home keeps `other` and does not contain `route-1`.

16. Select **Reload**.

    Result: The stale revision error and the `route-1` draft stay in the card.
    The footer shows **Unsaved changes**. The editor blocks a save over the changed list.

    **CAUTION:** THE NEXT STEP DISCARDS THE UNSAVED TEST DRAFT.

17. Select **Discard draft and load home routes**.

    Result: The editor shows `other` and the saved default. **Save on home** is disabled.

### 6.4 HS-04 — Lose the connection

1. Start a new secret on the home with a synthetic value.

   Result: The form masks the value.

2. Stop the test home before you save.

   Result: The form and names disappear. The page shows an offline message.

3. Restart the same home.

   Result: The form stays closed. No new name appears on either computer.

> **CAUTION:** USE A SECOND PRIVATE PROFILE. Pairing changes access to the home.

4. Pair the second profile with **View & approve**.

   Result: The home page requests **Full access**. No name or control is available.

5. Run the tests for changes of the home and concurrent edits.

   ```sh
   cargo test --locked -p horizon-core --test sync home_service::settings::
   ```

   Result: A stale write, a wrong destination and a revoked session cannot change the home.

6. Run the test for a local save during a home write.

   ```sh
   cargo test --locked -p horizon-ui --bin horizon sync_home_settings_local_saves
   ```

   Result: A local save keeps the new secret name and video options. The home
   editor and the store have the same settings.

### 6.5 HS-05 — Check both directions before and after pairing

Use two new disposable profiles for this task. Use the same candidate in
both processes. Use one test root for each process, including its private
`HOME`, `HORIZON_HOME=$HOME/.horizon` and XDG directories. Set
`HOME_PROFILE` and `AWAY_PROFILE` to the two absolute test roots in the
test shell. Direct the two application logs to separate `*.log` files in
a third directory, `LOG_DIR`. Keep screenshots outside these directories.

> **CAUTION** Use only the test strings below. Never enter a real secret
> or run the file check on a personal profile.

1. With Sync off, open each profile separately. In **This device** >
   **Secrets**, store one entry from the table. Save the settings and close
   each window.

   | Profile | Name | Test input |
   |---|---|---|
   | Home | `HOME_ONLY_EXAMPLE` | `lab-private-home` |
   | Away | `AWAY_ONLY_EXAMPLE` | `lab-private-away` |

   Result: Each computer has one different secret before the first connection.

2. Run the file check below.

   Result: Each profile has one matching value and zero markers from the peer.

> **CAUTION** Pair only the two disposable profiles. **Full access** permits
> a user to start programs on the home.

3. Start the home and pair the away device with **Full access**. Open the two
   **Secrets** pages on the away device.

   Result: **This device** shows only `AWAY_ONLY_EXAMPLE`. **Home** shows
   only `HOME_ONLY_EXAMPLE` and **Configured**.

4. Select **Replace** on the home. Leave the field empty. Switch to
   **This device** and back to **Home**. Select **Reload**.

   Result: No value appears. The list still shows the original home name.

5. Run the file check during the connection and after both processes stop.

   Result: Each check gives the same counts as Step 2. A missing file, a
   missing baseline value or a timeout is a failure.

   ```sh
   python3 -I - "$HOME_PROFILE" "$AWAY_PROFILE" "$LOG_DIR" <<'PY'
   import sqlite3
   import sys
   from pathlib import Path

   home, away, logs = (Path(arg).resolve(strict=True) for arg in sys.argv[1:])
   if not __debug__:
       raise RuntimeError("Run without Python optimization")
   assert len({home, away, logs}) == 3
   cases = ((home, "HOME_ONLY_EXAMPLE", b"lab-private-home"),
            (away, "AWAY_ONLY_EXAMPLE", b"lab-private-away"))
   for i, (profile, name, value) in enumerate(cases):
       _, other_name, other_value = cases[1 - i]
       vault = profile / ".horizon/secrets/secrets.sqlite"
       settings = profile / ".horizon/settings.sqlite"
       assert vault.stat().st_mode & 0o777 == 0o600
       with sqlite3.connect(vault.as_uri() + "?mode=ro", uri=True) as db:
           assert db.execute("SELECT COUNT(*) FROM secrets").fetchone() == (1,)
           assert db.execute("SELECT COUNT(*) FROM secrets WHERE id=? AND body=?",
                             ("named/" + name, value)).fetchone() == (1,)
       with sqlite3.connect(settings.as_uri() + "?mode=ro", uri=True) as db:
           assert db.execute("SELECT COUNT(*) FROM settings WHERE section='secrets' "
                             "AND instr(data, ?) > 0", (name,)).fetchone() == (1,)
       for path in profile.rglob("*"):
           if path.is_symlink() or not path.is_file():
               continue
           data = path.read_bytes()
           assert other_name.encode() not in data and other_value not in data
           assert path == vault or value not in data
       print(("home", "away")[i], "one own value, zero peer markers")
   files = list(logs.glob("*.log"))
   assert len(files) >= 2
   for path in files:
       assert not path.is_symlink()
       assert all(value not in path.read_bytes() for _, _, value in cases)
   print("zero values in logs")
   PY
   ```

6. Run the protocol tests in the [settings ADR](../../architecture/home-settings.md#verification).

   Result: A reverse request ends the connection without a reply. A full
   inspection returns only name and presence for each secret. The hub
   refuses a limited inspection before it reaches the worker.

The file check detects clear test strings in regular profile files,
including database sidecars. It does not cover memory, encoded data or
other programs. The protocol tests inspect the frames separately.

### 6.6 HS-06 — Switch between two paired homes

Use the same candidate for two homes and two away profiles. See
[the home switcher](sync-away-screens.md) and
[the per-home token check](sync-homes-settings.md#63-homes-03--per-home-0600-credential-files-and-path-safety).
Give each profile private directories and a separate log as in HS-05.

> **CAUTION** USE ONLY DISPOSABLE PROFILES AND SYNTHETIC VALUES.
> Pairing gives access to a home. A replacement or removal changes its private store.

| Profile | Initial value of `DEMO_TOKEN` | Access to Studio | Access to Office |
|---|---|---|---|
| Studio | `lab-private-studio` | Own store | None |
| Office | `lab-private-office` | None | Own store |
| First away profile | `lab-private-client` | Full access | Full access |
| Second away profile | No value | Full access | View & approve |

Give each process a different identity. On one computer, set a distinct
`HORIZON_SYNC_NODE_ID` and `HORIZON_SYNC_DEVICE_ID` for each profile.
Use the same identity for each profile at each start. Use separate ports
for the two homes. Start both services after step 1. Keep both services
online except for the loss of connection in step 14.

| Step | Action | Expected result |
|---|---|---|
| 1 | Set the initial values under **This device** before you pair the profiles. | Each private store has only its own value. |
| 2 | Pair the first away profile with both homes. | Both homes appear in Device Sync. The two token files differ and each has mode `0600`. |
| 3 | Select Office in Device Sync. | Settings shows **This device** and **Home · Office**. |
| 4 | On Office, replace `DEMO_TOKEN` with `lab-revised-office`. | Only the value on Office changes. |
| 5 | Change **Keep agents running** on Office. | Only Office has the new option. |
| 6 | Enter `lab-discard-office` in a new replacement form on Office. | The form masks the input. |
| 7 | With Settings open, select Studio in Device Sync. | The Office page clears its names and draft. It cannot save. |
| 8 | Open Settings again. | Studio shows its own option and secret status. The replacement field starts empty. |
| 9 | On Studio, replace `DEMO_TOKEN` with `lab-revised-studio`. | Only Studio gets the new value. |
| 10 | On Studio, add `STUDIO_ONLY` with the value `lab-exclusive-studio`. | Only Studio lists two names. |
| 11 | Start a replacement on Studio with `lab-discard-studio`. | The form masks the input. |
| 12 | Select Office with the draft open. | The Studio page clears its draft and names. |
| 13 | Open Settings again. | Office shows its own option and only `DEMO_TOKEN`. |
| 14 | With another unsaved draft on Office, stop only Office. | The draft and names disappear. No write goes to Studio or the away device. |
| 15 | Start Office again. | The last saved value stays on Office. No draft returns. |
| 16 | Restart the away window. | Office remains the active home. Both homes keep their own values. |

> **CAUTION** REMOVE ONLY THE TEST SECRET FROM OFFICE.
> The removal deletes the value on that home. Use only a disposable second
> profile for the access check.

| Step | Action | Expected result |
|---|---|---|
| 17 | Remove `DEMO_TOKEN` from Office. | The rows on Studio and the away device stay intact. |
| 18 | On Office, add `DEMO_TOKEN` with `lab-revised-office` again. | Office has a name for the access check. |
| 19 | Pair the second away profile with the roles in the table. | It has a separate token for each home. |
| 20 | Open the Studio page with the second profile. | The page shows the Studio names and controls. |
| 21 | With a draft on Studio, select Office. | The Studio page clears the draft and names. |
| 22 | Open Settings again. | Office requires **Full access**. No name or edit control appears. |

At each change, check all profiles as follows. The script in HS-05 checks
two profiles with different names. This task uses four profiles.

- Compare the rows in each private `secrets/secrets.sqlite` with the expected
  name and value pairs. Use a read-only connection. A removed row must be absent.
- Check the name list and `features.keep_agents_through_restart` in each
  `settings.sqlite`. Only Office has a change to the agent option.
- Check all regular profile files and logs for each marker. Include the
  database sidecars. Keep the screenshots outside the profile directories.

A value can occur only in its own private store. No file contains an
unsaved marker. No log contains a value. Record counts only. A change to
another store, a draft on the next home or access from the previous role
is a failure.

### 6.7 HS-07 — Grant access to test accounts

1. Use the candidate checkout. Run
   `cargo nextest run --locked -p horizon-core -p horizon-sync-protocol -- sync_home_settings`.

   An older home, a limited connection, another home key or a changed
   revision cannot accept the grant. The test with two named values accepts
   only a matching test pair. No reply contains a value.

2. Examine the result of
   `sync_home_settings_test_grants_never_return_values_and_expire_with_the_workbench`.

   The home can withdraw website access and keep app access. A new
   workbench has no temporary grant. The public web profile can remain.
   The test uses synthetic values and no device session.

### 6.8 HS-08 — Connect one account on the selected home

1. Select **Home → Connections**. Check the home name. Choose
   **Connect account** and the option to enter an account. Type two
   synthetic values. Do not query the service with synthetic credentials.

   Both fields are masked. No product starts selected. The button
   shows the home and stays disabled until you choose a product.

2. Select both products and confirm. Close and reopen Settings. Choose
   **Disconnect**, clear the check mark for apps, and confirm.

   The home keeps temporary app access. Web access ends. A saved
   profile can remain. No test starts and no secret is added to either vault.

3. Use **Change access** to start a new draft. Cancel it. Repeat and leave
   the page. Return, then repeat HS-06 with another home or a disconnect.

   The draft disappears. No other home receives it. Reload the
   original home to check an uncertain result. Restart the disposable
   home process and reconnect. Temporary grants are gone.

4. On the first home, add synthetic `QA_BROWSERSTACK_USERNAME` and
   `QA_BROWSERSTACK_ACCESS_KEY` as in HS-02. Repeat with a different
   prefix on this device. Open **Connections** and choose a source.

   Only a matching complete pair is selectable. Each option shows
   where the account lives. A named secret keeps its original publication
   policy. Disconnect does not delete the source.

5. Run `cargo nextest run --locked -p horizon-core -- only_a_complete_matching_os_pair_can_be_selected`
   and `cargo nextest run --locked -p horizon-ui -- sync_test_`.

   The fake locked keyring cannot provide a grant. A profile for
   another endpoint is absent. A narrow confirmation keeps both values
   hidden. A limited or older connection cannot open the grant form.

### 6.9 HS-09 — Check the home before opening the client

Follow [TA7](test-access.md#67-ta7--check-access-on-a-different-computer).
Verify two plan rows for a new direct home. A simple settings inspection
must still return no plan rows. Use the same profile for the UI check.

### 6.10 HS-10 — Compare the two test products on the selected home

1. Use two empty profiles. Omit provider variables from both environments.
   Connect the home as in HS-08. Leave the accounts empty. Select
   **Home → Connections**.

   The header and the check identify the same home. Opening the
   page does not query any test account.

2. Select **Check access**. Run `horizon test-capabilities` in a terminal
   on the home. Ask the agent in the same project for `test_capabilities`.

   The two products have the same status on all three surfaces.
   No device starts and no client credential is used. **Reload** clears
   the last check.

3. Use a limited role, a second home or an older home in turn. Run
   `cargo nextest run --locked -p horizon-core -p horizon-sync-protocol -- sync_home_settings`.

   A check requires the selected direct home and the capability.
   A changed account invalidates a request. Malformed plan rows are
   refused. The ten outcomes give the same next steps on either side.

### 6.11 HS-11 — Check app test decisions

Run the `sync_home_settings_app_` tests on the candidate. A Full client
can inspect an empty state but cannot create a test by supplying a ticket.
The decision test declines a pending proposal and rejects a later
approval for the same ticket.
An old peer does not receive a decision. A malformed remote view must
not produce an approval. Repeat the workspace tests in MB4 for an expired
or changed request.

### 6.12 HS-12 — Read the app test beside a conversation

1. Open a disposable project. Expand **App test** on the workspace
   sidebar. Choose **Test account settings**, check the computer and
   close Settings. The workspace must stay open. Repeat with a Full connection to a different home.

   The section identifies the right computer. An idle project explains
   how to propose a test. Refresh on a home with no test leaves it idle.
   The workspace remains usable at 800 by 600.

2. Switch computers with the section open. Disconnect and reconnect.

   A view does not move between computers. A pending action cannot follow
   the connection. A limited connection cannot open the home view.

3. Run `cargo nextest run --locked -p horizon-ui -- sync_test_app_sidebar_`.

   The confirmation distinguishes an upload from reuse, names the exact
   phone, project, commit, test environment, file, digest and screen check,
   and explains the cost. The decision ID stays hidden. The result shows
   session release separately. A malformed result offers no actions.

4. Check a disposable proposal and decline it. Never approve a live
   request for this procedure. To validate a paid run, follow MB3 with
   explicit permission. Check **Stop test** and the provider dashboard
   before treating an uncertain result as resolved.

5. On a private test home, simulate a running app test. Leave the
   sidebar open. Open **Settings** during a refresh and enter a
   disposable value in the home Secrets form. Wait over five seconds.
   The sidebar pauses. The form keeps the value. Save once and check
   that the change reached the test home. Close Settings while the
   reply is in flight. The sidebar must resume on its own and read
   the latest status. A delayed read may wait for the slot. There
   must be no second write or decision. Remove the disposable entry.

### 6.13 HS-13 — Keep access after restart

Use the two private homes from HS-06 and synthetic values with no
service access. Do not select **Check access** with these values.

> **CAUTION** The next step saves a pair on a home and gives it access.
> Check the name of the private home. Use only the test pair.

1. On Office, save `QA_BROWSERSTACK_USERNAME` and
   `QA_BROWSERSTACK_ACCESS_KEY` in **Home → Secrets**. Open
   **Connections** and choose the Office pair. Verify that
   **Keep access after restart** starts clear. Select both products,
   confirm **Allow on Office** and check **Until restart** on both rows.

> **CAUTION** A restart closes the panels on this home. The new
> approval for websites stays active after a restart. Use only Office.

2. Stop and start only this private home. Neither product should show
   **Connected**. Approve apps temporarily. Use **Change access**,
   select the Office pair and websites only, then tick the box. Check
   the name, product and duration before confirming. Websites must show
   **Profile horizon-web-tests** and **Until disconnected**. Apps must still
   show **Until restart**.

> **CAUTION** A pairing gives the client access to Office. Use only
> the private client. Keep its pairing code out of the recording.

3. Close the client and restart Office. Verify the web session store
   before pairing another client with
   `sync_home_settings_remember_web_and_revoke_with_the_client_closed_between_restarts`.
   Reopen the client. Only websites show **Connected**. Studio has
   neither grant, even with the same names. No device or upload starts.

> **CAUTION** Disconnecting ends the selected access. Make sure that
> Office is the test home before you remove or replace an approval.

4. Choose **Disconnect** on Office and confirm websites. Restart Office
   again. No access returns. Both original names must still be present.
   The rows show **Saved on home**. You can select the pair again.
   Repeat with apps or both products, then replace one grant with a
   temporary one. Only the other approval survives.

> **CAUTION** The next step changes a saved value. Use the private home
> and a test pair that no other process needs.

5. Replace a saved value after a persistent grant. Verify **Needs access**.
   Reapprove through **Change access**. Repeat with a missing value and
   withdraw it. An inaccessible vault must fail closed. Repair access
   on the home and choose **Reload**. Run the tests matching
   `sync_home_settings_remember` and `sync_remember` for account,
   profile, node, stale edit, older peer and store permission cases.
   Change the credential generation after preparation, then between
   acceptance and the worker write. In both cases the reply must be
   stale. Restart and check that neither product has a saved approval.
6. Make the window narrow and then wide. Check that the product, status
   and duration stay visible together. Confirm that the settings export,
   replies and logs contain no values.
   A local pair, local keyring and typed pair have no persistent choice.
   A limited client cannot change either duration.

## 7. Pass criteria

All tasks give the specified results. No home write falls back to local storage.

## 8. Cleanup

1. Close the private test windows.

   Result: The test windows close.

2. Stop each test home.

   Result: All test listeners close.

> **CAUTION:** REMOVE ONLY THE PRIVATE TEST PROFILES. Other profiles can contain user data.

3. Remove the test profiles.

   Result: The normal profiles stay in place.

## 9. Record of results

Record the build, executable hash, operating systems, connection type and task
results in the pull request. Attach only the demonstration with synthetic data.
