#!/bin/bash
set -euo pipefail

cd "$(dirname "$0")"
work=$(mktemp -d)
trap 'rm -f "$work/test" "$work/output" "$work/expected"; rmdir "$work"' EXIT
# This target has no picker, screen capture or event injection implementation.
xcrun swiftc -swift-version 5 -parse-as-library -warnings-as-errors \
    -target "$(uname -m)-apple-macosx15.2" \
    Protocol.swift Personal.swift Controls.swift Video.swift Frames.swift Tests.swift -o "$work/test"
"$work/test" > "$work/output"
{
    printf 'READY view\nFRAME 1 2\n\002\001\000\003\006\005\004\007'
    printf 'PAUSED\nPAUSED\nFRAME 1 2\n\002\001\000\003\006\005\004\007'
} > "$work/expected"
cmp "$work/expected" "$work/output"
echo "Mac desktop helper synthetic tests passed"
