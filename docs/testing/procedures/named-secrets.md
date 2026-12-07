---
procedure: named-secrets
feature: Named secrets for local agent panels
platforms: [linux, macos]
cost: none
destructive: yes
secrets: [synthetic test marker values only]
owner: peters
---

# Named secrets test procedure

## 1. Purpose

This procedure shows that Horizon injects named secrets only into local agent
panels and never into plain shell or SSH panels. It also shows that Horizon
masks values in **Settings** and writes no secret values to `settings.sqlite`,
exported YAML, or saved session files.

## 2. Applicability

- Candidate: each candidate that changes named secrets, panel environment setup,
  or the **Secrets** tab in **Settings**.
- Platforms: Linux on an isolated desktop, and macOS in an isolated desktop
  session.
- This procedure does not test: real provider credentials, remote browser
  credentials, or remote SSH key authentication.

## 3. Safety

> **CAUTION:** USE ONLY SYNTHETIC PLACEHOLDER VALUES IN A NEW PRIVATE HOME. If
> you type a real credential, the run writes it in clear text inside the test
> state path.

> **CAUTION:** STOP ONLY THE CANDIDATE WINDOW AND ISOLATED DESKTOP OF THIS RUN.
> If you stop other processes, you close the active session of the operator.

## 4. Equipment and preconditions

- A Linux computer with `Xvfb`, `openbox`, `xdotool`, `ffmpeg`, and Python 3, or
  a macOS computer with an isolated desktop session.
- A frozen candidate at `<state>/bin/horizon` and its SHA-256 hash.
- A new private home at `<state>/home/.horizon` with mode `0700`.
- Two synthetic test markers: `DEMO_TOKEN_EXAMPLE_1` and `DEMO_TOKEN_EXAMPLE_2`.

## 5. Setup

1. Start an isolated desktop and set `HORIZON_HOME=<state>/home/.horizon`.

   Result: The isolated desktop runs with an empty private home.

2. Start the frozen candidate on the isolated desktop.

   Result: The candidate window opens on the isolated desktop.

## 6. Tasks

### 6.1 NS-1 — Add a named secret in Settings

1. Press `Ctrl+Shift+Comma` in the candidate window.

   Result: The **Settings** panel opens on the right side of the board.

2. Click **Secrets** in the Settings menu.

   Result: The **Named secrets** card shows `0 of 64 names` and the **Add a
   secret** card shows the name and value fields.

3. Type `EXAMPLE_AGENT_TOKEN` in the name field and `DEMO_TOKEN_EXAMPLE_1` in
   the secret value field.

   Result: The value field masks each character as bullets and enables **Store**.

4. Click **Store**, and then click **Save**.

   Result: The row `EXAMPLE_AGENT_TOKEN` shows `•••••••• · Stored on this
   computer`, and the status bar shows `Saved`. `DEMO_TOKEN_EXAMPLE_1` does not
   appear on screen.

5. Examine `<state>/home/.horizon/secrets` and
   `<state>/home/.horizon/secrets/secrets.sqlite` on Unix.

   Result: The folder has mode `0700` and the file has mode `0600`.

### 6.2 NS-2 — Check local agent injection and shell isolation

1. Open a local agent panel (for example **Pi** or a preset with `kind: pi` that
   runs `/bin/sh -c 'printf "agent:%s\n" "$EXAMPLE_AGENT_TOKEN"; sleep 30'`).

   Result: The local agent panel shows `agent:DEMO_TOKEN_EXAMPLE_1`.

2. Open a plain **Shell** panel, type
   `printf 'shell:%s\n' "$EXAMPLE_AGENT_TOKEN"`, and press `Enter`.

   Result: The **Shell** panel shows `shell:` without `DEMO_TOKEN_EXAMPLE_1`.

### 6.3 NS-3 — Check reserved-name refusal, replacement, and restore

1. In **Settings** > **Secrets**, type `LD_PRELOAD` in the name field, type
   `DEMO_TOKEN_EXAMPLE_2` in the value field, and click **Store**.

   Result: A red message refuses `LD_PRELOAD` as a reserved name, and the count
   stays `1 of 64 names`.

2. Click **Replace value** on `EXAMPLE_AGENT_TOKEN`, type
   `DEMO_TOKEN_EXAMPLE_2`, and click **Store**.

   Result: The masked row shows `•••••••• · Stored on this computer` and does
   not show `DEMO_TOKEN_EXAMPLE_2`.

3. Close the candidate window cleanly and start the frozen candidate again with
   the same `HORIZON_HOME`.

   Result: A newly started or restored local agent panel reads
   `DEMO_TOKEN_EXAMPLE_2` from `secrets.sqlite`.

### 6.4 NS-4 — Check missing-file state, export, and deletion

> **CAUTION:** DELETE ONLY `<state>/home/.horizon/secrets/secrets.sqlite` FROM
> THIS RUN. If you delete another file, you lose data outside this run.

1. Stop the candidate, remove `<state>/home/.horizon/secrets/secrets.sqlite`,
   and start the frozen candidate again.

   Result: **Settings** > **Secrets** lists `EXAMPLE_AGENT_TOKEN` with `No value
   on this computer`, and a local agent panel receives no value for it.

2. Store `DEMO_TOKEN_EXAMPLE_2` again with **Replace value**, run
   `<state>/bin/horizon --config <state>/home/.horizon/config.yaml --export-config <state>/exported.yaml`,
   and examine `<state>/exported.yaml`.

   Result: `<state>/exported.yaml` lists `EXAMPLE_AGENT_TOKEN` under
   `secrets.names` and holds neither `DEMO_TOKEN_EXAMPLE_1` nor
   `DEMO_TOKEN_EXAMPLE_2`.

3. In **Settings** > **Secrets**, click **Delete** on `EXAMPLE_AGENT_TOKEN`,
   click **Confirm delete**, and click **Save**.

   Result: The row disappears, the count shows `0 of 64 names`, and the status
   bar shows `Saved`.

4. Search `<state>/home/.horizon` and `<state>/exported.yaml` for
   `DEMO_TOKEN_EXAMPLE_1` and `DEMO_TOKEN_EXAMPLE_2`.

   Result: No file in `<state>/home/.horizon` or `<state>/exported.yaml` holds
   either marker.

## 7. Pass criteria

- Every result in section 6 occurs.
- Local agent panels receive configured named secrets, and plain **Shell**
  panels receive none.
- Neither marker appears on screen, in `settings.sqlite`, in exported YAML, or
  in saved session files.
- `<state>/home/.horizon/secrets` has mode `0700` and `secrets.sqlite` has mode
  `0600`.

## 8. Cleanup

1. Close the candidate window of this run.

   Result: The candidate process exits.

2. Stop the isolated desktop and remove `<state>`.

   Result: No process or file from this run remains.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
