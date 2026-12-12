#!/usr/bin/env bash
# Runs on the pod. Installs the build tools and restores the build cache from the network volume.
# The source must be in /root/horizon: a cached target folder is valid only for that path.
set -euo pipefail

SOURCE=/root/horizon
CACHE_DIR="${HORIZON_POD_CACHE_DIR:-/workspace/horizon-build}"

export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq build-essential pkg-config libxkbcommon-dev libwayland-dev \
    libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libvulkan-dev libgl-dev \
    cmake nasm rsync tmux git git-lfs python3 curl zstd >/dev/null

if [ ! -x "$HOME/.cargo/bin/cargo" ]; then
    curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal -c clippy,rustfmt >/dev/null
fi
# shellcheck disable=SC1091
. "$HOME/.cargo/env"
if ! cargo nextest --version >/dev/null 2>&1; then
    curl -LsSf https://get.nexte.st/latest/linux | tar zxf - -C "$HOME/.cargo/bin"
fi

cd "$SOURCE"
key="$("$SOURCE/scripts/runpod/pod-snapshot.sh" --key)"
archive="$CACHE_DIR/cache-$key.tar.zst"
if [ -d "$SOURCE/target" ]; then
    echo "cache: $SOURCE/target exists, not restored"
elif [ -f "$archive" ]; then
    start=$(date +%s)
    zstd -dc -T0 "$archive" | tar -C / -xf -
    echo "cache: restored $archive in $(($(date +%s) - start)) s"
else
    echo "cache: no archive for $(rustc -V) at $archive, the first build is cold"
fi
cargo --version
cargo nextest --version | head -1
