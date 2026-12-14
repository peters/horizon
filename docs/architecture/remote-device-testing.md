# Native app tests on BrowserStack

> **Historical design.** [Change 2074](https://github.com/peters/horizon/pull/2074)
> removed the runner described below. For current instructions use
> [Horizon mobile](../../assets/plugins/codex/skills/horizon-mobile/SKILL.md).
> Call `test_capabilities` on the project host to check access first.
> A capacity result cannot build, sign or approve an app.

A project declares its builds, matrix, backend and recipes in `AGENTS.md`.
The MCP tools and CLI use the same native host.
The host builds and uploads each platform once.
It runs at most two device lanes within the current App Automate quota.
Managed services give each lane its own synthetic backend and loopback port.
Contracts with any fixed service port run one lane at a time.
The report records the effective concurrency.
Only `provider: browserstack` is supported; other provider names fail contract validation.
Browser sessions use a separate quota.

Use [the test procedure](../testing/procedures/native-app-automate.md) for acceptance tests.
Use [the schema](remote-device-testing.schema.json) for the project contract.
Use [the STE rules](../style/ste-rules.md) and [technical names](../style/technical-names.md) for procedure changes.

## 1. Host requirements

| Item | Requirement |
|---|---|
| Native host | Linux or macOS. |
| iOS build | An approved Mac with Xcode and unattended SSH access. |
| Android build | The project's Android SDK and JDK. |
| Credentials | Horizon OS credential-store bindings for the selected provider. |
| Tunnel | An approved BrowserStack Local executable with a recorded SHA-256. |
| State | Private directories on the same qualified filesystem. |

The provider re-signs unsigned Debug IPA files.
This workflow does not distribute production apps.
The project supplies its build requirements.

## 2. Prepare the host

> **CAUTION:** KEEP PROVIDER CREDENTIALS IN HORIZON.
> Credentials in commands, contracts or tool arguments can expose the account.

1. Configure the `browserstack` provider's OS credential-store bindings in Horizon.

   Result: The native host uses the configured credentials without a login prompt.

2. If the OS keyring is locked, unlock it locally.

   Result: Horizon can read the configured bindings. Do not send the password to an agent.

3. Install the approved BrowserStack Local executable.

   Result: The tunnel path names a trusted executable.

4. Record its approved SHA-256.

   Result: The native host refuses changed executable bytes.

5. Create a private state directory.

   Result: The current user owns the directory. Other users cannot read it.

6. Create the machine-local client file.

   Result: The file has mode `0600`. Its absolute paths have no symlink components.

   ```json
   {
     "version": 1,
     "owner": "<fresh UUID for this project client>",
     "project": "/absolute/path/to/isolated-app-checkout",
     "state": "/absolute/path/to/private/shared-native-state",
     "provider": "browserstack",
     "tunnel_binary": "/absolute/path/to/verified/BrowserStackLocal",
     "tunnel_sha256": "<approved SHA-256>"
   }
   ```

Clients for the same provider account must use the same state directory.
Keep the owner UUID unchanged for recovery.
The host locks the canonical project directory for the actor lifetime.
Different owners, accounts and state directories cannot execute concurrently on the same directory.
Retained unfinished records still require their original owner and private state for reconciliation.
Do not replace it to bypass uncertain work.
The host retains the project's directory identity.
It reads declared files through that retained directory.
Artifact capture checks the opened inode change timestamp and verifies a second full read before upload.
A changing source returns a typed refusal.
HTTP and WebSocket launch arguments must also use one consistent TLS mode for each declared tunnel port, including fixed and managed bindings; conflicts fail during contract validation before builds or backend setup.

Tunnel files retain their original file and parent descriptors for cleanup.
An observed replacement entry retains uncertainty and is never removed as the owned file.

7. Register the packaged executable as one MCP server.

   Result: The selected project and credentials come from host configuration.

   ```json
   {
     "mcpServers": {
       "horizon-native": {
         "command": "/absolute/path/to/horizon",
         "args": ["--native-mcp", "--client", "/absolute/path/to/client.json"]
       }
     }
   }
   ```

8. Set the MCP timeout to at least the requested run lifetime.

   Result: The timeout covers a run of up to 1,800 seconds.

9. Enable MCP progress notifications.

   Result: The client receives build, session and recipe events.

The standalone development executable uses `horizon-native --mcp --client <file>`.
MCP arguments cannot replace the configured project or credentials.

### A host with credential files and no tunnel

A server can run `horizon-native` with no OS keyring.
The client file then names one private file for each authentication reference of the provider.
The names are the same as in the `credential_files` of the `horizon-browser` host file.

```json
{
  "version": 1,
  "owner": "<fresh UUID for this project client>",
  "project": "/absolute/path/to/isolated-app-checkout",
  "state": "/absolute/path/to/private/shared-native-state",
  "provider": "browserstack",
  "tunnel_binary": "/absolute/path/to/verified/BrowserStackLocal",
  "tunnel_sha256": "<approved SHA-256>",
  "credential_files": {
    "browserstack-user": "/run/secrets/browserstack-user",
    "browserstack-key": "/run/secrets/browserstack-key"
  }
}
```

1. Put each credential value in its own file.

   Result: The host reads each file again at each start.
   It removes one final line break.

2. Make each file a regular file of the user that runs the host, with mode `0600` or stricter.

   Result: The host refuses a link in any part of the path, a file of another owner,
   a file that the group or other users can read, a file larger than 4 KiB and a value that does not fit the scheme.

3. Name exactly one file for each authentication reference of the provider.

   Result: The host refuses a missing or an extra reference and a relative path.

4. Remove `credential_bindings` from that provider in the Horizon configuration.

   Result: The host refuses a provider with `credential_bindings`, also with bindings to environment variables.

With `credential_files`, the host never opens the OS keyring.
Without it, the host reads the OS-store bindings as before.
`horizon --native-catalog` still reads the OS-store bindings.

The checks of the files do not keep a value from a process of the same user.
The MCP client usually runs as that user.
On macOS, `/tmp` and `/var` are links. Give a path under `/private` there.

A project whose app uses only public backends needs no tunnel.

5. Leave out `tunnel` in the project contract.

   Result: The host starts no BrowserStack Local and no tunnel guardian.
   The session asks for no `local` and no `localIdentifier` capability.
   `app_tunnel_status` returns `app_tunnel_absent`.

6. Leave out `tunnel_binary` and `tunnel_sha256` in the client file.

   Result: The host needs no BrowserStack Local executable.
   The client file must give both fields or neither.
   A contract with tunnel ports and a client file with no tunnel binary cause refusal with `app_tunnel_unconfigured`.

With no tunnel, a launch argument cannot be a URL or a `{tunnel.port.*}` value, because a launch URL must use a declared tunnel port.
Put the address of the public backend in the app build.
The app reaches only the internet, never a service of the host.

## 3. Examine the device catalog

1. Run the catalog command.

   ```bash
   horizon --native-catalog
   ```

   Result: The provider returns physical devices and current native capacity without allocation.

`latest-2` selects the third distinct numeric OS release in the physical-device catalog.
A missing matrix entry causes refusal before any partial matrix starts.
Android selects Appium 2.19.0 instead of the legacy default.
iOS 15 or later also selects Appium 2.19.0, with XCUITest 9.9.6.
Older iOS versions keep the provider default.
The iOS `deep_link` action requires iOS 16.4 or later, Xcode 14.3 or later,
and XCUITest 4.17 or later. See the
[deep-link procedure](../testing/procedures/native-ios-deep-links.md).

## 4. Declare the project

Commands are argv arrays. Shell strings are not permitted.
Artifact and recipe paths stay inside the selected checkout.
This example declares both platforms and four devices.

````markdown
```yaml
remote-device-testing:
  version: 1
  provider: browserstack
  apps:
    ios:
      build: [python3, scripts/test-build.py, ios]
      artifact: build/ios/App.ipa
      bundle_id: com.example.app
    android:
      build: [python3, scripts/test-build.py, android]
      artifact: build/android/App.apk
      package: com.example.app
  launch_arguments:
    BASE_URL: "http://localhost:{tunnel.port.backend}"
  tunnel:
    ports:
      backend:
        start: [python3, scripts/test-backend.py]
        timeout_seconds: 900
  max_parallel: 2
  matrix:
    - {platform: ios, form: phone, os: latest}
    - {platform: ios, form: phone, os: latest-2}
    - {platform: ios, form: tablet, os: latest}
    - {platform: android, form: phone, os: latest}
  recipes: [docs/features/native-shell.md]
  evidence: {video: true, screenshots: true, logs_on_failure: true}
```
````

1. Read the companion backend's `AGENTS.md` and development guide.

   Result: The local services and synthetic data requirements are known.

2. Declare a separate backend for each lane.

   Result: Each device has its own database, cache namespace, process and port.

> **CAUTION:** KEEP SHARED CHECKOUTS AND DATA INTACT.
> A shared reset or database deletion can interrupt other work.

3. Use only isolated synthetic data.

   Result: The run does not use production snapshots or global database resets.

A tunnel declares between one and sixteen ports. An empty port map is invalid.
A project with no `tunnel` starts no tunnel; see [A host with credential files and no tunnel](#a-host-with-credential-files-and-no-tunnel).
Only declared numeric loopback ports enter the tunnel allowlist.
The adapter changes the loopback launch URL to the exact `bs-local.com:<port>` alias.
It preserves the URL path.
The app's Debug network policy must permit this host.
Do not combine `--only` with `--force-local`; this combination removes the tunnel restriction.

## 5. Managed backend protocol

The foreground command receives a private `HORIZON_APP_BACKEND_DIR`.
Its `TMPDIR`, `TEMP` and `TMP` variables use the same owned task directory.
The trusted guardian uses the caller's existing temporary directory if the caller sets one.
Project inputs cannot change the guardian's temporary directory.

The native-process library has a `start_with_diagnostics` operation for host adapters.
Its callback receives a held log capability before the declared command starts.
This capability can retain one finite host cause in the backend's private `output.log` after normal process closure.
It does not recover a process, change its owner or reopen an arbitrary path.
Child stdout, child stderr and diagnostics share a 4 MiB file limit.
The limit reserves 1 KiB for the first host cause.
A private marker verifies the exact retained record; child output cannot claim diagnostic retention.
A failed diagnostic write does not replace the original host cause.
Guardian termination records use the ordinary log budget and do not claim the host's first cause.
Host adapters must retain the capability before process expiry or cleanup.
It emits one bounded stdout record after the app backend is ready.

```json
{"native_backend_ready":1,"port":33327}
```

The guardian sends a cleanup request and then closes stdin.

```json
{"native_backend_cleanup":1,"nonce":"<host-cleanup-nonce>"}
```

The helper stops its owned process groups and removes only its owned worktree and synthetic namespace.
It returns this record after cleanup completes.

```json
{"native_backend_closed":1,"nonce":"<host-cleanup-nonce>"}
```

A missing or incorrect nonce keeps cleanup uncertain.

A managed backend has a bounded ten-second cooperative cleanup window after receiving its fresh cleanup nonce and parent EOF. This allows its nested writers and isolated namespaces to close before the guardian signals the helper group. A missing or mismatched final acknowledgement still retains an uncertain receipt; grace alone never confirms cleanup.
Foreground commands must not daemonize or escape guardian ownership.
A remote build needs its own finite remote guardian.
Local SSH process cleanup alone cannot stop a remote Xcode build.

## 6. Declare recipes

A recipe has exactly one `device-recipe` YAML block.
Markdown text alone does not declare an executable test.
Optional `platforms: [ios]` or `[android]` selects one platform.
Without this field, the recipe selects both platforms.

````markdown
```yaml
device-recipe:
  version: 1
  id: NATIVE-SHELL-01
  steps:
    - {id: ready, action: wait, target: {by: identifier, value: menu.open}, state: visible, timeout_millis: 60000}
    - {id: open-menu, action: tap, target: {by: identifier, value: menu.open}}
    - {id: menu, action: wait, target: {by: identifier, value: menu.content}, state: visible, timeout_millis: 10000}
    - {id: evidence, action: screenshot}
```
````

## 7. Run the matrix

> **CAUTION:** USE ONLY THE APPROVED DEVICE QUOTA AND PORTS.
> The run allocates paid devices and deletes its owned uploads after completion.

1. Call `device_test_run` with the approved lifetime.

   ```json
   {"lifetime_seconds":1800}
   ```

   Result: One original lifetime covers builds, uploads, allocation, recipes and evidence.

2. Examine the per-device report.

   Result: The report lists build results, devices, step durations, screenshots, media results and cleanup results.

3. Examine the backend request records.

   Result: Actual app requests prove access to each assigned loopback backend.

Unavailable evidence is an explicit failure, not a successful capture.
A failed step does not stop the other devices.
Cancellation prevents further allocation.
The retained worker saves the report after it closes its owned resources.
Provider dashboard links require provider login and contain no share token.

The CLI uses the same controller.

> **CAUTION:** USE ONLY THE APPROVED DEVICE QUOTA AND PORTS.
> The CLI allocates paid devices and deletes its owned resources.

4. Run the CLI command.

   ```bash
   horizon --native-run --client /absolute/path/to/client.json
   ```

   Result: Stderr contains finite NDJSON progress. Stdout contains the terminal JSON report.

The host saves the private report before output delivery.
SIGINT and SIGTERM cancel the run.
A stalled output consumer cannot retain resources indefinitely.
Exit code 2 identifies failed or cancelled execution or uncertain cleanup.
Examine the saved report before any repeat of a mutation.

## 8. Observe live panels

1. Create a public `device_panel` for each `session_created` endpoint.

   Result: The viewer connects to that session's read-only loopback RFB endpoint.

2. Save three public inspections at least two seconds apart.

   Result: Displayed pixels and advancing frames prove live presentation during app activity.

3. If a panel was displayed and the person moves away, keep the test active.

   Result: Background inspection continues without another reveal request.

4. Close only this run's viewers after the test.

   Result: Unrelated panels remain intact.

Connection alone does not prove live presentation or app interaction.
Backend readiness does not prove app network access.
The viewer uses a fixed 768×1536 presentation and preserves the device's aspect ratio.
It does not change device geometry.

## 9. Interactive MCP reference

Read `tools/list` for the complete typed argument schemas.
Session and artifact arguments use opaque handles, not provider identifiers.
The table names all 13 tools.

| Tool | Result or behavior |
|---|---|
| `app_upload` | Uploads one declared platform artifact. Returns an opaque hash/size handle. |
| `app_session_create` | Starts one matrix entry with its own backend, and with its own tunnel when the project declares one. |
| `app_snapshot` | Returns the native accessibility tree. Redacts secure field values. |
| `app_act` | Runs a native gesture, element action, assertion or app lifecycle action. |
| `app_wait` | Waits for an element state within the original deadline. |
| `app_screenshot` | Returns a validated PNG and private evidence handle. |
| `app_view` | Opens or reuses that session's read-only native viewer. |
| `app_video` | Returns recording policy or video. The `stop` operation closes the session before download. |
| `app_logs` | Returns redacted device, crash, Appium or network logs when available. |
| `app_tunnel_status` | Returns redacted readiness and ownership state. A project with no tunnel gets `app_tunnel_absent`. |
| `app_session_close` | Gets exact provider closure acknowledgement, then stops the owned local services. |
| `app_audit` | Returns receipts with a stream UUID and sequence cursor. |
| `device_test_run` | Runs the complete declared matrix through the same controller. |

Targets use `identifier`, `label`, `ref` or finite device `coordinates`.
Each ref belongs to one session and one fresh snapshot.
A new snapshot invalidates old refs.
Android named-element resolution also takes a new snapshot.
Input requires one exact match and unchanged native identity.
An ambiguous target, changed identity or expired ref causes refusal.
A driver acknowledgement does not prove the app's expected result.

The provider records video from allocation to session closure when video is enabled.
The `start` and `status` operations return this policy.
Recording cannot pause or start later.
Pending video returns a typed unavailable error.
Only read-only downloads can be repeated without mutation replay.
Network logs require provider support and enabled capture.
The current contract does not enable network capture by default.
Crash logs can be absent when no crash occurred.

Audit retains the latest 256 receipts for the host lifetime.
Receipts contain static action names, opaque IDs, results, durations and typed errors.
Compare stream UUIDs before cursor reuse after a restart.
Capture polling does not fill the audit.
Raw input, provider IDs, upload tokens, URLs and credentials do not enter receipts.

## 10. Evidence limits

Interactive screenshots retain the latest 32 captures for the host lifetime.
Run reports and exported media survive normal host exit in private archives.
At most eight archives are admitted across restarts.
Each archive permits 1,024 evidence files within 1 GiB.
A limit failure names the byte or file limit in the step and lane result.
The runner stops input and screenshot requests on the affected lane.
The host can still get provider logs and video if the archive is available.
The remaining steps have `blocked: true`. A recipe that cannot start has
`recipe_blocked` progress and `BLOCKED` status in the native viewer.
An ordinary assertion failure does not block later steps.
The CLI publishes the original cause in one `lane_blocked` progress event on
stderr. Keep this stream in the run's private `output.log`.
Cleanup errors do not replace this first cause in the report.
One separate terminal report has an 8 MiB reserve.
The complete archive limit is 1,032 MiB.

Before builds or allocations, the host rejects runs that exceed the file budget.
The estimate counts screenshots and possible failure logs and videos for every initial or reset allocation.
Evidence above the byte limit remains explicitly unavailable in the report.
Full storage refuses a new archive.
The host does not automatically delete retained evidence.
Provider evidence also remains at BrowserStack under its retention policy.

1. Find the archive through the report's `report_path`.

   Result: The archive UUID is separate from the run UUID.

2. Export the completed evidence with its paths and file hashes.

   Result: A private export receipt identifies the original and destination paths.

> **CAUTION:** RETIRE ONLY COMPLETED OWNED EVIDENCE.
> A premature deletion can remove recovery or test evidence.

3. If the hashes match, retire the completed owned archive.

   Result: A new archive can use the released storage slot.

Downloads use trusted origins, finite redirects, body limits and one remaining timeout.
Credentials do not reach video CDNs.
The host removes known secrets and sensitive log lines before export.
Other app content can remain private.
Do not publish app screenshots, recordings or logs in public PRs.

At most two media downloads run per controller.
A third request returns `app_media_busy` before provider access.
Downloads do not hold action locks.
Cold app launches receive up to 60 seconds within the original deadline.
Other commands retain the normal 15-second limit.
Horizon does not retry mutations.
Video finalization polls for up to 30 seconds within the run deadline.
Pending video remains an explicit failure after this limit.

Reports name every allocation from reset steps.
Each media entry names its allocation.
The final dashboard link names the final allocation.
The normal provider-reference history has at most 32 entries, including both live lanes.
An exclusive validated run retains its references through final media export.
Its limit is 1,088 entries: 32 prior references, 32 initial allocations and 1,024 reset steps.
Every exit, cancellation or panic restores the 32-entry history.
This retention does not renew resource leases.
Original expiry timestamps apply after the run releases its references.
Other expired references return explicit media errors.
Reset does not silently replace earlier evidence.

## 11. Recover uncertain operations

Use the original provider state and owner after a lost reply, host crash or uncertain cleanup.

> **CAUTION:** RECONCILE ONLY THE RECORDED OWNED OPERATIONS.
> Recovery deletes the recorded sessions and uploads and stops their local services.

1. Run exact reconciliation with the same client file.

   ```bash
   horizon --native-reconcile --client /absolute/path/to/client.json
   ```

   Result: Provider acknowledgements and local receipts release only the recorded owned resources.

2. If cleanup remains uncertain, preserve the original state and owner.

   Result: The uncertainty keeps its quota hold and original finite lifetime.

Absence from a provider list does not prove release.
Repeated creation is not recovery.
Unknown or missing ownership causes refusal.
Reconciliation stops sessions and services before it retires uploads.

### Recover local resources after a Linux reboot

New guardian receipts contain the Linux kernel boot ID.
If this ID differs from the current boot ID, the previous processes cannot remain alive.
Exact reconciliation records this proof before it releases the local journal resource.
It preserves the original receipt and does not signal a process ID.
The proof can release a resource even if Linux reused its process ID.
An unavailable boot ID keeps the resource uncertain.
macOS does not support this automatic reboot proof.

Older receipts contain no boot ID.
Process absence alone cannot release these resources.
A guardian crash can leave its child processes alive.
Use the following operator procedure only after a real host reboot.

1. Inspect the original owner's pending operations.

   ```bash
   horizon --native-reconcile-status --client /absolute/path/to/client.json
   ```

   Result: The output contains the current boot ID and the original owner's pending operation IDs.
   The command requires the existing journal and original owner binding.
   It refuses missing state or an unknown owner without creating files or directories.
   This command does not clean up provider resources or local processes.

2. Make sure each pending local operation started before the host reboot.

   Result: Independent evidence establishes that the reboot stopped the original processes.
   Use only the exact `run` and `tunnel` operations from the original client.
   Include every pending local operation, also when it has no dispatched resource.

> **CAUTION:** USE THIS CONFIRMATION ONLY AFTER A REAL HOST REBOOT.
> A process crash or a missing process ID does not supply this proof.
> Keep the original client, owner and private state.

3. Run exact reconciliation with the current boot ID and all pending local operation IDs.

   ```bash
   horizon --native-reconcile --client /absolute/path/to/client.json \
     --confirm-host-reboot CURRENT-BOOT-UUID \
     --local-operations RUN-UUID,TUNNEL-UUID
   ```

   Result: The host checks ownership and the current boot ID.
   The IDs must exactly match all pending owned `run` and `tunnel` operations.
   Missing or extra IDs cause refusal before cleanup starts.
   The existing journal and original owner binding must be present.
   Each legacy guardian and recorded child must be absent.
   A receipt from the current boot stays uncertain.
   A private recovery record contains the exact operator confirmation.
   The original guardian receipt stays unchanged.

The confirmation is a trusted operator maintenance command.
App contracts and MCP tool arguments cannot supply it.
This command uses the normal session-before-local-before-upload cleanup order.
It does not initialize a journal, create a new owner or replay an operation.
The ID check does not prove that later receipt or provider cleanup can succeed.
If any proof fails, preserve the original state and owner.

Completed provider history retains 32 unreferenced records per owner, ordered by creation time.
Active controller entries and unfinished cleanup remain protected.
Local guardian history retains its separate directory-first retirement rule.
Uncertain records and all retained resources remain protected.
At the shared 512-record admission limit, the host retires the oldest confirmed, resource-free record across inactive owners and credential realms.
A retained nonblocking execution lease protects the selected owner until that history edit is durable.
Active owners and unverified execution bindings remain protected.
This global history policy does not stop a foreign resource or remove its files.
A full journal of unfinished operations still refuses admission.
A setup failure reports confirmed cleanup only after its exact cleanup acknowledgement.
This rule also applies to the replacement session during reset.
After confirmed cleanup, the original setup error stays in the step result.
The runner does not retry a failed reset.

Keep the shared journal and registry on the same qualified filesystem.
The registry records device and inode identities.
Copied state, changed device numbers or a missing root causes refusal.
Preserve the original state and evidence.
Do not recreate the registry or stamp new identities to bypass refusal.
Filesystem migration and registry repair require separate qualification.

## 12. Report the evidence

Report local tests, displayed-frame proof, app requests, decoded video and cleanup separately.
Authenticated workflows, payments and feature parity require their own recipes.
An anonymous shell test does not qualify those workflows.

`app_act` refuses the recipe-only screenshot action.
Use `app_screenshot` to receive the image and retained evidence.
A failed CLI progress sink cancels the shared run before later allocation.

Launch URLs support `localhost` and `127.0.0.1` with declared forwarded ports.
IPv6 loopback URLs are refused during contract validation because provider forwarding
and managed services use IPv4 loopback. Closed native sessions synchronously signal
their live views, so later matrix lanes do not wait for the capture polling interval
to reclaim the two-stream capacity.

Normal host shutdown first stops new admission, then waits for the active matrix run lease before closing remaining resources. The run retains its upload handles through its own final report cleanup, so transport EOF cannot clear those handles underneath the runner.
