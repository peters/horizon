#!/usr/bin/env python3
"""Tests for scripts/detect-ci-build-inputs.sh."""

import json
import os
import re
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SCRIPT = ROOT / "scripts" / "detect-ci-build-inputs.sh"
SELECT = ROOT / "scripts" / "select-release-artifact-platforms.py"
WORKFLOW = ROOT / ".github" / "workflows" / "ci.yml"
ARTIFACTS_WORKFLOW = ROOT / ".github" / "workflows" / "release-artifacts.yml"
RELEASE_WORKFLOW = ROOT / ".github" / "workflows" / "release.yml"
NIGHTLY_WORKFLOW = ROOT / ".github" / "workflows" / "macos-release-builds.yml"
MACOS_PLATFORMS = ["macos-arm64", "macos-x64"]
RUST_JOBS = ["browser-engine", "device", "clippy", "rust-test"]
ZERO_SHA = "0" * 40

GIT_ENV = {
    "GIT_AUTHOR_NAME": "CI Fixture",
    "GIT_AUTHOR_EMAIL": "ci@example.invalid",
    "GIT_COMMITTER_NAME": "CI Fixture",
    "GIT_COMMITTER_EMAIL": "ci@example.invalid",
    "GIT_CONFIG_GLOBAL": os.devnull,
    "GIT_CONFIG_SYSTEM": os.devnull,
}


def paths_in_push_trigger(text):
    """The `on.push.paths` entries of a workflow, read without a YAML parser."""
    lines = text.splitlines()
    for index, line in enumerate(lines):
        if line.strip() != "paths:":
            continue
        indent = len(line) - len(line.lstrip())
        found = []
        for entry in lines[index + 1:]:
            if not entry.strip() or entry.strip().startswith("#"):
                continue
            if len(entry) - len(entry.lstrip()) <= indent:
                break
            if entry.strip().startswith("- "):
                found.append(entry.strip()[2:].strip().strip("'\""))
        return found
    return []


class DetectionTests(unittest.TestCase):
    def setUp(self):
        self.repo = Path(tempfile.mkdtemp(prefix="detect-ci-inputs-"))
        self.addCleanup(subprocess.run, ["rm", "-rf", str(self.repo)], check=False)
        self.git("init", "-b", "main")
        self.base = self.commit("README.md")

    def git(self, *args):
        result = subprocess.run(
            ["git", *args],
            cwd=self.repo,
            env={**os.environ, **GIT_ENV},
            capture_output=True,
            text=True,
            check=True,
        )
        return result.stdout.strip()

    def commit(self, *paths, contents=None):
        for path in paths:
            target = self.repo / path
            target.parent.mkdir(parents=True, exist_ok=True)
            if contents and path in contents:
                target.write_text(contents[path])
                continue
            target.write_text(f"{path}\n{len(self.repo.name)}\n")
        self.git("add", "-A")
        self.git("commit", "-m", f"touch {' '.join(paths)}")
        return self.git("rev-parse", "HEAD")

    def detect(self, event="push", base=None, head="HEAD"):
        arguments = [str(SCRIPT), event]
        arguments.append(self.base if base is None else base)
        arguments.append(head)
        result = subprocess.run(arguments, cwd=self.repo, capture_output=True, text=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        return dict(line.split("=", 1) for line in result.stdout.split())

    def assert_gates(self, outputs, *, release, macos="false", rust="true", speech="true",
                     packaging="false", vnc="false"):
        self.assertEqual(outputs, {"release_inputs": release,
                                   "macos_release_inputs": macos, "rust_inputs": rust,
                                   "speech_inputs": speech, "packaging_inputs": packaging,
                                   "vnc_pin": vnc})

    def test_a_new_decoder_rev_qualifies_the_pinned_decoder(self):
        manifest = ('[workspace.dependencies]\n'
                    'vnc = {{ package = "vnc-rs", git = "https://github.com/peters/vnc-rs.git", '
                    'rev = "{}" }}\n')
        pinned = self.commit("Cargo.toml", contents={"Cargo.toml": manifest.format("a" * 40)})
        self.assert_gates(self.detect(), release="true", vnc="true")
        # The same rev again is the same upstream commit, so nothing new is qualified,
        # even when the rest of the manifest changed.
        self.commit("Cargo.toml", contents={"Cargo.toml": manifest.format("a" * 40) + "# note\n"})
        self.assert_gates(self.detect(base=pinned), release="true", vnc="false")

    def test_a_change_to_the_qualification_itself_runs_it_once(self):
        for path in [".github/workflows/ci.yml", "scripts/detect-ci-build-inputs.sh"]:
            with self.subTest(path=path):
                self.setUp()
                self.commit(path)
                # ci.yml is a release input; both paths also feed the browser image step.
                self.assert_gates(self.detect(), vnc="true", packaging="true",
                                  release="true" if path.endswith("ci.yml") else "false")

    def test_a_manifest_the_detector_cannot_read_qualifies_the_decoder(self):
        pinned = self.commit("Cargo.toml", contents={"Cargo.toml": "[workspace]\n"})
        self.commit("Cargo.toml", contents={"Cargo.toml": "this is not TOML\n"})
        self.assert_gates(self.detect(base=pinned), release="true", vnc="true")

    def test_removing_the_decoder_pin_leaves_nothing_to_qualify(self):
        manifest = ('[workspace.dependencies]\n'
                    'vnc = {{ package = "vnc-rs", git = "https://github.com/peters/vnc-rs.git", '
                    'rev = "{}" }}\n')
        pinned = self.commit("Cargo.toml", contents={"Cargo.toml": manifest.format("b" * 40)})
        self.commit("Cargo.toml", contents={"Cargo.toml": "[workspace]\nmembers = []\n"})
        self.assert_gates(self.detect(base=pinned), release="true", vnc="false")

    def test_documentation_only_change_gates_the_release_builds_off(self):
        self.commit("docs/architecture/maintainability.md", "README.md")
        self.assert_gates(self.detect(), release="false")

    def test_source_and_manifest_changes_gate_the_release_matrix(self):
        for path in ["crates/horizon-ui/src/app/mod.rs", "Cargo.toml", "Cargo.lock",
                     "rust-toolchain.toml", "assets/fonts/regular.ttf"]:
            with self.subTest(path=path):
                self.setUp()
                self.commit(path)
                # A manifest the detector cannot read is qualified rather than skipped, and
                # the workflow holds the qualification step itself.
                self.assert_gates(self.detect(), release="true",
                                  vnc="true" if path in ("Cargo.toml", ".github/workflows/ci.yml") else "false")

    def test_packaging_changes_stay_out_of_the_release_matrix(self):
        for path in ["packaging/linux/horizon.desktop", "packaging/linux/install.sh"]:
            with self.subTest(path=path):
                self.setUp()
                self.commit(path)
                self.assert_gates(self.detect(), release="false")

    def test_packaging_changes_build_the_browser_vm_image(self):
        for paths in [["packaging/browser-vm/Dockerfile"],
                      ["packaging/browser-vm/entrypoint.sh", "docs/first-steps.md"],
                      ["crates/horizon-browser-cli/src/main.rs"],
                      ["crates/horizon-browser/src/host.rs", "Cargo.lock"],
                      [".github/workflows/browser-vm-image.yml"],
                      [".github/workflows/ci.yml"],
                      ["scripts/detect-ci-build-inputs.sh"]]:
            with self.subTest(paths=paths):
                self.setUp()
                self.commit(*paths)
                self.assertEqual(self.detect(event="pull_request")["packaging_inputs"], "true")

    def test_other_paths_leave_the_browser_vm_image_alone(self):
        for paths in [["crates/horizon-ui/src/app/mod.rs"],
                      ["packaging/linux/horizon.desktop"],
                      ["docs/testing/procedures/browser-vm-image.md"],
                      [".github/workflows/release.yml"]]:
            with self.subTest(paths=paths):
                self.setUp()
                self.commit(*paths)
                self.assertEqual(self.detect(event="pull_request")["packaging_inputs"], "false")

    def test_the_image_gate_covers_every_publish_workflow_path(self):
        text = (ROOT / ".github" / "workflows" / "browser-vm-image.yml").read_text()
        patterns = paths_in_push_trigger(text)
        self.assertTrue(patterns, "the publish workflow names no path")
        for pattern in patterns:
            with self.subTest(pattern=pattern):
                self.setUp()
                self.commit(pattern.replace("/**", "/sample"))
                self.assertEqual(self.detect(event="pull_request")["packaging_inputs"], "true")

    def test_a_push_builds_the_image_only_for_a_packaging_input(self):
        self.commit("docs/first-steps.md")
        self.assertEqual(self.detect(event="push")["packaging_inputs"], "false")
        self.commit("packaging/browser-vm/Dockerfile")
        self.assertEqual(self.detect(event="push")["packaging_inputs"], "true")
        self.assertEqual(self.detect(event="workflow_dispatch")["packaging_inputs"], "true")

    def test_workflow_and_asset_changes_gate_the_release_matrix(self):
        for path, packaging in [(".github/workflows/ci.yml", "true"),
                                (".github/workflows/release.yml", "false"),
                                ("assets/icons/icon-512.png", "false")]:
            with self.subTest(path=path):
                self.setUp()
                self.commit(path)
                self.assert_gates(self.detect(), release="true", packaging=packaging,
                                  vnc="true" if path.endswith("ci.yml") else "false")

    def test_artifact_build_definition_builds_macos_at_once(self):
        for path in [".github/workflows/release-artifacts.yml",
                     "scripts/select-release-artifact-platforms.py",
                     "scripts/install-ci-video-build-tools.sh",
                     "scripts/package-release-asset.sh"]:
            with self.subTest(path=path):
                self.setUp()
                self.commit(path)
                self.assert_gates(self.detect(), release="true", macos="true")

    def test_source_changes_leave_macos_to_the_nightly_build(self):
        for paths in [["crates/horizon-ui/src/app/mod.rs"], ["Cargo.lock", "Cargo.toml"],
                      ["rust-toolchain.toml"], ["assets/fonts/regular.ttf"],
                      [".github/workflows/macos-release-builds.yml"]]:
            with self.subTest(paths=paths):
                self.setUp()
                self.commit(*paths)
                self.assertEqual(self.detect()["macos_release_inputs"], "false")

    def test_macos_build_inputs_with_other_changes_still_build_macos(self):
        self.commit("docs/plan.md", "crates/horizon-ui/src/lib.rs",
                    "scripts/package-release-asset.sh")
        self.assert_gates(self.detect(), release="true", macos="true")

    def test_a_range_without_changes_gates_the_release_builds_off(self):
        self.assert_gates(self.detect(head=self.base), release="false")

    def test_unknown_diff_bases_build_everything(self):
        self.commit("docs/plan.md")
        for base in ["", ZERO_SHA, "0" * 38, "deadbeef" * 5, "refs/heads/missing"]:
            with self.subTest(base=base):
                self.assert_gates(self.detect(base=base), release="true", macos="true",
                                  packaging="true", vnc="true")

    def test_workflow_dispatch_builds_everything_from_a_resolvable_base(self):
        self.commit("docs/plan.md")
        self.assert_gates(self.detect(event="workflow_dispatch"), release="true",
                          macos="true", packaging="true", vnc="true")

    def test_pull_request_outside_rust_skips_the_rust_jobs(self):
        for paths in [["docs/plan.md"], ["README.md", "AGENTS.md"],
                      [".github/copilot-instructions.md"], [".github/workflows/release.yml"],
                      [".github/dependabot.yml", "docs/testing/procedures/toolbar-menu.md"],
                      [".claude/settings.json"]]:
            with self.subTest(paths=paths):
                self.setUp()
                self.commit(*paths)
                outputs = self.detect(event="pull_request")
                self.assertEqual(outputs["rust_inputs"], "false")

    def test_pull_request_with_any_other_path_runs_the_rust_jobs(self):
        for paths in [["crates/horizon-ui/src/lib.rs"], ["crates/horizon-ui/README.md"],
                      ["Cargo.lock"], [".github/workflows/ci.yml"],
                      ["scripts/ci-cargo-test-shard.sh"], ["examples/cloud.yml"],
                      ["skills/horizon-browser/SKILL.md"], [".horizon/version"],
                      ["docs/architecture/remote-device-testing.schema.json"],
                      ["docs/features/native-smoke.md"], ["docs/plan.md", "crates/x/src/lib.rs"],
                      ["assets/fonts/regular.ttf"], ["rust-toolchain.toml"]]:
            with self.subTest(paths=paths):
                self.setUp()
                self.commit(*paths)
                outputs = self.detect(event="pull_request")
                self.assertEqual(outputs["rust_inputs"], "true")

    def test_moving_a_source_file_into_docs_runs_the_rust_jobs(self):
        source = self.repo / "crates/horizon-core/src/setup_board.rs"
        source.parent.mkdir(parents=True)
        source.write_text("pub fn board() {}\n" * 40)
        self.git("add", "-A")
        self.git("commit", "-m", "add source")
        self.base = self.git("rev-parse", "HEAD")
        (self.repo / "docs").mkdir()
        self.git("mv", "crates/horizon-core/src/setup_board.rs", "docs/setup-board.md")
        self.git("commit", "-m", "move source into docs")
        outputs = self.detect(event="pull_request")
        self.assertEqual(outputs["rust_inputs"], "true")
        self.assertEqual(outputs["release_inputs"], "true")

    def test_paths_git_would_quote_still_gate_the_release_matrix(self):
        for path in ["crates/horizon-ui/src/\u00e9.rs", 'crates/horizon-ui/src/we"ird.rs',
                     "crates/horizon-ui/src/back\\slash.rs"]:
            with self.subTest(path=path):
                self.setUp()
                self.commit(path)
                self.assert_gates(self.detect(), release="true")

    def test_pushes_and_unknown_bases_always_run_the_rust_jobs(self):
        self.commit("docs/plan.md")
        self.assert_gates(self.detect(event="push"), release="false", rust="true")
        self.assert_gates(self.detect(event="pull_request", base=ZERO_SHA),
                          release="true", macos="true", rust="true", packaging="true", vnc="true")

    def write(self, path, text):
        target = self.repo / path
        target.parent.mkdir(parents=True, exist_ok=True)
        target.write_text(text)
        self.git("add", "-A")
        self.git("commit", "-m", f"write {path}")
        return self.git("rev-parse", "HEAD")

    def speech_inputs(self, base=None):
        return self.detect(event="pull_request", base=base)["speech_inputs"]

    def test_pull_request_speech_paths_run_the_speech_tests(self):
        for paths in [["crates/horizon-ui/src/app/speech/mod.rs"],
                      ["crates/horizon-ui/src/app/panels/mod.rs"],
                      ["crates/horizon-ui/README.md"],
                      ["crates/horizon-core/src/speech_config.rs"],
                      ["crates/horizon-core/src/dictation.rs"],
                      ["crates/horizon-x/src/transcribe/mod.rs"],
                      ["crates/horizon-ui/build.rs"], ["Cargo.toml"], ["Cargo.lock"],
                      ["crates/horizon-cloud/Cargo.toml"], ["rust-toolchain.toml"],
                      [".cargo/config.toml"], [".github/workflows/ci.yml"],
                      ["scripts/ci-cargo-test-shard.sh"],
                      ["scripts/install-ci-ubuntu-dependencies.sh"],
                      ["docs/plan.md", "crates/horizon-ui/src/app/speech/capture.rs"]]:
            with self.subTest(paths=paths):
                self.setUp()
                self.commit(*paths)
                self.assertEqual(self.speech_inputs(), "true")

    def test_pull_request_without_speech_inputs_skips_the_speech_tests(self):
        for paths in [["crates/horizon-core/src/board.rs"],
                      ["crates/horizon-core/src/transcript.rs"],
                      ["crates/horizon-cloud/src/lib.rs", "docs/speech.md"],
                      ["assets/plugins/codex/skills/horizon-speech/SKILL.md"],
                      ["scripts/install-ci-video-build-tools.sh"], ["docs/plan.md"]]:
            with self.subTest(paths=paths):
                self.setUp()
                self.commit(*paths)
                self.assertEqual(self.speech_inputs(), "false")

    def test_a_file_that_names_the_speech_feature_runs_the_speech_tests(self):
        path = "crates/horizon-core/src/panel.rs"
        for before, after in [
            ('#[cfg(feature = "speech")]\nfn a() {}\n', '#[cfg(feature = "speech")]\nfn b() {}\n'),
            ("fn a() {}\n", '#[cfg(all(test, feature="speech"))]\nfn a() {}\n'),
            ('#[cfg_attr(not(feature = "speech"), allow(dead_code))]\nfn a() {}\n', "fn a() {}\n"),
            ('const GPU: bool = cfg!(feature = "speech-cuda");\n', "const GPU: bool = true;\n"),
            ('let cuda = env::var_os("CARGO_FEATURE_SPEECH_CUDA");\n', "let cuda = None;\n"),
        ]:
            with self.subTest(before=before, after=after):
                self.setUp()
                self.base = self.write(path, before)
                self.write(path, after)
                self.assertEqual(self.speech_inputs(), "true")

    def test_a_speech_file_elsewhere_does_not_mark_other_paths(self):
        self.base = self.write("crates/horizon-core/src/panel.rs",
                               '#[cfg(feature = "speech")]\nfn a() {}\n')
        self.write("crates/horizon-core/src/board.rs", "// speech is opt-in\nfn c() {}\n")
        self.assertEqual(self.speech_inputs(), "false")

    def test_unusual_paths_that_name_the_speech_feature_run_the_speech_tests(self):
        for path in ['crates/horizon-core/src/we"ird].rs', "crates/horizon-core/src/$(x)\u00e9.rs",
                     "crates/horizon-core/src/back\\slash [x]*.rs", "crates/horizon-core/src/s p.rs"]:
            with self.subTest(path=path):
                self.setUp()
                self.base = self.write(path, '#[cfg(feature = "speech")]\nfn a() {}\n')
                self.write(path, "fn a() {}\n")
                self.assertEqual(self.speech_inputs(), "true")
                self.write("crates/horizon-core/src/other [x]*.rs", "fn o() {}\n")
                self.assertEqual(self.speech_inputs(base="HEAD~1"), "false")

    def test_pushes_dispatches_and_unknown_bases_run_the_speech_tests(self):
        self.commit("crates/horizon-core/src/board.rs")
        self.assertEqual(self.detect(event="push")["speech_inputs"], "true")
        self.assertEqual(self.detect(event="workflow_dispatch")["speech_inputs"], "true")
        self.assertEqual(self.speech_inputs(base=ZERO_SHA), "true")

    def test_wrong_argument_count_fails_without_output(self):
        for arguments in [[], ["push"], ["push", "HEAD"], ["push", "HEAD", "HEAD", "extra"]]:
            with self.subTest(arguments=arguments):
                result = subprocess.run([str(SCRIPT), *arguments], cwd=self.repo,
                                        capture_output=True, text=True)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, "")
                self.assertIn("usage:", result.stderr)


class WorkflowGateTests(unittest.TestCase):
    def test_no_snap_lane_remains(self):
        ci = WORKFLOW.read_text()
        release = RELEASE_WORKFLOW.read_text()
        self.assertNotIn("snap-build", jobs_of(ci))
        self.assertNotIn("publish-snap", jobs_of(release))
        for workflow in (ci, release):
            with self.subTest(workflow=workflow.splitlines()[0]):
                self.assertNotIn("run_snap_build", workflow)
                self.assertNotIn("snapcore/", workflow)
                self.assertNotIn("SNAPCRAFT_STORE_CREDENTIALS", workflow)
        self.assertNotIn("publish_snap", release)
        self.assertFalse((ROOT / "snap").exists())

    def test_rust_jobs_wait_for_the_change_detection_and_run_unless_told_not_to(self):
        workflow = WORKFLOW.read_text()
        jobs = jobs_of(workflow)
        self.assertIn("rust_inputs: ${{ steps.changes.outputs.rust_inputs }}", jobs["changes"])
        self.assertIn("packaging_inputs: ${{ steps.changes.outputs.packaging_inputs }}",
                      jobs["changes"])
        self.assertIn("detect-ci-build-inputs.sh", jobs["changes"])
        for name in RUST_JOBS:
            with self.subTest(job=name):
                self.assertIn("    needs: changes\n", jobs[name])
                # !cancelled(): a failed detection leaves the output empty and still runs the job.
                self.assertIn(
                    "    if: ${{ !cancelled() && needs.changes.outputs.rust_inputs != 'false' }}\n",
                    jobs[name],
                )
        self.assertNotIn("needs.repo-checks.outputs", workflow)

    def test_the_image_lane_builds_only_when_packaging_changes(self):
        jobs = jobs_of(WORKFLOW.read_text())
        self.assertIn("    needs: changes\n", jobs["browser-vm-image"])
        self.assertIn(
            "    if: ${{ !cancelled() && needs.changes.outputs.packaging_inputs == 'true' }}\n",
            jobs["browser-vm-image"],
        )
        self.assertIn("docker build", jobs["browser-vm-image"])
        self.assertIn("packaging/browser-vm/Dockerfile", jobs["browser-vm-image"])
        # Build only: the publish workflow owns the digest on main.
        self.assertNotIn("docker push", jobs["browser-vm-image"])

    def test_only_the_linux_speech_leg_skips_and_only_on_a_pull_request(self):
        jobs = jobs_of(WORKFLOW.read_text())
        self.assertIn("speech_inputs: ${{ steps.changes.outputs.speech_inputs }}",
                      jobs["changes"])
        self.assertIn(
            "      HORIZON_CI_SKIP_SPEECH: ${{ github.event_name == 'pull_request' && "
            "matrix.os == 'ubuntu-latest' && matrix.shard == 'speech' && "
            "needs.changes.outputs.speech_inputs == 'false' }}\n",
            jobs["rust-test"],
        )
        # The saver leg keeps its cache key and main-only save.
        self.assertIn("save-if: ${{ github.ref == 'refs/heads/main' && matrix.save_cache == true }}",
                      jobs["rust-test"])

    def test_every_step_of_the_linux_speech_leg_checks_the_skip_flag(self):
        steps = jobs_of(WORKFLOW.read_text())["rust-test"].split("\n    steps:\n", 1)[1]
        steps = re.split(r"(?m)^      - ", steps)[1:]
        self.assertGreater(len(steps), 5)
        for step in steps:
            with self.subTest(step=step.splitlines()[0]):
                condition = re.search(r"(?m)^(?:        )?if: (.*)$", step)
                condition = condition.group(1) if condition else ""
                if ("startsWith(matrix.os, 'macos-')" in condition
                        or "matrix.shard == 'libs'" in condition
                        or "matrix.shard == 'libs-extra'" in condition):
                    continue
                if "Skip the speech tests" in step:
                    self.assertEqual(condition, "env.HORIZON_CI_SKIP_SPEECH == 'true'")
                    continue
                self.assertIn("env.HORIZON_CI_SKIP_SPEECH != 'true'", condition)

    def test_ci_builds_macos_only_for_artifact_build_inputs_or_a_dispatch(self):
        job = jobs_of(WORKFLOW.read_text())["rust-artifacts"]
        self.assertIn("    uses: ./.github/workflows/release-artifacts.yml\n", job)
        self.assertIn("needs.changes.outputs.release_inputs == 'true'", job)
        platforms = job.split("      platforms: >-\n", 1)[1]
        self.assertEqual(platforms.splitlines()[0].strip(), "linux-x64")
        self.assertIn(
            "${{ (github.event_name == 'workflow_dispatch' || "
            "needs.changes.outputs.macos_release_inputs == 'true') "
            "&& 'macos-arm64 macos-x64' || '' }}",
            platforms.splitlines()[1],
        )
        self.assertIn(
            "macos_release_inputs: ${{ steps.changes.outputs.macos_release_inputs }}",
            jobs_of(WORKFLOW.read_text())["changes"],
        )

    def test_nightly_builds_macos_on_a_schedule_and_on_dispatch(self):
        workflow = NIGHTLY_WORKFLOW.read_text()
        self.assertRegex(workflow, r"(?m)^  schedule:\n    #[^\n]*\n    - cron: '17 2 \* \* \*'$")
        self.assertRegex(workflow, r"(?m)^  workflow_dispatch:$")
        job = jobs_of(workflow)["rust-artifacts"]
        self.assertIn("    uses: ./.github/workflows/release-artifacts.yml\n", job)
        self.assertIn("    if: ${{ !cancelled() && needs.changes.outputs.build != 'false' "
                      "&& !inputs.simulate_failure }}\n", job)
        self.assertIn(f"      platforms: {' '.join(MACOS_PLATFORMS)}\n", job)
        self.assertIn("    if: github.event_name == 'schedule'\n", jobs_of(workflow)["changes"])

    def test_artifact_builds_keep_their_cache_keys_and_main_only_saves(self):
        workflow = ARTIFACTS_WORKFLOW.read_text()
        job = jobs_of(workflow)["rust-artifacts"]
        self.assertIn("          save-if: ${{ github.ref == 'refs/heads/main' }}\n", job)
        self.assertIn("          key: ${{ matrix.cache_key }}\n", job)
        # rust-cache hashes CARGO_* and RUST* into its key; a different set
        # would start every artifact cache cold.
        self.assertEqual(top_env(workflow), top_env(WORKFLOW.read_text()))


    def test_artifact_workflow_passes_the_selection_to_its_matrix(self):
        workflow = ARTIFACTS_WORKFLOW.read_text()
        self.assertRegex(workflow, r"(?m)^  workflow_call:\n    inputs:\n      platforms:\n")
        jobs = jobs_of(workflow.split("\njobs:\n", 1)[1])
        self.assertIn("PLATFORMS: ${{ inputs.platforms }}", jobs["platforms"])
        self.assertIn('select-release-artifact-platforms.py "$PLATFORMS" >> "$GITHUB_OUTPUT"',
                      jobs["platforms"])
        self.assertIn("include: ${{ steps.select.outputs.include }}", jobs["platforms"])
        self.assertIn("    needs: platforms\n", jobs["rust-artifacts"])
        self.assertIn("include: ${{ fromJSON(needs.platforms.outputs.include || '[]') }}",
                      jobs["rust-artifacts"])


def top_env(workflow):
    block = re.search(r"(?ms)^env:\n(.*?)^\S", workflow).group(1)
    return dict(re.findall(r"(?m)^  ([A-Z_]+): (.*)$", block))


def jobs_of(workflow):
    return dict(re.findall(r"^  ([\w-]+):\n(.*?)(?=^  [\w-]+:|\Z)", workflow, re.M | re.S))


class PlatformSelectionTests(unittest.TestCase):
    def select(self, *arguments):
        return subprocess.run([sys.executable, "-B", str(SELECT), *arguments],
                              capture_output=True, text=True)

    def include(self, selection):
        result = self.select(selection)
        self.assertEqual(result.returncode, 0, result.stderr)
        key, value = result.stdout.strip().split("=", 1)
        self.assertEqual(key, "include")
        return json.loads(value)

    def test_selects_the_named_platforms_with_empty_gaps(self):
        include = self.include("linux-x64 macos-arm64\n ")
        self.assertEqual([entry["name"] for entry in include], ["Linux x64", "macOS arm64"])
        include = self.include("  macos-arm64   macos-x64 ")
        self.assertEqual([entry["os"] for entry in include], ["macos-latest", "macos-15-intel"])

    def test_cache_keys_and_assets_stay_the_same(self):
        include = self.include("linux-x64 macos-arm64 macos-x64")
        self.assertEqual(
            [(e["cache_key"], e["release_asset"], e["binary_path"], e["asset_kind"])
             for e in include],
            [("linux-artifacts", "horizon-linux-x64.tar.gz", "target/release/horizon", "tar"),
             ("macos-artifacts", "horizon-osx-arm64.tar.gz", "target/release/horizon", "tar"),
             ("macos-intel-artifacts", "horizon-osx-x64.tar.gz", "target/release/horizon", "tar")],
        )

    def test_callers_name_only_known_platforms(self):
        ci = jobs_of(WORKFLOW.read_text())["rust-artifacts"]
        nightly = jobs_of(NIGHTLY_WORKFLOW.read_text())["rust-artifacts"]
        named = set(re.findall(r"\b(?:linux|macos|windows)-(?:x64|arm64)\b", ci + nightly))
        self.assertEqual(len(self.include(" ".join(sorted(named)))), 3)
        self.assertEqual(
            [e["id"] for e in self.include(" ".join(MACOS_PLATFORMS))], MACOS_PLATFORMS
        )

    def test_an_empty_or_unknown_selection_fails(self):
        for arguments in [[""], [" \n "], ["linux-x64 macos-arm"], ["linux"], [], ["a", "b"]]:
            with self.subTest(arguments=arguments):
                result = self.select(*arguments)
                self.assertEqual(result.returncode, 2)
                self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()
