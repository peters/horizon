import CoreGraphics
import Foundation

struct Geometry {
    let bounds: CGRect
    let width: Int
    let height: Int

    init?(bounds: CGRect, scale: CGFloat, video: Bool = false) {
        let w = bounds.width * scale
        let h = bounds.height * scale
        guard bounds.width >= 1, bounds.height >= 1, w.isFinite, h.isFinite,
              w >= 1, h >= 1 else { return nil }
        let maxWidth = video ? 1920 : 3840
        let maxHeight = video ? 1080 : 2160
        let ratio = min(1, CGFloat(maxWidth) / w, CGFloat(maxHeight) / h)
        let step = video ? 2 : 1
        self.bounds = bounds
        self.width = max(1, min(maxWidth, Int(w * ratio)) / step * step)
        self.height = max(1, min(maxHeight, Int(h * ratio)) / step * step)
    }

    func point(_ x: UInt16, _ y: UInt16) -> CGPoint? {
        guard Int(x) < width, Int(y) < height else { return nil }
        return CGPoint(x: bounds.minX + CGFloat(x) * bounds.width / CGFloat(width),
                       y: bounds.minY + CGFloat(y) * bounds.height / CGFloat(height))
    }
}

enum Action: Equatable {
    case move(CGPoint, UInt8)
    case button(CGPoint, UInt8, Bool)
    case scroll(CGPoint, Int32, Int32)
    case key(CGKeyCode, Bool)
    case text(String)
}

final class Controls {
    private let geometry: Geometry
    private let send: (Action, CGEventFlags) -> Void
    private var buttons: UInt8 = 0
    private var wheel: UInt8 = 0
    private var point = CGPoint.zero
    private var keys: [CGKeyCode] = []

    init(geometry: Geometry, send: @escaping (Action, CGEventFlags) -> Void) {
        self.geometry = geometry
        self.send = send
    }

    private static let modifierFlags: [CGKeyCode: CGEventFlags] = [
        54: .maskCommand, 55: .maskCommand, 56: .maskShift, 60: .maskShift,
        58: .maskAlternate, 61: .maskAlternate, 59: .maskControl, 62: .maskControl,
    ]

    private var flags: CGEventFlags {
        keys.reduce(into: CGEventFlags()) { flags, key in
            if let flag = Self.modifierFlags[key] { flags.insert(flag) }
        }
    }

    private func changeKey(_ key: CGKeyCode, down: Bool) {
        if down {
            if !keys.contains(key) { keys.append(key) }
        } else {
            guard let index = keys.firstIndex(of: key) else { return }
            keys.remove(at: index)
        }
        send(.key(key, down), flags)
    }

    func apply(_ command: Command) {
        switch command {
        case .pointer(let x, let y, let mask):
            guard let target = geometry.point(x, y) else { return release() }
            if point != target || buttons == (mask & 7) {
                send(.move(target, buttons), flags)
            }
            point = target
            changeButtons(mask & 7)
            let pressed = mask & ~wheel
            wheel = mask & 120
            let dx = Int32(pressed & 32 != 0 ? 1 : 0) - Int32(pressed & 64 != 0 ? 1 : 0)
            let dy = Int32(pressed & 8 != 0 ? 1 : 0) - Int32(pressed & 16 != 0 ? 1 : 0)
            if dx != 0 || dy != 0 { send(.scroll(point, dx, dy), flags) }
        case .scroll(let x, let y, let dx, let dy):
            guard let target = geometry.point(x, y) else { return }
            send(.scroll(target, dx, dy), flags)
        case .key(let symbol, let down):
            if down && flags.isEmpty && (65...90).contains(symbol), let scalar = printable(symbol) {
                type(String(scalar))
            } else if let key = physicalKey(symbol) {
                changeKey(key, down: down)
            } else if down, let scalar = printable(symbol) {
                type(String(scalar))
            }
        case .text(let text):
            type(text)
        default:
            break
        }
    }

    private func type(_ text: String) {
        // The viewer already composed this text. Suspend only its modifiers so
        // text, Return and Tab cannot become shortcuts. Physical keys stay down.
        let modifiers = keys.filter { Self.modifierFlags[$0] != nil }
        for key in modifiers.reversed() { changeKey(key, down: false) }
        defer {
            for key in modifiers { changeKey(key, down: true) }
        }

        var run = ""
        for scalar in text.replacingOccurrences(of: "\r\n", with: "\n").unicodeScalars {
            if scalar == "\t" || scalar == "\n" || scalar == "\r" {
                if !run.isEmpty { send(.text(run), []) }
                run.removeAll(keepingCapacity: true)
                let key: CGKeyCode = scalar == "\t" ? 48 : 36
                send(.key(key, true), [])
                send(.key(key, false), [])
            } else {
                run.unicodeScalars.append(scalar)
            }
        }
        if !run.isEmpty { send(.text(run), []) }
    }

    private func changeButtons(_ new: UInt8) {
        for bit: UInt8 in [1, 2, 4] where (buttons ^ new) & bit != 0 {
            send(.button(point, bit, new & bit != 0), flags)
        }
        buttons = new
    }

    func release() {
        wheel = 0
        changeButtons(0)
        while let key = keys.popLast() { send(.key(key, false), flags) }
    }
}

// Quartz virtual key codes follow the physical ANSI layout. The text command
// carries composed Unicode separately from shortcuts and physical key releases.
private let keyCodes: [UInt32: CGKeyCode] = {
    var table: [UInt32: CGKeyCode] = [
        0xff08: 51, 0xff09: 48, 0xff0d: 36, 0xff1b: 53, 0xffff: 117,
        0xff50: 115, 0xff51: 123, 0xff52: 126, 0xff53: 124, 0xff54: 125,
        0xff55: 116, 0xff56: 121, 0xff57: 119, 0xff63: 114,
        0xffe1: 56, 0xffe2: 60, 0xffe3: 59, 0xffe4: 62,
        0xffe7: 55, 0xffe8: 54, 0xffe9: 58, 0xffea: 61,
        0xffeb: 55, 0xffec: 54,
    ]
    let functionKeys: [CGKeyCode] = [122, 120, 99, 118, 96, 97, 98, 100, 101, 109, 103, 111]
    for (index, key) in functionKeys.enumerated() { table[0xffbe + UInt32(index)] = key }
    let rows = [
        (0, "asdfhgzxcv"), (11, "bqweryt"), (18, "123465=97-80]ou[ip"),
        (37, "lj'k;\\,/nm."), (49, " \u{60}"),
    ]
    for (start, row) in rows {
        for (index, byte) in row.utf8.enumerated() {
            table[UInt32(byte)] = CGKeyCode(start + index)
        }
    }
    return table
}()

private func physicalKey(_ symbol: UInt32) -> CGKeyCode? {
    keyCodes[(65...90).contains(symbol) ? symbol + 32 : symbol]
}

private func printable(_ symbol: UInt32) -> Unicode.Scalar? {
    let code = symbol >> 24 == 1 ? symbol & 0x00ff_ffff : symbol
    guard code >= 32, !(127...159).contains(code), symbol <= 255 || symbol >> 24 == 1 else { return nil }
    return Unicode.Scalar(code)
}
