# RunPod with `runpodctl`

Proven with `runpodctl` 2.14.0 (`ubuntu:24.04` pod, dedicated per-pod SSH key
injected via template start command, full pod + template delete proof). `(ran)`
marks a verified command; `UNVERIFIED` marks commands not run live. Read with
[the skill](../SKILL.md).

RunPod rents containers rather than VMs:

- No VPC, firewall, or source-IP allowlist: publish `22/tcp` only.
- `--container-disk-in-gb` is scratch space (not persistent across stop/start).
- `pod stop` releases compute while continuing to bill storage; only `pod delete`
  ends cost.
- `pod create` has no `--label`: encode `horizon-managed-` and the machine name
  in `--name` and `--env`.

```sh
NAME=build-1                                        # [a-z0-9-]{1,40}
PODNAME="horizon-managed-$NAME"
TPLNAME="$PODNAME-tpl"
KEY_PATH="$HOME/.ssh/horizon-machine-$NAME"
KNOWN_HOSTS="$HOME/.ssh/horizon-machine-$NAME.known_hosts"
PUBKEY=$(cat "$KEY_PATH.pub")
```

## 1. Preconditions (read-only)

```sh
runpodctl version
runpodctl user -o json          # clientBalance, currentSpendPerHr, spendLimit
runpodctl pod list --all -o json | jq -c '[..|objects|select(has("desiredStatus"))|{id,name,runtimeStatus}]'
```

Record existing pods first so you never touch the person's existing pods. If
`user` fails on authentication, tell the person to set `RUNPOD_API_KEY` or run
`runpodctl doctor`; never print the API key.

## 2. Choose the datacenter and GPU/compute type

```sh
runpodctl datacenter list -o json                 # {id, location, name, gpuAvailability[]}
runpodctl gpu list -o json                        # GPU types with stock and price
runpodctl gpu list --include-unavailable -o json  # UNVERIFIED
```

`datacenter list` prints no CPU-flavor vCPU/memory/price catalog; `--compute-type cpu`
with no `--gpu-id` rents the smallest CPU pod available. Prefer letting the
person choose a specific GPU type (where `gpu list` shows stock and hourly
price) or confirm CPU-pod uncertainty before creating.

## 3. Rent

Do not upload a per-machine key to the shared account key list (`runpodctl ssh
list-keys`). Inject the public key and disable SSH password authentication via a
per-machine template start command:

```sh
SCRIPT='mkdir -p /root/.ssh /etc/ssh/sshd_config.d /run/sshd; chmod 700 /root/.ssh; printf "%s\n" "$HZ_PUBKEY" > /root/.ssh/authorized_keys; chmod 600 /root/.ssh/authorized_keys; printf "PasswordAuthentication no\nKbdInteractiveAuthentication no\n" > /etc/ssh/sshd_config.d/01-horizon-no-password.conf; export DEBIAN_FRONTEND=noninteractive; apt-get update && apt-get install -y openssh-server tmux; exec /usr/sbin/sshd -D -e'
ENVJ=$(jq -nc --arg p "$PUBKEY" --arg m "$NAME" '{HZ_PUBKEY:$p,HORIZON_MANAGED:"true",HORIZON_MACHINE:$m}')
TPL=$(runpodctl template create --name "$TPLNAME" --image ubuntu:24.04 --ports 22/tcp \
  --container-disk-in-gb 10 --env "$ENVJ" --docker-start-cmd "bash,-c,$SCRIPT" -o json | jq -r '.id')
POD=$(runpodctl pod create --name "$PODNAME" --template-id "$TPL" --compute-type cpu \
  --cloud-type SECURE --ports 22/tcp --container-disk-in-gb 10 --env "$ENVJ" -o json | jq -r '.id')
```

For a GPU pod, omit `--compute-type cpu` and pass `--gpu-id "<gpu id>"`.

- `--docker-start-cmd` splits on commas, so `$SCRIPT` must contain **no comma**.
- Use a private env name (`HZ_PUBKEY`) because RunPod overwrites `PUBLIC_KEY`.
- Do not pass `--global-networking` on CPU pods (it fails with a GPU-only error).

## 4. Wait and read

```sh
runpodctl pod get "$POD" --include-machine -o json
runpodctl ssh info "$POD" -o json          # {"ip":..., "port":..., "ssh_command":...}
runpodctl pod logs "$POD" --source system --tail 100
```

Wait until `runtimeStatus` transitions from `initializing` to `running` (~45 s)
and `ssh info` returns `.ip` and `.port`.

## 5. Wait for SSH and verify `tmux`

The user is `root` and port 22 is remapped to the public `.port` from
`runpodctl ssh info`. Poll SSH every 10 seconds for up to 3 minutes:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 -p "$PORT" "root@$IP" \
    'sshd -T | grep -i "^passwordauthentication "; command -v tmux'
```

Connect interactively with `tmux new -A -s "$NAME"`.

## 6. Stop and start (UNVERIFIED)

```sh
runpodctl pod stop "$POD"
runpodctl pod start "$POD"
```

Stopped pods keep billing storage, lose container disk state, may get a new
IP/port on restart, and can fail to restart if datacenter capacity is full.
Re-read `runpodctl ssh info "$POD"` after starting.

## 7. Delete and proof

Delete the pod first, then its template:

```sh
runpodctl pod delete "$POD"          # (ran)
runpodctl template delete "$TPL"     # (ran)
```

Verify both are gone (`--all` includes stopped pods; wait ~3 s and recheck if
eventually consistent):

```sh
runpodctl pod list --all -o json | jq -e --arg id "$POD" --arg pod "$PODNAME" \
  '([..|objects|select(has("desiredStatus"))|select(.id == $id or .name == $pod)]|length) == 0'
runpodctl template list --type user -o json | jq -e --arg id "$TPL" --arg tpl "$TPLNAME" \
  '([..|objects|select(has("id"))|select(.id == $id or .name == $tpl)]|length) == 0'
```

Then remove `"$KEY_PATH"`, `"$KEY_PATH.pub"`, and `"$KNOWN_HOSTS"`.

Find all managed pods in a later session:

```sh
runpodctl pod list --all -o json | jq -c \
  '..|objects|select(has("desiredStatus"))|select((.name // "")|startswith("horizon-managed-"))|{id,name,runtimeStatus}'
```

## 8. Traps

- If `pod create` times out, check `pod list --all` for the created ID before
  doing anything else — never run `pod create` twice blindly.
- Default compute type is GPU; CPU pods require `--compute-type cpu` and no
  `--gpu-id`.
- Pod names are not unique; always include `$PODNAME` (`horizon-managed-$NAME`)
  and operate on exact pod IDs.
- `runtimeStatus: running` appears before `sshd` finishes installing; poll SSH.
- Never delete account-wide SSH keys.
