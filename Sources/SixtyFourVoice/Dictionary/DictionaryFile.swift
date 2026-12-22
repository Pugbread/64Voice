import Foundation

/// A word or phrase the user wants recognized and spelled their way.
struct DictionaryEntry: Equatable, Identifiable, Sendable {
    var text: String
    /// What the recognizer tends to hear instead ("row blocks" for "Roblox").
    var aliases: [String] = []
    var isEnabled = true
    /// Fields this version doesn't know, as raw JSON. They are written back unchanged.
    var unknownFields: [String: String] = [:]

    /// Entries are unique by text, ignoring case.
    var id: String { Self.key(for: text) }

    static func key(for text: String) -> String { text.lowercased() }

    /// Trims and collapses whitespace, so "  Roblox  Studio " and "Roblox Studio" are one entry.
    static func clean(_ text: String) -> String {
        text.split(whereSeparator: \.isWhitespace).joined(separator: " ")
    }

    /// Cleaned aliases without blanks, repeats, or the word itself.
    static func clean(aliases: [String], for text: String) -> [String] {
        var seen = Set<String>()
        return aliases.map(clean).filter { alias in
            !alias.isEmpty && alias != text && seen.insert(key(for: alias)).inserted
        }
    }
}

enum DictionaryFileError: LocalizedError, Equatable {
    case notJSON(String)
    case newerVersion(Int)
    case noEntries
    case badEntry(Int, String)

    var errorDescription: String? {
        switch self {
        case .notJSON(let detail): "It isn't valid JSON. \(detail)"
        case .newerVersion(let version): "It was made by a newer version of 64Voice (format \(version))."
        case .noEntries: "It has no \"entries\" list."
        case .badEntry(let number, let problem): "Entry \(number) \(problem)."
        }
    }
}

/// The contents of dictionary.json. The Windows version reads and writes the same format:
///
///     { "version": 1, "entries": [ { "text": "Roblox", "aliases": ["row blocks"], "enabled": true } ] }
///
/// "aliases" and "enabled" may be left out. Fields we don't know survive a load and save.
struct DictionaryFile: Equatable, Sendable {
    static let currentVersion = 1

    private(set) var entries: [DictionaryEntry] = []
    private var unknownFields: [String: String] = [:]

    init() {}

    // MARK: Reading

    init(data: Data) throws {
        let json: Any
        do {
            json = try JSONSerialization.jsonObject(with: data, options: .fragmentsAllowed)
        } catch {
            let detail = (error as NSError).userInfo[NSDebugDescriptionErrorKey] as? String
            throw DictionaryFileError.notJSON(detail ?? "")
        }
        guard var root = json as? [String: Any] else { throw DictionaryFileError.noEntries }

        if let version = root.removeValue(forKey: "version") as? Int, version > Self.currentVersion {
            throw DictionaryFileError.newerVersion(version)
        }
        guard let list = root.removeValue(forKey: "entries") as? [Any] else { throw DictionaryFileError.noEntries }
        unknownFields = root.mapValues(Self.fragment)

        for (index, item) in list.enumerated() {
            merge(try Self.entry(from: item, number: index + 1))
        }
    }

    private static func entry(from item: Any, number: Int) throws -> DictionaryEntry {
        guard var fields = item as? [String: Any] else {
            throw DictionaryFileError.badEntry(number, "isn't an object")
        }
        guard let rawText = fields.removeValue(forKey: "text") as? String,
              case let text = DictionaryEntry.clean(rawText), !text.isEmpty
        else { throw DictionaryFileError.badEntry(number, "has no \"text\"") }

        var entry = DictionaryEntry(text: text)
        if let value = fields.removeValue(forKey: "aliases"), !(value is NSNull) {
            guard let aliases = value as? [String] else {
                throw DictionaryFileError.badEntry(number, "needs \"aliases\" to be a list of words")
            }
            entry.aliases = DictionaryEntry.clean(aliases: aliases, for: text)
        }
        if let value = fields.removeValue(forKey: "enabled"), !(value is NSNull) {
            guard let enabled = value as? Bool else {
                throw DictionaryFileError.badEntry(number, "needs \"enabled\" to be true or false")
            }
            entry.isEnabled = enabled
        }
        entry.unknownFields = fields.mapValues(fragment)
        return entry
    }

    // MARK: Writing

    /// One entry per line, so the file is easy to read and edit by hand.
    func encoded() -> Data {
        let lines = entries.map { entry in
            var fields = [
                "\"text\": \(Self.fragment(entry.text))",
                "\"aliases\": [\(entry.aliases.map(Self.fragment).joined(separator: ", "))]",
                "\"enabled\": \(entry.isEnabled)",
            ]
            fields += Self.pairs(entry.unknownFields)
            return "    { \(fields.joined(separator: ", ")) }"
        }
        var fields = ["  \"version\": \(Self.currentVersion)"]
        fields += Self.pairs(unknownFields).map { "  \($0)" }
        fields.append(lines.isEmpty ? "  \"entries\": []" : "  \"entries\": [\n\(lines.joined(separator: ",\n"))\n  ]")
        return Data("{\n\(fields.joined(separator: ",\n"))\n}\n".utf8)
    }

    private static func pairs(_ fields: [String: String]) -> [String] {
        fields.sorted { $0.key < $1.key }.map { "\(fragment($0.key)): \($0.value)" }
    }

    private static func fragment(_ value: Any) -> String {
        let options: JSONSerialization.WritingOptions = [.fragmentsAllowed, .sortedKeys, .withoutEscapingSlashes]
        guard let data = try? JSONSerialization.data(withJSONObject: value, options: options) else { return "null" }
        return String(decoding: data, as: UTF8.self)
    }

    // MARK: Editing

    func contains(_ text: String) -> Bool {
        let key = DictionaryEntry.key(for: DictionaryEntry.clean(text))
        return entries.contains { $0.id == key }
    }

    /// Puts a new word at the top. False if it's blank or already there.
    @discardableResult
    mutating func add(_ text: String, aliases: [String] = []) -> Bool {
        let text = DictionaryEntry.clean(text)
        guard !text.isEmpty, !contains(text) else { return false }
        let aliases = DictionaryEntry.clean(aliases: aliases, for: text)
        entries.insert(DictionaryEntry(text: text, aliases: aliases), at: 0)
        return true
    }

    /// Changes the entry with this id. False if it's gone, or the new text is blank or taken.
    @discardableResult
    mutating func update(_ id: DictionaryEntry.ID, _ change: (inout DictionaryEntry) -> Void) -> Bool {
        guard let index = entries.firstIndex(where: { $0.id == id }) else { return false }
        var entry = entries[index]
        change(&entry)
        entry.text = DictionaryEntry.clean(entry.text)
        entry.aliases = DictionaryEntry.clean(aliases: entry.aliases, for: entry.text)
        guard !entry.text.isEmpty, entry.id == id || !contains(entry.text) else { return false }
        entries[index] = entry
        return true
    }

    mutating func remove(_ id: DictionaryEntry.ID) {
        entries.removeAll { $0.id == id }
    }

    /// Adds every entry of `other`. Words already here stay as they are and gain its aliases.
    mutating func merge(_ other: DictionaryFile) {
        other.entries.forEach { merge($0) }
    }

    private mutating func merge(_ entry: DictionaryEntry) {
        guard let index = entries.firstIndex(where: { $0.id == entry.id }) else {
            entries.append(entry)
            return
        }
        let existing = entries[index]
        entries[index].aliases = DictionaryEntry.clean(aliases: existing.aliases + entry.aliases, for: existing.text)
        entries[index].unknownFields.merge(entry.unknownFields) { mine, _ in mine }
    }
}
