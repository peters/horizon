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

## Verification

`cargo test -p horizon-core mobile_build` accepts a matching APK and
rejects an earlier revision. `python3 -B scripts/test_ios_build_receipt.py -v`
checks the receipt step with a simulated signing command. A device
export passes and a simulator export fails. Repo checks run the receipt
tests on each pull request.

Follow the [device build procedure](../testing/procedures/mobile-build.md).
A local check returns a JSON build report on success or an error code and
a next step on failure. Exit code 2 means the command was invalid.
