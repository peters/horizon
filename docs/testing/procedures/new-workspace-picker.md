---
procedure: new-workspace-picker
feature: New workspace picker with recent folders
platforms: [linux, macos]
cost: none
destructive: no
secrets: none
owner: peters
---

# New workspace picker test procedure

## 1. Purpose

This procedure proves that the **New workspace** picker shows recent folders
first, finds local Git repositories in **ON THIS COMPUTER**, lists GitHub
repositories in **GITHUB**, clones a GitHub repository or a pasted Git URL,
keeps path completion, opens an empty workspace, persists recent folders across
restarts, handles deleted folders, and renders cleanly in dark and light themes.

## 2. Applicability

- Candidate: desktop `horizon` builds from this change.
- Platforms: Linux and macOS.
- This procedure does not test: live network access to GitHub, or cloning a
  GitHub repository on a remote home.

## 4. Equipment and preconditions

- A built `horizon` binary.
- An isolated test home folder, for example `/tmp/wsp-recents-demo`, with
  `HOME=/tmp/wsp-recents-demo` and `HORIZON_HOME=/tmp/wsp-recents-demo/.horizon`.
- Four synthetic folders inside `$HOME`:
  - `$HOME/github/parking-web` with a `.git/HEAD` file containing `ref: refs/heads/main`.
  - `$HOME/work/billing-service` with a `.git/HEAD` file containing `ref: refs/heads/fix/invoice-dates`.
  - `$HOME/Documents/design-notes` without `.git`.
  - `$HOME/code/clients/pw-site` with `.git/HEAD` containing `ref: refs/heads/main`
    and `.git/config` with `[remote "origin"]` set to
    `https://github.com/acme/parking-web.git`.

## 5. Setup

1. Create the isolated home and synthetic folders.

   ```sh
   DEMO=/tmp/wsp-recents-demo
   rm -rf "$DEMO"
   mkdir -p "$DEMO/.horizon" "$DEMO/github/parking-web/.git" "$DEMO/work/billing-service/.git" "$DEMO/Documents/design-notes" "$DEMO/code/clients/pw-site/.git"
   printf 'ref: refs/heads/main\n' > "$DEMO/github/parking-web/.git/HEAD"
   printf 'ref: refs/heads/fix/invoice-dates\n' > "$DEMO/work/billing-service/.git/HEAD"
   printf 'ref: refs/heads/main\n' > "$DEMO/code/clients/pw-site/.git/HEAD"
   printf '[remote "origin"]\n\turl = https://github.com/acme/parking-web.git\n' > "$DEMO/code/clients/pw-site/.git/config"
   ```

   Result: The isolated home and the four folders exist on disk.

2. Start Horizon with the isolated `HOME` and `HORIZON_HOME`.

   ```sh
   HOME="$DEMO" HORIZON_HOME="$DEMO/.horizon" horizon
   ```

   Result: The Horizon window opens with an empty board and no saved recent folders.

## 6. Tasks

### 6.1 NWP-1 - Baseline empty recent list and path open

1. Click **Open a project folder** on the Welcome page (or `Ctrl+double-click`
   empty canvas and select a preset).

   Result: The **New workspace** picker opens with the hint
   `Search folders, or type a path` and the footer button **Empty workspace**.
   Because no folder is recorded yet, only the **FOLDERS** section shows.

2. Type `~/github/parking-web` and push `Enter`.

   Result: Horizon creates a workspace named `parking-web` in
   `~/github/parking-web`.

3. Open **New workspace** again, type `~/work/billing-service`, and push `Enter`.

   Result: Horizon creates a workspace named `billing-service`.

4. Open **New workspace** again, type `~/Documents/design-notes`, and push `Enter`.

   Result: Horizon creates a workspace named `design-notes`.

### 6.2 NWP-2 - Recent list, branch text, and open now state

1. Close the `billing-service` and `design-notes` workspaces.

   Result: Only `parking-web` stays open on the board.

2. `Ctrl+double-click` empty canvas and select a preset to open **New workspace**.

   Result: The picker shows the **RECENT** section first, then **FOLDERS**.
   Each recent row shows a clock icon, the folder name, the abbreviated path,
   and right-aligned metadata:
   - `parking-web` shows `main · open now`.
   - `billing-service` shows `fix/invoice-dates · just now` (or relative time).
   - `design-notes` shows `just now` (or relative time) without a branch.
   The first row is selected.

3. Push `Down` one time.

   Result: The selection moves to the second row. The `RECENT` label and the
   first row stay in view.

4. Push `Down` across the **RECENT** rows into **FOLDERS**, then push `Up`.

   Result: The selection moves smoothly across both sections and skips the
   `RECENT` and `FOLDERS` section labels.

### 6.3 NWP-3 - Bare-name search and deduplication

1. With **New workspace** open, type `billing`.

   Result: `billing-service` appears under **RECENT** and does not appear a
   second time under **FOLDERS**.

2. Push `Enter`.

   Result: Horizon opens a workspace for `~/work/billing-service`.

### 6.4 NWP-4 - Path completion mode

1. Open **New workspace** and type `~/github/`.

   Result: The picker switches to path completion mode with a single unlabeled
   list showing `parking-web`.

2. Push `Escape`.

   Result: The picker closes without creating a workspace.

### 6.5 NWP-5 - Empty workspace by keyboard and click

1. Open **New workspace** with an empty field and push `Ctrl+Enter`.

   Result: Horizon creates a new workspace without a folder.

2. Open **New workspace** and click **Empty workspace** in the footer.

   Result: Horizon creates a new workspace without a folder.

### 6.6 NWP-6 - Persistence over a restart

1. Quit Horizon completely.

   Result: `$DEMO/.horizon/recent-folders.json` exists with mode `0600`.

2. Start Horizon again with the same `HOME` and `HORIZON_HOME`, and open
   **New workspace**.

   Result: The **RECENT** section still shows `parking-web`, `billing-service`,
   and `design-notes` in newest-first order.

### 6.7 NWP-7 - Deleted folder handling

1. Remove `$DEMO/Documents/design-notes` on disk.

   ```sh
   rm -rf "$DEMO/Documents/design-notes"
   ```

   Result: The folder no longer exists on disk.

2. Open **New workspace**.

   Result: `design-notes` is omitted from **RECENT**. `recent-folders.json`
   still holds the entry until the 50-entry cap removes it.

### 6.8 NWP-8 - Dark and light themes

1. Switch the theme to **Light** in Settings and open **New workspace**.

   Result: The card, section headers, icons, folder names, paths, metadata, and
   selected row remain readable with clear contrast in light theme.

2. Switch the theme back to **Dark** and open **New workspace**.

   Result: All elements remain readable in dark theme.

### 6.9 NWP-9 - Local Git repositories in ON THIS COMPUTER

1. Open **New workspace** and type `parking`.

   Result: The **ON THIS COMPUTER** section appears between **RECENT** and
   **FOLDERS**. It shows a repository row for `pw-site` with path
   `~/code/clients/pw-site` and right-aligned text `acme/parking-web · main`.

2. Clear the field and type `acme/park`.

   Result: The picker treats `acme/park` as a name query because the remote of a checkout
   matches it. **ON THIS COMPUTER** shows `pw-site` with
   `acme/parking-web · main`.

3. Clear the field and type `pw-site`.

   Result: **ON THIS COMPUTER** shows `pw-site` and the folder does not appear
   a second time under **FOLDERS**.

4. Select the `pw-site` row and push `Enter`.

   Result: Horizon creates a workspace named `pw-site` in
   `~/code/clients/pw-site`.

5. Open **New workspace** again and type `pw-site`.

   Result: `pw-site` now appears under **RECENT** and does not appear a second
   time under **ON THIS COMPUTER** or **FOLDERS**.

### 6.10 NWP-10 - GITHUB section and status lines

1. Start Horizon with `PATH` that has no `gh` program.

   Result: Horizon opens in the isolated home.

2. Open **New workspace** and type `billing`.

   Result: The **GITHUB** section appears last, after **FOLDERS**. It shows the
   dim line
   `Install GitHub CLI (gh) to list your repositories, or paste a Git URL.`.

3. Quit Horizon. Put a fake `gh` script on `PATH` in `$DEMO/bin/gh` whose
   `auth status` command exits with code `1` and writes
   `You are not logged into any GitHub hosts.`. Start Horizon and open
   **New workspace**. Type `billing`.

   Result: The **GITHUB** section shows the dim line
   `Sign in with \`gh auth login\` to list your repositories, or paste a Git URL.`.

4. Quit Horizon. Replace `$DEMO/bin/gh` with a script that succeeds for
   `auth status`, prints `https` for `config get git_protocol`, and prints JSON
   with two repositories (`acme/parking-web` and `acme/billing-api`) for
   `api`. Start Horizon, open **New workspace**, and leave the field empty.

   Result: No **GITHUB** section appears on an empty field.

5. Type `billing`.

   Result: The **GITHUB** section appears after **FOLDERS** and shows
   `acme/billing-api` with its description and flags. `acme/parking-web` is not
   in **GITHUB** because `~/code/clients/pw-site` already has a checkout of it.

### 6.11 NWP-11 - Clone a GitHub repository and open it

1. Create a local bare repository in `$DEMO/remotes/billing-api.git` with one
   commit on `main`. Add this section to `$DEMO/.gitconfig`:

   ```ini
   [url "/tmp/wsp-recents-demo/remotes/"]
   	insteadOf = https://github.com/acme/
   ```

   Result: `git clone https://github.com/acme/billing-api.git` reads from the
   local bare repository with no network access.

2. Open **New workspace**, type `billing`, move to `acme/billing-api`, and push
   `Enter`.

   Result: The same modal card switches to the clone confirm view. It shows the
   title `Clone acme/billing-api`, the editable destination path
   `$DEMO/github/billing-api`, and the enabled **Clone** button.

3. Push `Enter`.

   Result: The card shows clone progress, then opens a new workspace in
   `$DEMO/github/billing-api` and closes the picker.

4. Open **New workspace** again and type `billing`.

   Result: `billing-api` appears under **RECENT** and is no longer in
   **GITHUB**.

### 6.12 NWP-12 - Destination that already exists

1. Open **New workspace**, type `https://github.com/acme/billing-api`, and push
   `Enter`.

   Result: The clone confirm view opens with destination
   `$DEMO/github/billing-api`. The reason line tells you that this repository is
   already cloned there, and the primary button says **Open existing folder**.

2. Change the destination path to `$DEMO/Documents/design-notes` (or another
   non-empty folder that is not a checkout of `acme/billing-api`).

   Result: The reason line tells you that the folder exists and is not empty.
   The primary button stays disabled.

3. Push `Escape`.

   Result: The picker returns to the list with the query kept.

### 6.13 NWP-13 - Cancel during a clone

1. Put a `git` wrapper on `PATH` before the real `git` that sleeps for 4
   seconds and then runs the real `git`. Start Horizon, open **New workspace**,
   type `https://github.com/acme/billing-api`, and push `Enter`.

   Result: The clone confirm view opens.

2. Edit the destination path to `$DEMO/github/billing-cancel-test` and push
   `Enter`.

   Result: The card shows `Cloning acme/billing-api` and the **Cancel** button.

3. Push `Escape` while the clone runs.

   Result: The clone stops at once and the picker returns to the list.
   `$DEMO/github/billing-cancel-test` does not remain on disk.

4. Push `Enter` on the clone row again, edit the destination path to
   `$DEMO/github/billing-exit-test` and push `Enter`. While the clone runs,
   close the Horizon window.

   Result: Horizon closes in less than 5 seconds.
   `$DEMO/github/billing-exit-test` does not remain on disk, and no process of
   the `git` wrapper continues.

### 6.14 NWP-14 - Pasted Git URL without gh

1. Start Horizon with `PATH` that has no `gh` program. Open **New workspace**
   and paste `https://github.com/acme/billing-api`.

   Result: The row `Clone acme/billing-api` appears first in the list even
   without `gh`.

2. Push `Enter`.

   Result: The clone confirm view opens for `acme/billing-api`.

### 6.15 NWP-15 - Home workspace picker browse model

1. Run the automated checks of the browse model on the candidate checkout:

   ```bash
   cargo nextest run --locked -p horizon-core -- dir_search::home_browse
   ```

   Result: All tests pass. They prove which folder the picker asks the home
   for, the rows of **RECENT** and **FOLDERS**, the `..` row, hidden folders,
   the `~` expansion with the home folder of the home, Tab completion and the
   path that Enter sends.

### 6.16 NWP-16 - Home workspace picker browse, recents, path mode, and states

1. Connect an away Horizon desktop with the **Full access** role to a paired
   home node that advertises `folder-list-v1` and has synthetic folders under
   its home folder, such as `parking-web` (with a `.git` folder), `github`,
   and `.config`. Switch the board to the home node and open **New workspace
   on home**.

   Result: The picker opens with heading **New workspace on home**, hint
   `Search folders on the home, or type a path`, and footer button **Create
   workspace**. With an empty field, the picker shows **RECENT** (up to 8
   recent folders from the home, with `~` abbreviated against the home's home
   folder) and **FOLDERS** (direct subfolders of the home folder, with the Git
   mark on `parking-web`).

2. Type a bare name such as `park`.

   Result: **RECENT** filters by name or path words and **FOLDERS** filters by
   case-insensitive prefix first, then substring.

3. Clear the field, select `github`, and push `Tab`.

   Result: The field completes to `~/github/` and lists that subfolder in a
   single unlabeled section with `..` as the first row. Pushing `Enter` at
   once creates a workspace on the home in `~/github`, the typed folder, not
   in its parent. After `ArrowDown` to a row, `Enter` creates the workspace at
   the absolute path of that row. A typed path with `Enter` before the list
   answers also creates the workspace at the typed path.

4. Type `~/github/.` in the field.

   Result: The picker requests hidden folders only when the filter starts with
   `.` and shows dot-prefixed subfolders when present.

5. Check each error and fallback state:
   - Take the home offline: the list shows
     `The home is offline. Type an absolute path, or try again.`.
   - Connect to a home or hub without `folder-list-v1`: the list shows
     `This home cannot list its folders. Type an absolute path.`.
   - Connect with a **View & approve** granted role: the list shows
     `This device can view and approve only.`.
   - Type a missing subfolder path or a path outside the home folder: the list
     shows `No such folder on the home.` or
     `The home does not allow this folder.`.
   - On a timeout or unavailable reply: the list shows
     `The home did not answer. Try again.` and retries on the next key or on
     `Enter`.
   - In every state, typing an absolute path and pushing `Enter` (or clicking
     **Create workspace**) still sends that path to the home, and `~` text is
     expanded with the home's home folder so `~` is never sent.

### 6.17 NWP-17 - GITHUB section on a home and its status lines

1. Connect a **Full access** away device to a home and hub that declare
   `repo-clone-v1`. Open **New workspace on home** with no `gh` program on the
   home.

   Result: The **GITHUB** section appears below **RECENT** and **FOLDERS**. It
   shows `Install GitHub CLI (gh) on the home to list repositories, or paste a
   Git URL.`.

2. Put a signed-out `gh` program on the home and open **New workspace on
   home**.

   Result: The **GITHUB** section shows `Sign in with \`gh auth login\` on the
   home to list repositories, or paste a Git URL.`.

3. Paste `https://github.com/acme/billing-api` into the field while `gh` is
   missing or signed out on the home.

   Result: The row `Clone acme/billing-api to the home` appears at the top of
   the list.

4. Sign in `gh` on the home with repositories `acme/parking-web` (already
   checked out at `~/github/parking-web` on the home) and `acme/billing-api`.
   Open **New workspace on home** and leave the field empty.

   Result: While the home loads the list, the **GITHUB** section shows `Loading
   GitHub repositories on the home...` and asks again after a short delay. When
   rows arrive, the **GITHUB** section shows up to 8 rows. `acme/parking-web`
   shows `~/github/parking-web`.

5. Select `acme/parking-web` and push `Enter`.

   Result: Horizon opens a workspace at `/home/demo/github/parking-web` on the
   home and starts no clone.

6. Connect with **View & approve** access, or connect to a hub or home without
   `repo-clone-v1`. Open **New workspace on home** and paste
   `https://github.com/acme/billing-api`.

   Result: No **GITHUB** section and no clone row appear. When the cause is an
   old home or hub, one dim line shows `This home cannot clone repositories
   yet. Update the home.`. Folder browsing works as before.

### 6.18 NWP-18 - Clone to a home, existing destination, and cancel

1. On a **Full access** away device connected to a `repo-clone-v1` home, open
   **New workspace on home**, select `acme/billing-api`, and push `Enter`.

   Result: The modal card opens the clone confirm view `Clone
   acme/billing-api`. The home probes and fills the suggested destination with
   `~` (for example `~/github/billing-api`).

2. Edit the destination to an occupied folder, a folder with another
   repository, and an invalid path on the home.

   Result: Each edit sends a debounced probe. Each blocked state shows the same
   reason text as the local clone step, and the **Clone** button stays
   disabled.

3. Delete all text in the destination field.

   Result: The reason line says `Folder name is not valid.`, the **Clone**
   button stays disabled, and the field stays empty: the home does not fill a
   suggestion again.

4. Edit the destination to an existing checkout of `acme/billing-api` on the
   home.

   Result: The reason line tells you that this repository is already cloned
   there. The primary button says **Open existing folder**, and `Enter` opens a
   workspace at that folder without cloning.

5. Open the clone confirm view again on a free folder and push `Enter`.

   Result: The card shows `Cloning acme/billing-api` with phase, percentage,
   and stalled text when idle. When the home sends `Done` with a workspace ID,
   the picker closes and selects that workspace on the mirrored board.

6. Start another clone to a free folder and push `Escape` while the clone runs.

   Result: The card shows `Cancelling clone...`, sends a cancel request to the
   home, and returns to the list when `Cancelled` arrives.

7. Start another clone and click the backdrop to close the picker.

   Result: The picker closes and sends no cancel request. The clone continues on
   the home and creates the workspace there.

8. Start a clone of a repository that does not exist, or that the home cannot
   read.

   Result: The card shows `Clone failed` with a reason that names the home.
   For a failed sign-in the reason starts with `Authentication failed on the
   home.` and tells you to sign in on the home. The card stays open with
   **Back** and **Retry**.

### 6.19 NWP-19 - Disconnect during a home clone

1. Start a clone from **New workspace on home** on a **Full access** away
   device.

   Result: The card shows `Cloning acme/billing-api` with progress from the
   home.

2. Disconnect the away device from the hub while the clone runs on the home.

   Result: The card stays open and shows `The connection to the home is lost.
   The clone goes on at the home.`.

3. Wait for the clone to finish on the home and reconnect the away device.

   Result: After reconnect, the away client signals `needs_probe` and the
   picker probes the destination on the home. When the home replies
   `EXISTING_SAME_REPO`, the card shows `The clone finished while disconnected.
   Open the existing folder.` and offers **Open existing folder**. If you
   reconnect while the clone still runs, the card shows `The clone still runs
   at the home.` and the picker probes again each 3 seconds until the clone
   ends.

4. Push `Enter` on **Open existing folder**.

   Result: Horizon selects the workspace that the home made for the clone and
   closes the picker. The board of the home has one workspace for that folder,
   not two.

5. Open the picker again. Let the **GITHUB** section show its rows. Disconnect
   the away device for a short time and connect it again, with the picker
   open.

   Result: The **GITHUB** section shows its rows again after the reconnect,
   for the same search text.

### 6.20 NWP-20 - Folder name as the destination, and new parent folders

1. Make sure that `$DEMO/work` does not exist. Open **New workspace**, type
   `https://github.com/acme/billing-api`, and push `Enter`.

   Result: The clone confirm view shows the destination
   `$DEMO/github/billing-api`.

2. Replace the destination text with `accesspad`.

   Result: Horizon reads the text as the folder `$DEMO/github/accesspad`. No
   reason line shows, because the folder does not exist yet, and **Clone** is
   enabled. The field keeps the text that you typed.

3. Replace the destination text with `team/accesspad`.

   Result: Horizon reads the text as `$DEMO/github/team/accesspad`. **Clone** is
   enabled, although `$DEMO/github/team` does not exist.

4. Replace the destination text with `~/work/team/accesspad` and push `Enter`.

   Result: The clone makes `$DEMO/work`, `$DEMO/work/team` and the destination,
   then opens a new workspace in `$DEMO/work/team/accesspad`.

5. Open the clone confirm view again. Replace the destination text with
   `../outside`, then with nine new folder levels, for example
   `a/b/c/d/e/f/g/h/i/repo`.

   Result: For `../outside`, the reason line says `Folder name is not valid.`.
   For the deep path, it says `Cannot create the folders above this folder.`.
   **Clone** stays disabled for both.

6. On a **Full access** away device, open **New workspace on home**, paste
   `https://github.com/acme/billing-api`, and push `Enter`. When the home
   suggests `~/github/billing-api`, replace the destination text with
   `finter/accesspad` and push `Enter`.

   Result: The away device sends `<home>/github/finter/accesspad` to the home.
   The home makes `finter` and the destination, clones, and opens the workspace
   on the home.

7. Cancel a clone to a new nested folder, for example `~/work2/team/repo`, while
   it runs.

   Result: The clone stops, and `~/work2` does not exist after the cancel. A
   parent folder that holds another file stays.

### 6.21 NWP-21 - Zoom and camera on a 20-workspace board

1. Open a Local board with 20 workspaces in one horizontal row. Set the zoom to
   100 percent and examine the canvas.

   Result: The 20 workspaces appear in one row in the minimap at normal zoom.

2. Click `+` in the sidebar to create a workspace.

   Result: The zoom stays the same. The camera pans so the new workspace is
   visible next to workspace 20.

3. `Ctrl+double-click` empty canvas, select `Shell`, and select a folder in
   **New workspace**. Repeat the step and click **Empty workspace**.

   Result: For each path, the zoom stays the same and the new workspace is
   visible on the canvas.

4. Resize the window smaller than a panel, create a workspace with
   **New workspace**, and resize the window back to full size.

   Result: The zoom stays the same and does not zoom out to fit the small
   window.

5. Connect a **Full access** away device to a home board with 20 workspaces in
   one row. Create a workspace with `+` in the sidebar and with
   `Ctrl+double-click` on empty canvas.

   Result: For each path, the zoom stays the same. When the home sends the new
   workspace, the camera pans so the new workspace is visible next to workspace
   20.

6. Open a Local board with 20 workspaces at negative horizontal canvas
   positions (for example `x = -240000` to `-211500` in steps of `1500`, with
   `y = 1269` and one panel in each workspace). Click `+` in the sidebar.
   Repeat this check on a paired home that has the same 20-workspace board,
   from a **Full access** away device (`+` in the sidebar, then `Enter`).

   Result: In both cases, the new workspace appears next to workspace 20 on the
   same row (`y = 1269`), not near `x = 0`. The zoom stays the same, the camera
   pans to the new workspace, and the minimap keeps normal proportions.

## 7. Pass criteria

- Tasks `NWP-1` through `NWP-21` produce their expected results.
- **Select terminal directory** (`AddPanel`) keeps its previous heading and
  behavior.
- No errors or panics appear in the Horizon log.

## 8. Cleanup

1. Close Horizon and delete the isolated demo folder.

   ```sh
   rm -rf /tmp/wsp-recents-demo
   ```

   Result: No test files remain.

## 9. Record of results

Put the pass/fail summary and screenshots in the pull request. Keep private
evidence out of the repository.
