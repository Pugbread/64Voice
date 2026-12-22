import Foundation
import Testing
@testable import SixtyFourVoice

@Suite("Sound-alikes")
struct SoundAlikeTests {
    private let finder = SoundAlikeFinder([
        DictionaryEntry(text: "Roblox"),
        DictionaryEntry(text: "Kubernetes"),
        DictionaryEntry(text: "webhook"),
        DictionaryEntry(text: "Go"),
    ])

    private func find(_ text: String, confidence: Double = 0.5) -> [String] {
        let words = TranscriptWords(text)
        let found = finder.soundAlikes(in: words, confidence: words.words.map { _ in confidence }, skipping: [])
        return found.map { "\($0.heard) → \($0.text)" }
    }

    @Test("Finds misheard words, whole phrases only, without neighbours that add nothing")
    func finds() {
        #expect(find("open row blocks today") == ["row blocks → Roblox"])
        #expect(find("a cubernetis cluster") == ["cubernetis → Kubernetes"])
        #expect(find("two web hucks") == ["web hucks → webhooks"])
    }

    @Test("Ordinary words aren't candidates")
    func ordinaryWords() {
        #expect(find("the rocks blocked the road so we go back", confidence: 1).isEmpty)
        #expect(find("a row. Blocks fell", confidence: 1).isEmpty)
    }

    @Test("Stops at commas and leaves the sentence's small words alone")
    func edges() {
        #expect(find("in a row, blocks fell").isEmpty)
        #expect(find("cubernetis in a cluster") == ["cubernetis → Kubernetes"])
    }

    @Test("Short words get no plural, and short aliases no sound-alikes")
    func shortWords() {
        let finder = SoundAlikeFinder([DictionaryEntry(text: "Rune"), DictionaryEntry(text: "Zyx", aliases: ["zick"])])
        let found = finder.soundAlikes(in: TranscriptWords("he runs sick"), confidence: [0.5, 0.5, 0.5], skipping: [])
        #expect(!found.contains { $0.text == "Runes" || $0.heard == "sick" })
    }

    @Test("Sound keys ignore how a sound is spelled")
    func soundKeys() {
        #expect(SoundKey("quick phone") == SoundKey("kwik fone"))
        #expect(SoundKey("knight") == SoundKey("nite"))
        #expect(SoundKey("cubernetis") == SoundKey("Kubernetes"))
        #expect(SoundKey("Zoë") == SoundKey("zoe"))
        #expect(SoundKey("cat").similarity(to: SoundKey("cat")) == 1)
        #expect(SoundKey("cat").similarity(to: SoundKey("cad")) > SoundKey("cat").similarity(to: SoundKey("cars")))
    }
}

@Suite("CTC alignment")
struct CtcLogProbsTests {
    /// Three tokens (a, b, blank); each frame strongly favours one.
    private func logProbs(_ frames: [Int]) -> CtcLogProbs {
        CtcLogProbs(values: frames.flatMap { best in (0..<3).map { $0 == best ? -0.1 : -5 } }, tokens: 3)
    }

    @Test("Finds a phrase anywhere, and needs a blank between repeated tokens")
    func alignment() {
        #expect(abs(logProbs([2, 0, 1, 2]).likelihood(of: [0, 1], in: 0..<4) - -0.2) < 0.001)
        #expect(abs(logProbs([0, 2, 0]).likelihood(of: [0, 0], in: 0..<3) - -0.3) < 0.001)
        #expect(logProbs([0, 0, 0]).likelihood(of: [0, 0], in: 0..<3) < -5)
        #expect(logProbs([0]).likelihood(of: [0, 1], in: 0..<1) == -.infinity)
    }
}

@Suite("Live preview pacing")
struct PreviewPacerTests {
    private func noise(_ seconds: Double, level: Float) -> [Float] {
        (0..<Int(seconds * 16_000)).map { $0 % 2 == 0 ? level : -level }
    }

    @Test("Runs for new speech and skips silence")
    func skipsSilence() {
        var pacer = PreviewPacer()
        let recording = noise(1, level: 0.002) + noise(1, level: 0.05) + noise(5, level: 0.002)
        func shouldRun(at time: Double) -> Bool {
            pacer.shouldRun(at: time) { Array(recording[..<Int(time * 16_000)].suffix(Int($0 * 16_000))) }
        }
        #expect(!shouldRun(at: 0.5))
        #expect(!shouldRun(at: 0.9))
        #expect(shouldRun(at: 1.5))
        pacer.didRun(covering: 1.5, taking: .milliseconds(50))
        #expect(shouldRun(at: 2.2))
        pacer.didRun(covering: 2.4, taking: .milliseconds(50))
        #expect(!shouldRun(at: 3.2))
        #expect(shouldRun(at: 5.5), "refreshes now and then in case the speech is too quiet to notice")
    }

    @Test("Waits longer on slower Macs")
    func adaptsToSpeed() {
        var pacer = PreviewPacer()
        pacer.didRun(covering: 1, taking: .milliseconds(50))
        #expect(pacer.delay == .milliseconds(700))
        pacer.didRun(covering: 1, taking: .milliseconds(200))
        #expect(pacer.delay == .milliseconds(1_400))
        pacer.didRun(covering: 1, taking: .seconds(5))
        #expect(pacer.delay == .seconds(3))
    }
}
