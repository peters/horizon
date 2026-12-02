#!/usr/bin/env bash
set -euo pipefail

NAME="horizon-sync-hub"
LOCATION="hel1"
SERVER_TYPE="cx22"
IMAGE="ubuntu-24.04"
SSH_KEY=""
SSH_CIDR=""
CONFIRM_CREATE=0

usage() {
    cat <<'EOF'
Usage: provision-hetzner.sh [options]

Idempotently provision an EU Hetzner Cloud VM and firewall for horizon-hub.
Defaults to dry-run so no paid cloud resource is created without --confirm-create.

Options:
  --name NAME            Server name (default: horizon-sync-hub)
  --location LOC         Hetzner location (default: hel1)
  --type TYPE            Server type (default: cx22)
  --image IMAGE          OS image (default: ubuntu-24.04)
  --ssh-key KEY_NAME     Registered hcloud SSH key name or ID (required with --confirm-create)
  --ssh-cidr CIDR        Optional admin CIDR (e.g. 203.0.113.10/32) allowed on 22/tcp
  --dry-run              Print planned hcloud commands without creating resources (default)
  --confirm-create       Execute hcloud firewall and server creation
  -h, --help             Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --name) NAME="${2:-}"; shift 2 ;;
        --location) LOCATION="${2:-}"; shift 2 ;;
        --type) SERVER_TYPE="${2:-}"; shift 2 ;;
        --image) IMAGE="${2:-}"; shift 2 ;;
        --ssh-key) SSH_KEY="${2:-}"; shift 2 ;;
        --ssh-cidr) SSH_CIDR="${2:-}"; shift 2 ;;
        --dry-run) CONFIRM_CREATE=0; shift ;;
        --confirm-create) CONFIRM_CREATE=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "provision-hetzner.sh: unknown option '$1'" >&2; exit 2 ;;
    esac
done

check_slug() {
    local label="$1" val="$2"
    if [[ ! "$val" =~ ^[A-Za-z0-9._-]+$ ]]; then
        echo "provision-hetzner.sh: invalid $label '$val'" >&2
        exit 2
    fi
}

check_slug "--name" "$NAME"
check_slug "--location" "$LOCATION"
check_slug "--type" "$SERVER_TYPE"
check_slug "--image" "$IMAGE"
[[ -z "$SSH_KEY" ]] || check_slug "--ssh-key" "$SSH_KEY"

if [[ -n "$SSH_CIDR" ]] && [[ ! "$SSH_CIDR" =~ ^[0-9a-fA-F:./]+$ ]]; then
    echo "provision-hetzner.sh: invalid --ssh-cidr '$SSH_CIDR'" >&2
    exit 2
fi

FW_NAME="${NAME}-fw"

run_hcloud() {
    if [[ "$CONFIRM_CREATE" -eq 0 ]]; then
        printf '[dry-run] hcloud'
        printf ' %q' "$@"
        printf '\n'
    else
        hcloud "$@"
    fi
}

if [[ "$CONFIRM_CREATE" -eq 1 ]]; then
    if [[ -z "$SSH_KEY" ]]; then
        echo "provision-hetzner.sh: --ssh-key is required with --confirm-create" >&2
        exit 2
    fi
    if ! command -v hcloud >/dev/null 2>&1; then
        echo "provision-hetzner.sh: hcloud CLI not found on PATH" >&2
        exit 1
    fi
fi

if [[ "$CONFIRM_CREATE" -eq 0 ]] || ! hcloud firewall describe "$FW_NAME" >/dev/null 2>&1; then
    run_hcloud firewall create --name "$FW_NAME"
fi

run_hcloud firewall add-rule "$FW_NAME" --direction in --protocol tcp --port 443 \
    --source-ips 0.0.0.0/0 --source-ips ::/0 --description "Horizon Sync TLS" || true

if [[ -n "$SSH_CIDR" ]]; then
    run_hcloud firewall add-rule "$FW_NAME" --direction in --protocol tcp --port 22 \
        --source-ips "$SSH_CIDR" --description "Restricted admin SSH" || true
fi

SSH_ARGS=()
[[ -z "$SSH_KEY" ]] || SSH_ARGS=(--ssh-key "$SSH_KEY")

if [[ "$CONFIRM_CREATE" -eq 0 ]] || ! hcloud server describe "$NAME" >/dev/null 2>&1; then
    run_hcloud server create --name "$NAME" --location "$LOCATION" --type "$SERVER_TYPE" \
        --image "$IMAGE" --firewall "$FW_NAME" "${SSH_ARGS[@]}"
fi

if [[ "$CONFIRM_CREATE" -eq 0 ]]; then
    echo "Dry-run complete. Re-run with --ssh-key <key> --confirm-create to create paid resources."
else
    IPV4="$(hcloud server ip "$NAME")"
    printf 'Server %s ready at %s (firewall %s).\n' "$NAME" "$IPV4" "$FW_NAME"
    printf 'Next: copy horizon-hub + deploy/horizon-hub/ and run sudo ./install-hub.sh --domain <fqdn>\n'
fi
