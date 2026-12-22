// Shared by Alternate Xcode's helper processes: the JSON line protocol.
// Commands arrive on stdin and events leave on stdout, one object per line.

import Foundation

/// Events go to the original stdout; anything else printed goes to stderr.
nonisolated(unsafe) private var eventOutput: FileHandle?

func setUpEventOutput() {
    eventOutput = FileHandle(fileDescriptor: dup(STDOUT_FILENO), closeOnDealloc: true)
    dup2(STDERR_FILENO, STDOUT_FILENO)
    setvbuf(stdout, nil, _IOLBF, 0)
}

func send(_ event: [String: Any]) {
    guard var data = try? JSONSerialization.data(withJSONObject: event) else { return }
    data.append(0x0A)
    eventOutput?.write(data)
}

/// Reads JSON line commands from stdin on a background thread and delivers
/// them on the main thread. Exits when the IDE closes the pipe.
func readCommands(_ handle: @escaping @MainActor ([String: Any]) -> Void) {
    let reader = Thread {
        while let line = readLine(strippingNewline: true) {
            guard let data = line.data(using: .utf8),
                let message = try? JSONSerialization.jsonObject(with: data) as? [String: Any]
            else { continue }
            DispatchQueue.main.async { MainActor.assumeIsolated { handle(message) } }
        }
        exit(0)
    }
    reader.start()
}
