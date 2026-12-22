import Accelerate
@preconcurrency import CoreML
import FluidAudio
import Foundation

/// Runs FluidAudio's parakeet-ctc-110m on a stretch of audio, to check how well a phrase fits it.
///
/// `CtcKeywordSpotter` runs the same model, but it moves audio and logits through Core ML one
/// boxed NSNumber at a time (~430,000 per window, ~100 ms). Accelerate does it in bulk, for the
/// same numbers in ~10 ms.
struct CtcAcoustics: Sendable {
    /// The model always hears 15 s.
    static let windowSamples = 240_000
    private static let samplesPerFrame = 1_280
    static let secondsPerFrame = Double(samplesPerFrame) / 16_000

    let models: CtcModels

    enum Failure: Error {
        case unexpectedModelOutput
    }

    /// Log-probabilities for up to 15 s of audio, one frame per 80 ms.
    func logProbs(for samples: ArraySlice<Float>) async throws -> CtcLogProbs {
        let mel = try await models.melSpectrogram.compatPrediction(
            from: MLDictionaryFeatureProvider(dictionary: ["audio": Self.window(filledWith: samples)]),
            options: MLPredictionOptions()
        )
        guard let features = mel.featureValue(for: "melspectrogram_features") else { throw Failure.unexpectedModelOutput }

        let flag = try MLMultiArray(shape: [1, 1, 1, 1], dataType: .float16)
        flag[0] = 1
        let output = try await models.encoder.compatPrediction(
            from: MLDictionaryFeatureProvider(dictionary: ["melspectrogram_features": features, "input_1": flag]),
            options: MLPredictionOptions()
        )
        guard let logits = output.featureValue(for: "ctc_head_raw_output")?.multiArrayValue,
              logits.shape.count == 4, logits.dataType == .float16
        else { throw Failure.unexpectedModelOutput }

        let spoken = (samples.count + Self.samplesPerFrame - 1) / Self.samplesPerFrame
        return CtcLogProbs(logits: logits, frames: min(spoken, logits.shape[3].intValue))
    }

    /// Repeats a short clip until the window is full. The model normalizes over the whole window,
    /// so padding with silence instead costs it the first and last words of a short clip.
    private static func window(filledWith samples: ArraySlice<Float>) throws -> MLMultiArray {
        let window = try MLMultiArray(shape: [NSNumber(value: windowSamples)], dataType: .float16)
        guard !samples.isEmpty else { throw Failure.unexpectedModelOutput }
        samples.withUnsafeBufferPointer { source in
            var filled = 0
            while filled < windowSamples {
                let count = min(source.count, windowSamples - filled)
                var from = vImage_Buffer(
                    data: UnsafeMutableRawPointer(mutating: source.baseAddress!),
                    height: 1, width: vImagePixelCount(count), rowBytes: count * MemoryLayout<Float>.stride
                )
                var to = vImage_Buffer(
                    data: window.dataPointer + filled * 2, height: 1, width: vImagePixelCount(count), rowBytes: count * 2
                )
                vImageConvert_PlanarFtoPlanar16F(&from, &to, 0)
                filled += count
            }
        }
        return window
    }
}

/// Per-frame log-probabilities over the CTC model's tokens.
struct CtcLogProbs: Sendable {
    /// `values[frame * tokens + token]`; the last token is the CTC blank.
    let values: [Float]
    let tokens: Int
    let frames: Int

    init(values: [Float], tokens: Int) {
        self.values = values
        self.tokens = tokens
        frames = values.count / tokens
    }

    /// From raw Float16 logits shaped [1, tokens, 1, time].
    init(logits: MLMultiArray, frames: Int) {
        let tokens = logits.shape[1].intValue
        let time = logits.shape[3].intValue
        let rowBytes = logits.strides[1].intValue * 2
        var byToken = [Float](repeating: 0, count: tokens * time)
        logits.withUnsafeBytes { raw in
            byToken.withUnsafeMutableBufferPointer { destination in
                var from = vImage_Buffer(
                    data: UnsafeMutableRawPointer(mutating: raw.baseAddress!),
                    height: vImagePixelCount(tokens), width: vImagePixelCount(time), rowBytes: rowBytes
                )
                var to = vImage_Buffer(
                    data: destination.baseAddress!,
                    height: vImagePixelCount(tokens), width: vImagePixelCount(time), rowBytes: time * MemoryLayout<Float>.stride
                )
                vImageConvert_Planar16FtoPlanarF(&from, &to, 0)
            }
        }
        var values = [Float](repeating: 0, count: tokens * time)
        vDSP_mtrans(byToken, 1, &values, 1, vDSP_Length(time), vDSP_Length(tokens))
        values.removeLast((time - frames) * tokens)

        // Log-softmax, frame by frame.
        var exponentials = [Float](repeating: 0, count: tokens)
        values.withUnsafeMutableBufferPointer { buffer in
            for frame in 0..<frames {
                let row = buffer.baseAddress! + frame * tokens
                var peak: Float = 0
                vDSP_maxv(row, 1, &peak, vDSP_Length(tokens))
                var shift = -peak
                vDSP_vsadd(row, 1, &shift, row, 1, vDSP_Length(tokens))
                var count = Int32(tokens)
                vvexpf(&exponentials, row, &count)
                var sum: Float = 0
                vDSP_sve(exponentials, 1, &sum, vDSP_Length(tokens))
                shift = -logf(sum)
                vDSP_vsadd(row, 1, &shift, row, 1, vDSP_Length(tokens))
            }
        }
        self.init(values: values, tokens: tokens)
    }

    /// Log-likelihood of the best CTC alignment of `phrase` anywhere inside `range`.
    func likelihood(of phrase: [Int], in range: Range<Int>) -> Double {
        let blank = tokens - 1
        guard !phrase.isEmpty, phrase.count <= range.count, phrase.allSatisfy({ (0..<blank).contains($0) }) else { return -.infinity }

        // States: blank, token, blank, token, ..., blank. The first blank is free, so the phrase
        // can start at any frame.
        let states = [blank] + phrase.flatMap { [$0, blank] }
        var scores = [Float](repeating: -.infinity, count: states.count)
        scores[0] = 0
        var best = -Float.infinity
        for frame in range {
            for state in stride(from: states.count - 1, to: 0, by: -1) {
                var previous = max(scores[state], scores[state - 1])
                // Different tokens may follow each other without a blank.
                if state >= 3, states[state] != blank, states[state] != states[state - 2] {
                    previous = max(previous, scores[state - 2])
                }
                scores[state] = previous + values[frame * tokens + states[state]]
            }
            best = max(best, scores[states.count - 1], scores[states.count - 2])
        }
        return Double(best)
    }
}
