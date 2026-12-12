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

This procedure checks where Horizon saves each setting. It tests SYNC-160.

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
