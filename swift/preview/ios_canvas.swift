import SwiftUI
import UIKit

// Entry points of a preview library for the iOS canvas host, a Mac Catalyst
// process (see canvas_host.swift). They mirror host.swift, with UIKit view
// controllers in place of AppKit views.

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
            .environment(\.layoutDirection, settings.rightToLeft ? .rightToLeft : .leftToRight)
    }
}

/// Device decorations drawn above the preview: Dynamic Island, status bar
/// and home indicator. Touches pass through to the preview.
@MainActor
final class AlternatePreviewChrome: UIView {
    var island = CGSize.zero
    var statusBar = false
    var homeIndicator = false

    override init(frame: CGRect) {
        super.init(frame: frame)
        isOpaque = false
        isUserInteractionEnabled = false
        contentMode = .redraw
        registerForTraitChanges([UITraitUserInterfaceStyle.self]) { (view: Self, _) in
            view.setNeedsDisplay()
        }
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func draw(_ rect: CGRect) {
        let foreground: UIColor = traitCollection.userInterfaceStyle == .dark ? .white : .black
        let landscape = bounds.width > bounds.height
        if island != .zero {
            let rect = landscape
                ? CGRect(x: 11, y: (bounds.height - island.width) / 2, width: island.height, height: island.width)
                : CGRect(x: (bounds.width - island.width) / 2, y: 11, width: island.width, height: island.height)
            UIColor.black.setFill()
            UIBezierPath(roundedRect: rect, cornerRadius: min(rect.width, rect.height) / 2).fill()
        }
        if statusBar {
            let height = island == .zero ? 20.0 : 22.0
            let centerY = island == .zero ? 10.0 : 11 + island.height / 2
            let side = island == .zero ? bounds.width / 2 : (bounds.width - island.width) / 2
            let time = NSAttributedString(string: "9:41", attributes: [
                .font: UIFont.systemFont(ofSize: island == .zero ? 12 : 17, weight: .semibold),
                .foregroundColor: foreground,
            ])
            let timeSize = time.size()
            let timeX = island == .zero ? 6 : (side - timeSize.width) / 2
            time.draw(at: CGPoint(x: timeX, y: centerY - timeSize.height / 2))
            let symbols = ["cellularbars", "wifi", "battery.100percent"]
            let configuration = UIImage.SymbolConfiguration(pointSize: height * 0.6, weight: .semibold)
            var images = symbols.compactMap {
                UIImage(systemName: $0, withConfiguration: configuration)?
                    .withTintColor(foreground, renderingMode: .alwaysOriginal)
            }
            if images.count != symbols.count { images = [] }
            let spacing = 5.0
            let total = images.reduce(0) { $0 + $1.size.width } + spacing * Double(max(images.count - 1, 0))
            var x = island == .zero
                ? bounds.width - total - 6
                : bounds.width - side + (side - total) / 2
            for image in images {
                image.draw(in: CGRect(
                    x: x, y: centerY - image.size.height / 2,
                    width: image.size.width, height: image.size.height))
                x += image.size.width + spacing
            }
        }
        if homeIndicator {
            let width = landscape ? 210.0 : 134.0
            let rect = CGRect(x: (bounds.width - width) / 2, y: bounds.height - 8 - 5, width: width, height: 5)
            foreground.withAlphaComponent(0.9).setFill()
            UIBezierPath(roundedRect: rect, cornerRadius: 2.5).fill()
        }
    }
}

public typealias AlternatePreviewLabelProvider = @convention(c) (
    UnsafeMutablePointer<CChar>, Int, UnsafeMutablePointer<Double>
) -> Bool

/// Finds the label of the element under the pointer. The host sets it,
/// because the lookup goes through AppKit accessibility.
nonisolated(unsafe) private var alternatePreviewLabelProvider: AlternatePreviewLabelProvider?

/// Selectable mode: takes every touch, so a click identifies a view instead
/// of reaching the preview.
@MainActor
final class AlternatePreviewSelector: UIView {
    var onTap: ((CGPoint) -> Void)?

    override init(frame: CGRect) {
        super.init(frame: frame)
        // A tap, like the controls use: the click that activates the preview
        // process arrives as one, while its touch-down may not.
        addGestureRecognizer(UITapGestureRecognizer(target: self, action: #selector(tapped(_:))))
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    @objc private func tapped(_ recognizer: UITapGestureRecognizer) {
        onTap?(recognizer.location(in: self))
    }
}

/// Owns one interactive instance. The stage holds the preview at its size in
/// points and is scaled to fill the controller's view.
@MainActor
final class AlternatePreviewContainer: UIViewController {
    let settings = AlternatePreviewSettings()
    private var hosting: UIHostingController<AlternatePreviewRoot>!
    private let stage = UIView()
    private let chrome = AlternatePreviewChrome()
    private let selector = AlternatePreviewSelector()
    private var logical = CGSize(width: 1, height: 1)
    var onSelect: ((String) -> Void)? {
        didSet {
            selector.isHidden = onSelect == nil
            guard onSelect != nil else { return }
            Self.enableAccessibility()
            // The first walk makes SwiftUI build its elements, so the first
            // click already finds them.
            DispatchQueue.main.async { [weak self] in
                guard let self else { return }
                _ = self.labelled(in: self.hosting.view, at: .zero)
            }
        }
    }

    /// SwiftUI only builds accessibility elements while an assistive client
    /// is running. Automation mode, the switch UI tests use, asks for them.
    private static let enableAccessibility: () -> Void = {
        typealias SetEnabled = @convention(c) (Bool) -> Void
        if let library = dlopen("/usr/lib/libAccessibility.dylib", RTLD_NOW),
            let symbol = dlsym(library, "_AXSSetAutomationEnabled")
        {
            unsafeBitCast(symbol, to: SetEnabled.self)(true)
        }
        return {}
    }()

    override func viewDidLoad() {
        super.viewDidLoad()
        view.backgroundColor = .clear
        view.clipsToBounds = true
        view.addSubview(stage)
        hosting = UIHostingController(rootView: AlternatePreviewRoot(settings: settings))
        addChild(hosting)
        stage.addSubview(hosting.view)
        hosting.didMove(toParent: self)
        stage.addSubview(chrome)
        chrome.isHidden = true
        selector.isHidden = true
        selector.onTap = { [weak self] point in
            guard let self else { return }
            self.select(at: self.view.convert(point, from: self.selector), retry: true)
        }
        stage.addSubview(selector)
    }

    override func viewDidLayoutSubviews() {
        super.viewDidLayoutSubviews()
        layoutStage()
    }

    func setLogicalSize(_ size: CGSize) {
        loadViewIfNeeded()
        guard logical != size else { return }
        logical = size
        // An iPhone is compact across, and compact down when it lies on its side.
        let phone = min(size.width, size.height) < 500
        let landscape = size.width > size.height
        hosting.traitOverrides.horizontalSizeClass =
            phone && !(landscape && size.width >= 926) ? .compact : .regular
        hosting.traitOverrides.verticalSizeClass = phone && landscape ? .compact : .regular
        layoutStage()
    }

    private func layoutStage() {
        let content = CGRect(origin: .zero, size: logical)
        stage.transform = .identity
        if stage.bounds != content { stage.bounds = content }
        stage.center = CGPoint(x: view.bounds.midX, y: view.bounds.midY)
        let scale = min(view.bounds.width / logical.width, view.bounds.height / logical.height)
        if scale.isFinite, scale > 0 {
            stage.transform = CGAffineTransform(scaleX: scale, y: scale)
        }
        for child in [hosting.view!, chrome, selector] where child.frame != content {
            child.frame = content
        }
    }

    func setAppearance(dark: Bool, rightToLeft: Bool) {
        loadViewIfNeeded()
        let style: UIUserInterfaceStyle = dark ? .dark : .light
        if overrideUserInterfaceStyle != style { overrideUserInterfaceStyle = style }
        if settings.rightToLeft != rightToLeft {
            settings.rightToLeft = rightToLeft
            hosting.traitOverrides.layoutDirection = rightToLeft ? .rightToLeft : .leftToRight
        }
    }

    /// Screen shape and safe area of a device frame, in points.
    func setChrome(
        corner: Double, insets: UIEdgeInsets, island: CGSize, statusBar: Bool, homeIndicator: Bool
    ) {
        loadViewIfNeeded()
        let layer = hosting.view.layer
        layer.cornerRadius = corner
        layer.cornerCurve = .continuous
        layer.masksToBounds = corner > 0
        // Setting safe area insets relayouts SwiftUI even when unchanged.
        if hosting.additionalSafeAreaInsets != insets { hosting.additionalSafeAreaInsets = insets }
        chrome.island = island
        chrome.statusBar = statusBar
        chrome.homeIndicator = homeIndicator
        chrome.isHidden = island == .zero && !statusBar && !homeIndicator
        chrome.setNeedsDisplay()
    }

    private func select(at local: CGPoint, retry: Bool) {
        guard let onSelect else { return }
        // Accessibility frames are in screen coordinates.
        let screen = UIAccessibility.convertToScreenCoordinates(view.bounds, in: view)
        let point = CGPoint(
            x: screen.minX + local.x / view.bounds.width * screen.width,
            y: screen.minY + local.y / view.bounds.height * screen.height)
        if let (text, frame) = labelled(in: hosting.view, at: point), !screen.isEmpty {
            highlight(CGRect(
                x: (frame.minX - screen.minX) / screen.width * view.bounds.width,
                y: (frame.minY - screen.minY) / screen.height * view.bounds.height,
                width: frame.width / screen.width * view.bounds.width,
                height: frame.height / screen.height * view.bounds.height))
            onSelect(text)
            return
        }
        // UIKit builds SwiftUI's accessibility elements on demand; when it
        // has none here, AppKit's view of the same window may.
        var label = [CChar](repeating: 0, count: 1024)
        var frame = [0.0, 0.0, 0.0, 0.0]
        guard let provider = alternatePreviewLabelProvider, provider(&label, label.count, &frame) else {
            if retry {
                // Elements of a view that just appeared may still be on their way.
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.2) { [weak self] in
                    self?.select(at: local, retry: false)
                }
            } else {
                onSelect("")
            }
            return
        }
        if let window = view.window {
            let bounds = window.bounds
            let rect = CGRect(
                x: frame[0] * bounds.width, y: frame[1] * bounds.height,
                width: frame[2] * bounds.width, height: frame[3] * bounds.height)
            highlight(view.convert(rect, from: window))
        }
        onSelect(String(cString: label))
    }

    /// The smallest accessibility element with a label under `point`. The
    /// point and the returned frame are in screen coordinates.
    private func labelled(in element: NSObject, at point: CGPoint, depth: Int = 0) -> (String, CGRect)? {
        guard depth < 40 else { return nil }
        var children: [NSObject] = (element.accessibilityElements ?? []).compactMap { $0 as? NSObject }
        if children.isEmpty {
            let count = element.accessibilityElementCount()
            if count != NSNotFound, count > 0 {
                children = (0..<count).compactMap { element.accessibilityElement(at: $0) as? NSObject }
            }
        }
        if let parent = element as? UIView {
            children += parent.subviews.filter { !$0.isHidden }
        }
        var best: (String, CGRect)?
        for child in children {
            guard let found = labelled(in: child, at: point, depth: depth + 1) else { continue }
            if best == nil || found.1.width * found.1.height < best!.1.width * best!.1.height {
                best = found
            }
        }
        if best != nil { return best }
        let text = [element.accessibilityLabel, element.accessibilityValue]
            .compactMap { $0 }
            .first { !$0.trimmingCharacters(in: .whitespaces).isEmpty }
        guard element.isAccessibilityElement, let text else { return nil }
        let frame = element.accessibilityFrame
        return frame.contains(point) ? (text, frame) : nil
    }

    private func highlight(_ rect: CGRect) {
        guard !rect.isEmpty else { return }
        let marker = UIView(frame: rect.insetBy(dx: -2, dy: -2))
        marker.isUserInteractionEnabled = false
        marker.layer.borderColor = UIColor.systemBlue.cgColor
        marker.layer.borderWidth = 2
        marker.layer.cornerRadius = 3
        view.addSubview(marker)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.9) { marker.removeFromSuperview() }
    }
}

@_cdecl("alternate_preview_create")
@MainActor
public func alternatePreviewCreate() -> UnsafeMutableRawPointer {
    Unmanaged<UIViewController>.passRetained(AlternatePreviewContainer()).toOpaque()
}

/// Shows the instance inside `parentPointer`, a view controller it fills.
/// The position and size arguments are unused: the parent decides them.
@_cdecl("alternate_preview_show")
@MainActor
public func alternatePreviewShow(
    _ pointer: UnsafeMutableRawPointer, _ parentPointer: UnsafeMutableRawPointer,
    _ x: Double, _ y: Double, _ width: Double, _ height: Double,
    _ logicalWidth: Double, _ logicalHeight: Double, _ dark: Bool, _ rightToLeft: Bool
) {
    let container = Unmanaged<AlternatePreviewContainer>.fromOpaque(pointer).takeUnretainedValue()
    let parent = Unmanaged<UIViewController>.fromOpaque(parentPointer).takeUnretainedValue()
    container.setLogicalSize(CGSize(width: max(logicalWidth, 1), height: max(logicalHeight, 1)))
    container.setAppearance(dark: dark, rightToLeft: rightToLeft)
    if container.parent !== parent {
        container.willMove(toParent: nil)
        container.view.removeFromSuperview()
        container.removeFromParent()
        parent.addChild(container)
        container.view.frame = parent.view.bounds
        container.view.autoresizingMask = [.flexibleWidth, .flexibleHeight]
        parent.view.addSubview(container.view)
        container.didMove(toParent: parent)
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
    let controller = UIHostingController(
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
    let container = Unmanaged<AlternatePreviewContainer>.fromOpaque(pointer).takeUnretainedValue()
    container.setChrome(
        corner: corner, insets: UIEdgeInsets(top: top, left: left, bottom: bottom, right: right),
        island: CGSize(width: islandWidth, height: islandHeight), statusBar: statusBar,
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
    let container = Unmanaged<AlternatePreviewContainer>.fromOpaque(pointer).takeUnretainedValue()
    container.loadViewIfNeeded()
    guard enabled, let callback else {
        container.onSelect = nil
        return
    }
    container.onSelect = { text in text.withCString { callback($0, context) } }
}

@_cdecl("alternate_preview_set_label_provider")
public func alternatePreviewSetLabelProvider(_ provider: AlternatePreviewLabelProvider?) {
    alternatePreviewLabelProvider = provider
}

@_cdecl("alternate_preview_destroy")
@MainActor
public func alternatePreviewDestroy(_ pointer: UnsafeMutableRawPointer) {
    let container = Unmanaged<AlternatePreviewContainer>.fromOpaque(pointer).takeRetainedValue()
    container.willMove(toParent: nil)
    container.view.removeFromSuperview()
    container.removeFromParent()
}
