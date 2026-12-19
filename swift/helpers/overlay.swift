// Shared by Alternate Xcode's helper processes: the JSON line protocol and
// borderless panels that sit over a rectangle of the IDE window.

import AppKit
import Foundation

/// Events go to the original stdout; anything else printed goes to stderr.
nonisolated(unsafe) private var eventOutput: FileHandle?

func setUpEventOutput() {
    eventOutput = FileHandle(fileDescriptor: dup(STDOUT_FILENO), closeOnDealloc: true)
    dup2(STDERR_FILENO, STDOUT_FILENO)
    setvbuf(stdout, nil, _IOLBF, 0)
}

func send(_ event: [String: Any]) {
    guard var data = try? JSONSerialization.data(withJSONObject: event) else { return }
    data.append(0x0A)
    eventOutput?.write(data)
}

final class PreviewPanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override var canBecomeMain: Bool { false }

    // AppKit spends the first click on a panel that is not key on making it
    // key. Become key first so that click reaches the preview too.
    override func sendEvent(_ event: NSEvent) {
        if event.type == .leftMouseDown, !isKeyWindow {
            makeKey()
        }
        super.sendEvent(event)
    }
}

/// Keeps one panel per slot over its rectangle of the IDE window: follows
/// moves, hides with the IDE window, floats while the IDE is the active app and
/// reveals a new panel only after its first frame is drawn.
@MainActor
final class OverlayController {
    var ideWindow: CGWindowID = 0
    private(set) var panels: [Int: PreviewPanel] = [:]
    /// Rectangles in IDE window coordinates (top-left origin, points).
    private var rects: [Int: CGRect] = [:]
    private var revealed: Set<Int> = []
    private var ideFrame: CGRect?
    private var ideVisible = true
    private var ideActive = false
    private var tick = 0

    /// Called after a panel was revealed.
    var onReveal: ((Int) -> Void)?

    /// Returns the panel for `slot`, creating it with `content` as its content view.
    func panel(_ slot: Int, content: () -> NSView) -> PreviewPanel {
        if let panel = panels[slot] { return panel }
        let panel = PreviewPanel(
            contentRect: NSRect(x: 0, y: 0, width: 10, height: 10),
            styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
        panel.hasShadow = false
        // Transparent so rounded screen corners show the IDE's device frame.
        panel.isOpaque = false
        panel.backgroundColor = .clear
        panel.hidesOnDeactivate = false
        panel.isReleasedWhenClosed = false
        panel.becomesKeyOnlyIfNeeded = false
        panel.acceptsMouseMovedEvents = true
        panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .ignoresCycle, .transient]
        panel.contentView = content()
        panel.level = ideActive ? .floating : .normal
        // Invisible until drawn, so a replacement never flashes empty.
        panel.alphaValue = 0
        panels[slot] = panel
        return panel
    }

    /// Positions `slot` over `rect` of IDE window `window`.
    func place(_ slot: Int, window: CGWindowID, rect: CGRect) {
        ideWindow = window
        let isNew = rects[slot] == nil
        rects[slot] = rect
        refreshIDEFrame()
        updateLevel()
        layout(slot, order: isNew)
    }

    func hide(_ slot: Int) {
        rects[slot] = nil
        panels[slot]?.orderOut(nil)
        revealed.remove(slot)
    }

    /// Drops every panel; placed slots get new panels on the next layout.
    func removePanels() {
        for (_, panel) in panels { panel.orderOut(nil) }
        panels = [:]
        revealed = []
    }

    var placedSlots: [Int] { Array(rects.keys) }

    private func refreshIDEFrame() {
        guard ideWindow != 0,
            let list = CGWindowListCopyWindowInfo([.optionIncludingWindow], ideWindow)
                as? [[String: Any]],
            let info = list.first,
            let boundsInfo = info[kCGWindowBounds as String] as? NSDictionary,
            let bounds = CGRect(dictionaryRepresentation: boundsInfo)
        else {
            ideFrame = nil
            return
        }
        ideFrame = bounds
        ideVisible = (info[kCGWindowIsOnscreen as String] as? Bool) ?? false
    }

    func layout(_ slot: Int, order: Bool) {
        guard let rect = rects[slot], let ide = ideFrame, let panel = panels[slot] else { return }
        guard ideVisible else {
            panel.orderOut(nil)
            return
        }
        let primaryHeight = NSScreen.screens.first?.frame.height ?? 0
        let top = ide.minY + rect.minY
        let frame = NSRect(
            x: ide.minX + rect.minX, y: primaryHeight - top - rect.height,
            width: rect.width, height: rect.height)
        if panel.frame.size != frame.size {
            panel.setFrame(frame, display: false)
        } else if panel.frame.origin != frame.origin {
            // Moving with the IDE window: no relayout, just a new origin.
            panel.setFrameOrigin(frame.origin)
        }
        if order || !panel.isVisible {
            if ideActive {
                panel.orderFrontRegardless()
            } else {
                panel.order(.above, relativeTo: Int(ideWindow))
            }
        }
        if !revealed.contains(slot) {
            revealed.insert(slot)
            reveal(slot, panel)
        }
    }

    private func reveal(_ slot: Int, _ panel: PreviewPanel) {
        panel.contentView?.layoutSubtreeIfNeeded()
        panel.displayIfNeeded()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.03) {
            MainActor.assumeIsolated {
                guard self.panels[slot] === panel else { return }
                panel.displayIfNeeded()
                CATransaction.flush()
                panel.alphaValue = 1
                self.onReveal?(slot)
            }
        }
    }

    /// Floats panels while the IDE is the active app; otherwise keeps them
    /// directly above the IDE window so other apps can cover both.
    func updateLevel() {
        let front = NSWorkspace.shared.frontmostApplication?.processIdentifier
        let active = front == getppid() || front == getpid()
        guard active != ideActive else { return }
        ideActive = active
        for (_, panel) in panels {
            panel.level = active ? .floating : .normal
            if panel.isVisible && !active {
                panel.order(.above, relativeTo: Int(ideWindow))
            }
        }
    }

    /// Follows IDE window moves, minimizing and stacking changes.
    func poll() {
        let before = (ideFrame, ideVisible)
        refreshIDEFrame()
        updateLevel()
        tick += 1
        var reorder = before.1 != ideVisible
        if !reorder, !ideActive, tick % 4 == 0,
            let first = panels.values.first(where: { $0.isVisible })
        {
            // Restack when the IDE window was brought in front of the panels.
            let above = CGWindowListCopyWindowInfo(
                [.optionOnScreenAboveWindow], CGWindowID(first.windowNumber))
                as? [[String: Any]] ?? []
            reorder = above.contains { ($0[kCGWindowNumber as String] as? UInt32) == ideWindow }
        }
        if reorder || before.0 != ideFrame {
            for slot in rects.keys { layout(slot, order: reorder) }
        }
    }

    /// Starts following the IDE window: polls at the display refresh rate, also
    /// during event tracking, and reacts to app activation.
    func start() {
        let rate = Double(max(NSScreen.screens.map(\.maximumFramesPerSecond).max() ?? 60, 60))
        let timer = Timer(timeInterval: 1.0 / rate, repeats: true) { _ in
            MainActor.assumeIsolated { self.poll() }
        }
        RunLoop.main.add(timer, forMode: .common)
        NSWorkspace.shared.notificationCenter.addObserver(
            forName: NSWorkspace.didActivateApplicationNotification, object: nil, queue: .main
        ) { _ in
            MainActor.assumeIsolated { self.updateLevel() }
        }
    }
}

/// Reads JSON line commands from stdin on a background thread and delivers
/// them on the main thread. Exits when the IDE closes the pipe.
func readCommands(_ handle: @escaping @MainActor ([String: Any]) -> Void) {
    let reader = Thread {
        while let line = readLine(strippingNewline: true) {
            guard let data = line.data(using: .utf8),
                let message = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            else { continue }
            DispatchQueue.main.async { MainActor.assumeIsolated { handle(message) } }
        }
        exit(0)
    }
    reader.start()
}
