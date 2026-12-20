// Shows an iOS Simulator screen inside Alternate Xcode's canvas.
//
// Usage: AlternateSimBridge <device UDID> <developer dir>
//
// Streams the booted device's framebuffer IOSurface into a panel over the
// canvas and forwards mouse, trackpad and keyboard input to the device through
// SimulatorKit's HID client, so Simulator.app does not need to be open. Uses
// private CoreSimulator and SimulatorKit interfaces, like Xcode's own canvas.

import AppKit
import Foundation
import IOSurface

typealias MouseMessage = @convention(c) (
    UnsafeMutablePointer<CGPoint>, UnsafeMutablePointer<CGPoint>?, UInt32, UInt, UInt, Double, Double
) -> UnsafeMutableRawPointer?
typealias KeyEventMessage = @convention(c) (NSEvent) -> UnsafeMutableRawPointer?
typealias KeyMessage = @convention(c) (UInt32, UInt32) -> UnsafeMutableRawPointer?
typealias InitWithDevice = @convention(c) (
    AnyObject, Selector, AnyObject, UnsafeMutablePointer<NSError?>?
) -> AnyObject?
typealias SendMessage = @convention(c) (
    AnyObject, Selector, UnsafeMutableRawPointer, Bool, DispatchQueue?,
    (@convention(block) (NSError?) -> Void)?
) -> Void
typealias RegisterScreen = @convention(c) (
    AnyObject, Selector, NSUUID, DispatchQueue,
    @escaping @convention(block) () -> Void,
    @escaping @convention(block) (IOSurface?, IOSurface?) -> Void,
    @escaping @convention(block) (AnyObject?) -> Void
) -> Void

/// Touch screen target used by SimulatorKit for digitizer events.
let touchTarget: UInt32 = 0x32

struct BridgeError: Error, CustomStringConvertible {
    let description: String
}

func call(_ object: AnyObject, _ selector: String) -> AnyObject? {
    object.perform(NSSelectorFromString(selector))?.takeUnretainedValue()
}

@MainActor
final class Device {
    let device: AnyObject
    private(set) var display: AnyObject
    let hid: AnyObject
    let sendImp: SendMessage
    let mouse: MouseMessage
    let keyEvent: KeyEventMessage
    let key: KeyMessage
    /// Screen size in points; touches are expressed in these units.
    var points: CGSize
    let scale: Double
    var surface: IOSurface?

    init(udid: String, developerDir: String) throws {
        guard dlopen("/Library/Developer/PrivateFrameworks/CoreSimulator.framework/CoreSimulator", RTLD_NOW) != nil,
            let kit = dlopen(developerDir + "/Library/PrivateFrameworks/SimulatorKit.framework/SimulatorKit", RTLD_NOW)
        else { throw BridgeError(description: "Could not load CoreSimulator or SimulatorKit") }
        func symbol<T>(_ name: String) throws -> T {
            guard let pointer = dlsym(kit, name) else {
                throw BridgeError(description: "SimulatorKit has no \(name)")
            }
            return unsafeBitCast(pointer, to: T.self)
        }
        mouse = try symbol("IndigoHIDMessageForMouseNSEvent")
        keyEvent = try symbol("IndigoHIDMessageForKeyboardNSEvent")
        key = try symbol("IndigoHIDMessageForKeyboardArbitrary")

        guard let contextClass = NSClassFromString("SimServiceContext") as AnyObject?,
            let context = contextClass.perform(
                NSSelectorFromString("sharedServiceContextForDeveloperDir:error:"), with: developerDir, with: nil
            )?.takeUnretainedValue(),
            let set = context.perform(NSSelectorFromString("defaultDeviceSetWithError:"), with: nil)?
                .takeUnretainedValue(),
            let uuid = NSUUID(uuidString: udid),
            let device = (set.value(forKey: "devicesByUDID") as? NSDictionary)?[uuid] as AnyObject?
        else { throw BridgeError(description: "Simulator \(udid) was not found") }
        self.device = device

        guard let (display, surface) = Device.findDisplay(device) else {
            throw BridgeError(description: "The simulator screen is not available yet; is it booted?")
        }
        self.display = display
        self.surface = surface
        let deviceScale = (call(device, "deviceType")?.value(forKey: "mainScreenScale") as? NSNumber)?
            .doubleValue ?? 3
        scale = deviceScale > 0 ? deviceScale : 3
        points = CGSize(width: Double(surface.width) / scale, height: Double(surface.height) / scale)

        guard let hidClass = NSClassFromString("_TtC12SimulatorKit24SimDeviceLegacyHIDClient") as? NSObject.Type,
            let allocated = hidClass.perform(NSSelectorFromString("alloc"))?.takeUnretainedValue()
        else { throw BridgeError(description: "SimulatorKit has no HID client") }
        let initSelector = NSSelectorFromString("initWithDevice:error:")
        let initialize = unsafeBitCast(allocated.method(for: initSelector), to: InitWithDevice.self)
        var error: NSError?
        guard let hid = initialize(allocated, initSelector, device, &error) else {
            throw BridgeError(description: "Could not connect input: \(error?.localizedDescription ?? "unknown")")
        }
        self.hid = hid
        let sendSelector = NSSelectorFromString("sendWithMessage:freeWhenDone:completionQueue:completion:")
        sendImp = unsafeBitCast(hid.method(for: sendSelector), to: SendMessage.self)
    }

    private let sendQueue = DispatchQueue(label: "AlternateSimBridge.hid")

    func send(message: UnsafeMutableRawPointer?) {
        guard let message else { return }
        let selector = NSSelectorFromString("sendWithMessage:freeWhenDone:completionQueue:completion:")
        sendImp(hid, selector, message, true, sendQueue, nil)
    }

    func touch(_ type: NSEvent.EventType, at point: CGPoint) {
        var location = point
        send(message: mouse(&location, nil, touchTarget, type.rawValue, 0, points.width, points.height))
    }

    /// Calls `frame` for every new frame and `surfaces` when the framebuffer is replaced.
    /// The display port that currently has a framebuffer. CoreSimulator can
    /// replace display descriptors (for example when apps are installed), and
    /// the port order is not fixed.
    static func findDisplay(_ device: AnyObject) -> (AnyObject, IOSurface)? {
        guard let io = call(device, "io"), let ports = io.value(forKey: "ioPorts") as? [AnyObject] else {
            return nil
        }
        for port in ports {
            guard let descriptor = call(port, "descriptor"),
                descriptor.responds(to: NSSelectorFromString("framebufferSurface")),
                let surface = call(descriptor, "framebufferSurface") as? IOSurface
            else { continue }
            return (descriptor, surface)
        }
        return nil
    }

    private var callbacks: (frame: () -> Void, surfaces: (IOSurface) -> Void)?

    /// Switches to a new display descriptor or framebuffer when the current
    /// one was replaced. Returns whether anything changed.
    func refreshDisplay() -> Bool {
        guard let (descriptor, surface) = Device.findDisplay(device) else { return false }
        let sameDisplay = descriptor === display
        let sameSurface = self.surface.map { IOSurfaceGetID($0) == IOSurfaceGetID(surface) } ?? false
        if sameDisplay && sameSurface { return false }
        if !sameDisplay {
            display = descriptor
            if let callbacks { register(frame: callbacks.frame, surfaces: callbacks.surfaces) }
        }
        if !sameSurface { callbacks?.surfaces(surface) }
        return true
    }

    func observe(frame: @escaping () -> Void, surfaces: @escaping (IOSurface) -> Void) {
        callbacks = (frame, surfaces)
        register(frame: frame, surfaces: surfaces)
    }

    private func register(frame: @escaping () -> Void, surfaces: @escaping (IOSurface) -> Void) {
        let selector = NSSelectorFromString(
            "registerScreenCallbacksWithUUID:callbackQueue:frameCallback:surfacesChangedCallback:propertiesChangedCallback:")
        guard display.responds(to: selector) else { return }
        let register = unsafeBitCast(display.method(for: selector), to: RegisterScreen.self)
        register(
            display, selector, NSUUID(), DispatchQueue.main,
            { frame() },
            { first, second in if let surface = first ?? second { surfaces(surface) } },
            { _ in })
    }
}

/// Displays the framebuffer and turns pointer and key events into device input.
@MainActor
final class ScreenView: NSView {
    let device: Device
    private var touching = false
    private var scrollPoint: CGPoint?
    private var modifiers: NSEvent.ModifierFlags = []

    init(device: Device) {
        self.device = device
        super.init(frame: .zero)
        wantsLayer = true
        layer?.contentsGravity = .resize
        layer?.masksToBounds = true
        layer?.cornerCurve = .continuous
        layer?.backgroundColor = NSColor.black.cgColor
        layer?.contents = device.surface
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }

    // AppKit redraws layer-backed views and would clear `contents`; show the
    // framebuffer whenever it updates the layer instead of drawing.
    override var wantsUpdateLayer: Bool { true }
    override func updateLayer() {
        layer?.contents = device.surface
    }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    func refresh() {
        guard let layer else { return }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        if layer.contents as AnyObject? !== device.surface {
            layer.contents = device.surface
        } else if layer.responds(to: NSSelectorFromString("setContentsChanged")) {
            // The IOSurface was redrawn in place; tell Core Animation.
            layer.perform(NSSelectorFromString("setContentsChanged"))
        } else {
            layer.contents = nil
            layer.contents = device.surface
        }
        CATransaction.commit()
    }

    func setCorner(_ radius: Double) {
        if layer?.cornerRadius != CGFloat(radius) { layer?.cornerRadius = CGFloat(radius) }
    }

    /// Converts a view location to device points.
    private func devicePoint(_ event: NSEvent) -> CGPoint {
        let local = convert(event.locationInWindow, from: nil)
        let x = min(max(local.x / max(bounds.width, 1), 0), 1) * device.points.width
        let y = min(max(local.y / max(bounds.height, 1), 0), 1) * device.points.height
        return CGPoint(x: x, y: y)
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeKey()
        window?.makeFirstResponder(self)
        touching = true
        device.touch(.leftMouseDown, at: devicePoint(event))
    }

    override func mouseDragged(with event: NSEvent) {
        guard touching else { return }
        device.touch(.leftMouseDragged, at: devicePoint(event))
    }

    override func mouseUp(with event: NSEvent) {
        guard touching else { return }
        touching = false
        device.touch(.leftMouseUp, at: devicePoint(event))
    }

    /// Two-finger scrolling becomes a touch drag, which is how iOS scrolls.
    override func scrollWheel(with event: NSEvent) {
        guard !touching else { return }
        let factor = event.hasPreciseScrollingDeltas ? 1.0 : 10.0
        let delta = CGPoint(x: event.scrollingDeltaX * factor, y: event.scrollingDeltaY * factor)
        if event.phase == .began || (event.phase == [] && event.momentumPhase == [] && scrollPoint == nil) {
            let start = devicePoint(event)
            scrollPoint = start
            device.touch(.leftMouseDown, at: start)
        }
        guard var point = scrollPoint else { return }
        if event.momentumPhase != [] && event.phase == [] {
            // Let iOS apply its own deceleration after the fingers lift.
            if event.momentumPhase == .began { finishScroll(at: point) }
            return
        }
        point.x = min(max(point.x + delta.x, 0), device.points.width)
        point.y = min(max(point.y + delta.y, 0), device.points.height)
        scrollPoint = point
        device.touch(.leftMouseDragged, at: point)
        if event.phase == .ended || event.phase == .cancelled
            || (event.phase == [] && event.momentumPhase == [])
        {
            finishScroll(at: point)
        }
    }

    private func finishScroll(at point: CGPoint) {
        device.touch(.leftMouseUp, at: point)
        scrollPoint = nil
    }

    override func keyDown(with event: NSEvent) { device.send(message: device.keyEvent(event)) }
    override func keyUp(with event: NSEvent) { device.send(message: device.keyEvent(event)) }

    override func flagsChanged(with event: NSEvent) {
        // HID usages for left shift, control, option and command.
        let keys: [(NSEvent.ModifierFlags, UInt32)] = [
            (.shift, 0xE1), (.control, 0xE0), (.option, 0xE2), (.command, 0xE3),
        ]
        let flags = event.modifierFlags.intersection([.shift, .control, .option, .command])
        for (flag, usage) in keys where flags.contains(flag) != modifiers.contains(flag) {
            device.send(message: device.key(usage, flags.contains(flag) ? 1 : 2))
        }
        modifiers = flags
    }

    // Swallow shortcuts so they reach the device instead of the menu bar.
    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard window?.firstResponder === self else { return false }
        keyDown(with: event)
        return true
    }
}

@MainActor
final class Bridge {
    let device: Device
    let overlay = OverlayController()
    var view: ScreenView?

    private var displayTimer: Timer?

    init(device: Device) {
        self.device = device
        overlay.onReveal = { _ in send(["event": "shown"]) }
        let timer = Timer(timeInterval: 0.5, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated {
                guard let self, self.device.refreshDisplay() else { return }
                self.view?.refresh()
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        displayTimer = timer
        device.observe(
            frame: { [weak self] in self?.view?.refresh() },
            surfaces: { [weak self] surface in
                guard let self else { return }
                self.device.surface = surface
                let size = CGSize(
                    width: Double(surface.width) / self.device.scale,
                    height: Double(surface.height) / self.device.scale)
                if size != self.device.points {
                    // Rotation swaps the framebuffer dimensions.
                    self.device.points = size
                    send(["event": "resized", "w": size.width, "h": size.height])
                }
                self.view?.refresh()
            })
    }

    func handle(_ message: [String: Any]) {
        let number = { (key: String) in (message[key] as? NSNumber)?.doubleValue ?? 0 }
        switch message["cmd"] as? String {
        case "show":
            let panel = overlay.panel(0) {
                let view = ScreenView(device: device)
                self.view = view
                return view
            }
            _ = panel
            view?.setCorner(number("corner"))
            overlay.place(
                0, window: CGWindowID(number("window")),
                rect: CGRect(x: number("x"), y: number("y"), width: number("w"), height: number("h")))
        case "hide":
            overlay.hide(0)
        case "quit":
            exit(0)
        default:
            break
        }
    }
}

setUpEventOutput()
let arguments = CommandLine.arguments
guard arguments.count > 2 else {
    FileHandle.standardError.write("usage: AlternateSimBridge <udid> <developer dir>\n".data(using: .utf8)!)
    exit(2)
}

let application = NSApplication.shared
application.setActivationPolicy(.accessory)

MainActor.assumeIsolated {
    let bridge: Bridge
    do {
        bridge = Bridge(device: try Device(udid: arguments[1], developerDir: arguments[2]))
    } catch {
        send(["event": "error", "message": "\(error)"])
        exit(1)
    }
    readCommands { bridge.handle($0) }
    bridge.overlay.start()
    send([
        "event": "ready", "w": bridge.device.points.width, "h": bridge.device.points.height,
        "scale": bridge.device.scale,
    ])
}
application.run()
