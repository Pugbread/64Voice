import AppKit
import Combine
import CoreServices
import Foundation

/// The user's dictionary, kept in ~/Library/Application Support/64Voice/dictionary.json.
///
/// The file is the source of truth: edits made outside the app show up here, and a change made
/// here is applied to whatever the file says at that moment. A file that can't be read is never
/// written to.
@MainActor
final class DictionaryStore: ObservableObject {
    static let shared = DictionaryStore(url: location)

    /// Set before `shared` is first used. nil keeps the dictionary empty and touches no files.
    static var location: URL? = {
        if let path = ProcessInfo.processInfo.environment["SFV_DICTIONARY"] { return URL(fileURLWithPath: path) }
        return URL.applicationSupportDirectory.appending(path: "64Voice/dictionary.json")
    }()

    @Published private(set) var entries: [DictionaryEntry] = []
    /// Why the file can't be used right now. Until it's fixed, the last good entries stay in use.
    @Published private(set) var problem: String?
    /// Why the last change couldn't be saved. The change is dropped.
    @Published private(set) var saveError: String?

    let url: URL?
    private var file = DictionaryFile()
    /// What `file` was read from or saved as; nil when there is no file.
    private var savedData: Data?
    private var watcher: FileWatcher?

    init(url: URL?) {
        // Keep a symlinked file a symlink: atomic writes replace what they write to.
        self.url = url?.resolvingSymlinksInPath()
        guard let url = self.url else { return }
        reload()
        watcher = FileWatcher(directory: url.deletingLastPathComponent()) { [weak self] in self?.reload() }
    }

    // MARK: Reading

    /// Picks up outside changes. Cheap when there are none.
    func reload() {
        guard let url else { return }
        let data: Data?
        do {
            data = try Data(contentsOf: url)
        } catch CocoaError.fileReadNoSuchFile {
            data = nil
        } catch {
            problem = error.localizedDescription
            return
        }
        guard data != savedData || problem != nil else { return }
        do {
            file = try data.map(DictionaryFile.init(data:)) ?? DictionaryFile()
            savedData = data
            problem = nil
            publish()
        } catch {
            problem = error.localizedDescription
        }
    }

    private func publish() {
        if entries != file.entries { entries = file.entries }
    }

    // MARK: Editing

    /// False if the word is blank or already in the dictionary, or the file can't be used.
    @discardableResult
    func add(_ text: String) -> Bool {
        edit { $0.add(text) }
    }

    /// False if the word's new text is blank or belongs to another entry.
    @discardableResult
    func update(_ id: DictionaryEntry.ID, _ change: (inout DictionaryEntry) -> Void) -> Bool {
        edit { $0.update(id, change) }
    }

    func remove(_ id: DictionaryEntry.ID) {
        edit { $0.remove(id); return true }
    }

    func importEntries(from source: URL) throws {
        let imported = try DictionaryFile(data: Data(contentsOf: source))
        edit { $0.merge(imported); return true }
    }

    func export(to destination: URL) throws {
        try file.encoded().write(to: destination, options: .atomic)
    }

    func showInFinder() {
        guard let url else { return }
        NSWorkspace.shared.activateFileViewerSelecting([url])
    }

    /// Moves an unreadable file aside, under a new name, and starts an empty dictionary.
    func startOver() {
        guard let url, problem != nil else { return }
        do {
            let stamp = Date().formatted(.iso8601.year().month().day().time(includingFractionalSeconds: false).timeSeparator(.omitted))
            let aside = url.deletingLastPathComponent().appending(path: "dictionary-unreadable-\(stamp).json")
            try FileManager.default.moveItem(at: url, to: aside)
            reload()
        } catch {
            problem = error.localizedDescription
        }
    }

    @discardableResult
    private func edit(_ change: (inout DictionaryFile) -> Bool) -> Bool {
        reload()
        guard let url, problem == nil else { return false }
        var edited = file
        guard change(&edited) else { return false }
        guard edited != file else { return true }
        do {
            let data = edited.encoded()
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try data.write(to: url, options: .atomic)
            file = edited
            savedData = data
            saveError = nil
            publish()
            return true
        } catch {
            saveError = error.localizedDescription
            return false
        }
    }
}

/// Calls back on the main actor when anything in a directory changes. The directory doesn't
/// have to exist yet.
@MainActor
private final class FileWatcher {
    private nonisolated(unsafe) var stream: FSEventStreamRef?
    private let onChange: () -> Void

    init(directory: URL, onChange: @escaping () -> Void) {
        self.onChange = onChange
        var context = FSEventStreamContext()
        context.info = Unmanaged.passUnretained(self).toOpaque()
        let callback: FSEventStreamCallback = { _, info, _, _, _, _ in
            guard let info else { return }
            let watcher = Unmanaged<FileWatcher>.fromOpaque(info).takeUnretainedValue()
            MainActor.assumeIsolated { watcher.onChange() }
        }
        stream = FSEventStreamCreate(
            nil, callback, &context, [directory.path] as CFArray, FSEventStreamEventId(kFSEventStreamEventIdSinceNow), 0.2,
            FSEventStreamCreateFlags(kFSEventStreamCreateFlagFileEvents | kFSEventStreamCreateFlagWatchRoot)
        )
        guard let stream else { return }
        FSEventStreamSetDispatchQueue(stream, .main)
        FSEventStreamStart(stream)
    }

    deinit {
        guard let stream else { return }
        FSEventStreamStop(stream)
        FSEventStreamInvalidate(stream)
        FSEventStreamRelease(stream)
    }
}
