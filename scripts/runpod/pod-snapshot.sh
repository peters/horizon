#!/usr/bin/env bash
# Runs on the pod. Writes the build cache (target folder and cargo registry) to the network volume.
# Usage: pod-snapshot.sh [--key | --if-stale]
set -euo pipefail

SOURCE=/root/horizon
CACHE_DIR="${HORIZON_POD_CACHE_DIR:-/workspace/horizon-build}"
QUOTA_GB="${HORIZON_POD_CACHE_QUOTA_GB:-200}"
KEEP_DAYS=14
REWRITE_MINUTES=360

# shellcheck disable=SC1091
. "$HOME/.cargo/env"
# rust-toolchain.toml in the source selects the compiler.
cd "$SOURCE"
# One archive for each compiler version: another compiler rebuilds everything.
key="$(printf '%s %s' "$(rustc -V)" "$(uname -m)" | sha256sum | cut -c1-12)"
if [ "${1:-}" = "--key" ]; then
    echo "$key"
    exit 0
fi

lock256="$(sha256sum "$SOURCE/Cargo.lock" | cut -d' ' -f1)"
archive="$CACHE_DIR/cache-$key.tar.zst"
if [ "${1:-}" = "--if-stale" ] && [ -f "$archive" ]; then
    if [ "$(cat "$SOURCE/target/.cache-lock256" 2>/dev/null)" = "$lock256" ]; then
        echo "snapshot: current for this Cargo.lock, not written"
        exit 0
    fi
    # Lanes with different dependencies must not replace the archive after each run.
    if [ -n "$(find "$archive" -mmin "-$REWRITE_MINUTES")" ]; then
        echo "snapshot: another Cargo.lock, but the archive is newer than $REWRITE_MINUTES minutes, not written"
        exit 0
    fi
fi

mkdir -p "$CACHE_DIR"
find "$CACHE_DIR" -maxdepth 1 -name 'cache-*' -mtime "+$KEEP_DAYS" ! -name "cache-$key.*" -delete
find "$CACHE_DIR" -maxdepth 1 -name '.tmp-*' -mmin +120 -delete
used_gb=$(($(du -s --block-size=1G "$CACHE_DIR" | cut -f1)))
need_gb=$(($(du -s --block-size=1G "$SOURCE/target" | cut -f1) / 2 + 2))
if [ $((used_gb + need_gb)) -gt "$QUOTA_GB" ]; then
    echo "snapshot: refused, $used_gb GB used and about $need_gb GB needed of $QUOTA_GB GB" >&2
    exit 1
fi

start=$(date +%s)
tmp="$CACHE_DIR/.tmp-$key-$(hostname)-$$"
marker="$SOURCE/target/.cache-lock256"
# The marker is in the archive, so an archive and its marker cannot come from two pods.
# A failed write removes the marker, so the next green run writes the archive again.
trap 'rm -f "$tmp" "$marker"' EXIT
echo "$lock256" > "$marker"
dirs=(root/horizon/target root/.cargo/registry)
[ -d /root/.cargo/git ] && dirs+=(root/.cargo/git)
tar -C / -cf - "${dirs[@]}" | zstd -T0 -3 -q -o "$tmp" -f
# A rename replaces the archive in one step: a pod reads the old archive or the new one.
mv -f "$tmp" "$archive"
trap - EXIT
echo "snapshot: wrote $archive ($(du -h "$archive" | cut -f1)) in $(($(date +%s) - start)) s"
