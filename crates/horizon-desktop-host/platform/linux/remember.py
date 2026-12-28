"""Private, per-account preference for the GNOME RemoteDesktop portal."""
from contextlib import contextmanager, suppress
import fcntl
import os
import pwd
import stat
import sys


class ControlState:
    DIRECTORY = ".horizon-desktop"
    FILE = "control"
    PENDING = ".pending"
    LIMIT = 4096

    def __init__(self, directory):
        self.directory = directory

    @staticmethod
    def account_home():
        uid = os.geteuid()
        if not uid or uid != os.getuid():
            raise PermissionError
        return pwd.getpwuid(uid).pw_dir

    @classmethod
    @contextmanager
    def open(cls, create=False):
        home = cls.account_home()
        uid = os.geteuid()
        if not os.path.isabs(home):
            raise PermissionError
        flags = os.O_DIRECTORY | os.O_NOFOLLOW | os.O_RDONLY
        parent = os.open(home, flags)
        try:
            info = os.fstat(parent)
            if create:
                if info.st_uid != uid or info.st_mode & 0o022:
                    raise PermissionError
                with suppress(FileExistsError):
                    os.mkdir(cls.DIRECTORY, 0o700, dir_fd=parent)
            try:
                directory = os.open(cls.DIRECTORY, flags, dir_fd=parent)
            except FileNotFoundError:
                yield None
                return
        finally:
            os.close(parent)
        try:
            private = os.fstat(directory)
            if (info.st_uid != uid or info.st_mode & 0o022 or private.st_uid != uid
                    or stat.S_IMODE(private.st_mode) != 0o700):
                raise PermissionError
            # One request owns the single-use token until Start returns or the request exits.
            fcntl.flock(directory, fcntl.LOCK_EX | fcntl.LOCK_NB)
            state = cls(directory)
            state.remove(cls.PENDING)
            yield state
        finally:
            os.close(directory)

    def remove(self, name):
        with suppress(FileNotFoundError):
            os.unlink(name, dir_fd=self.directory)
            os.fsync(self.directory)

    def read(self):
        try:
            fd = os.open(self.FILE, os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW,
                         dir_fd=self.directory)
        except FileNotFoundError:
            return None
        try:
            info = os.fstat(fd)
            if (not stat.S_ISREG(info.st_mode) or info.st_uid != os.geteuid()
                    or info.st_nlink != 1 or stat.S_IMODE(info.st_mode) != 0o600):
                raise PermissionError
            data = os.read(fd, self.LIMIT + 1)
            if len(data) != info.st_size or len(data) > self.LIMIT or b"\0" in data:
                raise ValueError
            return data.decode("utf-8")
        finally:
            os.close(fd)

    def write(self, token):
        if not isinstance(token, str) or "\0" in token:
            raise ValueError
        data = token.encode("utf-8")
        if len(data) > self.LIMIT:
            raise ValueError
        flags = os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW
        fd = os.open(self.PENDING, flags, 0o600, dir_fd=self.directory)
        try:
            with os.fdopen(fd, "wb") as file:
                file.write(data)
                file.flush()
                os.fsync(file.fileno())
            os.replace(self.PENDING, self.FILE, src_dir_fd=self.directory, dst_dir_fd=self.directory)
            os.fsync(self.directory)
        finally:
            self.remove(self.PENDING)

    def take(self):
        token = self.read()
        if token is not None:
            # Even a failed or cancelled restore must not reuse a spent token.
            self.remove(self.FILE)
        return token


def set_control_preference(remember):
    try:
        with ControlState.open(create=remember) as state:
            if remember:
                if state.read() is None:
                    state.write("")  # An empty file opts into the picker, never into sharing.
                print("GNOME can remember a selection for this desktop account. "
                      "All its SSH callers can reuse the grant on an unlocked desktop.")
            else:
                if state:
                    state.remove(state.FILE)
                print("Future requests need local approval. Stop any active share separately.")
        return 0
    except (OSError, KeyError, ValueError):
        print("Cannot change the private control setting. Check ownership and stop pending requests.",
              file=sys.stderr)
        return 1


# Forget must also work if the user has since removed the media plugins.
if __name__ == "__main__" and sys.argv[1:] in (["--remember-control"], ["--forget-control"]):
    sys.exit(set_control_preference(sys.argv[1] == "--remember-control"))
