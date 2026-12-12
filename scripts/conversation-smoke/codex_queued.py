#!/usr/bin/env python3
"""Replay the four Codex frames for CV-132 in a 120 by 30 agent panel."""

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


def replay(fd: int) -> None:
    waiting, tick, expired, opened = RECORDING.read_bytes().removesuffix(FRAME_END).split(FRAME_END)
    emit(waiting)
    for frame in (tick, expired):
        if select.select([fd], [], [], 3.0)[0]:
            break
        emit(frame)

    # A PTY can split one key across several reads. An extra byte before or
    # after the key fails the check. Never echo the person's input.
    received = b""
    while chunk := os.read(fd, 64):
        if chunk == b"\x03":
            return
        received += chunk
        if not SHIFT_LEFT.startswith(received):
            sys.stdout.buffer.write(b"\r\nUnexpected input. Restart the check.\r\n")
            sys.stdout.buffer.flush()
            return
        if received == SHIFT_LEFT:
            emit(opened)


def main() -> None:
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd)
    try:
        tty.setraw(fd)
        replay(fd)
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, saved)


if __name__ == "__main__":
    main()
