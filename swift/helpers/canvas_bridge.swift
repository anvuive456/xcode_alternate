// AppKit side of the iOS canvas host. The host is a Mac Catalyst process, so
// it cannot import AppKit; it loads this macOS library instead. UIKit creates
// one NSWindow per scene, and this library turns each into a borderless panel
// over its rectangle of the IDE window (see overlay.swift).

import AppKit

@MainActor private let overlay = OverlayController()
/// Window numbers of scene windows that already belong to a slot.
@MainActor private var adopted: Set<Int> = []

@MainActor private func sceneWindows() -> [NSWindow] {
    NSApp.windows.filter { NSStringFromClass(type(of: $0)).contains("UINSWindow") }
}

/// A scene window shows at a default size before it belongs to a slot.
@MainActor private func hideUnadopted() {
    for window in sceneWindows() where !adopted.contains(window.windowNumber) {
        if window.alphaValue != 0 { window.alphaValue = 0 }
        if !window.ignoresMouseEvents { window.ignoresMouseEvents = true }
    }
}

/// A borderless NSWindow refuses to become key, and AppKit spends the first
/// click on a window that is not key on making it key. UIKit's window class
/// cannot be subclassed here, and changing a window's class afterwards breaks
/// the key-value observers UIKit already put on it, so the class itself gets
/// both overrides. Every window of that class in this process is a preview.
@MainActor private var interactiveClasses: Set<ObjectIdentifier> = []

@MainActor private func makeInteractive(_ window: NSWindow) {
    if let content = window.contentView { acceptFirstMouse(in: content) }
    let base: AnyClass = type(of: window)
    guard interactiveClasses.insert(ObjectIdentifier(base)).inserted else { return }
    let canBecomeKey: @convention(block) (AnyObject) -> Bool = { _ in true }
    class_replaceMethod(
        base, #selector(getter: NSWindow.canBecomeKey),
        imp_implementationWithBlock(canBecomeKey), "c@:")
    let sendEvent = #selector(NSWindow.sendEvent(_:))
    guard let original = class_getMethodImplementation(base, sendEvent) else { return }
    typealias Send = @convention(c) (AnyObject, Selector, NSEvent) -> Void
    let forward = unsafeBitCast(original, to: Send.self)
    let block: @convention(block) (NSWindow, NSEvent) -> Void = { window, event in
        if event.type == .leftMouseDown, !window.isKeyWindow {
            window.makeKey()
        }
        forward(window, sendEvent, event)
    }
    class_replaceMethod(base, sendEvent, imp_implementationWithBlock(block), "v@:@")
}

/// The click that brings this process to the front should also reach the
/// preview, as it does for a panel. AppKit asks the clicked view.
@MainActor private func acceptFirstMouse(in view: NSView) {
    let base: AnyClass = type(of: view)
    if !NSStringFromClass(base).hasPrefix("NS"),
        interactiveClasses.insert(ObjectIdentifier(base)).inserted
    {
        let accepts: @convention(block) (AnyObject, NSEvent?) -> Bool = { _, _ in true }
        class_replaceMethod(
            base, #selector(NSView.acceptsFirstMouse(for:)),
            imp_implementationWithBlock(accepts), "c@:@")
    }
    for child in view.subviews { acceptFirstMouse(in: child) }
}

/// Starts following the IDE window. `onReveal` runs after a slot's window was
/// drawn and made visible.
@_cdecl("alternate_bridge_start")
public func alternateBridgeStart(_ onReveal: @convention(c) (Int) -> Void) {
    MainActor.assumeIsolated {
        overlay.onReveal = { onReveal($0) }
        // UIKit lays out after the window was resized, a little later than AppKit.
        overlay.revealDelay = 0.08
        overlay.start()
        NotificationCenter.default.addObserver(
            forName: NSApplication.didUpdateNotification, object: nil, queue: .main
        ) { _ in
            MainActor.assumeIsolated { hideUnadopted() }
        }
        hideUnadopted()
    }
}

/// Makes the scene window titled `title` the panel of `slot`. Returns false
/// while UIKit has not created that window yet.
@_cdecl("alternate_bridge_adopt")
public func alternateBridgeAdopt(_ slot: Int, _ title: UnsafePointer<CChar>) -> Bool {
    MainActor.assumeIsolated {
        let title = String(cString: title)
        guard let window = sceneWindows().first(where: { $0.title == title }) else {
            hideUnadopted()
            return false
        }
        adopted.insert(window.windowNumber)
        makeInteractive(window)
        window.contentMinSize = NSSize(width: 1, height: 1)
        window.minSize = NSSize(width: 1, height: 1)
        overlay.adopt(slot, window: window)
        return true
    }
}

/// Positions `slot` over a rectangle of IDE window `ideWindow`, given in the
/// window's coordinates with a top-left origin.
@_cdecl("alternate_bridge_place")
public func alternateBridgePlace(
    _ slot: Int, _ ideWindow: UInt32, _ x: Double, _ y: Double, _ width: Double, _ height: Double
) {
    MainActor.assumeIsolated {
        overlay.place(slot, window: ideWindow, rect: CGRect(x: x, y: y, width: width, height: height))
    }
}

@_cdecl("alternate_bridge_hide")
public func alternateBridgeHide(_ slot: Int) {
    MainActor.assumeIsolated { overlay.hide(slot) }
}

/// Selectable mode: the label of the accessibility element under the pointer.
/// `frame` receives the element's rectangle as fractions of its window, with a
/// top-left origin. Returns false when nothing with a label is there.
@_cdecl("alternate_bridge_label_under_pointer")
public func alternateBridgeLabelUnderPointer(
    _ label: UnsafeMutablePointer<CChar>, _ capacity: Int, _ frame: UnsafeMutablePointer<Double>
) -> Bool {
    MainActor.assumeIsolated {
        let point = NSEvent.mouseLocation
        guard
            let window = overlay.panels.values.first(where: { $0.isVisible && $0.frame.contains(point) })
        else { return false }
        var element = window.accessibilityHitTest(point) as? NSAccessibilityProtocol
        for _ in 0..<6 {
            // The window itself answers with its title, which is not a view.
            guard let current = element, !(current is NSWindow) else { break }
            let candidates = [
                current.accessibilityLabel(),
                current.accessibilityTitle(),
                current.accessibilityValue() as? String,
            ]
            let text = candidates.compactMap { $0 }
                .first { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
            if let text {
                _ = text.withCString { strlcpy(label, $0, capacity) }
                let rect = current.accessibilityFrame()
                let bounds = window.frame
                frame[0] = (rect.minX - bounds.minX) / bounds.width
                frame[1] = (bounds.maxY - rect.maxY) / bounds.height
                frame[2] = rect.width / bounds.width
                frame[3] = rect.height / bounds.height
                return true
            }
            element = current.accessibilityParent() as? NSAccessibilityProtocol
        }
        return false
    }
}
