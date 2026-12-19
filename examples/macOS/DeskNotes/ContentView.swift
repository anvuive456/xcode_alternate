import SwiftUI

struct ContentView: View {
    @AppStorage("desk-notes.draft") private var draft = """
        Start with one observation.

        What changed today? What should you remember tomorrow?
        """

    private var words: Int {
        draft.split(whereSeparator: \.isWhitespace).count
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Text("Desk Notes")
                .font(.system(size: 32, weight: .semibold, design: .serif))

            draftEditor
                .font(.system(.body, design: .monospaced))
                .padding(12)
                .background(.thinMaterial, in: RoundedRectangle(cornerRadius: 10))
                .accessibilityLabel("Draft")

            Text(words == 1 ? "1 word" : "\(words) words")
                .font(.caption.monospacedDigit())
                .foregroundStyle(.secondary)
        }
        .padding(24)
        .frame(minWidth: 320, minHeight: 320)
    }

    @ViewBuilder
    private var draftEditor: some View {
        TextEditor(text: $draft)
            .scrollContentBackground(.hidden)
    }
}

#Preview("Desk Notes") {
    ContentView()
}
