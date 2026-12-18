#!/usr/bin/env python3
"""Replay the four Codex frames for CV-132 in a 120 by 30 agent panel."""

import argparse
import os
import select
import sys
import termios
import tty
from pathlib import Path

RECORDING = Path(__file__).resolve().parents[2] / "crates/horizon-conversation/tests/fixtures/codex-queued.pty"
FRAME_END = b"\x1b[?2026l"
SHIFT_LEFT = b"\x1b[1;2D"


def emit(frame: bytes) -> None:
    sys.stdout.buffer.write(frame + FRAME_END)
    sys.stdout.buffer.flush()


def hide_previews(expired: bytes) -> bytes:
    """Replace the previews with a tool summary in the 120 by 30 frame."""
    clear = b"".join(f"\x1b[{row};1H\x1b[2K".encode() for row in range(11, 20))
    summary = "\x1b[19;1H\x1b[2m    ▸ 3 tool calls · Ran ls\x1b[0m\x1b[27;3H".encode()
    return expired + clear + summary


def interrupted(count: int) -> bytes:
    """Replace the previews, the status and the queue with the interrupt count."""
    clear = b"".join(f"\x1b[{row};1H\x1b[2K".encode() for row in range(11, 26))
    return clear + f"\x1b[21;1H\x1b[2KInterrupt keys received: {count}\x1b[27;3H".encode()


def replay(
    fd: int, ignore_first: bool, activity: bool, no_preview: bool, busy: bool = False, stop: bool = False
) -> None:
    waiting, tick, expired, opened = RECORDING.read_bytes().removesuffix(FRAME_END).split(FRAME_END)
    if activity:
        waiting = waiting.replace(b"Working", b"Checking colors    ", 1)
        expired = expired.replace(b"Working", "Checking the sha…".encode(), 1)
        opened = opened.replace(b"Working", b"Checking the shape", 1)
    if no_preview:
        expired = hide_previews(expired)
        if busy:
            expired += b"\x1b[29;1H\x1b[2K  esc to interrupt\x1b[30;1H\x1b[2K\x1b[27;3H"
    emit(waiting)
    for frame in (tick, expired):
        if select.select([fd], [], [], 3.0)[0]:
            break
        emit(frame)

    # A PTY can split one key across several reads. An extra byte before or
    # after the key fails the check. Never echo the person's input.
    received = b""
    interrupts = 0
    drafts = (b"Draft\r", b"\x1b[200~Draft\x1b[201~\r") if no_preview else ()
    while chunk := os.read(fd, 64):
        if chunk == b"\x03":
            return
        received += chunk
        # Esc alone is the interrupt key. The opener starts with Esc, but
        # its other bytes come in the same write.
        if stop and received == b"\x1b" and not select.select([fd], [], [], 0.2)[0]:
            interrupts += 1
            emit(interrupted(interrupts))
            received = b""
            continue
        if any(draft.startswith(received) for draft in drafts):
            if received in drafts:
                emit(b"\x1b[1;1HOne message received.\x1b[27;3H")
                drafts = ()
                received = b""
            continue
        if not SHIFT_LEFT.startswith(received):
            sys.stdout.buffer.write(b"\r\nUnexpected input. Restart the check.\r\n")
            sys.stdout.buffer.flush()
            return
        if received == SHIFT_LEFT:
            drafts = ()
            if ignore_first:
                ignore_first = False
                received = b""
                continue
            emit(opened)


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ignore-first", action="store_true", help="ignore the first opener and wait for a retry")
    parser.add_argument("--activity", action="store_true", help="change the activity label between frames")
    parser.add_argument("--no-preview", action="store_true", help="replace the previews when the timer expires")
    parser.add_argument("--busy", action="store_true", help="show the interrupt footer with --no-preview")
    parser.add_argument("--stop", action="store_true", help="count each Esc key and remove the waiting group")
    args = parser.parse_args()
    if args.busy and not args.no_preview:
        parser.error("--busy requires --no-preview")
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd)
    try:
        tty.setraw(fd)
        replay(fd, args.ignore_first, args.activity, args.no_preview, args.busy, args.stop)
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, saved)


if __name__ == "__main__":
    main()
