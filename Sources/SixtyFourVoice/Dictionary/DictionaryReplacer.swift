import Foundation

/// Spells dictionary words the user's way: swaps "sounds like" phrases for the word they stand
/// for and fixes casing and spacing ("roblox" → "Roblox", "graph ql" → "GraphQL").
///
/// Works on whole words only, in time proportional to the transcript's length.
struct DictionaryReplacer: Sendable {
    struct Match: Equatable, Sendable {
        /// Indices into `TranscriptWords.words`.
        var words: Range<Int>
        var edit: Range<Int>
        var text: String
    }

    private struct Target: Sendable {
        var text: String
        /// How the phrase is written in the dictionary, as space-separated words.
        var phrases: Set<String>
    }

    /// Keyed by the phrase's letters and digits run together, so the words in the transcript may
    /// be split, joined or hyphenated differently ("web hook", "web-hook", "webhook").
    private var targets: [String: Target] = [:]
    private var longestKey = 0

    /// Words that end in s but aren't the plural of anything.
    private static let notPlurals: Set<String> = ["does", "this", "thus", "plus", "news", "always"]

    init(_ entries: [DictionaryEntry] = []) {
        let enabled = entries.filter(\.isEnabled)
        // A word's own spelling wins over another entry's alias.
        for entry in enabled where Self.isPlain(entry.text) { insert(entry.text, for: entry.text) }
        for entry in enabled {
            for alias in entry.aliases { insert(alias, for: entry.text) }
        }
    }

    var isEmpty: Bool { targets.isEmpty }

    private mutating func insert(_ phrase: String, for text: String) {
        let keys = TranscriptWords(phrase).words.map(\.fullKey)
        let key = keys.joined()
        guard !key.isEmpty else { return }
        let phrase = keys.joined(separator: " ")
        if targets[key] == nil {
            targets[key] = Target(text: text, phrases: [phrase])
            longestKey = max(longestKey, key.count)
        } else if targets[key]?.text == text {
            targets[key]?.phrases.insert(phrase)
        }
    }

    /// "@name" or ".NET" can't be matched by its letters alone: every "net" would turn into ".NET".
    private static func isPlain(_ text: String) -> Bool {
        guard let first = text.first, let last = text.last else { return false }
        return TranscriptWords.isWordCharacter(first) && (TranscriptWords.isWordCharacter(last) || "+#".contains(last))
    }

    // MARK: Applying

    func apply(to text: String) -> String {
        let replaced = pass(over: text)
        // An alias can complete a longer entry: "row blocks studio" → "Roblox studio" → "Roblox Studio".
        return replaced == text ? text : pass(over: replaced)
    }

    private func pass(over text: String) -> String {
        guard !isEmpty, !text.isEmpty else { return text }
        let transcript = TranscriptWords(text)
        return transcript.replacing(matches(in: transcript).map { ($0.edit, $0.text) })
    }

    /// Every dictionary phrase in the transcript, longest first at each position, already-correct
    /// ones included.
    func matches(in transcript: TranscriptWords) -> [Match] {
        var matches: [Match] = []
        var index = 0
        while index < transcript.words.count {
            if let match = longestMatch(in: transcript, at: index) {
                matches.append(match)
                index = match.words.upperBound
            } else {
                index += 1
            }
        }
        return matches
    }

    private func longestMatch(in transcript: TranscriptWords, at start: Int) -> Match? {
        var best: Match?
        var parts: [String] = []
        var joined = ""
        var end = start
        repeat {
            let word = transcript.words[end]
            let first = transcript.words[start].range.lowerBound
            for ending in Self.endings(of: word) {
                guard let target = targets[joined + ending.stem], Self.allows(parts + [ending.stem], for: target) else { continue }
                let kept = String(transcript.characters[min(ending.stemEnd, word.range.upperBound)..<word.range.upperBound])
                let text = Self.spell(target.text, in: transcript, at: start) + kept
                best = Match(words: start..<end + 1, edit: first..<max(ending.stemEnd, word.range.upperBound), text: text)
                break
            }
            parts.append(word.fullKey)
            joined += word.fullKey
            end += 1
        } while joined.count < longestKey && transcript.isJoinedToNext(end - 1)
        return best
    }

    /// The ways the last word of a phrase can be read: as is, without its possessive, and without
    /// a plural ending. What's cut off stays in the text ("roblox's" → "Roblox's").
    private static func endings(of word: TranscriptWords.Word) -> [(stem: String, stemEnd: Int)] {
        let key = word.key
        var readings = [(stem: key, stemEnd: word.range.upperBound)]
        if !word.ending.isEmpty { readings.insert((word.fullKey, word.end), at: 0) }

        guard key.count > 3, key.hasSuffix("s"), !notPlurals.contains(key) else { return readings }
        let singular = key.dropLast()
        if !singular.hasSuffix("s") {
            readings.append((String(singular), word.range.upperBound - 1))
        }
        if singular.hasSuffix("e"), ["x", "s", "z", "ch", "sh"].contains(where: singular.dropLast().hasSuffix) {
            readings.append((String(singular.dropLast()), word.range.upperBound - 2))
        }
        return readings
    }

    /// Splitting a word differently from the dictionary is fine, except where that would swallow
    /// "I" or "a": "I message her" isn't "iMessage her". Spelled-out letters ("A P I") are.
    private static func allows(_ parts: [String], for target: Target) -> Bool {
        guard parts.count > 1, parts.contains("a") || parts.contains("i") else { return true }
        return parts.allSatisfy { $0.count == 1 } || target.phrases.contains(parts.joined(separator: " "))
    }

    /// Dictionary words in all lowercase still get a capital at the start of a sentence.
    static func spell(_ text: String, in transcript: TranscriptWords, at word: Int) -> String {
        guard text == text.lowercased(), let first = text.first,
              transcript.characters[transcript.words[word].range.lowerBound].isUppercase,
              transcript.startsSentence(word)
        else { return text }
        return first.uppercased() + text.dropFirst()
    }
}
