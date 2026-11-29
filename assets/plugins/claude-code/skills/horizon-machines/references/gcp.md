# GCP with `gcloud`

Proven with Google Cloud SDK 593.0.0 (`e2-micro` in `europe-north1-a`, SSH
login, deleted with boot disk and firewall rule). `(ran)` marks a verified
command; `UNVERIFIED` marks commands not run live. Read with
[the skill](../SKILL.md).

```sh
NAME=build-1                                        # [a-z0-9-]{1,40}, RFC1035
ZONE=europe-north1-a                                # from step 2
TYPE=e2-micro                                       # from step 2
PROJECT=<project id>; ACCOUNT=<account address>
TAG="$NAME"; FW="$NAME-ssh"
G="gcloud --account=$ACCOUNT --project=$PROJECT --quiet"
KEY_PATH="$HOME/.ssh/horizon-machine-$NAME"
KNOWN_HOSTS="$HOME/.ssh/horizon-machine-$NAME.known_hosts"
```

Always pass `--account` and `--project` on every command; never run
`gcloud config set`.

## 1. Preconditions (read-only)

```sh
gcloud version                                                               # (ran)
$G auth list --filter=status:ACTIVE --format="value(account)"                # (ran)
$G compute zones list --filter="name=$ZONE" --format="value(name,status)"    # UP
$G compute instances list --format="value(name,zone,status)"
$G compute networks list --format="value(name)"                              # check for `default`
```

Stop and tell the person on `command not found`, no active account,
`PERMISSION_DENIED`, or a billing error; the person runs `gcloud auth login`
themselves. Never run `auth print-access-token` or `config list`.

## 2. Choose the zone and type (read-only, no price)

```sh
$G compute machine-types list --zones="$ZONE" --format="json(name,guestCpus,memoryMb,accelerators)"
$G compute machine-types describe "$TYPE" --zone="$ZONE" --format="json(name,guestCpus,memoryMb,isSharedCpu)"
$G compute images describe-from-family ubuntu-2404-lts-amd64 --project=ubuntu-os-cloud \
  --format="json(name,diskSizeGb,architecture)"
```

`e2-micro` is 2 vCPU, 1 GiB (`isSharedCpu: true`); avoid legacy `f1-micro` /
`g1-small`. Note that `machine-types list` displays `memoryMb` in GiB in table
output whereas `describe` prints MB in JSON.

## 3. Rent

Reuse the `default` network when step 1 shows it. GCE firewall rules carry no
labels, so put the tags in `--description` and the machine name in the rule name:

```sh
$G compute firewall-rules create "$FW" --network=default --direction=INGRESS --action=ALLOW --rules=tcp:22 \
  --source-ranges=0.0.0.0/0 --target-tags="$TAG" --description="horizon-managed=true horizon-machine=$NAME" \
  --format="value(name,id,sourceRanges.list(),allowed[].map().firewall_rule().list(),targetTags.list())"
$G compute instances create "$NAME" --zone="$ZONE" --machine-type="$TYPE" \
  --image-family=ubuntu-2404-lts-amd64 --image-project=ubuntu-os-cloud \
  --boot-disk-size=10GB --boot-disk-type=pd-balanced --network=default --subnet=default --tags="$TAG" \
  --labels="horizon-managed=true,horizon-machine=$NAME" \
  --metadata="ssh-keys=hz:$(cat "$KEY_PATH.pub"),enable-oslogin=FALSE" --format=json
```

- The SSH username is `hz` (the prefix before `:` in `ssh-keys`).
- `--metadata` splits on commas, so the public key comment must contain no comma.
- Set `enable-oslogin=FALSE` on the instance only, never in project metadata.
- Without a `default` network, create `$NAME-net` and `$NAME-subnet` with the
  tag text in `--description`, and delete both during teardown (UNVERIFIED).

## 4. Wait and read

```sh
$G compute instances describe "$NAME" --zone="$ZONE" \
  --format="json(name,id,machineType,zone,status,creationTimestamp,labels,networkInterfaces[0].accessConfigs[0].natIP)"
```

Poll only while `.status` is not `RUNNING`.

## 5. Wait for SSH and prepare `tmux`

The user is `hz` with passwordless `sudo`. Poll SSH every 10 seconds for up to
3 minutes (`Permission denied (publickey)` in the first minute means the guest
agent is still writing `authorized_keys`; retry):

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "hz@$IP" 'true'
```

Install `tmux` if missing and verify password auth is disabled:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "hz@$IP" \
    'sudo -n sshd -T | grep -i "^passwordauthentication "; command -v tmux || (sudo apt-get update && sudo DEBIAN_FRONTEND=noninteractive apt-get install -y tmux)'
```

Connect interactively with `tmux new -A -s "$NAME"`.

## 6. Stop and start (UNVERIFIED)

```sh
$G compute instances stop "$NAME" --zone="$ZONE"
$G compute instances start "$NAME" --zone="$ZONE"
```

While stopped, vCPU and memory billing stop, while boot disks, snapshots, and
static IPs continue billing. Re-read `natIP` after starting.

## 7. Delete and proof (this order)

```sh
$G compute instances delete "$NAME" --zone="$ZONE" --delete-disks=boot   # (ran)
$G compute firewall-rules delete "$FW"                                   # (ran)
```

Verify nothing remains (each prints no rows; stderr warning about absent filter
keys means empty result, not an error):

```sh
$G compute instances list --filter="labels.horizon-machine=$NAME" --format="value(name,zone,status)"
$G compute disks list --filter="name~$NAME" --format="value(name,zone,status)"
$G compute firewall-rules list --filter="name~$TAG" --format="value(name)"
```

Then remove `"$KEY_PATH"`, `"$KEY_PATH.pub"`, and `"$KNOWN_HOSTS"`.

Find all managed resources in a later session:

```sh
$G compute instances list --filter="labels.horizon-managed=true" \
  --format="json(name,zone,status,labels,networkInterfaces[0].accessConfigs[0].natIP)"
$G compute firewall-rules list --filter="description~horizon-managed=true" --format="value(name)"
```

## 8. Traps

- `QUOTA_EXCEEDED` requires the person to raise quota; do not retry.
- `ZONE_RESOURCE_POOL_EXHAUSTED` means that zone lacks stock: report it (or ask
  before trying another zone).
- Image families are architecture-specific (`-amd64`, `-arm64`).
- `--quiet` suppresses interactive delete prompts.
- `--no-address` makes the VM unreachable over public SSH.
