#!/usr/bin/env python3
"""Turns the results of the CI jobs into the one result that `main` requires.

Reads the `needs` context of the job as JSON from the variable NEEDS.
"""

import json
import os
import sys

# These jobs have no condition that skips them.
ALWAYS = ("repo-checks", "changes", "browser-harness-tests")
# These jobs skip only when the change has no Rust inputs.
RUST = ("clippy", "rust-test")
# This job skips on each pull request and on a push without release inputs.
OPTIONAL = ("rust-artifacts",)


def problems(needs):
    """The reasons why the CI of this commit is not green."""
    found = [f"{name}: not expected by this check" for name in needs if name not in ALWAYS + RUST + OPTIONAL]
    rust_inputs = needs.get("changes", {}).get("outputs", {}).get("rust_inputs")
    for name in ALWAYS + RUST + OPTIONAL:
        result = needs.get(name, {}).get("result", "missing")
        may_skip = name in OPTIONAL or (name in RUST and rust_inputs == "false")
        if result != "success" and not (result == "skipped" and may_skip):
            found.append(f"{name}: {result}")
    return found


def main():
    found = problems(json.loads(os.environ["NEEDS"]))
    for problem in found:
        print(f"::error::{problem}")
    if not found:
        print("Each CI job passed or had no inputs to check.")
    return 1 if found else 0


if __name__ == "__main__":
    sys.exit(main())
