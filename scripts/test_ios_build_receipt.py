"""Exercise the protected receipt step without a real signing identity."""
import argparse
import importlib.util
from pathlib import Path
import plistlib
import subprocess
import tempfile
import unittest
from unittest.mock import patch
import zipfile


spec = importlib.util.spec_from_file_location("receipt", Path(__file__).with_name("verify-ios-test-build.py"))
tool = importlib.util.module_from_spec(spec)
spec.loader.exec_module(tool)


class ReceiptTest(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.args = argparse.Namespace(ipa=Path(work.name) / "app.ipa", project="weather",
                                       team="ABCDEF1234", identifier="test.weather", revision="a" * 40,
                                       environment="test")

    def build(self, platform="iPhoneOS", environment="test", extra=None):
        info = {"CFBundleSupportedPlatforms": [platform], "CFBundlePackageType": "APPL",
                "DTPlatformName": "iphoneos", "CFBundleIdentifier": "test.weather",
                "HorizonTestRevision": self.args.revision, "HorizonTestEnvironment": environment}
        with zipfile.ZipFile(self.args.ipa, "w") as archive:
            archive.writestr("Payload/Weather.app/Info.plist", plistlib.dumps(info))
            if extra:
                archive.writestr(extra, b"data")

    @patch.object(tool.sys, "platform", "darwin")
    @patch.object(tool.subprocess, "run")
    def test_receipt_requires_verified_device_signature_and_pinned_team(self, run):
        self.build()
        data = tool.receipt(self.args)
        self.assertEqual(len(data.splitlines()), 6)
        self.assertTrue(data.startswith("horizon-ios-device-v1\nweather\ntest.weather\ntest\n"))
        self.assertEqual(run.call_count, 2)
        self.assertIn("--deep", run.call_args_list[0].args[0])
        self.assertIn('certificate leaf[subject.OU] = "ABCDEF1234"', run.call_args.args[0][-2])
        run.side_effect = subprocess.CalledProcessError(1, ["codesign"])
        with self.assertRaises(subprocess.CalledProcessError):
            tool.receipt(self.args)

    @patch.object(tool.sys, "platform", "darwin")
    @patch.object(tool.subprocess, "run")
    def test_requires_matching_bounded_directory_before_verification(self, run):
        self.build()
        with zipfile.ZipFile(self.args.ipa, "a") as archive:
            archive.comment = b"unexpected"
        with self.assertRaises(ValueError):
            tool.receipt(self.args)
        run.assert_not_called()

    @patch.object(tool.sys, "platform", "darwin")
    @patch.object(tool.subprocess, "run")
    def test_rejects_simulator_production_and_parent_paths_before_signature_check(self, run):
        for kwargs in ({"platform": "iPhoneSimulator"}, {"environment": "production"},
                       {"extra": "Payload/Weather.app/../../outside"}):
            self.build(**kwargs)
            with self.assertRaises(ValueError):
                tool.receipt(self.args)
        run.assert_not_called()


if __name__ == "__main__":
    unittest.main()
