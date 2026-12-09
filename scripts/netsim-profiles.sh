#!/usr/bin/env bash
# Shared network profile table and resolver for Horizon netem scripts.
#
# Uses `horizon-netsim profiles --netem` when `horizon-netsim` is on PATH,
# and falls back to the single canonical shell table below otherwise.
# Keep the fallback table in sync with `crates/horizon-netsim/src/profile.rs`
# (verified by `shell_fallback_table_matches_canonical_profiles` in horizon-netsim).

# shellcheck disable=SC2034
resolve_netsim_profile() {
    local profile="$1"
    NETEM_UP=""
    NETEM_DOWN=""
    GAP_INTERVAL_SECS=0
    GAP_DURATION_SECS=0

    if command -v horizon-netsim >/dev/null 2>&1; then
        NETEM_UP="$(horizon-netsim profiles --netem "$profile" --direction up)" || return 1
        NETEM_DOWN="$(horizon-netsim profiles --netem "$profile" --direction down)" || return 1
        local line key val
        while IFS='=' read -r key val; do
            case "$key" in
                GAP_INTERVAL_SECS) GAP_INTERVAL_SECS="$val" ;;
                GAP_DURATION_SECS) GAP_DURATION_SECS="$val" ;;
            esac
        done < <(horizon-netsim profiles --shell "$profile")
        return 0
    fi

    # Fallback table: PROFILE|NETEM_UP|NETEM_DOWN|GAP_INTERVAL_SECS|GAP_DURATION_SECS
    # BEGIN FALLBACK TABLE
    case "$profile" in
        clean)
            NETEM_UP="delay 0ms"
            NETEM_DOWN="delay 0ms"
            GAP_INTERVAL_SECS=0
            GAP_DURATION_SECS=0
            ;;
        mid-haul)
            NETEM_UP="delay 50ms 10ms loss 0.5%"
            NETEM_DOWN="delay 50ms 10ms loss 0.5%"
            GAP_INTERVAL_SECS=0
            GAP_DURATION_SECS=0
            ;;
        long-haul)
            NETEM_UP="delay 150ms 20ms loss 0.5%"
            NETEM_DOWN="delay 150ms 20ms loss 0.5%"
            GAP_INTERVAL_SECS=0
            GAP_DURATION_SECS=0
            ;;
        satellite)
            NETEM_UP="delay 25ms 15ms loss 1%"
            NETEM_DOWN="delay 25ms 15ms loss 1%"
            GAP_INTERVAL_SECS=15
            GAP_DURATION_SECS=1
            ;;
        lossy-mobile)
            NETEM_UP="delay 150ms 50ms loss 4% rate 1000kbit"
            NETEM_DOWN="delay 150ms 50ms loss 4% rate 3000kbit"
            GAP_INTERVAL_SECS=60
            GAP_DURATION_SECS=3
            ;;
        blackout)
            NETEM_UP="delay 150ms 20ms loss 2%"
            NETEM_DOWN="delay 150ms 20ms loss 2%"
            GAP_INTERVAL_SECS=30
            GAP_DURATION_SECS=5
            ;;
        train)
            NETEM_UP="delay 180ms 100ms loss 3.5% rate 500kbit"
            NETEM_DOWN="delay 180ms 100ms loss 3.5% rate 1500kbit"
            GAP_INTERVAL_SECS=30
            GAP_DURATION_SECS=5
            ;;
        weak-cell)
            NETEM_UP="delay 200ms 30ms loss 3% rate 120kbit"
            NETEM_DOWN="delay 200ms 30ms loss 3% rate 200kbit"
            GAP_INTERVAL_SECS=0
            GAP_DURATION_SECS=0
            ;;
        geo-satellite)
            NETEM_UP="delay 350ms 25ms loss 1%"
            NETEM_DOWN="delay 350ms 25ms loss 1%"
            GAP_INTERVAL_SECS=0
            GAP_DURATION_SECS=0
            ;;
        *)
            echo "netsim-profiles.sh: unknown profile '$profile' (expected: clean, mid-haul, long-haul, satellite, lossy-mobile, blackout, train, weak-cell, geo-satellite)" >&2
            return 2
            ;;
    esac
    # END FALLBACK TABLE
}
