import Foundation

/// A place where the transcript sounds like a dictionary word without being one.
struct SoundAlike: Equatable, Sendable {
    /// Indices into `TranscriptWords.words`.
    var words: Range<Int>
    /// The word as transcribed, e.g. "cubernetis".
    var heard: String
    /// The dictionary word, with a plural "s" if one was heard.
    var text: String
    /// Ways to say it: the word itself and the alias that matched best.
    var spoken: Set<String>
    /// 0...1, half spelling and half sound.
    var similarity: Double
    /// The recognizer's confidence in the least certain of the words.
    var confidence: Double
}

/// Finds misheard dictionary words by spelling and sound. Doesn't listen to the audio: that
/// check, and the decision, belong to `VocabularyBooster`.
struct SoundAlikeFinder: Sendable {
    /// How the decision weighs the evidence for "this was really the dictionary word":
    ///
    ///     similarity + confidenceWeight × (1 − confidence) + acousticWeight × acoustic ≥ threshold
    ///
    /// `acoustic` is how much better (log-likelihood) the audio fits the dictionary word than
    /// what was transcribed. Mangled names come out of the recognizer at 0.3–0.8 confidence and
    /// ordinary words near 1, so an ordinary word has to match on every count to be replaced.
    enum Tuning {
        static let threshold = 0.76
        static let minimumSimilarity = 0.6
        static let confidenceWeight = 0.2
        static let acousticWeight = 0.015
        static let acousticRange = -20.0...5.0
    }

    private struct Form: Sendable {
        let phrase: String
        let letters: [UInt8]
        let sounds: SoundKey
        let wordCount: Int
    }

    private struct Term: Sendable {
        let text: String
        /// The word itself, then its aliases. `plurals` pairs up with it, or is empty.
        let forms: [Form]
        let plurals: [Form]
    }

    /// Shorter words sound like too many other things.
    private static let minimumLetters = 3
    private static let longestSpan = 4
    /// Shorter words get no plural to sound like, and shorter aliases only count when heard exactly
    /// (`DictionaryReplacer`): too many ordinary words are one letter away.
    private static let minimumLettersForVariant = 5
    /// Words the recognizer gets right. At the edge of a span they belong to the sentence, not the name.
    private static let smallWords: Set<String> = [
        "a", "an", "and", "at", "for", "i", "in", "is", "it", "of", "on", "or", "so", "the", "to",
    ]

    private let terms: [Term]

    init(_ entries: [DictionaryEntry]) {
        terms = entries.filter(\.isEnabled).compactMap { entry in
            let forms = ([entry.text] + entry.aliases).map(Self.form)
            guard let word = forms.first, word.letters.count >= Self.minimumLetters else { return nil }
            let takesPlural = word.letters.count >= Self.minimumLettersForVariant
                && !["s", "x", "z", "ch", "sh"].contains(where: entry.text.lowercased().hasSuffix)
            let usable = [word] + forms.dropFirst().filter { $0.letters.count >= Self.minimumLettersForVariant }
            return Term(
                text: entry.text, forms: usable,
                plurals: takesPlural ? usable.map { Self.form($0.phrase + "s") } : []
            )
        }
    }

    var isEmpty: Bool { terms.isEmpty }

    private static func form(_ phrase: String) -> Form {
        let words = TranscriptWords(phrase).words
        return Form(
            phrase: phrase,
            letters: words.flatMap { Array($0.fullKey.utf8) },
            sounds: SoundKey(phrase),
            wordCount: words.count
        )
    }

    /// `confidence` has one value per word. Words in `skipping` are already right.
    func soundAlikes(in transcript: TranscriptWords, confidence: [Double], skipping: Set<Int>) -> [SoundAlike] {
        let words = transcript.words
        let letters = words.map { Array($0.fullKey.utf8) }
        let sounds = words.map { SoundKey(word: $0.fullKey) }
        // The last word of a phrase is compared without its possessive.
        let lastLetters = words.map { Array($0.key.utf8) }
        let lastSounds = words.map { SoundKey(word: $0.key) }

        var found: [SoundAlike] = []
        for start in words.indices where !skipping.contains(start) {
            var lowestConfidence = 1.0
            for end in start..<min(words.count, start + Self.longestSpan) {
                if end > start, skipping.contains(end) || !transcript.isJoinedToNext(end - 1, acrossCommas: false) { break }
                lowestConfidence = min(lowestConfidence, confidence[end])
                if end > start, Self.smallWords.contains(words[start].fullKey) || Self.smallWords.contains(words[end].key) { continue }

                func span(without dropped: Int? = nil) -> (letters: [UInt8], sounds: SoundKey) {
                    var spanLetters: [UInt8] = []
                    var spanSounds: [SoundKey] = []
                    for index in start...end where index != dropped {
                        spanLetters += index == end ? lastLetters[index] : letters[index]
                        spanSounds.append(index == end ? lastSounds[index] : sounds[index])
                    }
                    return (spanLetters, SoundKey(joining: spanSounds[...]))
                }

                let whole = span()
                let needed = max(
                    Tuning.minimumSimilarity,
                    Tuning.threshold - Tuning.confidenceWeight * (1 - lowestConfidence)
                        - Tuning.acousticWeight * Tuning.acousticRange.upperBound
                )
                for term in terms {
                    guard let best = Self.bestForm(of: term, for: whole, words: end - start + 1, atLeast: needed),
                          // Same letters, split so that it reads as something else ("I message").
                          best.form.letters != whole.letters
                    else { continue }
                    // "open row blocks" matches no better than "row blocks": every word has to help.
                    let isPadded = end > start && (start...end).contains { index in
                        Self.bestForm(of: term, for: span(without: index), words: end - start, atLeast: best.similarity) != nil
                    }
                    guard !isPadded else { continue }

                    let phrase = words[start...end].enumerated().map { offset, word in
                        String(transcript.characters[word.range.lowerBound..<(start + offset == end ? word.range.upperBound : word.end)])
                    }
                    let text = best.isPlural ? term.text + "s" : term.text
                    found.append(SoundAlike(
                        words: start..<end + 1, heard: phrase.joined(separator: " "), text: text,
                        spoken: [text, best.form.phrase], similarity: best.similarity, confidence: lowestConfidence
                    ))
                }
            }
        }
        return found
    }

    private static func bestForm(
        of term: Term, for span: (letters: [UInt8], sounds: SoundKey), words: Int, atLeast needed: Double
    ) -> (form: Form, isPlural: Bool, similarity: Double)? {
        var best: (form: Form, isPlural: Bool, similarity: Double)?
        func consider(_ form: Form, isPlural: Bool) {
            guard words <= form.wordCount + 2 else { return }
            let bar = best?.similarity ?? needed
            guard let similarity = similarity(of: span, to: form, atLeast: bar), best == nil || similarity > bar else { return }
            best = (form, isPlural, similarity)
        }
        term.forms.forEach { consider($0, isPlural: false) }
        if span.letters.last == UInt8(ascii: "s") {
            term.plurals.forEach { consider($0, isPlural: true) }
        }
        return best
    }

    private static func similarity(
        of span: (letters: [UInt8], sounds: SoundKey), to form: Form, atLeast needed: Double
    ) -> Double? {
        let shorter = min(span.letters.count, form.letters.count)
        let longer = max(span.letters.count, form.letters.count)
        // Even a perfect match of the shorter one can't get there.
        guard longer > 0, (Double(shorter) / Double(longer) + 1) / 2 >= needed, 2 * shorter > longer else { return nil }
        let distance = editDistance(span.letters, form.letters, insert: { _ in 1 }, substitute: { $0 == $1 ? 0 : 1 })
        let spelling = 1 - Double(distance) / Double(longer)
        guard (spelling + 1) / 2 >= needed else { return nil }
        let similarity = (spelling + span.sounds.similarity(to: form.sounds)) / 2
        return similarity >= needed ? similarity : nil
    }
}
