# Mobile build checks

Use a private checkout with no personal app, account or release secrets.
Use the [profile and package setup](../../architecture/mobile-build.md).

## MB1. Offline build check

1. Run `cargo test -p horizon-core mobile_build` and
   `python3 -B scripts/test_ios_build_receipt.py`. Use the synthetic
   fixtures on Linux or macOS. No live signing identity is needed.
2. In an empty temporary project, commit a staging profile and create a
   test APK with the matching marker and file layout. Run
   `horizon app-build android`. Compare the displayed digest with an
   independent SHA-256 tool. Compare the revision with `git rev-parse HEAD`.
3. Advance the revision without replacing the build. Expect a mismatch.
   Change the committed environment to production and expect a profile
   error. A local edit of the profile cannot authorize another target.
4. Remove the app and leave a symlink, a second package or a malformed
   archive in its place. None can count as a matching build. The check
   must not prompt for an account, upload an app or start a session.

## MB2. Protected device build check

1. In a protected macOS job, use a test team, the device build and
   the trusted receipt verifier described in the setup. Substitute a
   simulator build, the wrong team and an unsigned application in turn.
   Each must fail before signing a receipt.
2. With the verified IPA and receipt in the matching private checkout,
   run `horizon app-build ios` on a Linux home. Verify the digest and
   commit. Remove the receipt, change the IPA or rotate the pinned
   public key. Check that the old pair is no longer accepted.
3. Record the platform and which steps used real signing. Keep the IPA,
   receipt, local paths and identities out of public evidence.

## MB3. One approved launch

1. Run `cargo test -p horizon-core mobile_test` in the private checkout.
   Use the in-process provider fixture. Verify that a changed digest,
   changed account, cancellation and a full plan stop before upload.
2. Verify a fresh launch, a repeated launch on the same account and
   an expired upload. Check that the repeat sends no package and that
   expiration never results in an automatic replacement.
3. Check missing responses to upload, start, element and stop, a different
   phone, a running session and a mismatched session. The fixture must
   request closure whenever the session is known. A release must have
   a matching terminal status. Drop the first read, return a running
   status and a different session, then return the matching record.
   Only the last reply can confirm the release. A permanent failure
   must stop after seven reads. Inspect the report for provider IDs.

   **CAUTION** A live check can send a package outside the project
   and incur test charges. Use an approved test build and account only.

4. A real device check requires separate permission for this package,
   provider, phone and billable session. If authorized, verify the release
   and outcome on the provider dashboard, then check the plan again.
   Keep the app, account, recording and dashboard link private.

## MB4. Workspace and consent

Run the `mobile_test` tests in core and the `app_query` tests in the UI.
Use two workspaces. Confirm that only the owner can inspect a pending
proposal, that a different workspace cannot replace it and that the
tool has no approval action. Repeat after changing the workspace identity
and after expiry. Withdraw access before approval and during a launch.
Check that the worker stops and that a confirmed release clears the old
view. Simulate a lost worker after launch. Check that the host keeps the
warning until the user acknowledges it.

## MB5. Request a check and read the result

1. Prepare MB1 and open its project in an isolated Horizon workspace.
   On the same host, run `horizon test-capabilities` and
   `horizon app-test inspect android`. Check `horizon app-test status`.
   An offline host reports its state. An active project needs no
   credentials to inspect its package. An agent in a different project
   must not see the build.
2. With the public tool list, verify `app_test` and `test_capabilities`.
   Compare `{"request":{"action":"status"}}` with the command report.
   Try an unknown field, path and approval. Expect rejection. Repeat
   with a project on a paired home. The home owns the file and request.
3. Use an isolated test account or synthetic test fixture. A missing
   account must give a setup step. Check the physical catalog with
   `horizon app-test devices android`. Wait for status. Use
   `horizon app-test propose android PHONE VERSION ELEMENT` with
   a listed phone and initial accessibility ID. Confirm that no upload
   or session starts. Follow HS-12 and decline the request.

   **CAUTION** A live check can send a package outside the project
   and incur test charges. Use an approved test build and account only.

4. Only with separate permission for a real transfer and session, use
   MB3. Compare the final status with the device and dashboard. Confirm
   a second decision is required to reuse the upload. Verify cleanup
   independently and redact real evidence.
