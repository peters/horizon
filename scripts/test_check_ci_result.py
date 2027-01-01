#!/usr/bin/env python3
"""Tests for scripts/check_ci_result.py."""

import json
import os
import re
import subprocess
import sys
import unittest
from pathlib import Path

from check_ci_result import ALWAYS, OPTIONAL, RUST, problems

ROOT = Path(__file__).resolve().parent.parent
WORKFLOW = ROOT / ".github" / "workflows" / "ci.yml"
SCRIPT = ROOT / "scripts" / "check_ci_result.py"


def needs(rust_inputs="true", **results):
    """A green pull request, with the given results in place of its own."""
    jobs = {name: {"result": "success", "outputs": {}} for name in ALWAYS + RUST}
    jobs["rust-artifacts"] = {"result": "skipped", "outputs": {}}
    jobs["changes"]["outputs"] = {"rust_inputs": rust_inputs}
    for name, result in results.items():
        jobs[name.replace("_", "-")]["result"] = result
    return jobs


class ResultTests(unittest.TestCase):
    def test_a_green_pull_request_and_a_green_push_pass(self):
        self.assertEqual(problems(needs()), [])
        self.assertEqual(problems(needs(rust_artifacts="success")), [])

    def test_each_job_that_fails_or_is_cancelled_blocks(self):
        for name in ALWAYS + RUST + OPTIONAL:
            for result in ("failure", "cancelled"):
                with self.subTest(job=name, result=result):
                    self.assertEqual(problems(needs(**{name: result})), [f"{name}: {result}"])

    def test_rust_jobs_skip_only_without_rust_inputs(self):
        skipped = {"clippy": "skipped", "rust_test": "skipped"}
        self.assertEqual(problems(needs("false", **skipped)), [])
        for rust_inputs in ("true", "", None):
            with self.subTest(rust_inputs=rust_inputs):
                self.assertEqual(problems(needs(rust_inputs, **skipped)), ["clippy: skipped", "rust-test: skipped"])

    def test_a_job_that_is_missing_or_unknown_blocks(self):
        jobs = needs()
        del jobs["clippy"]
        jobs["new-job"] = {"result": "success"}
        self.assertEqual(problems(jobs), ["new-job: not expected by this check", "clippy: missing"])

    def test_the_exit_code_carries_the_result(self):
        for jobs, code in ((needs(), 0), (needs(rust_test="failure"), 1)):
            run = subprocess.run([sys.executable, str(SCRIPT)], env={**os.environ, "NEEDS": json.dumps(jobs)},
                                 capture_output=True, text=True)
            self.assertEqual(run.returncode, code, run.stdout + run.stderr)

    def test_the_workflow_job_waits_for_every_other_job_and_always_reports(self):
        jobs = re.split(r"(?m)^  (?=[a-z][a-z-]*:\n)", WORKFLOW.read_text().split("\njobs:\n", 1)[1])
        jobs = {job.split(":", 1)[0]: job for job in jobs if re.match(r"[a-z]", job)}
        result = jobs.pop("ci-result")
        listed = re.search(r"(?m)^    needs: \[(.*)\]$", result).group(1).split(", ")
        self.assertEqual(sorted(listed), sorted(jobs))
        self.assertEqual(sorted(listed), sorted(ALWAYS + RUST + OPTIONAL))
        # The ruleset of main names this check. Change both together.
        self.assertIn("    name: CI result\n", result)
        self.assertIn("    if: ${{ always() }}\n", result)


if __name__ == "__main__":
    unittest.main()
