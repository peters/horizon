"""Exercise the release scripts using only synthetic binaries in a private tree."""
import os
from pathlib import Path
import plistlib
import shutil
import subprocess
import tarfile
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[1]
LINUX = ["horizon", "horizon-desktop-host"]
MAC = [*LINUX, "horizon-desktop-macos"]
BUNDLE = "packaging/macos/make_app_bundle.sh"
PACKAGE = "scripts/package-release-asset.sh"
BUILD = "scripts/desktop-release.sh"
FORMULA = "scripts/render-homebrew-formula.sh"


class DesktopReleaseTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="desktop release ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        for script in (BUILD, PACKAGE, BUNDLE, FORMULA):
            (self.root / script).parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(ROOT / script, self.root / script)
        self.bins = self.root / "target/release"
        self.bins.mkdir(parents=True)
        for name in (*MAC, "unrelated"):
            self.write_program(self.bins / name, name)
        self.host = self.root / "crates/horizon-desktop-host"
        (self.host / "platform/macos").mkdir(parents=True)
        (self.host / "platform/macos/build.sh").write_text('echo "$1" > swift.args\n')
        self.write_program(self.root / "uname", 'if [ "$1" = -m ]; then echo arm64; else echo "$PLATFORM"; fi')
        self.write_program(self.root / "lipo", '[ "$#" -eq 3 ] && [ -f "$1" ] && '
                           '[ "$2" = -verify_arch ] && [ "$3" = arm64 ] && ! grep -q wrong_arch "$1"')
        self.write_program(self.root / "cargo", 'echo "$@" > cargo.args')
        self.write_program(self.root / "otool", 'echo "minos 12.0"\necho "minos 15.2"')
        self.write_program(self.root / "sips", 'touch "$6"')

    @staticmethod
    def write_program(path, body):
        path.write_text("#!/bin/sh\n" + body + "\n")
        path.chmod(0o755)

    def invoke(self, platform, script, *args, success=True):
        env = dict(os.environ, PATH=f"{self.root}:{os.environ['PATH']}",
                   PLATFORM=platform, TMPDIR=str(self.root))
        result = subprocess.run(["bash", script, *args], env=env, cwd=self.root,
                                capture_output=True, text=True, timeout=15)
        self.assertEqual(result.returncode == 0, success, result.stderr)
        return result.stdout

    def package(self, platform, success=True):
        archive = self.root / "desktop.tar.gz"
        self.invoke(platform, PACKAGE, "--binary", self.bins / "horizon",
                    "--kind", "tar", "--output", archive, success=success)
        return archive

    def assert_archive(self, platform, names):
        with tarfile.open(self.package(platform)) as archive:
            self.assertEqual(archive.getnames(), names)
            for member in archive:
                self.assertTrue(member.isfile())
                self.assertEqual(member.mode, 0o755)
                self.assertEqual(archive.extractfile(member).read(),
                                 (self.bins / member.name).read_bytes())

    def formula(self):
        return self.invoke("Linux", FORMULA, "--version", "1.2.3",
                           "--macos-arm64-sha", "a" * 64, "--macos-x64-sha", "b" * 64,
                           "--linux-x64-sha", "c" * 64)

    def test_native_builds_and_archives(self):
        for os_name, programs in [("Linux", LINUX), ("Darwin", MAC)]:
            with self.subTest(platform=os_name):
                self.invoke(os_name, BUILD, "--locked")
                args = (self.root / "cargo.args").read_text()
                self.assertIn("-p horizon-ui -p horizon-desktop-host", args)
                self.assertIn("--locked", args)
                swift = self.root / "swift.args"
                self.assertEqual(swift.exists(), os_name == "Darwin")
                if swift.exists():
                    self.assertEqual(swift.read_text().strip(), "target/release")
                self.assert_archive(os_name, programs)

    def test_mac_archive_from_relative_release_directory(self):
        self.invoke("Darwin", PACKAGE, "--binary", "target/release/horizon",
                    "--kind", "tar", "--output", "desktop.tar.gz")
        with tarfile.open(self.root / "desktop.tar.gz") as archive:
            self.assertEqual(archive.getnames(), MAC)

    def test_macos_companion_build_failure_stops_before_cargo(self):
        (self.host / "platform/macos/build.sh").write_text("exit 1\n")
        self.invoke("Darwin", BUILD, "--locked", success=False)
        self.assertFalse((self.root / "cargo.args").exists())

    def test_no_partial_or_linked_packages(self):
        self.assertFalse(self.package("unknown", success=False).exists())
        helper = self.bins / MAC[-1]
        helper.unlink()
        self.assertFalse(self.package("Darwin", success=False).exists())
        helper = self.bins / LINUX[-1]
        helper.chmod(0o644)
        self.assertFalse(self.package("Linux", success=False).exists())
        helper.unlink()
        helper.symlink_to(self.bins / "unrelated")
        self.assertFalse(self.package("Linux", success=False).exists())

    def test_mac_rejects_mixed_architectures(self):
        for name in MAC:
            with self.subTest(program=name):
                self.write_program(self.bins / name, "wrong_arch")
                self.assertFalse(self.package("Darwin", success=False).exists())
                self.invoke("Darwin", BUNDLE, success=False)
                self.assertFalse((self.root / "target/Horizon.app").exists())
                self.write_program(self.bins / name, name)

    def test_recover_tag_before_host(self):
        self.host.rename(self.root / "unavailable")
        self.invoke("Darwin", BUILD)
        self.assertNotIn("-p horizon-desktop-host", (self.root / "cargo.args").read_text())
        self.assertFalse((self.root / "swift.args").exists())
        self.assert_archive("Darwin", ["horizon"])
        self.assertNotIn("horizon-desktop", self.formula())

    def test_bundle_upgrade_and_incomplete_build(self):
        destination = self.root / "private applications"
        args = ("Darwin", BUNDLE, "--install", "--applications-dir", destination)
        self.invoke(*args)
        app = destination / "Horizon.app/Contents"
        with (app / "Info.plist").open("rb") as f:
            info = plistlib.load(f)
        self.assertEqual(info["LSMinimumSystemVersion"], "12.0")
        self.assertNotIn("NSMicrophoneUsageDescription", info)
        for name in MAC:
            self.write_program(self.bins / name, "updated")
        self.invoke(*args)
        installed = app / "MacOS"
        self.assertCountEqual([path.name for path in installed.iterdir()], MAC)
        for name in MAC:
            self.assertEqual((installed / name).read_bytes(), (self.bins / name).read_bytes())
        (self.bins / MAC[-1]).unlink()
        self.invoke(*args, success=False)
        self.assertIn("updated", (installed / MAC[-1]).read_text())

    def test_homebrew_installs_from_the_same_hashed_archive(self):
        formula = self.formula()
        for digit in "abc":
            self.assertIn(f'sha256 "{digit * 64}"', formula)
        self.assertIn("bin.install(*desktop_programs)", formula)
        self.assertIn("%w[horizon horizon-desktop-host]", formula)
        self.assertIn('names << "horizon-desktop-macos" if OS.mac?', formula)
        self.assertIn("assert_predicate bin/name, :executable?", formula)


if __name__ == "__main__":
    unittest.main()
