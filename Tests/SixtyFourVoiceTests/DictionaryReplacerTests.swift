import Testing
@testable import SixtyFourVoice

@Suite("Dictionary replacement")
struct DictionaryReplacerTests {
    private let replacer = DictionaryReplacer([
        DictionaryEntry(text: "Roblox", aliases: ["row blocks", "ro blocks"]),
        DictionaryEntry(text: "Roblox Studio"),
        DictionaryEntry(text: "PostgreSQL", aliases: ["post gress"]),
        DictionaryEntry(text: "GraphQL", aliases: ["graph queue el"]),
        DictionaryEntry(text: "API"),
        DictionaryEntry(text: "iMessage"),
        DictionaryEntry(text: "C++", aliases: ["see plus plus"]),
        DictionaryEntry(text: "Node.js"),
        DictionaryEntry(text: "O'Brien"),
        DictionaryEntry(text: "webhook", aliases: ["web hook"]),
        DictionaryEntry(text: "Lynx"),
        DictionaryEntry(text: "Vega", aliases: ["vaguer"], isEnabled: false),
    ])

    @Test("Fixes aliases, casing and spacing, and keeps the punctuation around them", arguments: [
        ("open row blocks now", "open Roblox now"),
        ("Row, blocks is open.", "Roblox is open."),
        ("(ROW-BLOCKS)", "(Roblox)"),
        ("roblox", "Roblox"),
        ("\"roblox,\" she said", "\"Roblox,\" she said"),
        ("roblox studio and roblox", "Roblox Studio and Roblox"),
        ("row blocks studio", "Roblox Studio"),
        ("a graph ql query", "a GraphQL query"),
        ("the A P I and the A.P.I.", "the API and the API."),
        ("I use C++, see plus plus and c++.", "I use C++, C++ and C++."),
        ("node.js and node js", "Node.js and Node.js"),
        ("ask o'brien", "ask O'Brien"),
    ])
    func replaces(input: String, output: String) {
        #expect(replacer.apply(to: input) == output)
    }

    @Test("Keeps possessive and plural endings", arguments: [
        ("roblox's servers", "Roblox's servers"),
        ("row blocks's servers", "Roblox's servers"),
        ("roblox’s servers", "Roblox’s servers"),
        ("the apis we call", "the APIs we call"),
        ("two web hooks", "two webhooks"),
        ("two lynxes", "two Lynxes"),
        ("o'brien's desk", "O'Brien's desk"),
    ])
    func endings(input: String, output: String) {
        #expect(replacer.apply(to: input) == output)
    }

    @Test("Leaves everything else alone", arguments: [
        "robloxian",
        "a row. Blocks fell over.",
        "a row of blocks",
        "I message her every day",
        "the vaguer the better",
        "vega",
        "graph the results",
        "",
        "  spaced   out\n\ttext  ",
    ])
    func leavesAlone(text: String) {
        #expect(replacer.apply(to: text) == text)
    }

    @Test("Lowercase words keep a capital at the start of a sentence")
    func sentenceStart() {
        #expect(replacer.apply(to: "Web hook failed. Web hooks fail.") == "Webhook failed. Webhooks fail.")
        #expect(replacer.apply(to: "The Web Hook failed") == "The webhook failed")
    }

    @Test("A word's own spelling beats another word's alias")
    func ownSpellingWins() {
        let replacer = DictionaryReplacer([
            DictionaryEntry(text: "Kotlin", aliases: ["kit"]),
            DictionaryEntry(text: "Kit"),
        ])
        #expect(replacer.apply(to: "kit") == "Kit")
    }

    @Test("A name like .NET only changes through its aliases")
    func edgeSymbols() {
        let replacer = DictionaryReplacer([DictionaryEntry(text: ".NET", aliases: ["dot net"])])
        #expect(replacer.apply(to: "cast a net with dot net") == "cast a net with .NET")
    }

    @Test("An empty dictionary changes nothing")
    func empty() {
        #expect(DictionaryReplacer().apply(to: "roblox") == "roblox")
    }

    @Test("Takes time in proportion to the transcript")
    func isLinear() {
        let sentence = "row blocks and row row row blocks a graph queue el p o s t "
        func time(_ count: Int) -> Duration {
            let text = String(repeating: sentence, count: count)
            return (0..<3).map { _ in ContinuousClock().measure { _ = replacer.apply(to: text) } }.min()!
        }
        // 16 times the text; quadratic would take 256 times as long.
        #expect(time(1_600) < time(100) * 64)
    }
}
