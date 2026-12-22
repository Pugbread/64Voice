import AppKit
import SwiftUI
import UniformTypeIdentifiers

/// Settings › Dictionary: the user's words, one row each, edited in place.
struct DictionaryPage: View {
    @ObservedObject var navigation: SettingsNavigation
    @ObservedObject private var store = DictionaryStore.shared

    @State private var newWord = ""
    @State private var search = ""
    @State private var openEntry: DictionaryEntry.ID?
    /// What came of the last add or import, shown under the add field.
    @State private var message: String?
    @FocusState private var isAddFocused: Bool

    /// Below this, the whole list fits on the page.
    private static let searchableCount = 8

    var body: some View {
        Form {
            Section {
                if let problem = store.problem {
                    ProblemRow(problem: problem)
                } else {
                    addRow
                }
                if let error = store.saveError {
                    CalloutRow(
                        symbol: "exclamationmark.triangle.fill", tint: .orange,
                        text: "Couldn't save the last change. \(error)", actionTitle: nil, action: nil
                    )
                }
                BoosterStatusRow(model: TranscriptionEngine.shared.boosterModel)
            } footer: {
                FormFootnote(message ?? "64Voice listens for these words and spells them your way.")
            }

            if store.entries.isEmpty {
                if store.problem == nil { emptyState }
            } else {
                words
                    .disabled(store.problem != nil)
            }
        }
        .animation(.snappy(duration: 0.2), value: openEntry)
        .onAppear {
            store.reload()
            focusIfAsked()
        }
        .onChange(of: navigation.isAddingWord) { focusIfAsked() }
    }

    private var addRow: some View {
        HStack(spacing: 8) {
            TextField("Add a word", text: $newWord, prompt: Text("Add a word or name"))
                .labelsHidden()
                .textFieldStyle(.plain)
                .focused($isAddFocused)
                .onSubmit(add)
                .onChange(of: newWord) { if !newWord.isEmpty { message = nil } }
            Button("Add", action: add)
                .controlSize(.small)
                .disabled(DictionaryEntry.clean(newWord).isEmpty)
        }
    }

    private var words: some View {
        Section {
            if store.entries.count > Self.searchableCount {
                HStack(spacing: 6) {
                    Image(systemName: "magnifyingglass")
                        .foregroundStyle(.secondary)
                    TextField("Search", text: $search, prompt: Text("Search"))
                        .labelsHidden()
                        .textFieldStyle(.plain)
                    if !search.isEmpty {
                        Button("Clear search", systemImage: "xmark.circle.fill") { search = "" }
                            .labelStyle(.iconOnly)
                            .buttonStyle(.plain)
                            .foregroundStyle(.tertiary)
                    }
                }
            }
            let matches = matchingEntries
            if matches.isEmpty {
                Text("No matches")
                    .foregroundStyle(.secondary)
            }
            ForEach(matches) { entry in
                EntryRow(entry: entry, isOpen: openEntry == entry.id) { openEntry = $0 }
            }
        } header: {
            HStack {
                Text("Words")
                Spacer()
                Text("\(store.entries.count)")
                    .foregroundStyle(.secondary)
                    .monospacedDigit()
                Menu("Import and export", systemImage: "ellipsis.circle") {
                    Button("Import…", action: importWords)
                    Button("Export…", action: exportWords)
                    Button("Show in Finder") { store.showInFinder() }
                }
                .labelStyle(.iconOnly)
                .menuStyle(.borderlessButton)
                .menuIndicator(.hidden)
                .fixedSize()
            }
        }
    }

    private var emptyState: some View {
        Section {
            VStack(spacing: 6) {
                Image(systemName: "character.book.closed")
                    .font(.system(size: 26))
                    .foregroundStyle(.tertiary)
                Text("No words yet")
                Text("Add names and terms that dictation gets wrong, like Roblox.")
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                Button("Import…", action: importWords)
                    .controlSize(.small)
                    .padding(.top, 6)
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 24)
        }
    }

    private var matchingEntries: [DictionaryEntry] {
        let query = DictionaryEntry.clean(search)
        guard !query.isEmpty, store.entries.count > Self.searchableCount else { return store.entries }
        return store.entries.filter { entry in
            ([entry.text] + entry.aliases).contains { $0.localizedCaseInsensitiveContains(query) }
        }
    }

    private func focusIfAsked() {
        guard navigation.isAddingWord else { return }
        navigation.isAddingWord = false
        // The field can't take focus until the page is on screen.
        DispatchQueue.main.async { isAddFocused = true }
    }

    private func add() {
        let word = DictionaryEntry.clean(newWord)
        guard !word.isEmpty else { return }
        if store.add(word) {
            message = nil
            newWord = ""
            search = ""
        } else if store.problem == nil, store.saveError == nil {
            message = "“\(word)” is already in your dictionary."
        }
        isAddFocused = true
    }

    private func importWords() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.json]
        guard panel.runModal() == .OK, let url = panel.url else { return }
        let before = store.entries.count
        do {
            try store.importEntries(from: url)
            let added = store.entries.count - before
            message = added == 1 ? "Added 1 word." : "Added \(added) words."
        } catch {
            message = "Couldn't import \(url.lastPathComponent). \(error.localizedDescription)"
        }
    }

    private func exportWords() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.json]
        panel.nameFieldStringValue = "64Voice Dictionary.json"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            try store.export(to: url)
        } catch {
            message = "Couldn't export. \(error.localizedDescription)"
        }
    }
}

// MARK: - Rows

private struct EntryRow: View {
    let entry: DictionaryEntry
    let isOpen: Bool
    /// Called with the id to open, or nil to close.
    let open: (DictionaryEntry.ID?) -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(spacing: 8) {
                Button { open(isOpen ? nil : entry.id) } label: {
                    HStack(spacing: 8) {
                        Image(systemName: "chevron.right")
                            .font(.system(size: 9, weight: .semibold))
                            .foregroundStyle(.tertiary)
                            .rotationEffect(.degrees(isOpen ? 90 : 0))
                        VStack(alignment: .leading, spacing: 1) {
                            Text(entry.text)
                                .foregroundStyle(entry.isEnabled ? .primary : .secondary)
                            if !entry.aliases.isEmpty, !isOpen {
                                Text(entry.aliases.joined(separator: ", "))
                                    .font(.subheadline)
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .lineLimit(1)
                        Spacer(minLength: 0)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .accessibilityHint(isOpen ? "Closes the editor" : "Edits this word")

                Toggle("Use \(entry.text)", isOn: Binding(
                    get: { entry.isEnabled },
                    set: { isEnabled in DictionaryStore.shared.update(entry.id) { $0.isEnabled = isEnabled } }
                ))
                .labelsHidden()
                .toggleStyle(.switch)
                .controlSize(.mini)
            }
            if isOpen {
                EntryEditor(entry: entry, open: open)
                    .padding(.leading, 16)
            }
        }
        .contextMenu {
            Button("Delete", role: .destructive) { DictionaryStore.shared.remove(entry.id) }
        }
    }
}

/// Saves on Return, and when a field loses focus or the editor closes.
private struct EntryEditor: View {
    let entry: DictionaryEntry
    let open: (DictionaryEntry.ID?) -> Void

    @State private var text: String
    @State private var aliases: String
    @State private var isDeleted = false
    @FocusState private var focus: Field?

    private enum Field { case text, aliases }

    init(entry: DictionaryEntry, open: @escaping (DictionaryEntry.ID?) -> Void) {
        self.entry = entry
        self.open = open
        _text = State(initialValue: entry.text)
        _aliases = State(initialValue: entry.aliases.joined(separator: ", "))
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Grid(alignment: .leadingFirstTextBaseline, horizontalSpacing: 10, verticalSpacing: 6) {
                GridRow {
                    Text("Word")
                    TextField("Word", text: $text)
                        .focused($focus, equals: .text)
                }
                GridRow {
                    Text("Sounds like")
                    TextField("Sounds like", text: $aliases, prompt: Text("Optional, separated by commas"))
                        .focused($focus, equals: .aliases)
                }
            }
            .labelsHidden()
            .textFieldStyle(.roundedBorder)
            .font(.subheadline)
            .onSubmit(save)

            HStack {
                Text(isTaken ? "“\(DictionaryEntry.clean(text))” is already in your dictionary." : "Sounds like: what 64Voice types by mistake.")
                    .font(.footnote)
                    .foregroundStyle(isTaken ? .red : .secondary)
                Spacer()
                Button("Delete", role: .destructive) {
                    isDeleted = true
                    open(nil)
                    DictionaryStore.shared.remove(entry.id)
                }
                .controlSize(.small)
            }
        }
        .onChange(of: focus) { save() }
        .onDisappear(perform: save)
    }

    private var isTaken: Bool {
        let id = DictionaryEntry.key(for: DictionaryEntry.clean(text))
        return id != entry.id && DictionaryStore.shared.entries.contains { $0.id == id }
    }

    private func save() {
        guard !isDeleted else { return }
        let text = DictionaryEntry.clean(text)
        let aliases = DictionaryEntry.clean(aliases: aliases.components(separatedBy: ","), for: text)
        guard !text.isEmpty, text != entry.text || aliases != entry.aliases else { return }
        let saved = DictionaryStore.shared.update(entry.id) {
            $0.text = text
            $0.aliases = aliases
        }
        // The row is identified by its word, so keep the renamed one open.
        if saved, DictionaryEntry.key(for: text) != entry.id, focus != nil { open(DictionaryEntry.key(for: text)) }
    }
}

/// Shown instead of the add field while dictionary.json can't be read.
private struct ProblemRow: View {
    let problem: String

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            CalloutRow(
                symbol: "exclamationmark.triangle.fill",
                tint: .orange,
                text: "64Voice can't use dictionary.json. \(problem) The file is left as it is, and changes are off until it's fixed.",
                actionTitle: nil,
                action: nil
            )
            HStack {
                Button("Show in Finder") { DictionaryStore.shared.showInFinder() }
                Button("Start Over") { DictionaryStore.shared.startOver() }
                    .help("Renames the file and starts with an empty dictionary.")
            }
            .controlSize(.small)
            .padding(.leading, 20)
        }
    }
}

/// Says why words might be missed right now. Nothing to say once the model is ready.
private struct BoosterStatusRow: View {
    @ObservedObject var model: BoosterModel

    var body: some View {
        switch model.state {
        case .off, .ready:
            EmptyView()
        case .loading:
            progress("Getting ready to listen for your words…", value: nil)
        case .downloading(let fraction):
            progress("Downloading a small speech model, \(Int((fraction * 100).rounded()))%", value: fraction)
        case .failed(let message):
            CalloutRow(
                symbol: "exclamationmark.triangle.fill",
                tint: .orange,
                text: "Words are only matched by spelling right now. \(message)",
                actionTitle: "Try Again",
                action: model.retry
            )
        }
    }

    private func progress(_ text: String, value: Double?) -> some View {
        HStack(spacing: 8) {
            if let value {
                ProgressView(value: value).frame(width: 60)
            } else {
                ProgressView().controlSize(.small)
            }
            Text(text)
                .font(.subheadline)
                .foregroundStyle(.secondary)
                .monospacedDigit()
        }
    }
}
