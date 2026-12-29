"""One private GNOME session. The parent owns transport and authorization."""
from collections import deque
from contextlib import ExitStack
import os
import re
import secrets
import select
import signal
import stat
import sys
import threading
import time

# The desktop may contain secrets. Never trace D-Bus payloads or media buffers.
for variable in ("G_DBUS_DEBUG", "GST_DEBUG", "GST_DEBUG_DUMP_DOT_DIR", "GST_TRACERS"):
    os.environ.pop(variable, None)

import gi
gi.require_version("Gst", "1.0")
gi.require_version("GstApp", "1.0")
gi.require_version("GstVideo", "1.0")
from gi.repository import Gio, GLib, Gst, GstApp, GstVideo

try:
    from gi.repository import GLibUnix
    add_signal = GLibUnix.signal_add
except ImportError:  # Older GLib exposes the Unix source through GLib itself.
    add_signal = GLib.unix_signal_add

PORTAL = "org.freedesktop.portal.Desktop"
PATH = "/org/freedesktop/portal/desktop"
SCREEN = "org.freedesktop.portal.ScreenCast"
REMOTE = "org.freedesktop.portal.RemoteDesktop"
LOCK = "org.gnome.ScreenSaver"
LOCK_PATH = "/org/gnome/ScreenSaver"
SHELL = "org.gnome.Shell"
LOGIN = "org.freedesktop.login1"
LOGIN_PATH = "/org/freedesktop/login1"
PROPERTIES = "org.freedesktop.DBus.Properties"
MAX_LINE = 5 + 4096 * 2
# Shift, Alt, Mode_switch and ISO_Level3_Shift can accompany composed text.
TEXT_MODIFIERS = (0xffe1, 0xffe2, 0xffe9, 0xffea, 0xff7e, 0xfe03)
BUTTONS = ((1, 0x110), (2, 0x112), (4, 0x111))  # left, middle, right


def require(condition):
    if not condition:
        raise ValueError("invalid desktop session data")


def property_call(bus, destination, path, interface, method, args, result):
    return bus.call_sync(destination, path, interface, method, args, GLib.VariantType.new(result),
                         Gio.DBusCallFlags.NO_AUTO_START, 1200, None).unpack()[0]


def local_session(bus, uid, unlockable=False):
    sessions = property_call(bus, LOGIN, LOGIN_PATH, LOGIN + ".Manager",
                             "ListSessions", None, "(a(susso))")
    matches = []
    for _, owner, _, seat, path in sessions:
        if owner != uid or not seat:
            continue
        props = property_call(bus, LOGIN, path, PROPERTIES, "GetAll",
                              GLib.Variant("(s)", (LOGIN + ".Session",)), "(a{sv})")
        if (props.get("Type") == "wayland" and props.get("Class") == "user"
                and props.get("Active") is True and props.get("Remote") is False
                and (props.get("LockedHint") is False or (unlockable and props.get("LockedHint") is True))):
            matches.append(path)
    require(len(matches) == 1)
    return matches[0]


def owned_socket(path, uid):
    info = os.stat(path, follow_symlinks=False)
    require(os.path.isabs(path) and stat.S_ISSOCK(info.st_mode) and info.st_uid == uid)


def desktop_session(managed=False, unlockable=False):
    uid = os.geteuid()
    require(uid != 0 and uid == os.getuid() and "WAYLAND_SOCKET" not in os.environ)
    display = os.environ.get("WAYLAND_DISPLAY")
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    address = os.environ.get("DBUS_SESSION_BUS_ADDRESS")
    # SSH needs only the account's session bus. The portal supplies the PipeWire FD.
    discover = managed or "SSH_CONNECTION" in os.environ or not (display and runtime and address)
    if discover:
        runtime = f"/run/user/{uid}"
        address = f"unix:path={runtime}/bus"
    info = os.stat(runtime, follow_symlinks=False)
    require(os.path.isabs(runtime) and stat.S_ISDIR(info.st_mode)
            and info.st_uid == uid and not info.st_mode & 0o077)
    match = re.fullmatch(r"unix:path=([^,;%]+)(?:,guid=[0-9a-fA-F]{32})?", address)
    require(match)
    owned_socket(match.group(1), uid)
    login = None
    if discover:
        os.environ.pop("DBUS_SYSTEM_BUS_ADDRESS", None)
        bus = Gio.bus_get_sync(Gio.BusType.SYSTEM, None)
        login = bus, local_session(bus, uid, unlockable)
        os.environ["XDG_RUNTIME_DIR"] = runtime
        os.environ["DBUS_SESSION_BUS_ADDRESS"] = address
    else:
        require(os.path.basename(display) == display)
        owned_socket(os.path.join(runtime, display), uid)
    session = Gio.bus_get_sync(Gio.BusType.SESSION, None)
    owner = property_call(session, "org.freedesktop.DBus", "/org/freedesktop/DBus",
                          "org.freedesktop.DBus", "GetConnectionUnixUser",
                          GLib.Variant("(s)", (SHELL,)), "(u)")
    require(owner == uid)
    return login


def monitor(result, control):
    streams = result.get("streams", ())
    require(len(streams) == 1)
    node, props = streams[0]
    require(0 < node < 0xffffffff and props.get("source_type", 1) == 1)
    size = props.get("size")
    if control:
        require(result.get("devices") == 3 and size and len(size) == 2)
        require(all(0 < length <= 65535 for length in size))
    return node, size, props.get("pipewire-serial")


def keysyms(data):
    require(0 < len(data) <= 8192 and all(c in "0123456789abcdefABCDEF" for c in data))
    text = bytes.fromhex(data).decode("utf-8").replace("\r\n", "\n")
    for c in text:
        if c in "\n\r":
            yield 0xff0d
        elif c == "\t":
            yield 0xff09
        else:
            require(ord(c) >= 32 and not 127 <= ord(c) <= 159)
            yield ord(c) if ord(c) <= 255 else 0x01000000 | ord(c)


class Input:
    """Only the main context touches the pressed keys and buttons."""
    def __init__(self, notify, node, size):
        self.notify = notify
        self.node = node
        self.size = size
        self.mask = 0
        self.keys = set()
        self.queued = deque()
        self.keyboard_ready_at = None

    def buttons(self, mask):
        for bit, evdev in BUTTONS:
            if (self.mask ^ mask) & bit:
                self.notify("NotifyPointerButton", "iu", evdev, int(bool(mask & bit)))
        self.mask = mask

    def key(self, symbol, down):
        if bool(down) != (symbol in self.keys):
            require(not down or len(self.keys) < 64)
            self.notify("NotifyKeyboardKeysym", "iu", symbol, down)
            if down:
                self.keys.add(symbol)
            else:
                self.keys.remove(symbol)

    def release(self):
        self.queued.clear()
        deadline = time.monotonic() + .35
        self.buttons(0)
        for symbol in tuple(self.keys):
            if time.monotonic() >= deadline:
                raise TimeoutError()
            self.key(symbol, 0)

    def enqueue(self, words, frame):
        if not frame:
            return
        if words[0] == "text":
            require(len(words) == 2)
            # Validate the entire command before the first keystroke.
            self.queued.extend(tuple(keysyms(words[1])))
        elif words[0] == "key":
            require(len(words) == 3 and words[1].isdecimal() and len(words[1]) <= 10)
            require(0 < int(words[1]) <= 0x7fffffff and words[2] in ("0", "1"))
            self.queued.append(words)
        else:
            self.queued.append(words)
        require(len(self.queued) <= 8192)

    def keyboard_ready(self):
        if self.keyboard_ready_at is None:
            # On a seat without a keyboard GNOME creates one on the first press.
            # NoSymbol gives the focused client time to bind it without typing.
            self.notify("NotifyKeyboardKeysym", "iu", 0, 1)
            self.notify("NotifyKeyboardKeysym", "iu", 0, 0)
            self.keyboard_ready_at = time.monotonic() + .120
        return time.monotonic() >= self.keyboard_ready_at

    def dispatch(self, frame):
        # Yield to portal revocation, lock and pause even during a long text command.
        deadline = time.monotonic() + .006
        for _ in range(min(16, len(self.queued))):
            item = self.queued[0]
            if isinstance(item, int) or (item[0] == "key" and item[2] == "1"):
                if not self.keyboard_ready():
                    return True
            self.queued.popleft()
            if isinstance(item, int):
                # Text already includes the keyboard layout and active modifiers.
                # Preserve other held chords for explicit key events.
                if self.keys.difference(TEXT_MODIFIERS):
                    continue
                held = tuple(self.keys)
                for symbol in held:
                    self.key(symbol, 0)
                self.key(item, 1)
                self.key(item, 0)
                for symbol in held:
                    self.key(symbol, 1)
            else:
                self.event(item, frame)
            if time.monotonic() >= deadline:
                break
        return bool(self.queued)

    def event(self, words, frame):
        op, *args = words
        require(all(len(s) <= 10 and s.removeprefix("-").isdecimal() for s in args))
        values = tuple(map(int, args))
        if op == "key":
            self.key(*values)
            return
        x, y, *action = values
        w, h = frame
        require(0 <= x < 3840 and 0 <= y < 2160)
        if op == "pointer":
            mask, = action
            require(0 <= mask < 128)
            pressed = mask & ~self.mask
            dx = int(bool(pressed & 32)) - int(bool(pressed & 64))
            dy = int(bool(pressed & 8)) - int(bool(pressed & 16))
        else:
            require(op == "scroll")
            dx, dy = (max(-32, min(32, delta)) for delta in action)
        # A command for the previous frame may arrive while the stream resizes.
        # Let go of released buttons without clicking at an unrelated position.
        if x >= w or y >= h:
            if op == "pointer":
                self.buttons(self.mask & mask)
            return
        # Portal coordinates are relative to the selected logical monitor, also on HiDPI.
        self.notify("NotifyPointerMotionAbsolute", "udd", self.node,
                    (x + .5) * self.size[0] / w, (y + .5) * self.size[1] / h)
        if op == "pointer":
            self.buttons(mask)
        for axis, delta in enumerate((dy, dx)):
            if delta:
                self.notify("NotifyPointerAxisDiscrete", "ui", axis, -delta)


class Capture:
    """The worker alone touches the pipeline and stdout. It never queues frames."""
    def __init__(self, output, open_pipeline, fail, video=False):
        self.video = video
        self.jpeg_only = False
        self.output = output
        self.open_pipeline = open_pipeline
        self.fail = fail
        self.changed = threading.Condition()
        self.stopped = threading.Event()
        self.rate = self.epoch = 0
        self.frame = None

    def select_codec(self, jpeg_only):
        with self.changed:
            require(self.video and not self.rate)
            self.jpeg_only = jpeg_only

    def set_rate(self, rate):
        with self.changed:
            if not rate:
                self.frame = None
                self.epoch += 1
            self.rate = rate
            self.changed.notify()

    def stop(self):
        self.stopped.set()
        with self.changed:
            self.frame = None
            self.changed.notify()

    def send(self, data):
        data = memoryview(data)
        while data:
            if self.stopped.is_set():
                raise BrokenPipeError()
            try:
                data = data[os.write(self.output, data):]
            except BlockingIOError:
                select.select([], [self.output], [], .05)

    def run(self, control):
        try:
            self.send(b"READY control\n" if control else b"READY view\n")
            acknowledged = 0
            while not self.stopped.is_set():
                with self.changed:
                    self.changed.wait_for(lambda: self.stopped.is_set() or self.rate or self.epoch != acknowledged)
                    if self.stopped.is_set():
                        return
                    epoch = self.epoch
                    jpeg_only = self.jpeg_only
                if epoch != acknowledged:
                    # An in-flight FRAME must finish before this barrier, even on a quick resume.
                    self.send(b"PAUSED\n")
                    acknowledged += 1
                    continue
                pipeline, fd = self.open_pipeline()
                encoder = VideoEncoder() if self.video and not jpeg_only else None
                try:
                    self.stream(pipeline, epoch, encoder)
                finally:
                    if encoder is not None:
                        encoder.close()
                    pipeline.set_state(Gst.State.NULL)
                    if fd is not None:
                        os.close(fd)
        except Exception:
            if not self.stopped.is_set():
                GLib.idle_add(self.fail, "Desktop capture or output failed")

    def stream(self, pipeline, epoch, encoder):
        sink = pipeline.get_by_name("frames")
        bus = pipeline.get_bus()
        require(pipeline.set_state(Gst.State.PLAYING) != Gst.StateChangeReturn.FAILURE)
        first = time.monotonic() + 8
        last = 0
        while not self.stopped.is_set():
            with self.changed:
                if epoch != self.epoch:
                    return
                rate = self.rate
                delay = last + 1 / rate - time.monotonic()
                if delay > 0:
                    self.changed.wait(delay)
                    continue
            require(bus.pop_filtered(Gst.MessageType.ERROR | Gst.MessageType.EOS) is None)
            sample = sink.try_pull_sample(100 * Gst.MSECOND)
            if sample is None:
                require(last or time.monotonic() < first)
                continue
            info = GstVideo.VideoInfo.new_from_caps(sample.get_caps())
            w, h = info.width, info.height
            require(0 < w <= 3840 and 0 < h <= 2160)
            buf = sample.get_buffer()
            layout = GstVideo.buffer_get_video_meta(buf) or info
            offset, stride = layout.offset[0], layout.stride[0]
            require(4*w <= stride <= 4*w + 4096)
            require(0 <= offset and offset + stride * (h - 1) + 4*w <= buf.get_size())
            last = time.monotonic()
            picture = None
            if encoder is not None:
                picture = encoder.encode(buf, (w, h), rate,
                                         lambda: not self.stopped.is_set() and self.epoch == epoch)
            with self.changed:
                if epoch != self.epoch:
                    return
            if picture is not None:
                self.send(f"H264 {w} {h} {len(picture)}\n".encode("ascii"))
                self.send(picture)
            else:
                self.send_raw(buf, w, h, stride, offset)
            with self.changed:
                if epoch == self.epoch and not self.stopped.is_set():
                    self.frame = (w, h)
            del buf, sample

    def send_raw(self, buf, w, h, stride, offset):
        mapped, block = buf.map(Gst.MapFlags.READ)
        require(mapped)
        try:
            data = memoryview(block.data)
            require(offset + stride * (h - 1) + 4*w <= len(data))
            self.send(f"FRAME {w} {h}\n".encode("ascii"))
            if stride == 4*w:
                self.send(data[offset:offset + stride*h])
            else:
                for y in range(h):
                    row = offset + y * stride
                    self.send(data[row:row + 4*w])
        finally:
            buf.unmap(block)


def frame_sink(video):
    # Both codecs use the same fitted coordinates, even if a driver fails mid-stream.
    bounds = ("width=(int)[2,1920,2],height=(int)[2,1080,2]" if video else
              "width=(int)[1,3840],height=(int)[1,2160]")
    return ("videoconvert ! videoscale add-borders=false ! "
            f"video/x-raw,format=RGBA,{bounds},pixel-aspect-ratio=(fraction)1/1 ! "
            "appsink name=frames sync=false max-buffers=1 drop=true enable-last-sample=false")


def pipeline_for(fd, node, serial, video=False):
    pipeline = Gst.parse_launch("pipewiresrc name=source do-timestamp=true ! " + frame_sink(video))
    source = pipeline.get_by_name("source")
    source.set_property("fd", fd)
    if serial:
        # A portal v6 serial survives node ID reuse. Never silently target a different node.
        source.set_property("target-object", str(serial))
    else:
        source.set_property("path", str(node))
    return pipeline


class Host:
    def __init__(self, output, control, login=None, managed=None, video=False, personal=None):
        require(not (managed and personal))
        self.personal = personal
        self.login = login
        self.managed = managed
        self.control = control
        self.api = REMOTE if control else SCREEN
        self.preferences = ExitStack()
        self.remember = None
        self.bus = Gio.bus_get_sync(Gio.BusType.SESSION, None)
        self.bus.set_exit_on_close(False)
        self.loop = GLib.MainLoop()
        self.session = self.inputs = self.worker = None
        self.pending = b""
        self.dispatching = False
        self.capture = Capture(output, managed.open_pipeline if managed else self.open_pipeline, self.stop, video)
        self.failed = False

    def stop(self, error=None):
        if not self.capture.stopped.is_set():
            if error:
                self.failed = True
                print(error, file=sys.stderr, flush=True)
            self.capture.stop()
            try:
                if self.inputs:
                    self.inputs.release()
                if self.session:
                    self.bus.call(PORTAL, self.session, "org.freedesktop.portal.Session", "Close",
                                  None, None, Gio.DBusCallFlags.NONE, 500, None, None)
            except (GLib.Error, TimeoutError):
                # Disconnect also closes a stalled session and its virtual input devices.
                pass
            finally:
                self.loop.quit()
        return False

    def watch(self, sender, interface, name, path, callback, arg=None):
        def receive(_bus, _name, _path, _iface, _signal, params, *_):
            if self.capture.stopped.is_set():
                return
            try:
                callback(*params.unpack())
            except Exception:
                self.stop("Desktop request failed or was denied")
        return self.bus.signal_subscribe(sender, interface, name, path, arg,
                                         Gio.DBusSignalFlags.NONE, receive)

    def unlocked(self):
        if self.login:
            bus, path = self.login
            require(local_session(bus, os.geteuid()) == path)
        reply = self.bus.call_sync(LOCK, LOCK_PATH, LOCK, "GetActive", None,
                                   GLib.VariantType.new("(b)"), Gio.DBusCallFlags.NONE, 1200, None)
        require(not reply.unpack()[0])

    def start(self):
        try:
            self.bus.connect("closed", lambda *_: self.stop("Session bus closed"))
            if self.login:
                bus, path = self.login
                bus.connect("closed", lambda *_: self.stop("System bus closed"))
                bus.signal_subscribe(LOGIN, PROPERTIES, "PropertiesChanged", path, LOGIN + ".Session",
                                     Gio.DBusSignalFlags.NONE, self.session_changed)
            services = self.managed.services(self.control) if self.managed else (PORTAL,)
            if self.personal:
                self.personal.prepare(self)
                services = (PORTAL, NOTIFICATIONS)
            for name in (LOCK, SHELL, *services):
                self.watch("org.freedesktop.DBus", "org.freedesktop.DBus", "NameOwnerChanged",
                           "/org/freedesktop/DBus",
                           lambda _, old, new: self.stop("Desktop service changed") if old != "" else None,
                           name)
            self.watch(LOCK, LOCK, "ActiveChanged", LOCK_PATH,
                       lambda active: self.stop() if active else None)
            if isinstance(self.managed, Unattended):
                self.managed.unlock(self, self.admit)
                return False
            return self.admit()
        except Exception:
            return self.stop("Cannot start GNOME sharing on an unlocked desktop")

    def admit(self):
        try:
            self.unlocked()
            if self.managed:
                self.managed.start(self)
                return False
            token = "h" + secrets.token_hex(16)
            self.request(self.api, "CreateSession", "", (),
                         {"session_handle_token": GLib.Variant("s", token)}, self.created)
        except Exception:
            self.stop("Cannot start GNOME sharing on an unlocked desktop")
        return False

    def session_changed(self, _bus, _name, _path, _iface, _signal, params, *_):
        _, props, invalid = params.unpack()
        if (props.get("Active", True) is not True or props.get("LockedHint", False) is not False
                or {"Active", "LockedHint"}.intersection(invalid)):
            self.stop()

    def request(self, interface, method, signature, args, options, done):
        # Subscribe before calling. The portal can respond before the method reply arrives.
        token = "h" + secrets.token_hex(16)
        sender = self.bus.get_unique_name()[1:].replace(".", "_")
        path = f"{PATH}/request/{sender}/{token}"

        def response(status, result):
            self.bus.signal_unsubscribe(subscription)
            require(status == 0)
            done(result)

        subscription = self.watch(PORTAL, "org.freedesktop.portal.Request", "Response", path, response)
        options["handle_token"] = GLib.Variant("s", token)
        params = GLib.Variant(f"({signature}a{{sv}})", (*args, options))
        reply = self.bus.call_sync(PORTAL, PATH, interface, method, params,
                                   GLib.VariantType.new("(o)"), Gio.DBusCallFlags.NONE, 1500, None)
        require(reply.unpack()[0] == path)

    def created(self, result):
        self.session = result["session_handle"]
        self.watch(PORTAL, "org.freedesktop.portal.Session", "Closed", self.session, lambda *_: self.stop())
        if self.control:
            options = {"types": GLib.Variant("u", 3)}
            if self.personal:
                self.personal.select(options)
            else:
                state = self.preferences.enter_context(ControlState.open())
                token = state.take() if state else None
                if token is not None:
                    self.remember = state
                    options["persist_mode"] = GLib.Variant("u", 2)
                    if token:
                        options["restore_token"] = GLib.Variant("s", token)
                else:
                    self.preferences.close()
            self.request(REMOTE, "SelectDevices", "o", (self.session,), options, self.choose)
        else:
            self.choose(None)

    def choose(self, _result):
        # Only RemoteDesktop owns the grant for a combined session.
        options = {
            "types": GLib.Variant("u", 1),
            "multiple": GLib.Variant("b", False),
            "cursor_mode": GLib.Variant("u", 2),
        }
        if self.personal and not self.control:
            self.personal.select(options)
        self.request(SCREEN, "SelectSources", "o", (self.session,), options, self.prompt)

    def prompt(self, _result):
        self.request(self.api, "Start", "os", (self.session, ""), {}, self.authorized)

    def authorized(self, result):
        self.unlocked()
        self.node, size, self.serial = monitor(result, self.control)
        if self.personal and self.personal.setup:
            self.personal.authorized(result)
            return
        if self.control:
            require(not result.get("clipboard_enabled"))
            self.inputs = Input(self.notify, self.node, size)
            if self.remember is not None:
                token = result.get("restore_token")
                if token:
                    self.remember.write(token)
                self.preferences.close()
                self.remember = None
        if self.personal:
            self.personal.authorized(result)
        else:
            self.begin_capture()

    def begin_capture(self):
        self.worker = threading.Thread(target=self.capture.run, args=(self.control,), daemon=True)
        self.worker.start()

    def open_pipeline(self):
        reply, descriptors = self.bus.call_with_unix_fd_list_sync(
            PORTAL, PATH, SCREEN, "OpenPipeWireRemote",
            GLib.Variant("(oa{sv})", (self.session, {})), GLib.VariantType.new("(h)"),
            Gio.DBusCallFlags.NONE, 1500, None, None)
        fd = descriptors.get(reply.unpack()[0])
        try:
            return pipeline_for(fd, self.node, self.serial, self.capture.video), fd
        except Exception:
            os.close(fd)
            raise

    def notify(self, method, signature, *args):
        params = GLib.Variant("(oa{sv}" + signature + ")", (self.session, {}, *args))
        # Portal methods may run concurrently. Order each press, release and PAUSED by reply.
        self.bus.call_sync(PORTAL, PATH, REMOTE, method, params, None, Gio.DBusCallFlags.NONE, 200, None)

    def command(self, line):
        words = line.decode("ascii").split(" ")
        if words == ["stop"]:
            return self.stop()
        if words in (["format", "jpeg"], ["format", "video"]):
            self.capture.select_codec(words[1] == "jpeg")
        elif words[0] == "rate":
            require(len(words) == 2 and words[1].isdecimal() and len(words[1]) <= 2)
            rate = int(words[1])
            require(rate <= 60)
            if not rate and self.inputs:
                self.inputs.release()
            self.capture.set_rate(rate)
        elif self.inputs:
            self.inputs.enqueue(words, self.capture.frame)
            if self.inputs.queued and not self.dispatching:
                self.dispatching = True
                GLib.timeout_add(1, self.dispatch)
        return True

    def dispatch(self):
        try:
            self.dispatching = self.inputs.dispatch(self.capture.frame)
            return self.dispatching
        except Exception:
            return self.stop("Desktop input failed")

    def read(self, fd, condition):
        try:
            if condition & (GLib.IO_HUP | GLib.IO_ERR | GLib.IO_NVAL):
                return self.stop()
            data = os.read(fd, 4096)
            if not data:
                return self.stop()
            if self.personal and not self.worker:
                return self.stop("Unexpected command before personal approval")
            lines = (self.pending + data).split(b"\n")
            self.pending = lines.pop()
            require(len(self.pending) <= MAX_LINE)
            for line in lines:
                require(0 < len(line) <= MAX_LINE)
                if not self.command(line):
                    return False
            return True
        except Exception:
            return self.stop("Invalid desktop command or closed input")

    def run(self):
        GLib.io_add_watch(0, GLib.PRIORITY_DEFAULT, GLib.IO_IN | GLib.IO_HUP | GLib.IO_ERR, self.read)
        for sig in (signal.SIGINT, signal.SIGTERM, signal.SIGHUP):
            add_signal(GLib.PRIORITY_HIGH, sig, self.stop)
        GLib.idle_add(self.start)
        GLib.timeout_add_seconds(120, lambda: False if self.worker else self.stop("Desktop consent timed out"))
        with self.preferences:
            self.loop.run()
        if self.worker:
            self.worker.join(.5)
        return int(self.failed or bool(self.personal and not self.personal.ready))


def main():
    args = sys.argv[1:]
    managed = personal = None
    if args[:1] in (["--personal"], ["--personal-setup"]):
        try:
            require(sys.flags.isolated and sys.argv[0] == "-c" and local_parent())
            require(all(stat.S_ISFIFO(os.fstat(fd).st_mode) for fd in (0, 1)))
            personal = Personal(args)
            args = (["--video"] if personal.video else []) + (["--control"] if personal.control else [])
        except (OSError, ValueError):
            return 1
    if sys.flags.isolated and sys.argv[0] == "-c" and args[:1] == ["--managed"] and len(args) >= 2:
        managed = Managed(args[1])
        args = args[2:]
    elif sys.flags.isolated and sys.argv[0] == "-c" and args[:1] == ["--unattended"]:
        managed = Unattended()
        args = args[1:]
    video = args[:1] == ["--video"]
    if video:
        args = args[1:]
    if args not in ([], ["--control"]) or os.geteuid() == 0:
        print("Run as a desktop user with optional --control", file=sys.stderr)
        return 1
    # Keep diagnostic prints from native plugins off the binary protocol descriptor.
    output = os.dup(1)
    with open(os.devnull, "wb") as null:
        os.dup2(null.fileno(), 1)
    os.set_blocking(output, False)
    try:
        login = desktop_session(managed is not None or personal is not None, isinstance(managed, Unattended))
        Gst.init(None)
        require(all(Gst.ElementFactory.find(name) for name in
                    ("pipewiresrc", "videoconvert", "videoscale", "appsink")))
        return Host(output, bool(args), login, managed, video, personal).run()
    except Exception:
        print("GNOME desktop services or GStreamer plugins unavailable", file=sys.stderr)
        return 1


if __name__ == "__main__":
    sys.exit(main())
