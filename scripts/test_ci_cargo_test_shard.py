#!/usr/bin/env python3
"""The platform test shards keep one warm cache entry per build graph."""

import collections
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "ci-cargo-test-shard.sh"
WORKFLOW = ROOT / ".github" / "workflows" / "ci.yml"

# nextest runs the workspace selection and keeps its libtest-json stream for the
# duration gate; libtest keeps the doctests, which nextest cannot run.
STREAM = "/tmp/nextest-libs.json"
NEXTEST = f"cargo nextest run --locked --workspace --exclude horizon-ui --message-format libtest-json-plus > {STREAM}"
DOCTESTS = "cargo test --locked --workspace --exclude horizon-ui --doc"
NEXTEST_ARGS = NEXTEST.split(" > ")[0]
DURATION_GATE = f"python3 -B scripts/check-test-durations.py --stream {STREAM}"


def shard_commands(shard, runner_os, *, ref="", cache_hit=""):
    env = os.environ.copy()
    env["HORIZON_CI_SHARD"] = shard
    env["HORIZON_CI_SHARD_DRY_RUN"] = "1"
    env["RUNNER_OS"] = runner_os
    env.pop("GITHUB_REF", None)
    env.pop("HORIZON_CI_CACHE_HIT", None)
    # The dry run names the stream path, so it must not follow the caller.
    env.pop("RUNNER_TEMP", None)
    if ref:
        env["GITHUB_REF"] = ref
    if cache_hit:
        env["HORIZON_CI_CACHE_HIT"] = cache_hit
    result = subprocess.run(
        ["bash", str(SCRIPT)],
        cwd=ROOT,
        env=env,
        check=False,
        capture_output=True,
        text=True,
    )
    return result


class ShardCommandTests(unittest.TestCase):
    def test_ui_and_libs_select_disjoint_packages(self):
        ui = shard_commands("ui", "Linux")
        libs = shard_commands("libs", "macOS")
        self.assertEqual(ui.returncode, 0, ui.stderr)
        self.assertEqual(libs.returncode, 0, libs.stderr)
        self.assertEqual(ui.stdout.splitlines(), ["cargo test --locked -p horizon-ui"])
        self.assertEqual(libs.stdout.splitlines(), [NEXTEST, DOCTESTS, DURATION_GATE])

    def test_libs_shard_runs_nextest_doctests_and_duration_gate(self):
        for runner_os in ["Linux", "macOS"]:
            with self.subTest(runner_os=runner_os):
                result = shard_commands("libs", runner_os)
                self.assertEqual(result.returncode, 0, result.stderr)
                lines = result.stdout.splitlines()
                self.assertEqual(lines.count(NEXTEST), 1)
                self.assertEqual(lines.count(DOCTESTS), 1)
                self.assertEqual(lines.count(DURATION_GATE), 1)

    def test_speech_shard_runs_the_speech_tests(self):
        for runner_os in ["Linux", "macOS"]:
            with self.subTest(runner_os=runner_os):
                result = shard_commands("speech", runner_os, ref="refs/pull/1/merge", cache_hit="true")
                self.assertEqual(result.returncode, 0, result.stderr)
                self.assertEqual(
                    result.stdout.splitlines(),
                    ["cargo test --locked -p horizon-ui --features speech"],
                )

    def test_cold_main_speech_shard_builds_the_whole_workspace_first(self):
        cold = shard_commands("speech", "Linux", ref="refs/heads/main", cache_hit="false")
        warm = shard_commands("speech", "Linux", ref="refs/heads/main", cache_hit="true")
        self.assertEqual(cold.returncode, 0, cold.stderr)
        self.assertEqual(warm.returncode, 0, warm.stderr)
        self.assertEqual(
            cold.stdout.splitlines(),
            [
                "cargo test --locked --workspace --no-run",
                "cargo test --locked -p horizon-ui --features speech",
            ],
        )
        self.assertEqual(
            warm.stdout.splitlines(),
            ["cargo test --locked -p horizon-ui --features speech"],
        )

    def test_macos_speech_shard_never_fills_the_entry_it_cannot_save(self):
        # The libs job saves the macOS entry, so a cold macOS speech job must not
        # pay for a workspace build that nothing keeps.
        cold = shard_commands("speech", "macOS", ref="refs/heads/main", cache_hit="false")
        self.assertEqual(cold.returncode, 0, cold.stderr)
        self.assertEqual(
            cold.stdout.splitlines(),
            ["cargo test --locked -p horizon-ui --features speech"],
        )

    def test_libs_failure_keeps_the_remaining_checks(self):
        env = os.environ.copy()
        env.update(HORIZON_CI_SHARD="libs", RUNNER_OS="macOS")
        env.pop("HORIZON_CI_SHARD_DRY_RUN", None)
        with tempfile.TemporaryDirectory() as bin_dir:
            log = Path(bin_dir) / "calls"
            fake = Path(bin_dir) / "cargo"
            # A failing libs command cannot hide the remaining checks.
            fake.write_text(
                "#!/usr/bin/env bash\n"
                f"echo \"$*\" >> {log}\n"
                "[[ \"$*\" == *'--exclude horizon-ui --message-format'* ]] && exit 101\n"
                "exit 0\n"
            )
            fake.chmod(0o755)
            env["PATH"] = f"{bin_dir}:{env['PATH']}"
            result = subprocess.run(["bash", str(SCRIPT)], cwd=ROOT, env=env,
                                    capture_output=True, text=True, check=False)
            calls = log.read_text().splitlines()
        self.assertNotEqual(result.returncode, 0)
        self.assertEqual(
            calls,
            [command.removeprefix("cargo ") for command in [NEXTEST_ARGS, DOCTESTS]],
        )

    def test_unknown_shard_fails(self):
        for shard in ["every", "libs-extra"]:
            with self.subTest(shard=shard):
                result = shard_commands(shard, "Linux")
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("Unknown CI test shard", result.stderr)


class WorkflowShardTests(unittest.TestCase):
    def test_platform_jobs_save_one_cache_entry_per_cache_key(self):
        workflow = WORKFLOW.read_text()
        jobs = dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)", workflow, re.M | re.S))
        rust = jobs["rust-test"]
        entries = [
            dict(re.findall(r"^\s+-?\s*(\w+): (.+)$", entry, re.M))
            for entry in re.split(r"^\s+- os: ", rust.split("include:", 1)[1].split("steps:", 1)[0], flags=re.M)[1:]
        ]
        shards = {(entry["name"], entry["shard"]) for entry in entries}
        self.assertEqual(
            shards,
            {
                ("Linux x64", "ui"),
                ("Linux x64", "libs"),
                ("Linux x64", "speech"),
                ("macOS arm64", "libs"),
                ("macOS arm64", "speech"),
            },
        )
        # Exactly one job per cache key saves the entry it restores. A second
        # saver would make the two jobs overwrite each other's entry, and none
        # would leave the key empty after a lock bump.
        savers_by_key = collections.Counter(
            entry["cache_key"] for entry in entries if entry.get("save_cache") == "true"
        )
        self.assertEqual(
            savers_by_key,
            collections.Counter({entry["cache_key"]: 1 for entry in entries}),
            "every cache key needs exactly one saving shard",
        )
        savers = {(entry["name"], entry["shard"]) for entry in entries if entry.get("save_cache") == "true"}
        self.assertEqual(
            savers,
            {
                ("Linux x64", "libs"),
                ("Linux x64", "speech"),
                ("macOS arm64", "libs"),
                ("macOS arm64", "speech"),
            },
        )
        # A shard that resolves its own feature selection keeps its own key, so
        # the entry it restores was filled by that same selection. Compare the
        # parsed values, because `linux-test` is a prefix of `linux-test-libs`
        # and a substring check cannot tell the shared key from the dedicated one.
        self.assertEqual(
            {(entry["shard"], entry["cache_key"]) for entry in entries},
            {
                ("ui", "linux-test"),
                ("libs", "linux-test-libs"),
                ("speech", "linux-test"),
                ("libs", "macos-test-libs"),
                ("speech", "macos-test-speech"),
            },
        )
        self.assertIn("key: ${{ matrix.cache_key }}", rust)
        self.assertNotIn("matrix.shard", rust.split("save-if:", 1)[0].split("key:", 1)[-1])
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/main' && matrix.save_cache == true }}", rust)
        self.assertIn("timeout-minutes: ${{ matrix.timeout_minutes || 35 }}", rust)
        self.assertEqual(rust.count("bash scripts/ci-cargo-test-shard.sh"), 1)
        self.assertNotIn("cargo test --locked --workspace\n", rust)

    def test_only_the_libs_shards_install_and_run_nextest(self):
        workflow = WORKFLOW.read_text()
        self.assertIn(
            "        if: ${{ matrix.shard == 'libs' }}\n"
            "        uses: taiki-e/install-action@nextest\n",
            workflow,
        )
        self.assertEqual(workflow.count("taiki-e/install-action@nextest"), 1)
        # Only the libs shard's script path may name nextest, so a leg that does
        # not install it cannot run it.
        self.assertIn("nextest run", SCRIPT.read_text())


if __name__ == "__main__":
    unittest.main()
