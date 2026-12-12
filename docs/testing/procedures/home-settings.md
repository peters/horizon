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

2. Select a different frame rate in **Device streaming**.

   Result: The banner tells you to restart the home service.

3. Select **Reload**.

   Result: The new limit stays in the list.

4. Examine **Agents** under **This device**.

   Result: The local option keeps its original value.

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
   cargo test --locked -p horizon-core --test sync_home_service sync_home_settings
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

6. Run the protocol tests in the [settings ADR](../../architecture/home-settings.md#verification-contract).

   Result: A reverse request ends the connection without a reply. A full
   inspection returns only name and presence for each secret. The hub
   refuses a limited inspection before it reaches the worker.

The file check detects clear test strings in regular profile files,
including database sidecars. It does not cover memory, encoded data or
other programs. The protocol tests inspect the frames separately.

## 7. Pass criteria

All tasks give the specified results. No home write falls back to local storage.

## 8. Cleanup

1. Close the private test windows.

   Result: The test windows close.

2. Stop the test home.

   Result: The test listener closes.

> **CAUTION:** REMOVE ONLY THE PRIVATE TEST PROFILES. Other profiles can contain user data.

3. Remove the test profiles.

   Result: The normal profiles stay in place.

## 9. Record of results

Record the build, executable hash, operating systems, connection type and task
results in the pull request. Attach only the demonstration with synthetic data.
