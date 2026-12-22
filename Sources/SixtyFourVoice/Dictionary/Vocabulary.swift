/// The dictionary's enabled words, prepared for matching against transcripts.
struct Vocabulary: Sendable {
    let replacer: DictionaryReplacer
    let finder: SoundAlikeFinder

    init(_ entries: [DictionaryEntry] = []) {
        replacer = DictionaryReplacer(entries)
        finder = SoundAlikeFinder(entries)
    }
}
