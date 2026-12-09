#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
SELF_PATH="$SCRIPT_DIR/$(basename -- "${BASH_SOURCE[0]}")"
# shellcheck source=scripts/netsim-profiles.sh
source "$SCRIPT_DIR/netsim-profiles.sh"

ACTION=""
DEV=""
PROFILE=""
AUTO_CLEAR_SECS=600
DRY_RUN=0

usage() {
    cat <<'EOF'
Usage:
  scripts/netsim-shape.sh apply  --dev <interface> --profile <name> [--auto-clear-secs N] [--dry-run]
  scripts/netsim-shape.sh clear  --dev <interface> [--dry-run]
  scripts/netsim-shape.sh status --dev <interface> [--dry-run]

Shape one Linux network interface with kernel tc netem (egress directly on <dev>,
ingress redirected through a dedicated ifb device). 'apply' always arms an automatic
clear timer (default: 600 s) so a shaped interface cannot stay impaired by mistake.

Options:
  --dev <interface>     Network interface name (for example eth0, wlan0, tailscale0)
  --profile <name>      Profile: clean, mid-haul, long-haul, satellite, lossy-mobile, blackout, train, weak-cell, geo-satellite
  --auto-clear-secs N   Automatic clear timeout in seconds (default: 600, must be >= 1)
  --dry-run             Print every tc/ip command without root or host mutation
  -h, --help            Show this help
EOF
}

if [[ $# -eq 0 ]]; then
    usage
    exit 2
fi

case "$1" in
    apply|clear|status) ACTION="$1"; shift ;;
    -h|--help) usage; exit 0 ;;
    *) echo "netsim-shape.sh: unknown action '$1' (expected: apply, clear, status)" >&2; exit 2 ;;
esac

while [[ $# -gt 0 ]]; do
    case "$1" in
        --dev) DEV="${2:-}"; shift 2 ;;
        --profile) PROFILE="${2:-}"; shift 2 ;;
        --auto-clear-secs) AUTO_CLEAR_SECS="${2:-}"; shift 2 ;;
        --dry-run) DRY_RUN=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "netsim-shape.sh: unknown option '$1'" >&2; exit 2 ;;
    esac
done

if [[ -z "$DEV" ]]; then
    echo "netsim-shape.sh: missing required --dev <interface>" >&2
    exit 2
fi
if [[ ! "$DEV" =~ ^[a-zA-Z0-9._:-]{1,15}$ ]]; then
    echo "netsim-shape.sh: invalid interface name '$DEV'" >&2
    exit 2
fi
if [[ ! "$AUTO_CLEAR_SECS" =~ ^[0-9]+$ ]] || [[ "$AUTO_CLEAR_SECS" -lt 1 ]]; then
    echo "netsim-shape.sh: --auto-clear-secs must be a positive integer" >&2
    exit 2
fi

DEV_SLUG="$(printf '%s' "$DEV" | tr -cd 'a-zA-Z0-9' | cut -c1-8)"
IFB_DEV="hzifb-${DEV_SLUG}"
# Root-only state directory: a world-writable place such as /tmp would let another
# user plant a PID that root then kills.
STATE_DIR="/run/horizon-netsim"
TIMER_PID_FILE="$STATE_DIR/shape-${DEV_SLUG}.pid"

run_cmd() {
    if [[ "$DRY_RUN" -eq 1 ]]; then
        printf '[dry-run]'
        printf ' %q' "$@"
        printf '\n'
    else
        "$@"
    fi
}

require_root_and_tools() {
    if [[ "$DRY_RUN" -eq 1 ]]; then
        return
    fi
    if [[ "$(id -u)" -ne 0 ]]; then
        echo "netsim-shape.sh: root / CAP_NET_ADMIN required for '$ACTION' (or pass --dry-run)" >&2
        exit 1
    fi
    for req in ip tc; do
        if ! command -v "$req" >/dev/null 2>&1; then
            echo "netsim-shape.sh: missing required command '$req'" >&2
            exit 1
        fi
    done
}

ensure_state_dir() {
    if [[ -L "$STATE_DIR" ]]; then
        echo "netsim-shape.sh: refusing symlinked state directory $STATE_DIR" >&2
        exit 1
    fi
    [[ -d "$STATE_DIR" ]] || mkdir -m 0700 "$STATE_DIR"
    if [[ "$(stat -c %u "$STATE_DIR")" != "0" ]]; then
        echo "netsim-shape.sh: state directory $STATE_DIR is not owned by root" >&2
        exit 1
    fi
    chmod 0700 "$STATE_DIR"
}

# Prints the kernel start time of a process (field 22 of /proc/<pid>/stat).
process_start_time() {
    local stat_line
    stat_line="$(cat "/proc/$1/stat" 2>/dev/null)" || return 1
    stat_line="${stat_line##*) }"
    read -r -a fields <<< "$stat_line"
    printf '%s\n' "${fields[19]:-}"
}

# Prints the PID of the recorded timer only when that process is still the same timer:
# same start time and a command line that runs this script.
recorded_timer_pid() {
    [[ -f "$TIMER_PID_FILE" && ! -L "$TIMER_PID_FILE" ]] || return 1
    local pid start
    read -r pid start < "$TIMER_PID_FILE" || return 1
    [[ "$pid" =~ ^[0-9]+$ && "$start" =~ ^[0-9]+$ ]] || return 1
    [[ "$(process_start_time "$pid")" == "$start" ]] || return 1
    tr '\0' ' ' < "/proc/$pid/cmdline" 2>/dev/null | grep -qF "netsim-shape.sh" || return 1
    printf '%s\n' "$pid"
}

cancel_timer() {
    if [[ "$DRY_RUN" -eq 1 ]]; then
        printf '[dry-run] cancel any auto-clear timer recorded in %s\n' "$TIMER_PID_FILE"
        return
    fi
    ensure_state_dir
    local old_pid
    if old_pid="$(recorded_timer_pid)" && [[ "$old_pid" != "$PPID" ]]; then
        kill "$old_pid" >/dev/null 2>&1 || true
    fi
    rm -f "$TIMER_PID_FILE"
}

do_clear() {
    require_root_and_tools
    cancel_timer
    if [[ "$DRY_RUN" -eq 1 ]]; then
        run_cmd tc qdisc del dev "$DEV" root
        run_cmd tc qdisc del dev "$DEV" ingress
        run_cmd tc qdisc del dev "$IFB_DEV" root
        run_cmd ip link del "$IFB_DEV"
    else
        tc qdisc del dev "$DEV" root >/dev/null 2>&1 || true
        tc qdisc del dev "$DEV" ingress >/dev/null 2>&1 || true
        tc qdisc del dev "$IFB_DEV" root >/dev/null 2>&1 || true
        ip link del "$IFB_DEV" >/dev/null 2>&1 || true
    fi
    printf 'netsim-shape: cleared egress/ingress shaping on %s (removed %s)\n' "$DEV" "$IFB_DEV"
}

do_status() {
    if [[ "$DRY_RUN" -eq 1 ]]; then
        run_cmd tc qdisc show dev "$DEV"
        run_cmd tc qdisc show dev "$IFB_DEV"
        printf '[dry-run] check auto-clear timer file %s\n' "$TIMER_PID_FILE"
        return
    fi
    for req in ip tc; do
        if ! command -v "$req" >/dev/null 2>&1; then
            echo "netsim-shape.sh: missing required command '$req'" >&2
            exit 1
        fi
    done
    printf '=== egress (%s) ===\n' "$DEV"
    tc qdisc show dev "$DEV"
    if ip link show dev "$IFB_DEV" >/dev/null 2>&1; then
        printf '=== ingress (%s -> %s) ===\n' "$DEV" "$IFB_DEV"
        tc qdisc show dev "$IFB_DEV"
    else
        printf '=== ingress (%s): not shaped (%s absent) ===\n' "$DEV" "$IFB_DEV"
    fi
    local pid
    if pid="$(recorded_timer_pid)"; then
        printf 'auto-clear timer: active (pid=%s)\n' "$pid"
    elif [[ -f "$TIMER_PID_FILE" ]]; then
        printf 'auto-clear timer: none (stale pid file)\n'
    else
        printf 'auto-clear timer: none (or not readable without root)\n'
    fi
}

do_apply() {
    if [[ -z "$PROFILE" ]]; then
        echo "netsim-shape.sh: 'apply' requires --profile <name>" >&2
        exit 2
    fi
    resolve_netsim_profile "$PROFILE"
    read -r -a NETEM_UP_ARGS <<< "$NETEM_UP"
    read -r -a NETEM_DOWN_ARGS <<< "$NETEM_DOWN"

    require_root_and_tools
    cancel_timer

    if [[ "$DRY_RUN" -eq 1 ]]; then
        run_cmd modprobe ifb
        run_cmd ip link add "$IFB_DEV" type ifb
        run_cmd ip link set "$IFB_DEV" up
        run_cmd tc qdisc replace dev "$DEV" root netem "${NETEM_UP_ARGS[@]}"
        run_cmd tc qdisc replace dev "$DEV" handle ffff: ingress
        run_cmd tc filter replace dev "$DEV" parent ffff: protocol all u32 match u32 0 0 action mirred egress redirect dev "$IFB_DEV"
        run_cmd tc qdisc replace dev "$IFB_DEV" root netem "${NETEM_DOWN_ARGS[@]}"
        printf '[dry-run] arm auto-clear timer: %ss -> %q clear --dev %q\n' \
            "$AUTO_CLEAR_SECS" "$SELF_PATH" "$DEV"
    else
        # Arm the automatic clear before the first change to the host, and clear at once
        # if a later step fails or the run is interrupted, so a partial apply cannot
        # leave the interface shaped without a timer.
        # shellcheck disable=SC2016
        nohup bash -c 'sleep "$1"; "$2" clear --dev "$3" >/dev/null 2>&1' \
            _ "$AUTO_CLEAR_SECS" "$SELF_PATH" "$DEV" </dev/null >/dev/null 2>&1 &
        local timer_pid="$!"
        (umask 077; printf '%s %s\n' "$timer_pid" "$(process_start_time "$timer_pid")" > "$TIMER_PID_FILE")
        trap 'echo "netsim-shape.sh: apply did not complete; clearing $DEV" >&2; "$SELF_PATH" clear --dev "$DEV" >/dev/null 2>&1 || true; exit 1' ERR INT TERM

        modprobe ifb >/dev/null 2>&1 || true
        if ! ip link show dev "$IFB_DEV" >/dev/null 2>&1; then
            ip link add "$IFB_DEV" type ifb
        fi
        ip link set "$IFB_DEV" up
        tc qdisc replace dev "$DEV" root netem "${NETEM_UP_ARGS[@]}"
        tc qdisc del dev "$DEV" ingress >/dev/null 2>&1 || true
        tc qdisc add dev "$DEV" handle ffff: ingress
        tc filter add dev "$DEV" parent ffff: protocol all u32 match u32 0 0 action mirred egress redirect dev "$IFB_DEV"
        tc qdisc replace dev "$IFB_DEV" root netem "${NETEM_DOWN_ARGS[@]}"
        trap - ERR INT TERM
    fi

    printf 'netsim-shape: applied profile=%s on dev=%s (ingress via %s)\n' "$PROFILE" "$DEV" "$IFB_DEV"
    printf '  egress  (up):   tc netem %s\n' "$NETEM_UP"
    printf '  ingress (down): tc netem %s\n' "$NETEM_DOWN"
    printf '  auto-clear:     armed for %ss (manual clear: %s clear --dev %s)\n' \
        "$AUTO_CLEAR_SECS" "$SELF_PATH" "$DEV"
    if [[ "$GAP_DURATION_SECS" -gt 0 ]]; then
        printf '  note:           periodic %ss gaps every %ss are not injected by netsim-shape.sh; use horizon-netsim or qualify-sync-netem.sh for gaps\n' \
            "$GAP_DURATION_SECS" "$GAP_INTERVAL_SECS"
    fi
}

case "$ACTION" in
    apply) do_apply ;;
    clear) do_clear ;;
    status) do_status ;;
esac
