#!/usr/bin/env bash
set -euo pipefail
umask 077

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BINARY=""
DOMAIN=""
STATE_DIR="/var/lib/horizon-hub"
INSTALL_PREFIX="/usr/local/bin"
SKIP_CADDY=0
DRY_RUN=0

usage() {
    cat <<'EOF'
Usage: install-hub.sh [options]

Idempotently install or upgrade horizon-hub, its hardened systemd service, and Caddy TLS config.

Options:
  --binary PATH          Path to horizon-hub binary (default: ./horizon-hub or PATH lookup)
  --domain FQDN          Public TLS hostname for Caddy (required unless --skip-caddy)
  --state-dir DIR        SQLite state directory (default: /var/lib/horizon-hub)
  --install-prefix DIR   Binary target directory (default: /usr/local/bin)
  --skip-caddy           Configure loopback systemd service only without Caddy
  --dry-run              Validate arguments and print commands without modifying the host
  -h, --help             Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --binary) BINARY="${2:-}"; shift 2 ;;
        --domain) DOMAIN="${2:-}"; shift 2 ;;
        --state-dir) STATE_DIR="${2:-}"; shift 2 ;;
        --install-prefix) INSTALL_PREFIX="${2:-}"; shift 2 ;;
        --skip-caddy) SKIP_CADDY=1; shift ;;
        --dry-run) DRY_RUN=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "install-hub.sh: unknown option '$1'" >&2; exit 2 ;;
    esac
done

check_abs_path() {
    local label="$1" val="$2"
    if [[ ! "$val" =~ ^/[A-Za-z0-9._/-]+$ ]] || [[ "$val" == *".."* ]]; then
        echo "install-hub.sh: invalid $label '$val'" >&2
        exit 2
    fi
}

check_abs_path "--state-dir" "$STATE_DIR"
check_abs_path "--install-prefix" "$INSTALL_PREFIX"

if [[ "$SKIP_CADDY" -eq 0 ]]; then
    if [[ -z "$DOMAIN" ]] || [[ ! "$DOMAIN" =~ ^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?(\.[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?)+$ ]]; then
        echo "install-hub.sh: --domain requires a valid FQDN unless --skip-caddy is set" >&2
        exit 2
    fi
fi

if [[ -z "$BINARY" ]]; then
    if [[ -x "./horizon-hub" ]]; then
        BINARY="./horizon-hub"
    elif command -v horizon-hub >/dev/null 2>&1; then
        BINARY="$(command -v horizon-hub)"
    elif [[ "$DRY_RUN" -eq 1 ]]; then
        BINARY="/tmp/horizon-hub"
    else
        echo "install-hub.sh: pass --binary PATH pointing to the horizon-hub executable" >&2
        exit 2
    fi
fi

run_cmd() {
    if [[ "$DRY_RUN" -eq 1 ]]; then
        printf '[dry-run]'
        printf ' %q' "$@"
        printf '\n'
    else
        "$@"
    fi
}

if [[ "$DRY_RUN" -eq 0 ]]; then
    if [[ "$(id -u)" -ne 0 ]]; then
        echo "install-hub.sh: must run as root (or pass --dry-run)" >&2
        exit 1
    fi
    if [[ ! -f "$BINARY" || ! -x "$BINARY" || -L "$BINARY" ]]; then
        echo "install-hub.sh: binary '$BINARY' must be an executable regular file" >&2
        exit 1
    fi
    if [[ -L "$STATE_DIR" || -L "$STATE_DIR/hub.sqlite" ]]; then
        echo "install-hub.sh: refusing symlinked state path under '$STATE_DIR'" >&2
        exit 1
    fi
fi

TARGET_BIN="$INSTALL_PREFIX/horizon-hub"
DB_PATH="$STATE_DIR/hub.sqlite"

if [[ "$DRY_RUN" -eq 1 ]] || ! id -u horizon-hub >/dev/null 2>&1; then
    run_cmd useradd --system --user-group --home-dir "$STATE_DIR" --no-create-home --shell /usr/sbin/nologin horizon-hub
fi

run_cmd install -d -o root -g root -m 0755 "$INSTALL_PREFIX"
run_cmd install -o root -g root -m 0755 "$BINARY" "$TARGET_BIN"
run_cmd install -d -o horizon-hub -g horizon-hub -m 0700 "$STATE_DIR"
run_cmd runuser -u horizon-hub -- "$TARGET_BIN" init --db "$DB_PATH"
run_cmd chmod 0600 "$DB_PATH"
run_cmd install -o root -g root -m 0644 "$SCRIPT_DIR/horizon-hub.service" /etc/systemd/system/horizon-hub.service
run_cmd systemctl daemon-reload
run_cmd systemctl enable --now horizon-hub.service

if [[ "$SKIP_CADDY" -eq 0 ]]; then
    run_cmd install -d -o root -g root -m 0755 /etc/caddy /etc/systemd/system/caddy.service.d
    run_cmd install -o root -g root -m 0644 "$SCRIPT_DIR/Caddyfile" /etc/caddy/Caddyfile
    DROPIN="/etc/systemd/system/caddy.service.d/horizon-hub.conf"
    if [[ "$DRY_RUN" -eq 1 ]]; then
        printf '[dry-run] write %s (HORIZON_HUB_DOMAIN=%s)\n' "$DROPIN" "$DOMAIN"
    else
        printf '[Service]\nEnvironment="HORIZON_HUB_DOMAIN=%s"\n' "$DOMAIN" >"$DROPIN"
        chmod 0644 "$DROPIN"
    fi
    run_cmd systemctl daemon-reload
    run_cmd systemctl enable --now caddy.service
    run_cmd systemctl reload-or-restart caddy.service
fi

cat <<EOF
horizon-hub installation ready.
Issue a single-use pairing code for a workstation with:
  sudo -u horizon-hub $TARGET_BIN create-pairing-code --db $DB_PATH --role full --name Workstation --ttl-secs 600
EOF
