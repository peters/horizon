# ADR: Recovery of a self-hosted home and its verification

- **Status:** Accepted (2026-12-05)
- **Scope:** A cloud home that the `horizon-sync` skill sets up: its disks, its
  unlock, its updates and its recovery tests. This ADR changes no Horizon
  source code.
- **Verification:** [the home recovery procedure](../testing/procedures/home-recovery.md)
  (`REC-01` to `REC-32`)

## Context

A person can move the home from a desktop to a cloud home with
[the move-home reference](../../assets/plugins/claude-code/skills/horizon-sync/references/move-home.md)
of the `horizon-sync` skill. The desktop is then off, or it is an away device.
The cloud home is the one computer that holds the live work:

- the agent sessions and their programs,
- the agent memory and the history,
- the checkouts, also the work that is not in a Git remote,
- the Horizon state and the pairings of the away devices.

An away device shows the board of the home and holds no copy of the work
([the Device Sync ADR](device-sync.md)). When the home is down, the work stops
on each device.

These properties of the cloud home limit the design:

- LUKS encrypts the disk with `/home`. The provider must not hold a key that
  opens it.
- The home holds no cloud credential. No program on the home can make or
  delete a VM, a disk or a snapshot.
- The home has one Tailscale identity. Each pairing holds its tailnet name.
- The operator can be away for weeks with only a laptop or a phone.

A recovery design that no one tests fails when the operator needs it. The
quota is too small, the unlock partner is off, or the operator cannot start
the restore. Thus the tests are a part of the decision.

## Decision

### 1. One home and no standby

One VM is the home. No second VM runs, and no second VM waits. After a loss,
the operator makes a new VM from snapshots. The new VM gets the disks, the
Tailscale identity and the tailnet name of the home, so each pairing stays
correct.

### 2. Scheduled disk snapshots in another region

A snapshot schedule of the provider makes a snapshot of the boot disk and of
the data disk at a fixed interval. The provider stores the snapshots in
another region than the home. The owner account makes the schedule from a
computer of the operator, so no program on the home can delete a snapshot. A
lien on the project and deletion protection on the VM prevent a deletion by
accident. Step 9 of the move-home reference gives the commands.

### 3. A restore script outside the home

The operator keeps one restore script. It makes disks from the newest
snapshots and a VM with the settings of the home, in a zone that the operator
selects. The script and its inputs stay in a private place outside the home,
because the operator needs them when the home is down. The script is not in
this repository: it holds private names.

A person starts the restore. No program starts it. The operator starts it
from a device that the operator carries, or from the browser shell of the
provider. The old VM must be off before the restored VM gets a network path.

### 4. Three ways to unlock the disk

One Clevis `sss` binding with the threshold 1 holds the TPM pin and each Tang
partner. One unlock partner that answers is enough.

| Way | Use | Limit |
|---|---|---|
| TPM pin | A restart of the same VM, with no partner and no person | It does not unlock a new VM. It does not keep out the provider. |
| Tang partner on an always-on computer of the operator | A new VM after a restore or a region move | The home must reach one partner. The partner must start with no person. |
| Disk passphrase in a password manager of the operator | Break-glass, when no unlock partner answers | A person must type it. |

Step 5 of the move-home reference gives the setup and the rules for a change.

### 5. Updates from main builds, with no build on the home

CI builds the Linux x64 release asset for each commit of `main` that has
release inputs, and keeps it for 7 days
([the release flow](../release-flow.md#main-builds-for-a-self-hosted-home)).
The home installs this main build. The home keeps the executable that it
replaces, so a rollback needs no download.

### 6. Operating system updates from the distribution, with no automatic restart

The operating system of the home installs its security updates each night
with its own tools: `unattended-upgrades` on Ubuntu and Debian, and the
automatic security responses on macOS. On Ubuntu LTS, the operator can add
Ubuntu Pro with Livepatch. Livepatch applies the fixes for high and critical
kernel vulnerabilities while the home runs. The operator attaches the
subscription with the short code of `pro attach` on their own device, so the
agent gets no account credential. The `horizon-sync` skill gives the steps.

The reason: the tools of the distribution already do this work. A Horizon
script or timer for it would be more code to keep correct, and it would not
make the home safer.

The home never restarts automatically, because a restart ends each agent
program on the home. When an update needs a restart, the agent tells the
operator and proposes a time when the operator can help. The restart is then
`REC-01` and `REC-06`.

The limits: Livepatch does not cover each kernel fix, and it does not
replace a restart for a new kernel, the C library or `dbus`. A home without
Ubuntu Pro gets these fixes only at the next restart.

### 7. A recovery matrix that must pass

The procedure has one test for each event that the design must survive:

| ID | Test | What the test proves |
|---|---|---|
| `REC-01` | Restart of the same VM | The disk unlocks, and the user services start with no person. |
| `REC-02` | Each unlock partner alone | The TPM pin and each Tang partner give a key, and no Tang key changed. |
| `REC-03` | Disk passphrase | The value in the password manager opens the disk. The test does not show the value. |
| `REC-04` | Restart of a Tang partner | A partner comes back with no person, and the home needs no partner while it runs. |
| `REC-05` | Power loss of a Tang partner | A partner comes back with no person after a power-off with no clean stop. |
| `REC-06` | Agent sessions after a restart | Each agent session resumes and continues after one message. |
| `REC-10` | Snapshot schedule | The snapshots have the interval, the retention and the region of the decision, and they are current. |
| `REC-11` | Start drill in another zone | The disks and the VM start from the newest snapshots, with no network path. The test gives the restore time. |
| `REC-12` | Start drill in another region | The same, when the region of the home is lost. |
| `REC-13` | Machine type and quota | Each restore region has the machine type and the quota. |
| `REC-14` | Takeover in another zone or region, and the move back | A restored VM becomes the home: a Tang partner unlocks it, the away devices connect, and no work is lost. |
| `REC-15` | Access of the operator | The operator can start a restore and unlock the disk while the home is down. |
| `REC-20` | Update from a main build | With `features.keep_agents_through_restart` on, an update ends no agent program. |
| `REC-21` | Rollback | The executable before the update comes back with no download. |
| `REC-22` | Automatic security updates | The operating system installs its security updates each night with no restart, Livepatch is on where the operator chose it, and a waiting restart is reported. |
| `REC-30` | New pairing of a known away device | A device ID that the home holds pairs again with a new pairing code (`SYNC-68`). |
| `REC-31` | Two homes | An away device with two homes keeps its work on one home while the other home is down. |
| `REC-32` | Steps for a lost away device | The operator can remove one device at once, and the other devices keep their access. |

The IDs are the IDs of [the tracking epic](https://github.com/peters/horizon/issues/2224).
They have gaps, so that each group can get more tests.

The matrix must pass at these times:

- after the setup of a cloud home,
- after a change to the unlock or to the backups,
- before a planned absence of the operator (the subset in the procedure).

An agent does the tests with the `horizon-sync` skill. The operator agrees to
each restart, each stop of the home and each paid step first.

## Verification

[The home recovery procedure](../testing/procedures/home-recovery.md) gives
the steps and the expected result of each row of the recovery matrix.

- **Unlock and restart (decision 4).** `REC-01` to `REC-06`. Normal
  case: the disk unlocks and the user services start with no person.
  Boundary case: with only one unlock partner on, the disk still unlocks
  (`REC-02`), and with no partner the disk passphrase opens it (`REC-03`).
- **Backups and restore (decisions 2 and 3).** `REC-10` to `REC-15`. Normal
  case: the newest snapshots are younger than one interval. Boundary case:
  a VM starts from them in another zone and in another region.
- **Updates from main builds (decision 5).** `REC-20` and `REC-21`. Normal
  case: an update ends no agent program. Boundary case: the rollback brings
  back the old executable with no download.
- **Operating system updates (decision 6).** `REC-22`, on the home, with no
  restart. Normal case: the update timers are `enabled`,
  `APT::Periodic::Unattended-Upgrade` is `"1"`, the log shows a run of the
  last 24 hours with no error, and Livepatch shows `supported` where the
  operator chose Ubuntu Pro. Boundary case: `Unattended-Upgrade::Automatic-Reboot`
  is not `"true"`, and a `/var/run/reboot-required` file that is older than 7
  days and that the operator did not hear about fails the task.
- **One home and the away devices (decision 1).** `REC-30` to `REC-32`, with `SYNC-68` for the new pairing.

## Alternatives that this decision does not use now

| Alternative | What it gives | Why not now |
|---|---|---|
| A warm standby with asynchronous disk replication | A loss of seconds of work, not of one interval. No disk copy in the restore. | Cost: a second set of disks, the replication, and a second VM. Complexity: the standby holds the Tailscale identity of the home, so each failover needs a sure stop of the old VM. The gain is small: the agent programs end in the two designs, and the disk copy of a restore takes minutes. |
| A cloud key service as the unlock partner | An unlock in each region, with no computer of the operator | The provider can unlock the disk, and so can each identity with rights on the key. The provider then holds a key that opens `/home`. |
| Automatic failover | A restore with no person | It needs a monitor that decides that the home is lost, and a credential that can make a VM. A wrong decision starts a second home with the same identity: two homes then unlock the disk and continue the same agent sessions. A loss is rare, so a person decides. |
| A build on the home | An update from each commit, with no CI artifact | CPU on the home: a build takes the CPU and the memory of the agent sessions for minutes. It also needs the toolchain and the build output on the disk. CI already builds the same asset. |

Examine this decision again when a measured restore time or the snapshot
interval is too long for the operator.

## Consequences

- The operator pays for the snapshots and for each drill. A drill and a
  takeover need a time that the operator agreed to.
- Each restart of the VM ends each program on the home. An agent session
  resumes its saved conversation and then waits for a message
  ([the holder of a panel](panel-holder.md) gives the rules for a service
  restart).
- A new VM unlocks only through a Tang partner or with the disk passphrase.
  One Tang partner or more must be on at all times.
- A second home is a second place for work, and it is not a standby. An away
  device connects to one saved home at a time. When that home stops, the
  device does not change to another home: a person selects the other home in
  **Device Sync**. No command on the away device lists, selects or removes a
  saved home.
- A security update that needs a restart waits for the operator. In that
  time the home runs the old kernel, with only the Livepatch fixes.
- The home depends on CI for updates. A main build stays for 7 days, and a
  commit that changes only documentation has no main build.
- A change to the unlock, to the backups or to the zone of the home makes the
  earlier test results old. The matrix must pass again.

The table gives the RPO and the RTO of each event. The times are examples
from one cloud home with a 2 TB data disk and a snapshot interval of one hour.
Each operator replaces them with the times of a run of the procedure.

| Event | RPO | RTO | Test |
|---|---|---|---|
| The home service restarts, or an update installs | None | Seconds. With `features.keep_agents_through_restart` on, one update took 12 seconds, and no agent session ended. With the setting off, each agent session then needs one message. In one run, an away device connected again about 1 second after the restart. | `REC-20`, `REC-21` |
| The VM restarts | None on the disk. Each program ends. | About one minute. In one run, the TPM pin unlocked the disk in 2 seconds, and the user services were active after 25 seconds. Then each agent session needs one message. | `REC-01`, `REC-06` |
| An unlock partner is off | None | None while one other unlock partner answers. If no partner answers, the time until a person types the disk passphrase. | `REC-02` to `REC-05` |
| The VM, a disk or the zone is lost | The work after the newest complete snapshot: about one snapshot interval | The time until the operator starts the restore, then the restore time. In one start drill, the login prompt showed about 10 minutes after the command. The boot disk copy took 51 seconds, and the data disk copy took 8 minutes. The unlock and the start of the user services follow. | `REC-10`, `REC-11`, `REC-14` |
| The region is lost | The same | The same, if a second region has the machine type and the quota. In one start drill in another region, the VM ran 4 minutes 43 seconds after the command. | `REC-12`, `REC-13`, `REC-14` |
| An away device is lost | None | Minutes, until the home revokes the device. In one run, a revoke reached the away device in about 6 seconds. | `REC-32` |
| The cloud project or the cloud account is lost | All work that is not in a Git remote | This design does not cover the event | None |

## What this decision does not guarantee

- **The loss of the cloud account or of the project.** The snapshots are in
  the same project as the home. Only the work in a Git remote survives.
- **Work that is not in a Git remote.** It survives a loss of a disk or of a
  zone only to the newest complete snapshot.
- **Programs and memory.** A restore gives the disk at one moment, as after a
  power loss. A database on the home needs its own dump for a clean copy.
- **Capacity at the time of a loss.** A machine type in a list is not a VM
  that starts. A start drill proves the capacity only for its own time.
- **Protection from the provider.** The TPM pin does not keep out the provider
  or an owner of the cloud account, who can start the VM from another boot
  disk. The Tang partners and the disk passphrase protect a disk that is not
  on its VM.
- **Tailscale.** The away devices, the Tang partners and SSH need the tailnet.
  This design has no second network path to the home.

## References

- [The home recovery procedure](../testing/procedures/home-recovery.md)
- [The move-home reference](../../assets/plugins/claude-code/skills/horizon-sync/references/move-home.md),
  steps 5, 8, 9, 10 and 11
- [The release flow](../release-flow.md#main-builds-for-a-self-hosted-home)
- [The Device Sync ADR](device-sync.md) and
  [the sync contract](sync-contract.md) (`SYNC-49`, `SYNC-68`)
- [The holder of a panel](panel-holder.md)
