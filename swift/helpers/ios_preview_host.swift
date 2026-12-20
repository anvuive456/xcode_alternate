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
        reportMemory()
    }

    /// Memory in use, for the IDE to restart the app when old builds pile up:
    /// Swift libraries cannot be unloaded once loaded.
    private func reportMemory() {
        var info = task_vm_info_data_t()
        var count = mach_msg_type_number_t(MemoryLayout<task_vm_info_data_t>.size / MemoryLayout<integer_t>.size)
        let result = withUnsafeMutablePointer(to: &info) {
            $0.withMemoryRebound(to: integer_t.self, capacity: Int(count)) {
                task_info(mach_task_self_, task_flavor_t(TASK_VM_INFO), $0, &count)
            }
        }
        guard result == KERN_SUCCESS else { return }
        try? String(info.phys_footprint).write(
            to: folder.appendingPathComponent("memory"), atomically: true, encoding: .utf8)
    }

    private func report(_ status: String) {
        try? status.write(
            to: folder.appendingPathComponent("status"), atomically: true, encoding: .utf8)
    }
}
