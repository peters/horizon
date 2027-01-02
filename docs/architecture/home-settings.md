# ADR: Settings and named secrets across computers

| Decision record | Detail |
|---|---|
| Status | Proposed on 2026-12-12 for review by the Horizon maintainers |
| Scope | The Settings window, the embedded hub, the subscriber and the two local stores |
| Contract | [SYNC-161 and SYNC-162](sync-contract.md#settings-of-a-home-home-settings-v1) |
| Verification | [Home Settings](../testing/procedures/home-settings.md), HS-01 to HS-13 |

## Context

A person can use a laptop to start an agent on a home computer. The same
variable name can have a different value on each computer. A change of the
selected board must never select a different store for a pending edit.

In this document **away** means the computer with the Settings window.
**Home** means the selected computer that runs the home service. The
**embedded hub** runs inside that service. A **standalone hub** has no
settings worker for either computer.

## Decision

Each computer owns its settings and named secrets. Pairing grants a role.
It does not copy names or values between the two local stores. A person
selects a destination before a change. The window shows the destination
in the menu, on the page and at the save control.

| Source and operation | Information available to the caller | Effect |
|---|---|---|
| Away user opens **This device** | Local names and status | Local edits use the away stores only. |
| Embedded hub asks the subscriber to inspect or remove a local secret | No reply bytes | The subscriber ends the connection. |
| Away user opens **Home** with **Full access** | Home agent, video and browser route options, secret names and presence, revision and public key | No stored value returns. **Replace** starts empty. |
| Away user confirms an add or replacement on **Home** | The new input and the resulting status | Only the home stores the new value. The away editor clears its input. |
| Away user confirms removal on **Home** | The updated list | Only the home removes the name and value. |
| Full subscriber confirms a test account | Product grant flags, duration, presence and revision | The selected home can use the pair until restart or, for an explicitly remembered home pair, until withdrawal. |
| Limited device, separate hub or peer without the capability | No Settings metadata | The operation is unavailable. No local save takes its place. |
| New local agent on either computer | Values published on its own computer | Existing processes keep their environment. The named-secret feature adds nothing to a plain shell. |

### Codec credit on the home page

The [OpenH264 binary license](../licenses/openh264-binary.txt) requires the credit
at the control for the codec. The **Use JPEG only** row in **Device streaming**
shows “OpenH264 Video Codec provided by Cisco Systems, Inc.” in both switch
positions. The text wraps with the description in a narrow window.

### Several paired homes

An away device can save up to 32 homes. Each home has its own embedded hub.
The away device keeps a separate token and role for each home.
Several homes can be online. Only the active home in Device Sync can supply
the home pages in Settings.

The **Local** board does not change the active home. **This device**
always uses the local stores.

The window keeps the home ID, name and address from the time it opened.
The subscriber checks the endpoint and the live session. It requires exactly
one online node. A display name alone cannot identify the destination.

When the user selects another home, the old page clears its draft and
metadata. It discards pending actions and ignores late replies. The old
page cannot save. Reopen Settings to get the options and permissions of
the new home. A loss of the connection must never select another saved home.

A request that already reached the first home can still change that home.
If the result is unknown, examine that home before another change.
Never send the request to the second home or to the local store.

### Storage and transfer

1. Each [settings store](settings-store.md) holds the names of its own
   secrets. Its private `secrets/secrets.sqlite` holds the values in clear
   text. The file mode is `0600`. Each user profile needs a private directory.
2. The subscriber requires one active node, the selected home, a direct
   connection, **Full access** and `home-settings-v1`. The embedded hub
   checks the session, credential, role, capability and target independently.
3. The base actions inspect metadata, change agent options, change video
   options, change browser network routes, store a secret or remove a secret.
   A route list carries names and proxy addresses without credentials.
   The home checks each name and proxy before it saves the list.
   The optional `HomeBrowserRoutes.default_route` is `direct` or one name in the list.
   The revision covers both the list and the selection to prevent a stale write.
   The editor keeps a conflicting draft until the user loads the new list.
   If a client omits the field, keep the current selection by name.
   Refuse the edit if it removes that name.
   If a home omits the field, offer only the list editor.
   If it omits the list, show the update notice.
   A home can also advertise
   version 1 of the test connection extension in a successful snapshot.
   There is no operation to read a value or transfer the complete settings.
4. For a store, the subscriber seals the new input to the home process
   before it encodes the frame. The sealed bytes include the revision, name
   and add or replace intent. The session carries the public key. The home
   opens the box and checks the fields before a write.
5. The subscriber keeps a pending request and its reply in memory. Settings
   uses no durable input queue. A disconnect or change of home clears the
   draft and metadata. The next connection must get a new snapshot.

### Ordering and failure

A connection has one request slot. The client keeps the slot until it gets
a reply, refuses the request itself, or reaches the time limit. A second
request in that time gets `Busy`. A refusal by the client sends nothing to
the home and frees the slot at once. The next request can then start.

The **App test** section in the workspace sidebar opens a separate
inspection of the selected computer. A change of computer closes the
section. A reconnect drops the view and pending decision. A decision
applies only to the displayed ticket. A remote **Refresh** starts a
read and cannot repeat a decision. While this section is open and a
test is running or stopping, it requests a fresh status every five
seconds. It never refreshes a finished result or pending approval
automatically. A local view reads the host directly.

Settings has priority over the remote sidebar on the single request
slot. Opening Settings pauses the sidebar. Closing Settings fetches a
fresh view unless a decision reply is still due. An initial read that
could not enter the slot waits for it. Never replay a decision, save or
plan check, or retry a refusal from the home.
**Test account settings** opens the same account page as the Welcome link
for this computer. Opening it does not create or approve a proposal.

A supporting home includes the current test decision or result during
inspection. Only a Full subscriber on the direct settings channel can
reply. The reply contains the displayed ticket and one decision. The
user cannot change the approved request in transit. A new stage rotates
the ticket. A lost response calls for another inspection of the same
home. Reconnection never retries a decision.

The extension uses the same direct connection and role. A grant names web,
apps or both. The owner selects two matching test names on the home or
supplies one account sealed for that process, revision and product selection.
The host can also withdraw selected grants. The reply returns presence.
**Connected** means the home has an active grant whose managed credentials
currently resolve through the same store path that agent browser tools use.
For websites, the row names the managed `horizon-web-tests` profile so a person
or agent can distinguish it from any separate custom BrowserStack profile on
the same home. If `horizon-web-tests` cannot resolve its credentials, the home
reports `websites: false` and Connections shows **Needs access** (or the
corresponding non-connected state) instead of **Connected**. Closing the window
keeps an active grant. The product shows **Until restart** by default. A home that
advertises `can_remember` also accepts **Keep access after restart**
for a configured pair on that home. This gives **Until disconnected**.
**Saved on home** means the home has matching names and both values
are present. The product has no active grant through Connections.
**Setup found** means a configuration exists. The separate
**Check access** action verifies plan access and capacity.
On a narrow card the control wraps below the text and takes only its
own row height. Both product states stay visible together.
An old peer receives no new action. Nothing is queued for reconnection.

The settings worker checks the source names and the revision. The revision
includes the provider configuration and credential generation. A web grant
can create only the [managed web profile](test-access.md). Its public
configuration commits before the runtime adopts the pair. Failure between
the two steps can leave an empty profile. Reload before trying again.
The pair stays in this process. The protected vault has a separate
`test-access/v1/<node>` row for approvals. Each product refers to the
two saved names and their row versions. A conditional write replaces
only the selected products. A temporary replacement or withdrawal
clears those references. The edit revision includes the node and row
version. An existing app environment or named secret has its own lifecycle.

For **Keep access after restart**, the worker first prepares the change
without writing it. The live home checks the call, the revision and the
credential generation. Only an accepted request goes back to the worker.
The worker checks them again before the conditional write. A rejection
leaves no new approval. After the write, a lost reply or a later local
change can prevent use in this process. Reload to see the saved state.

At startup the named secrets worker resolves matching, unchanged
pairs. The desktop and headless host use the same local workbench
before accepting settings calls. A web grant needs its original
managed profile and unshared session slots. A missing or changed
pair leaves **Needs access** with a way to reapprove or disconnect.
Restoring credentials performs no plan lookup, upload or session start.

The home checks the revision before a change. It compares the configuration
in the write transaction and the secret row version at the value write.
A stale request cannot overwrite the newer row. A failed value write causes
a conditional restore of the names.

The local settings worker processes writes in order. A later local save can
start from a copy that predates a home write. The worker and the window both
carry forward the committed fields. An explicit later local change to the
same field takes precedence. The local editor opens after the window applies
the home reply.

Two SQLite files have separate transactions. A crash can leave a name
without a value or a value without a name. A lost reply can also follow a
successful write. Reload and examine the owning computer before another
change. Never retry a write automatically or copy the input to the other
store.

## Trust limits

- Trust the home and its connection before sending a value. An address
  check and a public key from that connection cannot prove the identity
  of the peer. Sealing protects the value in a frame capture. It does
  not protect it from the intended home.
- **Full access** can operate programs on the home. A program can print
  its environment, and Sync can mirror that output. Settings prevents
  value retrieval through its own protocol. It cannot isolate a secret
  from an operator who controls the owning account.
- A local administrator, another process with the same file access or a
  backup reader can read the private file. The editor must also hold new
  input in memory. The file checks below cannot prove erasure from memory.
- A person can disclose data in commands, clipboard content, logs or files.
  The tests use only synthetic data. Never use a real credential as a marker.

## Options and consequences

| Option | Benefit | Cost or failure mode |
|---|---|---|
| Separate stores with explicit home writes (selected) | Two machines can use the same name independently. Each edit has one owner. | A home edit needs a live connection. A person must re-enter a replacement. |
| Copy or merge stores when pairing | One setup step for several computers | Private values cross the boundary. Conflicts can change the next agent environment. |
| Return existing values for editing | A user can see the previous value | The client, its caches and its screen become additional disclosure paths. |
| Require local administration on the home | No remote Settings writes | The owner cannot manage a headless home from the away window. |

## Verification

Run `sync_home_settings_show_codec_credit_in_both_layouts_and_modes`
and follow [HS-03](../testing/procedures/home-settings.md#63-hs-03--check-home-options).
The complete credit must stay visible with either codec setting at both
300 and 750 points. A redraw alone must send no settings change.

Follow HS-03 for browser routes. An away Full client opens **Browser routes**
under **Home**, adds a route, and saves it. The home stores the route and a
browser panel can choose it. A stale revision is refused without a local
save, and an invalid name or proxy shows the route error before any request.
A failed route save keeps the draft in the card and shows the home error
until the next successful save, an edit of the draft, or a change of
connection. A failed reload or an error on another home page keeps the
route draft as well.
Run `sync_home_settings_default_route_is_revision_checked_and_survives_legacy_edits`
and `sync_home_settings_browser_routes_round_trip_through_the_home`.
A change to the selection alone must change the revision.
An older client can edit another route but cannot remove the selected route.
After a save, the running home and the settings store must agree.

Follow [HS-12](../testing/procedures/home-settings.md#612-hs-12--read-the-app-test-beside-a-conversation)
and run the `sync_test_app_sidebar` cases. Opening the sidebar shows
the request or an empty state for just the selected computer. A switch
or a lost connection must hide the old decision. Holding the pointer
over a button through a ticket change cannot approve the next request.
The result shows the transfer and the release separately, even when the
provider has not confirmed the end of the session.
During a running test, keep a home form open past a refresh interval.
The draft must survive and save once. Close Settings and verify that
the sidebar resumes without another click. A read already in flight
at the switch must not make the other view unavailable.

Follow [HS-11](../testing/procedures/home-settings.md#611-hs-11--check-app-test-decisions)
and run `sync_home_settings_app_` when the test view or decision changes.
A Full client can read a pending proposal and decline it once. A later
approval with the same ticket must fail. A malformed record or a view
over 4096 bytes must not expose an approval. A home that lacks the
capability never receives the decision.

Run `sync_test_connections_distinguish_a_live_grant_from_settings_left_after_restart`,
`host_tests_status_matches_managed_profile_readability`,
`test_connections_for_requires_a_readable_managed_web_profile`,
and [TA8](../testing/procedures/test-access.md#68-ta8--check-the-destination-after-setup-a-move-or-a-restore)
when the account labels, stacked setting rows, or web-grant readability checks
change. With a live grant and a readable managed profile (`horizon-web-tests`),
`HostTests::new` and `test_connections_for` report `websites: true` and the web
row shows **Connected** with `Profile horizon-web-tests`. With the managed
profile removed, rebound to `os_keychain`, or disconnected, both report
`websites: false` and the row is not **Connected**. After a restart with a
saved pair and no grants, both rows show **Saved on home**. With only the
public web profile, the web row shows **Setup found** and the app row
shows **No account**. Neither can claim **Connected**. At 340 points
the first control takes only its own row height. Both product labels
must remain visible, as they do at 750 points.

HS-08 checks the **Connections** page. It offers the selected home's
test pair, a pair on this device, a configured local keyring account
or a masked form. Local reads start only after the person confirms the
products and home. The page discards the read handle and draft on a
change of connection or tab. A client-supplied pair is always temporary.
Run [HS-13](../testing/procedures/home-settings.md#613-hs-13--keep-access-after-restart)
for restart, replacement, recovery and withdrawal.

Use HS-07 in the [home settings procedure](../testing/procedures/home-settings.md).
`sync_home_settings_test_pair_is_bound_to_the_home_revision_and_scope`
rejects another home, a changed revision and a wider scope. The service
tests pair isolated profiles, check the selected names and withhold the
values from the reply.

Run these checks when a change touches either end of the boundary. Keep
the [Device Sync checks](device-sync.md#mandatory-verification-for-changes)
and the [named-secret trust boundary](../review/trust-boundaries/named-secrets.md)
in step. A test of a disabled button alone cannot verify the server.

Each `sync_home_settings_` service test that the home answers also starts a
second request before the home takes the first one. The second request must
get `Busy`. Do not expect `Busy` after an edit that the client refuses itself,
because the refusal can come first. For that edit, expect only `Invalid`. The
name pair test, `sync_home_settings_only_the_two_approved_home_names_can_supply_a_test_account`,
does this. A stop of the client also closes its SQLite cache and can wait for
a slow disk. The tests use one limit, `STOP_LIMIT`. A client that does not stop
in this time fails the test.

| Change or risk | Regression test or task | Failure that blocks the change |
|---|---|---|
| Direction of traffic | `sync_home_settings_hub_cannot_inspect_or_remove_away_secrets` | The hub receives any reply to a reverse operation, or the subscriber keeps the connection. |
| New reply field or access role | `sync_home_settings_full_inspect_returns_metadata_only_on_the_wire` and `sync_home_settings_limited_inspect_is_refused_by_the_hub_itself` | A pre-existing value crosses the wire, or a limited request reaches the worker. |
| New write format | `sync_home_settings_sealed_write_is_bound_to_the_name_revision_intent_and_key` | The value is clear in the sealed field or a changed binding opens the box. |
| Pairing, role, cache or target | `sync_home_settings_*` in `sync` (`home_service::settings`) and HS-04 | A wrong target, separate hub, revoked or stale session changes a store. |
| Switch between paired homes | [HS-06](../testing/procedures/home-settings.md#66-hs-06--switch-between-two-paired-homes), `two_real_homes_pair_switch_toggle_board_and_unpair_cleanly` and `sync_home_settings_clear_draft_and_metadata_on_disconnect_or_change_of_home` | A draft, name, permission or write moves to another home. A loss of the connection changes the destination. |
| Editor or storage | HS-01, HS-02 and HS-05 | A value appears on the other computer, a name leaves the away profile or replacement starts with the stored value. |
| Concurrent changes | `sync_home_settings_local_saves_on_either_side_of_commit_preserve_the_change` and HS-03 | A successful write disappears, or the store and runtime disagree. |
| Agent launch or restore | [Named secrets](../testing/procedures/named-secrets.md) NS-2 and NS-3 | A plain shell receives a named secret or a new agent receives the other profile's value. |

Use two live homes for HS-06. Two away devices on the same home test
concurrent edits. They cannot test a change of destination.

Run the focused checks from the repository root.

```sh
cargo test --locked -p horizon-core --lib --test sync sync_home_settings
cargo test --locked -p horizon-ui --bin horizon sync_home_settings
cargo test --locked -p horizon-core --lib named_secrets
cargo nextest run -p horizon-sync-protocol -p horizon-hub -p horizon-core -p horizon-ui -- sync
```

For a release decision, record the commit, binary hashes, systems, connection
type, roles, test counts and failures. Record only match counts for secret
checks. A run with two local processes verifies the application protocol.
It leaves real cross-machine discovery and transport checks open.

A change that adds a reader, direction, role, destination, cache or persistent
copy needs a new decision in this ADR before release. Add a refusal test and
a positive control for the new path. Update the procedure and the review
boundary in the same change.
