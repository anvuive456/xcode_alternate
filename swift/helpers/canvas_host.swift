// Out-of-process host that draws an iOS preview in the canvas without a
// simulator. It is a Mac Catalyst app, so the preview uses UIKit and looks
// like iOS while running as a Mac process.
//
// Usage: AlternateCanvasHost <preview.dylib>
//
// It speaks the same JSON line protocol as AlternatePreviewHost (see
// remote_host.swift and protocol.swift). Each slot is one UIKit scene; the
// AppKit library next to the executable (canvas_bridge.swift) keeps the
// scene's window over the canvas.

import Foundation
import UIKit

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
typealias LabelProvider = @convention(c) (
    UnsafeMutablePointer<CChar>, Int, UnsafeMutablePointer<Double>
) -> Bool
typealias SetLabelProvider = @convention(c) (LabelProvider?) -> Void

typealias BridgeStart = @convention(c) (@convention(c) (Int) -> Void) -> Void
typealias BridgeAdopt = @convention(c) (Int, UnsafePointer<CChar>) -> Bool
typealias BridgePlace = @convention(c) (Int, UInt32, Double, Double, Double, Double) -> Void
typealias BridgeHide = @convention(c) (Int) -> Void

struct Placement: Equatable {
    var logicalWidth = 0.0, logicalHeight = 0.0
    var dark = false, rightToLeft = false
    /// corner, top, left, bottom, right, island width, island height
    var chrome: [Double] = [0, 0, 0, 0, 0, 0, 0]
    var statusBar = false, homeIndicator = false
}

struct HostError: LocalizedError {
    let errorDescription: String?
}

/// A connected scene and the title its AppKit window is found by.
struct SceneWindow {
    let window: UIWindow
    let title: String
}

@MainActor
final class Host {
    static var shared: Host?

    let create: Create, show: Show, destroy: Destroy, fitting: Fitting, selectMode: SelectMode
    let chrome: Chrome
    let adopt: BridgeAdopt, place: BridgePlace, hideSlot: BridgeHide
    var views: [Int: UnsafeMutableRawPointer] = [:]
    var placements: [Int: Placement] = [:]
    /// Where each slot goes: IDE window number and rectangle in that window.
    var rects: [Int: (UInt32, CGRect)] = [:]
    var windows: [Int: SceneWindow] = [:]
    /// Scenes that are connected but belong to no slot yet.
    var spare: [SceneWindow] = []
    /// Slots that wait for a scene, in the order they were shown.
    var waiting: [Int] = []
    var requesting = false
    var selecting = false

    init(library: String, bridge: String) throws {
        func open(_ path: String) throws -> UnsafeMutableRawPointer {
            guard let handle = dlopen(path, RTLD_NOW | RTLD_LOCAL) else {
                throw HostError(errorDescription: String(cString: dlerror()))
            }
            return handle
        }
        func symbol<T>(_ handle: UnsafeMutableRawPointer, _ name: String) throws -> T {
            guard let pointer = dlsym(handle, name) else {
                throw HostError(errorDescription: "Missing \(name)")
            }
            return unsafeBitCast(pointer, to: T.self)
        }
        let bridge = try open(bridge)
        let start: BridgeStart = try symbol(bridge, "alternate_bridge_start")
        adopt = try symbol(bridge, "alternate_bridge_adopt")
        place = try symbol(bridge, "alternate_bridge_place")
        hideSlot = try symbol(bridge, "alternate_bridge_hide")
        let labels: LabelProvider = try symbol(bridge, "alternate_bridge_label_under_pointer")

        let preview = try open(library)
        create = try symbol(preview, "alternate_preview_create")
        show = try symbol(preview, "alternate_preview_show")
        destroy = try symbol(preview, "alternate_preview_destroy")
        fitting = try symbol(preview, "alternate_preview_fitting_size")
        selectMode = try symbol(preview, "alternate_preview_select_mode")
        chrome = try symbol(preview, "alternate_preview_chrome")
        let setLabelProvider: SetLabelProvider = try symbol(preview, "alternate_preview_set_label_provider")
        setLabelProvider(labels)
        start { slot in send(["event": "shown", "slot": slot]) }
    }

    func handle(_ message: [String: Any]) {
        let number = { (key: String) in (message[key] as? NSNumber)?.doubleValue ?? 0 }
        let flag = { (key: String) in (message[key] as? NSNumber)?.boolValue ?? false }
        switch message["cmd"] as? String {
        case "show":
            let slot = Int(number("slot"))
            let placement = Placement(
                logicalWidth: number("lw"), logicalHeight: number("lh"),
                dark: flag("dark"), rightToLeft: flag("rtl"),
                chrome: ["corner", "top", "left", "bottom", "right", "iw", "ih"].map(number),
                statusBar: flag("status"), homeIndicator: flag("home"))
            let changed = placements[slot] != placement || views[slot] == nil
            placements[slot] = placement
            rects[slot] = (
                UInt32(number("window")),
                CGRect(x: number("x"), y: number("y"), width: number("w"), height: number("h"))
            )
            if windows[slot] == nil {
                if !waiting.contains(slot) { waiting.append(slot) }
                assignScenes()
            } else {
                if changed { draw(slot) }
                position(slot)
            }
        case "hide":
            let slot = Int(number("slot"))
            placements[slot] = nil
            rects[slot] = nil
            waiting.removeAll { $0 == slot }
            hideSlot(slot)
        case "reset":
            for (_, view) in views { destroy(view) }
            views = [:]
            for slot in windows.keys { draw(slot) }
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

    /// A scene connected. Its AppKit window exists a moment later.
    func connected(_ scene: SceneWindow) {
        spare.append(scene)
        requesting = false
        assignScenes()
    }

    /// Gives waiting slots a scene, asking UIKit for one more when none is spare.
    func assignScenes() {
        while let slot = waiting.first, let scene = spare.popLast() {
            waiting.removeFirst()
            windows[slot] = scene
            attach(slot, attempt: 0)
        }
        if !waiting.isEmpty, !requesting {
            requesting = true
            UIApplication.shared.requestSceneSessionActivation(
                nil, userActivity: nil, options: nil
            ) { error in
                send(["event": "error", "message": error.localizedDescription])
            }
        }
    }

    private func attach(_ slot: Int, attempt: Int) {
        guard let scene = windows[slot] else { return }
        if scene.title.withCString({ adopt(slot, $0) }) {
            draw(slot)
            position(slot)
        } else if attempt < 400 {
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.005) {
                MainActor.assumeIsolated { self.attach(slot, attempt: attempt + 1) }
            }
        } else {
            send(["event": "error", "message": "The preview window did not appear."])
        }
    }

    private func position(_ slot: Int) {
        guard let (ideWindow, rect) = rects[slot] else { return }
        place(slot, ideWindow, rect.minX, rect.minY, rect.width, rect.height)
    }

    /// Shows the slot's SwiftUI instance in its scene with the current placement.
    func draw(_ slot: Int) {
        guard let placement = placements[slot],
            let parent = windows[slot]?.window.rootViewController
        else { return }
        let view: UnsafeMutableRawPointer
        if let existing = views[slot] {
            view = existing
        } else {
            view = create()
            applySelectMode(view)
            views[slot] = view
        }
        // The instance fills its scene; the bridge sizes the scene's window.
        show(
            view, Unmanaged.passUnretained(parent).toOpaque(), 0, 0, 0, 0,
            placement.logicalWidth, placement.logicalHeight, placement.dark, placement.rightToLeft)
        let c = placement.chrome
        chrome(view, c[0], c[1], c[2], c[3], c[4], c[5], c[6], placement.statusBar, placement.homeIndicator)
    }

    func applySelectMode(_ view: UnsafeMutableRawPointer) {
        selectMode(view, selecting, selecting ? { text, _ in
            send(["event": "selected", "text": String(cString: text)])
        } : nil, nil)
    }
}

final class SceneDelegate: NSObject, UIWindowSceneDelegate {
    var window: UIWindow?

    func scene(
        _ scene: UIScene, willConnectTo session: UISceneSession,
        options connectionOptions: UIScene.ConnectionOptions
    ) {
        guard let scene = scene as? UIWindowScene else { return }
        // AppKit shows the scene's title on its window, which is how the
        // bridge tells the windows of several scenes apart.
        let title = "AlternateCanvas-\(UUID().uuidString)"
        scene.title = title
        scene.sizeRestrictions?.minimumSize = CGSize(width: 1, height: 1)
        let window = UIWindow(windowScene: scene)
        window.backgroundColor = .clear
        let root = UIViewController()
        root.view.backgroundColor = .clear
        window.rootViewController = root
        window.makeKeyAndVisible()
        self.window = window
        Host.shared?.connected(SceneWindow(window: window, title: title))
    }
}

final class AppDelegate: NSObject, UIApplicationDelegate {
    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        let arguments = CommandLine.arguments
        let bridge = URL(fileURLWithPath: arguments[0]).resolvingSymlinksInPath()
            .deletingLastPathComponent().appendingPathComponent("libAlternateCanvasBridge.dylib")
        do {
            Host.shared = try Host(library: arguments[1], bridge: bridge.path)
        } catch {
            send(["event": "error", "message": error.localizedDescription])
            exit(1)
        }
        readCommands { Host.shared?.handle($0) }
        send(["event": "ready", "pid": Int(getpid())])
        return true
    }

    func application(
        _ application: UIApplication, configurationForConnecting session: UISceneSession,
        options: UIScene.ConnectionOptions
    ) -> UISceneConfiguration {
        let configuration = UISceneConfiguration(name: nil, sessionRole: session.role)
        configuration.delegateClass = SceneDelegate.self
        return configuration
    }
}

setUpEventOutput()
guard CommandLine.arguments.count > 1 else {
    FileHandle.standardError.write("usage: AlternateCanvasHost <preview.dylib>\n".data(using: .utf8)!)
    exit(2)
}
// Start with one empty scene instead of the windows of the previous run.
UserDefaults.standard.register(defaults: [
    "ApplePersistenceIgnoreState": true,
    "NSQuitAlwaysKeepsWindows": false,
])
UIApplicationMain(
    CommandLine.argc, CommandLine.unsafeArgv, nil, NSStringFromClass(AppDelegate.self))
