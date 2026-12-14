#!/usr/bin/env python3
"""Check an exported device IPA on protected macOS CI. Emit only the receipt to sign."""
import argparse
import hashlib
from pathlib import Path
import plistlib
import re
import stat
import struct
import subprocess
import sys
import tempfile
import zipfile


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def unpack(package, destination):
    total = 0
    with package.open("rb") as stream:
        size = stream.seek(0, 2)
        require(size >= 22, "Missing package directory.")
        stream.seek(-22, 2)
        magic, disk, first, count, entries, length, offset, comment = struct.unpack(
            "<4s4H2IH", stream.read(22))
        require(magic == b"PK\x05\x06" and not disk and not first and not comment
                and 0 < count == entries <= 60_000 and length <= 16 * 1024 ** 2
                and offset + length + 22 == size, "Expected a bounded classic ZIP directory.")
    with zipfile.ZipFile(package) as archive:
        require(len(archive.infolist()) == count, "Unexpected entry count.")
        seen = set()
        for item in archive.infolist():
            parts = item.filename.rstrip("/").split("/")
            kind = stat.S_IFMT(item.external_attr >> 16)
            require(len(item.filename.encode("utf-8")) <= 2048
                    and kind in (0, stat.S_IFDIR, stat.S_IFREG)
                    and not item.flag_bits & 1 and not any(p in ("", ".", "..") for p in parts)
                    and "\\" not in item.filename and item.orig_filename == item.filename
                    and item.filename not in seen, "Unexpected archive member.")
            seen.add(item.filename)
            if parts[0] != "Payload" or item.is_dir():
                continue
            total += item.file_size
            require(total <= 2 * 1024 ** 3, "The expanded payload is too large.")
            path = destination.joinpath(*parts)
            path.parent.mkdir(parents=True, exist_ok=True)
            with archive.open(item) as source, path.open("xb") as target:
                while data := source.read(1024 * 1024):
                    target.write(data)
            if item.external_attr >> 16 & 0o111:
                path.chmod(0o700)
    apps = list((destination / "Payload").glob("*.app"))
    require(len(apps) == 1 and apps[0].is_dir(), "Expected one device app.")
    return apps[0]


def verify_metadata(bundle, identifier, environment, revision):
    path = bundle / "Info.plist"
    require(path.stat().st_size <= 256 * 1024, "Unexpected app metadata.")
    with path.open("rb") as stream:
        info = plistlib.load(stream)
    required = {
        "CFBundleSupportedPlatforms": ["iPhoneOS"],
        "CFBundlePackageType": "APPL",
        "DTPlatformName": "iphoneos",
        "CFBundleIdentifier": identifier,
        "HorizonTestRevision": revision,
        "HorizonTestEnvironment": environment,
    }
    require(isinstance(info, dict) and all(info.get(k) == v for k, v in required.items()),
            "Use the signed device app for this commit and test environment.")


def receipt(args):
    require(sys.platform == "darwin", "Verify the signed export on macOS.")
    require(all(re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.-]{0,127}", v)
                for v in (args.identifier, args.project)) and "." in args.identifier
            and re.fullmatch(r"[0-9a-f]{40}", args.revision)
            and re.fullmatch(r"[A-Z0-9]{10}", args.team), "Check the approved build settings.")
    with tempfile.TemporaryDirectory() as work:
        root = Path(work)
        package = root / "app.ipa"
        digest = hashlib.sha256()
        with args.ipa.open("rb") as source, package.open("xb") as output:
            while data := source.read(1024 * 1024):
                require(output.tell() + len(data) <= 512 * 1024 ** 2, "The IPA is too large.")
                digest.update(data)
                output.write(data)
        bundle = unpack(package, root)
        verify_metadata(bundle, args.identifier, args.environment, args.revision)
        requirement = ('anchor apple generic and certificate leaf[subject.OU] = "'
                       + args.team + '" and identifier "' + args.identifier + '"')
        for option in ("--deep", "-R=" + requirement):
            subprocess.run(["/usr/bin/codesign", "--verify", "--strict", option, str(bundle)],
                           check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                           timeout=120)
    return "\n".join(("horizon-ios-device-v1", args.project, args.identifier, args.environment,
                     args.revision, digest.hexdigest(), ""))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("ipa", type=Path)
    parser.add_argument("--project", required=True)
    parser.add_argument("--identifier", required=True)
    parser.add_argument("--environment", choices=("staging", "test"), required=True)
    parser.add_argument("--revision", required=True)
    parser.add_argument("--team", required=True)
    try:
        sys.stdout.write(receipt(parser.parse_args()))
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError,
            zipfile.BadZipFile, plistlib.InvalidFileException):
        sys.exit("No receipt. Check the device export, profile, signing team and revision.")


if __name__ == "__main__":
    main()
