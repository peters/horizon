import AppKit
import ScreenCaptureKit

@main
final class Helper: NSObject, NSApplicationDelegate, SCContentSharingPickerObserver {
    private let parent = getppid()
    private let options: AdapterOptions
    private let registration: PersonalRegistration?
    private var generation: UUID?
    private var notice: NSPanel?
    private var control: Bool { options.control }
    private var video: Bool { options.video }

    private init(options: AdapterOptions, registration: PersonalRegistration?) {
        self.options = options
        self.registration = registration
        super.init()
    }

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
        guard let options = AdapterOptions(Array(CommandLine.arguments.dropFirst())),
              options.allowsCaller(ProcessInfo.processInfo.environment) else { exit(2) }
        var registration: PersonalRegistration?
        if options.mode != .attended {
            guard geteuid() != 0, let home = getpwuid(geteuid())?.pointee.pw_dir else { exit(2) }
            let local = PersonalRegistration(home: String(cString: home), access: options.access)
            if options.mode == .forget {
                do { try local.forget() } catch { exit(1) }
                exit(0)
            }
            registration = local
        }
        guard isPipe(STDIN_FILENO), isPipe(STDOUT_FILENO) else { exit(2) }
        let app = NSApplication.shared
        let helper = Helper(options: options, registration: registration)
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
        Timer.scheduledTimer(withTimeInterval: 0.3, repeats: true) { _ in
            self.checkAccess()
            if let id = self.generation, (try? self.registration?.current()) != id {
                self.finish("Personal desktop permission ended.")
            }
        }
        DispatchQueue.main.asyncAfter(deadline: .now() + 120) {
            if self.capture == nil { self.finish("Desktop sharing consent timed out.") }
        }
        checkAccess()
        if options.mode == .personal {
            startPersonal()
            return
        }
        NSApp.activate()
        guard options.mode == .setup || control else {
            pickDisplay()
            return
        }
        let setup = options.mode == .setup
        let alert = SharingViews.consent(setup: setup, control: control)
        let cancel = alert.buttons[0]
        cancel.target = self
        cancel.action = #selector(revoked)
        let allow = alert.buttons[1]
        allow.target = self
        allow.action = setup ? #selector(requestPermissions) : #selector(pickDisplay)
        confirmation = alert
        alert.window.center()
        alert.window.makeKeyAndOrderFront(nil)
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
        if options.mode == .setup { return }
        if options.mode == .personal && !CGPreflightScreenCaptureAccess() {
            finish("Screen Recording access is required. Open personal desktop setup.")
        }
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
        guard options.mode != .setup else { finish("Unexpected input during permission setup.") }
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
            guard stream == nil, self.options.mode == .attended else { self.finish("Unexpected display selection.") }
            self.start(filter: filter)
        }
    }

    @MainActor private func start(filter: SCContentFilter) {
        guard capture == nil,
              let next = Capture(selection: filter, control: control, video: video,
                                 primaryOnly: options.mode == .personal, stop: {
                  self.finish("Screen capture stopped.")
              }) else { finish("Expected a single display.") }
        capture = next
        checkAccess()
        let item = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        item.button?.title = control ? "Stop control" : "Stop sharing"
        item.button?.target = self
        item.button?.action = #selector(revoked)
        indicator = item
        if options.mode == .personal { showNotice() }
        next.ready()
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
        exit(message == nil && options.mode != .setup ? 0 : 1)
    }
}

private extension Helper {
    @objc func requestPermissions() {
        confirmation?.window.orderOut(nil)
        confirmation = nil
        guard options.mode == .setup, let registration else { finish("No local setup.") }
        checkAccess()
        guard CGPreflightScreenCaptureAccess() || CGRequestScreenCaptureAccess() else {
            finish("Allow Screen Recording in System Settings and try setup again.")
        }
        if control {
            let prompt = kAXTrustedCheckOptionPrompt.takeUnretainedValue() as String
            guard AXIsProcessTrustedWithOptions([prompt: true] as CFDictionary),
                  CGPreflightPostEventAccess() || CGRequestPostEventAccess() else {
                finish("Allow Accessibility in System Settings and try setup again.")
            }
        }
        checkAccess()
        guard options.allowed(screen: CGPreflightScreenCaptureAccess(),
                              accessibility: !control || AXIsProcessTrusted(),
                              events: !control || CGPreflightPostEventAccess()) else {
            finish("Check permissions in System Settings and try setup again.")
        }
        do {
            try registration.enroll()
            do {
                try FileHandle.standardOutput.write(contentsOf: Data("READY \(options.access)\n".utf8))
            } catch {
                try registration.forget()
                throw error
            }
        } catch { finish("Remove the old registration before setting up personal access.") }
        exit(0)
    }

    func startPersonal() {
        guard let registration, let id = try? registration.current() else {
            finish("Set up personal desktop access locally first.")
        }
        generation = id
        let primary = CGMainDisplayID()
        Task { @MainActor in
            let content = try? await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
            self.checkAccess()
            guard primary == CGMainDisplayID(), (try? registration.current()) == id,
                  let display = content?.displays.first(where: { $0.displayID == primary }) else {
                self.finish("Cannot share the main display.")
            }
            self.start(filter: SCContentFilter(display: display, excludingWindows: []))
        }
    }

    @MainActor func showNotice() {
        guard let display = NSScreen.screens.first else { finish("No main display.") }
        let (panel, button) = SharingViews.notice(in: display.visibleFrame, control: control)
        button.target = self
        button.action = #selector(revoked)
        panel.orderFrontRegardless()
        guard panel.isVisible else { finish("Sharing notice unavailable.") }
        notice = panel
    }
}
