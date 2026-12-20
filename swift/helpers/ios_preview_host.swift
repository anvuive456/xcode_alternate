// Persistent preview app for iOS Simulator.
//
// Installed once. The IDE writes each preview build as a dylib into
// Library/Preview of this app's data container (a folder on the Mac) and
// names it in Library/Preview/current. The app watches that folder, loads the
// new library and makes its view controller the root, without relaunching.
// It reports "loaded <name>" or "failed <name>: <reason>" in Library/Preview/status.

import UIKit

@main
final class AlternatePreviewAppDelegate: UIResponder, UIApplicationDelegate {
    var window: UIWindow?
    private var watcher: DispatchSourceFileSystemObject?
    private var loaded = ""

    private var folder: URL {
        FileManager.default.urls(for: .libraryDirectory, in: .userDomainMask)[0]
            .appendingPathComponent("Preview", isDirectory: true)
    }

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions options: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        let window = UIWindow(frame: UIScreen.main.bounds)
        let placeholder = UIViewController()
        placeholder.view.backgroundColor = .systemBackground
        window.rootViewController = placeholder
        window.makeKeyAndVisible()
        self.window = window
        watch()
        reload()
        return true
    }

    private func watch() {
        try? FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let descriptor = open(folder.path, O_EVTONLY)
        guard descriptor >= 0 else { return }
        let source = DispatchSource.makeFileSystemObjectSource(
            fileDescriptor: descriptor, eventMask: [.write, .rename, .link], queue: .main)
        source.setEventHandler { [weak self] in self?.reload() }
        source.setCancelHandler { close(descriptor) }
        source.resume()
        watcher = source
    }

    private func reload() {
        guard
            let text = try? String(
                contentsOf: folder.appendingPathComponent("current"), encoding: .utf8)
        else { return }
        let lines = text.components(separatedBy: "\n")
        guard let name = lines.first, !name.isEmpty, name != loaded else { return }
        loaded = name
        let layout = lines.count > 1 && !lines[1].isEmpty ? lines[1] : "default"
        let path = folder.appendingPathComponent(name).path
        // Each build has its own file name; earlier libraries stay mapped.
        guard let handle = dlopen(path, RTLD_NOW | RTLD_LOCAL) else {
            report("failed \(name): \(String(cString: dlerror()))")
            return
        }
        guard let symbol = dlsym(handle, "alternate_preview_root") else {
            report("failed \(name): the preview library has no entry point")
            return
        }
        typealias Root = @convention(c) (UnsafePointer<CChar>) -> UnsafeMutableRawPointer
        let make = unsafeBitCast(symbol, to: Root.self)
        let pointer = layout.withCString { make($0) }
        let controller = Unmanaged<UIViewController>.fromOpaque(pointer).takeRetainedValue()
        window?.rootViewController = controller
        report("loaded \(name)")
    }

    private func report(_ status: String) {
        try? status.write(
            to: folder.appendingPathComponent("status"), atomically: true, encoding: .utf8)
    }
}
