"""One private portal grant for this desktop account. Loaded before host.py."""


class PersonalState(ControlState):
    DIRECTORY = ".horizon-personal-desktop"
    FILE = "portal"
    LIMIT = ControlState.LIMIT + 8  # mode, LF, and the original opaque token

    def token(self, mode, setup):
        saved = self.read()
        if setup:
            if saved is not None:
                raise PermissionError
            return None
        if not saved or not saved.startswith(mode + "\n"):
            raise PermissionError
        token = saved[len(mode) + 1:]
        if not token or len(token.encode("utf-8")) > ControlState.LIMIT:
            raise PermissionError
        # The portal can consume this token even if a request is cancelled.
        self.remove(self.FILE)
        return token


def local_parent():
    return (os.getppid() > 1 and os.geteuid() and os.getuid() == os.geteuid() and
            not any(name in os.environ for name in ("SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY")))


def forget_personal():
    try:
        if not local_parent():
            raise PermissionError
        with PersonalState.open() as state:
            if state:
                state.remove(state.FILE)
        return 0
    except (OSError, KeyError, ValueError):
        print("Stop personal sharing and check the private directory.", file=sys.stderr)
        return 1


# No display or media dependencies for removal.
if __name__ == "__main__" and sys.flags.isolated and sys.argv[0] == "-c" and sys.argv[1:] == ["--personal-forget"]:
    sys.exit(forget_personal())


class Personal(SharingNotice):
    """Use only the portal, including on the first request after a restart."""
    def __init__(self, args):
        require(args[0] in ("--personal", "--personal-setup"))
        self.setup = args[0] == "--personal-setup"
        flags = args[1:]
        allowed = {"--control"} if self.setup else {"--control", "--video"}
        require(len(flags) == len(set(flags)) and allowed.issuperset(flags))
        self.video = "--video" in flags
        self.control = "--control" in flags
        self.mode = "control" if self.control else "view"
        self.ready = False
        self.notification = None
        self.operator = "A paired device"

    def prepare(self, host):
        require(host.login and host.control == self.control)
        self.host, self.bus = host, host.bus
        # Keep the per-account lock through Start. Never touch the SSH preference.
        self.state = host.preferences.enter_context(PersonalState.open(create=self.setup))
        require(self.state is not None)
        self.restore = self.state.token(self.mode, self.setup)
        login, path = host.login
        login.signal_subscribe(LOGIN, LOGIN + ".Manager", "SessionRemoved", LOGIN_PATH, None,
                               Gio.DBusSignalFlags.NONE,
                               lambda *args: host.stop() if args[5].unpack()[1] == path else None)
        login.signal_subscribe(DBUS, DBUS, "NameOwnerChanged", object_path(DBUS), LOGIN,
                               Gio.DBusSignalFlags.NONE, lambda *_: host.stop())

    def select(self, options):
        options["persist_mode"] = GLib.Variant("u", 2)
        if self.restore:
            options["restore_token"] = GLib.Variant("s", self.restore)

    def authorized(self, result):
        require(not result.get("clipboard_enabled") and result["streams"][0][1].get("source_type") == 1)
        require(result.get("devices", 0) == (3 if self.control else 0))
        token = result.get("restore_token")
        require(isinstance(token, str) and 0 < len(token.encode("utf-8")) <= ControlState.LIMIT)
        self.state.write(self.mode + "\n" + token)
        if self.setup:
            # Close the portal without opening PipeWire or starting any input or capture worker.
            try:
                self.host.capture.send(f"READY {self.mode}\n".encode("ascii"))
            except Exception:
                self.state.remove(self.state.FILE)
                raise
            self.ready = True
            self.host.stop()
            return
        # Monitor this grant only. A replacement must not keep an old session alive.
        self.current = os.stat(self.state.FILE, dir_fd=self.state.directory, follow_symlinks=False)
        self.host.preferences.close()
        self.host.preferences.callback(self.close_notice)
        self.announce()
        self.host.unlocked()
        self.host.begin_capture()
        self.ready = True
        GLib.timeout_add(500, self.check_grant)

    def check_grant(self):
        if self.host.capture.stopped.is_set():
            return False
        try:
            path = os.path.join(self.state.account_home(), self.state.DIRECTORY, self.state.FILE)
            current = os.stat(path, follow_symlinks=False)
            if (os.path.samestat(current, self.current) and current.st_ctime_ns == self.current.st_ctime_ns):
                return True
        except (OSError, KeyError):
            pass
        return self.host.stop()
