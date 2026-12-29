"""The account's own desktop with nobody in front of it. Loaded after managed.py, before host.py."""

SESSION_MANAGER = "org.gnome.SessionManager"
INHIBIT_IDLE = 8
UNLOCK_LIMIT = 10


class Unattended(Managed):
    """The caller already runs as the desktop user, who can unlock this session without this helper."""
    def __init__(self):
        super().__init__("Horizon")
        self.layout = None

    def banners(self):
        # A computer without a person must not depend on a banner setting. The notice stays in the tray.
        pass

    def session(self, method):
        login, path = self.host.login
        login.call_sync(LOGIN, path, LOGIN + ".Session", method, None, GLib.VariantType.new("()"),
                        Gio.DBusCallFlags.NO_AUTO_START, 1500, None)

    def relock(self):
        try:
            self.session("Lock")
        except GLib.Error:
            # The idle inhibitor ends with this process, so the idle lock of GNOME still applies.
            print("Cannot lock the desktop again", file=sys.stderr)

    def unlock(self, host, done):
        """Continue only on an unlocked screen. Restore the lock that this session removed."""
        require(host.login and host.control)
        self.host, self.bus = host, host.bus
        login, path = host.login
        locked = property_call(login, LOGIN, path, PROPERTIES, "Get",
                               GLib.Variant("(ss)", (LOGIN + ".Session", "LockedHint")), "(v)")
        require(type(locked) is bool)
        if locked:
            # Registered before the desktop session, so the share ends before the lock returns.
            host.preferences.callback(self.relock)
        self.session("Unlock")
        # The bus drops this inhibitor when the process ends for any reason.
        require(property_call(self.bus, SESSION_MANAGER, object_path(SESSION_MANAGER), SESSION_MANAGER, "Inhibit",
                              GLib.Variant("(susu)", ("Horizon", 0, "Remote desktop", INHIBIT_IDLE)), "(u)"))
        deadline = time.monotonic() + UNLOCK_LIMIT

        def poll():
            if host.capture.stopped.is_set():
                return False
            try:
                host.unlocked()
            except (GLib.Error, ValueError):
                return time.monotonic() < deadline or host.stop("Cannot unlock the desktop")
            return done()

        GLib.timeout_add(100, poll)

    def select(self, displays):
        # A person can still see and stop the share, so an extended layout needs no refusal here.
        primary, = [display for display in displays if display[4]]
        require(self.layout in (None, primary))
        self.layout = primary
        return primary[5][0][0]

    def layout_changed(self):
        # A screen that wakes up can report the same layout again.
        self.connector()
