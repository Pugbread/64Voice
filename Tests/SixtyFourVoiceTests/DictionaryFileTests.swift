import Foundation
import Testing
@testable import SixtyFourVoice

@Suite("dictionary.json")
struct DictionaryFileTests {
    private func parse(_ json: String) throws -> DictionaryFile { try DictionaryFile(data: Data(json.utf8)) }

    @Test("Aliases and enabled are optional")
    func defaults() throws {
        let file = try parse(#"{ "version": 1, "entries": [ { "text": "Roblox" }, { "text": "Vega", "aliases": ["vaguer"], "enabled": false } ] }"#)
        #expect(file.entries == [
            DictionaryEntry(text: "Roblox"),
            DictionaryEntry(text: "Vega", aliases: ["vaguer"], isEnabled: false),
        ])
    }

    @Test("Survives a save and load, unknown fields included")
    func roundTrip() throws {
        var file = try parse(#"""
        { "version": 1, "source": { "app": "x/y", "n": 1.5 }, "entries": [
          { "text": "Zoë \"Z\"", "aliases": ["zoey"], "note": "a/b", "stats": { "hits": 3, "on": true, "tags": [null, "é"] } }
        ] }
        """#)
        file.update("zoë \"z\"") { $0.isEnabled = false }
        file.add("Roblox", aliases: ["row blocks"])

        let saved = file.encoded()
        #expect(try DictionaryFile(data: saved) == file)

        let json = try #require(JSONSerialization.jsonObject(with: saved) as? NSDictionary)
        #expect(json == [
            "version": 1,
            "source": ["app": "x/y", "n": 1.5],
            "entries": [
                ["text": "Roblox", "aliases": ["row blocks"], "enabled": true],
                [
                    "text": "Zoë \"Z\"", "aliases": ["zoey"], "enabled": false, "note": "a/b",
                    "stats": ["hits": 3, "on": true, "tags": [NSNull(), "é"]],
                ],
            ],
        ] as NSDictionary)
    }

    @Test("Says what's wrong with a file it can't use")
    func problems() {
        #expect(throws: DictionaryFileError.self) { try parse("{ \"entries\": [ ") }
        #expect(throws: DictionaryFileError.self) { try parse("") }
        #expect(throws: DictionaryFileError.noEntries) { try parse("[]") }
        #expect(throws: DictionaryFileError.newerVersion(2)) { try parse(#"{ "version": 2, "entries": [] }"#) }
        #expect(throws: DictionaryFileError.badEntry(2, "has no \"text\"")) {
            try parse(#"{ "entries": [ { "text": "Roblox" }, { "aliases": [] } ] }"#)
        }
        #expect(throws: DictionaryFileError.badEntry(1, "needs \"aliases\" to be a list of words")) {
            try parse(#"{ "entries": [ { "text": "Roblox", "aliases": "row blocks" } ] }"#)
        }
    }

    @Test("Words are unique, ignoring case and extra spaces")
    func duplicates() throws {
        var file = try parse(#"""
        { "entries": [ { "text": "Roblox", "aliases": ["row blocks"] }, { "text": "roblox ", "aliases": ["Row Blocks", "ro blocks"] } ] }
        """#)
        #expect(file.entries == [DictionaryEntry(text: "Roblox", aliases: ["row blocks", "ro blocks"])])
        let added = [" ROBLOX ", "  ", "Vega"].map { file.add($0) }
        #expect(added == [false, false, true])
        let renamed = ["roblox", "VEGA"].map { text in file.update("vega") { $0.text = text } }
        #expect(renamed == [false, true])
        #expect(file.entries.map(\.text) == ["VEGA", "Roblox"])
    }

    @Test("Importing adds new words and aliases, and keeps the user's own choices")
    func merging() throws {
        var file = try parse(#"{ "entries": [ { "text": "Roblox", "enabled": false } ] }"#)
        file.merge(try parse(#"{ "entries": [ { "text": "ROBLOX", "aliases": ["row blocks"] }, { "text": "Vega" } ] }"#))
        #expect(file.entries == [
            DictionaryEntry(text: "Roblox", aliases: ["row blocks"], isEnabled: false),
            DictionaryEntry(text: "Vega"),
        ])
    }
}

@Suite("Dictionary storage")
@MainActor
final class DictionaryStoreTests {
    private let directory = FileManager.default.temporaryDirectory.appending(path: "64Voice-\(UUID().uuidString)")
    private var url: URL { directory.appending(path: "dictionary.json") }

    init() throws {
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
    }

    deinit {
        try? FileManager.default.removeItem(at: directory)
    }

    @Test("Starts empty without creating a file, and saves the first word")
    func firstWord() throws {
        let store = DictionaryStore(url: url)
        #expect(store.entries.isEmpty)
        #expect(!FileManager.default.fileExists(atPath: url.path))
        #expect(store.add("Roblox"))
        #expect(try DictionaryFile(data: Data(contentsOf: url)).entries == [DictionaryEntry(text: "Roblox")])
    }

    @Test("Never writes to a file it can't read, and recovers once it's fixed")
    func corruptFile() throws {
        try Data(#"{ "entries": [ { "text": "Roblox" } ] }"#.utf8).write(to: url)
        let store = DictionaryStore(url: url)
        let broken = Data(#"{ "entries": [ { "text": "Roblox" "#.utf8)
        try broken.write(to: url)

        #expect(!store.add("Vega"))
        store.remove("roblox")
        #expect(store.problem != nil)
        #expect(store.entries.map(\.text) == ["Roblox"])
        #expect(try Data(contentsOf: url) == broken)

        try Data(#"{ "entries": [ { "text": "Lynx" } ] }"#.utf8).write(to: url)
        #expect(store.add("Vega"))
        #expect(store.problem == nil)
        #expect(store.entries.map(\.text) == ["Vega", "Lynx"])
    }

    @Test("Starting over keeps the unreadable file under another name")
    func startOver() throws {
        let broken = Data("oops".utf8)
        try broken.write(to: url)
        let store = DictionaryStore(url: url)
        store.startOver()
        #expect(store.problem == nil)
        #expect(store.add("Roblox"))
        let others = try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
            .filter { $0.lastPathComponent != "dictionary.json" }
        #expect(others.count == 1)
        #expect(try others.first.map { try Data(contentsOf: $0) } == broken)
    }

    @Test("Applies a change to what the file says now, not to what it said at launch")
    func outsideEdit() throws {
        let store = DictionaryStore(url: url)
        store.add("Roblox")
        try Data(#"{ "entries": [ { "text": "Lynx" } ] }"#.utf8).write(to: url)
        store.add("Vega")
        #expect(store.entries.map(\.text) == ["Vega", "Lynx"])
    }

    @Test("Notices outside edits on its own")
    func watches() async throws {
        let store = DictionaryStore(url: url)
        try await Task.sleep(for: .milliseconds(300))
        try Data(#"{ "entries": [ { "text": "Roblox" } ] }"#.utf8).write(to: url, options: .atomic)
        for _ in 0..<50 where store.entries.isEmpty { try await Task.sleep(for: .milliseconds(100)) }
        #expect(store.entries.map(\.text) == ["Roblox"])
    }
}
