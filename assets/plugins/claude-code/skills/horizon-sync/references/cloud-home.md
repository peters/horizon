# Renting and setting up a cloud Horizon Home over Tailscale

Use this reference together with [the skill](../SKILL.md) and the
`horizon-machines` skill when the person asks you to rent a cloud computer,
attach it to Tailscale, and turn it into an always-on Horizon Home.

## 1. Check local preconditions (read-only)

Run read-only checks on this computer first:

1. **Provider CLIs** (from `horizon-machines`): check which of `hcloud`, `aws`,
   `gcloud`, or `az` are installed and authenticated. Never ask the person to
   paste API keys or modify global CLI defaults.
2. **Existing managed machines**: call `machine` with `operation: "list"` (or
   read `${HORIZON_HOME:-$HOME/.horizon}/machines.json`) and list existing
   `horizon-managed=true` cloud resources so you never rent a duplicate.
3. **Local Tailscale status (read-only)**:

   ```sh
   tailscale status --json | jq -r '.BackendState, .Self.HostName, .Self.Tags'
   ```

   On macOS, fall back to `/Applications/Tailscale.app/Contents/MacOS/Tailscale`
   when `tailscale` is not on `PATH`. Never run `tailscale up`, `down`, `login`,
   `logout`, `switch`, or `set` on this computer.
4. **Tailscale join mode**: check whether `TS_<NET>_CLIENT_ID`,
   `TS_<NET>_CLIENT_SECRET`, and `TS_<NET>_TAG` are already exported in the
   shell (check presence only with `[ -n "${TS_HOME_CLIENT_ID:-}" ]`; never
   print values):
   - If **not set**, plan to use **Path A (interactive browser login URL)** in
     step 4 — it requires zero Tailscale OAuth setup and joins the VM directly
     to the person's user account (`autogroup:member`) with no ACL edits needed
     on standard personal tailnets.
   - If **set**, offer **Path B (automated OAuth auth key over stdin)** from
     `horizon-machines`'s `tailscale` reference.

## 2. Choose a full-kernel VM and confirm before creating

An always-on Horizon Home needs a real Linux kernel TUN device (`/dev/net/tun`)
so `horizon home` can bind the Tailscale IP directly, plus `systemd` so the home
survives SSH logout and reboots:

| Provider | CLI | Fits always-on Horizon Home? | Notes |
|---|---|---|---|
| Hetzner Cloud | `hcloud` | Yes (recommended) | Fast Ubuntu 24.04 x86_64 VMs with full `systemd` + `/dev/net/tun` |
| AWS EC2 | `aws` | Yes | Ubuntu 24.04 x86_64 (`t3`/`c7i` etc.) with full `systemd` + `/dev/net/tun` |
| Google Cloud | `gcloud` | Yes | Ubuntu 24.04 x86_64 Compute Engine VM with full `systemd` + `/dev/net/tun` |
| Azure | `az` | Yes | Ubuntu 24.04 x86_64 VM with full `systemd` + `/dev/net/tun` |
| RunPod | `runpodctl` | Not recommended for always-on Home | Containers lack `systemd` and `/dev/net/tun` (Tailscale userspace networking cannot bind a kernel tailnet IP directly); use RunPod for GPU workloads via `horizon-machines` instead |

Pick an **x86_64** Ubuntu 24.04 image when you want to install the pre-built
`horizon-linux-x64.tar.gz` release binary without compiling Rust. Present the
exact provider, region/zone, machine type (vCPU, RAM, disk), estimated price
reported by the CLI (or state that the CLI reported no price), and lowercase
machine name (`[a-z0-9-]{1,40}`, for example `horizon-home-1`). Wait for
explicit confirmation before creating anything.

## 3. Rent, secure, and register the VM

Follow the `horizon-machines` skill and its matching provider reference:

1. Generate one dedicated `ed25519` keypair (`~/.ssh/horizon-machine-<name>`)
   and isolated `known_hosts` file (`~/.ssh/horizon-machine-<name>.known_hosts`).
2. Create the cloud firewall/security group allowing **inbound `tcp/22` only**.
   **Never open port `8787` on the public cloud firewall** — Device Sync runs
   strictly over Tailscale.
3. Create the Ubuntu 24.04 x86_64 VM tagged with `horizon-managed=true` and
   `horizon-machine=<name>`.
4. Poll SSH with `-i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none
   -o UserKnownHostsFile="$KNOWN_HOSTS" -o StrictHostKeyChecking=accept-new
   -o BatchMode=yes`.
5. Once SSH answers, confirm `PasswordAuthentication no` (`sshd -T`) and ensure
   `tmux` and `curl` + `ca-certificates` are installed.
6. Register the machine with the `machine` MCP tool (`operation: "set"`) so it
   appears in Horizon's **Machines** sidebar.

## 4. Join the VM to Tailscale

Install Tailscale on the VM first (prefix `apt-get` and `sh` with `sudo -n` for
non-root users such as `ubuntu`, `hz`, or `azureuser`):

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o BatchMode=yes \
    "$USER_AT_HOST" \
    'command -v curl >/dev/null 2>&1 || (export DEBIAN_FRONTEND=noninteractive; sudo -n apt-get update && sudo -n apt-get install -y ca-certificates curl); curl -fsSL https://tailscale.com/install.sh | sudo -n sh && command -v tailscale'
```

(Drop `sudo -n` when connecting as `root`.)

Then join using **Path A** or **Path B**:

### Path A — Interactive browser login (zero OAuth or ACL setup)

Best when the person has Tailscale installed locally and no `TS_<NET>_*` OAuth
env vars are configured. Run `tailscale up` in the background on the VM and
print its one-time login URL so the person clicks **Connect** once:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o BatchMode=yes \
    "$USER_AT_HOST" \
    'sudo -n tailscale up --hostname="'"$NAME"'" --qr=false --timeout=180s'
```

Send the `https://login.tailscale.com/a/...` link to the person and wait for
`tailscale up` to exit `0`. Because the VM joins under the person's own account
(`autogroup:member`), standard personal tailnets immediately allow `tcp:22` and
`tcp:8787` with zero ACL edits.

### Path B — Automated OAuth auth key over stdin

When `TS_<NET>_CLIENT_ID`, `TS_<NET>_CLIENT_SECRET`, and `TS_<NET>_TAG` are
already exported, follow `horizon-machines`'s `tailscale` reference:
- Keep the OAuth secret strictly on this computer and deliver the single-use
  auth key over `ssh` stdin into a `0600` file under `/run` removed by a `trap`.
- For a long-lived Horizon Home that should survive reboots/offline periods,
  consider `"ephemeral": false` (if the person's OAuth client has `devices:core`
  for later cleanup) or keep `"ephemeral": true` for auto-cleanup on delete.
- Confirm the tailnet ACL policy grants `tcp:22` and `tcp:8787` from
  `autogroup:member` (or the away devices' tag) to `$TAG`:

  ```json
  {"src": ["autogroup:member"], "dst": ["tag:horizon"], "ip": ["tcp:22", "tcp:8787"]}
  ```

### Verify Tailscale and update the `machine` entry

Read the VM's Tailscale IPv4 and MagicDNS name locally via `jq`:

```sh
TS_JSON=$(ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o BatchMode=yes \
    "$USER_AT_HOST" 'tailscale status --json')
TS_STATE=$(printf '%s' "$TS_JSON" | jq -r '.BackendState')
TS_DNS=$(printf '%s' "$TS_JSON" | jq -r '.Self.DNSName | sub("\\.$"; "")')
TS_IP=$(printf '%s' "$TS_JSON" | jq -r '.TailscaleIPs | map(select(contains("."))) | first // empty')
```

Confirm `$TS_STATE` is `Running`. If the person wants to close public `tcp/22`
afterward, first prove SSH works directly to `$TS_IP`, update `machine` (`set`)
to use `$TS_IP`, and only then remove the public `tcp/22` rule in the cloud
firewall.

Before the first device pairs, make sure that the tailnet name of the VM is
final. Each paired device saves the MagicDNS name (`$TS_DNS`), and a later
change of the name breaks each pairing. Ask the person to lock the name in the
Tailscale admin console
([move-home](move-home.md#set-and-lock-the-tailnet-name-of-the-home)).

## 5. Install `horizon` (verified checksum or source fallback)

The Linux x64 `horizon` binary links only `libc`, `libm`, `libz`, and `libgcc_s`
— no Wayland, X11, Vulkan, or desktop packages are required to run
`horizon home` on a headless server.

### Option 1 — Pre-built GitHub Release binary (preferred)

Download `horizon-linux-x64.tar.gz` and `SHA256SUMS.txt` on the VM, verify the
SHA-256 digest before extracting, install atomically into `~/.local/bin/horizon`,
and verify `horizon home --help`:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o BatchMode=yes \
    "$USER_AT_HOST" sh -s <<'EOF'
set -eu
TMP=$(mktemp -d)
trap 'rm -rf "$TMP"' EXIT HUP INT TERM
BASE="https://github.com/peters/horizon/releases/latest/download"
curl -fsSL "$BASE/horizon-linux-x64.tar.gz" -o "$TMP/horizon-linux-x64.tar.gz"
curl -fsSL "$BASE/SHA256SUMS.txt" -o "$TMP/SHA256SUMS.txt"
(cd "$TMP" && awk '$2 == "horizon-linux-x64.tar.gz" { print }' SHA256SUMS.txt > check.sha256 && test -s check.sha256 && sha256sum -c check.sha256)
tar -xzf "$TMP/horizon-linux-x64.tar.gz" -C "$TMP" horizon
mkdir -p "$HOME/.local/bin"
install -m 0755 "$TMP/horizon" "$HOME/.local/bin/horizon.new"
mv "$HOME/.local/bin/horizon.new" "$HOME/.local/bin/horizon"
"$HOME/.local/bin/horizon" home --help >/dev/null
EOF
```

### Option 2 — Pre-release / source fallback

If the latest published GitHub Release predates `horizon home` (for example
`v0.2.7`, where `horizon home --help` fails), choose the cleanest verified path:

1. **Copy a compatible local build** (fastest when this computer is Linux x64
   with a compatible `glibc` version and already has a fresh `main` release
   binary): upload to `~/.local/bin/horizon.new`, verify
   `ldd ~/.local/bin/horizon.new | grep "not found"` is empty, `chmod 0755`,
   and atomically `mv ~/.local/bin/horizon.new ~/.local/bin/horizon`.
2. **Build from source on the VM** (with the person's confirmation): install
   Rust (`>= 1.95`), `git-lfs`, and the Linux build headers listed in
   `AGENTS.md`, clone `https://github.com/peters/horizon.git`, run
   `git lfs pull && cargo build --release -p horizon-ui`, and install
   `target/release/horizon` atomically to `~/.local/bin/horizon`.

Never copy local `~/.ssh` keys, cloud credentials, `.env` files, or keyrings
onto the VM. For remote browser providers on the VM, set them up after pairing
through **Settings → Home → Secrets** and **Home → Connections** (step 6).
Install extra tools on the VM (`git`, coding agent CLIs) only when the person
asks.

## 6. Start `horizon home`, enable linger, and prove reachability

Set a short OS host name on the VM before the first `horizon home`, for
example the tailnet name of the home:

```sh
sudo hostnamectl set-hostname <home-name>
```

Horizon takes the name of the home from the OS host name. `/sync/probe` gives
this name to each device in the tailnet that asks, before a pairing. The
default host name of a cloud VM can be a long name that contains the name of
the cloud project. A long name also does not fit in **Device Sync**.

Start the home service on the VM:

```sh
ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
    -o UserKnownHostsFile="$KNOWN_HOSTS" -o BatchMode=yes \
    "$USER_AT_HOST" '
  set -eu
  "$HOME/.local/bin/horizon" home
  if [ "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null || echo no)" != "yes" ]; then
    loginctl enable-linger "$USER" 2>/dev/null || sudo -n loginctl enable-linger "$USER" || true
  fi
  echo "LINGER=$(loginctl show-user "$USER" -p Linger --value 2>/dev/null || echo unknown)"
  ss -tln | grep ":8787 " || true
'
```

Check three facts before replying to the person:

1. **Listener scope (`SYNC-52`):** `ss -tln` shows `127.0.0.1:8787` and the
   Tailscale IP(s) only — never `0.0.0.0:8787`.
2. **Linger enabled:** `LINGER=yes` and
   `systemctl --user is-active horizon-home.service` is `active` so the home
   stays alive after SSH disconnects and reboots.
3. **Live tailnet reachability from this computer:**

   ```sh
   curl -fsS --max-time 3 "http://$TS_IP:8787/sync/probe"
   ```

   Expect HTTP `200` JSON (`{"horizon_sync_probe":1,"protocol_version":2,...}`).
   If it times out, report the exact Tailscale ACL rule needed (`tcp:8787` from
   this device's identity/tag to the home's tag) instead of telling the person
   to pair into a blocked port.

Then install the nightly update of the agent programs on the VM, as
described in
[Keep the agent programs up to date](../SKILL.md#keep-the-agent-programs-up-to-date).
Run its verification steps before you continue.

Then check the automatic security updates of the VM, and offer Ubuntu Pro
with Livepatch to the person, as described in
[Keep the operating system up to date](../SKILL.md#keep-the-operating-system-up-to-date).

Finally, give the person:
- the home name (`$NAME`) and tailnet address (`$TS_DNS` / `$TS_IP`),
- the 8-character single-use pairing code (valid 10 minutes) and
  `horizon://pair?...` link,
- the one-step UI action: **Sync → Connect to a home → select `$NAME` → type the
  pairing code → Pair & Connect**.

Once the person pairs, ask this checklist question: **Remote browser providers
(for example BrowserStack Automate): does this cloud home need them? If yes,
set up the profile and the credential now.** Ask the same for app tests.
Follow [Check test accounts on the home](../SKILL.md#check-test-accounts-on-the-home)
to save the pair in **Settings → Home → Secrets**, approve it in **Home →
Connections** with **Keep access after restart** (`horizon-web-tests`), check
`browser_provider_usage` (and, with permission, one remote `browser_create` to
`ready` and `browser_close`), and include the explicit **Remote browser
provider** and **App tests** result lines in the handover report even if the
person deliberately skipped setup. Never copy the desktop keyring to the VM,
write a plaintext environment file, or edit `settings.sqlite` by hand.

## 7. Tear down cleanly with proof

Wait for explicit confirmation before deleting the cloud home. Then:

1. Stop the home cleanly and remove its `systemd` unit on the VM:

   ```sh
   ssh -i "$KEY_PATH" -o IdentitiesOnly=yes -o IdentityAgent=none \
       -o UserKnownHostsFile="$KNOWN_HOSTS" -o BatchMode=yes \
       "$USER_AT_HOST" '"$HOME/.local/bin/horizon" home stop || true'
   ```

2. Follow the provider's delete-in-dependency-order and post-delete verification
   steps in `horizon-machines` (VM before firewall/key) to prove zero remaining
   `horizon-machine=<name>` resources.
3. If the VM used a non-ephemeral Tailscale node (`Path A` or `ephemeral: false`),
   remind the person to remove the offline node in the Tailscale admin console
   (or remove it via API only if authorized with `devices:core`).
4. Remove the machine from Horizon (`machine` with `operation: "remove"`,
   `name: "<name>"`) and delete `"$KEY_PATH"`, `"$KEY_PATH.pub"`, and
   `"$KNOWN_HOSTS"`.
