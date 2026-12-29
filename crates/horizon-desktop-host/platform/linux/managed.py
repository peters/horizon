"""GNOME 50 integration for the policy-checked private child. Loaded before host.py."""

CAST = "org.gnome.Mutter.ScreenCast"
DESKTOP = "org.gnome.Mutter.RemoteDesktop"
DISPLAY_CONFIG = "org.gnome.Mutter.DisplayConfig"
NOTIFICATIONS = "org.freedesktop.Notifications"
DBUS = "org.freedesktop.DBus"


def object_path(service):
    return "/" + service.replace(".", "/")


class SharingNotice:
    def banners(self):
        schema = Gio.SettingsSchemaSource.get_default().lookup("org.gnome.desktop.notifications", True)
        require(schema and Gio.Settings.new_full(schema, None, None).get_boolean("show-banners"))

    def announce(self):
        self.banners()
        path = object_path(NOTIFICATIONS)
        for signal_name in ("NotificationClosed", "ActionInvoked"):
            self.host.watch(NOTIFICATIONS, NOTIFICATIONS, signal_name, path, self.notification_event)
        capabilities = self.bus.call_sync(NOTIFICATIONS, path, NOTIFICATIONS, "GetCapabilities", None,
                                          GLib.VariantType.new("(as)"), Gio.DBusCallFlags.NONE, 1500, None)
        require({"actions", "body"}.issubset(capabilities.unpack()[0]))
        access = "can view and control" if self.host.control else "can view"
        params = GLib.Variant("(susssasa{sv}i)", (
            "Horizon", 0, "screen-shared-symbolic", "Horizon desktop sharing",
            f"{self.operator} {access} this desktop.", ["stop", "Stop sharing"],
            {"resident": GLib.Variant("b", True)}, 0))
        self.notification = property_call(self.bus, NOTIFICATIONS, path, NOTIFICATIONS, "Notify", params, "(u)")
        require(self.notification)

    def notification_event(self, identifier, action):
        if identifier == self.notification and (isinstance(action, int) or action == "stop"):
            self.host.stop()

    def close_notice(self):
        if self.notification:
            self.bus.call(NOTIFICATIONS, object_path(NOTIFICATIONS), NOTIFICATIONS, "CloseNotification",
                          GLib.Variant("(u)", (self.notification,)), None,
                          Gio.DBusCallFlags.NO_AUTO_START, 500, None, None)


class Managed(SharingNotice):
    """One visible session. The Rust service owns policy, identity and lifetime."""
    def __init__(self, operator):
        self.operator = operator
        self.desktop = self.cast = self.notification = self.node = None

    def services(self, control):
        return (DISPLAY_CONFIG, NOTIFICATIONS, CAST) + ((DESKTOP,) if control else ())

    def get(self, service, name, path=None, suffix=""):
        return property_call(self.bus, service, path or object_path(service), PROPERTIES, "Get",
                             GLib.Variant("(ss)", (service + suffix, name)), "(v)")

    def monitor(self):
        self.host.watch(DISPLAY_CONFIG, DISPLAY_CONFIG, "MonitorsChanged", object_path(DISPLAY_CONFIG),
                        self.layout_changed)
        return self.connector()

    def layout_changed(self):
        self.host.stop()

    def connector(self):
        path = object_path(DISPLAY_CONFIG)
        reply = self.bus.call_sync(DISPLAY_CONFIG, path, DISPLAY_CONFIG, "GetCurrentState", None,
                                   GLib.VariantType.new("(ua((ssss)a(siiddada{sv})a{sv})a(iiduba(ssss)a{sv})a{sv})"),
                                   Gio.DBusCallFlags.NO_AUTO_START, 1200, None)
        return self.select(reply.get_child_value(2).unpack())

    def select(self, displays):
        # Reject extended and cloned layouts. Never guess which output to expose.
        logical, = displays
        monitor, = logical[5]
        require(logical[4] and monitor[0])
        return monitor[0]

    def start(self, host):
        require(host.login and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_-]{0,31}", self.operator))
        self.host, self.bus = host, host.bus
        host.preferences.callback(self.close)
        login, path = host.login
        login.signal_subscribe(LOGIN, LOGIN + ".Manager", "SessionRemoved", LOGIN_PATH, None,
                               Gio.DBusSignalFlags.NONE,
                               lambda *args: host.stop() if args[5].unpack()[1] == path else None)
        login.signal_subscribe(DBUS, DBUS, "NameOwnerChanged", object_path(DBUS), LOGIN,
                               Gio.DBusSignalFlags.NONE, lambda *_: host.stop())
        # These are private compositor interfaces. Refuse an unknown version or a
        # service outside the active GNOME Shell process.
        require(re.fullmatch(r"50(?:\.[0-9]+)*", self.get(SHELL, "ShellVersion")))
        services = [SHELL, CAST, DISPLAY_CONFIG] + ([DESKTOP] if host.control else [])
        processes = {property_call(self.bus, DBUS, object_path(DBUS), DBUS, "GetConnectionUnixProcessID",
                                   GLib.Variant("(s)", (name,)), "(u)") for name in services}
        require(len(processes) == 1 and self.get(CAST, "Version") == 4)
        connector = self.monitor()
        options = {}
        if host.control:
            require(self.get(DESKTOP, "Version") == 1 and self.get(DESKTOP, "SupportedDeviceTypes") & 3 == 3)
            self.desktop = self.create(DESKTOP, None)
            session_id = self.get(DESKTOP, "SessionId", self.desktop, ".Session")
            require(session_id)
            options["remote-desktop-session-id"] = GLib.Variant("s", session_id)
        self.cast = self.create(CAST, GLib.Variant("(a{sv})", (options,)))
        params = GLib.Variant("(sa{sv})", (connector, {"cursor-mode": GLib.Variant("u", 1)}))
        self.stream = property_call(self.bus, CAST, self.cast, CAST + ".Session", "RecordMonitor", params, "(o)")
        host.watch(CAST, CAST + ".Stream", "PipeWireStreamAdded", self.stream, self.ready)
        self.announce()
        host.unlocked()
        service = DESKTOP if host.control else CAST
        self.bus.call_sync(service, self.desktop or self.cast, service + ".Session", "Start",
                           None, GLib.VariantType.new("()"), Gio.DBusCallFlags.NO_AUTO_START, 1500, None)

    def create(self, service, params):
        path = property_call(self.bus, service, object_path(service), service, "CreateSession", params, "(o)")
        self.host.watch(service, service + ".Session", "Closed", path, self.host.stop)
        return path

    def ready(self, node):
        require(self.node is None and 0 < node < 0xffffffff and self.notification)
        self.node = node
        if self.host.control:
            params = self.get(CAST, "Parameters", self.stream, ".Stream")
            size = params["size"]
            require(len(size) == 2 and all(0 < n <= 65535 for n in size))
            self.host.inputs = Input(self.notify, self.stream, size)
        self.host.unlocked()
        self.host.begin_capture()

    def open_pipeline(self):
        # Mutter publishes the selected node on the desktop user's PipeWire instance.
        return pipeline_for(-1, self.node, None, self.host.capture.video), None

    def notify(self, method, _signature, *args):
        require(self.desktop and self.host.control)
        signature = {"NotifyPointerButton": "ib", "NotifyKeyboardKeysym": "ub",
                     "NotifyPointerMotionAbsolute": "sdd", "NotifyPointerAxisDiscrete": "ui"}[method]
        if signature.endswith("b"):
            args = (args[0], bool(args[1]))
        self.bus.call_sync(DESKTOP, self.desktop, DESKTOP + ".Session", method,
                           GLib.Variant("(" + signature + ")", args), GLib.VariantType.new("()"),
                           Gio.DBusCallFlags.NO_AUTO_START, 200, None)

    def close(self):
        # Stopping the desktop session also stops its associated cast.
        service = DESKTOP if self.desktop else CAST
        if self.desktop or self.cast:
            self.bus.call(service, self.desktop or self.cast, service + ".Session", "Stop",
                          None, None, Gio.DBusCallFlags.NO_AUTO_START, 500, None, None)
        self.close_notice()
