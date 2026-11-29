# Hetzner with `hcloud`

Proven with `hcloud` 1.69.0 (`hel1` Ubuntu 24.04 server, SSH login, full delete
proof). `(ran)` marks a verified command; `UNVERIFIED` marks commands not run
live. Read with [the skill](../SKILL.md).

```sh
NAME=build-1                                        # [a-z0-9-]{1,40}, no leading/trailing '-'
KEY_PATH="$HOME/.ssh/horizon-machine-$NAME"         # per-machine keypair (0600)
KNOWN_HOSTS="$HOME/.ssh/horizon-machine-$NAME.known_hosts"
```

## 1. Preconditions (read-only)

```sh
hcloud version                # "hcloud <version>", exit 0 = installed   (ran)
hcloud context active         # active context name                      (ran)
hcloud server list --quiet    # exit 0 = logged in and authorized
```

`--quiet` still prints the header row when no server exists. A non-zero exit
with an error on stderr means no usable token. Tell the person to install the
CLI and run `hcloud context create <name>` with a write-capable token. Never
read, echo, or copy the token yourself. Filter by label and touch no unlabelled
leftover.

## 2. Choose the region and the type (read-only)

```sh
hcloud location list -o noheader -o columns=name,city,country,network_zone
hcloud server-type list -o noheader -o columns=name,cores,memory,disk,architecture,cpu_type,category,location,location_available
hcloud image list -t system -o noheader -o columns=name,os_flavor,os_version,architecture
```

- **Region:** `name` (for example `hel1`).
- **Type:** pick a type where `location_available` lists the chosen region
  (`location` alone only means the type is offered there, not that stock is
  available). Read `cores` and `memory` from the output; `hcloud` prints no
  price column.
- **Image:** newest Ubuntu LTS `name` with `os_flavor=ubuntu`, such as
  `ubuntu-24.04`.

## 3. Rent

```sh
TYPE=<available type>; LOCATION=<from step 2>; IMAGE=ubuntu-24.04
hcloud ssh-key create --name "$NAME-key" --public-key-from-file "$KEY_PATH.pub" \
  --label horizon-managed=true --label "horizon-machine=$NAME" -o json     # .ssh_key.id
hcloud firewall create --name "$NAME-fw" \
  --label horizon-managed=true --label "horizon-machine=$NAME" -o json     # .firewall.id
hcloud firewall add-rule --direction in --protocol tcp --port 22 \
  --source-ips 0.0.0.0/0 --source-ips ::/0 --description horizon-ssh "$NAME-fw"
hcloud server create --name "$NAME" --type "$TYPE" --image "$IMAGE" --location "$LOCATION" \
  --ssh-key "$NAME-key" --firewall "$NAME-fw" \
  --label horizon-managed=true --label "horizon-machine=$NAME" -o json     # .server.*
```

- `-o json` on create nests the object under the resource key and sends progress
  to stderr.
- A new firewall has `rules: []` and denies everything inbound; add the SSH
  rule before connecting. Never omit `--firewall` or every port answers the
  internet.
- Ubuntu cloud images have no root password and accept only the injected SSH
  key. Verify `sshd -T` in step 5.
- A later attach uses
  `hcloud firewall apply-to-resource --type server --server "$NAME" "$NAME-fw"`
  (UNVERIFIED).

## 4. Wait and read

`server create` waits for creation, firewall attachment, and boot, returning
once the server is `running`. Poll only when using `--start-after-create false`:

```sh
hcloud server list -l "horizon-machine=$NAME" --status running -o noheader
hcloud server describe "$NAME" -o json
```

Useful fields (flat in `server describe -o json`, under `.server` in create):
`.status`, `.location.name`, `.server_type.name`, `.public_net.ipv4.ip`,
`.created`.

## 5. Wait for SSH and prepare `tmux`

The Hetzner Cloud default user is `root` (no `sudo` needed). Poll every 10
seconds for up to 3 minutes:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "root@$IP" 'true'
```

`IdentitiesOnly=yes` and `IdentityAgent=none` are mandatory: without them an
SSH agent offering multiple keys hits `MaxAuthTries`. If a path contains `%`,
escape it as `%%` in `-o IdentityFile=...` and `-o UserKnownHostsFile=...`.

Verify SSH config and `tmux` (Ubuntu images on Hetzner ship `/usr/bin/tmux`):

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "root@$IP" \
    'sshd -T | grep -i "^passwordauthentication "; command -v tmux'
```

Connect interactively with `tmux new -A -s "$NAME"`.

## 6. Stop and start

```sh
hcloud server shutdown --wait "$NAME"   # graceful ACPI shutdown, wait 30 s  (UNVERIFIED)
hcloud server poweron "$NAME"                                                # (UNVERIFIED)
```

A stopped Hetzner server keeps its full price and its IPv4 stays billed; only
`server delete` stops the cost.

## 7. Delete and proof (this order)

Delete the server before the firewall (an attached firewall cannot be deleted):

```sh
hcloud server delete "$NAME"        # waits for delete_server   (ran)
hcloud firewall delete "$NAME-fw"   # returns at once           (ran)
hcloud ssh-key delete "$NAME-key"   # returns at once           (ran)
```

Verify nothing remains (`-o noheader` prints a blank line when empty):

```sh
hcloud all list -l "horizon-machine=$NAME" -o json   # every array empty
hcloud server list -l "horizon-machine=$NAME" -o noheader
hcloud server describe "$NAME" -o json               # exits 1: "Server not found"
```

If any item still appears, wait ~10 seconds and check again. Then remove
`"$KEY_PATH"`, `"$KEY_PATH.pub"`, and `"$KNOWN_HOSTS"`.

Find all managed resources in a later session:

```sh
hcloud all list -l horizon-managed=true -o json
hcloud all list -l horizon-managed=true --paid -o json   # only billable resources
```

## 8. Traps

- `Too many authentication failures` is a key-offering problem; keep
  `-o IdentitiesOnly=yes -o IdentityAgent=none`.
- `--datacenter` is removed and servers have no `.datacenter` field; use
  `--location`.
- Retrying with the same `$NAME` fails while the old resource exists.
- Deleting an attached firewall fails; delete the server first.
- A reused IPv4 can carry a new host key; keeping a dedicated `$KNOWN_HOSTS`
  per machine avoids polluting `~/.ssh/known_hosts`.
- Quota and capacity errors exit non-zero; report them and do not loop.
- Never create a resource without both labels, or `all list -l horizon-managed=true`
  misses it.
