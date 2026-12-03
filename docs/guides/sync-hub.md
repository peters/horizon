# Self-Hosted Sync Hub Guide

Horizon Sync v2 synchronizes workspaces, terminal scrollback, live screen state, and authorized input across paired Horizon workstations through a private `horizon-hub` instance that you control.

By default, Horizon ships with the toolbar **Sync** control enabled, guided setup on (`sync.guided_setup: true`, **Make this the home** / **Connect to a home**), and `sync.hub_url` empty. Until you make this computer the home, pair with a home, or configure a Hub URL, Horizon spawns zero sync background threads, opens zero network sockets, and creates zero sync token or cache files on disk.

## 1. Architecture Overview

- **`horizon-hub`** (`crates/horizon-hub`) runs as a dedicated unprivileged user (`horizon-hub`), binds loopback `127.0.0.1:8787`, and stores SHA-256 credential digests, per-node catalogs, sanitized SGR scrollback lines, latest screens, and deduplicated input queues in `/var/lib/horizon-hub/hub.sqlite` (`0600`).
- **Caddy** (`deploy/horizon-hub/Caddyfile`) terminates TLS (`443/tcp`, ACME TLS-ALPN-01) and reverse-proxies `/sync` to `127.0.0.1:8787`, returning HTTP `404` for every other path.
- **Workstation transport**: Horizon's built-in sync client speaks `ws://` (`crates/horizon-core/src/config/sync.rs`). Connect each workstation to a remote Hub over an encrypted overlay or local tunnel so `sync.hub_url` points to a local or private `ws://` endpoint:
  - **SSH local port forward** (direct to loopback `127.0.0.1:8787`):
    ```bash
    ssh -N -L 127.0.0.1:8787:127.0.0.1:8787 admin@hub.example.com
    ```
    Then set **Hub URL** in Horizon to `ws://127.0.0.1:8787/sync`.
  - **Encrypted mesh / VPN** (WireGuard or Tailscale) or a **local TLS-to-loopback forwarder** terminating against Caddy `https://<domain>:443/sync` and listening on `127.0.0.1:8787`.

## 2. Provisioning an EU Hetzner VM (Optional)

`deploy/horizon-hub/provision-hetzner.sh` creates an EU Hetzner Cloud server (default `hel1`, `cx22`, `ubuntu-24.04`) and a firewall opening `443/tcp` (plus optional restricted admin `22/tcp`). It defaults to `--dry-run` so no paid cloud resource is created without `--confirm-create`:

```bash
# Preview commands without creating paid resources:
./deploy/horizon-hub/provision-hetzner.sh --name horizon-sync-hub --location hel1 --ssh-cidr 203.0.113.10/32

# Execute creation after reviewing the plan:
./deploy/horizon-hub/provision-hetzner.sh \
  --name horizon-sync-hub \
  --location hel1 \
  --ssh-key my-workstation-key \
  --ssh-cidr 203.0.113.10/32 \
  --confirm-create
```

## 3. Installing or Upgrading `horizon-hub`

On a fresh Ubuntu 24.04 or Debian host that will terminate public TLS on `443/tcp`, install the `caddy` package and its `caddy.service` unit once before running `install-hub.sh --domain ...` (`install-hub.sh` verifies that both `caddy` and `caddy.service` exist before changing the host):

```bash
sudo apt-get update && sudo apt-get install -y caddy
```

Build `horizon-hub` (`cargo build --release -p horizon-hub`), copy `target/release/horizon-hub` and `deploy/horizon-hub/` to the Linux host, and run `install-hub.sh` (re-running `install-hub.sh` upgrades the binary, updates unit files, and restarts active services cleanly):

```bash
# Validate paths and preview actions without root:
./deploy/horizon-hub/install-hub.sh --dry-run --domain sync.example.com

# Install or upgrade on the host (with Caddy TLS on 443/tcp):
sudo ./deploy/horizon-hub/install-hub.sh --binary ./horizon-hub --domain sync.example.com

# Or install loopback-only when workstations connect over SSH / WireGuard:
sudo ./deploy/horizon-hub/install-hub.sh --binary ./horizon-hub --skip-caddy
```

Verify service health:

```bash
sudo systemctl status horizon-hub.service
```

## 4. Pairing a Desktop Workstation

1. Issue a single-use pairing code on the Hub host (valid for 10 minutes by default, capped at 1 hour):

   ```bash
   sudo -u horizon-hub /usr/local/bin/horizon-hub create-pairing-code \
     --db /var/lib/horizon-hub/hub.sqlite \
     --role full \
     --name "Studio Workstation" \
     --ttl-secs 600
   ```

   Use `--role view-and-approve` for secondary workstations that should view mirrored terminals and approve/reject active prompts without sending arbitrary `RawBytes` terminal input.

2. In Horizon on your workstation:
   - Click **Sync** in the top toolbar to open **Device Sync**, then click **Advanced setup** at the bottom of the popover to open the separate-hub form (existing separate-hub setups with `sync.hub_url` set, or installs with `sync.guided_setup: false` or `HORIZON_SYNC_GUIDED_SETUP=0`, open the separate-hub form directly).
   - Enter the `ws://` **Hub URL** (for example `ws://127.0.0.1:8787/sync` over your encrypted tunnel), choose **Full access** or **View & approve**, paste the `pairing_code=...` value into **Single-use pairing code**, and click **Pair & Connect**.
   - Horizon redeems the single-use code during the WebSocket upgrade, stores the resulting bearer token in `~/.horizon/sync-bearer-token` (`0600`, never in `settings.sqlite`), and begins syncing workspaces and panels.

3. For headless or pre-provisioned publisher nodes that also run a subscriber, issue a dedicated node token:

   ```bash
   sudo -u horizon-hub /usr/local/bin/horizon-hub issue-token \
     --db /var/lib/horizon-hub/hub.sqlite \
     --role full \
     --node-id studio-box \
     --name "Studio Box"
   ```

   Save the printed token to `~/.horizon/sync-node-token` (`chmod 0600 ~/.horizon/sync-node-token`) or pass `HORIZON_SYNC_NODE_TOKEN` in the process environment.

## 5. Device Listing, Revocation, and Disabling Sync

- **List registered devices** (active and revoked):

  ```bash
  sudo -u horizon-hub /usr/local/bin/horizon-hub list-devices --db /var/lib/horizon-hub/hub.sqlite
  ```

- **Revoke a device immediately** (marks its token revoked, marks owned nodes offline, and drops active sessions on the next frame check or restart):

  ```bash
  sudo -u horizon-hub /usr/local/bin/horizon-hub revoke-device \
    --db /var/lib/horizon-hub/hub.sqlite \
    --device-id dev-0123456789ab
  ```

- **Unpair from Horizon**: open **Device Sync** and click **Unpair** to close transient mirror panels and delete `~/.horizon/sync-bearer-token`.
- **Force-disable Sync v2 UI**: set `HORIZON_SYNC_V2=0` (or `sync.enabled: false`) to hide the toolbar **Sync** button completely.

## 6. Backup and `store_id` Rollover

- **Backups**: `/var/lib/horizon-hub/hub.sqlite` uses WAL mode (`0600`). Back it up with `sqlite3 /var/lib/horizon-hub/hub.sqlite ".backup '/var/backups/hub.sqlite'"` while preserving `0600` permissions.
- **Database replacement / rotation**: every initialized `hub.sqlite` generates a random `store_id` UUID (`meta` table). If you initialize a fresh `hub.sqlite` and issue new credentials, connected publishers and subscribers detect the new `Welcome.store_id`, automatically reset publisher watermarks, wipe stale local `sync-cache-*.sqlite` state and pending outboxes, and re-converge cleanly without manual cache deletion.
