# Technical names and verbs

Use these names in Horizon procedures, reports and guides. Use one name for one
thing. Write a UI label exactly as the UI shows it, in bold, for example
**New cloud**. Add a new name here before you use it in a procedure.

## Test equipment

| Name | Meaning | Do not use |
|---|---|---|
| candidate | The exact Horizon executable under test. A candidate has a commit and a SHA-256. | build under test, binary |
| frozen candidate | A copy of the candidate in a task-owned directory. Nothing changes it during the test. | — |
| isolated desktop | A task-owned desktop with its own display, input and private application state. On Linux, it is an Xvfb display with its own window manager and D-Bus. On macOS, it is a dedicated machine, VM or desktop session. | test desktop, sandbox desktop |
| fixture | The script that starts the isolated desktop and the candidate. | harness, lab |
| candidate window | The operating-system window of the candidate on the isolated desktop. | Horizon window, app window |
| state path | The directory of one run, given to the fixture with `--state`. It holds the private home. | state dir, evidence dir |
| private home | The home directory that the fixture gives the candidate inside the state path. | sandbox home, fake home |
| session folder | The directory of one session under `.horizon/sessions` in the private home. | session dir |
| lane | One platform or provider path through a procedure, for example "Hetzner lane". | track, leg |
| run | One execution of a procedure on one candidate. | pass (as a noun for a run), session |
| evidence | Screenshots, recordings, logs and hashes from a run. Keep private evidence out of the repository. | proof |
| persistent launcher | A task-owned copy of the fixture that keeps its saved session. Start it with `--saved-session`. | persistent fixture |
| restart marker | The file `restart-request` in the state directory of the persistent launcher. When the candidate stops, the launcher finds the file and starts the candidate again. | restart flag |
| fixture terminal | A local terminal panel of the candidate that is not in a cloud. Its commands run inside the fixture. | — |
| worker shell | A Shell panel of a cloud. Its commands run on the worker. | remote terminal |
| synthetic repository | A Git repository that a run makes. It contains only test content. | test repo |
| resource ledger | A private file that records each provider resource that a run makes, with its ID. | inventory (for this file) |
| operator | The person who runs the procedure and owns the provider accounts. | tester, user |
| Secret Service | The D-Bus service that keeps the keys of applications on Linux, for example `gnome-keyring-daemon`. | keyring (as a service name) |
| test tailnet | A tailnet that only tests use. | — |
| contract marker | A line, for example `horizon-tailnet-contract=4`, that a worker image reports to show a function. | — |
| nonce | A random value that a run makes one time. A reply that contains it is current. | token |
| scripted agent | An HTTP agent in a test that answers each request from a list of expected requests and answers. It sends nothing to a network. | mock server |
| proof | The image build, worker check, CI run and fast rerun that Horizon does for a `.horizon` setup that the setup agent wrote. | - |
| setup gate | The tool `scripts/setup-gate.py`. It runs the proof and the desktop preview on a list of real repositories. | real-repository harness |
| gate list | The JSON file that names the repositories of the setup gate, one entry for each repository. | - |
| gate lane | One process of the setup gate. It proves its entries one after another. | shard |
| run name | The name of the setup run of one gate entry, for example `gate-3fa9c1-1-0000`. Horizon makes the names of the Docker resources of the entry from it. | run ID |

## Horizon objects

| Name | Meaning | Do not use |
|---|---|---|
| board | The Horizon canvas that holds workspaces and panels. | canvas (in procedures) |
| Welcome start page | The four-tile page that Horizon shows on an empty board. | empty-state card, empty-board card |
| workspace | A named group of panels on the board. | — |
| Workspaces view | The sidebar view that groups panels under their workspaces. | workspace tab |
| menu search field | The search control at the top of a menu. The **Move to Workspace** menu uses one. | search bar, default text frame |
| zoom selector | The control of a panel that selects **Fit** or a zoom percentage from **25%** to **400%**. | zoom dropdown, zoom menu |
| panel | One terminal, agent, browser or cloud area on the board. | window, pane, tile |
| session | The saved state of a board. An ephemeral session is not saved. | profile |
| Sessions dialog | The dialog of **Menu** › **Sessions**. It lists the saved sessions of the candidate. | session manager, session window |
| session card | One session in the **Sessions** dialog, with its label, its counts and its **Delete** button. | session row, session entry |
| backdrop | The dim rectangle that a dialog paints over the board behind it. | overlay, scrim, dim rectangle |
| cloud | A Horizon cloud panel and its remote worker, storage and sessions. | cloud workspace, cloud panel instance |
| cloud body | The area of a cloud without panels. It shows the steps and the output of the cloud. | empty cloud view |
| stage track | The row of step marks under the header of a cloud. | stepper, progress bar |
| failure cause | The output line that Horizon shows in red as the reason of a failed operation. | root cause, error headline |
| worker | The remote machine or container that runs a cloud. | pod, server, VM (use these only for provider objects) |
| profile | A named entry under `profiles:` in `.horizon/cloud.yml`. | flavor, preset |
| provider | A compute vendor that Horizon supports, for example RunPod or Hetzner. | vendor, backend |
| offer | One worker type with a price from a provider catalog. | quote, SKU |
| ARM | Azure Resource Manager, the management API of Azure. | Azure API, management plane |
| resource group | An Azure container for resources. Horizon gives each operation one resource group. | RG |
| operation URL | The `Azure-AsyncOperation` URL that ARM sends for work that ends later. | status link, LRO URL |
| retail price list | The public Azure price list at `prices.azure.com`. It needs no credential. | pricing API, price sheet |
| VM size | An Azure virtual machine type, for example `Standard_D4s_v3`. | instance type, SKU |
| meter | One billed item in the retail price list, with one price and one unit. | rate, line item |
| tailnet | A Tailscale network that Horizon joins with an auth key. | tailscale network, overlay |
| auth key | A Tailscale key that starts with `tskey-auth-`. It is a secret. | token, join key |
| API credential | A personal API token or OAuth client that the host stores for a saved tailnet. | auth key (for API access) |
| API credential observation | Ready missing/stored kind, pending or unavailable; no credential value or validity proof. | validated credential (for stored presence) |
| personal API token | A Tailscale API access token that starts with `tskey-api-`. It is a secret. | auth key |
| OAuth client | A Tailscale client ID and client secret for API access. | auth key |
| device name | The name of a worker in a tailnet. Other devices use it to reach the worker. | hostname, machine name |
| companion | A second repository that a cloud can use. | sibling repo, linked repo |
| sibling | A companion on the same worker as the cloud. | same-worker companion |
| companion cloud | A companion on its own worker. | — |
| SSH alias | The name `companion-<alias>` that a source worker uses to open SSH to a companion cloud. | host alias |
| agent user | The account `horizon-agent` (UID 10001) that runs agent and shell panels on a worker. | agent account |
| Local Network Bridge | The function that lets a worker reach the local network of the PC. | LNB, network share |
| endpoint | One IPv4 host or DNS name and one TCP port. | network grant |
| source binding | The observed LAN route or tailnet device identity for one endpoint. | owner permission |
| gateway receipt | The operation ID, generation and proxy port of one endpoint gateway. | reusable port authority |
| Remote Hosts overlay | The SSH host chooser. | remote chooser |
| toolbar Menu | The **Menu** button at the right of the toolbar and its menu. It holds Quick Nav, Sessions, Remote Hosts, the cloud actions and Settings. | More menu, overflow menu, Cloud menu |
| New cloud button | The accent **+ New cloud** button in the toolbar. It makes a workspace and opens New cloud for it. | Cloud ▾, place menu |
| New workspace button | The **New** button in the sidebar header next to **Workspaces**. It makes an empty workspace on this computer. | New menu, + Workspace |
| idle period | The value of `idle_stop_minutes` in a profile. It has no effect now. | idle timeout, idle limit |
| idle stop | The stop of a RunPod worker by itself after an idle period without agent activity. Only a worker created before the agent stop, on an image from before it, does this. Horizon does not stop an idle cloud. | auto stop, auto-stop |
| stop request | The file `/run/horizon-worker/stop-request.json` on a worker without a stop credential. The stop service writes it for an agent's stop, and `horizon-worker-stopd --take` gives it to Horizon. | — |
| stop log | The file `/workspace/.horizon/self-stops.jsonl` on a worker. It keeps each agent's stop with its reason. | — |
| host instance | The identity of the Horizon host process that owns the browsers of an agent. Browser tools use it to find the workspace of the agent. It is not a secret. | host ID |
| panel picker | The menu of a cloud that opens a new panel, with the title **Add panel**. | panel menu |
| browser runtime root | The directory in `HORIZON_BROWSER_ROOT` with the private browser state of a host. | browser root |
| control service | The worker service `horizon-cloud-worker serve`. It hosts the browsers of a cloud. With agent isolation, it runs as UID 10001. | browser service, worker service |
| agent isolation | The worker mode in which agent panels and workspace services run as UID 10001. The stock worker image starts it. | sandbox |
| browser tools | The `browser_*` MCP tools of an agent. | browser MCP |
| browser handoff | The request from an agent for a person to control a browser panel. The agent cannot act on the page during the request. | — |
| hand-back | The action of the person who returns the browser panel to the agent. | automatic release |
| profile host | The process `horizon-browser host --config <host file>`. It keeps named browser profiles for agents on the same computer. | profile server |
| background window | A Chromium window that opens without the keyboard focus. A profile host opens each visible page in one. | hidden window |
| browser profile | A named entry under `browser.profiles` in the host file of a profile host, and the persistent folder of its browser. Its pages share its cookies. | profile (alone) |
| host file | The YAML file that `--config` gives to a standalone `horizon-browser`. It holds no credential value. | config file |
| connect client | The process `horizon-browser mcp --connect`. It gives the browser tools of a host to one agent. | MCP proxy |
| image-only profile | A profile without a `build` section. Horizon uses its image and builds nothing. | — |
| base image | The public CPU worker image `ghcr.io/peters/horizon-worker-base`. Horizon pins it by digest. | default image, stock image |
| quick start | The **New cloud** choice that runs a repository without `.horizon/cloud.yml` on the base image, with the built-in profile `quick-start`. | easy start, default cloud |
| token chain | A GitHub App user access token, its refresh token and their expiry times. Each refresh gives a new token chain and cancels the old one. It is a secret. | token pair |
| chain service | The worker service `horizon-worker-github serve`. It runs as root, refreshes the token chain and gives agents access to the granted repositories. | GitHub daemon |
| GitHub socket | The file `/run/horizon-worker/github.sock` on a worker. Agents ask the chain service through it. | agent socket |
| fake GitHub | A small HTTP server on `127.0.0.1` that answers refresh requests with synthetic tokens. | mock GitHub |
| Git proxy | The loopback HTTPS proxy of the chain service on `127.0.0.1:47281`. Git on the worker reaches `github.com` through it. It adds an access token only to requests for a granted repository. | credential proxy, Git gateway |
| access request | A request of an agent session for GitHub access to one repository, made with the `github_access` MCP tool. The person allows it or denies it in Horizon. | permission request |
| cloud grant | Access that **Allow for this cloud** gives to every session of a cloud. The worker stores it with the token chain. | permanent grant |
| task grant | Access that **Allow for this task** gives to the one agent session that asked, until that session ends. The worker keeps it with the access requests. | session grant, temporary grant |

## Sync

| Name | Meaning | Do not use |
|---|---|---|
| hub | The `horizon-hub` service. It keeps the catalog, the terminal screens and the input queue of the paired devices. | relay, sync server |
| home | The computer, with or without a display, that runs the terminals, the agents, the machines and the hub in the Horizon process. It is the home workstation of the sync contract. | host, primary, main PC, home server |
| home workstation | The workstation where the work runs. It owns the board, the terminals, the agents and the machines. | host, primary, main PC |
| away device | A second device that connects to a home, shows the board of that home and sends its actions to it. | client, remote device, secondary |
| pairing code | A single-use code of eight characters from an alphabet of 32 characters. It pairs one away device with a home and stops after 10 minutes. | join code, invite code, token |
| pairing link | A link of the form `horizon://pair?home=<host>[:<port>]&code=<code>` that fills the home address and the pairing code. An IPv6 address uses `[<ipv6>]` or `[<ipv6>]:<port>`. | invite link, join link, pairing URL |
| home board | The board of the home workstation. | remote board, source board |
| home health | The CPU, memory, disk space and uptime reading that a home publishes for itself. | host metrics, system telemetry |
| mirror panel | A panel on an away device that shows a terminal of the home workstation. It has no local process. | remote panel, synced panel |
| source terminal | The terminal on the home workstation that a mirror panel shows. | origin terminal |
| sync contract | The list of sync requirements in `docs/architecture/sync-contract.md`. | sync spec |
| rig | The hub, the home candidate and the away candidate of the sync contract procedure, each with a private home. | sync lab |
| tailnet name | The name of a home in its tailnet. It is the first label of the MagicDNS name. Each away device saves it in the address of the home. | machine name, node name |
| MagicDNS name | The full DNS name that Tailscale gives a device, for example `cloud-node.example.ts.net`. | FQDN |
| trusted computer | A private computer with a signing key. An away device registers its public key with each home before a loss. | recovery server |
| recovery handle | A public identifier for one generation of a pairing. It changes with the credential. | device token |
| recovery reference | A home count and digest of the proposed replacements. The trusted computer signs this value. | pairing code |
| device ID | The identity that an away device sends when it pairs. A home keeps one row for each device ID. | device token |
| unlock partner | A Tang server (a Tang partner) or the TPM of the VM. It lets the encrypted disk of a cloud home unlock with no person. | unlock peer |
| restore drill | A test that makes disks and a VM from the snapshots of a cloud home and records the time. | DR test |
| cloud home | A home on a VM that the operator rents from a provider. | cloud hub, home VM |
| TPM pin | The Clevis `tpm2` pin of the unlock binding. It unlocks the disk only on the VM that sealed it. | TPM key |
| disk passphrase | The LUKS passphrase of the encrypted disk of a cloud home. A password manager keeps it. It is a secret. | recovery key |
| start drill | A restore drill that starts the VM with no network path. It does not test the unlock. | dry restore |
| takeover | The change after which a restored VM is the home. The old VM stays off. | cutover |
| restore script | The script of the operator that makes the disks and the VM of a restore from snapshots. The operator keeps it outside the home. |- |
| run wrapper | The command of a password manager that gives a secret to one program and does not print it, for example `nodkey run`. |- |
| browser shell | The shell in the web console of a provider. It needs only a browser and the cloud account. | cloud console (for the shell) |
| recovery matrix | The tests `REC-01` to `REC-32` of the home recovery procedure. | DR plan |
| RPO | The recovery point objective: the maximum work that an event can lose. |- |
| RTO | The recovery time objective: the maximum time until the home works again after an event. |- |

## Install and build

| Name | Meaning | Do not use |
|---|---|---|
| release build | A Horizon executable from a GitHub release or Homebrew. It has the default features only. | prebuilt, official build |
| source build | A Horizon executable that you build with `cargo` from the repository. | local build, dev build |
| main build | The Linux x64 executable that CI builds from one commit of `main` and keeps for 7 days. It is not a release build. | nightly, CI binary |
| feature | A Cargo feature that adds a function at build time, for example `speech`. | flag, option |
| platform | One operating system that Horizon supports: Linux or macOS. | OS (in text), target |
| platform support | The list of functions that work on each platform, in `docs/platform-support.md`. | compatibility matrix |
| welcome board | A planned sample workspace that opens on the first start. | tour, onboarding board |
| doctor | A planned command that examines this computer and reports what Horizon needs. | health check, diagnostics |

## Browser frame tests

| Name | Meaning | Do not use |
|---|---|---|
| Chromium | The local Chromium browser backend. | — |
| Firefox | The local Firefox browser backend. | — |
| Safari | The local Safari browser backend. | — |
| geckodriver | The driver that starts and controls the local Firefox session. | — |
| child frame | A document embedded in another browser document. | — |
| cross-origin frame | A child frame whose origin differs from its parent document. | — |
| HTTP fixture | A task-owned loopback server and synthetic pages for a browser test. | — |
| document reference | A short-lived browser node reference tied to one document. | — |

## UI code

| Name | Meaning | Do not use |
|---|---|---|
| UI thread | The thread that runs the Horizon window and calls `App::ui`. It is the main thread of the process. | render thread, GUI thread |
| frame | One call of `Context::run_ui` that lays out and paints the window. It runs one or more passes and paints only the last one. | tick (for a frame) |
| pass | One run of `App::ui` in a frame. A frame usually has one pass. egui runs one more pass, up to `Options::max_passes`, when code calls `request_discard`. | frame (for a pass) |
| worker thread | A thread that does blocking work for the UI and sends the result back. | background task |
| generation | A number that the UI increases when a request starts or its context changes. A result with an older generation is dropped. | epoch, version |
| fence | A value that tells a worker thread to wait for earlier work, or to write nothing when its board was replaced. | barrier |

## Technical verbs

| Verb | Meaning |
|---|---|
| deploy | Put a candidate image and source on a worker and start it. |
| provision | Make a new provider resource, for example a server or a volume. |
| enroll | Join a worker to a tailnet. |
| reconcile | Compare the local record with the provider and correct the local record. |
| poll | Send the same read request at intervals until a state changes. |
| squash-merge | Merge a pull request as one commit. |
| freeze | Copy a candidate to a task-owned directory and record its hash. |
| bind | Make a host path available at a path inside the fixture. |
| pin | Record a host key, a commit or an image digest as the only accepted value. A client then refuses a different value. |
| revoke | Remove the access that a credential gives at the provider or at the worker. On an away device, the button **Remove** revokes another away device. |
| refresh | Exchange a refresh token for a new token chain at GitHub. |
| forward | Connect a port on the worker to a device through the Local Network Bridge. |

## Video capture

| Name | Meaning | Do not use |
|---|---|---|
| WebM | The video file format used for browser capture. | — |
| AV1 | The video codec used in a WebM recording. | — |
| recording | A temporary video file from a panel's decoded image source. | — |
