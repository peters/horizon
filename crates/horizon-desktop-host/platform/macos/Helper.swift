import AppKit
import ScreenCaptureKit

@main
final class Helper: NSObject, NSApplicationDelegate, SCContentSharingPickerObserver {
    private let parent = getppid()
    private let control = CommandLine.arguments.last == "--control"
    private let video = CommandLine.arguments.dropFirst().first == "--video"
    private let input = DispatchSource.makeReadSource(fileDescriptor: STDIN_FILENO, queue: .main)
    private var signals: [DispatchSourceSignal] = []
    private var line: [UInt8] = []
    private var capture: Capture?
    private var confirmation: NSAlert?
    private var indicator: NSStatusItem?

    private static func isPipe(_ fd: Int32) -> Bool {
        var status = stat()
        return fstat(fd, &status) == 0 && (status.st_mode & S_IFMT) == S_IFIFO
    }

    static func main() {
        var args = CommandLine.arguments.dropFirst()
        if args.first == "--video" { args = args.dropFirst() }
        guard (args.isEmpty || args.elementsEqual(["--control"])),
              isPipe(STDIN_FILENO), isPipe(STDOUT_FILENO) else {
            fputs("Expected a desktop host and optional --video and --control.\n", stderr)
            exit(2)
        }
        let app = NSApplication.shared
        let helper = Helper()
        app.setActivationPolicy(.accessory)
        app.delegate = helper
        withExtendedLifetime(helper) { app.run() }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        signal(SIGPIPE, SIG_IGN)
        for number in [SIGTERM, SIGINT, SIGHUP] {
            signal(number, SIG_IGN)
            let source = DispatchSource.makeSignalSource(signal: number, queue: .main)
            source.setEventHandler { self.finish() }
            source.resume()
            signals.append(source)
        }
        input.setEventHandler { self.readCommands() }
        input.resume()
        let center = NSWorkspace.shared.notificationCenter
        for name in [NSWorkspace.sessionDidResignActiveNotification, NSWorkspace.willSleepNotification,
                     NSWorkspace.screensDidSleepNotification] {
            center.addObserver(self, selector: #selector(revoked), name: name, object: nil)
        }
        DistributedNotificationCenter.default().addObserver(
            self, selector: #selector(revoked), name: Notification.Name("com.apple.screenIsLocked"), object: nil
        )
        Timer.scheduledTimer(withTimeInterval: 0.3, repeats: true) { _ in self.checkAccess() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 120) {
            if self.capture == nil { self.finish("Desktop sharing consent timed out.") }
        }
        checkAccess()
        NSApp.activate()
        if control {
            let alert = NSAlert()
            alert.messageText = "Allow remote control of this Mac?"
            alert.informativeText = "A remote user can type and click in any active app. "
                + "Select one display to share next. Click Stop control in the menu bar to end sharing."
            let cancel = alert.addButton(withTitle: "Cancel")
            cancel.target = self
            cancel.action = #selector(revoked)
            let allow = alert.addButton(withTitle: "Allow control")
            allow.target = self
            allow.action = #selector(pickDisplay)
            confirmation = alert
            alert.layout()
            alert.window.styleMask.remove(.closable)
            alert.window.center()
            alert.window.makeKeyAndOrderFront(nil)
        } else {
            pickDisplay()
        }
    }

    @objc private func pickDisplay() {
        confirmation?.window.orderOut(nil)
        confirmation = nil
        let picker = SCContentSharingPicker.shared
        var configuration = SCContentSharingPickerConfiguration()
        configuration.allowedPickerModes = [.singleDisplay]
        configuration.allowsChangingSelectedContent = false
        picker.defaultConfiguration = configuration
        picker.maximumStreamCount = 1
        picker.add(self)
        picker.isActive = true
        picker.present(using: .display)
    }

    private func checkAccess() {
        guard parent > 1, getppid() == parent,
              let session = CGSessionCopyCurrentDictionary() as? [String: Any],
              session[kCGSessionOnConsoleKey as String] as? Bool == true,
              session["CGSSessionScreenIsLocked"] as? Bool != true,
              capture?.valid != false else { finish() }
        if control && !(AXIsProcessTrusted() && CGPreflightPostEventAccess()) {
            finish("Control requires Accessibility access.")
        }
    }

    private func readCommands() {
        var bytes = [UInt8](repeating: 0, count: 4096)
        let count = read(STDIN_FILENO, &bytes, bytes.count)
        guard count > 0 else {
            if count < 0 && errno == EINTR { return }
            finish()
        }
        checkAccess()
        for byte in bytes.prefix(count) {
            if byte == 10 {
                guard let command = Command(String(decoding: line, as: UTF8.self)) else {
                    finish("Invalid desktop host command.")
                }
                line.removeAll(keepingCapacity: true)
                if command == .stop { finish() }
                guard let capture else { finish("Expected display selection first.") }
                capture.session.receive(command)
            } else {
                guard line.count < Command.maxLine else { finish("Desktop host command too long.") }
                line.append(byte)
            }
        }
    }

    func contentSharingPicker(_ picker: SCContentSharingPicker, didUpdateWith filter: SCContentFilter,
                              for stream: SCStream?) {
        DispatchQueue.main.async {
            guard self.capture == nil, stream == nil,
                  let capture = Capture(selection: filter, control: self.control, video: self.video, stop: {
                      self.finish("Screen capture stopped.")
                  }) else { self.finish("Expected a single display.") }
            self.capture = capture
            self.checkAccess()
            let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
            item.button?.title = self.control ? "Stop control" : "Stop sharing"
            item.button?.target = self
            item.button?.action = #selector(self.revoked)
            self.indicator = item
            capture.ready()
        }
    }

    func contentSharingPicker(_ picker: SCContentSharingPicker, didCancelFor stream: SCStream?) {
        DispatchQueue.main.async { self.finish("Sharing cancelled.") }
    }

    func contentSharingPickerStartDidFailWithError(_ error: Error) {
        DispatchQueue.main.async { self.finish("Display picker unavailable.") }
    }

    @objc private func revoked() {
        finish()
    }

    func applicationWillTerminate(_ notification: Notification) {
        capture?.session.receive(.stop)
    }

    private func finish(_ message: String? = nil) -> Never {
        capture?.session.receive(.stop)
        if let message { fputs(message + "\n", stderr) }
        exit(message == nil ? 0 : 1)
    }
}
