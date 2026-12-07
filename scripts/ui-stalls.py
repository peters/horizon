#!/usr/bin/env python3
"""Read local Horizon latency events or follow active and newly opened windows."""

import argparse
import os
import stat
import time
from collections import deque
from pathlib import Path


def event(line, threshold):
    fields = dict(word.split("=", 1) for word in line.split() if "=" in word)
    if "dropped_samples" in fields or "host" in line.split():
        return line
    if "frames" in line.split():
        return None
    try:
        if "ui_us" in fields:
            duration = float(fields["ui_us"]) / 1000
        elif "board_create_us" in fields:
            duration = (float(fields["board_create_us"]) + float(fields["place_us"])) / 1000
        elif "elapsed_us" in fields:
            duration = float(fields["elapsed_us"]) / 1000
        elif "elapsed_ms" in fields:
            duration = float(fields["elapsed_ms"])
        else:
            return None
    except (ValueError, KeyError):
        return None
    if duration >= threshold or fields.get("status", "0") != "0" or fields.get("ok") == "false":
        return line
    return None


def read_events(path, offset, threshold, limit=None):
    rows = deque(maxlen=limit)
    total = 0
    with path.open("rb") as file:
        if os.fstat(file.fileno()).st_size >= offset:
            file.seek(offset)
        while True:
            position = file.tell()
            line = file.readline()
            if not line.endswith(b"\n"):
                return rows, position, total
            record = event(line.decode("utf-8", errors="replace").strip(), threshold)
            if record:
                rows.append(record)
                total += 1


def capture_files(directory, selected):
    if selected:
        return [selected] if selected.is_file() else []
    files = []
    for path in directory.glob("run-*.log"):
        try:
            info = path.lstat()
        except FileNotFoundError:
            continue
        if stat.S_ISREG(info.st_mode):
            files.append((info.st_mtime_ns, path))
    return [path for _, path in sorted(files, reverse=True)]


def has_ui(path):
    with path.open("rb") as file:
        return any(b"first_ui " in line or b"first_home_tick " in line for line in file)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--follow", action="store_true", help="follow existing and new capture files")
    parser.add_argument("--file", type=Path, help="read one specific run")
    parser.add_argument("--min-ms", type=float, default=16.667, help="minimum event duration in milliseconds")
    parser.add_argument("--limit", type=int, default=20, help="recent events shown before following")
    args = parser.parse_args()
    if args.limit < 1 or args.min_ms < 0:
        parser.error("--limit must be positive and --min-ms must be nonnegative")
    directory = Path(os.getenv("HORIZON_HOME") or Path.home() / ".horizon") / "diagnostics/ui"
    paths = capture_files(directory, args.file)
    if args.file and not paths:
        parser.error(f"missing profile file: {args.file}")
    offsets = {}
    latest = None
    for path in paths:
        try:
            offsets[path] = path.stat().st_size
            if latest is None and has_ui(path):
                latest = path
        except FileNotFoundError:
            offsets.pop(path, None)
    latest = latest or next(iter(offsets), None)
    if latest:
        try:
            rows, offsets[latest], total = read_events(latest, 0, args.min_ms, args.limit)
        except FileNotFoundError:
            rows, total = (), 0
        print(f"{latest.name} | {total} matching events", flush=True)
        for row in rows:
            print(f"{latest.name}  {row}", flush=True)
    else:
        print(f"No profile in {directory} yet.", flush=True)
    while args.follow:
        time.sleep(1)
        for path in capture_files(directory, args.file):
            offset = offsets.get(path, 0)
            try:
                if path.stat().st_size == offset:
                    continue
                rows, offsets[path], _ = read_events(path, offset, args.min_ms)
            except FileNotFoundError:
                offsets.pop(path, None)
                continue
            for row in rows:
                print(f"{path.name}  {row}", flush=True)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        pass
