import Foundation

/// Decides when the live preview is worth another run: only after something new was said, and
/// never so often that recognition keeps the Neural Engine busy on slower Macs.
struct PreviewPacer {
    /// How long to wait before asking again.
    private(set) var delay: Duration = poll

    private static let poll = Duration.milliseconds(200)
    private static let shortestInterval = Duration.milliseconds(700)
    private static let longestInterval = Duration.seconds(3)
    /// Recognition may take up to 1/8 of the time.
    private static let restPerRun = 7

    /// Parakeet needs a moment of audio to make sense of.
    private static let minimumDuration = 0.6
    /// A word's ending can be missing from a preview that stopped right after it.
    private static let overlap = 0.3
    /// In loud rooms speech may not stand out, so refresh now and then regardless.
    private static let longestSkip = 3.0

    /// Seconds of the recording that the last preview covered.
    private var covered = 0.0
    /// The quietest moment so far, taken as the room's noise.
    private var noise = Float.infinity

    /// `newest` returns the last given number of seconds of the recording.
    mutating func shouldRun(at duration: Double, newest: (Double) -> [Float]) -> Bool {
        delay = Self.poll
        guard duration > Self.minimumDuration else { return false }
        let hasSpeech = hasSpeech(newest(duration - covered + Self.overlap))
        return hasSpeech || duration - covered >= Self.longestSkip
    }

    mutating func didRun(covering duration: Double, taking time: Duration) {
        covered = duration
        delay = min(max(Self.shortestInterval, time * Self.restPerRun), Self.longestInterval)
    }

    private mutating func hasSpeech(_ samples: [Float]) -> Bool {
        let blockSize = 320  // 20 ms
        var loudest: Float = 0
        for start in stride(from: 0, through: samples.count - blockSize, by: blockSize) {
            var energy: Float = 0
            for index in start..<start + blockSize { energy += samples[index] * samples[index] }
            let level = (energy / Float(blockSize)).squareRoot()
            loudest = max(loudest, level)
            noise = min(noise, level)
        }
        // 12 dB over the noise, and more than a silent mic's hiss.
        return loudest > max(noise * 4, 0.0015)
    }
}
