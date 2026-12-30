"""Private, headless tests. No session bus, compositor, input device or network."""
import types
import tempfile
import os
from pathlib import Path
import select
import sys
import threading
import time
import unittest
from unittest.mock import Mock, patch

if __name__ == "__main__" and "--gi-only" in sys.argv:
    sys.argv.remove("--gi-only")
    # Hide only the optional python3-gst-1.0 modules for this test process.
    for name in ("Gst", "GstApp", "GstVideo", "GstAudio", "GstPbutils",
                 "GstAnalytics", "_gi_gst", "_gi_gst_analytics"):
        sys.modules["gi.overrides." + name] = None

host = types.ModuleType("host")
for filename in ("remember.py", "managed.py", "unattended.py", "video.py", "personal.py", "host.py"):
    source = Path(__file__).with_name(filename)
    exec(compile(source.read_bytes(), str(source), "exec"), host.__dict__)
host.Gst.init(None)
cases = Path(__file__).with_name("personal_cases.py")
exec(compile(cases.read_bytes(), str(cases), "exec"))


class DiscoveryTest(unittest.TestCase):
    def test_only_one_active_unlocked_local_wayland_session(self):
        sessions = [("1", 99, "other", "seat0", "/other"),
                    ("2", 101, "user", "", "/ssh"),
                    ("3", 101, "user", "seat0", "/desktop")]
        desktop = dict(Type="wayland", Class="user", Active=True, Remote=False, LockedHint=False)
        bus = Mock()
        for change in ({}, dict(Active=False), dict(Remote=True), dict(LockedHint=True),
                       dict(LockedHint=None), dict(Type="x11"), dict(Class="greeter")):
            with self.subTest(change=change):
                bus.call_sync.side_effect = [
                    Mock(unpack=lambda: (sessions,)), Mock(unpack=lambda: ({**desktop, **change},))]
                if change:
                    with self.assertRaises(ValueError):
                        host.local_session(bus, 101)
                else:
                    self.assertEqual(host.local_session(bus, 101), "/desktop")
                self.assertEqual(bus.call_sync.call_args.args[1], "/desktop")
        for locked, accepted in ((False, True), (True, True), (None, False)):
            bus.call_sync.side_effect = [
                Mock(unpack=lambda: (sessions,)), Mock(unpack=lambda: ({**desktop, "LockedHint": locked},))]
            if accepted:
                self.assertEqual(host.local_session(bus, 101, True), "/desktop")
            else:
                with self.assertRaises(ValueError):
                    host.local_session(bus, 101, True)
        sessions.append(("4", 101, "user", "seat1", "/second"))
        bus.call_sync.side_effect = [Mock(unpack=lambda: (sessions,))] + [Mock(unpack=lambda: (desktop,))] * 2
        with self.assertRaises(ValueError):
            host.local_session(bus, 101)

    def test_ssh_uses_only_the_current_accounts_private_runtime(self):
        env = dict(SSH_CONNECTION="test", WAYLAND_DISPLAY="wayland-7", XDG_RUNTIME_DIR="/foreign",
                   DBUS_SESSION_BUS_ADDRESS="unix:path=/foreign/bus", DBUS_SYSTEM_BUS_ADDRESS="invalid")
        directory = Mock(st_mode=host.stat.S_IFDIR | 0o700, st_uid=101)
        socket = Mock(st_mode=host.stat.S_IFSOCK | 0o600, st_uid=101)
        with (patch.dict(os.environ, env, clear=True), patch.object(os, "getuid", return_value=101),
              patch.object(os, "geteuid", return_value=101), patch.object(os, "stat") as info,
              patch.object(host.Gio, "bus_get_sync", return_value=Mock()) as bus,
              patch.object(host, "local_session", return_value="/desktop"),
              patch.object(host, "property_call", return_value=101) as owner):
            info.side_effect = [directory, socket]
            self.assertEqual(host.desktop_session(), (bus.return_value, "/desktop"))
            self.assertEqual(os.environ["XDG_RUNTIME_DIR"], "/run/user/101")
            self.assertEqual(os.environ["DBUS_SESSION_BUS_ADDRESS"], "unix:path=/run/user/101/bus")
            self.assertNotIn("DBUS_SYSTEM_BUS_ADDRESS", os.environ)
            self.assertEqual(info.call_args.args[0], "/run/user/101/bus")
            for other in (Mock(st_uid=42, st_mode=socket.st_mode), Mock(st_uid=101, st_mode=host.stat.S_IFLNK)):
                info.side_effect = [directory, other]
                with self.assertRaises(ValueError):
                    host.desktop_session()
            info.side_effect = [directory, socket]
            owner.return_value = 42
            with self.assertRaises(ValueError):
                host.desktop_session()

    def test_lock_or_seat_change_stops_capture(self):
        for changed, invalid in (({"Active": False}, []), ({"LockedHint": True}, []), ({}, ["Active"])):
            with patch.object(host.Gio, "bus_get_sync", return_value=Mock()):
                service = host.Host(-1, False)
            params = Mock(unpack=lambda: (host.LOGIN + ".Session", changed, invalid))
            service.session_changed(None, None, None, None, None, params)
            self.assertTrue(service.capture.stopped.is_set())


class RememberTest(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.folder = self.home / ".horizon-desktop"
        self.path = self.folder / "control"
        self.enterContext(patch.object(host.ControlState, "account_home", return_value=str(self.home)))
        self.enterContext(patch.object(host.Gio, "bus_get_sync", return_value=Mock()))
        self.enterContext(patch.object(host.threading, "Thread"))
        self.enterContext(patch("builtins.print"))

    @staticmethod
    def approval(**changes):
        return {"streams": [(7, {"size": (960, 540), "source_type": 1})],
                "devices": 3, "restore_token": "first", **changes}

    def request(self, control=True, *, locked=False):
        service = host.Host(-1, control)
        self.addCleanup(service.preferences.close)
        calls = {}

        def request(interface, method, signature, args, options, done):
            if method == "SelectDevices":
                self.assertEqual(interface, host.REMOTE)
                self.assertEqual(options["types"].unpack(), 3)
                if "persist_mode" in options:
                    self.assertEqual(options["persist_mode"].get_type_string(), "u")
            else:
                self.assertNotIn("restore_token", options)
                self.assertNotIn("persist_mode", options)
            calls[method] = {key: value.unpack() for key, value in options.items()}
            if method != "Start":
                done({"session_handle": "/session/test"})

        service.request = request
        service.bus.call_sync.return_value = host.GLib.Variant("(b)", (locked,))
        service.start()
        self.assertEqual(service.failed, locked)
        self.assertEqual("Start" in calls, not locked)
        return service, calls.get("SelectDevices")

    def test_setup_view_restore_rotate_and_forget(self):
        self.assertEqual(host.set_control_preference(False), 0)
        self.assertFalse(self.folder.exists())
        self.assertEqual(host.set_control_preference(True), 0)
        self.assertEqual(self.folder.stat().st_mode & 0o777, 0o700)
        self.assertEqual(self.path.stat().st_mode & 0o777, 0o600)
        self.assertEqual(self.path.read_bytes(), b"")
        self.assertIsNone(self.request(control=False)[1])
        self.assertTrue(self.path.exists())
        service, options = self.request()
        self.assertEqual(options, {"types": 3, "persist_mode": 2})
        self.assertFalse(self.path.exists())
        self.assertEqual(host.set_control_preference(False), 1)
        self.assertEqual(host.set_control_preference(True), 1)
        with self.assertRaises(BlockingIOError), host.ControlState.open():
            pass
        service.authorized(self.approval())
        self.assertEqual(host.set_control_preference(True), 0)
        for previous, replacement in (("first", "first"), ("first", "second")):
            service, options = self.request()
            self.assertEqual(options, {"types": 3, "persist_mode": 2, "restore_token": previous})
            self.assertFalse(self.path.exists())
            service.authorized(self.approval(restore_token=replacement))
            self.assertEqual(self.path.read_text(), replacement)
        self.assertEqual(host.set_control_preference(False), 0)
        self.assertFalse(self.path.exists())
        self.assertEqual(self.request()[1], {"types": 3})

    def test_no_replacement_or_cancel_does_not_restore_again(self):
        for result in (None, {}, {"restore_token": ""}):
            self.assertEqual(host.set_control_preference(True), 0)
            self.request()[0].authorized(self.approval())
            service, options = self.request()
            self.assertEqual(options["restore_token"], "first")
            if result is None:
                service.stop()
                service.preferences.close()
            else:
                reply = self.approval()
                del reply["restore_token"]
                service.authorized({**reply, **result})
                service.worker.start.assert_called()
            self.assertFalse(self.path.exists())
            self.assertEqual(self.request()[1], {"types": 3})

    def test_locked_or_invalid_portal_cannot_save_a_grant(self):
        for change in (None, {"streams": []}, {"devices": 1}, {"clipboard_enabled": True},
                       {"restore_token": "x" * 4097}, {"restore_token": 12}):
            self.assertEqual(host.set_control_preference(True), 0)
            self.request(locked=True)
            self.assertTrue(self.path.exists())
            service, _ = self.request()
            if change is None:
                service.bus.call_sync.return_value = host.GLib.Variant("(b)", (True,))
            with self.assertRaises(ValueError):
                service.authorized(self.approval(**(change or {})))
            service.preferences.close()
            self.assertIsNone(service.worker)
            self.assertFalse(self.path.exists())

    def test_private_regular_file_only(self):
        other = self.home / "other"
        other.write_bytes(b"untouched")
        self.folder.symlink_to(self.home)
        self.assertEqual(host.set_control_preference(True), 1)
        self.folder.unlink()
        self.folder.mkdir(mode=0o755)
        self.folder.chmod(0o755)
        self.assertEqual(host.set_control_preference(True), 1)
        self.folder.chmod(0o700)
        self.path.symlink_to(other)
        self.assertEqual(host.set_control_preference(True), 1)
        self.path.unlink()
        os.mkfifo(self.path, 0o600)
        self.assertEqual(host.set_control_preference(True), 1)
        self.path.unlink()
        other.chmod(0o600)
        os.link(other, self.path)
        self.assertEqual(host.set_control_preference(True), 1)
        self.path.unlink()
        self.assertEqual(other.read_bytes(), b"untouched")
        self.path.write_bytes(b"")
        self.path.chmod(0o644)
        self.assertEqual(host.set_control_preference(True), 1)
        self.path.chmod(0o600)
        for data in (b"x" * 4097, b"\x00", b"\xff"):
            self.path.write_bytes(data)
            self.assertEqual(host.set_control_preference(True), 1)
        self.assertEqual(host.set_control_preference(False), 0)

    def test_interrupted_write_discards_pending_grant(self):
        self.assertEqual(host.set_control_preference(True), 0)
        service, _ = self.request()
        with patch.object(host.os, "replace", side_effect=OSError), self.assertRaises(OSError):
            service.authorized(self.approval())
        self.assertEqual(list(self.folder.iterdir()), [])
        self.assertIsNone(service.worker)


class ManagedTest(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch("builtins.print"))
        self.enterContext(patch.object(host, "local_session", return_value="/seat"))
        self.enterContext(patch.object(host.threading, "Thread"))
        self.enterContext(patch.object(host.Gio, "SettingsSchemaSource"))
        settings = self.enterContext(patch.object(host.Gio, "Settings"))
        self.banners = settings.new_full.return_value.get_boolean
        self.banners.return_value = True
        self.properties = {"ShellVersion": "50.1", "SupportedDeviceTypes": 3,
                           "SessionId": "id", "Parameters": {"size": (640, 360)}}
        self.logical = (0, 0, 1.0, 0, True, [("Display", "", "", "")], {})
        self.displays = [self.logical]
        self.replies = {"GetCapabilities": ["actions", "body"], "Notify": 7,
                        "GetConnectionUnixProcessID": 23, "GetActive": False, "RecordMonitor": "/stream"}
        self.denied = None

    def reply(self, service, path, interface, method, params, expected, *_):
        self.calls.append((service, method, params))
        if self.denied == method:
            raise PermissionError
        if method == "GetCurrentState":
            return host.GLib.Variant(expected.dup_string(), (1, [], self.displays, {}))
        if method == "Get":
            name = params.unpack()[1]
            value = self.properties.get(name, 4 if service == host.CAST else 1)
        elif method == "CreateSession":
            value = "/desktop" if service == host.DESKTOP else "/cast"
        else:
            value = self.replies.get(method)
        return Mock(unpack=lambda: (value,))

    def launch(self, control=True, operator="Support_1", seat=True):
        self.calls = []
        bus = Mock()
        bus.call_sync.side_effect = self.reply
        login = (Mock(), "/seat") if seat else None
        with patch.object(host.Gio, "bus_get_sync", return_value=bus):
            service = host.Host(-1, control, login, host.Managed(operator))
        self.addCleanup(service.preferences.close)
        service.start()
        self.assertNotIn(host.PORTAL, [name for name, _, _ in self.calls])
        return service

    def signal(self, service, name, *values):
        for args, _ in service.bus.signal_subscribe.call_args_list:
            if args[2] == name:
                args[6](None, None, None, None, None, Mock(unpack=lambda: values))
                return
        self.fail(f"missing subscription: {name}")

    def test_view_has_no_input_service_and_dismissal_stops_sharing(self):
        service = self.launch(control=False)
        self.assertFalse(service.failed)
        self.assertIsNone(service.worker)
        self.assertNotIn(host.DESKTOP, [name for name, _, _ in self.calls])
        methods = [method for _, method, _ in self.calls]
        self.assertLess(methods.index("Notify"), methods.index("Start"))
        note = self.calls[methods.index("Notify")][2].unpack()
        self.assertEqual(note[4:6], ("Support_1 can view this desktop.", ["stop", "Stop sharing"]))
        self.signal(service, "PipeWireStreamAdded", 18)
        service.worker.start.assert_called_once()
        self.assertIsNone(service.inputs)
        self.signal(service, "ActionInvoked", 9, "stop")
        self.assertFalse(service.capture.stopped.is_set())
        self.signal(service, "NotificationClosed", 7, 2)
        self.assertTrue(service.capture.stopped.is_set())
        service.preferences.close()
        self.assertEqual([call.args[3] for call in service.bus.call.call_args_list], ["Stop", "CloseNotification"])

    def test_control_uses_one_linked_stream_and_releases_input_on_pause(self):
        service = self.launch()
        options = [params.unpack()[0] for name, method, params in self.calls
                   if name == host.CAST and method == "CreateSession"]
        self.assertEqual(options, [{"remote-desktop-session-id": "id"}])
        self.signal(service, "PipeWireStreamAdded", 18)
        self.assertFalse(service.failed)
        service.command(b"pointer 3 4 1")
        self.assertFalse(service.inputs.queued)
        service.capture.frame = (1280, 720)
        service.inputs.keyboard_ready_at = 0
        with patch.object(host.GLib, "timeout_add"), patch.object(host.time, "monotonic", return_value=1):
            service.command(b"pointer 3 4 1")
            service.command(b"key 65505 1")
            self.assertFalse(service.dispatch())
        service.command(b"rate 0")
        self.assertEqual([(method, params.unpack()) for name, method, params in self.calls
                          if name == host.DESKTOP and method.startswith("Notify")], [
            ("NotifyPointerMotionAbsolute", ("/stream", 1.75, 2.25)), ("NotifyPointerButton", (272, True)),
            ("NotifyKeyboardKeysym", (65505, True)), ("NotifyPointerButton", (272, False)),
            ("NotifyKeyboardKeysym", (65505, False))])

    def test_stop_lock_display_change_and_invalid_stream_prevent_first_frame(self):
        for name, values in (("ActionInvoked", (7, "stop")), ("ActiveChanged", (True,)), ("Closed", ()),
                             ("MonitorsChanged", ()), ("PipeWireStreamAdded", (0,))):
            with self.subTest(signal=name):
                service = self.launch()
                self.signal(service, name, *values)
                self.signal(service, "PipeWireStreamAdded", 18)
                self.assertTrue(service.capture.stopped.is_set())
                self.assertIsNone(service.worker)
        service = self.launch()
        self.replies["GetActive"] = True
        self.signal(service, "PipeWireStreamAdded", 18)
        self.assertTrue(service.failed)
        self.assertIsNone(service.worker)

    def test_no_fallback_on_denial_or_unsupported_configuration(self):
        for method in ("CreateSession", "Notify", "RecordMonitor", "Start"):
            self.denied = method
            self.assertTrue(self.launch().failed)
        self.denied = None
        for operator in ("", "user name", "bad\n", "a" * 33, "--control", "ø"):
            self.assertTrue(self.launch(operator=operator).failed)
        self.assertTrue(self.launch(seat=False).failed)
        for key, value in (("ShellVersion", "51.0"), ("Version", 8), ("SupportedDeviceTypes", 2)):
            with patch.dict(self.properties, {key: value}):
                self.assertTrue(self.launch().failed)
        for key, value in (("GetActive", True), ("Notify", 0), ("GetCapabilities", ["body"])):
            with patch.dict(self.replies, {key: value}):
                self.assertTrue(self.launch().failed)
                self.assertNotIn("Start", [method for _, method, _ in self.calls])
        self.banners.return_value = False
        self.assertTrue(self.launch().failed)
        self.banners.return_value = True
        for self.displays in ([], [self.logical, self.logical]):
            self.assertTrue(self.launch().failed)


class UnattendedTest(ManagedTest):
    """Run the managed cases that still apply, with the lock state of a computer without a person."""
    test_no_fallback_on_denial_or_unsupported_configuration = None
    test_view_has_no_input_service_and_dismissal_stops_sharing = None

    def setUp(self):
        super().setUp()
        self.banners.return_value = False
        self.locked = False
        self.replies["Inhibit"] = 31
        self.timers = []
        self.enterContext(patch.object(host.GLib, "timeout_add", side_effect=lambda _ms, poll: self.timers.append(poll)))

    def login_reply(self, _service, _path, _interface, method, *_):
        self.calls.append((host.LOGIN, method, None))
        if self.denied == method:
            raise host.GLib.Error("denied")
        if method in ("Lock", "Unlock"):
            self.replies["GetActive"] = method == "Lock"
        return Mock(unpack=lambda: (self.locked,))

    def launch(self, control=True, seat=True):
        self.calls = []
        self.timers.clear()
        self.replies["GetActive"] = self.locked
        bus, login = Mock(), Mock()
        bus.call_sync.side_effect = self.reply
        login.call_sync.side_effect = self.login_reply
        with patch.object(host.Gio, "bus_get_sync", return_value=bus):
            service = host.Host(-1, control, (login, "/seat") if seat else None, host.Unattended())
        self.addCleanup(service.preferences.close)
        service.start()
        if self.timers:
            self.assertFalse(self.timers.pop()())
        self.assertNotIn(host.PORTAL, [name for name, _, _ in self.calls])
        return service

    def methods(self):
        return [method for _, method, _ in self.calls]

    def test_locked_screen_opens_for_the_session_and_locks_again(self):
        self.locked = True
        service = self.launch()
        self.assertFalse(service.failed)
        methods = self.methods()
        self.assertLess(methods.index("Unlock"), methods.index("Inhibit"))
        self.assertLess(methods.index("Inhibit"), methods.index("CreateSession"))
        inhibit = next(params for _, method, params in self.calls if method == "Inhibit")
        self.assertEqual(inhibit.unpack(), ("Horizon", 0, "Remote desktop", 8))
        self.signal(service, "PipeWireStreamAdded", 18)
        service.worker.start.assert_called_once()
        self.assertNotIn("Lock", methods)
        service.stop()
        order = []
        service.bus.call.side_effect = lambda *args: order.append(args[3])
        self.managed_lock = service.managed.host.login[0].call_sync
        self.managed_lock.side_effect = lambda *args: order.append(args[3])
        service.preferences.close()
        self.assertEqual(order, ["Stop", "CloseNotification", "Lock"])

    def test_open_screen_stays_open_after_the_session(self):
        service = self.launch()
        service.stop()
        service.preferences.close()
        self.assertNotIn("Lock", self.methods())

    def test_failed_unlock_or_setup_never_shares_and_locks_again(self):
        self.locked = True
        for method in ("Unlock", "Inhibit", "CreateSession", "Start"):
            with self.subTest(denied=method):
                self.denied = method
                service = self.launch()
                self.assertTrue(service.failed)
                self.assertIsNone(service.worker)
                self.denied = None
                service.preferences.close()
                self.assertEqual(self.methods()[-1], "Lock")
        self.denied = None
        self.assertTrue(self.launch(seat=False).failed)
        self.assertTrue(self.launch(control=False).failed)
        with patch.dict(self.properties, {"ShellVersion": "51.0"}):
            self.assertTrue(self.launch().failed)

    def test_screen_that_stays_locked_times_out(self):
        service = self.launch()
        service.managed.session = Mock()
        self.replies["GetActive"] = True
        with patch.object(host.time, "monotonic", side_effect=[0, 9, 11]):
            service.managed.unlock(service, Mock())
            poll = self.timers.pop()
            self.assertTrue(poll())
            self.assertFalse(poll())
        self.assertTrue(service.failed)

    def test_primary_of_an_extended_layout_and_an_unchanged_wake(self):
        second = (1920, 0, 1.0, 0, False, [("Other", "", "", "")], {})
        self.displays = [second, self.logical]
        service = self.launch()
        self.assertFalse(service.failed)
        record = next(params for _, method, params in self.calls if method == "RecordMonitor")
        self.assertEqual(record.unpack()[0], "Display")
        self.signal(service, "MonitorsChanged")
        self.assertFalse(service.capture.stopped.is_set())
        self.displays = [(*second[:4], True, *second[5:])]
        self.signal(service, "MonitorsChanged")
        self.assertTrue(service.capture.stopped.is_set())

    def test_stop_lock_display_change_and_invalid_stream_prevent_first_frame(self):
        for name, values in (("ActionInvoked", (7, "stop")), ("ActiveChanged", (True,)), ("Closed", ()),
                             ("PipeWireStreamAdded", (0,))):
            with self.subTest(signal=name):
                service = self.launch()
                self.signal(service, name, *values)
                self.signal(service, "PipeWireStreamAdded", 18)
                self.assertTrue(service.capture.stopped.is_set())
                self.assertIsNone(service.worker)


class PortalTest(unittest.TestCase):
    def test_only_one_monitor_and_all_requested_devices(self):
        stream = (7, {"size": (960, 540), "source_type": 1})
        self.assertEqual(host.monitor({"streams": [stream]}, False), (7, (960, 540), None))
        self.assertEqual(host.monitor({"streams": [stream], "devices": 3}, True)[0], 7)
        for streams, devices in (([], 3), ([stream, stream], 3), ([stream], 1),
                                 ([(7, {"source_type": 2})], 3), ([(7, {})], 3)):
            with self.assertRaises(ValueError):
                host.monitor({"streams": streams, "devices": devices}, True)

    @patch.object(host.ControlState, "account_home")
    def test_one_fresh_consent_prompt_and_no_input_request_in_view_mode(self, home):
        home.return_value = self.enterContext(tempfile.TemporaryDirectory())
        for control, signal in ((False, "ActiveChanged"), (True, "Closed")):
            with patch.object(host.Gio, "bus_get_sync", return_value=Mock()):
                service = host.Host(-1, control)
            calls = []

            def request(interface, method, signature, args, options, done):
                calls.append((interface, method))
                self.assertNotIn("restore_token", options)
                self.assertNotIn("persist_mode", options)
                if method == "SelectSources":
                    self.assertEqual(options["types"].unpack(), 1)
                    self.assertFalse(options["multiple"].unpack())
                if method != "Start":
                    done({"session_handle": "/session/private"})

            service.request = request
            service.bus.call_sync.return_value = host.GLib.Variant("(b)", (False,))
            service.start()
            api = host.REMOTE if control else host.SCREEN
            self.assertEqual(calls, [(api, "CreateSession")] +
                             ([(api, "SelectDevices")] if control else []) +
                             [(host.SCREEN, "SelectSources"), (api, "Start")])
            for args, _ in service.bus.signal_subscribe.call_args_list:
                if args[2] == signal:
                    params = (host.GLib.Variant("(b)", (True,)) if signal == "ActiveChanged"
                              else host.GLib.Variant("(a{sv})", ({},)))
                    args[6](None, None, None, None, None, params)
            self.assertTrue(service.capture.stopped.is_set())

    def test_release_reply_precedes_pause_and_control_needs_a_new_frame(self):
        with patch.object(host.Gio, "bus_get_sync", return_value=Mock()):
            service = host.Host(-1, True)
        service.session = "/session/private"
        service.inputs = host.Input(service.notify, 17, (1280, 720))
        service.command(b"rate 30")
        service.command(b"key 65505 1")
        self.assertFalse(service.inputs.queued)
        service.capture.frame = (1280, 720)
        with patch.object(host.GLib, "timeout_add"), patch.object(host.time, "monotonic", return_value=0) as now:
            service.command(b"key 65505 1")
            service.command(b"pointer 110 75 1")
            self.assertTrue(service.dispatch())
            now.return_value = .2
            self.assertFalse(service.dispatch())
        service.bus.call_sync.side_effect = lambda *_: self.assertEqual(service.capture.epoch, 0)
        service.command(b"rate 0")
        self.assertEqual([call.args[3] for call in service.bus.call_sync.call_args_list], [
            "NotifyKeyboardKeysym", "NotifyKeyboardKeysym",
            "NotifyKeyboardKeysym", "NotifyPointerMotionAbsolute", "NotifyPointerButton",
            "NotifyPointerButton", "NotifyKeyboardKeysym",
        ])
        self.assertEqual(service.bus.call_sync.call_args.args[3], "NotifyKeyboardKeysym")
        self.assertEqual(service.bus.call_sync.call_args.args[4].unpack()[-2:], (65505, 0))
        self.assertEqual(service.capture.epoch, 1)
        service.bus.reset_mock()
        service.command(b"rate 20")
        service.command(b"pointer 0 0 1")
        self.assertFalse(service.inputs.queued)
        self.assertFalse(service.read(0, host.GLib.IO_HUP))
        self.assertTrue(service.capture.stopped.is_set())

    def test_portal_input_error_cancels_the_session_and_remaining_commands(self):
        with patch.object(host.Gio, "bus_get_sync", return_value=Mock()):
            service = host.Host(-1, True)
        service.session = "/session/private"
        service.inputs = host.Input(service.notify, 17, (1280, 720))
        service.capture.frame = (1280, 720)
        service.bus.call_sync.side_effect = TimeoutError()
        with patch.object(host.GLib, "timeout_add"), patch.object(host.sys, "stderr"):
            service.command(b"text 616263")
            self.assertFalse(service.dispatch())
        service.bus.call_sync.assert_called_once()
        self.assertTrue(service.capture.stopped.is_set())
        self.assertFalse(service.inputs.queued)


class InputTest(unittest.TestCase):
    def setUp(self):
        self.events = []
        self.inputs = host.Input(lambda *event: self.events.append(event), 17, (960, 540))
        self.inputs.keyboard_ready_at = 0
        self.frame = (1920, 1080)

    def send(self, command):
        self.inputs.enqueue(command.split(), self.frame)
        while self.inputs.dispatch(self.frame):
            pass

    def test_first_keyboard_input_waits_for_focus_and_keeps_order(self):
        self.inputs.keyboard_ready_at = None
        self.inputs.enqueue(["text", "41"], None)
        with self.assertRaises(ValueError):
            self.inputs.enqueue(["key", "0", "1"], self.frame)
        self.send("key 97 0")
        self.assertEqual(self.events, [])
        with patch.object(host.time, "monotonic", return_value=1) as now:
            for cmd in ("pointer 1 101 0", "text 536b", "key 97 1", "key 97 0"):
                self.inputs.enqueue(cmd.split(), self.frame)
            self.assertTrue(self.inputs.dispatch(self.frame))
            self.assertEqual(self.events, [
                ("NotifyPointerMotionAbsolute", "udd", 17, .75, 50.75),
                ("NotifyKeyboardKeysym", "iu", 0, 1), ("NotifyKeyboardKeysym", "iu", 0, 0)])
            now.return_value = 1.1
            self.assertTrue(self.inputs.dispatch(self.frame))
            self.assertEqual(len(self.events), 3)
            now.return_value = 1.2
            self.assertFalse(self.inputs.dispatch(self.frame))
            self.assertEqual([e[2:] for e in self.events[3:]], [
                (83, 1), (83, 0), (107, 1), (107, 0), (97, 1), (97, 0)])

    def test_pause_cancels_the_first_key_while_waiting_for_focus(self):
        self.inputs.keyboard_ready_at = None
        with patch.object(host.time, "monotonic", return_value=0) as now:
            self.inputs.enqueue(["key", "97", "1"], self.frame)
            self.assertTrue(self.inputs.dispatch(self.frame))
            self.inputs.release()
            now.return_value = 1
            self.assertFalse(self.inputs.dispatch(self.frame))
            self.assertEqual([e[2:] for e in self.events], [(0, 1), (0, 0)])

    def test_frame_gate_hidpi_wheel_and_release(self):
        self.inputs.enqueue(["key", "97", "1"], None)
        self.assertEqual(self.events, [])
        self.send("pointer 1 101 5")
        self.assertEqual(self.events[0], ("NotifyPointerMotionAbsolute", "udd", 17, .75, 50.75))
        self.send("scroll 1 101 -1 2")
        self.assertEqual(self.events[-2:], [("NotifyPointerAxisDiscrete", "ui", 0, -2),
                                            ("NotifyPointerAxisDiscrete", "ui", 1, 1)])
        self.send("key 65505 1")
        self.inputs.release()
        self.assertEqual(self.events[-3:], [("NotifyPointerButton", "iu", 0x110, 0),
                                            ("NotifyPointerButton", "iu", 0x111, 0),
                                            ("NotifyKeyboardKeysym", "iu", 65505, 0)])
        count = len(self.events)
        self.inputs.release()
        self.assertEqual(count, len(self.events))

    def test_composed_text_temporarily_releases_modifiers(self):
        for modifier, character in ((0xffe1, "A"), (0xffe9, "@"), (0xfe03, "@")):
            self.events.clear()
            self.send(f"key {modifier} 1")
            self.send("text " + character.encode().hex())
            self.send(f"key {modifier} 0")
            self.assertEqual([e[2:] for e in self.events], [
                (modifier, 1), (modifier, 0), (ord(character), 1), (ord(character), 0),
                (modifier, 1), (modifier, 0)])
        self.send("key 65507 1")
        self.send("text 41")
        self.send("key 65507 0")
        self.assertEqual([e[2:] for e in self.events[-2:]], [(65507, 1), (65507, 0)])

    def test_stale_pointer_after_resize_only_releases_buttons(self):
        self.send("pointer 1 101 1")
        self.events.clear()
        self.inputs.enqueue("pointer 1919 1079 4".split(), self.frame)
        self.frame = (1280, 720)
        self.send("scroll 1919 1079 0 1")
        self.assertEqual(self.events, [("NotifyPointerButton", "iu", 0x110, 0)])
        self.send("pointer 0 0 0")
        self.assertEqual(self.events[-1], ("NotifyPointerMotionAbsolute", "udd", 17, .375, .375))

    def test_no_partial_invalid_input(self):
        for command in ("pointer 3840 0 1", "pointer 0 -1 1", "pointer 1 1 255", "scroll 1 1 2",
                        "text 6100", "text ff", "key 5 2", "key -1 1"):
            with self.assertRaises(ValueError):
                self.send(command)
        self.assertEqual(self.events, [])
        self.send("text 41c3a5")
        self.assertEqual([e[2:] for e in self.events], [(65, 1), (65, 0), (229, 1), (229, 0)])

    def test_long_text_yields_and_releases_on_pause_or_revoke(self):
        for stop in (False, True):
            with patch.object(host.Gio, "bus_get_sync", return_value=Mock()):
                service = host.Host(-1, True)
            service.inputs = self.inputs
            service.capture.frame = self.frame
            self.events.clear()
            with patch.object(host.GLib, "timeout_add"), patch.object(host.time, "monotonic", return_value=0):
                service.command(b"text " + b"41" * 4096)
                service.command(b"pointer 3 4 1")
                self.assertTrue(service.dispatch())
                self.assertEqual(len(self.events), 32)
                if stop:
                    service.stop()
                else:
                    service.command(b"rate 0")
                self.assertIsNone(service.capture.frame)
                self.assertFalse(service.dispatch())
                self.assertEqual(len(self.events), 32)

    def test_scroll_clamps_both_axes(self):
        self.send("scroll 0 0 -500 300")
        self.assertEqual([e[-1] for e in self.events[-2:]], [-32, 32])


class CaptureTest(unittest.TestCase):
    def test_pipewire_pipeline_construction_only(self):
        # Never change state, so no remote or desktop socket is opened.
        pipeline = host.pipeline_for(-1, 17, None)
        self.assertEqual(pipeline.get_by_name("source").get_property("path"), "17")
        self.assertIsInstance(pipeline.get_by_name("frames"), host.GstApp.AppSink)

    def test_no_upscale_and_no_distortion_at_the_capture_limits(self):
        for w, h, expected in ((641, 361, (641, 361)), (4320, 540, (3840, 480)),
                               (540, 2430, (480, 2160))):
            pipeline = host.Gst.parse_launch(
                f"videotestsrc num-buffers=1 pattern=black ! video/x-raw,width={w},height={h} ! " + host.frame_sink(False))
            try:
                pipeline.set_state(host.Gst.State.PLAYING)
                sample = pipeline.get_by_name("frames").try_pull_sample(host.Gst.SECOND)
                self.assertIsNotNone(sample)
                info = host.GstVideo.VideoInfo.new_from_caps(sample.get_caps())
                self.assertEqual((info.width, info.height), expected)
            finally:
                pipeline.set_state(host.Gst.State.NULL)

    def test_first_picture_needs_parameter_sets_and_idr(self):
        headers = b"\x00\x00\x01\x67a\x00\x00\x01\x68b"
        idr, delta = b"\x00\x00\x00\x01\x65c", b"\x00\x00\x01\x41d"
        self.assertTrue(host.complete_picture(headers + idr, True))
        self.assertTrue(host.complete_picture(delta, False))
        for bad in (b"", headers, delta, headers + delta, idr, idr + headers):
            self.assertFalse(host.complete_picture(bad, True))

    def test_jpeg_only_watcher_never_starts_an_encoder(self):
        with patch.object(host, "VideoEncoder", side_effect=AssertionError("unexpected encoder")):
            self.video_session(b"FRAME", jpeg_only=True)
        capture = host.Capture(-1, None, None, video=True)
        capture.set_rate(30)
        with self.assertRaises(ValueError):
            capture.select_codec(True)
        capture.set_rate(0)
        capture.select_codec(False)
        self.assertFalse(capture.jpeg_only)

    def test_video_fallback_keeps_the_same_display_geometry(self):
        with patch.object(host, "VIDEO_ENCODERS", ()):
            self.video_session(b"FRAME")

    def test_optional_openh264_first_delta_and_resume(self):
        if not all(host.Gst.ElementFactory.find(f) for f in ("openh264enc", "h264parse")):
            self.skipTest("requires the optional OpenH264 and H.264 parser plugins")
        choices = tuple(item for item in host.VIDEO_ENCODERS if item[0] == "openh264enc")
        with patch.object(host, "VIDEO_ENCODERS", choices):
            self.video_session(b"H264")

    def test_optional_lower_rate_keeps_the_picture_budget_and_the_sequence(self):
        if not all(host.Gst.ElementFactory.find(f) for f in ("openh264enc", "h264parse")):
            self.skipTest("requires the optional OpenH264 and H.264 parser plugins")
        choices = tuple(item for item in host.VIDEO_ENCODERS if item[0] == "openh264enc")
        with patch.object(host, "VIDEO_ENCODERS", choices):
            encoder = host.VideoEncoder()
            try:
                steps = ((5, 30, True), (30, 30, False), (60, 60, True), (5, 60, False))
                for index, (rate, budget, restarted) in enumerate(steps):
                    buffer = host.Gst.Buffer.new_allocate(None, 320 * 180 * 4, None)
                    buffer.memset(0, 100 + index * 10, buffer.get_size())
                    buffer.pts = index * host.Gst.SECOND
                    buffer.duration = host.Gst.SECOND // rate
                    previous = encoder.pipeline
                    picture = encoder.encode(buffer, (320, 180), rate, lambda: True)
                    self.assertIsNotNone(picture)
                    self.assertEqual(encoder.pipeline is not previous, restarted)
                    self.assertTrue(host.complete_picture(picture, first=restarted))
                    self.assertTrue(0 < len(picture) <= host.MAX_ACCESS_UNIT)
                    caps = encoder.source.get_property("caps").get_structure(0)
                    ok, numerator, denominator = caps.get_fraction("framerate")
                    self.assertTrue(ok)
                    self.assertEqual((numerator, denominator), (budget, 1))
            finally:
                encoder.close()

    def video_session(self, codec, jpeg_only=False):
        def fixture():
            return host.Gst.parse_launch(
                "videotestsrc is-live=true pattern=ball ! video/x-raw,width=2048,height=512,framerate=30/1 ! "
                + host.frame_sink(True)), None

        def read(n):
            data = bytearray()
            while len(data) < n:
                self.assertTrue(select.select([reader], [], [], max(0, deadline - time.monotonic()))[0])
                block = os.read(reader, n - len(data))
                self.assertTrue(block)
                data.extend(block)
            return bytes(data)

        def record(first=False):
            header = bytearray()
            while not header.endswith(b"\n"):
                self.assertLess(len(header), 64)
                header.extend(read(1))
            if header == b"PAUSED\n":
                return False
            fields = bytes(header).split()
            self.assertEqual(fields[:3], [codec, b"1920", b"480"])
            if codec == b"H264":
                size = int(fields[3])
                self.assertTrue(0 < size <= 524288)
                self.assertTrue(host.complete_picture(read(size), first))
            else:
                read(1920*480*4)
            return True

        reader, writer = os.pipe()
        os.set_blocking(writer, False)
        capture = host.Capture(writer, fixture, self.fail, video=True)
        capture.select_codec(jpeg_only)
        worker = threading.Thread(target=capture.run, args=(False,), daemon=True)
        worker.start()
        deadline = time.monotonic() + 5
        try:
            self.assertEqual(read(11), b"READY view\n")
            capture.set_rate(30)
            self.assertTrue(record(first=True))
            capture.set_rate(60)
            self.assertTrue(record())
            capture.set_rate(0)
            while record():
                pass
            capture.set_rate(30)
            self.assertTrue(record(first=True))
        finally:
            capture.stop()
            worker.join(1)
            os.close(reader)
            os.close(writer)
        self.assertFalse(worker.is_alive())

    def test_private_generator_and_backpressure(self):
        opened = []

        def fixture():
            opened.append(True)
            return host.Gst.parse_launch(
                "videotestsrc is-live=true pattern=red ! video/x-raw,format=RGBA,width=160,height=120 ! "
                + host.frame_sink(False)), None

        def read(size):
            limit = time.monotonic() + 3
            data = bytearray()
            while len(data) < size:
                self.assertTrue(select.select([reader], [], [], max(0, limit - time.monotonic()))[0])
                block = os.read(reader, size - len(data))
                self.assertTrue(block)
                data.extend(block)
            return bytes(data)

        reader, writer = os.pipe()
        os.set_blocking(writer, False)
        capture = host.Capture(writer, fixture, self.fail)
        thread = threading.Thread(target=capture.run, args=(False,), daemon=True)
        thread.start()
        try:
            self.assertEqual(read(11), b"READY view\n")
            self.assertFalse(opened)
            capture.set_rate(0)
            self.assertEqual(read(7), b"PAUSED\n")
            capture.set_rate(1)
            header = b"FRAME 160 120\n"
            self.assertEqual(read(len(header)), header)
            capture.set_rate(0)
            capture.set_rate(0)
            capture.set_rate(1)
            self.assertEqual(read(160*120*4), b"\xff\0\0\xff" * (160*120))
            self.assertEqual(read(14), b"PAUSED\nPAUSED\n")
            self.assertEqual(read(len(header)), header)
            self.assertEqual(len(opened), 2)
            # Do not drain the second frame. Cancellation must interrupt a blocked writer.
        finally:
            capture.stop()
            thread.join(1)
            os.close(reader)
            os.close(writer)
        self.assertFalse(thread.is_alive())


if __name__ == "__main__":
    unittest.main()
