import Darwin
import Foundation

struct AdapterOptions {
    enum Mode { case attended, setup, personal, forget }
    let mode: Mode
    let control: Bool
    let video: Bool

    init?(_ args: [String]) {
        let flags = Array(args.dropFirst())
        switch args.first {
        case "--personal":
            guard Set(flags).isSubset(of: ["--video", "--control"]), Set(flags).count == flags.count else {
                return nil
            }
            mode = .personal
        case "--personal-setup":
            guard flags.isEmpty || flags == ["--control"] else { return nil }
            mode = .setup
        case "--personal-forget":
            guard flags.isEmpty else { return nil }
            mode = .forget
        default:
            guard [[], ["--video"], ["--control"], ["--video", "--control"]].contains(args) else {
                return nil
            }
            mode = .attended
        }
        control = args.contains("--control")
        video = args.contains("--video")
    }

    var access: String { control ? "control" : "view" }

    func allowed(screen: Bool, accessibility: Bool, events: Bool) -> Bool {
        screen && (!control || (accessibility && events))
    }

    func allowsCaller(_ environment: [String: String]) -> Bool {
        mode == .attended || ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"].allSatisfy { environment[$0] == nil }
    }
}

// This marker records a local choice. It is not a substitute for OS permission or pairing.
// Re-enrolment always creates a new generation, even for the same access mode.
struct PersonalRegistration {
    enum Failure: Error { case denied }
    private let home: String
    private let folder = ".horizon-personal-desktop"
    private let file = "mac"
    private let access: String

    init(home: String, access: String) {
        self.home = home
        self.access = access
    }

    private enum Operation { case inspect, enroll, forget }

    private func directory<T>(_ operation: Operation, _ body: (Int32) throws -> T) throws -> T {
        let create = operation == .enroll
        guard home.hasPrefix("/"), getuid() == geteuid() else { throw Failure.denied }
        let flags = O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC
        let root = open(home, flags)
        guard root >= 0 else { throw Failure.denied }
        defer { close(root) }
        var status = stat()
        guard fstat(root, &status) == 0, status.st_uid == geteuid(), status.st_mode & 0o022 == 0 else {
            throw Failure.denied
        }
        if create, mkdirat(root, folder, 0o700) != 0, errno != EEXIST { throw Failure.denied }
        let dir = openat(root, folder, flags)
        if dir < 0 && errno == ENOENT && !create { return try body(-1) }
        guard dir >= 0 else { throw Failure.denied }
        defer { close(dir) }
        guard fstat(dir, &status) == 0, status.st_uid == geteuid(), status.st_mode & 0o7777 == 0o700 else {
            throw Failure.denied
        }
        // A reader validates one open file. It must not treat a competing
        // directory lock as revocation. Writers never edit a live marker.
        if operation != .inspect, flock(dir, LOCK_EX | LOCK_NB) != 0 { throw Failure.denied }
        return try body(dir)
    }

    func enroll() throws {
        try directory(.enroll) { dir in
            let flags = O_WRONLY | O_CLOEXEC | O_CREAT | O_EXCL | O_NOFOLLOW
            let fd = openat(dir, file, flags, 0o600)
            guard fd >= 0 else { throw Failure.denied }
            defer { close(fd) }
            let bytes = Array("\(access)\n\(UUID().uuidString)\n".utf8)
            guard write(fd, bytes, bytes.count) == bytes.count, fsync(fd) == 0 else {
                _ = unlinkat(dir, file, 0)
                throw Failure.denied
            }
        }
    }

    func current() throws -> UUID {
        try directory(.inspect) { dir in
            guard dir >= 0 else { throw Failure.denied }
            let fd = openat(dir, file, O_RDONLY | O_NONBLOCK | O_CLOEXEC | O_NOFOLLOW)
            guard fd >= 0 else { throw Failure.denied }
            defer { close(fd) }
            var status = stat()
            guard fstat(fd, &status) == 0, status.st_uid == geteuid(), status.st_nlink == 1,
                  status.st_mode & S_IFMT == S_IFREG, status.st_mode & 0o7777 == 0o600 else {
                throw Failure.denied
            }
            var bytes = [UInt8](repeating: 0, count: 64)
            let count = read(fd, &bytes, 64)
            guard count == access.utf8.count + 38, status.st_size == count else { throw Failure.denied }
            let text = String(decoding: bytes.prefix(count), as: UTF8.self)
            guard text.hasPrefix(access + "\n"), text.hasSuffix("\n"),
                  let id = UUID(uuidString: String(text.dropFirst(access.utf8.count + 1).dropLast())) else {
                throw Failure.denied
            }
            return id
        }
    }

    func forget() throws {
        try directory(.forget) { dir in
            if dir >= 0, unlinkat(dir, file, 0) != 0, errno != ENOENT { throw Failure.denied }
        }
    }
}
