import Foundation

/// A rough spelling of how an English word sounds: consonants by class, every vowel run as "a".
/// "cubernetis" and "Kubernetes" both become "kabarnatas"; "knight" and "nite" both become "nat".
struct SoundKey: Equatable, Sendable {
    let sounds: [UInt8]

    init(_ phrase: String) {
        sounds = TranscriptWords(phrase).words.flatMap { Self.sounds(of: $0.fullKey) }
    }

    init(word: String) {
        sounds = Self.sounds(of: word)
    }

    init(joining keys: ArraySlice<SoundKey>) {
        sounds = keys.flatMap(\.sounds)
    }

    private static func sounds(of word: String) -> [UInt8] {
        let folded = word.folding(options: [.diacriticInsensitive, .caseInsensitive], locale: nil)
        let text = Array(folded.utf8).filter { (97...122).contains($0) || (48...57).contains($0) }
        var output: [UInt8] = []
        var index = 0

        func at(_ position: Int) -> UInt8 { text.indices.contains(position) ? text[position] : 0 }
        func isVowel(_ letter: UInt8) -> Bool { "aeiou".utf8.contains(letter) }
        func append(_ sounds: String) {
            for sound in sounds.utf8 where output.last != sound { output.append(sound) }
        }

        while index < text.count {
            let letter = text[index]
            let next = at(index + 1)
            if isVowel(letter) || (letter == UInt8(ascii: "y") && index > 0) {
                let start = index
                repeat { index += 1 } while isVowel(at(index)) || at(index) == UInt8(ascii: "y")
                    || ("wh".utf8.contains(at(index)) && !isVowel(at(index + 1)))
                let isSilentE = index == text.count && index - start == 1 && letter == UInt8(ascii: "e") && output.count > 1
                if !isSilentE { append("a") }
                continue
            }
            let isSoft = "eiy".utf8.contains(next)
            var length = 1
            switch (Character(UnicodeScalar(letter)), Character(UnicodeScalar(next))) {
            case ("p", "h"): append("f"); length = 2
            case ("c", "k"): append("k"); length = 2
            case ("q", "u"): append("kw"); length = 2
            case ("c", "h"), ("s", "h"): append("C"); length = 2
            case ("t", "c") where at(index + 2) == UInt8(ascii: "h"): append("C"); length = 3
            case ("t", "h"): append("t"); length = 2
            case ("g", "h"): append(index > 0 ? "" : "g"); length = 2
            case ("w", "h"): append("w"); length = 2
            case ("k", "n") where index == 0, ("g", "n") where index == 0: append("n"); length = 2
            case ("w", "r") where index == 0: append("r"); length = 2
            case ("d", "g"): append("j"); length = 2
            case ("c", _): append(isSoft ? "s" : "k")
            case ("g", _): append(isSoft ? "j" : "g")
            case ("x", _): append("ks")
            case ("z", _): append("s")
            case ("q", _): append("k")
            default: append(String(UnicodeScalar(letter)))
            }
            index += length
        }
        return output
    }

    // MARK: Similarity

    /// 1 for the same sounds, 0 for nothing in common. Vowels and close consonants (b/p, d/t)
    /// count half.
    func similarity(to other: SoundKey) -> Double {
        let longest = max(sounds.count, other.sounds.count)
        guard longest > 0 else { return 0 }
        let distance = editDistance(sounds, other.sounds, insert: Self.insertCost, substitute: Self.substituteCost)
        return 1 - Double(distance) / Double(2 * longest)
    }

    private static let closeSounds: Set<[UInt8]> = Set(
        ["td", "pb", "kg", "fv", "jC", "mn", "sC", "sj", "lr", "ks", "vb", "tC", "gj"].flatMap { pair in
            [Array(pair.utf8), Array(pair.utf8.reversed())]
        }
    )

    /// `closeSounds` as a table, since this runs for every pair of letters.
    private static let substitutionCosts: [Int] = {
        var costs = [Int](repeating: 2, count: 128 * 128)
        for sound in 0..<128 { costs[sound * 128 + sound] = 0 }
        for pair in closeSounds { costs[Int(pair[0]) * 128 + Int(pair[1])] = 1 }
        return costs
    }()

    private static func insertCost(_ sound: UInt8) -> Int {
        sound == UInt8(ascii: "a") || sound == UInt8(ascii: "h") ? 1 : 2
    }

    private static func substituteCost(_ a: UInt8, _ b: UInt8) -> Int {
        substitutionCosts[Int(a) * 128 + Int(b)]
    }
}

/// Weighted Levenshtein distance.
@inline(__always)
func editDistance(
    _ a: [UInt8], _ b: [UInt8], insert: (UInt8) -> Int, substitute: (UInt8, UInt8) -> Int
) -> Int {
    withUnsafeTemporaryAllocation(of: Int.self, capacity: b.count + 1) { row in
        row[0] = 0
        for j in 0..<b.count { row[j + 1] = row[j] + insert(b[j]) }
        for x in a {
            var diagonal = row[0]
            row[0] += insert(x)
            for j in 0..<b.count {
                let above = row[j + 1]
                row[j + 1] = min(above + insert(x), row[j] + insert(b[j]), diagonal + substitute(x, b[j]))
                diagonal = above
            }
        }
        return row[b.count]
    }
}
