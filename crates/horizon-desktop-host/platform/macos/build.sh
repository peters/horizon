#!/bin/bash
set -euo pipefail

if [ "$#" -ne 1 ]; then
    echo "Usage: build.sh HOST_BINARY_DIRECTORY" >&2
    exit 2
fi
output=$1
mkdir -p "$output"
output=$(cd "$output" && pwd)
cd "$(dirname "$0")"
xcrun swiftc -swift-version 5 -parse-as-library -warnings-as-errors \
    -target "$(uname -m)-apple-macosx15.2" -O \
    Protocol.swift Personal.swift Controls.swift Video.swift Frames.swift Events.swift Capture.swift SharingViews.swift Helper.swift \
    -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker Info.plist \
    -o "$output/horizon-desktop-macos"
