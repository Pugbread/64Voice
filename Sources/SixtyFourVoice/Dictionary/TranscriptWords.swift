import Foundation

/// A transcript split into words, with the rules for which neighbours can be read as one phrase.
struct TranscriptWords: Sendable {
    struct Word: Equatable, Sendable {
        /// Character offsets into `characters`, without any possessive or contraction ending.
        var range: Range<Int>
        /// Lowercased letters and digits.
        var key: String
        /// "'s", "'ll", ... as written, or "".
        var ending: String
        var end: Int { range.upperBound + ending.count }
        /// `key` with the ending's letters, so "that's" reads as "thats".
        var fullKey: String { key + ending.filter(\.isLetter).lowercased() }
    }

    let characters: [Character]
    private(set) var words: [Word] = []

    private static let endings: Set<String> = ["'s", "'d", "'ll", "'re", "'ve"]
    private static let joiners: Set<Character> = [",", "-", "\u{2010}", "\u{2011}", "_", "/", "&"]

    init(_ text: String) {
        characters = Array(text)
        var index = 0
        while index < characters.count {
            guard Self.isWordCharacter(characters[index]) else {
                index += 1
                continue
            }
            let start = index
            while index < characters.count, Self.isWordCharacter(characters[index]) || isSymbolSuffix(at: index, from: start) {
                index += 1
            }
            var word = Word(range: start..<index, key: String(characters[start..<index]).lowercased(), ending: "")
            if let ending = ending(at: index) {
                word.ending = ending
                index += ending.count
            }
            words.append(word)
        }
    }

    /// Whether nothing but spaces, commas, hyphens and the like separates this word from the next.
    func isJoinedToNext(_ index: Int, acrossCommas: Bool = true) -> Bool {
        guard index + 1 < words.count else { return false }
        let gap = characters[words[index].end..<words[index + 1].range.lowerBound]
        guard gap.count <= 3 else { return false }
        return gap.allSatisfy { character in
            switch character {
            // "Node.js", and initials with a space after them ("J. Smith").
            case ".": gap.count == 1 || words[index].range.count == 1
            case "'", "’": gap.count == 1
            case ",": acrossCommas
            default: character.isWhitespace || Self.joiners.contains(character)
            }
        }
    }

    /// True for the first word of the text and for words after . ! ? or a line break.
    func startsSentence(_ index: Int) -> Bool {
        var position = words[index].range.lowerBound - 1
        while position >= 0 {
            let character = characters[position]
            if ".!?\n".contains(character) { return true }
            if character.isLetter || character.isNumber || character == "," { return false }
            position -= 1
        }
        return true
    }

    /// Returns the text with each range swapped for its replacement. Ranges must not overlap.
    func replacing(_ edits: [(range: Range<Int>, text: String)]) -> String {
        var output = ""
        var position = 0
        for edit in edits.sorted(by: { $0.range.lowerBound < $1.range.lowerBound }) {
            output.append(contentsOf: characters[position..<edit.range.lowerBound])
            output.append(edit.text)
            position = edit.range.upperBound
        }
        output.append(contentsOf: characters[position...])
        return output
    }

    static func isWordCharacter(_ character: Character) -> Bool {
        character.isLetter || character.isNumber
    }

    /// "C++" and "C#" are words; "1 + 1" isn't.
    private func isSymbolSuffix(at index: Int, from start: Int) -> Bool {
        index > start && (characters[index] == "+" || characters[index] == "#")
    }

    private func ending(at index: Int) -> String? {
        guard index < characters.count, characters[index] == "'" || characters[index] == "’" else { return nil }
        var end = index + 1
        while end < characters.count, Self.isWordCharacter(characters[end]) { end += 1 }
        let letters = String(characters[index + 1..<end])
        return Self.endings.contains("'" + letters.lowercased()) ? String(characters[index..<end]) : nil
    }
}
