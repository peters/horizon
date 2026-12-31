---
procedure: remote-browser-credential-unlock
feature: Remote browser Secret Service unlock and relock readiness
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Remote browser Secret Service unlock and relock readiness test procedure

## 1. Purpose

This procedure checks Secret Service unlock on one D-Bus connection and relock
readiness after a Secret Service restart. It also checks interface parity
across Settings, the `browser_credentials` browser tool, and the CLI.

## 2. Applicability

- Candidate: a source build or a release build of Horizon (`#1920`).
- Platforms: Linux with the Secret Service (`org.freedesktop.secrets`), and macOS for the `unlock_unsupported` refusal check.
- This procedure does not test: paid remote device sessions at a provider.

## 3. Safety

> **CAUTION:** USE ONLY AN ISOLATED DESKTOP AND A PRIVATE HOME WITH SYNTHETIC DATA. If you lock or modify the Secret Service of the operator desktop, active applications can lose access to real keys.

## 4. Equipment and preconditions

- On Linux: `dbus-run-session`, `gnome-keyring-daemon`, `gdbus`, and `Xvfb`.
- A frozen candidate and a state path with a private home.
- Synthetic provider configuration only, with no real account keys.

## 5. Setup

1. Run the automated unit tests for the credential store, the host queue, Settings, and MCP dispatch:

   ```bash
   cargo test -p horizon-core --lib remote_browser_credential::
   cargo test -p horizon-core --lib browser::manifest::credentials::
   cargo test -p horizon-ui --lib app::browser_credentials_requests::
   cargo test -p horizon-ui --lib app::browser_remote_credentials::
   cargo test -p horizon-ui --lib app::settings::tests::remote::
   cargo test -p horizon-ui --lib mcp::credentials_dispatch::
   cargo test -p horizon-ui --test background_work_guard
   python3 scripts/check-horizon-mcp-skills.py
   ```

   Result: Every test suite and the skill check pass with exit status 0.

2. On Linux, run the private Secret Service bus regression script:

   ```bash
   ./scripts/browser-smoke/credentials.sh
   ```

   Result: All four ignored tests in `remote_browser_credential::tests::native_keyring` pass on the disposable D-Bus session.

3. Start the isolated desktop with a private home, a private D-Bus session, a Secret Service (`gnome-keyring-daemon`), and a synthetic remote provider bound to `os_keychain`.

   Result: The candidate window opens on the isolated desktop without errors.

## 6. Tasks

### 6.1 RCU-01 — Locked refusal and unlock from Settings

1. Lock the `login` collection on the private D-Bus session.

   Result: The `Locked` property of `/org/freedesktop/secrets/collection/login` is `true`.

2. Open **Settings** and select **Browsers**.

   Result: The **CREDENTIAL STORES** card shows **Locked**, shows `Collection \`login\` is locked.`, and shows **Unlock credential store**. The provider card shows **Locked** and the reference row shows **locked**.

3. Run `horizon browser-credentials status` in the environment of the private home.

   Result: The JSON output has `"ok": true`, `"store_state": "locked"`, `"locked_collection": "login"`, `"can_unlock": true`, and reference `"state": "locked"`.

4. Call `browser_create` for the synthetic remote target while the `login` collection is locked.

   Result: `browser_create` fails with `credentials_not_ready`, opens no panel, opens no automatic password prompt, and names `` `login` ``, `browser_credentials`, `horizon browser-credentials unlock`, and **Unlock credential store**.

5. Click **Unlock credential store** in **Settings** > **Browsers**.

   Result: The button changes to **Unlocking…** and the candidate window continues to draw frames without UI thread stalls.

6. Complete the system unlock prompt on the private D-Bus session.

   Result: The **CREDENTIAL STORES** card changes to **Available**, hides **Unlock credential store**, and shows `Unlocked OS credential store collection \`login\`.`. The provider card changes to **Bound** and the reference row changes to **present**.

### 6.2 RCU-02 — Relock readiness after a Secret Service restart

1. Restart `gnome-keyring-daemon` in locked mode on the private D-Bus session while the candidate runs.

   Result: `org.freedesktop.secrets` changes its bus owner on the private D-Bus session.

2. Run `horizon browser-credentials status` without an allocation attempt.

   Result: The JSON output shows `"store_state": "locked"`, `"locked_collection": "login"`, and reference `"state": "locked"`. **Settings** > **Browsers** shows **Locked**, shows **Unlock credential store**, and clears the earlier unlocked notice.

3. Run `horizon browser-credentials unlock` and complete the prompt on the private D-Bus session.

   Result: The JSON output shows `"ok": true`, `"unlocked": true`, `"collection": "login"`, `"store_state": "available"`, and `"ready": true` on the synthetic provider.

### 6.3 RCU-03 — Dismissed prompt, timeout, and unsupported platform

1. Lock the `login` collection, run `horizon browser-credentials unlock`, and cancel the prompt.

   Result: The command returns `"ok": false` and `"code": "unlock_dismissed"`, and `"store_state"` stays `"locked"`.

2. Run `horizon browser-credentials unlock --timeout-millis 5000` and leave the prompt open for 5 seconds.

   Result: The candidate calls `Prompt.Dismiss()` on the same D-Bus connection, and the command returns `"ok": false` and `"code": "unlock_timeout"`.

3. On macOS, run `horizon browser-credentials unlock`.

   Result: The command returns `"ok": false` and `"code": "unlock_unsupported"`, and **Settings** > **Browsers** omits **Unlock credential store**.

## 7. Pass criteria

- Automated unit suites, `background_work_guard`, `check-horizon-mcp-skills.py`, and `scripts/browser-smoke/credentials.sh` pass.
- `RCU-01`, `RCU-02`, and the applicable platform steps of `RCU-03` produce their expected results with zero secret bytes in output, logs, or screenshots.

## 8. Cleanup

1. Close the candidate window and stop the isolated desktop and private D-Bus session.

   Result: All processes and temporary files of the state path stop and are removed.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
