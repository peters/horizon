#!/usr/bin/env python3
"""Replay a committed synthetic terminal fixture inside a Horizon agent panel.

Used by isolated desktop smoke and profiling runs to exercise the conversation
readers and renderer without invoking a real agent or requiring credentials.
"""

import argparse
import sys
import time
from pathlib import Path


def unescape_fixture(text: str) -> bytes:
    """Convert literal \\x1b and \\x20 escapes in fixture files and reset SGR per line."""
    unescaped = text.replace("\\x1b", "\x1b").replace("\\x20", " ")
    lines = unescaped.splitlines()
    return "\x1b[0m\x1b]8;;\x1b\\\r\n".join(lines).encode("utf-8")


def unescape_line(line: str) -> bytes:
    """Unescape one fixture line with SGR reset and CRLF for streaming replay."""
    unescaped = line.rstrip("\r\n").replace("\\x1b", "\x1b").replace("\\x20", " ")
    return (unescaped + "\x1b[0m\x1b]8;;\x1b\\\r\n").encode("utf-8")


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--fixture", required=True, type=Path, help="Path to a synthetic terminal fixture file.")
    parser.add_argument(
        "--stream-delay-ms",
        type=float,
        default=0.0,
        help="Optional per-line delay in milliseconds to simulate streaming output.",
    )
    parser.add_argument(
        "--repeat",
        type=int,
        default=1,
        help="Number of times to replay the fixture.",
    )
    parser.add_argument(
        "--hold-seconds",
        type=float,
        default=3600.0,
        help="Keep the PTY open after replay so the panel remains interactive.",
    )
    args, _ignored_agent_flags = parser.parse_known_args()

    raw_text = args.fixture.read_text(encoding="utf-8")
    out = sys.stdout.buffer

    for iteration in range(max(1, args.repeat)):
        if iteration > 0:
            out.write(b"\r\n")
            out.flush()
        if args.stream_delay_ms > 0.0:
            delay = args.stream_delay_ms / 1000.0
            for line in raw_text.splitlines():
                out.write(unescape_line(line))
                out.flush()
                time.sleep(delay)
        else:
            out.write(unescape_fixture(raw_text))
            out.flush()

    if args.hold_seconds > 0.0:
        try:
            time.sleep(args.hold_seconds)
        except KeyboardInterrupt:
            pass
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
