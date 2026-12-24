# Self-Hosted Sync Hub Guide (Advanced Setup)

This guide covers **Advanced setup** with a separate `horizon-hub` program. Use
it when your computers do not share a tailnet and connect through an SSH tunnel
or a TLS reverse proxy.

For the standard three-step setup with one **home** and one or more **away
devices** on a tailnet, read [the Device Sync guide](device-sync.md) instead.
Standard Device Sync runs the hub inside the Horizon process of the home and
needs no separate `horizon-hub` installation.

A setup with `sync.hub_url` and a separate hub continues to work unchanged
after an update. On a fresh installation, click **Sync** in the toolbar and
select **Advanced setup** at the bottom of **Device Sync** to open the **Hub
URL** form (or set `sync.guided_setup: false` or `HORIZON_SYNC_GUIDED_SETUP=0`
to open it directly). Until a role or a **Hub URL** is set, Horizon starts no
sync worker thread, opens no sync socket, and writes no sync file on disk.

## 1. Architecture overview

- **`horizon-hub`** (`crates/horizon-hub`) runs as the unprivileged system user
  `horizon-hub` and listens on `127.0.0.1:8787`. It stores SHA-256 credential
  digests, node catalogs, sanitized SGR lines, latest screens, and input queues
  in `/var/lib/horizon-hub/hub.sqlite` (`0600`).
- **Caddy** (`deploy/horizon-hub/Caddyfile`) ends TLS on `443/tcp` (ACME
  TLS-ALPN-01), forwards `/sync` to `127.0.0.1:8787`, and returns HTTP `404`
  for every other path.
- **Transport**: Horizon's sync subscriber and publisher use `ws://`
  (`crates/horizon-core/src/config/sync.rs`). Reach a separate hub over an
  encrypted tunnel so `sync.hub_url` points to a local or private `ws://`
  address:
  - **SSH local port forward** to `127.0.0.1:8787`:
    ```bash
    ssh -N -L 127.0.0.1:8787:127.0.0.1:8787 admin@hub.example.com
    ```
    Then set **Hub URL** in **Advanced setup** to `ws://127.0.0.1:8787/sync`.
  - **Encrypted VPN** (WireGuard or Tailscale) or a **local TLS forwarder**
    connected to Caddy `https://sync.example.com:443/sync` on `127.0.0.1:8787`.

## 2. Provision an EU Hetzner VM (optional)

`deploy/horizon-hub/provision-hetzner.sh` makes an EU Hetzner Cloud VM (default
`hel1`, `cx22`, `ubuntu-24.04`) and a firewall that opens `443/tcp` (plus
optional `22/tcp` for one CIDR). The script runs in `--dry-run` mode by default
and makes no paid resource without `--confirm-create`.

1. Preview the commands without paid resources:

   ```bash
   ./deploy/horizon-hub/provision-hetzner.sh \
     --name horizon-sync-hub \
     --location hel1 \
     --ssh-cidr 203.0.113.10/32
   ```

   Result: The script prints the planned Hetzner commands and makes no VM.

> **CAUTION:** RENT A PAID VM ONLY WHEN YOU NEED ONE. Hetzner bills the server
> until you delete it.

2. Create the VM and firewall:

   ```bash
   ./deploy/horizon-hub/provision-hetzner.sh \
     --name horizon-sync-hub \
     --location hel1 \
     --ssh-key workstation-key \
     --ssh-cidr 203.0.113.10/32 \
     --confirm-create
   ```

   Result: Hetzner provisions the VM and applies the firewall rules.

## 3. Install or upgrade `horizon-hub`

Update a separate hub before the homes that use it. A newer home sends a large
conversation in more chunks than a hub of an older version keeps. The hub then
drops a part of them, and the conversation can open late on a slow link. A newer
hub with an older home works as before.

On a Debian or Ubuntu Linux computer that ends public TLS on `443/tcp`, install
`caddy` and its `caddy.service` unit one time before `install-hub.sh --domain`:

1. Install Caddy:

   ```bash
   sudo apt-get update && sudo apt-get install -y caddy
   ```

   Result: Both `caddy` and `caddy.service` are present on the computer.

2. Build `horizon-hub`:

   ```bash
   cargo build --release -p horizon-hub
   ```

3. Copy `target/release/horizon-hub` and `deploy/horizon-hub/` to the Linux
   computer.
4. Preview the install without root:

   ```bash
   ./deploy/horizon-hub/install-hub.sh --dry-run --domain sync.example.com
   ```

   Result: `install-hub.sh` checks the paths and prints the planned steps.

5. Install or upgrade `horizon-hub` with Caddy TLS on `443/tcp`:

   ```bash
   sudo ./deploy/horizon-hub/install-hub.sh \
     --binary ./horizon-hub \
     --domain sync.example.com
   ```

   Result: The script installs the binary, writes the unit files, and restarts
   active services.

6. If your computers connect only through SSH or WireGuard without Caddy, run:

   ```bash
   sudo ./deploy/horizon-hub/install-hub.sh \
     --binary ./horizon-hub \
     --skip-caddy
   ```

   Result: `horizon-hub.service` listens on `127.0.0.1:8787` only.

7. Examine the service status:

   ```bash
   sudo systemctl status horizon-hub.service
   ```

   Result: `horizon-hub.service` shows `active`.

## 4. Pair a workstation through Advanced setup

> **CAUTION:** SEND A PAIRING CODE OR BEARER TOKEN ONLY TO YOUR OWN COMPUTER.
> A **Full access** credential allows terminal input and panel actions.

1. On the hub computer, make a single-use eight-character pairing code (pass
   `--role view-and-approve` for a **View & approve** away device):

   ```bash
   sudo -u horizon-hub /usr/local/bin/horizon-hub create-pairing-code \
     --db /var/lib/horizon-hub/hub.sqlite \
     --role full \
     --name "home-desktop" \
     --ttl-secs 600
   ```

   Result: `horizon-hub` prints `pairing_code=...` (10 minutes by default, up
   to 1 hour). After 20 failed pairing code attempts, the hub cancels all
   active pairing codes at once.

2. In Horizon on your computer, click **Sync** in the toolbar.
3. Click **Advanced setup** at the bottom of **Device Sync**.

   Result: The **Advanced setup** form opens.

4. Type your `ws://` **Hub URL** (for example `ws://127.0.0.1:8787/sync` over
   your SSH tunnel).
5. Select **Full access** or **View & approve**.
6. Paste the `pairing_code=...` value into **Single-use pairing code**.
7. Click **Pair & Connect**.

   Result: Horizon redeems the pairing code, saves the bearer token in
   `~/.horizon/sync-bearer-token` (`0600`, never in `settings.sqlite`), and
   starts sync.

8. If you need a separate node token on a publisher node, issue one on the hub
   computer:

   ```bash
   sudo -u horizon-hub /usr/local/bin/horizon-hub issue-token \
     --db /var/lib/horizon-hub/hub.sqlite \
     --role full \
     --node-id home-desktop \
     --name "home-desktop"
   ```

   Result: `horizon-hub` prints a bearer token bound to `home-desktop`. Save it
   to `~/.horizon/sync-node-token` (`0600`) or `HORIZON_SYNC_NODE_TOKEN`.

## 5. List, revoke, or unpair a device

- List all registered devices (active and revoked):

  ```bash
  sudo -u horizon-hub /usr/local/bin/horizon-hub list-devices \
    --db /var/lib/horizon-hub/hub.sqlite
  ```

> **CAUTION:** REVOKE ONLY THE DEVICE THAT YOU WANT TO DISCONNECT. Revocation
> cancels its token, marks owned nodes offline, and closes its live sessions.

- Revoke a device at once:

  ```bash
  sudo -u horizon-hub /usr/local/bin/horizon-hub revoke-device \
    --db /var/lib/horizon-hub/hub.sqlite \
    --device-id dev-0123456789ab
  ```

- Unpair from Horizon: open **Device Sync** and click **Unpair** to close
  transient mirror panels and delete `~/.horizon/sync-bearer-token`.
- Hide the toolbar **Sync** button completely: set `HORIZON_SYNC_V2=0` (or
  `sync.enabled: false`).

## 6. Back up or replace `hub.sqlite`

- **Backups**: `/var/lib/horizon-hub/hub.sqlite` uses WAL mode (`0600`). Back
  it up with `sqlite3 /var/lib/horizon-hub/hub.sqlite ".backup '/var/backups/hub.sqlite'"`
  and keep mode `0600` on the backup file.
- **Database replacement**: each initialized `hub.sqlite` makes a random
  `store_id` UUID in its `meta` table. When you replace `hub.sqlite` and issue
  new credentials, publishers and away devices detect the new
  `Welcome.store_id`. They reset watermarks, clear stale `sync-cache-*.sqlite`
  rows and outboxes, and converge again without manual cache deletion.
