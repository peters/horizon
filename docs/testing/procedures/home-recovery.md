---
procedure: home-recovery
feature: Recovery of a cloud home (restart, unlock, restore, update, away devices)
platforms: [linux]
cost: rents compute
destructive: yes
secrets: disk passphrase (reference HOME_LUKS_PASSPHRASE in the password manager), pairing codes
owner: peters
---

# Home recovery test procedure

## 1. Purpose

This procedure proves that a cloud home comes back after each event of
[the home recovery ADR](../../architecture/home-recovery.md):

- a restart,
- an unlock partner that is off,
- a lost disk or a lost zone,
- a bad update,
- a lost away device.

It also gives the measured times for the RPO and RTO table of the operator.

## 2. Applicability

- Candidate: `REC-20` tests a main build. The other tasks test the
  installation of the home, not a candidate.
- Platforms: a cloud home on Linux from
  [the move-home reference](../../../assets/plugins/claude-code/skills/horizon-sync/references/move-home.md).
  It has a LUKS `/home`, one Clevis `sss` binding and disk snapshots.
- Lanes: the commands are for Google Cloud. For another provider, use the
  commands of that provider that do the same work.
- This procedure does not test these items:
  - The sync contract. Use [the sync contract procedure](sync-contract.md).
  - The move of a desktop home to a cloud home.
  - The loss of the cloud project or of the cloud account. The design does
    not cover that event.
  - The restore of a database from its own dump.

## 3. Safety

> **CAUTION:** ASK THE OPERATOR BEFORE EACH RESTART AND EACH STOP OF THE HOME.
> Each program on the home ends, and the work stops on each away device.

> **CAUTION:** NEVER RUN TWO HOMES WITH ONE TAILSCALE IDENTITY. A restored VM
> has the identity and the Horizon state of the home. Stop the old VM before a
> restored VM gets a network path.

> **CAUTION:** DELETE ONLY THE RESOURCES THAT THE RESOURCE LEDGER OF THIS RUN
> RECORDS. The disks of the home hold the only current copy of the work.

> **CAUTION:** DO NOT WRITE THE DISK PASSPHRASE, A PAIRING CODE OR A TOKEN IN A
> CONVERSATION, A FILE OR A LOG. Each of them opens the home.

> **CAUTION:** DISKS, SNAPSHOTS AND VIRTUAL MACHINES COST MONEY. Tell the
> operator the price that the provider shows, and wait for the answer.

Tell each agent session on the home before a task that stops the home. Tell
each session again after the task.

Keep these private names out of each public text:

- host names and tailnet names,
- IP addresses and project IDs,
- user names and local paths.

## 4. Equipment and preconditions

- A cloud home with these items from the move-home reference:
  - an encrypted `/home` with one Clevis `sss` binding (step 5),
  - a snapshot schedule on the boot disk and on the data disk (step 9),
  - the system unit that starts the user services after the unlock (step 5).
- A computer of the operator with `gcloud` and the owner account of the cloud
  project. The home holds no cloud credential.
- SSH to the home on the tailnet, with `sudo`.
- The password manager of the operator and its run wrapper. The examples use
  Nodkey and the reference `HOME_LUKS_PASSPHRASE`. Do not write the value.
- One away device with **Full access** that the operator can touch.
- For `REC-14`: a subnet of the network of the home in `<restore-region>`,
  with no ingress rule.
- For `REC-20`: `gh` on the home with read access to `peters/horizon`.
- For `REC-31`: a second home on another computer of the operator, with its
  own tailnet name. A copy of the first home is not a second home.
- The restore script of the operator, in its private place outside the home.

These names apply in the steps:

| Name | Value |
|---|---|
| `<home>` | The SSH name of the home on the tailnet. |
| `<home-name>` | The MagicDNS name of the home. |
| `<project>` | The cloud project of the home. |
| `<vm>`, `<zone>`, `<region>` | The VM of the home, its zone and its region. |
| `<boot-disk>`, `<data-disk>` | The two cloud disks of the home. |
| `<restore-zone>`, `<restore-region>` | The zone and the region of a restore. They can be the zone and the region of the home, or other ones. |
| `<other-region>` | The storage region of the snapshots. It is not the region of the disks. |
| `<policy>` | The snapshot schedule of the disks of the home. |
| `<machine-type>`, `<disk-type>` | The machine type of the VM and the type of its disks. |
| `<disk>` | The LUKS device of the data disk on the home. |
| `<slot>` | The key slot of the Clevis binding. |
| `<pass-slot>` | The key slot of the disk passphrase. |
| `<drill>` | A name prefix for the resources of this run, for example `drill-<date>`. |
| `<run>` | A private folder of this run on the computer of the operator. It is not in a repository. |
| `<exe>` | The path of the Horizon executable of the home. |

## 5. Setup

1. Agree with the operator on the tasks of this run.

   Result: The operator gave a time for each task that stops the home, and
   accepted the cost of each paid task.

2. On the computer of the operator, make the run folder.

   ```sh
   mkdir -m 700 <run>
   ```

   Result: Only the operator can read `<run>`.

3. Start the resource ledger `<run>/ledger.md`.

   Result: The file exists. Each later step that makes a cloud resource adds
   one line with the name of the resource.

4. On the home, find the LUKS device.

   ```sh
   sudo blkid -t TYPE=crypto_LUKS -o device
   ```

   Result: The command prints one device. This device is `<disk>`.

5. On the home, list the Clevis bindings.

   ```sh
   sudo clevis luks list -d <disk>
   ```

   Result: The command prints one line. It starts with `<slot>: sss`, and it
   shows the threshold `"t":1`, the `tpm2` pin and each Tang partner. The line
   holds private addresses: keep it in `<run>`.

6. Tell each agent session on the home the tasks and their times.

   Result: Each session knows when the home stops.

## 6. Tasks

### The recovery matrix

| ID | Task | Stops the home | Cost |
|---|---|---|---|
| | **Unlock and restart** | | |
| `REC-01` | Restart of the same VM | Yes, about one minute | None |
| `REC-02` | Each unlock partner alone | No | None |
| `REC-03` | Disk passphrase | No | None |
| `REC-04` | Restart of a Tang partner | No | None |
| `REC-05` | Power loss of a Tang partner | No | None |
| `REC-06` | Agent sessions after a restart | With `REC-01` | None |
| | **Backup and restore** | | |
| `REC-10` | Snapshot schedule | No | None |
| `REC-11` | Start drill in another zone | No | Disks and one VM for a short time |
| `REC-12` | Start drill in another region | No | Disks and one VM for a short time |
| `REC-13` | Machine type and quota in each restore region | No | None |
| `REC-14` | Takeover in another zone or region, and the move back | Yes, two times | Disks, snapshots and one VM |
| `REC-15` | Access of the operator | No | None |
| | **Update** | | |
| `REC-20` | Update from a main build | The home service only, for seconds | None |
| `REC-21` | Rollback to the executable before the update | The home service only, for seconds | None |
| `REC-22` | Automatic security updates | No | None |
| | **Away devices** | | |
| `REC-30` | New pairing of a known away device | No | None |
| `REC-31` | Two homes | Only the second home | None |
| `REC-32` | Steps for a lost away device | No | None |

The IDs have gaps, so that each group can get more tasks. Do each task after
the setup of a cloud home. After a change, do these tasks again:

| Change | Items of the change | Tasks |
|---|---|---|
| unlock change | The Clevis binding, a Tang partner, the disk passphrase, the firmware, the Secure Boot keys | `REC-01` to `REC-06` |
| backup change | The snapshot schedule, a disk, the machine type, the zone, the cloud project | `REC-10` to `REC-13`, `REC-15` |
| A new zone, a new machine type or a new Tang partner | | `REC-14` too |
| An operating system update that needs a restart | `/var/run/reboot-required` exists | `REC-01`, `REC-06`, `REC-22` |
| A Horizon update that changes the pairing | | `REC-30` |
| An away device joins or leaves | | `REC-32` |
| A second home | | `REC-31` |

### The tests before a planned absence

Before the operator leaves, each task must have a pass result that is newer
than the last unlock change and the last backup change.

In the week before the operator leaves, do these tasks again:

- `REC-01`, `REC-02`, `REC-03` and `REC-06`,
- `REC-10`, `REC-13`, and `REC-11` or `REC-12`,
- `REC-15`, on the devices that the operator takes along,
- `REC-32`,
- `REC-22`, and if it shows a waiting restart, do the restart before the
  operator leaves (`REC-01` and `REC-06`),
- `REC-20` and `REC-21`, if the home must get an update in the absence.

### 6.1 REC-01: Restart of the same VM

> **CAUTION:** THIS TASK RESTARTS THE HOME. Each program on the home ends. Do
> it only at the time that the operator gave.

1. Tell each agent session on the home that the restart starts now.

   Result: Each session saved its state: it committed its work or wrote its
   notes.

2. On the home, record the state before the restart.

   ```sh
   systemctl --user is-active horizon-home.service
   horizon home devices
   ```

   Result: The service is `active`, and you have the list of the away
   devices. Record also the count of open agent panels that the home board
   shows on an away device.

3. On the home, restart the VM. The command prints the time first.

   ```sh
   date -u +%T; sudo systemctl reboot
   ```

   Result: The SSH session ends.

4. From an away device, open SSH to the home in a loop.

   ```sh
   until ssh -o ConnectTimeout=3 <home> 'date -u +%T; mountpoint /home'; do sleep 2; done
   ```

   Result: SSH answers while `/home` is locked or after the unlock. In less
   than one minute, the loop prints `/home is a mountpoint` and stops. No
   person typed a passphrase.

5. On the home, read the time of the unlock.

   ```sh
   sudo journalctl -b -o short-monotonic --no-pager -u clevis-luks-askpass.service -u 'systemd-cryptsetup@*.service'
   ```

   Result: The lines show the start of the unlock and the open disk. Record
   the seconds between them.

6. In a new SSH session, examine the user services.

   ```sh
   systemctl --user is-active horizon-home.service
   systemctl --user list-timers --no-legend | wc -l
   ```

   Result: The first command prints `active`. The timers of the operator are
   in the list. You did no manual step. Record the seconds after step 3.

7. On the away device, send a probe to the home.

   ```sh
   curl -fsS --max-time 3 "http://<home-name>:8787/sync/probe"
   ```

   Result: The answer is JSON with `"horizon_sync_probe":1`.

8. Do `REC-06` now.

   Result: Each agent session continues its work.

Evidence:

- the time until SSH answers, the time of the unlock and the time until the
  user services are active,
- the count of away devices that connected again.

In one run, the TPM pin unlocked the disk in 2 seconds. The user services
were active 25 seconds after the start.

### 6.2 REC-02: Each unlock partner alone

1. On the home, test the TPM pin.

   ```sh
   echo ok | sudo clevis encrypt tpm2 '{"pcr_bank":"sha256","pcr_ids":"7"}' | sudo clevis decrypt
   ```

   Result: The command prints `ok`.

2. On the home, test one Tang partner.

   ```sh
   echo ok | clevis encrypt tang '{"url":"http://<partner>:7500"}' -y | clevis decrypt
   ```

   Result: The command prints `ok`.

3. Do step 2 again for each other Tang partner of the binding.

   Result: Each partner prints `ok`.

4. On the home, compare the keys of the binding with the keys that each Tang
   partner shows now.

   ```sh
   sudo clevis luks report -q -d <disk> -s <slot>; echo "exit $?"
   ```

   Result: The output is `exit 0`, with no line about a rotated key.

5. On the home, make sure that the binding gives a key that opens the disk.

   ```sh
   sudo clevis luks pass -d <disk> -s <slot> | sudo cryptsetup open --test-passphrase --key-file=- <disk>; echo "exit $?"
   ```

   Result: The output is `exit 0`. The command shows no key.

Steps 1 to 3 prove that each unlock partner answers. On the VM of the home,
the TPM pin always answers. Thus step 5 does not prove a Tang partner on the
binding. `REC-14` proves that: a new VM has no TPM pin that works.

Evidence: the result of each partner, with a generic name for each partner
(for example `partner-1`).

### 6.3 REC-03: Disk passphrase

> **CAUTION:** THIS TASK USES THE DISK PASSPHRASE. Give it only through the
> run wrapper of the password manager. Do not print it, and do not type it in
> a conversation.

1. On the home, find the key slot of the disk passphrase.

   ```sh
   sudo cryptsetup luksDump <disk> | grep -E '^ +[0-9]+: luks2'
   ```

   Result: The command lists the key slots. The slot that is not `<slot>` is
   `<pass-slot>`. After the setup of the move-home reference, it is `0`.

2. On the computer of the operator, test the passphrase from the password
   manager.

   ```sh
   nodkey run --secret HOME_LUKS_PASSPHRASE --reason "Test the disk passphrase of the home" -- \
     sh -c 'printf %s "$HOME_LUKS_PASSPHRASE" | ssh <home> sudo cryptsetup open --test-passphrase --key-slot <pass-slot> --key-file=- <disk>; echo "exit $?"'
   ```

   Result: The operator approves the request. The output is `exit 0`, and it
   does not show the passphrase. The command does not open or change the disk.

3. Send a wrong value with the same command form.

   ```sh
   printf %s wrong-value | ssh <home> sudo cryptsetup open --test-passphrase --key-slot <pass-slot> --key-file=- <disk>; echo "exit $?"
   ```

   Result: The output is `No key available with this passphrase.` and
   `exit 2`. Thus the test of step 2 can fail.

4. Ask the operator where the current LUKS header backup is.

   Result: The operator names a private place outside the home. The backup is
   newer than the last unlock change.

`--key-file=-` reads the standard input to its end, also a line end. Thus
`printf %s` must give the value, as in the setup of the disk.

Evidence: the two exit codes and the date. Never the value.

### 6.4 REC-04: Restart of a Tang partner

> **CAUTION:** THIS TASK RESTARTS A COMPUTER OF THE OPERATOR. Ask the operator
> first. Restart one Tang partner at a time, and only after `REC-02` passed.

1. Ask the operator to restart one Tang partner.

   Result: The partner goes off. The home continues to run: a home that runs
   needs no unlock partner.

2. If the partner is still off, do step 5 of `REC-02` on the home.

   Result: The output is `exit 0`. The binding gives a key while one partner
   is off.

3. Wait until the partner is on, with no login of a person on the partner.

   Result: The partner started with no person.

4. On the home, do step 2 of `REC-02` for this partner.

   Result: The command prints `ok`. If the partner needs a person after a
   start, for example to unlock its own disk, the command fails. Record this
   limit of the partner.

5. On the home, do step 4 of `REC-02`.

   Result: The output is `exit 0`. The restart did not change the keys of the
   partner.

6. Do steps 1 to 5 again for each other Tang partner.

   Result: One Tang partner or more answers after its restart with no person.

Evidence: for each partner, the result and the need for a person at its start.

### 6.5 REC-05: Power loss of a Tang partner

> **CAUTION:** THIS TASK CUTS THE POWER OF A COMPUTER OF THE OPERATOR. Work on
> that computer that is not saved is lost. Let the operator do the power-off,
> on one Tang partner at a time.

1. Ask the operator to force the power off on one Tang partner.

   Result: The partner goes off with no clean stop. The home continues to
   run.

2. Ask the operator to start the partner again, with no login.

   Result: The partner starts with no person.

3. Do steps 4 and 5 of `REC-04` for this partner.

   Result: The partner answers, and its keys did not change. If the partner
   needs a person after a power loss, record this limit of the partner.

A real power loss is the event in which the home and a partner can go off at
the same time. Thus one Tang partner or more must pass this task.

Evidence: for each partner, the result and the need for a person at its start.

### 6.6 REC-06: Agent sessions after a restart

Do this task at once after `REC-01`. A restart of the VM ends each agent
program, so each agent session starts from its saved conversation.

1. On an away device, open the home board in Horizon.

   Result: The board shows each workspace. No new pairing code was necessary.

2. Examine each agent panel.

   Result: Each agent panel shows its saved conversation and waits for input.
   Record each panel that does not show its conversation.

3. Send each agent session the message that the restart occurred and that it
   must continue.

   Result: Each session continues its work from its saved state.

4. Compare the count of agent sessions that continued with the count of
   agent panels of step 2 of `REC-01`.

   Result: The two counts are equal. No session is lost.

Evidence: the count of agent sessions before the restart, the count that
resumed, and the count that continued after the message.

In one run, each session resumed and then did no work until it got a message.

### 6.7 REC-10: Snapshot schedule

Do this task on the computer of the operator. It changes nothing.

1. Read the snapshot schedule.

   ```sh
   gcloud compute resource-policies describe <policy> --project=<project> --region=<region>
   ```

   Result: The output shows the interval (for example `hoursInCycle: 1`), the
   retention (`maxRetentionDays`) and the storage location. The storage
   location is `<other-region>`.

2. Make sure that each disk of the home has the schedule.

   ```sh
   gcloud compute disks describe <boot-disk> --project=<project> --zone=<zone> --format='value(resourcePolicies)'
   gcloud compute disks describe <data-disk> --project=<project> --zone=<zone> --format='value(resourcePolicies)'
   ```

   Result: Each command prints the schedule.

3. List the newest snapshots.

   ```sh
   gcloud compute snapshots list --project=<project> --sort-by=~creationTimestamp --limit=6 \
     --format='table(name,sourceDisk.basename(),status,creationTimestamp,storageLocations.list(),diskSizeGb)'
   ```

   Result: The newest snapshot of `<boot-disk>` and of `<data-disk>` has the
   status `READY`. Each is younger than one snapshot interval, and its
   location is `<other-region>`.

4. Make sure that the project has a lien and that the VM has deletion
   protection.

   ```sh
   gcloud alpha resource-manager liens list --project=<project>
   gcloud compute instances describe <vm> --project=<project> --zone=<zone> --format='value(deletionProtection)'
   ```

   Result: The first command lists one lien with the restriction
   `resourcemanager.projects.delete`. The second command prints `True`.

Evidence: the interval, the retention, the age of the newest snapshot of each
disk, and the storage location as a generic name.

In one run, the interval was one hour, the retention was 7 days, and the
snapshots were in another region.

### 6.8 REC-11: Start drill in another zone

> **CAUTION:** THIS TASK RENTS DISKS AND ONE VM. Tell the operator the price,
> and wait for the answer.

> **CAUTION:** GIVE THE DRILL VM NO NETWORK PATH. It has the Tailscale identity
> of the home. With a path, two homes run with one identity.

Do this task on the computer of the operator, or in the place of `REC-15`.
The home continues to run. `<restore-zone>` is a zone of the home region that
is not the zone of the home. Do `REC-10` and `REC-13` first.

1. Make a network for the drill with no route to the internet.

   ```sh
   gcloud compute networks create <drill>-net --project=<project> --subnet-mode=custom
   gcloud compute networks subnets create <drill>-subnet --project=<project> \
     --network=<drill>-net --region=<restore-region> --range=10.200.0.0/29
   gcloud compute firewall-rules create <drill>-deny-egress --project=<project> \
     --network=<drill>-net --direction=EGRESS --action=DENY --rules=all \
     --destination-ranges=0.0.0.0/0 --priority=0
   ```

   Result: The network has one subnet, no ingress rule, no NAT and one rule
   that denies all egress. The ledger has the three names.

2. Make the two disks from the newest snapshots. The first command prints the
   start time.

   ```sh
   date -u +%T
   time gcloud compute disks create <drill>-boot --project=<project> --zone=<restore-zone> \
     --source-snapshot=<boot-snapshot> --type=<disk-type>
   time gcloud compute disks create <drill>-data --project=<project> --zone=<restore-zone> \
     --source-snapshot=<data-snapshot> --type=<disk-type>
   ```

   Result: The two disks are `READY`. Record the time of each copy. The
   ledger has the two names.

3. Make the drill VM with the machine settings of the home and no external
   address. The command shows the settings of the move-home reference.

   ```sh
   gcloud compute instances create <drill>-vm --project=<project> --zone=<restore-zone> \
     --machine-type=<machine-type> --min-cpu-platform="AMD Milan" \
     --confidential-compute-type=SEV --maintenance-policy=MIGRATE \
     --shielded-secure-boot --shielded-vtpm --shielded-integrity-monitoring \
     --disk=name=<drill>-boot,boot=yes,auto-delete=no \
     --disk=name=<drill>-data,auto-delete=no \
     --network-interface=subnet=<drill>-subnet,no-address \
     --no-service-account --no-scopes \
     --metadata=block-project-ssh-keys=TRUE,enable-oslogin=FALSE,serial-port-enable=FALSE
   ```

   Result: The VM starts. The ledger has its name.

4. Make sure that the drill VM has no external address.

   ```sh
   gcloud compute instances describe <drill>-vm --project=<project> --zone=<restore-zone> \
     --format='value(networkInterfaces[].accessConfigs[].natIP)'
   ```

   Result: The command prints nothing.

5. Read the serial output until the login prompt shows.

   ```sh
   gcloud compute instances get-serial-port-output <drill>-vm --project=<project> --zone=<restore-zone> | tail -n 20
   date -u +%T
   ```

   Result: The output has a line that ends with `login:`. Record the time
   after step 2. `/home` stays locked: the VM reaches no Tang partner, and its
   TPM is new.

6. On an away device, make sure that the home did not change.

   Result: The home board works as before. The home did not go offline in the
   tailnet.

7. Do the cleanup of this task in section 8.

   Result: The drill resources are gone.

This drill proves the snapshots, the quota, the machine type, the capacity
and the time of the disk copy. It does not prove the unlock or the start of
Horizon. `REC-14` proves them.

Evidence: the time of each disk copy and the time from step 2 to the login
prompt.

In one run, the copy of a boot disk took 51 seconds, and the copy of a 2 TB
data disk took 8 minutes. The login prompt showed about 10 minutes after the
first command.

### 6.9 REC-12: Start drill in another region

> **CAUTION:** THIS TASK RENTS DISKS AND ONE VM, AND THE DRILL VM MUST HAVE NO
> NETWORK PATH. The two cautions of `REC-11` apply.

1. Do `REC-11` again with a second name prefix. Use a zone of another region
   as `<restore-zone>`, and that region as `<restore-region>`.

   Result: Each step of `REC-11` has its result in the other region. The
   ledger has the names of the second drill.

This task proves that the snapshots, the machine type, the quota and the
capacity are there when the home region is lost.

Evidence:

- the time of each disk copy,
- the time from step 2 of `REC-11` to a VM that runs,
- the time to the login prompt.

In one run, the drill VM ran 4 minutes 43 seconds after the first command,
and it reached the login prompt.

### 6.10 REC-13: Machine type and quota in each restore region

Do this task on the computer of the operator. It changes nothing.

1. Make sure that the restore zone has the machine type.

   ```sh
   gcloud compute machine-types list --project=<project> --zones=<restore-zone> --filter='name=<machine-type>'
   ```

   Result: The command prints one row.

2. Read the quota of the restore region.

   ```sh
   gcloud compute regions describe <restore-region> --project=<project> \
     --flatten='quotas[]' --format='table(quotas.metric,quotas.limit,quotas.usage)'
   ```

   Result: For the disk type, the limit minus the usage is larger than the
   size of the two disks. For the machine family, the limit minus the usage
   is larger than the vCPU count of the VM.

3. Do steps 1 and 2 again for each other restore region and for the region of
   the home.

   Result: Each restore region has the machine type and the quota. In the
   home region, the old disks count until you delete them.

4. If a service lets only known IP addresses in, examine the address quota.

   Result: The restore region has a free static address, or the operator
   accepts a later change of the allow lists.

A machine type in the list is not a VM that starts. `REC-11` and `REC-12`
prove the capacity of a restore zone at the time of their run.

Evidence: for each zone, the machine type, the free disk quota and the free
vCPU quota.

### 6.11 REC-14: Takeover in another zone or region, and the move back

> **CAUTION:** THIS TASK STOPS THE HOME TWO TIMES AND RENTS DISKS, SNAPSHOTS
> AND ONE VM. Do it only at the time that the operator gave, after `REC-02`,
> `REC-03`, `REC-10` and `REC-13` passed.

> **CAUTION:** DO NOT START A STOPPED VM OF THE HOME WHILE ANOTHER VM OF THE
> HOME RUNS. Two homes then run with one identity, and each can unlock
> `/home`.

The takeover:

1. Tell each agent session on the home that the home stops now.

   Result: Each session saved its state.

2. On the home, write a marker file. The second command prints the tailnet
   address.

   ```sh
   date -u +%FT%TZ > ~/recovery-marker-1
   tailscale ip -4
   ```

   Result: The marker file exists. You have the tailnet address in `<run>`.

3. On the computer of the operator, stop the VM. The first command prints the
   time.

   ```sh
   date -u +%T
   gcloud compute instances stop <vm> --project=<project> --zone=<zone>
   gcloud compute instances describe <vm> --project=<project> --zone=<zone> --format='value(status)'
   ```

   Result: The last command prints `TERMINATED`. Each away device shows the
   home as offline.

4. Make a snapshot of each disk of the stopped VM.

   ```sh
   gcloud compute snapshots create <drill>-boot-snap --project=<project> \
     --source-disk=<boot-disk> --source-disk-zone=<zone> --storage-location=<other-region>
   gcloud compute snapshots create <drill>-data-snap --project=<project> \
     --source-disk=<data-disk> --source-disk-zone=<zone> --storage-location=<other-region>
   ```

   Result: The two snapshots are `READY`. The ledger has their names. They
   hold all work of the home.

5. Make the two disks in the restore zone from these snapshots, as in step 2
   of `REC-11`.

   Result: The disks `<drill>-boot` and `<drill>-data` are `READY` in
   `<restore-zone>`.

6. Make the new VM in the network of the home. Use the command of step 3 of
   `REC-11` with these changes:

   - Use the subnet of the home network in `<restore-region>`.
   - Remove `no-address`, so that the VM gets an external address.
   - Add `--deletion-protection`.

   Result: The VM starts. The old VM stays `TERMINATED`.

7. From an away device, open SSH to the home in a loop.

   ```sh
   until ssh -o ConnectTimeout=3 <home> 'date -u +%T; mountpoint /home'; do sleep 2; done
   ssh <home> 'cat ~/recovery-marker-*; tailscale ip -4'
   ```

   Result: The loop prints `/home is a mountpoint` and stops. No person typed
   a passphrase: a Tang partner unlocked the disk. Each marker is there. The
   tailnet address is the address of step 2.

8. On the home, examine the user services.

   ```sh
   systemctl --user is-active horizon-home.service
   ```

   Result: The command prints `active`. Record the time after step 3: this is
   the measured restore time.

9. On the away device, open the home board.

   Result: The saved pairing works with the same MagicDNS name. No new
   pairing code was necessary. Each agent panel shows its saved conversation.

10. Send each agent session the message that the home moved and that it must
    continue.

    Result: Each session continues its work.

11. On the home, seal the TPM pin for the new VM.

    ```sh
    sudo clevis luks regen -d <disk> -s <slot>
    ```

    Result: The command ends with no error. Step 1 of `REC-02` prints `ok`.

12. Give the two new disks a snapshot schedule in the restore region.

    Use the commands of step 9 of the move-home reference. A schedule applies
    only to disks in its own region.

    Result: After one interval, each new disk has a snapshot with the status
    `READY`. The ledger has the name of a new schedule.

13. Examine each service that lets only known IP addresses in.

    Result: You have the list of the services that need the new address.

The move back:

14. On the home, write a second marker.

    ```sh
    date -u +%FT%TZ > ~/recovery-marker-2
    ```

    Result: The second marker file exists.

15. Do step 1 and steps 3 to 12 again from `<restore-zone>` to `<zone>`. Use
    a second name prefix, or the names that the operator wants for the home.

    Result: A third VM runs in `<zone>`. The first VM and the second VM are
    `TERMINATED`. The two markers are on the home, and each away device
    connects.

16. Do `REC-01` on the new VM.

    Result: The disk unlocks with no person, and step 1 of `REC-02` prints
    `ok` on the new VM.

17. Back up the LUKS header again, as in step 5 of the move-home reference.

    Result: The operator has a header backup that is newer than step 11.

18. Write the names of the new VM and its disks in the restore script of the
    operator.

    Result: The restore script names the resources that exist now. In the
    steps that follow, `<vm>`, `<boot-disk>` and `<data-disk>` are the new
    names.

19. Do the cleanup of this task in section 8.

    Result: Only the VM of the home, its two disks and their snapshot
    schedule stay.

If `/home` stays locked for 3 minutes in step 7, no Tang partner unlocked the
new VM. Record the task as failed. Then do the break-glass step of the
move-home reference (step 5), or do the rollback.

If the work on the restored VM is not necessary, a rollback replaces steps 14
to 18. Stop the restored VM first, and then start the first VM. The work
after step 3 is then lost.

To rehearse the loss of a disk, do not do step 4. Use the newest scheduled
snapshots in step 5. The first marker then shows the work that the interval
loses.

Evidence:

- the restore time of step 8 and the time of each disk copy,
- the unlock with no person,
- the count of away devices and of agent sessions that continued,
- the two markers.

### 6.12 REC-15: Access of the operator

Do this task as if the home is off. Use only a device that the operator
carries, or the browser shell of the provider. Do not use the home in a step.

1. Ask the operator to sign in to the cloud account on a device that the
   operator carries.

   Result: The sign-in works. Its second factor is on a device that the
   operator carries, and it needs nothing that is on the home.

2. In the browser shell of the provider, list the snapshots.

   ```sh
   gcloud compute snapshots list --project=<project> --sort-by=~creationTimestamp --limit=2
   ```

   Result: The command prints the newest snapshots. The operator knows
   `<project>` with no help from the home.

3. Open the restore script from its private place.

   Result: The script is there. It names the project, the zones, the disks
   and the machine settings that exist now.

4. Do `REC-11` or `REC-12` from this device or from the browser shell.

   Result: The start drill passes from this place. Record the place: a device
   that the operator carries, or the browser shell.

5. Ask the operator to open the password manager on a device that the
   operator carries.

   Result: The entry of the disk passphrase is there. Do not show its value.

6. On the device that the operator carries, examine the access to a restored
   home.

   ```sh
   ssh <home> true; echo "exit $?"
   ```

   Result: The output is `exit 0`. The home trusts the SSH key of this
   device, and the host firewall admits its tailnet address (`REC-32`). A
   restored home has the same keys and the same firewall.

7. Ask the operator which Tang partners stay on in the absence.

   Result: One Tang partner or more that passed `REC-04` and `REC-05` with no
   person stays on. The operator does not carry it.

Evidence: the device type, the place of the restore script as a generic name,
and the result of each step.

### 6.13 REC-20: Update from a main build

> **CAUTION:** THIS TASK RESTARTS THE HOME SERVICE. With
> `features.keep_agents_through_restart` off, each agent program ends. Tell
> each agent session first.

> **CAUTION:** MAKE SURE THAT A SNAPSHOT YOUNGER THAN ONE INTERVAL EXISTS
> BEFORE THE UPDATE. An older executable can refuse state that a newer
> executable wrote.

1. On the home, find the CI run of the commit.

   ```sh
   gh run list --repo peters/horizon --branch main --workflow CI --commit <sha> --json databaseId,conclusion
   ```

   Result: The run has the conclusion `success`. If the commit has no main
   build, use the newest earlier commit that has one.

2. Download the main build to an empty folder. The second command extracts
   it.

   ```sh
   gh run download <run-id> --repo peters/horizon --name horizon-linux-x64.tar.gz --dir <empty-folder>
   tar -xzf <empty-folder>/horizon-linux-x64.tar.gz -C <empty-folder>
   sha256sum <empty-folder>/horizon
   ```

   Result: You have the candidate and its SHA-256. No build ran on the home.

3. Read the path of the executable of the home.

   ```sh
   systemctl --user cat horizon-home.service | grep ExecStart
   ```

   Result: The first path of the line is `<exe>`.

4. Record the agent programs before the update.

   ```sh
   systemctl --user list-units 'horizon-panel-holder-*' --no-legend | sort > <empty-folder>/before
   ```

   Result: The file has one line for each agent program that a holder keeps.

5. Compare the count of lines with the count of open agent panels on the
   home board.

   Result: The two counts are equal, and the setting
   `features.keep_agents_through_restart` is on. If the file has fewer lines,
   stop here: the restart ends each agent program that is not in the file.
   Then do one of these:

   - Set the setting to on ([the settings store](../../architecture/settings-store.md)),
     start each agent panel again, and start this task again.
   - Continue with the operator's agreement. Record the result as `agent
     programs end at the restart`, and do `REC-06` in place of step 9.

6. Install the candidate in one move. The first command keeps the old
   executable.

   ```sh
   cp -p <exe> <exe>.prev
   install -m 0755 <empty-folder>/horizon <exe>.new && mv <exe>.new <exe>
   ```

   Result: `sha256sum <exe>` prints the SHA-256 of step 2.

7. Restart the home service. The commands print the time before the restart
   and after the first probe answer.

   ```sh
   date -u +%T; systemctl --user restart horizon-home.service
   until curl -fsS --max-time 3 http://127.0.0.1:8787/sync/probe; do sleep 1; done; date -u +%T
   ```

   Result: The probe answers. Record the seconds between the two times.

8. Compare the agent programs with the list of step 4.

   ```sh
   systemctl --user list-units 'horizon-panel-holder-*' --no-legend | sort | diff <empty-folder>/before -
   wc -l < <empty-folder>/before
   ```

   Result: The first command prints no difference, and the count of the
   second command is the count of step 5. No agent program ended. An empty
   list proves nothing: see step 5.

9. On an away device, open the home board.

   Result: Each agent panel shows its newest output, and each session
   continues with no message.

[The holder of a panel](../../architecture/panel-holder.md) gives the limits
of an agent program that continues through a restart. The setting is off by
default. With the setting off, each agent program ends at each restart, and
the result `no agent program ended` does not apply.

Evidence:

- the commit, the run ID and the two SHA-256 values,
- the seconds of the restart,
- the state of the setting, and the count of agent programs before and after.

In one run with the setting on, an update took 12 seconds and no agent
session ended.

### 6.14 REC-21: Rollback to the executable before the update

> **CAUTION:** THIS TASK RESTARTS THE HOME SERVICE. The caution of `REC-20`
> about the agent programs applies.

Do this task after `REC-20`. If the operator has an update script with a
rollback, use that script. These steps show the work that it must do.

1. On the home, put the old executable back in one move.

   ```sh
   cp -p <exe>.prev <exe>.new && mv <exe>.new <exe>
   ```

   Result: `sha256sum <exe>` prints the SHA-256 of the old executable.

2. Do steps 7 to 9 of `REC-20` again.

   Result: The home works with the old executable. With the setting on, no
   agent program ended. With the setting off, do `REC-06` in place of step 9.

3. If the operator wants the update, do steps 6 to 9 of `REC-20` again.

   Result: The home runs the candidate, and `<exe>.prev` holds the old
   executable for a later rollback.

A main build stays for 7 days. Thus the rollback uses `<exe>.prev` and not a
second download.

Evidence: the two SHA-256 values, the seconds of the restart, the state of
the setting, and the count of agent programs before and after.

### 6.15 REC-22: Automatic security updates

This task changes nothing. It reads the update state of the home. The steps
are in [Keep the operating system up to date](../../../assets/plugins/claude-code/skills/horizon-sync/SKILL.md#keep-the-operating-system-up-to-date)
of the `horizon-sync` skill.

1. On a Linux home, read the state of the automatic updates.

   ```sh
   systemctl is-enabled apt-daily.timer apt-daily-upgrade.timer
   apt-config dump APT::Periodic::Unattended-Upgrade Unattended-Upgrade::Automatic-Reboot
   sudo -n tail -n 3 /var/log/unattended-upgrades/unattended-upgrades.log
   ```

   Result: The two timers are `enabled`. `APT::Periodic::Unattended-Upgrade`
   is `"1"`. `Automatic-Reboot` is `"false"` or has no line. The log shows a
   run of the last 24 hours with `All upgrades installed` or no packages,
   and no error.

2. If the operator chose Ubuntu Pro, read the Livepatch state.

   ```sh
   pro status
   canonical-livepatch status
   ```

   Result: `pro status` shows `esm-infra`, `esm-apps` and `livepatch` as
   `enabled`. Livepatch shows `supported: supported`, `checkState: checked`,
   and a `patchState` of `applied` or `nothing-to-apply`.

3. Read the restart request.

   ```sh
   ls -l /var/run/reboot-required 2>/dev/null && cat /var/run/reboot-required.pkgs
   ```

   Result: No file, or a file that the agent reported to the operator with
   its date and its packages. A file is not a failure of this task. A file
   that is older than 7 days and that the operator did not hear about is a
   failure.

4. On a macOS home, read the update settings.

   ```sh
   defaults read /Library/Preferences/com.apple.SoftwareUpdate
   ```

   Result: `AutomaticCheckEnabled`, `AutomaticDownload` and
   `CriticalUpdateInstall` are `1`.

Evidence: the outputs of the steps, with no account name or e-mail address.

### 6.16 REC-30: New pairing of a known away device

> **CAUTION:** THIS TASK CHANGES THE ACCESS OF ONE AWAY DEVICE. Use a device
> that the operator can touch. Do not record the pairing code.

1. On the home, list the devices.

   ```sh
   horizon home devices
   ```

   Result: The list has one row for the device. Record the count of rows.

2. On the home, make a pairing code.

   ```sh
   horizon home code
   ```

   Result: The command prints a pairing code and a pairing link.

3. Close Horizon on the away device.

   Result: No Horizon window uses the settings of the device.

4. On the away device, pair again from a shell.

   ```sh
   horizon home join '<pairing link>' --replace
   ```

   Result: The command prints that the device is paired with the home.

5. Start Horizon on the away device.

   Result: The device shows the home board.

6. Do step 1 again.

   Result: The count of rows is the same, and the device has one row.

7. On the home, revoke the device.

   ```sh
   horizon home revoke <device>
   ```

   Result: The away device shows `The home removed this device. Pair again to
   connect.`

8. Do steps 2 to 6 again.

   Result: The device has one row again, and it shows the home board.

9. Close Horizon on the away device.

   Result: No Horizon window uses the settings of the device.

10. Do step 4 again with the used pairing link of step 8.

    Result: The command prints `This code does not work. Make a new code on
    the home.` The list of step 1 does not change.

11. Start Horizon on the away device.

    Result: The device shows the home board with the pairing of step 8.

[`SETUP-09`](device-sync-setup.md) tests the same requirement (`SYNC-68`) on
a test home, with the token of the earlier pairing.

Evidence: the count of rows before and after, and the three results. Use a
generic device name.

### 6.17 REC-31: Two homes

> **CAUTION:** THE SECOND HOME IS A DIFFERENT COMPUTER WITH ITS OWN TAILNET
> NAME AND ITS OWN HORIZON STATE. Do not use a restored copy of the first
> home: two homes then run with one identity.

Home A is the home of the operator. Home B is the second home. `<unit-b>` is
the user unit of home B: `horizon-home.service`, or
`horizon-home-<hash>.service` when home B has a private `HORIZON_HOME`. Find
it with `systemctl --user list-units 'horizon-home*'`.

These rules apply to an away device with two saved homes:

- It connects to one saved home at a time: the active home.
- It examines the other saved homes only while **Device Sync** is open.
- It does not change to another home when the active home stops. A person
  selects the other home.
- Only **Device Sync** in the Horizon window lists, selects or removes a
  saved home. No command on the away device does this work.
- **Unpair** is available only for the active home.
- `horizon home join` stops while a Horizon window uses the same
  `HORIZON_HOME`.

1. On the away device, pair with home A.

   Result: The away device shows the board of home A.

2. On the away device, pair with home B through **+ Add a home**.

   Result: **Show in this window** in **Device Sync** lists the two homes. Home B is the
   active home at once, and the away device shows its board.

3. In **Show in this window**, click the row of home A.

   Result: The away device shows the board of home A in less than 5 seconds.
   Home B shows `Ready · last used <time>`.

4. Type a command in a terminal of the board of home A.

   Result: The terminal shows the command and its output.

5. On the away device, list the token files.

   ```sh
   ls -l ~/.horizon/sync-home-token-*
   ```

   Result: There is one file for each home, each with the mode `-rw-------`.
   Do not print a file.

6. On home B, stop the home service.

   ```sh
   systemctl --user stop <unit-b>
   ```

   Result: On the away device, home A stays connected. With **Device Sync**
   open, home B shows `Not reachable · last used <time>`.

7. On the away device, type a second command in the terminal of home A.

   Result: The terminal shows the command and its output. The stop of home B
   did not disturb home A.

8. On home A, list the devices.

   ```sh
   horizon home devices
   ```

   Result: The away device is online.

9. On home B, start the home service again.

   ```sh
   systemctl --user start <unit-b>
   ```

   Result: With **Device Sync** open, home B shows `Ready · last used <time>`.

10. On the away device, click the row of home B in **Show in this window**.

    Result: The away device shows the board of home B. Home A shows
    `Ready · last used <time>`.

11. On home B, restart the home service.

    ```sh
    systemctl --user restart <unit-b>
    ```

    Result: The away device connects to home B again with no action of a
    person.

12. On home B, stop the home service.

    ```sh
    systemctl --user stop <unit-b>
    ```

    Result: The toolbar of the away device shows home B as `Offline`. The
    board stays, with the last output of each panel. The away device does
    not connect to home A.

13. On the away device, click the row of home A in **Show in this window**.

    Result: The away device shows the board of home A. A person did this
    step: there is no automatic change to another home.

14. On home B, start the home service again.

    ```sh
    systemctl --user start <unit-b>
    ```

    Result: With **Device Sync** open, home B shows `Ready · last used <time>`.

Evidence: the state of each home in **Show in this window** after steps 3, 6, 9, 10, 12 and
13, and the seconds of steps 3 and 11. Use generic names for the homes.

In one run, a selected home connected in less than 5 seconds. After a restart
of the home service, the away device connected again in about 1 second.

### 6.18 REC-32: Steps for a lost away device

> **CAUTION:** STEP 6 REMOVES THE ACCESS OF ONE AWAY DEVICE. Make sure that you
> name the device of this test, and not a device that the operator uses.

1. On the home, list the devices with the operator.

   ```sh
   horizon home devices
   ```

   Result: The operator knows each row by its name. A row that the operator
   does not know is a finding: revoke it after the operator agrees.

2. On each away device, examine the disk encryption.

   ```sh
   lsblk -o NAME,TYPE,MOUNTPOINT    # Linux
   fdesetup status                  # macOS
   ```

   Result: On Linux, the root file system is on a device of the type `crypt`.
   On macOS, the command prints `FileVault is On.`

3. On the home, list the SSH keys that the home trusts.

   ```sh
   ssh-keygen -lf /etc/ssh/authorized_keys/<user>
   ```

   Result: Each line has a comment that names one device. No two devices use
   one key.

4. If the home has the host firewall of the move-home reference, list its
   device addresses.

   ```sh
   sudo nft list set inet hub mine4
   ```

   Result: The set has one address for each device of the operator, and no
   other address.

5. Ask the operator to open the **Machines** page of the Tailscale admin
   console on a device that the operator carries.

   Result: The page opens with no help from another device. The operator can
   remove a machine there.

6. On the home, revoke the away device of this test. The command prints the
   time first.

   ```sh
   date -u +%T; horizon home revoke <device>
   ```

   Result: The device shows `The home removed this device. Pair again to
   connect.` Each other away device stays connected.

7. Pair the device of this test again with steps 2 to 5 of `REC-30`.

   Result: The device shows the home board.

In a real loss, do each step of the move-home reference (step 12) at once.
Do not give a new pairing code for a lost device.

Evidence:

- the count of devices, of SSH keys and of firewall addresses,
- the disk encryption of each device,
- the seconds from step 6 to the message on the device.

In one run, the away device showed the message about 6 seconds after the
revoke.

## 7. Pass criteria

- Each task of the run has the results that its steps give.
- `REC-01`: `/home` unlocks and `horizon-home.service` is active with no
  manual step.
- `REC-02` and `REC-03`: the TPM pin, each Tang partner and the disk
  passphrase work.
- `REC-04` and `REC-05`: one Tang partner or more starts with no person after
  a restart and after a power loss.
- `REC-06`: each agent session continues after its message.
- `REC-10`: the newest snapshots are younger than one interval, in another
  region.
- `REC-11` to `REC-13`: each restore region has the machine type and the
  quota, and a VM starts from the newest snapshots.
- `REC-14`: a Tang partner unlocks the restored VM, and the saved pairings
  work. The two markers are on the home after the move back.
- `REC-15`: the operator can do a start drill and can get the disk passphrase
  with no help from the home.
- `REC-20` and `REC-21`, with `features.keep_agents_through_restart` on: the
  list of agent programs is not empty, and the update and the rollback do
  not change it.
- `REC-20` and `REC-21`, with the setting off: each agent session continues
  after its message (`REC-06`). The record says that the agent programs
  ended.
- `REC-22`: the security updates run each night with no automatic restart,
  Livepatch is on where the operator chose it, and each waiting restart was
  reported to the operator.
- `REC-30` to `REC-32`: the results of the pairing, the two homes and the
  revoke are as the steps give them.
- No time of the run had two homes with one Tailscale identity.
- The run recorded the measured times for the RPO and RTO table of the
  operator.

## 8. Cleanup

> **CAUTION:** DELETE ONLY THE NAMES IN THE RESOURCE LEDGER OF THIS RUN. Make
> sure that each name has the prefix of this run before you delete it.

1. After `REC-11` and after `REC-12`, delete the drill VM, its disks and its
   network.

   ```sh
   gcloud compute instances delete <drill>-vm --project=<project> --zone=<restore-zone>
   gcloud compute disks delete <drill>-boot <drill>-data --project=<project> --zone=<restore-zone>
   gcloud compute firewall-rules delete <drill>-deny-egress --project=<project>
   gcloud compute networks subnets delete <drill>-subnet --project=<project> --region=<restore-region>
   gcloud compute networks delete <drill>-net --project=<project>
   ```

   Result: Each command shows the names and asks before it deletes. The
   resources are gone.

2. After `REC-14`, ask the operator whether the new home works.

   Result: The operator says that the new home works and that the old
   resources can go.

3. Remove the deletion protection from each stopped VM of `REC-14`.

   ```sh
   gcloud compute instances update <stopped-vm> --project=<project> --zone=<its-zone> --no-deletion-protection
   ```

   Result: The command names a VM with the status `TERMINATED`, not the VM of
   the home.

4. Delete these resources of `REC-14`, as the ledger names them:

   - each stopped VM and its disks,
   - the snapshots of step 4 of `REC-14`,
   - the snapshot schedule of the restore region.

   Result: `gcloud compute instances list --project=<project>` shows only the
   VM of the home. The scheduled snapshots of a deleted disk stay, and they
   cost money. Ask the operator when to delete them.

5. Make sure that the VM of the home has deletion protection and that its
   disks have a snapshot schedule.

   ```sh
   gcloud compute instances describe <vm> --project=<project> --zone=<zone> --format='value(deletionProtection)'
   gcloud compute disks describe <data-disk> --project=<project> --zone=<zone> --format='value(resourcePolicies)'
   ```

   Result: The first command prints `True`. The second command prints the
   snapshot schedule.

6. After `REC-21`, delete the folder of the download.

   Result: `<exe>` and `<exe>.prev` stay.

7. After `REC-31`, stop home B if it was only for the test.

   Result: The away device shows home B as not reachable, or the operator
   removed it with **Unpair**.

8. Tell each agent session on the home that the run ended.

   Result: Each session continues its work.

9. Compare the resource ledger with the cloud project.

   Result: Each line of the ledger is deleted, or the operator decided to
   keep it.

## 9. Record of results

Write the measured times in the RPO and RTO table of the operator (step 9 of
the move-home reference).

If the run must be kept, write a report in `docs/testing/reports/` with
[the report template](../reports/TEMPLATE.md). If not, give the results to
the operator. Keep private evidence in `<run>` and out of the repository. A
report gives each result with generic names only.
