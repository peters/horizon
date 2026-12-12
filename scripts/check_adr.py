#!/usr/bin/env python3
"""Check the committed PR diff for a decision with a repeatable verification.

Read tree entries and blobs by ID. Paths, links and commands in the proposed
change are data. See docs/architecture/living-adrs.md for the review contract.
"""

import argparse
import re
import subprocess
from pathlib import Path

CODE = {".rs", ".py", ".sh", ".ps1", ".js", ".cjs", ".mjs", ".ts", ".tsx", ".swift", ".kt", ".java", ".c", ".h", ".m"}
CODE_INPUTS = CODE | {
    ".bash", ".zsh", ".cpp", ".hpp", ".cc", ".mm", ".go", ".rb", ".sql", ".proto",
    ".html", ".css", ".wgsl", ".toml", ".service", ".desktop",
}
ARCHITECTURE = "docs/architecture/"
MAX_BYTES = 1024 * 1024
MISSING = ("Add or update a relevant ADR under docs/architecture/ in this PR. "
           "Change the decision or its verification. Include ## Decision and ## Verification "
           "with a test name, command or procedure. See docs/architecture/living-adrs.md.")


def git(repo, *args):
    return subprocess.check_output(["git", "-C", str(repo), *args])


def code_input(path, modes):
    """Include both sides of moves, test code, executable files and build inputs."""
    file = Path(path)
    if "100755" in modes or file.suffix.lower() in CODE_INPUTS:
        return True
    if file.name in {"horizon", "Caddyfile", "Makefile", "Dockerfile"} or file.name.startswith("Dockerfile."):
        return True
    if path.startswith((".github/workflows/", ".github/actions/", "assets/plugins/", "docs/features/")):
        return True
    if path.startswith(ARCHITECTURE) and file.suffix == ".json":
        return True
    return path.startswith(("crates/", "scripts/", "deploy/", "packaging/", "docs/testing/fixtures/")) and (
        file.suffix.lower() in {".json", ".jsonl", ".yaml", ".yml", ".info", ".txt"}
    )


def is_record(path, mode):
    return (mode in {"100644", "100755"} and path.startswith(ARCHITECTURE) and path.endswith(".md")
            and Path(path).stem.lower() not in {"readme", "index", "template"})


def sections(repo, oid):
    """Read a bounded text blob without following paths in the checkout."""
    if int(git(repo, "cat-file", "-s", oid)) > MAX_BYTES:
        return None
    data = git(repo, "cat-file", "blob", oid)
    if b"\0" in data:
        return None
    return record_sections(data.decode("utf-8", "replace"))


def record_sections(markdown):
    """Recognize the ADR format, without interpreting Markdown as commands."""
    text = re.sub(r"<!--.*?(?:-->|\Z)", "", markdown, flags=re.S)
    decision, verification = [], []
    section = fence = None
    for line in text.splitlines():
        stripped = line.strip()
        if fence:
            if len(stripped) >= len(fence) and not stripped.rstrip(fence[0]):
                fence = None
            elif section is verification and stripped:
                verification.append(f"`{stripped}`")
            continue
        opening = re.match(r"^ {0,3}(`{3,}|~{3,})", line)
        if opening:
            fence = opening[1]
        elif re.match(r"^ {0,3}#{1,2}\s", line):
            section = {"## decision": decision, "## decisions": decision,
                       "## verification": verification}.get(stripped.lower())
        elif section is not None and not stripped.startswith("#"):
            section.append(stripped)
    decision = " ".join(" ".join(decision).split())
    verification = " ".join(" ".join(verification).split())
    reference = r"`[^\s`][^`]*`|\]\([^()\s]*testing/procedures/[^()\s]+\.md(?:#[^()\s]*)?\)"
    if decision and re.search(reference, verification):
        return decision, verification
    return None


def adr_error(repo, base, head="HEAD"):
    # --no-renames reports the source too when a file moves out of a code path.
    diff = git(repo, "diff", "--raw", "--no-abbrev", "--no-renames", "-z", base, head, "--").split(b"\0")
    required = False
    candidates = set()
    for header, name in zip(diff[::2], diff[1::2]):
        old_mode, mode, _, oid, _ = header[1:].decode("ascii").split()
        path = name.decode("utf-8", "surrogateescape")
        required |= code_input(path, (old_mode, mode))
        if is_record(path, mode):
            candidates.add(oid)
    if not required:
        return None
    if not candidates:
        return MISSING

    # Compare against all old records, including templates and indexes. Renaming
    # a template or editing only its title must not supply a new decision.
    tree = git(repo, "ls-tree", "-r", "-z", base, "--", ARCHITECTURE)
    previous = set()
    for entry in tree.split(b"\0")[:-1]:
        info, name = entry.split(b"\t", 1)
        mode, _, oid = info.decode("ascii").split()
        if mode in {"100644", "100755"} and name.endswith(b".md"):
            previous.add(oid)
    current = {sections(repo, oid) for oid in candidates - previous} - {None}
    for oid in previous:
        if not current:
            break
        current.discard(sections(repo, oid))
    return None if current else MISSING


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("base", help="base branch commit")
    parser.add_argument("head", help="PR head commit")
    args = parser.parse_args()
    base = git(".", "merge-base", "--", args.base, args.head).decode("ascii").strip()
    error = adr_error(".", base, args.head)
    if error:
        print(f"error adr: {error}")
        return 1
    print("ADR check passed")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
