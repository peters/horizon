# Web and app test access

## Context

The computer that runs a test owns its account. Two web profiles can have
different bindings. The app service has its own account and quota. A check
that assumes one account or a free slot can suggest a test that cannot run.

## Decision

Use one explicit, read-only capacity check per host. Report a row for each
supported web profile and a separate row for apps. Keep access failures,
an unknown response, a busy queue and a plan without slots distinct. Show
a next step even when the computer has no account.

Each product has a fixed plan endpoint. Use the existing worker limit for
both. Bind the result to the original configuration and credential revision.
Discard a result that outlives either. No check can reserve a slot, guarantee
a specific phone or authorize an upload.

The command, tool and Settings use the same check. A panel asks its own
host. An external caller needs one running host and must return to the
project if a remote board is selected. There is no host override. An agent
can ask before the person opens Settings.

Keep resolved values in the process that runs the test. Web uses a
dedicated profile (`horizon-web-tests`) bound to session memory at the fixed
origin. Apps have their own pair outside browser configuration. When an active
app grant is present it takes precedence over the existing host environment for
the host check. Withdrawal never changes that environment. Keep the public
web profile across a restart so targets can survive. Revoke its session
values when a configuration change would share or redirect them.

`browser_provider_usage`, `browser_provider_devices`, and `browser_create`
share `ResolveError` with `CredentialLookup` (unbound, Horizon host session
store, OS credential store with slot, or launch environment variable). When a
tool cannot read credentials, it reports where it looked and why the lookup
failed without exposing any secret value. When a separate BrowserStack profile
fails credential lookup while `horizon-web-tests` is connected and readable on
the same host, the usage and catalog errors note that BrowserStack Automate is
connected on `horizon-web-tests` without falling back across profiles.
A change to the credentials invalidates the usage and catalog caches.
Discard earlier usage results even at the request deadline. Keep catalog
lookup failures with the attempt that produced them. A late reply cannot
replace the reason for a newer failure, even on a retry for the same
profile. An agent can thus use a new grant without a restart.

The host reads usage and catalog requests from its own manifest root.
A request can arrive before the host applies a saved grant at startup.
Wait for that read and its application before the first lookup. Keep the
original deadline. Other vault work must not hold the request. A later
change to the credentials takes precedence over the startup read.

Only a person with Full access can choose **Keep access after restart**
for a pair already in Horizon Secrets on the selected home. Each product
has its own approval. The [home settings worker](home-settings.md)
records references in that vault. Startup restores matching approvals
into the same workbench that supports Settings, CLI and MCP checks.
**Settings → Home → Connections** verifies `horizon-web-tests` readability
through the same resolver before reporting **Connected** and displays the
`horizon-web-tests` profile name on the Automate row.
The owner must still approve an upload or paid test separately.

The `horizon-sync` skill applies these rules during home setup, a home
move and recovery tests. A home without an OS keyring holds BrowserStack
credentials in **Settings → Home → Secrets** (`secrets/secrets.sqlite`,
mode `0600`). The owner approves access in **Settings → Home →
Connections** with **Keep access after restart** for `horizon-web-tests`
(references in `test-access/v1/<node>`). Custom `browser.remote` profiles
stay separate from `horizon-web-tests` with no implicit fallback between
profiles.

When a home lacks credentials, an agent reports `credentials_not_ready`
with the missing setup step. The agent never uses a raw WebDriver
session, a plaintext environment file or a direct edit to
`settings.sqlite`. Each setup, move and restore report ends with explicit
**Remote browser provider** and **App tests** status lines.

## Direct home settings

The optional `can_check` flag in the test extension enables a read-only plan request.
Only that explicit request can start a plan lookup. The settings worker
verifies the snapshot. The home checks the revision again before starting
one lookup for that home. The host polls the same nonblocking test check
as its local clients. It reserves the last two seconds of the hub's ten-second
call for the reply. The eight seconds include the wait for the settings worker.
The home returns completed rows and marks pending products unknown.
On a changed account, expiry or disconnection the
original request cannot deliver a successful result. A new inspection does
not replay an earlier check. All other actions return no plan rows.

## Verification

Use the [test access procedure](../testing/procedures/test-access.md) on
Linux or macOS with synthetic accounts.

- TA1 checks independent profiles and products, including a locked store,
  a queue and an invalid count.
- TA2 changes the profile and credential revision. An earlier result must
  no longer match.
- TA6 checks separate accounts, replacement and withdrawal, a conflicting
  profile, a changed binding and a fresh process with the same configuration.
- TA3 rejects misplaced or expired requests. TA4 compares a direct tool
  call, a command and the Settings card. TA5 verifies that an external
  caller on a client cannot mistake the client for the selected home.
- TA7 verifies the plan request on a direct home. A plain inspection
  contacts no provider. An expired request cannot supply a result.
- TA8 examines destination checks after setup, a move or a restore,
  including **Needs access** when secret row versions change and
  **Saved on home** or **Setup found** when `sync.node_id` changes.
- Run `python3 scripts/check-horizon-mcp-skills.py` to check parity
  between the Claude Code and Codex `horizon-sync` skill bundles.
- Run `credential_errors_name_lookup_location_and_connected_web_profile`,
  `provider_usage_reports_lookup_location_and_connected_web_profile_for_running_agent`,
  `catalog_credential_failure_names_lookup_location_and_connected_web_profile`,
  and `live_grant_invalidates_cached_managed_profile_credential_error`.
  A live grant makes `horizon-web-tests` readable. A new lookup discards
  any earlier error for that profile. A failed lookup names the store
  and the reason. The message can name the managed profile. It must
  never include an account value.
- Run `duplicate_environment_references_resolve_from_the_original_binding`.
  The captured pair resolves for basic authentication. A value that
  fails bearer validation still names the source environment variable
  without including its contents.
- Run `late_catalog_failure_cannot_replace_the_current_lookup`.
  Complete the latest lookup first. Errors arriving later from the
  previous attempt or account must leave the current reason intact.
- Run `startup_usage_waits_on_the_host_queue_until_restore_or_timeout`
  and `startup_catalog_waits_for_restore_but_keeps_its_deadline`.
  `poll_provider_usage` claims both usage requests from `host_manifest_root()`.
  Usage and catalog requests wait while the vault reads the grant and
  until the host applies the reply. An empty store then gives a missing
  credential error. A request at its deadline returns
  `provider_usage_timed_out` or `provider_catalog_timed_out`.
- Run `startup_test_access_waits_for_the_saved_web_grant_to_apply`.
  A normal vault refresh does not delay a lookup. The saved web grant
  becomes readable only after the host applies it. Check withdrawal with
  `sync_home_settings_remember_web_and_revoke_with_the_client_closed_between_restarts`.
- Run `usage_discards_old_account_results_even_at_the_deadline` and
  `polling_at_a_consumer_deadline_keeps_completed_results_without_starting_work`.
  A completed reply for the same account survives the deadline. After
  a change of account, the host discards the old reply and sample.
