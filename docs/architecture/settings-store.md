# Settings store

Horizon keeps its settings in one SQLite file, `settings.sqlite`. It is the only
settings file that Horizon reads and writes. YAML is an export that a person asks
for, not a file that Horizon reads again.

## Where the files are

The store is next to the configuration path that the run resolves. That path
identifies the instance; it is not a file at rest. The store is one file: the
default rollback journal is deleted at each commit, and Horizon writes no other
file after a save.

| Configuration path of the run | Store |
|---|---|
| `~/.horizon/config.yaml` | `~/.horizon/settings.sqlite` |
| `<dir>/horizon.yaml` | `<dir>/settings.sqlite` |
| `<dir>/smoke.yml` | `<dir>/smoke.settings.sqlite` |

A second configuration in one folder keeps its own store. A run that names
`--config` or `HORIZON_HOME` therefore never reads or writes the store of the
user. See [the Horizon home procedure](../testing/procedures/horizon-home.md).

## The tables

The store has schema version 1.

| Table | Rows |
|---|---|
| `settings` | One row for each configuration section: `version`, `window`, `appearance`, `shortcuts`, `overlays`, `features`, `browser`, `remote_hosts`, `browser_host`, `browser_routes`, `browser_default_route`, `presets`, `workspaces`. |
| `meta` | `schema_version`, `saved_at`, and `mirror_sha256` (the hash of the canonical YAML of the last save). |

Each `settings` row has a `format` column. This build writes `json`. A build that
reads another format refuses the store.

A row of a section that this build does not know stays in the store. An older
Horizon does not delete the settings of a newer one.

## Decision

Keep only `name` and `proxy` in each `browser_routes` entry.
Older versions refuse other fields in that entry.
Store `browser_default_route` as a separate JSON string in the same transaction.
The string is `direct` or one of the route names.
Older versions ignore this section and keep it when they save.
The YAML export marks the selected route with `default: true`.

A store from an older version has no selection and starts with **Direct**.
An older version can remove or rename the selected route without changing the new section.
If the name has no matching row, log a warning and clear the selection.
Keep the other settings. The next save writes `direct`.
This rule applies only to a removed row in the store.
A request for an unknown route or a failed proxy connection still fails.

## Verification

Run `cargo test -p horizon-core config_store`.
`named_browser_routes_survive_a_store_round_trip` checks the saved name,
the strict reader of the older format, the export and a change to **Direct**.
`legacy_route_lists_and_removal_of_the_selected_row_keep_other_settings`
checks a store without the new section and a list that no longer has the selected route.
`a_section_that_this_build_does_not_know_survives_a_save` checks that an older writer keeps a new section.

## What Horizon does at a start

1. Read the store.
2. Import a `config.yaml` copy **only when the store does not exist**.
3. Run the migrations of the configuration version and check the values.
4. Write the store when the start imported a copy or ran a migration.
5. Keep an imported copy aside as `config.yaml.imported-<time>`.

A start that finds a store does not read a YAML copy. A copy that lies next to a
store stays exactly as the person left it, and one log line names the file that
holds the settings. A copy that this start imported is kept as
`config.yaml.imported-<time>`, with every byte, so it cannot come back as a
setting.

Every reader of the settings goes through the store: the Settings window, the
Advanced section of that window, `--export-config`, the headless native App Automate
modes (`--native-run`, `--native-mcp`, `--native-catalog`), and a cloud
`browserstack_credentials` grant. Those readers use `Config::read`, which
answers from the store, so they also work after the start that kept the imported
copy aside. No reader parses a copy into a setting that a later save writes.

## No setting is lost

| Rule | Reason |
|---|---|
| Only a migration rewrites settings, and it writes the store. | The store is the authority; no other file holds a second version of a setting. |
| An imported copy keeps every byte in `config.yaml.imported-<time>`. | Comments, key order, a key that this build does not model and an unknown section stay in the file. |
| A save writes one transaction. | A store that fails leaves the previous settings in place. |
| A store that cannot be read is never replaced by the defaults. | Defaults must not replace the settings of a person. |
| A store of another schema is refused, and neither file is written. | The store may hold settings of a newer Horizon. |
| A preset of an agent that Horizon removed goes. Refer to [the supported agents](agent-kinds.md). | This build cannot start it. |
| A build of an older Horizon still reads the store. | `schema_version` decides, not the build date. |

## The export

`horizon --export-config [<path>]` writes the settings as YAML. Without a path it
writes the configuration path of the run, which is `~/.horizon/config.yaml` by
default. With `--config <path>` it writes `<path>`.

The export serves a person who reads the settings and a tool that reads them. It
is not a setting: Horizon never reads it back, and a change in it does nothing. A
setting changes in the Settings window, in `horizon --config`, or in the store.
`--export-config` reads the store only, never a YAML copy, and it reports an
error when the store does not exist, because there is then no setting to export.
An export replaces an existing file at its destination, so a hand-written
`config.yaml` that no start has imported yet is not a destination that an export
chooses by itself: without a store, the command stops before it writes.

## When a write happens

A save and a reload run on the settings thread, not on the UI thread. The
Settings window reads the version, shows `Saving`, and applies the answer in a
later frame. The reasons are in [the UI thread guide](ui-thread.md): a save
commits the store with `synchronous=FULL`. After the settings thread queues an
answer, it wakes the UI context directly, so the window does not poll while a
request runs.

| Event | What runs on the settings thread |
|---|---|
| Save in the Settings window | Write the store, record its new modification time, and answer with the saved settings as YAML. |
| Save of a preference | Write the store, record its new modification time, and answer with the saved settings. |
| The store changed on disk | Read the settings, answer with them. |

When a save answer applies, Horizon updates its recorded modification time from
that answer. The periodic store check skips while a settings request runs and
never reloads a save that this window wrote. A change by another process still
gives a new modification time and starts one reload when the 2 s check runs. A
reload stays active from the moment Horizon asks for it until its answer
arrives, so the window never starts a second one. The bar at the bottom of the
Settings panel shows `Saving` while a write runs and `Saved` when it ends.

## Failures

| Condition | Result |
|---|---|
| A configuration that a person named exists nowhere | Horizon reports an error. It does not start with the settings of the user. |
| The store is damaged and a `config.yaml` copy exists | Horizon reports the store, moves the damaged file to `settings.sqlite.damaged-<time>`, and writes a new store from that copy, then keeps the copy aside. |
| The store is damaged and no copy exists, but a `config.yaml.imported-*` file does | Horizon repairs the store from the newest kept file. The settings of the person come back, and the damaged file stays for examination. |
| The store is damaged and no copy exists | Horizon reports the path and the reason. It does not use the default settings, and the damaged file stays where it is. |
| The store has a schema of another Horizon version | Horizon refuses the store and reports both versions. It writes nothing in its place. |
| A copy that the first start imports does not parse | Horizon reports an error and keeps the copy. |
| The store does not exist and no copy exists | Horizon uses the default settings. It writes no file until a setting changes. |

## Features

`features.keep_agents_through_restart` (default `false`) controls whether local
agent panels run inside a `horizon --panel-holder` process so they stay alive
when Horizon exits or restarts and reattach on the next start. Close a panel to
end its held program. Shell, command, SSH, machine, browser, device, and editor
panels always run without a holder.

`features.restart_updated_agents` (default `false`) controls whether Horizon
restarts a local agent panel whose agent program was updated on disk. Each
minute, a worker thread reads `/proc` for the agent process under each agent
panel. A process is on an older program when the kernel shows its executable as
`(deleted)`, or when its launch name now resolves to another native program. A
launch name that resolves to a script counts only as `(deleted)`. A managed
Pi install keeps each release in its own folder, so a Pi process is also on an
older program when the `current-version` file in the folder of its
`PI_MANAGED_INSTALL_ROOT` variable changed more than one second after the
process started. Only the process of a Pi panel gets this check, because child
programs inherit the variable (see
[the agent update ADR](agent-updates.md)). Horizon
restarts the panel through the normal panel restart, which resumes the same
conversation, when the agent has been idle or done for two minutes, the panel
is not focused, and no planned restart of the home waits. A panel restarts
again only for another older program. The check runs on Linux only, in the
windowless home and in a window that draws frames.

`features.conversation_view` (default `true`, config version 17) controls
whether agent panels open in Conversation view with a **Terminal** tab in the
title bar. Existing stores below version 17 are moved once to `true` by the
`v16 -> v17` migration, because earlier builds wrote the old default `false`
whenever the store was saved. A person who had turned the view off on purpose
before version 17 must turn it off once more; an explicit `false` saved at
version 17 or above stays `false` across reloads and restarts. An older Horizon
build that reads a version 17 store under schema version 1 skips higher
config-version migrations and reads the stored value as is. Horizon ignores the
key `features.conversation_views` of an earlier build, and the next write of the
section removes it.

`features.conversation_pty_width` (default `fixed`, config version 18) controls
whether an agent panel that entered Conversation view keeps a PTY of at least
120 columns and 30 rows (`fixed`) or resizes with the panel (`follow_panel`).
Existing stores below version 18 are moved once to `fixed` by the `v17 -> v18`
migration, because earlier builds wrote the old default `follow_panel` whenever
the store was saved. An explicit `follow_panel` saved at version 18 or above
stays `follow_panel` across reloads and restarts, and a store written by a
newer config version (above 18) is not modified. **Settings > Agents** shows
the **Keep a wide terminal in agent panels** switch directly under
**Conversation view for agent panels** only when `features.conversation_view`
is `true`.

`features.conversation_why_strip` (default `true`) controls whether an agent
panel in Conversation view shows the fixed 34-point session why strip directly
below the panel title bar. **Settings > Agents** shows the **Show why strip**
switch under **Conversation view for agent panels** only when
`features.conversation_view` is `true`. Turning it off persists `false` in the
store and restores the exact Conversation view layout with no strip row.

`features.conversation_auto_save_files` (default `true`) controls whether an
away desktop automatically saves non-picture agent-sent files up to 25 MiB to
`Downloads/Horizon` while the mirrored panel is open in Conversation view.
**Settings > Agents** shows the **Save sent files automatically** switch below
**Show why strip** only when `features.conversation_view` is `true`. A store
without the key reads as `true`. Turning it off persists `false` in the store
and stops new automatic saves while keeping manual **Download** and active
transfers.

`features.zoom_text_boost` (default `true`) controls whether local terminal
text and the title bar and status line of a canvas panel increase in size on a
zoomed-out canvas so they stay readable. **Settings > General** shows the
**Readable panel text when zoomed out** switch in the **APPEARANCE** card. A
store without the key reads as `true`. Turning it off persists `false` in the
store and keeps local terminals at the unboosted 13-point base and panel chrome
at its unboosted height at every canvas zoom.

## What is not in the store

| Item | Owner |
|---|---|
| Browser profiles, cookies and site storage | Chromium and Firefox. |
| Audit records in `~/.horizon/audit` | The append-only audit log. |
| Named secret values for agents | The private `secrets/secrets.sqlite` file on the selected computer. See [settings and named secrets](home-settings.md). |
| Other credential values | The OS credential store. The configuration holds only references. |
| Agent plugin manifests | The agents that read them. |
| Board, panels and workspaces of a session | `sessions/<id>/runtime.sqlite`. |

## Rules for a host process

A later session host writes the settings of the person, so these rules keep the
one writer:

1. The store has one writer. Clients never open the file.
2. A save of one section is one transaction.
3. A host on another machine writes the settings through the host, and a client
   reads the sections. A file on one machine is never the record.
