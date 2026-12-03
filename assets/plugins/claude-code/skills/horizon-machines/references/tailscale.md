# Joining a rented machine to a Tailscale network

Use this reference when the person asks to attach a rented machine to their
Tailscale network. The OAuth client secret stays strictly on this computer, and
the rented machine receives only a short-lived, single-use auth key over `ssh`
standard input. Read with [the skill](../SKILL.md).

## 1. Environment variables and OAuth scope

The person exports three environment variables in the shell before starting (never
ask the person to paste values in chat, and never print them):

| Variable | Value |
|---|---|
| `TS_<NET>_CLIENT_ID` | Tailscale OAuth client ID for network `<NET>` (for example `HOME`) |
| `TS_<NET>_CLIENT_SECRET` | Matching OAuth client secret |
| `TS_<NET>_TAG` | Tag owned by the OAuth client (for example `tag:horizon`) |

Recommended OAuth client configuration in the Tailscale admin console (**Trust
credentials → OAuth**):

- **Narrow (recommended default):** scope `auth_keys` (write) only, bound to
  `tag:horizon`. Create keys with `"ephemeral": true` so the node automatically
  leaves the tailnet when the machine is deleted.
- **Wide (optional, only if chosen by the person):** `auth_keys` (write) plus
  `devices:core` (read/write) to delete non-ephemeral nodes through the API.
  Never ask the person to widen scopes unnecessarily.

The tailnet ACL policy must grant the person's devices `tcp:22` to `<TAG>`
(tagged devices are not part of `autogroup:member`). If the rented machine will
also run as a **Horizon Home** (`horizon home` via the `horizon-sync` skill),
include `tcp:8787` (the default Device Sync port) in that grant as well:

```json
{"src": ["autogroup:member"], "dst": ["tag:horizon"], "ip": ["tcp:22", "tcp:8787"]}
```

When no OAuth client is configured and the person wants a long-lived Horizon
Home on a personal tailnet with zero ACL edits, the `horizon-sync` skill also
supports interactive browser login (`tailscale up --hostname="<name>" --qr=false`),
which joins the VM under the person's own user account (`autogroup:member`).
For a persistent Horizon Home joined via OAuth that should keep its Tailscale
identity across long stops, use `"ephemeral": false` only when the OAuth client
has `devices:core` (or the person approves manual removal on teardown).

### Tailscale SSH from a tagged machine to other devices

If the rented machine must reach other tagged devices over Tailscale SSH, the
person adds both a network grant (`tcp:22`) and an `ssh` rule with
`"action": "accept"` in **Access controls** (Tailscale SSH `check` mode is not
allowed for tagged source devices):

```json
{
  "tagOwners": {"tag:runner": ["autogroup:admin"], "tag:device": ["autogroup:admin"]},
  "grants": [
    {"src": ["tag:runner"], "dst": ["tag:device"], "ip": ["tcp:22"]}
  ],
  "ssh": [
    {"action": "accept", "src": ["tag:runner"], "dst": ["tag:device"], "users": ["operator"]}
  ]
}
```

Never edit tailnet ACL policies or run `tailscale set --ssh` on other devices
without explicit authorization.

## 2. Secret-handling rules

- **Keep the OAuth client secret on this computer.** Never run
  `tailscale up --auth-key=<client_secret>` on the remote machine.
- **Never pass secrets in command arguments.** Pass `client_secret` via
  `curl --data-urlencode client_secret@-` and Bearer tokens via
  `curl --header @-` using shell-builtin `printf` (confirm
  `command -V printf` reports a builtin) so secrets never appear in `/proc/<pid>/cmdline`.
- **Deliver the one-time auth key over `ssh` stdin** into a `0600` file under
  `/run` removed by a `trap` immediately after `tailscale up`.
- **Never touch local Tailscale state.** Never run `tailscale up`, `down`,
  `login`, `logout`, `switch`, or `set` on this computer. Read local tailnet
  state only with:

  ```sh
  tailscale status --json | jq -r '.BackendState, .CurrentTailnet.MagicDNSSuffix'
  ```

  (On macOS app-store/standalone builds, set `TAILSCALE_BE_CLI=1`.)

## 3. Mint a short-lived auth key on this computer

Confirm `command -v jq` first, then exchange the OAuth credentials for a
short-lived bearer token and mint one single-use auth key:

```sh
NET=HOME
NAME=build-1
TAG="$TS_HOME_TAG"   # e.g. tag:horizon

TS_ANSWER=$(printf '%s' "$TS_HOME_CLIENT_SECRET" | curl --silent --show-error --fail \
  --data-urlencode "client_id=$TS_HOME_CLIENT_ID" \
  --data-urlencode client_secret@- \
  https://api.tailscale.com/api/v2/oauth/token)
TS_TOKEN=$(printf '%s' "$TS_ANSWER" | jq -r '.access_token')
TS_SCOPE=$(printf '%s' "$TS_ANSWER" | jq -r '.scope')
unset TS_ANSWER

# Narrow client (`auth_keys` only): ephemeral=true cleans up automatically on delete.
TS_KEY=$(printf 'Authorization: Bearer %s\n' "$TS_TOKEN" | curl --silent --show-error --fail \
  --header @- --request POST \
  --data "$(jq -nc --arg tag "$TAG" --arg desc "horizon $NAME" \
    '{capabilities:{devices:{create:{reusable:false,ephemeral:true,preauthorized:true,tags:[$tag]}}},expirySeconds:600,description:$desc}')" \
  https://api.tailscale.com/api/v2/tailnet/-/keys | jq -r '.key')
unset TS_TOKEN
```

Do not print `$TS_TOKEN` or `$TS_KEY`.

## 4. Install Tailscale on the rented machine

Minimal images (such as a RunPod `ubuntu:24.04` container) may not ship `curl`
or `ca-certificates`, so ensure both exist before running the installer:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "root@$IP" \
    'command -v curl >/dev/null 2>&1 || (export DEBIAN_FRONTEND=noninteractive; apt-get update && apt-get install -y ca-certificates curl); curl -fsSL https://tailscale.com/install.sh | sh && command -v tailscale'
```

For non-root users (`ubuntu`, `hz`, `azureuser`), prefix `apt-get` and `sh` with
`sudo -n`. Add `-p "$PORT"` when the provider uses a remapped SSH port (such as
RunPod). On containers without `systemd` or `/dev/net/tun` (such as RunPod
pods), start `tailscaled --tun=userspace-networking` manually before running
`tailscale up`.

## 5. Join over stdin and verify

As `root` (for `sudo` users, prefix `sh -c`, `tailscale`, and `rm` with `sudo -n`):

```sh
printf '%s\n' "$TS_KEY" | ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "root@$IP" '
  set -eu
  umask 077
  trap "rm -f /run/horizon-tailscale.key" EXIT HUP INT TERM
  cat > /run/horizon-tailscale.key
  tailscale up --auth-key=file:/run/horizon-tailscale.key --hostname="'"$NAME"'" \
      --advertise-tags="'"$TAG"'" --timeout=120s
'
unset TS_KEY
```

Verify the remote node's Tailscale IP and MagicDNS name by piping the JSON into
local `jq` (so the remote machine does not need `jq` installed):

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new \
    -o BatchMode=yes -o ConnectTimeout=10 "root@$IP" \
    'tailscale status --json' | jq -r '.BackendState, .Self.DNSName, .TailscaleIPs[0]'
```

If this computer is on the same tailnet, prove SSH over the Tailscale address
**before** ever closing the public `tcp/22` firewall rule.

## 6. Teardown

- For narrow (`ephemeral: true`) keys, deleting the cloud machine removes the
  ephemeral Tailscale node automatically after it goes offline.
- For wide (`devices:core`) clients with non-ephemeral nodes, look up `nodeId`
  by exact `hostname` and `tags` and delete it via `DELETE /api/v2/device/$TS_ID`
  using `curl --header @-`, then `unset TS_TOKEN`.
