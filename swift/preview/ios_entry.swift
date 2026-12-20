import SwiftUI
import UIKit

// Entry point of a preview library for the persistent iOS preview app.
// `layout` is `default`, `fit` or `fixed:<width>x<height>`.

struct AlternatePreviewIOSRoot: View {
    let layout: String

    var body: some View {
        if layout == "fit" {
            ZStack {
                Color(uiColor: .secondarySystemBackground).ignoresSafeArea()
                alternatePreviewContent()
                    .fixedSize()
                    .background(Color(uiColor: .systemBackground))
            }
        } else if layout.hasPrefix("fixed:"),
            case let parts = layout.dropFirst(6).split(separator: "x").compactMap({ Double($0) }),
            parts.count == 2
        {
            ZStack {
                Color(uiColor: .secondarySystemBackground).ignoresSafeArea()
                alternatePreviewContent()
                    .frame(width: parts[0], height: parts[1])
                    .background(Color(uiColor: .systemBackground))
                    .clipped()
            }
        } else {
            alternatePreviewContent()
        }
    }
}

@_cdecl("alternate_preview_root")
@MainActor
public func alternatePreviewRoot(_ layout: UnsafePointer<CChar>) -> UnsafeMutableRawPointer {
    let controller = UIHostingController(
        rootView: AlternatePreviewIOSRoot(layout: String(cString: layout)))
    return Unmanaged.passRetained(controller as UIViewController).toOpaque()
}
