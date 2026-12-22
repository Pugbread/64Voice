import FluidAudio
import Foundation

/// Finds misheard dictionary words in a finished transcript and checks them against the audio.
///
/// FluidAudio's `VocabularyBoostingSession` does the same job, but above 10 words it only looks
/// at spelling and then lets almost any acoustic score through, ignores how sure the recognizer
/// was, and runs the CTC model over all the audio every time. This looks for sound-alikes first
/// and runs the model (FluidAudio's, ~10 ms per window) only when there are some.
struct VocabularyBooster: Sendable {
    let acoustics: CtcAcoustics
    let tokenizer: CtcTokenizer

    /// Audio around a word that may still belong to it, since word timings are approximate.
    private static let leadIn = 0.24
    private static let tail = 0.32

    /// Returns the transcript with misheard dictionary words corrected.
    func boost(
        _ transcript: TimedTranscript, samples: [Float], vocabulary: Vocabulary
    ) async throws -> String {
        let done = Set(vocabulary.replacer.matches(in: transcript.words).flatMap(\.words))
        let candidates = vocabulary.finder.soundAlikes(in: transcript.words, confidence: transcript.confidence, skipping: done)
        guard !candidates.isEmpty else { return transcript.text }

        let windows = Self.windows(for: candidates, in: transcript, sampleCount: samples.count)
        let scored = try await withThrowingTaskGroup(of: [Scored].self) { group in
            for window in windows {
                group.addTask { try await score(window, in: transcript, samples: samples) }
            }
            return try await group.reduce(into: []) { $0 += $1 }
        }

        // Where candidates overlap, the best one wins.
        var taken = Set<Int>()
        var edits: [(range: Range<Int>, text: String)] = []
        let best = scored.filter { $0.score >= SoundAlikeFinder.Tuning.threshold }.sorted { $0.score > $1.score }
        for (candidate, _) in best where taken.isDisjoint(with: candidate.words) {
            taken.formUnion(candidate.words)
            let words = transcript.words.words
            let range = words[candidate.words.lowerBound].range.lowerBound..<words[candidate.words.upperBound - 1].range.upperBound
            edits.append((range, DictionaryReplacer.spell(candidate.text, in: transcript.words, at: candidate.words.lowerBound)))
        }
        return transcript.words.replacing(edits)
    }

    // MARK: Scoring

    private typealias Scored = (candidate: SoundAlike, score: Double)
    private typealias Window = (samples: Range<Int>, candidates: [SoundAlike])

    private func score(_ window: Window, in transcript: TimedTranscript, samples: [Float]) async throws -> [Scored] {
        typealias Tuning = SoundAlikeFinder.Tuning
        let logProbs = try await acoustics.logProbs(for: samples[window.samples])
        let offset = Double(window.samples.lowerBound) / 16_000
        return window.candidates.map { candidate in
            let time = transcript.time(of: candidate.words)
            let gain = acousticGain(
                for: candidate, in: logProbs, from: time.lowerBound - Self.leadIn - offset, to: time.upperBound + Self.tail - offset
            )
            let acoustic = min(max(gain, Tuning.acousticRange.lowerBound), Tuning.acousticRange.upperBound)
            let score = candidate.similarity + Tuning.confidenceWeight * (1 - candidate.confidence) + Tuning.acousticWeight * acoustic
            return (candidate, score)
        }
    }

    /// Splits candidates into as few 15 s stretches of audio as will cover them.
    private static func windows(
        for candidates: [SoundAlike], in transcript: TimedTranscript, sampleCount: Int
    ) -> [Window] {
        let length = CtcAcoustics.windowSamples
        guard sampleCount > length else { return [(0..<sampleCount, candidates)] }

        let limit = Double(length) / 16_000 - 1
        var groups: [(time: Range<Double>, candidates: [SoundAlike])] = []
        for candidate in candidates.sorted(by: { $0.words.lowerBound < $1.words.lowerBound }) {
            let time = transcript.time(of: candidate.words)
            if let last = groups.last, max(last.time.upperBound, time.upperBound) - last.time.lowerBound <= limit {
                groups[groups.count - 1].time = last.time.lowerBound..<max(last.time.upperBound, time.upperBound)
                groups[groups.count - 1].candidates.append(candidate)
            } else {
                groups.append((time, [candidate]))
            }
        }
        return groups.map { group in
            let center = Int((group.time.lowerBound + group.time.upperBound) / 2 * 16_000)
            let start = min(max(0, center - length / 2), sampleCount - length)
            return (start..<start + length, group.candidates)
        }
    }

    /// How much better the audio fits the dictionary word than what was transcribed, as a
    /// difference of log-likelihoods. 0 when it can't tell: the model spells numbers out.
    private func acousticGain(for candidate: SoundAlike, in logProbs: CtcLogProbs, from start: Double, to end: Double) -> Double {
        guard !candidate.heard.contains(where: \.isNumber), !candidate.text.contains(where: \.isNumber) else { return 0 }
        let first = max(0, Int(start / CtcAcoustics.secondsPerFrame))
        let last = min(logProbs.frames, Int(end / CtcAcoustics.secondsPerFrame) + 1)
        guard first < last else { return 0 }

        func fit(_ phrase: String) -> Double {
            let spellings = Set(tokenizer.encodeVariants(phrase) + tokenizer.encodeVariants(phrase.lowercased()))
            return spellings.map { logProbs.likelihood(of: $0, in: first..<last) }.max() ?? -.infinity
        }
        let gain = (candidate.spoken.map(fit).max() ?? -.infinity) - fit(candidate.heard)
        return gain.isNaN ? 0 : gain
    }
}

/// A transcript whose words know when they were said and how sure the recognizer was.
struct TimedTranscript: Sendable {
    let text: String
    let words: TranscriptWords
    /// One value per word in `words`.
    let confidence: [Double]
    private let times: [Range<Double>]

    /// nil if the timings don't line up with the text.
    init?(_ result: ASRResult) {
        var spoken: [(text: String, time: Range<Double>, confidence: Double)] = []
        for token in result.tokenTimings ?? [] {
            if isWordBoundary(token.token) || spoken.isEmpty {
                let time = token.startTime..<max(token.startTime, token.endTime)
                spoken.append((stripWordBoundaryPrefix(token.token), time, Double(token.confidence)))
            } else {
                let word = spoken[spoken.count - 1]
                spoken[spoken.count - 1] = (
                    word.text + token.token,
                    word.time.lowerBound..<max(word.time.upperBound, token.endTime),
                    min(word.confidence, Double(token.confidence))
                )
            }
        }
        spoken.removeAll { $0.text.isEmpty }
        text = spoken.map(\.text).joined(separator: " ")
        guard !spoken.isEmpty, text == result.text.split(separator: " ").joined(separator: " ") else { return nil }

        words = TranscriptWords(text)
        var index = 0
        var end = spoken[0].text.count
        var times: [Range<Double>] = []
        var confidence: [Double] = []
        for word in words.words {
            while word.range.lowerBound >= end, index + 1 < spoken.count {
                index += 1
                end += 1 + spoken[index].text.count
            }
            times.append(spoken[index].time)
            confidence.append(spoken[index].confidence)
        }
        self.times = times
        self.confidence = confidence
    }

    func time(of words: Range<Int>) -> Range<Double> {
        times[words.lowerBound].lowerBound..<max(times[words.lowerBound].upperBound, times[words.upperBound - 1].upperBound)
    }
}
