import AppKit

// Construction is separate from presentation, permission requests and capture.
@MainActor
enum SharingViews {
    static func consent(setup: Bool, control: Bool) -> NSAlert {
        let alert = NSAlert()
        if setup {
            let symbol = NSImage(systemSymbolName: "display", accessibilityDescription: "Main display")
            alert.icon = symbol?.withSymbolConfiguration(.init(paletteColors: [.systemBlue]))
            alert.messageText = "Allow paired devices to share your main display?"
            alert.informativeText = (control
                ? "Paired devices can see your main display and control this Mac."
                : "Paired devices can see everything on your main display.")
                + " They can connect again without a new picker while this Mac is unlocked."
        } else {
            alert.messageText = "Allow remote control of this Mac?"
            alert.informativeText = "A remote user can type and click in any active app. "
                + "Select one display to share next. Click Stop control in the menu bar to end sharing."
        }
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: setup ? "Continue" : "Allow control")
        alert.layout()
        alert.window.styleMask.remove(.closable)
        return alert
    }

    static func notice(in frame: NSRect, control: Bool) -> (NSPanel, NSButton) {
        let panel = NSPanel(contentRect: NSRect(x: frame.maxX - 368, y: frame.maxY - 122,
                                                 width: 352, height: 82),
                            styleMask: [.titled, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.title = "Horizon is sharing your main display"
        panel.level = .floating
        panel.hidesOnDeactivate = false
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]
        let label = NSTextField(labelWithString: control
            ? "A paired device can view and control this Mac."
            : "A paired device can see this display.")
        label.alignment = .center
        label.frame = NSRect(x: 8, y: 48, width: 336, height: 22)
        panel.contentView?.addSubview(label)
        let button = NSButton(title: "Stop sharing", target: nil, action: nil)
        button.frame = NSRect(x: 99, y: 8, width: 154, height: 32)
        panel.contentView?.addSubview(button)
        return (panel, button)
    }
}
