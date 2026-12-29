import Darwin
import CoreVideo
import CoreGraphics
import Foundation

private final class FakeCapture: CaptureDriver {
    var requests: [Int] = []
    var jpegOnly = false

    func setJPEGOnly(_ enabled: Bool) {
        jpegOnly = enabled
    }
    var acknowledgements = 0
    var pending: (() -> Void)?

    func setRate(_ rate: Int, completion: @escaping () -> Void) {
        precondition(pending == nil)
        requests.append(rate)
        pending = completion
    }

    func paused(_ count: Int) {
        precondition(pending == nil)
        acknowledgements += count
    }

    func complete() {
        guard let next = pending else { fatalError("no rate change") }
        pending = nil
        next()
    }
}

private func commands() {
    precondition(Command("rate 60") == .rate(60))
    precondition(Command("format jpeg") == .jpegOnly(true))
    precondition(Command("format video") == .jpegOnly(false))
    precondition(Command("format h265") == nil)
    let driver = FakeCapture()
    let session = Session(driver: driver, controls: nil)
    session.receive(.jpegOnly(true))
    session.receive(.rate(30))
    session.receive(.jpegOnly(false))
    precondition(driver.jpegOnly)
    session.receive(.rate(0))
    session.receive(.jpegOnly(false))
    precondition(!driver.jpegOnly)
    precondition(Command("pointer 1 4 65") == .pointer(1, 4, 65))
    precondition(Command("scroll 0 0 -32 32") == .scroll(0, 0, -32, 32))
    precondition(Command("key 65293 1") == .key(0xff0d, true))
    precondition(Command("text 41c3B8F09F9880") == .text("Aø😀"))
    precondition(Command("stop") == .stop)
    for invalid in ["rate 61", "rate -1", "rate 1 1", "pointer 65536 0 0", "pointer 1 2 128",
                    "scroll 0 0 33 0", "key 0 1", "key 10 2", "text ", "text 3", "text XX",
                    "text 00", "text 1b", "text ff", "text " + String(repeating: "41", count: 4097)] {
        precondition(Command(invalid) == nil)
    }
}

private func demand() {
    let source = FakeCapture()
    let session = Session(driver: source, controls: nil)
    precondition(!session.wantsFrame && source.requests.isEmpty && source.acknowledgements == 0)
    session.receive(.rate(0))
    precondition(source.acknowledgements == 1)
    session.receive(.rate(24))
    session.receive(.rate(0))
    session.receive(.rate(0))
    session.receive(.rate(30))
    precondition(!session.wantsFrame && source.requests == [24])
    source.complete()
    precondition(source.requests == [24, 0] && source.acknowledgements == 1)
    source.complete()
    precondition(source.requests == [24, 0, 30] && source.acknowledgements == 3)
    source.complete()
    session.delivered()
    session.receive(.key(0xff0d, true))
    precondition(session.controls == nil && session.wantsFrame)
    session.receive(.stop)
    session.receive(.rate(60))
    precondition(!session.wantsFrame && source.requests.last == 30)
}

private func input() {
    let bounds = CGRect(x: -2560, y: 120, width: 2560, height: 1440)
    let size = Geometry(bounds: bounds, scale: 2)!
    precondition(size.width == 3840 && size.height == 2160)
    precondition(size.point(3840, 1) == nil && size.point(1, 2160) == nil)
    precondition(Geometry(bounds: .zero, scale: 1) == nil)
    let middle = CGPoint(x: -1280, y: 840)
    precondition(size.point(1920, 1080) == middle)
    let source = FakeCapture()
    var actions: [Action] = []
    var flags: [CGEventFlags] = []
    let controls = Controls(geometry: size) { action, modifiers in
        actions.append(action)
        flags.append(modifiers)
    }
    let session = Session(driver: source, controls: controls)
    session.receive(.rate(25))
    source.complete()
    session.receive(.key(0xff0d, true))
    session.delivered()
    session.receive(.pointer(6000, 12, 1))
    precondition(actions.isEmpty)
    session.receive(.pointer(1920, 1080, 1))
    session.receive(.scroll(1920, 1080, 1, -2))
    session.receive(.key(0xffeb, true))
    session.receive(.key(121, true))
    precondition(flags.last == .maskCommand)
    session.receive(.rate(0))
    precondition(actions == [.move(middle, 0), .button(middle, 1, true), .scroll(middle, 1, -2),
                             .key(55, true), .key(16, true), .button(middle, 1, false),
                             .key(16, false), .key(55, false)])
    precondition(flags.last == [] && source.acknowledgements == 0)
    session.receive(.text("hidden"))
    source.complete()
    session.receive(.rate(25))
    source.complete()
    session.delivered()
    session.receive(.text("ø"))
    session.receive(.pointer(1920, 1080, 4))
    session.receive(.stop)
    session.receive(.stop)
    precondition(actions.suffix(3) == [.text("ø"), .button(middle, 4, true), .button(middle, 4, false)])
    precondition(actions.count == 11)
    actions.removeAll()
    controls.apply(.pointer(1920, 1080, 8))
    controls.apply(.pointer(1920, 1080, 8))
    controls.apply(.pointer(1920, 1080, 0))
    controls.apply(.pointer(1920, 1080, 32))
    let scrolls = actions.filter { if case .scroll = $0 { return true }; return false }
    precondition(scrolls == [.scroll(middle, 0, 1), .scroll(middle, 1, 0)])
    actions.removeAll()
    controls.apply(.text("ø\r\nok\t"))
    precondition(actions == [.text("ø"), .key(36, true), .key(36, false), .text("ok"),
                             .key(48, true), .key(48, false)])
}

private func composedText() {
    let size = Geometry(bounds: CGRect(x: 0, y: 0, width: 10, height: 10), scale: 1)!
    var actions: [Action] = []
    var flags: [CGEventFlags] = []
    let controls = Controls(geometry: size) { action, modifiers in
        actions.append(action)
        flags.append(modifiers)
    }
    let cases: [(UInt32, CGKeyCode, CGEventFlags, String)] = [
        (0xffe1, 56, .maskShift, "A"),
        (0xffea, 61, .maskAlternate, "@"),
    ]
    for (symbol, key, modifier, text) in cases {
        actions.removeAll()
        flags.removeAll()
        controls.apply(.key(symbol, true))
        controls.apply(.text(text))
        controls.apply(.key(symbol, false))
        controls.release()
        precondition(actions == [.key(key, true), .key(key, false), .text(text),
                                 .key(key, true), .key(key, false)])
        precondition(flags == [modifier, [], [], modifier, []])
    }

    actions.removeAll()
    flags.removeAll()
    controls.apply(.key(0xffeb, true))
    controls.apply(.key(0xffe3, true))
    controls.apply(.text("q\tø\r\n"))
    controls.release()
    precondition(actions == [
        .key(55, true), .key(59, true), .key(59, false), .key(55, false),
        .text("q"), .key(48, true), .key(48, false), .text("ø"), .key(36, true), .key(36, false),
        .key(55, true), .key(59, true), .key(59, false), .key(55, false),
    ])
    let both: CGEventFlags = [.maskCommand, .maskControl]
    precondition(flags == [.maskCommand, both, .maskCommand, [],
                           [], [], [], [], [], [],
                           .maskCommand, both, .maskCommand, []])

    actions.removeAll()
    flags.removeAll()
    controls.apply(.key(0xff51, true))
    controls.apply(.key(0xffe1, true))
    controls.apply(.key(0xffe2, true))
    controls.apply(.text("Æ"))
    controls.release()
    precondition(actions == [
        .key(123, true), .key(56, true), .key(60, true), .key(60, false), .key(56, false),
        .text("Æ"), .key(56, true), .key(60, true), .key(60, false), .key(56, false), .key(123, false),
    ])
    precondition(flags == [[], .maskShift, .maskShift, .maskShift, [], [],
                           .maskShift, .maskShift, .maskShift, [], []])
}

private func video() {
    let bounds = CGRect(x: -2560, y: 120, width: 2560, height: 1440)
    let size = Geometry(bounds: bounds, scale: 2, video: true)!
    precondition(size.width == 1920 && size.height == 1080)
    precondition(size.point(960, 540) == CGPoint(x: -1280, y: 840))
    let small = Geometry(bounds: CGRect(x: 0, y: 0, width: 641, height: 361), scale: 1, video: true)!
    precondition(small.width == 640 && small.height == 360)
    for malformed in [[], [0, 0, 0, 0, 1], [0, 0, 0, 3, 5], [0, 0, 0, 1, 6]] as [[UInt8]] {
        var data = Data(malformed)
        precondition(VideoEncoder.toAnnexB(&data) == nil)
    }
    var sample = Data([0, 0, 0, 2, 6, 9, 0, 0, 0, 1, 1])
    precondition(VideoEncoder.toAnnexB(&sample) == false)
    precondition(sample == Data([0, 0, 0, 1, 6, 9, 0, 0, 0, 1, 1]))

    var image: CVPixelBuffer?
    let attributes = [kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary] as CFDictionary
    precondition(CVPixelBufferCreate(nil, small.width, small.height, kCVPixelFormatType_32BGRA, attributes,
                                     &image) == kCVReturnSuccess)
    guard let image else { fatalError("missing synthetic buffer") }
    let encoder = VideoEncoder()
    for _ in 0..<2 {
        for fill: Int32 in [10, 30] {
            precondition(CVPixelBufferLockBaseAddress(image, []) == kCVReturnSuccess)
            memset(CVPixelBufferGetBaseAddress(image)!, fill, CVPixelBufferGetBytesPerRow(image) * small.height)
            CVPixelBufferUnlockBaseAddress(image, [])
            guard let frame = FramePacket(image, size: small, codec: encoder) else {
                fatalError("synthetic VideoToolbox encode failed")
            }
            let packet = frame.bytes
            precondition(frame.header == "H264 640 360 \(packet.count)\n")
            precondition(packet.count <= VideoEncoder.maxBytes && packet.starts(with: [0, 0, 0, 1]))
            if fill == 10 {
                var kinds = [UInt8]()
                for i in 0..<(packet.count - 4) where packet[i..<(i + 4)].elementsEqual([0, 0, 0, 1]) {
                    kinds.append(packet[i + 4] & 31)
                }
                precondition(kinds.starts(with: [7, 8]) && kinds.contains(5))
            }
        }
        encoder.reset()
    }
}

private func frames() {
    let size = Geometry(bounds: CGRect(x: 0, y: 0, width: 1, height: 2), scale: 1)!
    var image: CVPixelBuffer?
    let attributes = [kCVPixelBufferBytesPerRowAlignmentKey: 64] as CFDictionary
    precondition(CVPixelBufferCreate(nil, 1, 2, kCVPixelFormatType_32BGRA, attributes, &image)
        == kCVReturnSuccess)
    guard let image else { fatalError("missing synthetic buffer") }
    precondition(CVPixelBufferLockBaseAddress(image, []) == kCVReturnSuccess)
    let data = CVPixelBufferGetBaseAddress(image)!.assumingMemoryBound(to: UInt8.self)
    let stride = CVPixelBufferGetBytesPerRow(image)
    for index in 0..<4 {
        data[index] = UInt8(index)
        data[stride + index] = UInt8(4 + index)
    }
    CVPixelBufferUnlockBaseAddress(image, [])
    precondition(rgba(image, for: size) == Data([2, 1, 0, 3, 6, 5, 4, 7]))
    let output = Frames(size: size, delivered: { exit(0) }, failed: { exit(1) })
    output.ready(control: false)
    output.offer(image)
    output.paused(2)
    output.offer(image)
}

private func personal() throws {
    let ssh = ["SSH_CONNECTION": "synthetic"]
    precondition(AdapterOptions(["--video", "--control"])?.allowsCaller(ssh) == true)
    for invalid in [["--personal", "--personal"], ["--personal", "--managed"],
                    ["--personal-setup", "--video"], ["--personal-forget", "--control"],
                    ["--control", "--personal"], ["--personal", "--control", "--control"]] {
        precondition(AdapterOptions(invalid) == nil)
    }
    guard let view = AdapterOptions(["--personal-setup"]),
          let control = AdapterOptions(["--personal", "--control", "--video"]) else {
        fatalError("personal options")
    }
    precondition(!view.allowsCaller(ssh) && !control.allowsCaller(ssh))
    precondition(view.allowed(screen: true, accessibility: false, events: false))
    precondition(!view.allowed(screen: false, accessibility: true, events: true))
    precondition(!control.allowed(screen: true, accessibility: false, events: true))
    precondition(!control.allowed(screen: true, accessibility: true, events: false))
    precondition(control.allowed(screen: true, accessibility: true, events: true))
    let fs = FileManager.default
    let scratch = fs.temporaryDirectory.appendingPathComponent(UUID().uuidString)
    try fs.createDirectory(at: scratch, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
    defer { try? fs.removeItem(at: scratch) }
    let folder = scratch.appendingPathComponent(".horizon-personal-desktop")
    let marker = folder.appendingPathComponent("mac")
    let first = PersonalRegistration(home: scratch.path, access: view.access)
    let other = PersonalRegistration(home: scratch.path, access: control.access)
    try first.forget()
    precondition((try? first.current()) == nil)
    try first.enroll()
    let id = try first.current()
    do {
        let lock = open(folder.path, O_RDONLY | O_DIRECTORY | O_NOFOLLOW | O_CLOEXEC)
        precondition(lock >= 0)
        defer { close(lock) }
        precondition(flock(lock, LOCK_EX | LOCK_NB) == 0)
        precondition((try? first.current()) == id)
        precondition((try? first.forget()) == nil)
        precondition((try? first.current()) == id)
    }
    precondition((try? other.current()) == nil)
    precondition((try? other.enroll()) == nil)
    precondition((try? first.current()) == id)
    try first.forget()
    try first.enroll()
    let fresh = try first.current()
    precondition(fresh != id)
    try fs.setAttributes([.posixPermissions: 0o644], ofItemAtPath: marker.path)
    precondition((try? first.current()) == nil)
    try first.forget()
    try fs.createSymbolicLink(at: marker, withDestinationURL: scratch)
    precondition((try? first.current()) == nil)
    precondition((try? first.enroll()) == nil)
    try first.forget()
    try fs.removeItem(at: folder)
    try fs.createSymbolicLink(at: folder, withDestinationURL: scratch)
    precondition((try? other.enroll()) == nil)
    precondition(!fs.fileExists(atPath: scratch.appendingPathComponent("mac").path))
}

@main
enum Tests {
    static func main() throws {
        try personal()
        commands()
        demand()
        input()
        composedText()
        video()
        DispatchQueue.main.async { frames() }
        DispatchQueue.main.asyncAfter(deadline: .now() + 5) { exit(2) }
        dispatchMain()
    }
}
