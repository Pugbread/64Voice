import FluidAudio
import Foundation

/// The small second model (98 MB) that checks dictionary words against the audio. Loaded only
/// while the dictionary has words in it.
///
/// Dictation never waits for it: until it's ready, dictionary words are only matched by spelling.
@MainActor
final class BoosterModel: ObservableObject {
    enum State: Equatable {
        case off
        case downloading(Double)
        case loading
        case ready
        case failed(String)
    }

    @Published private(set) var state: State = .off
    private(set) var booster: VocabularyBooster?
    private var loadTask: Task<Void, Never>?
    /// Identifies the load in progress; a load that was switched off can't act when it finishes.
    private var loadID: UUID?

    /// Loads or unloads the model. Cheap when nothing changes.
    func setNeeded(_ needed: Bool) {
        if needed {
            if state == .off { startLoading() }
        } else if state != .off {
            loadID = nil
            booster = nil
            state = .off
        }
    }

    func retry() {
        guard case .failed = state else { return }
        startLoading()
    }

    /// Waits for a load in progress. For command-line runs; dictation doesn't wait.
    func finishLoading() async {
        await loadTask?.value
    }

    private func startLoading() {
        let id = UUID()
        loadID = id
        state = .loading
        loadTask = Task {
            let result = await Task.detached(priority: .userInitiated) { () -> Result<VocabularyBooster, Error> in
                do {
                    return .success(try await Self.load { fraction in
                        guard self.loadID == id else { return }
                        self.state = fraction < 1 ? .downloading(fraction) : .loading
                    })
                } catch {
                    return .failure(error)
                }
            }.value
            guard loadID == id else { return }
            loadID = nil
            switch result {
            case .success(let booster):
                self.booster = booster
                state = .ready
            case .failure(let error):
                state = .failed(error.localizedDescription)
            }
        }
    }

    private nonisolated static func load(
        onProgress: @escaping @MainActor @Sendable (Double) -> Void
    ) async throws -> VocabularyBooster {
        let directory = CtcModels.defaultCacheDirectory(for: .ctc110m)
        let tokenizer = directory.appendingPathComponent("tokenizer.json")
        if !CtcModels.modelsExist(at: directory) || !FileManager.default.fileExists(atPath: tokenizer.path) {
            await onProgress(0)
            _ = try await ModelHub.loadModels(
                CtcModelVariant.ctc110m.repo,
                modelNames: Array(ModelNames.CTC.requiredModels),
                directory: directory.deletingLastPathComponent(),
                progressHandler: { update in
                    guard case .downloading(_, let totalFiles) = update.phase, totalFiles > 0 else { return }
                    // Downloads are the first half of FluidAudio's progress, compiling the second.
                    let fraction = min(1, update.fractionCompleted / 0.5)
                    Task { @MainActor in onProgress(fraction) }
                }
            )
        }
        // Reads the files as they are, without going online. If they're damaged, FluidAudio's own
        // loader fetches them again.
        let models: CtcModels
        do {
            models = try await CtcModels.loadDirect(from: directory)
        } catch {
            models = try await CtcModels.downloadAndLoad()
        }
        let booster = VocabularyBooster(
            acoustics: CtcAcoustics(models: models), tokenizer: try await CtcTokenizer.load(from: directory)
        )
        // The first run is slow; pay for it now.
        _ = try await booster.acoustics.logProbs(for: [Float](repeating: 0, count: CtcAcoustics.windowSamples)[...])
        return booster
    }
}
