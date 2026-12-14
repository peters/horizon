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
