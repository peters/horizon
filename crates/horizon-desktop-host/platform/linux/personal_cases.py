"""Portal and private-state tests. No D-Bus service, display or actual permission request."""
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import Mock, patch


class PersonalTest(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.path = self.home / ".horizon-personal-desktop" / "portal"
        self.enterContext(patch.object(host.ControlState, "account_home", return_value=str(self.home)))
        self.enterContext(patch.object(host, "local_session", return_value="/seat"))
        self.enterContext(patch.object(host, "local_parent", return_value=True))
        self.enterContext(patch.object(host.Gio, "bus_get_sync", return_value=Mock()))
        # Each synthetic connection gets a separate worker, as it does in production.
        self.enterContext(patch.object(host.threading, "Thread", side_effect=lambda *a, **kw: Mock()))
        self.enterContext(patch.object(host.GLib, "timeout_add"))
        self.enterContext(patch("builtins.print"))
        self.enterContext(patch.object(host.Gio, "SettingsSchemaSource"))
        settings = self.enterContext(patch.object(host.Gio, "Settings"))
        self.banners = settings.new_full.return_value.get_boolean
        self.banners.return_value = True

    def request(self, mode="view", setup=False):
        args = ["--personal-setup"] if setup else ["--personal", "--video"]
        if mode == "control":
            args.append("--control")
        profile = host.Personal(args)
        service = host.Host(-1, profile.control, (Mock(), "/seat"), video=profile.video, personal=profile)
        service.capture.send = Mock()
        self.addCleanup(service.preferences.close)
        self.calls = {}

        def request(interface, method, signature, args, options, done):
            self.calls[method] = {key: value.unpack() for key, value in options.items()}
            if method != "Start":
                done({"session_handle": "/session/test"})

        def reply(bus, path, interface, method, *_):
            return {"GetActive": host.GLib.Variant("(b)", (False,)),
                    "GetCapabilities": host.GLib.Variant("(as)", (["body", "actions"],)),
                    "Notify": host.GLib.Variant("(u)", (7,))}[method]

        service.request = request
        service.bus.call_sync.side_effect = reply
        service.start()
        return service

    def setup_grant(self, mode):
        service = self.request(mode, setup=True)
        self.assertNotIn("restore_token", self.calls["SelectSources"])
        owner = "SelectDevices" if mode == "control" else "SelectSources"
        self.assertEqual(self.calls[owner]["persist_mode"], 2)
        service.authorized(self.result(mode, "first"))
        service.preferences.close()
        service.capture.send.assert_called_once_with(f"READY {mode}\n".encode())
        self.assertIsNone(service.inputs)
        self.assertIsNone(service.worker)
        self.assertTrue(service.capture.stopped.is_set())
        self.assertEqual(self.path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.path.parent.stat().st_mode & 0o777, 0o700)

    @staticmethod
    def result(mode, token):
        return {"streams": [(7, {"size": (640, 360), "source_type": 1})],
                "devices": 3 if mode == "control" else 0, "restore_token": token}

    def test_setup_rotation_stop_and_ssh_isolation(self):
        with host.ControlState.open(create=True) as state:
            state.write("ssh")
        for mode, owner in (("view", "SelectSources"), ("control", "SelectDevices")):
            self.setup_grant(mode)
            service = self.request(mode)
            self.assertEqual(self.calls[owner]["restore_token"], "first")
            if mode == "control":
                self.assertNotIn("persist_mode", self.calls["SelectSources"])
            self.assertFalse(self.path.exists())
            service.authorized(self.result(mode, "next"))
            self.assertEqual(self.path.read_text(), mode + "\nnext")
            service.worker.start.assert_called_once()
            self.assertEqual(service.personal.notification, 7)
            self.assertTrue(service.personal.check_grant())
            service.personal.notification_event(7, "stop")
            self.assertTrue(service.capture.stopped.is_set())
            service.preferences.close()
            self.assertEqual(host.forget_personal(), 0)
            self.assertEqual((self.home / ".horizon-desktop/control").read_text(), "ssh")

    def test_deny_missing_mode_change_and_forget_while_active(self):
        self.assertTrue(self.request("control").failed)
        self.setup_grant("view")
        for setup in (True, False):
            service = self.request("control", setup)
            self.assertTrue(service.failed)
            self.assertNotIn("SelectDevices", self.calls)
            service.preferences.close()
        service = self.request()
        service.authorized(self.result("view", "next"))
        self.assertEqual(host.forget_personal(), 0)
        self.assertFalse(service.personal.check_grant())
        self.assertTrue(service.capture.stopped.is_set())

    def test_invalid_portal_results_no_capture(self):
        for changes in ({"streams": []}, {"streams": [(1, {"source_type": 2})]},
                        {"devices": 3}, {"clipboard_enabled": True}, {"restore_token": None},
                        {"restore_token": ""}, {"restore_token": "a" * 4097}):
            service = self.request(setup=True)
            with self.assertRaises(ValueError):
                service.authorized({**self.result("view", "first"), **changes})
            service.preferences.close()
            self.assertIsNone(service.worker)
            self.assertFalse(self.path.exists())

    def test_no_capture_if_cancelled_or_stop_notice_unavailable(self):
        self.setup_grant("control")
        service = self.request("control")
        service.stop()
        service.preferences.close()
        self.assertFalse(self.path.exists())
        self.setup_grant("control")
        service = self.request("control")
        self.banners.return_value = False
        with self.assertRaises(ValueError):
            service.authorized(self.result("control", "next"))
        self.assertIsNone(service.worker)

    def test_strict_flags(self):
        for args in (["--personal-setup", "--video"], ["--personal", "--managed"],
                     ["--personal", "--control", "--control"], ["--personal", "--remember-control"]):
            with self.assertRaises(ValueError):
                host.Personal(args)
        self.assertTrue(host.Personal(["--personal", "--control", "--video"]).video)
