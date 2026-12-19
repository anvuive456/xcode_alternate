import AppKit
import SwiftUI

/// Environment overrides that can change without recreating the view, so
/// `@State` in the preview survives a Light/Dark or direction switch.
@MainActor
final class AlternatePreviewSettings: ObservableObject {
    @Published var rightToLeft = false
}

struct AlternatePreviewRoot: View {
    @ObservedObject var settings: AlternatePreviewSettings

    var body: some View {
        alternatePreviewContent()
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            .background(Color(nsColor: .windowBackgroundColor))
            .environment(\.layoutDirection, settings.rightToLeft ? .rightToLeft : .leftToRight)
    }
}

/// Device decorations drawn above the preview: Dynamic Island, status bar
/// and home indicator. Clicks pass through to the preview.
@MainActor
final class AlternatePreviewChrome: NSView {
    var island = NSSize.zero
    var statusBar = false
    var homeIndicator = false

    override var isFlipped: Bool { true }
    override func hitTest(_ point: NSPoint) -> NSView? { nil }
    override func viewDidChangeEffectiveAppearance() { needsDisplay = true }

    override func draw(_ dirtyRect: NSRect) {
        let dark = effectiveAppearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
        let foreground = dark ? NSColor.white : NSColor.black
        let landscape = bounds.width > bounds.height
        if island != .zero {
            let rect = landscape
                ? NSRect(x: 11, y: (bounds.height - island.width) / 2, width: island.height, height: island.width)
                : NSRect(x: (bounds.width - island.width) / 2, y: 11, width: island.width, height: island.height)
            NSColor.black.setFill()
            let radius = min(rect.width, rect.height) / 2
            NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius).fill()
        }
        if statusBar {
            let height = island == .zero ? 20.0 : 22.0
            let centerY = island == .zero ? 10.0 : 11 + island.height / 2
            let side = island == .zero ? bounds.width / 2 : (bounds.width - island.width) / 2
            let time = NSAttributedString(string: "9:41", attributes: [
                .font: NSFont.systemFont(ofSize: island == .zero ? 12 : 17, weight: .semibold),
                .foregroundColor: foreground,
            ])
            let timeSize = time.size()
            let timeX = island == .zero ? 6 : (side - timeSize.width) / 2
            time.draw(at: NSPoint(x: timeX, y: centerY - timeSize.height / 2))
            let symbols = ["cellularbars", "wifi", "battery.100percent"]
            let configuration = NSImage.SymbolConfiguration(pointSize: height * 0.6, weight: .semibold)
                .applying(.init(paletteColors: [foreground]))
            var images = symbols.compactMap {
                NSImage(systemSymbolName: $0, accessibilityDescription: nil)?
                    .withSymbolConfiguration(configuration)
            }
            if images.count != symbols.count { images = [] }
            let spacing = 5.0
            let total = images.reduce(0) { $0 + $1.size.width } + spacing * Double(max(images.count - 1, 0))
            var x = island == .zero
                ? bounds.width - total - 6
                : bounds.width - side + (side - total) / 2
            for image in images {
                image.draw(in: NSRect(
                    x: x, y: centerY - image.size.height / 2,
                    width: image.size.width, height: image.size.height))
                x += image.size.width + spacing
            }
        }
        if homeIndicator {
            let width = landscape ? 210.0 : 134.0
            let rect = NSRect(x: (bounds.width - width) / 2, y: bounds.height - 8 - 5, width: width, height: 5)
            foreground.withAlphaComponent(0.9).setFill()
            NSBezierPath(roundedRect: rect, xRadius: 2.5, yRadius: 2.5).fill()
        }
    }
}

/// Owns one interactive instance. Its bounds hold the preview's size in
/// points; a smaller frame scales the content down to fit the canvas.
@MainActor
final class AlternatePreviewContainer: NSView {
    let settings = AlternatePreviewSettings()
    private var hosting: NSHostingView<AlternatePreviewRoot>!
    private let chrome = AlternatePreviewChrome()

    init() {
        super.init(frame: .zero)
        hosting = NSHostingView(rootView: AlternatePreviewRoot(settings: settings))
        hosting.sizingOptions = []
        hosting.wantsLayer = true
        addSubview(hosting)
        addSubview(chrome)
        clipsToBounds = true
    }

    /// Screen shape and safe area of a device frame, in points.
    func setChrome(
        corner: Double, insets: NSEdgeInsets, island: NSSize, statusBar: Bool, homeIndicator: Bool
    ) {
        // Setting safe area insets relayouts SwiftUI even when unchanged.
        let current = hosting.additionalSafeAreaInsets
        let sameInsets = current.top == insets.top && current.left == insets.left
            && current.bottom == insets.bottom && current.right == insets.right
        if sameInsets, hosting.layer?.cornerRadius == CGFloat(corner), chrome.island == island,
            chrome.statusBar == statusBar, chrome.homeIndicator == homeIndicator
        {
            return
        }
        hosting.layer?.cornerRadius = corner
        hosting.layer?.cornerCurve = .continuous
        hosting.layer?.masksToBounds = corner > 0
        if !sameInsets { hosting.additionalSafeAreaInsets = insets }
        chrome.island = island
        chrome.statusBar = statusBar
        chrome.homeIndicator = homeIndicator
        chrome.isHidden = island == .zero && !statusBar && !homeIndicator
        chrome.needsDisplay = true
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override var isFlipped: Bool { true }

    // Selectable mode: clicks identify the view under the pointer through its
    // accessibility element instead of reaching the preview.
    var onSelect: ((String) -> Void)?

    override func hitTest(_ point: NSPoint) -> NSView? {
        guard onSelect != nil, let superview else { return super.hitTest(point) }
        return bounds.contains(convert(point, from: superview)) ? self : nil
    }

    override func mouseDown(with event: NSEvent) {
        guard let onSelect, let window else { return super.mouseDown(with: event) }
        let screenPoint = window.convertPoint(toScreen: event.locationInWindow)
        var element = hosting.accessibilityHitTest(screenPoint) as? NSAccessibilityProtocol
        for _ in 0..<4 {
            guard let current = element else { break }
            if let text = Self.text(of: current) {
                highlight(current.accessibilityFrame())
                onSelect(text)
                return
            }
            element = current.accessibilityParent() as? NSAccessibilityProtocol
        }
        onSelect("")
    }

    private static func text(of element: NSAccessibilityProtocol) -> String? {
        let candidates = [
            element.accessibilityLabel(),
            element.accessibilityTitle(),
            element.accessibilityValue() as? String,
        ]
        return candidates.compactMap { $0 }.first { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
    }

    private func highlight(_ screenFrame: NSRect) {
        guard let window, !screenFrame.isEmpty else { return }
        let rect = convert(window.convertFromScreen(screenFrame), from: nil)
        let marker = NSView(frame: rect.insetBy(dx: -2, dy: -2))
        marker.wantsLayer = true
        marker.layer?.borderColor = NSColor.systemBlue.cgColor
        marker.layer?.borderWidth = 2
        marker.layer?.cornerRadius = 3
        addSubview(marker)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.9) { marker.removeFromSuperview() }
    }

    func place(frame: NSRect, logical: NSSize) {
        if self.frame != frame { self.frame = frame }
        if bounds.size != logical { setBoundsSize(logical) }
        let content = NSRect(origin: .zero, size: logical)
        if hosting.frame != content { hosting.frame = content }
        if chrome.frame != content {
            chrome.frame = content
            chrome.needsDisplay = true
        }
    }
}

@_cdecl("alternate_preview_create")
@MainActor
public func alternatePreviewCreate() -> UnsafeMutableRawPointer {
    Unmanaged<NSView>.passRetained(AlternatePreviewContainer()).toOpaque()
}

@_cdecl("alternate_preview_show")
@MainActor
public func alternatePreviewShow(
    _ pointer: UnsafeMutableRawPointer, _ parentPointer: UnsafeMutableRawPointer,
    _ x: Double, _ y: Double, _ width: Double, _ height: Double,
    _ logicalWidth: Double, _ logicalHeight: Double, _ dark: Bool, _ rightToLeft: Bool
) {
    let view = Unmanaged<AlternatePreviewContainer>.fromOpaque(pointer).takeUnretainedValue()
    let parent = Unmanaged<NSView>.fromOpaque(parentPointer).takeUnretainedValue()
    let originY = parent.isFlipped ? y : parent.bounds.height - y - height
    view.place(
        frame: NSRect(x: x, y: originY, width: width, height: height),
        logical: NSSize(width: max(logicalWidth, 1), height: max(logicalHeight, 1)))
    let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    if view.appearance?.name != appearance?.name { view.appearance = appearance }
    if view.settings.rightToLeft != rightToLeft { view.settings.rightToLeft = rightToLeft }
    if view.superview !== parent {
        view.removeFromSuperview()
        parent.addSubview(view)
    }
}

/// The ideal size of the preview content within the given limits, measured on
/// a separate instance so the visible one keeps its state.
@_cdecl("alternate_preview_fitting_size")
@MainActor
public func alternatePreviewFittingSize(
    _ maxWidth: Double, _ maxHeight: Double, _ rightToLeft: Bool,
    _ width: UnsafeMutablePointer<Double>, _ height: UnsafeMutablePointer<Double>
) {
    let controller = NSHostingController(
        rootView: alternatePreviewContent()
            .environment(\.layoutDirection, rightToLeft ? .rightToLeft : .leftToRight))
    let size = controller.sizeThatFits(in: CGSize(width: maxWidth, height: maxHeight))
    width.pointee = size.width.isFinite ? min(size.width, maxWidth) : maxWidth
    height.pointee = size.height.isFinite ? min(size.height, maxHeight) : maxHeight
}

@_cdecl("alternate_preview_chrome")
@MainActor
public func alternatePreviewChrome(
    _ pointer: UnsafeMutableRawPointer, _ corner: Double,
    _ top: Double, _ left: Double, _ bottom: Double, _ right: Double,
    _ islandWidth: Double, _ islandHeight: Double, _ statusBar: Bool, _ homeIndicator: Bool
) {
    let view = Unmanaged<AlternatePreviewContainer>.fromOpaque(pointer).takeUnretainedValue()
    view.setChrome(
        corner: corner, insets: NSEdgeInsets(top: top, left: left, bottom: bottom, right: right),
        island: NSSize(width: islandWidth, height: islandHeight), statusBar: statusBar,
        homeIndicator: homeIndicator)
}

public typealias AlternatePreviewSelectCallback =
    @convention(c) (UnsafePointer<CChar>, UnsafeMutableRawPointer?) -> Void

/// Turns selectable mode on or off. The callback receives the label of the
/// clicked element, or an empty string when it has none.
@_cdecl("alternate_preview_select_mode")
@MainActor
public func alternatePreviewSelectMode(
    _ pointer: UnsafeMutableRawPointer, _ enabled: Bool,
    _ callback: AlternatePreviewSelectCallback?, _ context: UnsafeMutableRawPointer?
) {
    let view = Unmanaged<AlternatePreviewContainer>.fromOpaque(pointer).takeUnretainedValue()
    guard enabled, let callback else {
        view.onSelect = nil
        return
    }
    view.onSelect = { text in text.withCString { callback($0, context) } }
}

@_cdecl("alternate_preview_hide")
@MainActor
public func alternatePreviewHide(_ pointer: UnsafeMutableRawPointer) {
    Unmanaged<NSView>.fromOpaque(pointer).takeUnretainedValue().removeFromSuperview()
}

@_cdecl("alternate_preview_destroy")
@MainActor
public func alternatePreviewDestroy(_ pointer: UnsafeMutableRawPointer) {
    let view = Unmanaged<NSView>.fromOpaque(pointer).takeRetainedValue()
    view.removeFromSuperview()
}
