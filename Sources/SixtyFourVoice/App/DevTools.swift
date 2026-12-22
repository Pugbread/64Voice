import AppKit
import FluidAudio
import Foundation
import SwiftUI

/// Developer entry points used from the command line.
@MainActor
enum DevTools {
    /// Starts the command-line tool named in `arguments`, if any. It exits when it's done:
    ///
    ///     64Voice --transcribe a.wav b.wav … [--dictionary words.json]
    ///     64Voice --benchmark speech.wav [--dictionary words.json]
    ///     64Voice --render-dictionary page.png [--dictionary words.json]
    ///
    /// Without `--dictionary` the dictionary is empty. The user's own is never touched.
    static func startCommand(_ arguments: [String]) -> Bool {
        let commands: [String: ([URL]) async throws -> Void] = [
            "--transcribe": transcribe, "--benchmark": benchmark, "--render-dictionary": renderDictionary,
        ]
        guard let command = arguments.lazy.compactMap({ commands[$0] }).first else { return false }

        var files: [URL] = []
        DictionaryStore.location = nil
        var rest = arguments.dropFirst()
        while let argument = rest.popFirst() {
            if argument == "--dictionary", let path = rest.popFirst() {
                DictionaryStore.location = URL(fileURLWithPath: path)
            } else if commands[argument] == nil {
                files.append(URL(fileURLWithPath: argument))
            }
        }
        Task { @MainActor in
            do {
                try await command(files)
                exit(0)
            } catch {
                print("error: \(error.localizedDescription)")
                exit(1)
            }
        }
        return true
    }

    private static func prepareEngine() async throws {
        if let problem = DictionaryStore.shared.problem {
            throw TranscriptionError.notReady("dictionary: \(problem)")
        }
        let engine = TranscriptionEngine.shared
        await engine.prepare()
        await engine.boosterModel.finishLoading()
        if case .failed(let message) = engine.boosterModel.state { print("dictionary model failed: \(message)") }
    }

    /// One line per file: name, milliseconds, transcript.
    private static func transcribe(_ files: [URL]) async throws {
        try await prepareEngine()
        for file in files {
            let samples = try AudioConverter().resampleAudioFile(file)
            let start = ContinuousClock.now
            let text = try await TranscriptionEngine.shared.transcribe(samples)
            print("\(file.lastPathComponent)\t\(milliseconds(since: start))\t\(text)")
        }
    }

    /// Release-to-text time for 3, 15 and 60 s cut from the given speech, alone and with a live
    /// preview under way when the recording ends.
    private static func benchmark(_ files: [URL]) async throws {
        let engine = TranscriptionEngine.shared
        let speech = try files.flatMap { try AudioConverter().resampleAudioFile($0) }
        guard !speech.isEmpty else { return }
        try await prepareEngine()
        for seconds in [3, 15, 60] {
            let samples = (0..<seconds * 16_000).map { speech[$0 % speech.count] }
            var alone: [String] = [], duringPreview: [String] = []
            for run in 0..<25 {
                var start = ContinuousClock.now
                _ = try await engine.transcribe(samples)
                if run >= 5 { alone.append(milliseconds(since: start)) }

                let preview = Task { try await engine.preview(Array(samples.suffix(12 * 16_000))) }
                try await Task.sleep(for: .milliseconds(run * 3))
                start = ContinuousClock.now
                preview.cancel()
                _ = try await engine.transcribe(samples)
                if run >= 5 { duringPreview.append(milliseconds(since: start)) }
            }
            print("\(seconds) s: \(summary(alone)); preview in flight: \(summary(duringPreview))")
        }
    }

    /// Saves pictures of Settings › Dictionary, light and dark, from windows placed off screen.
    private static func renderDictionary(_ files: [URL]) async throws {
        guard let file = files.first else { return }
        let navigation = SettingsNavigation()
        navigation.page = .dictionary
        for (appearance, suffix) in [(NSAppearance.Name.aqua, ""), (.darkAqua, "-dark")] {
            let window = NSWindow(contentViewController: NSHostingController(rootView: SettingsView(navigation: navigation)))
            window.appearance = NSAppearance(named: appearance)
            window.styleMask = [.titled, .closable, .miniaturizable, .fullSizeContentView]
            window.setFrameOrigin(NSPoint(x: -20_000, y: -20_000))
            window.orderBack(nil)
            try await Task.sleep(for: .seconds(1))

            let output = file.deletingPathExtension().path + suffix + ".png"
            guard let image = picture(of: window) else { return print("no picture") }
            try NSBitmapImageRep(cgImage: image).representation(using: .png, properties: [:])?.write(to: URL(fileURLWithPath: output))
            print(output)
            window.close()
        }
    }

    /// `cacheDisplay` leaves out what SwiftUI draws inside scroll views, and ScreenCaptureKit wants
    /// a permission. This call needs none for the app's own windows, but the SDK hides it.
    private static func picture(of window: NSWindow) -> CGImage? {
        typealias CreateImage = @convention(c) (CGRect, UInt32, CGWindowID, UInt32) -> Unmanaged<CGImage>?
        guard let symbol = dlsym(UnsafeMutableRawPointer(bitPattern: -2), "CGWindowListCreateImage") else { return nil }
        let includingWindow: UInt32 = 1 << 3, ignoringShadow: UInt32 = 1 << 0
        return unsafeBitCast(symbol, to: CreateImage.self)(.null, includingWindow, CGWindowID(window.windowNumber), ignoringShadow)?
            .takeRetainedValue()
    }

    private static func milliseconds(since start: ContinuousClock.Instant) -> String {
        String(format: "%.1f", (ContinuousClock.now - start) / .milliseconds(1))
    }

    private static func summary(_ times: [String]) -> String {
        let sorted = times.compactMap(Double.init).sorted()
        return "median \(sorted[sorted.count / 2]) ms, worst \(sorted[sorted.count - 1]) ms"
    }

    /// `64Voice --demo-overlay`: plays every notch state at the cursor, then quits.
    static func runOverlayDemo() {
        let overlay = OverlayController.shared
        let words = "this is a quick demo of the notch flying into the emptiest space next to your cursor".split(separator: " ")
        overlay.show(phase: .listening)

        Task { @MainActor in
            let start = Date()
            var shown = 0
            while Date().timeIntervalSince(start) < 4.5 {
                let t = Date().timeIntervalSince(start)
                overlay.setLevel(Float(0.35 + 0.35 * sin(t * 9) * sin(t * 2.3)).clamped)
                let target = min(words.count, Int(t * 3.5))
                if target != shown {
                    shown = target
                    overlay.setTranscript(words.prefix(shown).joined(separator: " "))
                }
                try? await Task.sleep(for: .milliseconds(16))
            }
            overlay.setPhase(.transcribing)
            try? await Task.sleep(for: .seconds(1.2))
            overlay.setPhase(.done)
            overlay.hide(after: 0.6)
            try? await Task.sleep(for: .seconds(1.6))
            overlay.show(phase: .error("Mic disconnected"))
            overlay.hide(after: 1.6)
            try? await Task.sleep(for: .seconds(2.4))
            NSApp.terminate(nil)
        }
    }
}

private extension Float {
    var clamped: Float { Swift.min(1, Swift.max(0, self)) }
}
