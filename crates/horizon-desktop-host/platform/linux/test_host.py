"""Private, headless tests. No session bus, compositor, input device or network."""
import importlib.util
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

spec = importlib.util.spec_from_file_location("host", Path(__file__).with_name("host.py"))
host = importlib.util.module_from_spec(spec)
spec.loader.exec_module(host)
host.Gst.init(None)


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


class PortalTest(unittest.TestCase):
    def test_only_one_monitor_and_all_requested_devices(self):
        stream = (7, {"size": (960, 540), "source_type": 1})
        self.assertEqual(host.monitor({"streams": [stream]}, False), (7, (960, 540), None))
        self.assertEqual(host.monitor({"streams": [stream], "devices": 3}, True)[0], 7)
        for streams, devices in (([], 3), ([stream, stream], 3), ([stream], 1),
                                 ([(7, {"source_type": 2})], 3), ([(7, {})], 3)):
            with self.assertRaises(ValueError):
                host.monitor({"streams": streams, "devices": devices}, True)

    def test_one_fresh_consent_prompt_and_no_input_request_in_view_mode(self):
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
                f"videotestsrc num-buffers=1 pattern=black ! video/x-raw,width={w},height={h} ! " + host.SINK)
            try:
                pipeline.set_state(host.Gst.State.PLAYING)
                sample = pipeline.get_by_name("frames").try_pull_sample(host.Gst.SECOND)
                self.assertIsNotNone(sample)
                info = host.GstVideo.VideoInfo.new_from_caps(sample.get_caps())
                self.assertEqual((info.width, info.height), expected)
            finally:
                pipeline.set_state(host.Gst.State.NULL)

    def test_private_generator_and_backpressure(self):
        opened = []

        def fixture():
            opened.append(True)
            return host.Gst.parse_launch(
                "videotestsrc is-live=true pattern=red ! video/x-raw,format=RGBA,width=160,height=120 ! "
                + host.SINK), None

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
