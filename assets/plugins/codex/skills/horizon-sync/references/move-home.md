# Moving a person's desktop home to a private cloud Horizon Home

Use this reference together with [the skill](../SKILL.md),
[cloud-home](cloud-home.md) and the `horizon-machines` skill when the person
wants a rented cloud computer to **replace** the desktop that runs their
Horizon home today: same user, same paths, same agent memory and history,
with the desktop, laptop, Mac and phone connecting to the cloud home instead.

This is a bigger job than [cloud-home](cloud-home.md), which rents an empty
home. Here the person's private files, agent memory and credentials move to a
machine that someone else hosts, so isolation and encryption come first.

Work in this order and finish each step before the next. Confirm every paid
resource, every deletion and every credential copy with the person first.

## Pre-flight checklist

Get an answer to each item before you rent a machine:

- [ ] **Name.** The person chose the final tailnet name of the home (step 3).
  Each paired device keeps this name.
- [ ] **Account.** Only the person is an owner of the cloud account (step 2).
- [ ] **Region and quota.** The home region and one restore region have the
  machine type and the disk quota for two full copies (step 10).
- [ ] **Unlock.** The person named one or more always-on computers for Tang.
  The desktop that the person turns off after the move is not one of them
  (step 5).
- [ ] **Passphrase.** A password manager of the person keeps the disk
  passphrase.
- [ ] **Backups.** The person accepted the snapshot interval, the snapshot
  region and their cost (step 9).
- [ ] **Exclusions.** The person agreed to the list of items that stay on the
  desktop (step 6).
- [ ] **Remote browser providers (for example BrowserStack Automate) and app
  tests.** Does this home need them? If yes, plan to set up the profile and
  the credential on the new home through **Settings → Home → Secrets** and
  **Home → Connections** right after pairing (steps 6 and 7).
- [ ] **Away devices.** Each away device has an encrypted disk (step 12).
- [ ] **Recovery of access.** The person named a rescue computer and chose
  where each recovery item is kept (step 13).
- [ ] **Other sessions.** Each other agent session on the desktop knows the
  time of the switch and saved its state (step 7).

## 1. Measure what moves (read-only)

Measure on the desktop before you suggest a machine:

1. **Folder sizes**, with and without build output:

   ```sh
   du -sh ~/github ~/.claude ~/.codex ~/.gemini ~/.horizon ~/Horizon 2>/dev/null
   du -sh --exclude=target --exclude=node_modules --exclude=obj ~/github
   ```

   Build output (`target/`, `node_modules/`, `bin/Debug`, `obj/`), container
   layers (`~/.local/share/docker`), package caches (`~/.nuget`, `~/.cache`,
   `~/.npm`) and toolchains (`~/.rustup`, `~/.cargo`) are rebuilt on the new
   home, not copied.
2. **Agent memory and history.** List what exists: `~/.claude/` and
   `~/.claude.json` (Claude Code), `~/.codex/` (Codex), `~/.gemini/` (Gemini
   and agy), `~/.pi/`, `~/.grok/`, `~/.agents/`. All of them move.
3. **Horizon state:** `~/.horizon/` (`settings.sqlite`, `sync.json`,
   `relay.sqlite`, `browser-profiles/`, `machines.json`) and `~/Horizon/`
   (signed-in browser panel profiles), if present.
4. **Running load.** Sum the memory of agent processes, Horizon and browser
   panels (`ps -eo rss,comm`). Look for local databases and user services that
   must move too (`systemctl --user list-units --type=service`,
   `ss -ltnp`). A local database often sets the RAM size.
5. **Outbound allow lists.** Ask which external services only accept known IP
   addresses (database clouds, customer firewalls). The new home then needs a
   static external IP for outbound traffic only.

Report the sizes and a proposed machine (vCPU, RAM, disk) and wait for the
person's choice.

## 2. Choose an account that only the person controls

Encryption inside the VM does not help if other people can administer the cloud
account: an account owner can attach disks, read the serial console, reset SSH
keys through guest agents or replace the VM.

- Check who has owner or admin rights on the candidate subscription, project or
  account (for example `az role assignment list --all`, `gcloud projects
  get-iam-policy`, AWS IAM). Check also who administers the identity directory
  of the person's login.
- Prefer an account where the person is the **only** owner, such as a personal
  Google account with a new project outside any organization. A separate
  billing account can carry a company card without giving the company admin
  access to the project.
- Create a **new project** only for the home. Do not reuse a project where
  service accounts or automation have instance admin rights.

## 3. Create the VM

Use the provider reference in `horizon-machines` for the commands. On Google
Cloud, these settings worked for a private home:

| Setting | Value | Why |
|---|---|---|
| Machine | `n2d-highmem-8` (8 vCPU, 64 GB), `--min-cpu-platform="AMD Milan"` | AMD SEV Confidential VM with live migration |
| Confidential | `--confidential-compute-type=SEV --maintenance-policy=MIGRATE` | RAM is encrypted; host maintenance does not stop the VM |
| Shielded | `--shielded-secure-boot --shielded-vtpm --shielded-integrity-monitoring` | Boot chain integrity |
| Image | Ubuntu LTS x86_64 | Same OS family as the desktop keeps paths and packages equal |
| Disks | Small boot disk; separate data disk with `auto-delete=no` | The data disk becomes encrypted `/home` |
| Network | New custom VPC and subnet, **zero ingress firewall rules** | Nothing on the internet can reach the VM; Tailscale works outbound |
| Identity | `--no-service-account --no-scopes` | No cloud credentials inside the VM |
| Metadata | `block-project-ssh-keys=TRUE,enable-oslogin=FALSE,serial-port-enable=FALSE` | No project-wide keys or OS Login users |
| Protection | `--deletion-protection` | One extra step before deletion |

Known facts and traps on Google Cloud:

- **Region support differs.** Confidential N2D is not in every region. Check
  `gcloud compute machine-types list --zones=<zone> --filter='name~highmem-8'`
  in the target region. Where N2D is missing, `c3d-highmem-8-lssd` is the
  nearest Confidential SEV shape.
- **Disk quota.** New projects often have 500 GB `SSD_TOTAL_GB` per region.
  Create the data disk at a size that fits, then request more quota through
  the Cloud Quotas API. The request needs a contact e-mail: ask the person
  before you send theirs. After approval, grow the disk online (step 6).
- **The project gets a `default` network** with `default-allow-ssh`, `-rdp`,
  `-icmp` and `-internal` rules. Do not attach the VM to it, and delete those
  rules and the network.
- **Ubuntu images own uid 1000.** The image has a `ubuntu` user with uid 1000.
  Give the person's user the same name and uid as on the desktop (step 4), so
  file ownership stays equal after copying.

Use a startup script for the first boot only. It creates the user, installs the
SSH public key and Tailscale, and writes the Tailscale login URL to the serial
console (`/dev/ttyS0`). Read the URL with `gcloud compute instances
get-serial-port-output` and give it to the person to click. Remove the
`startup-script` metadata when the VM is in the tailnet.

### Set and lock the tailnet name of the home

A pairing link holds the MagicDNS name of the home, and each away device saves
that address. If the name changes later, each saved home shows `Not reachable`.
Set the final name before the first device pairs:

1. Ask the person for the final name (`<home-name>`).
2. Join the VM with that name: use `tailscale up --hostname=<home-name>` in the
   startup script.
3. Ask the person to lock the name in the Tailscale admin console. On the
   **Machines** page, open the menu of the machine and select **Edit machine
   name**. Clear **Auto-generate from OS hostname**, type `<home-name>`, and
   save.
4. On the home, run `tailscale status --json | jq -r '.Self.DNSName'`.

   Result: The command prints `<home-name>.<tailnet>.ts.net.`

While **Auto-generate from OS hostname** is set, the name follows the host name
that the VM reports. A `tailscale set --hostname`, a startup script or another
agent can then change the name again. The OS host name can stay different from
the tailnet name. Make it short before the first `horizon home`, because
Horizon shows it as the name of the home
([cloud-home](cloud-home.md#6-start-horizon-home-enable-linger-and-prove-reachability)).

On each away device, use the MagicDNS name of the home, not its tailnet IP
address. A VM that replaces the home with a new Tailscale login gets a new IP
address, but the person can give it the same name.

> **CAUTION:** DO NOT CHANGE THE TAILNET NAME OF A HOME THAT HAS PAIRED DEVICES.
> Each paired device loses the home. See [Troubleshooting](#troubleshooting).

## 4. Harden the VM

Do these steps over SSH on the tailnet address, and prove that SSH still works
after each step:

1. **SSH keys outside `/home`.** Put the authorized key in
   `/etc/ssh/authorized_keys/<user>` and set
   `AuthorizedKeysFile /etc/ssh/authorized_keys/%u`,
   `PasswordAuthentication no`, `KbdInteractiveAuthentication no`,
   `PermitRootLogin no` and `AllowUsers <user>` in `/etc/ssh/sshd_config.d/`.
   SSH must work while the encrypted `/home` is still locked.
2. **Remove the cloud guest agents** so that project owners cannot add users or
   keys through metadata: on Google Cloud purge `google-guest-agent`,
   `google-osconfig-agent`, `google-compute-engine-oslogin` and
   `google-compute-engine`, remove the `google-cloud-cli` snap, and disable
   cloud-init (`touch /etc/cloud/cloud-init.disabled`). This also removes the
   udev rules that name disks `google-<name>`.
3. **Same uid as the desktop.** With no session of the user open, delete the
   image user and renumber: run it from a transient unit so your SSH session
   can end first, for example
   `systemd-run --on-active=15 sh -c 'userdel -r ubuntu; groupmod -g 1000 <user>; usermod -u 1000 -g 1000 <user>; chown -R <user>: /home/<user>'`.
4. **Host firewall for a shared tailnet.** If other people are in the tailnet
   or administer it, admit only the person's own devices. Use an own nftables
   table so Tailscale's rules stay untouched:

   ```nft
   table inet hub
   delete table inet hub
   table inet hub {
     set mine4 { type ipv4_addr; elements = { <device-ip>, <device-ip> } }
     chain input {
       type filter hook input priority -10; policy accept;
       iif "lo" accept
       ct state established,related accept
       iifname "tailscale0" ip saddr @mine4 accept
       iifname "tailscale0" drop
       meta l4proto { icmp, ipv6-icmp } accept
       udp dport { 68, 546, 41641 } accept
       drop
     }
   }
   ```

   Before you load it, start a revert timer
   (`systemd-run --on-active=120 nft delete table inet hub`), open a **new**
   SSH session, and only then stop the timer. Load the file at boot from a
   oneshot unit ordered `Before=network-pre.target tailscaled.service ssh.service`.
   Do not use Tailscale SSH, and join with `--accept-dns=false
   --accept-routes=false`.
5. **Filter forwarded traffic too.** Docker publishes container ports through
   the `forward` hook, not `input`, so the table above does not protect them.
   Add a forward chain to the same table:

   ```nft
   chain forward {
     type filter hook forward priority -10; policy accept;
     ct state established,related accept
     iifname { "docker0", "br-*" } accept
     iifname "tailscale0" ip saddr @mine4 accept
     drop
   }
   ```

   Put the Docker data root on the encrypted disk (`"data-root"` in
   `/etc/docker/daemon.json`) and order `docker.service` after the `/home`
   mount unit.
6. **Post-quantum SSH.** Follow current advice for key exchange and keys. In
   `/etc/ssh/sshd_config.d/`, allow only hybrid key exchange. First read what
   the installed OpenSSH supports with `ssh -Q kex`:
   - If the list has `mlkem768x25519-sha256` (OpenSSH 9.9 and later), use
     `KexAlgorithms mlkem768x25519-sha256,sntrup761x25519-sha512`.
   - If it does not (for example OpenSSH 9.6 on Ubuntu 24.04), use
     `KexAlgorithms sntrup761x25519-sha512` only. An unknown name makes
     `sshd` refuse the whole configuration.

   Use a P-384 host key (`HostKey`, `HostKeyAlgorithms ecdsa-sha2-nistp384`)
   and accept only P-384 user keys (`PubkeyAcceptedAlgorithms
   ecdsa-sha2-nistp384`). Give each device its own key
   (`ssh-keygen -t ecdsa -b 384`); do not copy one key to many devices. Run
   `sudo sshd -t` before each reload; if it fails, do not reload or reboot.
   Use the same revert timer as for the firewall, and prove a **new** session
   from each device before you stop it.
7. **Use tailnet IP addresses on the home only.** With `--accept-dns=false`,
   MagicDNS names do not resolve on the home. Use the tailnet IP addresses in
   SSH configurations, tunnels and scripts that run there. Each away device
   uses the MagicDNS name of the home (step 3).
8. **Reboot once** and check that Tailscale, the firewall and SSH come back.

## 5. Encrypt `/home` and unlock it automatically

1. **Passphrase.** The passphrase must never appear in the conversation, in a
   file or in a log. Either the person types it in their own terminal
   (`ssh -t <home> sudo cryptsetup luksFormat ...`), or a password manager
   generates and keeps it and passes it on stdin. With Nodkey:

   ```sh
   LC_ALL=C tr -dc 'A-HJ-NP-Za-km-z2-9' </dev/urandom | head -c 30 \
     | nodkey secret save HOME_LUKS_PASSPHRASE --title "<home> data disk" --reason "..."
   nodkey run --secret HOME_LUKS_PASSPHRASE --reason "..." -- \
     sh -c 'printf %s "$HOME_LUKS_PASSPHRASE" | ssh <home> sudo /usr/local/sbin/encrypt-home'
   ```

   Using the value read back from the manager proves that the stored value is
   the one that unlocks the disk.
2. **Find the data disk safely.** After the guest agent is gone, the disk has no
   friendly name. Pick the only whole disk without partitions, stop if there is
   more than one, and stop if `blkid` finds anything on it.
3. **Format and copy.** `cryptsetup luksFormat --type luks2 --pbkdf argon2id`
   (with `--batch-mode --key-file=-` on stdin), `cryptsetup open
   --allow-discards`, `mkfs.ext4 -m 0`, copy the old `/home` contents onto it,
   and add `<name> UUID=<luks-uuid> none luks,discard,nofail,_netdev` to
   `/etc/crypttab`.
4. **Do not put `/home` in `/etc/fstab`.** logind makes every login wait for the
   mount unit of the home directory, so SSH hangs until the disk is unlocked.
   Mount it from a own unit instead:

   ```ini
   [Unit]
   Requires=systemd-cryptsetup@<name>.service
   After=systemd-cryptsetup@<name>.service
   [Service]
   Type=oneshot
   RemainAfterExit=yes
   ExecStart=/bin/sh -c "mountpoint -q /home || mount /dev/mapper/<name> /home"
   ExecStop=/bin/umount /home
   [Install]
   WantedBy=multi-user.target
   ```

5. **Automatic unlock with Clevis.** Give the disk three ways to unlock, so
   that no one of them is the only way:

   | Way | Use | Limit |
   |---|---|---|
   | TPM pin (`tpm2`, PCR 7) | A restart of the same VM, with no partner | It needs Secure Boot and the vTPM of step 3. It does not unlock a new VM. It does not keep out the provider or an owner of the cloud account, who can start the VM from another boot disk. |
   | Tang partner | A new VM after a restore or a region move | The home must reach the partner. Use an always-on computer of the person. |
   | Passphrase | Break-glass (item 8 below) | A person must type it. The password manager keeps it. |

   Do not let a computer that the person turns off, such as the old desktop,
   be the only Tang partner. Run `tang` on one or more of the person's own
   always-on computers, bound only to their Tailscale address
   (`ListenStream=<ts-ip>:7500` with `FreeBind=yes` in a `tangd.socket`
   drop-in), with an nftables rule that admits only the home's tailnet address
   to that port (allow `lo` too). Then bind with the passphrase on stdin:
   `clevis luks bind -y -d <disk> -k - sss '{"t":1,"pins":{"tpm2":[{"pcr_bank":"sha256","pcr_ids":"7"}],"tang":[{"url":"http://<a>:7500"},{"url":"http://<b>:7500"}]}}'`
   and enable `clevis-luks-askpass.path` (package `clevis-systemd`; the TPM
   pin needs the package `clevis-tpm2`). With `"t":1`, one pin that answers is
   enough.

   Put all partners in this one binding. Clevis asks the pins of one binding
   at the same time. With one binding for each partner, Clevis tries the slots
   in sequence. A Tang partner that does not answer then holds each later
   slot until its connection times out.

   A cloud key service as a partner is always reachable. But the provider and
   each person with rights on the key can then unlock the disk. A Tang partner
   on a computer of the person keeps the provider out. But the home unlocks
   only while it can reach the partner.
6. **Make Clevis wait for Tailscale.** Without this, the first Tang request
   leaves through the cloud default route before Tailscale has its routes, and
   hangs for about two minutes. Add a drop-in to `clevis-luks-askpass.service`
   with `After=tailscaled.service` and an `ExecStartPre=` loop that waits, at
   most 90 seconds, until one Tang URL answers `curl -fsS -m 2 <url>/adv`.
7. **Prove it with a real restart.** Run `sudo systemctl reboot`. SSH must
   answer while `/home` is locked, and `/home` must mount without help within
   about half a minute. A test in the system that runs does not prove the
   order of the services at start. Examine the user services too, not only
   the mount (see
   [Start the user services after the unlock](#start-the-user-services-after-the-unlock)).
8. **Break-glass.** If no pin answers, SSH in and answer the pending
   password prompt with `sudo systemd-tty-ask-password-agent`, using the
   passphrase from the password manager.
9. **Back up the LUKS header.** After the last change of the bindings, run
   `sudo cryptsetup luksHeaderBackup <disk> --header-backup-file <file>` and
   move the file off the home to a private place of the person. The file holds
   the key slots of its time: keep it as a secret.

### Start the user services after the unlock

The disk unlocks after the start of the system, because the unlock needs the
network. The user manager of the person (`user@<uid>.service`, kept by linger)
starts before `/home` is there. It finds no user units, so `horizon home` and
each other user service stay off after the disk unlocks.

Symptom: `/home` is mounted, `systemctl --user is-active horizon-home.service`
prints `inactive`, and each away device shows the home as offline.

Add a system unit that starts the user services when the mount is there:

```ini
[Unit]
Requires=<home-mount>.service
After=<home-mount>.service user@<uid>.service
[Service]
Type=oneshot
User=<user>
Environment=XDG_RUNTIME_DIR=/run/user/<uid>
ExecStart=/usr/bin/systemctl --user daemon-reload
ExecStart=/usr/bin/systemctl --user start default.target timers.target sockets.target paths.target
[Install]
WantedBy=multi-user.target
```

`<home-mount>.service` is the mount unit of item 4.

> **CAUTION:** DO NOT MAKE `user@<uid>.service` WAIT FOR THE MOUNT. A locked
> disk then also stops the login of the person, and that login is the way in
> to type the passphrase.

Restart the home for real, and then run
`systemctl --user is-active horizon-home.service` in a new SSH session.

Result: The command prints `active`, and the away devices connect again.

### Change an unlock partner

> **CAUTION:** ADD THE NEW PARTNER AND TEST IT BEFORE YOU REMOVE AN OLD ONE. If
> the last pin that works goes away, only the passphrase opens the disk.

1. List the bindings: `sudo clevis luks list -d <disk>`.
2. If the new partner is a Tang server, prove from the home that it answers:

   ```sh
   echo ok | clevis encrypt tang '{"url":"http://<new>:7500"}' -y | clevis decrypt
   ```

   Result: The command prints `ok`.
3. Add the new partner to the binding and keep the old one:
   `sudo clevis luks edit -d <disk> -s <slot> -c '<config>'`. This command
   needs no passphrase while one binding of the disk answers.
4. Stop the Tang service on the old partner.
5. Restart the home for real (`sudo systemctl reboot`).

   Result: `/home` mounts without help while the old partner is off.
6. Remove the old partner from the binding with a second `clevis luks edit`.
7. Test each pin of the binding on its own. For each Tang partner, use the
   command of item 2. For the TPM pin:

   ```sh
   echo ok | sudo clevis encrypt tpm2 '{"pcr_bank":"sha256","pcr_ids":"7"}' | sudo clevis decrypt
   ```

   Result: Each command prints `ok`.
8. After the last change, back up the LUKS header again (item 9 above), and
   destroy the older header backups. An old backup still holds the key slot
   of the old binding.

A restart of the same VM can unlock with the TPM pin only. The restore drill
(step 10) proves the Tang partner on a new VM.

If an older setup has one binding for each partner, move the partners into one
`sss` binding and remove the other slots. In a shell with no terminal, such as
an agent shell, `clevis luks unbind -f` waits: `cryptsetup luksKillSlot -q`
reads a passphrase from standard input. Give it the key of a slot that stays:

```sh
sudo clevis luks pass -d <disk> -s <kept-slot> \
  | sudo clevis luks unbind -d <disk> -s <old-slot> -f
```

Two facts about the TPM pin:

- A firmware update or a change of the Secure Boot keys can change PCR 7. The
  TPM pin then fails, and a Tang partner or the passphrase unlocks the disk.
- A restore makes a new VM with a new vTPM, so its TPM pin fails too.

In the two cases, seal the TPM pin again while a Tang partner answers:
`sudo clevis luks regen -d <disk> -s <slot>`.

### Example: a Tang partner on macOS

This is an example from one move, not a supported installation. Homebrew has
no Tang formula, so build `tangd` from the Tang source:

1. Install `jose`, `llhttp`, `meson`, `ninja`, `pkg-config` and `socat` with
   Homebrew.
2. Give the compiler the include folder and the library folder of Homebrew,
   then build only the server:
   `meson setup build && ninja -C build src/tangd`. The tests of Tang do not
   compile on macOS.
3. Run `tangd` behind `socat` from a LaunchDaemon. Bind `socat` to the tailnet
   address of the Mac, and admit only the home with `range=`:
   `socat TCP-LISTEN:7500,bind=<mac-tailnet-ip>,range=<home-tailnet-ip>/32,reuseaddr,fork EXEC:"<path>/tangd <key-folder>"`.
4. Make sure that the Mac has FileVault on (step 12) and does not sleep.

To grow the data disk later: resize the cloud disk, then run
`cryptsetup resize <name>` (if it asks for a key, pipe
`clevis luks pass -d <disk> -s <slot>`) and `resize2fs /dev/mapper/<name>`.
No downtime is needed.

## 6. Copy the home and keep it in step

Copy with a script that the person can run again at any time. Each run sends
only changes. Use the same user, the same absolute paths and
`rsync -aHAX --relative --numeric-ids --partial`, in this order:

1. agent memory and history (`.claude`, `.claude.json`, `.codex`, `.gemini`,
   `.agents`, `.pi`, `.grok`),
2. Horizon state (`.horizon`, `Horizon`),
3. settings (`.gitconfig`, shell files, `.config`, `.local/bin`), without
   the items in the table below,
4. `~/github` (or the person's code folder).

Do not copy these items. Each one belongs to one computer:

| Item | What a copy does | Do this on the home |
|---|---|---|
| Credential stores and tool profiles: cloud CLI folders (for example `.aws`, `.azure`, `.config/gcloud`), `.ssh` private keys, `.gnupg`, key stores of the desktop session | A copied profile replaces the profile that works on the home. A scheduled job then fails with `unauthorized`. | Sign in again, or make a new credential for the home. |
| User units and timers in `.config/systemd/user` | The jobs of the desktop start a second time on the home, or fail there. | Install only the units that must move (step 7). |
| Container contexts and sockets: `.docker/contexts`, `currentContext` in `.docker/config.json`, a `DOCKER_HOST` line in a shell file | Docker on the home looks for the rootless socket of the desktop. | Examine `docker context ls` and `echo "$DOCKER_HOST"`. |
| Remote browser providers and app tests | A desktop `browser.remote` profile bound to `os_keychain` cannot read a keyring on a headless home, and custom profiles do not fall back to `horizon-web-tests`. Saved targets can also outlive a temporary grant. | Never copy keyrings, write a plaintext environment file, or edit `settings.sqlite` by hand. Save `BROWSERSTACK_USERNAME` and `BROWSERSTACK_ACCESS_KEY` (or a matching `<PREFIX>_*` pair) in **Settings → Home → Secrets** and approve them in **Home → Connections** with **Keep access after restart** (`horizon-web-tests`). |
| Commit signing keys | The key names the desktop. | Make a new signing key and register it with the Git host. |

If the person chooses to move a credential, copy that one item by name, one
time. Do not put it in the script that runs again. Agree on which tokens to
rotate afterwards.

Exclude build output and caches: `target/`, `node_modules/`, `.gradle/`,
`__pycache__/`, `bin/Debug/`, `bin/Release/`, `obj/Debug/`, `obj/Release/`,
browser `Cache/` folders, temporary `.claude.json.tmp.*` files and
`.horizon/diagnostics/`. Run it as a background user unit
(`systemd-run --user --unit=home-sync ...`) so it survives the session.

Let the script select parts (for example `PARTS="tools" sync-home.sh`), so a
small part does not scan the whole code folder again.

Traps:

- Do not name a bash array `GROUPS`: it is a read-only bash variable, and the
  loop silently copies nothing.
- `rsync` exit code `24` (files vanished) is normal for live agent state.
- SQLite files and agent session files change while agents run. The early runs
  are only a head start. The final run happens with agents and Horizon stopped.
- Files that only root can read (for example extracted device root file
  systems in test folders) are not copied, and `rsync` ends with code `23`.
  Read the log and make sure that the skipped files are not needed.
- Toolchains are not copied. Install `rustup` and the other toolchains on the
  home before you build there.
- The copy keeps the desktop's file modes. Horizon refuses a `HORIZON_HOME`
  that other users can read: run `chmod 700 ~/.horizon` on the home.
- `--delete` and `--delete-excluded` remove files that exist only on the home.
  Exclude each path that the home owns (for example its own user units and
  CLI settings) from the copy, or keep a copy of them in a repository.
- `.config/systemd/user` holds the desktop's own user services. If an earlier
  run copied them, list them with `systemctl --user list-unit-files` and
  `systemctl --user list-timers`. Disable each copied unit that must not run
  on the home, for example a relay that holds the Horizon port.

> **CAUTION:** DO NOT REMOVE A UNIT OR A TIMER THAT YOU DID NOT MAKE. Ask the
> person or the agent session that owns it first. Its job stops without a
> message.

Before the switch, list the web profiles and targets the person needs
and whether app tests use the same account. Keep the inventory private
and record only presence and scope. Check settings separately from
keyring bindings, Horizon Secrets, launch variables and each grant's
duration. **Until disconnected** applies to the selected home only. A
custom `browser.remote` profile (for example a desktop `os_keychain`
profile named `browserstack`) is separate from `horizon-web-tests`, with
no implicit fallback between profiles. On a cloud home without an OS
keyring, migrate by saving the pair in **Settings → Home → Secrets** and
approving it in **Home → Connections** with **Keep access after restart**
(`horizon-web-tests`), instead of copying a keyring or editing
`settings.sqlite` by hand. Never put credential values into a recurring
copy, chat, issue, or log. Check any other profile against its own
binding.

## 7. Switch over

Prepare the switch so that the downtime is short and every agent line moves:

1. Install the same tools on the home as on the desktop (git, git-lfs, the
   agent CLIs, the Rust toolchain if the person builds there) and Horizon
   itself ([cloud-home](cloud-home.md#5-install-horizon-verified-checksum-or-source-fallback)).
2. **Install the newest stable Chrome and Firefox.** Browser panels move to the
   home and run there, so the home needs both engines:
   - Chrome: the `google-chrome-stable` package from Google's apt repository
     (`https://dl.google.com/linux/chrome/deb/`), so that normal updates keep
     it current.
   - Firefox: the `firefox` package from Mozilla's apt repository
     (`https://packages.mozilla.org/apt`), with an apt pin
     (`Pin: origin packages.mozilla.org`, `Pin-Priority: 1000`). Do not use the
     Ubuntu snap: its confinement can block the automation that the panels
     use, and Ubuntu's transitional package replaces Mozilla's package
     without the pin.
   - Check `google-chrome --version` and `firefox --version` against the
     desktop, and open one Chromium and one Firefox panel on the home before
     the switch.
3. **Rehearse** with an empty `HORIZON_HOME` and another port, so no agent can
   start twice:
   `HORIZON_HOME=~/.horizon-test horizon home run --port 8790`. Prove
   `/sync/probe` from each device, prove that the public IP gives no answer,
   and make a pairing code. Stop it and remove the folder.
4. **Measure the final run.** Run the copy script with `rsync -n --stats`. Most
   of the time goes to the scan of the code folder (about six minutes for nine
   million files), not to the transfer. Tell the person the expected downtime.
5. Run the copy script once while the person still works, just before the
   switch. The final run then sends only the last minutes of changes.
6. **Write the switch as one script and run it as a user unit**
   (`systemd-run --user --unit=switch-home ...`). The agent that prepares the
   move often runs inside Horizon on the desktop and stops when the window
   closes. The script does these steps:
   1. It waits until the real Horizon window closes. Ignore test instances
      with `--ephemeral`.
   2. It waits until all agent processes stop, also the processes outside
      Horizon (the Codex app-server daemon, agents in a normal terminal). They
      write their last history lines after the window closes. After a grace
      time, it stops the remaining agents. If an agent still runs, it stops and
      does not copy. Test each guard before you use it: procps `pgrep` has no
      `-E` (`-f` already uses extended expressions), and a wrong option makes
      the guard pass without a wait.
   3. It stops the desktop's Horizon user services.
   4. It runs the final copy with `--delete`.
   5. It moves the desktop's `~/.horizon` aside and makes a new one with mode
      `700` (keep `bin/` if a launcher lives there). Without this step, the next start on the desktop opens the
      old session as a second home and starts the agents there too.
   6. It starts `horizon home` on the home, checks `/sync/probe` and prints a
      pairing code.
   7. With `--back`, it stops the home and puts the desktop state back.
7. After the switch, block the copy script on the desktop. The home is now the
   source, and a new desktop-to-home copy with `--delete` overwrites newer
   files.
8. Pair the desktop, laptop, Mac and phone as away devices. First make sure
   that the tailnet name of the home is locked (step 3). Give each device the
   MagicDNS name of the home and a new pairing code. Each device pairs with
   `horizon home` on the home, port `8787` by default. Do not give a device
   the address of a separate `horizon-hub` service. From a shell, pair with
   `horizon home join` ([the skill](../SKILL.md#pair-an-away-device-from-a-shell)).
   Add each device's
   tailnet address to the home's host firewall first. Tagged devices (for
   example `tag:dev`) are outside `autogroup:member` and need a Tailscale ACL
   grant or an SSH tunnel; never edit ACLs unasked. The home can often reach a
   tagged device when the device cannot reach the home, so a reverse tunnel
   from the home works.
9. **Remote browser providers (for example BrowserStack Automate) and app
   tests.** Ask whether this home needs them. If yes, set up the profile and
   the credential now through **Settings → Home → Secrets** and **Home →
   Connections** (`horizon-web-tests`, **Keep access after restart**), and
   follow [Check test accounts on the home](../SKILL.md#check-test-accounts-on-the-home)
   (`browser_provider_usage` and, with permission, one remote `browser_create`
   to `ready` and `browser_close`). Include the explicit **Remote browser
   provider** and **App tests** result lines in the switch report even if the
   person deliberately skips both products.
10. Update outbound allow lists with the home's static IP, and remove the
   desktop's address only after the person confirms. Find the credential that
   actually has access before you change a list: a CLI can read its secret
   from the OS key store while its settings file names an older account. Some
   services keep a separate API access list for each service account. Create
   a new secret for the home instead of copying the desktop's secret.
11. Move the desktop's scheduled jobs (database downloads, watchers) to the
   home, and stop them on the desktop when the person agrees.
12. Keep the desktop as a reserve until the person says the move is done.

## 8. Move the home to another region

For long travel, move the home nearer to the person once, not often:

1. Check that the target region has the same Confidential machine type
   (step 3) and the disk quota for a full copy (step 10).
2. Reserve a static IP in the new region and update outbound allow lists before
   the switch.
3. Stop the agents and Horizon on the home, then **stop the old VM**. Never run
   the old and the new VM at the same time: the boot disk holds the Tailscale
   node key (`/var/lib/tailscale`), so a running clone shares the node identity,
   and both VMs could unlock `/home` through Tang. A stopped VM also gives
   consistent snapshots.
4. Snapshot both disks of the stopped VM, create disks from the snapshots in the
   new zone, and create the VM there with the same settings. The LUKS header,
   Tang binding and Tailscale identity move with the disks, so the tailnet
   name stays the same. The new VM has a new vTPM: a Tang partner unlocks the
   disk, and you seal the TPM pin again (step 5). Add the new VM's
   tailnet address to the Tang servers' firewall if it changes.
5. Keep the stopped old VM for rollback. To roll back, stop or delete the new VM
   first, then start the old one.
6. Delete the old VM, disks, snapshots and IP only after the person confirms
   that the new home works.

## 9. Back up the home with snapshots

> **CAUTION:** SNAPSHOTS COST MONEY FOR EACH STORED GIGABYTE. Tell the person
> the interval, the retention and the storage region, and wait for their
> answer.

Do this work with the owner's account from a computer of the person, not from
the home. The home holds no cloud credential (step 3), so no program on the
home can delete a snapshot.

1. Make a snapshot schedule that stores the snapshots in another region than
   the home. One hour is the shortest interval on Google Cloud:

   ```sh
   gcloud compute resource-policies create snapshot-schedule <policy> \
     --project=<project> --region=<region> \
     --hourly-schedule=1 --start-time=00:00 \
     --max-retention-days=<days> \
     --on-source-disk-delete=keep-auto-snapshots \
     --storage-location=<other-region>
   ```

2. Attach the schedule to the boot disk and to the data disk:

   ```sh
   gcloud compute disks add-resource-policies <disk> \
     --project=<project> --zone=<zone> --resource-policies=<policy>
   ```

   The boot disk holds the Tailscale identity, the SSH host keys and the
   unlock configuration. The data disk holds `/home`.
3. Put a lien on the project, so that no one deletes the project by accident:

   ```sh
   gcloud alpha resource-manager liens create --project=<project> \
     --restrictions=resourcemanager.projects.delete --reason="<reason>"
   ```

4. Make sure that the VM has deletion protection:
   `gcloud compute instances update <vm> --project=<project> --zone=<zone> --deletion-protection`.
5. After the first interval, run `gcloud compute snapshots list --project=<project>`.

   Result: The list shows one snapshot of each disk with status `READY`.

Facts about these snapshots:

- The first snapshot of an encrypted disk is as large as all blocks that the
  home ever wrote to the disk. Encrypted data does not compress.
- A snapshot is crash-consistent: it holds the state of the disk at one
  moment, as after a power loss. A database on the home needs its own dump
  for a clean copy.
- A snapshot holds the encrypted disk. A restore needs a Tang partner or the
  passphrase.
- A snapshot in the same project does not survive the loss of the project or
  of the cloud account.

[The home recovery ADR](https://github.com/peters/horizon/blob/main/docs/architecture/home-recovery.md)
gives the reasons for this backup design, the alternatives and the events
that it does not cover.

Tell the person these limits. Replace each estimate with the time from the
restore drill (step 10):

| Event | Work that can be lost | Time until the home works again |
|---|---|---|
| The home service stops or restarts | None on the disk | Minutes |
| The VM restarts | None on the disk. Each program ends (step 11). | Minutes, then one message to each agent session |
| The disk or the zone is lost | The work since the last snapshot: one hour at most with an hourly schedule | Tens of minutes, if the quota and the machine type are ready (step 10) |
| The project or the account is lost | All work that is not in a Git remote | Snapshots do not cover this event |

## 10. Prepare and test a restore

A restore fails at the worst time if the target region is not ready. Examine
these items before an outage, not during one:

1. **Disk quota.** A restore makes a second full copy of each disk. In the
   region of the home, the old disks count until you delete them. Run
   `gcloud compute regions describe <region> --project=<project>` and compare
   the limit and the usage of `SSD_TOTAL_GB` with the size of the two copies.
   If the quota is too small, request more now (step 3).
2. **Machine type.** Make sure that the target zone has the machine type
   (step 3). A Confidential machine type is not in each region.
3. **Unlock.** Make sure that a Tang partner that is on, or the passphrase, is
   available. The TPM pin does not unlock a restored VM.

> **CAUTION:** NEVER RUN A RESTORED COPY NEXT TO THE HOME WITH A NETWORK PATH.
> The copy has the Tailscale identity and the Horizon state of the home. Two
> homes then run with one identity, and each can unlock `/home`.

Run a restore drill and record its time. Use one of these two forms:

- **Full drill.** In a time that the person agreed to, stop the agents and
  Horizon, then stop the VM of the home. Make disks from the newest snapshots
  and start a VM from them. Make sure that `/home` unlocks, that `horizon home`
  starts and that one away device connects. Then stop the copy and start the
  VM of the home again. The timers and the jobs of the home also run on the
  copy, so keep this drill short.
- **Start drill.** Make disks from the newest snapshots and start a VM from
  them. Give the VM no external IP address, in a subnet with no route to the
  internet. This drill proves the quota, the machine type and the time of the
  disk copy. It does not prove the unlock or the start of Horizon.

Make each disk of a drill with a drill name:

```sh
gcloud compute disks create <drill-disk> --project=<project> --zone=<zone> \
  --source-snapshot=<snapshot> --type=<disk-type>
```

> **CAUTION:** DELETE ONLY THE VM AND THE DISKS WITH THE DRILL NAMES. The disks
> of the home hold the only current copy of the work.

After the drill, delete the drill VM and the drill disks. Then write the
measured time in the table of step 9.

[The home recovery procedure](https://github.com/peters/horizon/blob/main/docs/testing/procedures/home-recovery.md)
gives the full steps of each drill with the expected results. `REC-11` and
`REC-12` are the start drill. `REC-14` is the full drill as a takeover in
another zone, with the move back. The procedure also tests the unlock
partners, an update, the away devices and the access of the person (`REC-01`
to `REC-32`). Do its tests after the move, after each change to the unlock or
to the backups, and before a planned absence of the person.

After a full restore, run
[Check test accounts on the home](../SKILL.md#check-test-accounts-on-the-home)
on the recovered computer (`browser_provider_usage` for `horizon-web-tests`,
`test_capabilities` `{}` if App Automate is enabled, and — with permission —
one remote `browser_create` to `ready` and `browser_close`). If the secret
row versions or `horizon-web-tests` profile changed on restore, **Settings →
Home → Connections** shows **Needs access**; if the home's `sync.node_id`
changed or the grant was **Until restart**, it shows **Saved on home**,
**Setup found**, or **No account**. In each case, the owner must approve the
pair again in **Home → Connections** before agents can use it. Record the
explicit **Remote browser provider** and **App tests** result lines (and each
missing setup step) before handing the home back to the person.

## 11. Restart the home

A restart of the `horizon home` user service and a restart of the VM are
different events:

- **Service restart.** With `features.keep_agents_through_restart` on, each
  agent program continues in a scope of its own, and its panel attaches again.
  [The holder of a panel](https://github.com/peters/horizon/blob/main/docs/architecture/panel-holder.md)
  gives the rules and the limits.
- **VM restart.** Each program on the home ends, the agent programs too. After
  the start, Horizon opens the board again and each agent panel resumes its
  saved conversation. The agent then waits for input.

Before a planned restart of the VM:

1. Tell the person and each other agent session the time of the restart.
2. Let each session save its state: commit its work or write its notes.
3. Restart the VM, and make sure that `/home` unlocks (step 5).
4. Make sure that the user services run (step 5).
5. Tell each other agent session on the home that the restart occurred and
   that it must continue. The person or the agent that restarted the VM does
   this step. A resumed session does no work until it gets a message, for
   example `continue`.

## 12. Protect and remove away devices

An away device with **Full access** can type in each terminal of the home. Its
pairing, its SSH key and a Tang key on it are keys to the home.

Before a laptop gets one of these keys, make sure that its disk is encrypted:

- Linux: `lsblk -o NAME,TYPE,MOUNTPOINT` shows the root file system on a
  device of type `crypt`.
- macOS: `fdesetup status` prints `FileVault is On.`

If a device is lost or stolen, do these steps at once:

> **CAUTION:** THESE STEPS REMOVE THE ACCESS OF ONE DEVICE. Make sure that you
> name the lost device and not a device that the person uses.

1. Ask the person to remove the device on the **Machines** page of the
   Tailscale admin console. The device then has no network path to the home.
2. On the home, run `horizon home devices`, then `horizon home revoke <device>`.
3. Remove the public SSH key of the device from `/etc/ssh/authorized_keys/<user>`
   on the home. Remove it also from each other computer that trusts it.
4. Remove the tailnet address of the device from the host firewall of the home
   (step 4).
5. If the device was a Tang partner, remove it from the binding (step 5).
6. Rotate each credential that the device held.

A revoked device comes back only with a new pairing code from the home. The
home then pairs the same device ID again. Do not give a new code for a lost
device.

## 13. Agree on the recovery of access with the person

The snapshots keep the data. They do not help if the person cannot sign in,
start a restore or unlock the disk. A pairing gives access only while the home
runs: an away device cannot start a stopped VM or unlock `/home`. The agent
sessions on the home cannot help when the home is down, and the home holds no
cloud credential.

Do this step after the move, and again before a planned absence of the person.
Do not decide these items for the person. Show what you found, and ask.

### Find where each recovery item is

Examine each item, read-only, and write the result in a table for the person.
Write names of places only, never a value.

| Item | Necessary for | Examine |
|---|---|---|
| Sign-in to the cloud owner account (password, second factor, backup codes) | Start, stop and restore the VM | Which devices are signed in. Whether the person can sign in on a new device without the device that gives the second factor |
| Rescue computer: a computer that is not the home, with the cloud CLI, the restore steps and an SSH key that the home accepts | The restore, and the break-glass unlock | The CLI is installed and signed in. `ssh <home> true` works from it. Its disk is encrypted |
| Disk passphrase | The unlock when no pin answers, and each restored VM | The password manager holds it (`REC-03`). Whether a second copy exists that does not depend on the same device |
| Password manager | The passphrase and the other credentials | How the person gets it back on a new phone or computer, and whether that was tested |
| Unlock partners (Tang) | The unlock with no person present | Each partner answers (`REC-02`). Which partner travels with the person |
| LUKS header backup | The repair of a damaged header | Its date is after the last change of the bindings (step 5) |
| Snapshots | The data | The newest snapshot of each disk, and its region (step 9) |
| Tailnet admin access | The removal of a lost device, and a network path for a new device | Who can sign in to the admin console, and how. The key expiry date of each device of the person |

Usual faults:

- Only one device has the SSH key for the home, and it is the laptop that the
  person carries.
- No computer of the person is signed in to the cloud owner account. The
  sign-in then depends on a phone that can be lost with the laptop.
- The rescue computer has a tag in the tailnet. A tagged device is not in
  `autogroup:member`, so it needs its own grant to the SSH port of the home
  and its own rule in the host firewall of the home (step 4). Give it that
  port only.
- The passphrase is only in a password manager on one phone.
- A device on the list is one that the person no longer has.

### Ask the person to decide

- **Rescue computer.** Which computer restores the home? A computer that stays
  in one place and is always on is better than the laptop that travels. It
  then holds an SSH key for the home and a sign-in to the cloud account, so
  its disk must be encrypted and its screen must lock.
- **A rescue computer that is also a Tang partner.** A computer with an
  encrypted system disk does not answer Tang after a power loss until a person
  unlocks its disk. On macOS with FileVault, no service runs before that
  sign-in. Keep a second pin that needs no person (the TPM, a second partner),
  and make sure that the person can do the break-glass step from a phone.
- **Paper copy.** Does the person want the disk passphrase and the backup
  codes of the cloud account on paper? The person writes or prints them
  without an agent, and keeps the paper away from the devices (not in the
  laptop bag). Paper is the only copy that does not depend on a device or an
  account. Each person who finds the paper can use it.
- **Recovery of the phone account.** If the password manager or the second
  factor is on a phone, how does the person get them back on a new phone? A
  recovery contact or a recovery key of the phone account is the decision of
  the person. Ask the person to test the restore of the password manager on a
  second device one time.
- **Second factor of the cloud account.** Does the account have a second
  factor that is not the phone, for example a hardware key or backup codes?
- **Devices that stay on the list.** Ask the person about each paired device,
  each SSH key and each tailnet device that was not seen for some days. Remove
  an item only after the person names it.
- **Drill.** When will the person do `REC-15` (access while the home is down)
  and `REC-32` (lost device) on the devices that stay available?

### Examine each loss

For each row, tell the person which item gives access. If a row has no
answer, the person must know it before the loss occurs.

| Loss | The person must still have |
|---|---|
| The laptop | The rescue computer, or the phone with the password manager and a second computer |
| The phone | A sign-in to the cloud account that does not need the phone. A second copy of the passphrase |
| The laptop and the phone together (one bag) | The rescue computer with its sign-in, or the paper copy and the recovery of the accounts |
| The rescue computer | A second computer that can get the cloud CLI, an SSH key and the sign-in. Remove the keys of the lost computer (step 12) |
| The VM or its zone | The snapshots in another region, the quota there (step 10) and the passphrase |
| Each unlock partner is off | The passphrase and an SSH path for the break-glass step |

Record the decisions with generic words in the private notes of the home (the
place that holds the restore steps), not in a public repository. Write the
date. Do the examination again after each change of a device, an unlock
partner or an account.

## Troubleshooting

| Symptom | Cause | Check and fix |
|---|---|---|
| Each away device shows `Not reachable` for the home after a name change | The tailnet name of the home changed. Each device saved the old MagicDNS name. | Ask the person to give the home its old name in the Tailscale admin console and to lock it (step 3). The saved pairings then work again. As an alternative, pair each device again with a new code at the new name. |
| A new pairing code gives `This code does not work. Make a new code on the home.` | The code is older than 10 minutes, or a newer code replaced it. Or the device sent the code to another service, for example a separate `horizon-hub`. Or the home runs a Horizon version that refuses a device ID that it holds from an earlier pairing or a revoke. | Make one new code and use it at once. Use the MagicDNS name of the home and the port of `horizon home` (`8787` by default). A current home pairs a device ID that it holds again with a new code. If the home cannot be updated, restore the old name of the home so that the saved pairing works. |
| `HORIZON_HOME <path> is open to other users; make it private with chmod 700` | The copy kept the mode of the desktop folder. Older installations made it with mode `775`. | Run `chmod 700 ~/.horizon` on that computer. |
| A scheduled job on the home fails with `unauthorized` after a copy | A copied tool profile replaced the profile of the home. | Sign in again on the home, and exclude the profile from the copy (step 6). |
| Docker on the home cannot connect to its socket after a copy | A copied `DOCKER_HOST` or Docker context names the rootless socket of the desktop. | Remove the `DOCKER_HOST` line from the copied shell files and select the context of the home (step 6). |
| A job of the desktop runs on the home | An earlier run copied `.config/systemd/user`. | Disable the copied unit after you asked its owner (step 6). |
| `/home` stays locked after a restart | No pin answers: the Tang partner is off, PCR 7 changed, or the VM is new. | Use the break-glass step. Then repair the binding (step 5). |
| `/home` is mounted after a restart, but `systemctl --user is-active horizon-home.service` prints `inactive` and each device is offline | The user manager started before the mount and found no user units. | Run `systemctl --user daemon-reload` and `systemctl --user start default.target timers.target sockets.target paths.target`. Then add the system unit of step 5. |
| The unlock at start is slow | One binding for each partner, and a Tang partner in an earlier slot does not answer. | Put all partners in one `sss` binding (step 5). |
| `clevis luks unbind -f` does not return in an agent shell | `cryptsetup luksKillSlot -q` waits for a passphrase on standard input. | Pipe the key of a slot that stays into the command (step 5). |
| The home goes online and offline in the tailnet after a restore | The old VM and the restored VM run with one Tailscale identity. | Stop one of the two at once (step 10). |
| The disk copy of a restore fails with a quota error | The region has no quota for a second copy. | Delete an unused disk, or request quota (step 10). |

## Post-move checklist

The move is complete only when each item has a proof:

- [ ] **Name.** The tailnet name of the home is final and
  **Auto-generate from OS hostname** is clear (step 3).
- [ ] **Devices.** `horizon home devices` shows each away device, and each one
  was online after the move.
- [ ] **Unlock.** A real restart unlocked `/home` without help, and the old
  desktop is not a partner (step 5).
- [ ] **User services.** After that restart, `horizon-home.service` and the
  timers of the person were active with no manual step (step 5).
- [ ] **Passphrase and header.** The password manager holds the passphrase,
  and a private place holds the current LUKS header backup.
- [ ] **Snapshots.** The newest snapshot of each disk is younger than one
  interval, in another region (step 9).
- [ ] **Restore.** A restore drill ran, and its time is recorded (step 10).
- [ ] **Recovery matrix.** Each test of the home recovery procedure passed
  (step 10).
- [ ] **Recovery of access.** The person decided each item of step 13, and
  each row of its loss table has an answer.
- [ ] **Quota.** The restore region has the machine type and the disk quota.
- [ ] **Protection.** The project has a lien, and the VM has deletion
  protection.
- [ ] **Credentials.** Each tool on the home uses a credential of the home,
  and the signing key of the home is registered (step 6).
- [ ] **Web and app tests.** [Check both products on the destination](../SKILL.md#check-test-accounts-on-the-home).
  Write separate **Remote browser provider** and **App tests** result lines
  (*set up and verified* or *deliberately not set up*, or *access checked,
  session untested* / *blocked* with the missing setup step). Preserve
  unresolved session status.
- [ ] **Jobs.** Each scheduled job runs in one place only (step 7).
- [ ] **Sessions.** Each agent session got the message that the restart
  occurred and that it must continue (step 11).
- [ ] **Desktop.** The copy script is blocked on the desktop (step 7).
- [ ] **Agent updates.** `horizon-update-agents --status` shows each agent,
  one update ran with `ok`, and the timer shows its next run
  ([Keep the agent programs up to date](../SKILL.md#keep-the-agent-programs-up-to-date)).
- [ ] **OS updates.** The automatic security updates run each night with no
  automatic restart, and Livepatch is on or the person said no to it
  ([Keep the operating system up to date](../SKILL.md#keep-the-operating-system-up-to-date)).

## Safety summary

- Confirm every paid resource, quota request (it sends a contact e-mail),
  deletion and credential copy first.
- Never print a passphrase, Tailscale key, Horizon token or cloud credential.
- Keep the home unreachable from the internet: zero ingress rules, Tailscale
  only, host firewall for shared tailnets.
- Keep private identifiers (hostnames, tailnet names, IP addresses, account
  names) out of public issues, PRs and logs.
- Never run two homes with one Tailscale identity: stop the old VM before a
  restored or moved VM gets a network path.
- Add a new unlock partner and test it with a real restart before you remove
  an old one.
