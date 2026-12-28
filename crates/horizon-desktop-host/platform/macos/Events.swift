import CoreGraphics
import Foundation

final class Events {
    private var lastButton: UInt8 = 0
    private var lastPoint = CGPoint.zero
    private var lastTime: TimeInterval = 0
    private var clicks: Int64 = 0

    func send(_ action: Action, flags: CGEventFlags) {
        let event: CGEvent?
        switch action {
        case .move(let point, let mask):
            let (type, button): (CGEventType, CGMouseButton)
            if mask & 1 != 0 { (type, button) = (.leftMouseDragged, .left) }
            else if mask & 4 != 0 { (type, button) = (.rightMouseDragged, .right) }
            else if mask & 2 != 0 { (type, button) = (.otherMouseDragged, .center) }
            else { (type, button) = (.mouseMoved, .left) }
            event = CGEvent(mouseEventSource: nil, mouseType: type,
                            mouseCursorPosition: point, mouseButton: button)
        case .button(let point, let bit, let down):
            let (type, button): (CGEventType, CGMouseButton)
            switch bit {
            case 1: (type, button) = (down ? .leftMouseDown : .leftMouseUp, .left)
            case 4: (type, button) = (down ? .rightMouseDown : .rightMouseUp, .right)
            default: (type, button) = (down ? .otherMouseDown : .otherMouseUp, .center)
            }
            event = CGEvent(mouseEventSource: nil, mouseType: type,
                            mouseCursorPosition: point, mouseButton: button)
            if down {
                let now = ProcessInfo.processInfo.systemUptime
                let repeated = bit == lastButton && point == lastPoint && now - lastTime < 0.45
                clicks = repeated ? clicks + 1 : 1
                lastButton = bit
                lastPoint = point
                lastTime = now
            }
            event?.setIntegerValueField(.mouseEventClickState, value: clicks)
        case .scroll(let point, let dx, let dy):
            event = CGEvent(scrollWheelEvent2Source: nil, units: .line, wheelCount: 2,
                            wheel1: dy, wheel2: dx, wheel3: 0)
            event?.location = point
        case .key(let key, let down):
            event = CGEvent(keyboardEventSource: nil, virtualKey: key, keyDown: down)
            if (54...62).contains(key) { event?.type = .flagsChanged }
        case .text(let text):
            // Keep each Unicode event short and never split a surrogate pair.
            var units: [UInt16] = []
            for scalar in text.unicodeScalars {
                if units.count + scalar.utf16.count > 20 {
                    type(units)
                    units.removeAll(keepingCapacity: true)
                }
                units.append(contentsOf: scalar.utf16)
            }
            type(units)
            return
        }
        event?.flags = flags
        event?.post(tap: .cghidEventTap)
    }

    private func type(_ units: [UInt16]) {
        for down in [true, false] {
            let event = CGEvent(keyboardEventSource: nil, virtualKey: 0, keyDown: down)
            event?.flags = []
            event?.keyboardSetUnicodeString(stringLength: units.count, unicodeString: units)
            event?.post(tap: .cghidEventTap)
        }
    }
}
