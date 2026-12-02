#!/usr/bin/env bash
set -euo pipefail

CYCLES=2
INTERVAL_SECS=30
BLACKOUT_SECS=5
DRY_RUN=0
HUB_NS="hz-sync-hub-$$"
EDGE_NS="hz-sync-edge-$$"
VETH_HUB="veth-h-$$"
VETH_EDGE="veth-e-$$"
WORK_DIR=""
HUB_PID=""
FLAP_PID=""

usage() {
    cat <<'EOF'
Usage: scripts/qualify-sync-netem.sh [options]

Run Sync v2 qualification across real Linux network namespaces and kernel tc netem:
  - 150ms +- 20ms delay in each direction (300ms RTT) and 2% packet loss
  - Periodic 5s 100%-loss blackouts every 30s across 2 PTY publishers + Hub + Subscriber

Options:
  --cycles N          Number of periodic blackout cycles (default: 2)
  --interval-secs N   Healthy interval before each blackout in seconds (default: 30)
  --blackout-secs N   Blackout duration in seconds (default: 5)
  --dry-run           Print ip netns, tc netem, and cargo commands without root/CAP_NET_ADMIN
  -h, --help          Show this help
EOF
}

while [[ $# -gt 0 ]]; do
    case "$1" in
        --cycles) CYCLES="${2:-}"; shift 2 ;;
        --interval-secs) INTERVAL_SECS="${2:-}"; shift 2 ;;
        --blackout-secs) BLACKOUT_SECS="${2:-}"; shift 2 ;;
        --dry-run) DRY_RUN=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "qualify-sync-netem.sh: unknown option '$1'" >&2; exit 2 ;;
    esac
done

for num in "$CYCLES" "$INTERVAL_SECS" "$BLACKOUT_SECS"; do
    if [[ ! "$num" =~ ^[0-9]+$ ]] || [[ "$num" -lt 1 ]]; then
        echo "qualify-sync-netem.sh: numeric options must be positive integers" >&2
        exit 2
    fi
done

run_cmd() {
    if [[ "$DRY_RUN" -eq 1 ]]; then
        printf '[dry-run]'
        printf ' %q' "$@"
        printf '\n'
    else
        "$@"
    fi
}

cleanup() {
    if [[ "$DRY_RUN" -eq 1 ]]; then
        return
    fi
    [[ -z "$FLAP_PID" ]] || kill "$FLAP_PID" >/dev/null 2>&1 || true
    [[ -z "$HUB_PID" ]] || kill "$HUB_PID" >/dev/null 2>&1 || true
    ip netns del "$EDGE_NS" >/dev/null 2>&1 || true
    ip netns del "$HUB_NS" >/dev/null 2>&1 || true
    [[ -z "$WORK_DIR" ]] || rm -rf "$WORK_DIR"
}
trap cleanup EXIT

TOTAL_SECS=$(( CYCLES * (INTERVAL_SECS + BLACKOUT_SECS) + 6 ))

if [[ "$DRY_RUN" -eq 0 ]]; then
    if [[ "$(id -u)" -ne 0 ]]; then
        echo "qualify-sync-netem.sh: root / CAP_NET_ADMIN required for ip netns + tc netem (or pass --dry-run)" >&2
        exit 1
    fi
    for req in ip tc cargo; do
        if ! command -v "$req" >/dev/null 2>&1; then
            echo "qualify-sync-netem.sh: missing required command '$req'" >&2
            exit 1
        fi
    done
    WORK_DIR="$(mktemp -d /tmp/hz-sync-netem.XXXXXX)"
    chmod 0700 "$WORK_DIR"
else
    WORK_DIR="/tmp/hz-sync-netem.dryrun"
fi

run_cmd cargo build -p horizon-hub --tests -p horizon-core
run_cmd ip netns add "$HUB_NS"
run_cmd ip netns add "$EDGE_NS"
run_cmd ip link add "$VETH_HUB" type veth peer name "$VETH_EDGE"
run_cmd ip link set "$VETH_HUB" netns "$HUB_NS"
run_cmd ip link set "$VETH_EDGE" netns "$EDGE_NS"
run_cmd ip netns exec "$HUB_NS" ip addr add 10.209.0.1/30 dev "$VETH_HUB"
run_cmd ip netns exec "$EDGE_NS" ip addr add 10.209.0.2/30 dev "$VETH_EDGE"
run_cmd ip netns exec "$HUB_NS" ip link set lo up
run_cmd ip netns exec "$EDGE_NS" ip link set lo up
run_cmd ip netns exec "$HUB_NS" ip link set "$VETH_HUB" up
run_cmd ip netns exec "$EDGE_NS" ip link set "$VETH_EDGE" up
run_cmd ip netns exec "$HUB_NS" tc qdisc add dev "$VETH_HUB" root netem delay 150ms 20ms loss 2%
run_cmd ip netns exec "$EDGE_NS" tc qdisc add dev "$VETH_EDGE" root netem delay 150ms 20ms loss 2%

HUB_BIN="${CARGO_TARGET_DIR:-target}/debug/horizon-hub"
DB_PATH="$WORK_DIR/hub.sqlite"

if [[ "$DRY_RUN" -eq 1 ]]; then
    run_cmd "$HUB_BIN" init --db "$DB_PATH"
    run_cmd ip netns exec "$HUB_NS" "$HUB_BIN" serve --db "$DB_PATH" --bind 10.209.0.1:18787
    printf '[dry-run] background blackout loop: %s cycles (%ss link, %ss 100%% loss)\n' \
        "$CYCLES" "$INTERVAL_SECS" "$BLACKOUT_SECS"
    run_cmd ip netns exec "$EDGE_NS" cargo test -p horizon-core \
        --test sync_netem_qualification external_hub_netem_qualification_harness -- --ignored --nocapture
    exit 0
fi

"$HUB_BIN" init --db "$DB_PATH" >/dev/null
TOK_A="$("$HUB_BIN" issue-token --db "$DB_PATH" --role full --node-id node-a --device-id dev-node-a --name node-a | sed -n 's/^token=//p')"
TOK_B="$("$HUB_BIN" issue-token --db "$DB_PATH" --role full --node-id node-b --device-id dev-node-b --name node-b | sed -n 's/^token=//p')"
PAIR_CODE="$("$HUB_BIN" create-pairing-code --db "$DB_PATH" --role full --name QualViewer --ttl-secs 600 | sed -n 's/^pairing_code=//p')"

ip netns exec "$HUB_NS" "$HUB_BIN" serve --db "$DB_PATH" --bind 10.209.0.1:18787 >/dev/null 2>&1 &
HUB_PID="$!"
sleep 0.5

(
    for (( c = 0; c < CYCLES; c++ )); do
        sleep "$INTERVAL_SECS"
        ip netns exec "$EDGE_NS" tc qdisc change dev "$VETH_EDGE" root netem loss 100%
        ip netns exec "$HUB_NS" tc qdisc change dev "$VETH_HUB" root netem loss 100%
        sleep "$BLACKOUT_SECS"
        ip netns exec "$EDGE_NS" tc qdisc change dev "$VETH_EDGE" root netem delay 150ms 20ms loss 2%
        ip netns exec "$HUB_NS" tc qdisc change dev "$VETH_HUB" root netem delay 150ms 20ms loss 2%
    done
) &
FLAP_PID="$!"

HORIZON_SYNC_QUALIFY_HUB_ADDR="10.209.0.1:18787" \
HORIZON_SYNC_QUALIFY_TOKEN_A="$TOK_A" \
HORIZON_SYNC_QUALIFY_TOKEN_B="$TOK_B" \
HORIZON_SYNC_QUALIFY_PAIRING_CODE="$PAIR_CODE" \
HORIZON_SYNC_QUALIFY_SECS="$TOTAL_SECS" \
    ip netns exec "$EDGE_NS" cargo test -p horizon-core \
    --test sync_netem_qualification external_hub_netem_qualification_harness -- --ignored --nocapture
