# Verify one mobile test build

## Context

A home can hold several projects and old app packages. An agent may
find a simulator export or an earlier build after a checkout changes.
The person reviewing an upload needs to know which app and backend a
phone would use before sharing it with a test service.

The app project records its test identifiers and environment. Its build
job supplies the package and, for iOS, a receipt. The home must match
both to the selected revision without a test account or a local signing
toolchain. The uploader depends on the same check before transfer.

## Decision

Use the Git root that owns the project and the committed test profile at
its current revision. A check never builds a project, runs a project
script, contacts a provider or reserves a device. It can run before
connecting a test account.

Keep the application package outside version control. The decision to
upload a build must identify its project, full revision, environment,
package ID and SHA-256 digest. A later check must match all of them.
Opening a checked package gives a private copy of the exact bytes that
were checked. This prevents a second read of a replaced file at the
original path.

Let the host handle one app test at a time. This keeps a proposal tied
to the workspace that requested it and prevents concurrent charges
through this host. Only a separate user action can authorize one run.
This limit applies to this process. It cannot reserve the team's other
capacity or enforce limits on a different computer.

## Project setup

Commit `.horizon/app-tests.json` in the app project. For example, an
Android project can use the following profile.

```json
{
  "project": "weather",
  "environment": "staging",
  "android": "net.example.weather.test"
}
```

Use a short project name and the exact application ID of the test
variant. The environment is either `test` or `staging`. Ignore the
`.horizon/test-builds/` directory in Git. Each test package must be an
ordinary file of at most 512 MiB in that directory. Links, encrypted
entries, duplicate names, ZIP64 files and ZIP comments are unsupported.

## Android

Make the test variant include `assets/horizon-test.json`. Generate this
resource in the app build from the same configuration that selects the
backend and application ID. In an app bundle this file is under `base/`.
Use the commit that CI checked out as the revision.

```json
{
  "identifier": "net.example.weather.test",
  "environment": "staging",
  "revision": "0123456789abcdef0123456789abcdef01234567"
}
```

Put one output in `.horizon/test-builds/app.apk` or
`.horizon/test-builds/app.aab`. Run `horizon app-build android` from the
root of that checkout. The check requires a manifest, app bytecode, the
marker and, for a bundle, its bundle configuration. It checks the marker
against the profile and commit. It cannot certify the Android signer,
actual backend traffic, installability or a clean source tree. Use an
approved test variant and trusted CI for release-grade evidence.

## Protected iOS builds

Use a protected macOS CI job. The Linux home only needs its outputs.
No personal Mac needs to be online during a test. Keep both signing
identities in CI. The platform identity signs the application. The
receipt identity signs the CI decision about exactly one exported file.

1. In the committed profile, add `ios` with the test bundle ID and
   `ios_build_key` with the standard Base64 encoding of the raw 32-byte
   Ed25519 public key for the protected receipt job. A project for iOS
   alone can omit `android`.
2. Build the device variant for `iphoneos`. Set `HorizonTestRevision` in
   its Info.plist to the full Git SHA and `HorizonTestEnvironment` to
   the environment selected by the build. Archive and export a signed
   IPA with the project's existing CI signing setup. A simulator bundle
   cannot be used.
3. In a separate protected step, use a trusted, pinned copy of
   [the receipt verifier](../../scripts/verify-ios-test-build.py). Require
   the approved project, bundle ID, team and revision from the job settings.
   Do not run pull request code with the receipt signing identity.
   The following example uses Python 3, the system signing verifier and
   an OpenSSL 3 signing service with an Ed25519 key file already provided
   by the protected runner. Disable shell tracing. Keep the key and its
   path out of build output.

```sh
set -eu
python3 -I "$TRUSTED_TOOLS/verify-ios-test-build.py" app.ipa \
  --project weather --identifier net.example.weather.test \
  --team "$EXPECTED_TEAM" --environment staging \
  --revision "$APPROVED_COMMIT" > checked-receipt
openssl pkeyutl -sign -rawin -inkey "$RECEIPT_KEY_FILE" \
  -in checked-receipt -out app.ipa.sig
```

4. Publish only `app.ipa` and the detached 64-byte `app.ipa.sig` to the
   project's private build artifacts. Place those two files in the test
   output folder on the home. Run `horizon app-build ios` at the project
   root. The check verifies the receipt, the device metadata, the bundle
   ID and the presence of the executable and sealed resources.

The receipt is UTF-8. Its six lines are `horizon-ios-device-v1`, project,
bundle ID, environment, commit and lowercase SHA-256. End every line with
LF. CI checks the platform signature and team. The home checks the CI
signature. It does not evaluate the platform certificate chain or the
current provisioning status. Trust the selected commit, receipt issuer
and protected build settings before approving an upload.

## Approved launch checks

The host can prepare a read-only list of physical devices. Its launch
check has one assertion. A named accessibility element must be visible
on the first screen. A request cannot enter text or navigate the app.
The host must present the exact device, assertion, test environment,
package digest and transfer decision before handing a decision to the worker.

The worker checks the commit and package again, reads the app plan and
checks the selected phone in the catalog. A new upload uses the private
copy and requires free capacity before and after the transfer. Reuse
requires the same host process, project, commit, test package, account
generation and an unexpired handle. An expired handle cannot authorize
a fresh transfer. A new launch always needs a new decision.

The host asks to close every identified session. It checks the provider
for a terminal status on that session. If the reply is missing or late,
the worker retries only that read. It waits for 1, 2, 4, 8, 16 and
30 seconds between attempts. An unknown start or an
unconfirmed end requires dashboard verification before another attempt.
Closing a named session does not prove that the account now has space.
Other jobs can claim it. Check capacity again before the next test.

## Host and project

The test host owns one active job. It resolves the calling agent's
workspace from the current board. An external caller needs an active
local workspace. Mirrored and machine-placed projects require a caller
on the computer with the checkout. The caller cannot supply a path.

An inspection uses the project and revision. A device lookup uses the
app account. A proposal checks both and the current capacity before asking the user.
These operations are read-only.
There is no grant or launch command on the agent queue. Only a separate
user decision can run a proposal. A change to the workspace, its folder
or the credential generation invalidates it. A decision expires after
five minutes. A pending decision or running test cannot be overwritten.

The host registers one worker at a time and publishes the latest
state only to the same project. An unknown transfer or release requires
a dashboard check and explicit user acknowledgment. A clean process exit
or crash loses in-memory evidence. Check the provider before retrying an
interrupted job.

## Agent and terminal

The `app_test` tool and `horizon app-test` command use the same host
queue. Start with `test_capabilities` or `horizon test-capabilities`.
Use `inspect` to check a package, `devices` for the phone list,
`propose` for an exact decision and `status` for progress. Project
operations are asynchronous. Use the same caller and workspace to
check the result. A host timeout does not imply cancellation.

The UI owns approval and cleanup controls. A proposal and its
status never include the decision ticket, app handle or session ID.
Results show the observed screen assertion and session release
independently. See [the procedure](../testing/procedures/mobile-build.md).

## Verification

Follow [MB5](../testing/procedures/mobile-build.md#mb5-request-a-check-and-read-the-result)
with the same checkout in the command and tool. Each one reports the
same build, full commit and digest. An offline host must return the
offline state without a build. A malformed proposal cannot create a
request. The test
`app_test_has_no_approval_command_or_path_overrides` checks the input contract.

Follow [MB4](../testing/procedures/mobile-build.md#mb4-workspace-and-consent).
`mobile_test_async_inspection_uses_the_project_without_an_account`
returns the selected build without opening a decision. A proposal returns
the decision state only to its workspace. Another project sees **Busy**.
A stale decision cannot start the worker. After an uncertain release,
another request must wait until a person acknowledges the warning.
`mobile_test_withdrawal_invalidates_a_pending_decision_and_stops_a_running_job`
checks that withdrawal invalidates a proposal and cancels an active test.

`cargo test -p horizon-core mobile_test` covers the launch and cleanup
with a simulated service. Follow [MB3](../testing/procedures/mobile-build.md#mb3-one-approved-launch)
to check that the host sends only the approved package and requires a
matching terminal record before reporting release.

`cargo test -p horizon-core mobile_build` accepts a matching APK and
rejects an earlier revision. `python3 -B scripts/test_ios_build_receipt.py -v`
checks the receipt step with a simulated signing command. A device
export passes and a simulator export fails. Repo checks run the receipt
tests on each pull request.

Follow the [device build procedure](../testing/procedures/mobile-build.md).
A local check returns a JSON build report on success or an error code and
a next step on failure. Exit code 2 means the command was invalid.
