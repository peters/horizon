---
procedure: cloud-worker-cost
feature: The hourly rate, the daily cost and the run cost of a cloud worker
platforms: [linux]
cost: rents compute
destructive: yes
secrets: [Hetzner API token in Cloud settings, RunPod API key in Cloud settings]
owner: peters
---

# Cloud worker cost test procedure

## 1. Purpose

This procedure makes sure that a cloud card shows the hourly rate, the cost a
day, a week and a month, and the cost of the current run of its worker in the
currency of the provider. It also makes
sure that the run starts at the correct time, and that a reconnect, a restart,
a stop and a resume keep that start correct. It also makes sure that a figure
that Horizon cannot know says why, and that a Ready worker never shows
`estimate pending until ready`.

## 2. Applicability

- Candidate: a build that shows Hetzner rates in euros.
- Platforms: Linux. Providers: Hetzner and RunPod.
- Task 6.1 uses a synthetic cloud of a debug build and rents no compute.
  Tasks 6.2 to 6.5 rent compute.
- This procedure does not test these functions:
  - Totals from RunPod billing. The unit tests of the billing monitor and of
    the cost module cover them.
  - A Ready worker without a rate or a start time. The unit tests of the cost
    module and of the cloud card cover them, because a provider seldom omits
    these values.

## 3. Safety

> **CAUTION:** DELETE THE CLOUDS OF THIS RUN AT THE END. The provider charges
> money until somebody deletes the worker and its storage.

> **CAUTION:** DO NOT PUT A PROVIDER API TOKEN IN A SCREENSHOT OR A LOG. A
> person who gets the token can use the account.

> **CAUTION:** USE ONLY SYNTHETIC CONTENT AND GENERIC WORKSPACE NAMES.
> Screenshots and recordings show the sidebar and the cloud cards.

## 4. Equipment and preconditions

- A frozen debug candidate and its SHA-256.
- The [local device smoke fixture](../../../scripts/device-smoke/README.md),
  `scripts/device-smoke/serve.py`, with `--native-view`.
- For tasks 6.2 to 6.5: a Hetzner API token and a RunPod API key in the Cloud
  settings of the test account, and a synthetic repository with one commit.
- For task 6.4: an agent panel kind and `horizon-browser` from the candidate on
  the `PATH` of Horizon.

## 5. Setup

1. Write a launcher script that sets `HORIZON_CLOUD_COST_PREVIEW=32` and then
   runs the candidate with its arguments. Start the fixture with the launcher
   as `--horizon`.

   Result: The fixture prints its manifest with `vnc_address`.

2. Connect an external VNC viewer to `vnc_address` from `lab.json` to watch the fixture desktop.

   Result: The VNC viewer shows the fixture desktop. Its `frame_sequence`
   advances.

## 6. Tasks

### 6.1 PREVIEW: A synthetic Ready Hetzner cloud

1. Look at the sidebar.

   Result: The group **Cloud** shows the workspace **Synthetic Hetzner cost**
   with `Ready`. The header of the group shows `€0.58/day`.

2. Click the row **Synthetic Hetzner cost**.

   Result: The canvas moves to the card **Synthetic Hetzner cost**. The card
   shows **Ready** and `Hetzner / cpu`. The header shows
   `€0.01 run · €0.58/day`. Under it, the header shows
   `€4.03/wk · €17.52/mo · +€<amount> by <month> <last day> if left running`,
   with the current month in UTC. No amount on the card shows `$`.

3. Wait 3 minutes. Look at the status line of the card.

   Result: The run time after `up` increases. The run started 32 minutes
   before the launch of Horizon.

4. Open the drawer of the card.

   Result: The tab **Machine** shows `4 vCPU · €0.0240/h` next to its name.

5. Scroll the tab **Machine** to the section **Cost**.

   Result: **Rate** shows `€0.0240/h` and the note `compute, net of VAT`.
   **This run** shows an amount in euros and the note
   `estimate since the last start`.

6. Hold the pointer on the rate.

   Result: A tooltip says that the rate is compute only, in euros net of VAT.
   It names the workspace volume, the primary IPv4 address, traffic and VAT as
   not included.

7. Look at **Since creation** in the section **Cost**.

   Result: It shows `Not available` and the note `no billing per worker`.
   It does not show an amount, `billing not read yet` or `Awaiting billing`.

8. Hold the pointer on the cost in the header of the card.

   Result: The tooltip starts with
   `€0.0240/h · €0.58/day · €4.03/week · €17.52/month · €210.24/year`. It
   shows what the worker adds by the end of the month and by `Dec 31` (UTC).
   The tooltip also says that Hetzner reports no billing per worker. It says
   that the run estimate covers only the current run, and that earlier runs,
   stopped periods and kept storage are not in it.

9. Look at the lines under the three figures of the section **Cost**.

   Result: The line `This run · <time> · €<amount> · €0.0240/h` shows, and
   under it `Since creation · not reported by Hetzner`.

10. Close the drawer. Drag the bottom-right corner of the card to the left
    until the card is about half as wide.

    Result: The header first drops the line
    `€4.03/wk · €17.52/mo · … if left running`. The line
    `€0.01 run · €0.58/day` stays until the header has no room for the
    connection indicators. The title stays readable at each width.

### 6.2 LIVE: A Ready Hetzner worker

> **CAUTION:** THIS TASK RENTS A HETZNER SERVER. Do the cleanup at the end.

1. Use a candidate without `HORIZON_CLOUD_COST_PREVIEW`. Deploy a Hetzner
   CPU cloud from the synthetic repository with **Quick start** and the
   cheapest server type. Wait for **Ready**.

   Result: The header of the group of the cloud in the sidebar shows the cost a
   day in euros, which is 24 times the hourly price of the server type.

2. Open the drawer of the card. Scroll the tab **Machine** to the section
   **Cost**.

   Result: **Rate** shows the rate in euros and `compute, net of VAT`. The line
   under the figures shows `This run · <time> · €<amount> · €<rate>/h`.

3. With the Hetzner API or the Hetzner Console, find the server of the cloud,
   its creation time and the hourly price of its type in its location.

   Result: The rate on the card is that price without VAT. The run time on the
   card starts at the creation time of the server. **Last start** in the tab
   **Machine** shows that creation time.

4. Wait until the run is more than 35 minutes old.

   Result: The run amount increases. On a type of €0.0088 an hour, it changes
   from `€0.00` to `€0.01` after about 34 minutes.

5. Look at **Since creation** in the section **Cost**, and at the line under
   the figures.

   Result: **Since creation** shows `Not available` and `no billing per worker`.
   The line `Since creation · not reported by Hetzner` shows under the run line.

### 6.3 RECONNECT: A restart and a reconnect keep the run

1. Write down the run time on the card. Close Horizon normally. Start the same
   candidate again on the same saved session.

   Result: The cloud reconnects. The card shows **Ready** and
   `Reconnected in <time>`.

2. Look at the run time and the run amount.

   Result: The run continues from the creation time of the server. It does not
   start again from zero.

### 6.4 STOP: A stop and a resume

1. On the card, click **Stop worker…** and accept.

   Result: The card shows that the worker stopped. The header shows
   `compute stopped` and no second line. The sidebar shows no daily cost for
   the cloud.

2. On the card, click **Resume worker**. Wait for **Ready**.

   Result: The run starts at the creation time of the new server, not at the
   creation time of the server that the stop deleted.

3. In the agent panel of the cloud workspace, run this command.

   ```sh
   horizon-browser cloud list -o -
   ```

   Result: The entry of the cloud shows `"hourly_rate"` with the rate of the
   card and `"currency": "EUR"`.

### 6.5 RUNPOD: Rates in US dollars

> **CAUTION:** THIS TASK RENTS A RUNPOD WORKER. Do the cleanup at the end.

1. Deploy a RunPod CPU cloud in a second workspace. Wait for **Ready**.

   Result: The card shows the run and the daily cost in US dollars, for example
   `$0.01 run · $1.44/day`.

2. Put both clouds in the same group of the sidebar, for example **Cloud**.

   Result: The header of the group shows one daily sum for each currency, for
   example `€0.58/day + $1.44/day`. Horizon does not add euros to dollars.

## 7. Pass criteria

- Each Hetzner amount and rate on the card, in the header, in the Machine tab
  and in the sidebar shows euros.
- The run of a Hetzner worker starts at the creation time of its server.
  A reconnect and a restart do not change that start.
- A stopped cloud shows no daily cost. A resumed cloud starts a new run.
- A narrow card keeps the run and the daily cost when it drops the second line.
- `cloud_list` gives the currency of each hourly rate.
- A Hetzner cloud shows its total since creation as not available. No Ready
  worker shows `estimate pending until ready`.
- RunPod amounts show US dollars. No sum adds two currencies.

## 8. Cleanup

1. Close the fixture Horizon normally and stop the fixture.

   Result: The fixture removes its private state.

2. Delete each cloud of tasks 6.2 to 6.5 with its storage.

   Result: The provider consoles show no server, pod or volume of this run.

## 9. Record of results

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, put the results in the
pull request. Keep private evidence out of the repository.
