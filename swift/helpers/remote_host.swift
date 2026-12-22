// Out-of-process SwiftUI preview host for Alternate Xcode.
//
// Usage: AlternatePreviewHost <preview.dylib>
//
// Commands arrive as JSON lines on stdin; events leave on stdout (see
// overlay.swift). Each preview instance lives in a panel over the canvas, so a
// crash in preview code ends this process, not the IDE.

import AppKit
import Foundation

typealias Create = @convention(c) () -> UnsafeMutableRawPointer
typealias Show = @convention(c) (
    UnsafeMutableRawPointer, UnsafeMutableRawPointer, Double, Double, Double, Double,
    Double, Double, Bool, Bool
) -> Void
typealias Destroy = @convention(c) (UnsafeMutableRawPointer) -> Void
typealias Fitting = @convention(c) (
    Double, Double, Bool, UnsafeMutablePointer<Double>, UnsafeMutablePointer<Double>
) -> Void
typealias Chrome = @convention(c) (
    UnsafeMutableRawPointer, Double, Double, Double, Double, Double, Double, Double, Bool, Bool
) -> Void
typealias SelectCallback = @convention(c) (UnsafePointer<CChar>, UnsafeMutableRawPointer?) -> Void
typealias SelectMode = @convention(c) (
    UnsafeMutableRawPointer, Bool, SelectCallback?, UnsafeMutableRawPointer?
) -> Void

struct Placement: Equatable {
    var width = 0.0, height = 0.0
    var logicalWidth = 0.0, logicalHeight = 0.0
    var dark = false, rightToLeft = false
    /// corner, top, left, bottom, right, island width, island height
    var chrome: [Double] = [0, 0, 0, 0, 0, 0, 0]
    var statusBar = false, homeIndicator = false
}

// The host draws before OverlayController sizes the panel. Keep the origin
// at the top left even when its content view still has the initial 10pt frame.
final class PreviewSurface: NSView {
    override var isFlipped: Bool { true }
}

@MainActor
final class Host {
    let create: Create, show: Show, destroy: Destroy, fitting: Fitting, selectMode: SelectMode
    let chrome: Chrome
    let overlay = OverlayController()
    var views: [Int: UnsafeMutableRawPointer] = [:]
    var placements: [Int: Placement] = [:]
    var selecting = false

    init(library: String) throws {
        guard let handle = dlopen(library, RTLD_NOW | RTLD_LOCAL) else {
            throw NSError(domain: "AlternatePreviewHost", code: 1, userInfo: [
                NSLocalizedDescriptionKey: String(cString: dlerror()),
            ])
        }
        func symbol<T>(_ name: String) throws -> T {
            guard let pointer = dlsym(handle, name) else {
                throw NSError(domain: "AlternatePreviewHost", code: 2, userInfo: [
                    NSLocalizedDescriptionKey: "Missing \(name) in the preview library",
                ])
            }
            return unsafeBitCast(pointer, to: T.self)
        }
        create = try symbol("alternate_preview_create")
        show = try symbol("alternate_preview_show")
        destroy = try symbol("alternate_preview_destroy")
        fitting = try symbol("alternate_preview_fitting_size")
        selectMode = try symbol("alternate_preview_select_mode")
        chrome = try symbol("alternate_preview_chrome")
        overlay.onReveal = { slot in send(["event": "shown", "slot": slot]) }
    }

    func handle(_ message: [String: Any]) {
        let number = { (key: String) in (message[key] as? NSNumber)?.doubleValue ?? 0 }
        let flag = { (key: String) in (message[key] as? NSNumber)?.boolValue ?? false }
        switch message["cmd"] as? String {
        case "show":
            let slot = Int(number("slot"))
            let placement = Placement(
                width: number("w"), height: number("h"),
                logicalWidth: number("lw"), logicalHeight: number("lh"),
                dark: flag("dark"), rightToLeft: flag("rtl"),
                chrome: ["corner", "top", "left", "bottom", "right", "iw", "ih"].map(number),
                statusBar: flag("status"), homeIndicator: flag("home"))
            let changed = placements[slot] != placement || views[slot] == nil
            placements[slot] = placement
            let panel = overlay.panel(slot) { PreviewSurface() }
            if changed { draw(slot, in: panel) }
            overlay.place(
                slot, window: CGWindowID(number("window")),
                rect: CGRect(x: number("x"), y: number("y"), width: number("w"), height: number("h")))
        case "hide":
            let slot = Int(number("slot"))
            placements[slot] = nil
            overlay.hide(slot)
        case "reset":
            for (_, view) in views { destroy(view) }
            views = [:]
            overlay.removePanels()
            for slot in overlay.placedSlots {
                let panel = overlay.panel(slot) { PreviewSurface() }
                draw(slot, in: panel)
                overlay.layout(slot, order: true)
            }
        case "fit":
            var width = 0.0, height = 0.0
            fitting(number("mw"), number("mh"), flag("rtl"), &width, &height)
            send(["event": "fitted", "rtl": flag("rtl"), "w": width, "h": height])
        case "select":
            selecting = flag("enabled")
            for (_, view) in views { applySelectMode(view) }
        case "quit":
            exit(0)
        default:
            break
        }
    }

    /// Shows the slot's SwiftUI instance in `panel` with its current placement.
    func draw(_ slot: Int, in panel: PreviewPanel) {
        guard let placement = placements[slot], let content = panel.contentView else { return }
        let view: UnsafeMutableRawPointer
        if let existing = views[slot] {
            view = existing
        } else {
            view = create()
            applySelectMode(view)
            views[slot] = view
        }
        show(
            view, Unmanaged.passUnretained(content).toOpaque(), 0, 0,
            placement.width, placement.height, placement.logicalWidth,
            placement.logicalHeight, placement.dark, placement.rightToLeft)
        let c = placement.chrome
        chrome(view, c[0], c[1], c[2], c[3], c[4], c[5], c[6], placement.statusBar, placement.homeIndicator)
    }

    func applySelectMode(_ view: UnsafeMutableRawPointer) {
        selectMode(view, selecting, selecting ? { text, _ in
            send(["event": "selected", "text": String(cString: text)])
        } : nil, nil)
    }
}

setUpEventOutput()
let arguments = CommandLine.arguments
guard arguments.count > 1 else {
    FileHandle.standardError.write("usage: AlternatePreviewHost <preview.dylib>\n".data(using: .utf8)!)
    exit(2)
}

let application = NSApplication.shared
application.setActivationPolicy(.accessory)

MainActor.assumeIsolated {
    let host: Host
    do {
        host = try Host(library: arguments[1])
    } catch {
        send(["event": "error", "message": error.localizedDescription])
        exit(1)
    }
    readCommands { host.handle($0) }
    host.overlay.start()
    send(["event": "ready", "pid": Int(getpid())])
}
application.run()
