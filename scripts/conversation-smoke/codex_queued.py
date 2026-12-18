#!/usr/bin/env python3
"""Replay the four Codex frames for CV-132 in a 120 by 30 agent panel.

After the form opens, the digit of a listed choice answers it as Codex does:
the answer goes above the status row and the next question opens (CV-133).
"""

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
LISTED_CHOICES = (b"1", b"2")


def emit(frame: bytes) -> None:
    sys.stdout.buffer.write(frame + FRAME_END)
    sys.stdout.buffer.flush()


def hide_previews(expired: bytes) -> bytes:
    """Replace the previews with a tool summary in the 120 by 30 frame."""
    clear = b"".join(f"\x1b[{row};1H\x1b[2K".encode() for row in range(11, 20))
    summary = "\x1b[19;1H\x1b[2m    ▸ 3 tool calls · Ran ls\x1b[0m\x1b[27;3H".encode()
    return expired + clear + summary


def row(number: int, text: str = "") -> bytes:
    return f"\x1b[{number};1H\x1b[0m\x1b[2K{text}\x1b[0m".encode()


def second_form(answer: str) -> bytes:
    """Put the first answer in the reply and open the last question, which has no position row."""
    selected = "\x1b[7m\x1b[1m" + "› 1. Round".ljust(116)
    return b"".join(
        (
            row(8, "  ↳ Re: Which color?"),
            row(9),
            row(10, f"  {answer}"),
            row(21),
            row(22),
            row(23, "  \x1b[38;2;99;168;248;49mWhich shape?"),
            row(25, f"  {selected}"),
            row(26, "    2. Square"),
            row(27, "    3. Other"),
            row(29, "  \x1b[1menter\x1b[22m submit   \x1b[1m^]\x1b[22m skip   \x1b[1mshift+→\x1b[22m main prompt"),
        )
    )


def answered(answer: str) -> bytes:
    """Close the form after the last answer and show the reply and the input field."""
    rule = "─" * 110
    return b"".join(
        (
            row(12, "  ↳ Re: Which shape?"),
            row(14, f"  {answer}"),
            *(row(number) for number in range(16, 31)),
            row(16, "\x1b[2m• \x1b[22mThe badge is ready."),
            row(26, rule),
            row(27, "\x1b[1m›\x1b[22m \x1b[2mAsk Codex to do anything"),
            row(28, rule),
            b"\x1b[27;3H",
        )
    )


def answer_forms(fd: int) -> None:
    """Take one listed choice for each of the two questions. Each other key ends the check."""
    forms = ((("Blue", "Gold"), second_form), (("Round", "Square"), answered))
    for labels, next_frame in forms:
        key = os.read(fd, 64)
        if key not in LISTED_CHOICES:
            if key != b"\x03":
                sys.stdout.buffer.write(b"\r\nUnexpected input. Restart the check.\r\n")
                sys.stdout.buffer.flush()
            return
        emit(next_frame(labels[LISTED_CHOICES.index(key)]))
    while os.read(fd, 64) not in (b"", b"\x03"):
        pass


def replay(fd: int, ignore_first: bool, activity: bool, no_preview: bool, busy: bool = False) -> None:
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
    drafts = (b"Draft\r", b"\x1b[200~Draft\x1b[201~\r") if no_preview else ()
    while chunk := os.read(fd, 64):
        if chunk == b"\x03":
            return
        received += chunk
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
            answer_forms(fd)
            return


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--ignore-first", action="store_true", help="ignore the first opener and wait for a retry")
    parser.add_argument("--activity", action="store_true", help="change the activity label between frames")
    parser.add_argument("--no-preview", action="store_true", help="replace the previews when the timer expires")
    parser.add_argument("--busy", action="store_true", help="show the interrupt footer with --no-preview")
    args = parser.parse_args()
    if args.busy and not args.no_preview:
        parser.error("--busy requires --no-preview")
    fd = sys.stdin.fileno()
    saved = termios.tcgetattr(fd)
    try:
        tty.setraw(fd)
        replay(fd, args.ignore_first, args.activity, args.no_preview, args.busy)
    finally:
        termios.tcsetattr(fd, termios.TCSANOW, saved)


if __name__ == "__main__":
    main()
