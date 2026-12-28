import Foundation

enum Command: Equatable {
    case jpegOnly(Bool)
    case rate(Int)
    case pointer(UInt16, UInt16, UInt8)
    case scroll(UInt16, UInt16, Int32, Int32)
    case key(UInt32, Bool)
    case text(String)
    case stop

    static let maxLine = 5 + 4096 * 2

    init?(_ line: String) {
        let words = line.split(separator: " ", omittingEmptySubsequences: false)
        switch (words.first, words.count) {
        case ("stop", 1):
            self = .stop
        case ("format", 2):
            guard words[1] == "jpeg" || words[1] == "video" else { return nil }
            self = .jpegOnly(words[1] == "jpeg")
        case ("rate", 2):
            guard let rate = Int(words[1]), (0...60).contains(rate) else { return nil }
            self = .rate(rate)
        case ("pointer", 4):
            guard let x = UInt16(words[1]), let y = UInt16(words[2]),
                  let mask = UInt8(words[3]), mask < 128 else { return nil }
            self = .pointer(x, y, mask)
        case ("scroll", 5):
            guard let x = UInt16(words[1]), let y = UInt16(words[2]),
                  let dx = Int32(words[3]), let dy = Int32(words[4]),
                  (-32...32).contains(dx), (-32...32).contains(dy) else { return nil }
            self = .scroll(x, y, dx, dy)
        case ("key", 3):
            guard let symbol = UInt32(words[1]), (1...0x7fff_ffff).contains(symbol),
                  words[2] == "0" || words[2] == "1" else { return nil }
            self = .key(symbol, words[2] == "1")
        case ("text", 2):
            let hex = words[1].utf8
            guard !hex.isEmpty, hex.count <= 8192, hex.count % 2 == 0 else { return nil }
            var bytes = [UInt8]()
            var digits = hex.makeIterator()
            while let first = digits.next(), let second = digits.next() {
                guard let hi = nibble(first), let lo = nibble(second) else { return nil }
                bytes.append(hi << 4 | lo)
            }
            guard let text = String(bytes: bytes, encoding: .utf8),
                  text.unicodeScalars.allSatisfy({ scalar in
                      switch scalar.value {
                      case 9, 10, 13: true
                      case 0...31, 127...159: false
                      default: true
                      }
                  }) else { return nil }
            self = .text(text)
        default:
            return nil
        }
    }
}

private func nibble(_ byte: UInt8) -> UInt8? {
    switch byte {
    case 48...57: byte - 48
    case 65...70: byte - 55
    case 97...102: byte - 87
    default: nil
    }
}

// One command at a time on the main queue. A zero rate invalidates the current watch
// immediately, even when starting the stream or updating its rate takes time.
protocol CaptureDriver: AnyObject {
    func setJPEGOnly(_ enabled: Bool)
    func setRate(_ rate: Int, completion: @escaping () -> Void)
    func paused(_ count: Int)
}

final class Session {
    let driver: CaptureDriver
    let controls: Controls?
    private var requested = 0
    private var running = 0
    private var changing = false
    private var pauses = 0
    private var hasFrame = false
    private(set) var closed = false

    init(driver: CaptureDriver, controls: Controls?) {
        self.driver = driver
        self.controls = controls
    }

    var wantsFrame: Bool { !closed && requested > 0 && pauses == 0 }

    func delivered() {
        hasFrame = wantsFrame
    }

    func receive(_ command: Command) {
        guard !closed else { return }
        switch command {
        case .stop:
            closed = true
            controls?.release()
        case .jpegOnly(let enabled):
            if requested == 0 { driver.setJPEGOnly(enabled) }
        case .rate(let rate):
            requested = rate
            if rate == 0 {
                hasFrame = false
                controls?.release()
                pauses += 1
            }
            drive()
        default:
            if wantsFrame && hasFrame { controls?.apply(command) }
        }
    }

    private func drive() {
        guard !changing, !closed else { return }
        if pauses > 0 && running == 0 {
            driver.paused(pauses)
            pauses = 0
        }
        let next = pauses > 0 ? 0 : requested
        guard running != next else { return }
        changing = true
        driver.setRate(next) { [weak self] in
            guard let self else { return }
            self.running = next
            self.changing = false
            self.drive()
        }
    }
}
