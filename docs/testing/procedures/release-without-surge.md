---
procedure: release-without-surge
feature: release assets and application updates
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# Release assets and application updates test procedure

## 1. Purpose

This procedure tests Horizon after removal of the Surge updater and installers.
It tests the release guard, desktop packages, toolbar, startup and saved state.

## 2. Applicability

- Candidate: The current pull request head.
- Platforms: Linux and macOS.
- This procedure does not publish a release or change an existing installation.
- For a package check only, use RELEASE and PACKAGE. Skip the desktop setup
  and all UI steps. No desktop session or display permission is necessary.

## 3. Equipment and preconditions

- A Rust toolchain and the platform build prerequisites.
- Python 3 and Bash for the release guard tests.
- A task-owned isolated desktop and a live Horizon external VNC viewer.
- A frozen candidate executable, its SHA256 hash and private application state.
- Synthetic terminal content only.

## 4. Setup

1. On Linux, run the [isolated desktop fixture](../../../scripts/device-smoke/README.md) with the candidate executable and `--native-view`.

   Result: The fixture starts a private desktop and gives a VNC address.

2. On macOS, start the frozen candidate in a dedicated test machine, VM or isolated desktop session.

   Result: The candidate uses private application state.

3. On macOS, expose that session through VNC and the authorized SSH forwarding path.

   Result: The external VNC viewer can reach that session. If no isolated target exists, record that platform as blocked.

4. Create an external VNC viewer for that address.

   Result: The panel shows the candidate desktop.

5. Examine three panel inspections during the fixture heartbeat.

   Result: Displayed frames advance. Record the executable hash and panel inspections.

## 5. Tasks

### 5.1 RELEASE — Release guard

1. Run the release guard tests:

   ```sh
   python3 -B scripts/test_release_github.py -v
   python3 -B scripts/test_desktop_release.py -v
   python3 -B scripts/test_detect_ci_build_inputs.py -v
   ```

   Result: All tests pass. A stable release needs three executable assets and `SHA256SUMS.txt`.
   A missing executable keeps the release in draft state. Installers are not required.
   A resumed draft loses the four retired installer assets before publication.
   A failed removal keeps the draft private. Other assets and published releases keep their assets.

2. Examine `.github/workflows/release.yml`.

   Result: The workflow builds three executable assets. It does not build Surge or write update packages.
   Homebrew uses the executable assets and their hashes.

### 5.2 UI — Startup and toolbar

1. Examine the candidate after startup.

   Result: The board, terminals and toolbar appear. No Update button appears.

2. Open Settings.

   Result: Settings opens. No installer download prompt appears.

3. Close Settings.

   Result: The board appears again.

4. Resize the candidate window to its minimum width.

   Result: **+ New cloud** (or **+ Cloud**) and **Menu** remain in the toolbar. **Menu** opens Quick Nav, Sessions, Remote Hosts and Settings.

5. Restore the original window size.

   Result: The toolbar and board fit the window. Record screenshots and a short video of this flow.

### 5.3 STATE — Saved state and old installation metadata

1. Start the frozen candidate with private saved workspace state.

   Result: The candidate restores the workspace. The removal does not change the configuration or session format.

2. Place a synthetic `.surge/runtime.yml` beside a separate private copy of the executable.

   Result: The fixture contains old installation metadata without real credentials or repository names.

3. Start that copy in the isolated desktop.

   Result: Horizon starts without an updater or installer prompt. The metadata does not change startup behavior.

4. Examine the private configuration and session files.

   Result: The candidate preserves their contents. Horizon does not remove old installer data.

### 5.4 PACKAGE — Desktop executables

1. On each native platform, use a clean, task-owned checkout with the
   [build prerequisites](../../agents/build.md#prerequisites).
   On macOS, use the macOS 15.2 SDK or later.

2. Build the executables and the archive from the repository root.

   ```sh
   bash scripts/desktop-release.sh --locked
   bash scripts/package-release-asset.sh --kind tar --binary target/release/horizon --output target/desktop.tar.gz
   tar -tvzf target/desktop.tar.gz
   ```

   Result: Linux x64 has only `horizon` and `horizon-desktop-host`.
   Both macOS architectures also have `horizon-desktop-macos`.
   All entries are regular executable files with mode 0755, without a directory prefix.

3. Compare each extracted program with its source file.

   ```sh
   mkdir target/desktop-extracted
   tar -xzf target/desktop.tar.gz -C target/desktop-extracted
   for program in target/desktop-extracted/*; do
     cmp "$program" "target/release/${program##*/}" || exit 1
     file "$program"
     if [ "$(uname -s)" = Darwin ]; then
       lipo "$program" -verify_arch "$(uname -m)" || exit 1
     fi
   done
   ```

   Result: Each comparison succeeds. The platform and architecture match the native runner.

4. On macOS, assemble the local app without installation.

   ```sh
   bash packaging/macos/make_app_bundle.sh
   diff -r target/desktop-extracted target/Horizon.app/Contents/MacOS
   ```

   Result: Both directories have the same three files.
   No helper starts. The system shows no request for permissions.

5. Examine the synthetic package tests from RELEASE.

   Result: The Homebrew formula uses the archive checksums and the same platform files.
   A tag before the host crate keeps one program.
   A symbolic link or a missing helper stops packaging.
   On macOS, a file without code for the native processor stops both package builds.
   A simulated app upgrade replaces all three programs.
   An incomplete build leaves the previous installation intact.

## 6. Pass criteria

- The release guard tests pass, including the missing-executable case.
- Each platform archive contains only its required programs.
- For a package check only, record the results here and skip the remaining UI criteria.
- No active Surge dependency, packaging step or updater remains.
- Startup, toolbar actions, resize and saved workspace state work.
- The external VNC viewer shows advancing frames during the UI run.
- The recording shows the tested flow on the frozen candidate executable.

## 7. Cleanup

For PACKAGE, keep the hashes of the test archives with the results.

> **CAUTION:** Remove only the task-owned build output.
> Keep existing installations and user data.

Remove the test archives, extracted files and local app from the test checkout.
For a UI run, continue with these steps.

1. Close the candidate window normally.

   Result: The task-owned application exits.

2. Close the external VNC viewer.

   Result: Other panels remain open.

3. Stop the task-owned fixture.

   Result: The fixture stops only its own processes.

## 8. Record of results

Put the head commit, executable hash, test results and UI evidence in the pull request.
Record each blocked platform lane separately. Keep private evidence out of the repository.
