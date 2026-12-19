import SwiftUI

// App shell for previews on iOS Simulator. The layout comes from the launch
// argument `-AlternatePreviewLayout default|fit|fixed:<width>x<height>`.

@main
struct AlternatePreviewApp: App {
    var body: some Scene {
        WindowGroup {
            AlternatePreviewIOSRoot()
        }
    }
}

struct AlternatePreviewIOSRoot: View {
    private let layout = UserDefaults.standard.string(forKey: "AlternatePreviewLayout") ?? "default"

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
