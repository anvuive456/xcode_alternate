import SwiftUI

struct ContentView: View {
    private struct Item: Identifiable {
        let id = UUID()
        let title: String
        var done = false
    }
    private let list: [Int] = [10]

    @State private var tasks = [
        Item(title: "Pack charging cable"),
        Item(title: "Download the map"),
        Item(title: "Check train times", done: true),
    ]
    @State private var draft = "hêhh"

    private var remaining: Int {
        tasks.count(where: { !$0.done })
    }

    var body: some View {
        NavigationStack {
            List {
                Section("\(remaining) remaining") {
                    ForEach($tasks) { $task in
                        Toggle(task.title, isOn: $task.done)
                    }
                    .onDelete { tasks.remove(atOffsets: $0) }
                }
                Section("Add a task") {
                    TextField("Task name", text: $draft)
                        .onSubmit(addTask)
                    Button("Add", action: addTask)
                        .disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            }
            .navigationTitle("Pocket Tasks")
            #if os(iOS)
                .toolbar {
                    EditButton() 
                }
            #endif
        }
    }

    private func addTask() {
        let title = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !title.isEmpty else { return }
        tasks.append(Item(title: title))
        draft = ""
    }
}

#Preview("Pocket Tasks") {
    ContentView()
}
