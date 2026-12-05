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
7. **Use tailnet addresses.** With `--accept-dns=false`, MagicDNS names do not
   resolve on the home. Use the tailnet IP addresses in SSH configurations,
   tunnels and scripts that run there.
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

5. **Automatic unlock with Clevis and Tang.** Run `tang` on two or more of the
   person's own always-on machines, bound only to their Tailscale address
   (`ListenStream=<ts-ip>:7500` with `FreeBind=yes` in a `tangd.socket`
   drop-in), with an nftables rule that admits only the home's tailnet address
   to that port (allow `lo` too). Then bind:
   `clevis luks bind -y -d <disk> -k - sss '{"t":1,"pins":{"tang":[{"url":"http://<a>:7500"},{"url":"http://<b>:7500"}]}}'`
   with the passphrase on stdin, and enable `clevis-luks-askpass.path`
   (package `clevis-systemd`).
6. **Make Clevis wait for Tailscale.** Without this, the first Tang request
   leaves through the cloud default route before Tailscale has its routes, and
   hangs for about two minutes. Add a drop-in to `clevis-luks-askpass.service`
   with `After=tailscaled.service` and an `ExecStartPre=` loop that waits, at
   most 90 seconds, until one Tang URL answers `curl -fsS -m 2 <url>/adv`.
7. **Prove it with a reboot.** SSH must answer while `/home` is locked, and
   `/home` must mount without help within about half a minute.
8. **Break-glass.** If no Tang server is on, SSH in and answer the pending
   password prompt with `sudo systemd-tty-ask-password-agent`, using the
   passphrase from the password manager.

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
3. settings (`.gitconfig`, shell files, `.config`, `.local/bin`), and, only
   when the person chooses it, credentials (`.ssh`, `.gnupg`, cloud CLI
   folders). Moving the desktop means its credentials move with it; agree on
   which tokens to rotate afterwards,
4. `~/github` (or the person's code folder).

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
- `.config/systemd/user` holds the desktop's own user services. Disable the
  copied units on the home that must not run there, for example a relay that
  holds the Horizon port.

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
8. Pair the desktop, laptop, Mac and phone as away devices. Add each device's
   tailnet address to the home's host firewall first. Tagged devices (for
   example `tag:dev`) are outside `autogroup:member` and need a Tailscale ACL
   grant or an SSH tunnel; never edit ACLs unasked. The home can often reach a
   tagged device when the device cannot reach the home, so a reverse tunnel
   from the home works.
9. Update outbound allow lists with the home's static IP, and remove the
   desktop's address only after the person confirms. Find the credential that
   actually has access before you change a list: a CLI can read its secret
   from the OS key store while its settings file names an older account. Some
   services keep a separate API access list for each service account. Create
   a new secret for the home instead of copying the desktop's secret.
10. Move the desktop's scheduled jobs (database downloads, watchers) to the
   home, and stop them on the desktop when the person agrees.
11. Keep the desktop as a reserve until the person says the move is done.

## 8. Move the home to another region

For long travel, move the home nearer to the person once, not often:

1. Check that the target region has the same Confidential machine type (step 3).
2. Reserve a static IP in the new region and update outbound allow lists before
   the switch.
3. Stop the agents and Horizon on the home, then **stop the old VM**. Never run
   the old and the new VM at the same time: the boot disk holds the Tailscale
   node key (`/var/lib/tailscale`), so a running clone shares the node identity,
   and both VMs could unlock `/home` through Tang. A stopped VM also gives
   consistent snapshots.
4. Snapshot both disks of the stopped VM, create disks from the snapshots in the
   new zone, and create the VM there with the same settings. The LUKS header,
   Tang binding and Tailscale identity move with the disks. Add the new VM's
   tailnet address to the Tang servers' firewall if it changes.
5. Keep the stopped old VM for rollback. To roll back, stop or delete the new VM
   first, then start the old one.
6. Delete the old VM, disks, snapshots and IP only after the person confirms
   that the new home works.

## Safety summary

- Confirm every paid resource, quota request (it sends a contact e-mail),
  deletion and credential copy first.
- Never print a passphrase, Tailscale key, Horizon token or cloud credential.
- Keep the home unreachable from the internet: zero ingress rules, Tailscale
  only, host firewall for shared tailnets.
- Keep private identifiers (hostnames, tailnet names, IP addresses, account
  names) out of public issues, PRs and logs.
