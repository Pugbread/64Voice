@preconcurrency import AVFoundation
import Combine
import CoreAudio
import Foundation

enum AudioRecorderError: LocalizedError {
    case microphoneAccessDenied
    case microphoneAccessNotDetermined
    case noInputDevice
    case inputNotReady(device: String)
    case engineStartFailed(device: String, reason: String)

    var errorDescription: String? {
        switch self {
        case .microphoneAccessDenied:
            "Microphone access is off for 64Voice. Turn it on in System Settings › Privacy & Security › Microphone."
        case .microphoneAccessNotDetermined:
            "64Voice needs microphone access. Allow it in the system prompt, then try again."
        case .noInputDevice:
            "No microphone is connected."
        case .inputNotReady(let device):
            "\(device) isn't ready yet. Try again in a moment."
        case .engineStartFailed(let device, let reason):
            "Couldn't start recording from \(device): \(reason)"
        }
    }
}

/// Records from the pinned microphone (or the system default when it's missing) into a
/// 16 kHz mono Float32 buffer.
///
/// Only the resolved input device is opened, directly through CoreAudio, and only while
/// recording. No other device is touched, so e.g. AirPods playing music stay in their
/// high-quality profile while you dictate into the MacBook mic. The system default input is
/// never changed.
///
/// After `onInterruption` fires, capture has stopped but the session stays open
/// (`isRecording` is still true) so `stop()` returns everything captured so far.
@MainActor
final class AudioRecorder {
    /// Main thread, up to 60 Hz while recording, normalized 0...1.
    var onLevel: ((Float) -> Void)?
    /// Main thread. The device vanished or capture failed mid-recording.
    var onInterruption: ((String) -> Void)?

    private(set) var isRecording = false
    private(set) var activeDeviceName: String?
    var isPrepared: Bool { prepared != nil }
    /// Diagnostics: the device's native input format for the current recording.
    private(set) var activeFormatDescription: String?

    nonisolated var capturedDuration: Double {
        Double(store.count) / captureSampleRate
    }

    private nonisolated let store = SampleStore()
    private let meter = LevelMeter()

    private var capture: CoreAudioInputCapture?
    private var sink: CaptureSink?
    private var prepared: PreparedCapture?
    private let prepareQueue = DispatchQueue(label: "64Voice.capture.prepare", qos: .userInteractive)
    /// Tells events of the running capture (`captureGeneration`, 0 when stopped) from older ones.
    private var captureGeneration = 0
    private var lastGeneration = 0
    private var deviceListObserver: AnyCancellable?
    private var activeDevice: AudioInputDevice?
    private var isCapturing = false
    private var restartCount = 0
    private var captureStartUptime: TimeInterval = 0

    private var levelTimer: Timer?
    private var levelPlayback = LevelPlayback(now: 0)

    init() {}

    // MARK: - Public API

    /// Registers with the device ahead of `start`, off the main thread. Nothing is opened: no IO runs and
    /// the mic indicator stays off. CoreAudio needs 10-17 ms for this, which `start` then doesn't.
    /// Follow with `start` or `discardPrepared`.
    func prepare(preferredUID: String?) {
        guard !isRecording, prepared == nil, PermissionsManager.shared.microphone == .granted,
              let device = AudioDeviceManager.shared.resolvedInput(preferredUID: preferredUID)
        else { return }
        let generation = nextGeneration()
        prepared = PreparedCapture(
            deviceID: device.id, generation: generation, sink: CaptureSink(store: store, meter: meter),
            queue: prepareQueue, onEvent: Self.makeEventHandler(self, generation: generation))
    }

    func discardPrepared() {
        prepared?.discard()
        prepared = nil
    }

    /// Starts recording. Throws `AudioRecorderError` if mic access is missing or the device
    /// can't start. Does nothing if a recording is already in progress.
    func start(preferredUID: String?) throws {
        guard !isRecording else { return }
        try Self.checkMicrophoneAccess()

        let devices = AudioDeviceManager.shared
        var device = devices.resolvedInput(preferredUID: preferredUID)
        if device.map({ !CoreAudioDevices.isAlive($0.id) }) ?? true {
            // A listener notification may still be queued behind us; re-read before giving up.
            devices.refresh()
            device = devices.resolvedInput(preferredUID: preferredUID)
        }
        guard let device else { throw AudioRecorderError.noInputDevice }

        store.reset(reservingSeconds: 60)
        meter.reset()
        restartCount = 0

        var used = device
        do {
            try startCapture(on: device)
        } catch {
            // The pinned device refused to start (exclusive use by another app, exotic format):
            // record from the system default rather than not at all.
            guard let fallback = devices.systemDefaultInput, fallback.id != device.id,
                  (try? startCapture(on: fallback)) != nil
            else { throw error }
            NSLog("64Voice: %@ failed (%@); recording from %@", device.name, error.localizedDescription, fallback.name)
            used = fallback
        }

        activeDevice = used
        activeDeviceName = used.name
        isRecording = true
        isCapturing = true
        startLevelTimer()
        observeDeviceList()
    }

    /// Ends the session and returns all captured audio (16 kHz mono Float32).
    func stop() -> [Float] {
        endSession()
        return store.takeAll()
    }

    /// Ends the session and discards the audio.
    func cancel() {
        endSession()
        store.reset()
    }

    /// Copy of the newest `seconds` of audio. Safe from any thread.
    nonisolated func recentSamples(seconds: Double) -> [Float] {
        store.tail(Int(max(0, seconds) * captureSampleRate))
    }

    // MARK: - Capture

    private func startCapture(on device: AudioInputDevice) throws {
        if startPrepared(on: device) { return }
        let generation = nextGeneration()
        let sink = CaptureSink(store: store, meter: meter)
        let capture: CoreAudioInputCapture
        do {
            capture = try CoreAudioInputCapture(
                deviceID: device.id, sink: sink, onEvent: Self.makeEventHandler(self, generation: generation))
            try capture.start()
        } catch let error as CoreAudioInputCapture.CaptureError {
            sink.close()
            throw AudioRecorderError.engineStartFailed(device: device.name, reason: error.message)
        }
        adopt(capture, sink: sink, generation: generation)
    }

    /// Any problem with the prepared capture just means building a fresh one, which reports real errors.
    private func startPrepared(on device: AudioInputDevice) -> Bool {
        guard let prepared else { return false }
        guard prepared.deviceID == device.id, let capture = prepared.take() else {
            discardPrepared()
            return false
        }
        self.prepared = nil
        guard (try? capture.start()) != nil else {
            capture.stop()
            prepared.sink.close()
            return false
        }
        adopt(capture, sink: prepared.sink, generation: prepared.generation)
        return true
    }

    private func adopt(_ capture: CoreAudioInputCapture, sink: CaptureSink, generation: Int) {
        self.capture = capture
        self.sink = sink
        captureGeneration = generation
        activeFormatDescription = capture.formatDescription
        captureStartUptime = ProcessInfo.processInfo.systemUptime
    }

    private func nextGeneration() -> Int {
        lastGeneration += 1
        return lastGeneration
    }

    /// Stops the device and flushes everything captured into the store. Keeps the samples.
    private func teardownCapture() {
        captureGeneration = 0  // Ignore events still queued from this capture.
        capture?.stop()
        sink?.close()
        capture = nil
        sink = nil
    }

    private func endSession() {
        isCapturing = false
        isRecording = false
        teardownCapture()
        stopLevelTimer()
        deviceListObserver = nil
        activeDevice = nil
        activeDeviceName = nil
        activeFormatDescription = nil
    }

    private func handle(_ event: CoreAudioInputCapture.Event, generation: Int) {
        if generation == prepared?.generation {
            discardPrepared()  // The device changed before we started: `start` reads it afresh.
            return
        }
        guard generation == captureGeneration, isCapturing, let device = activeDevice else { return }
        switch event {
        case .deviceDied:
            interrupt("\(device.name) was disconnected.")
        case .formatChanged, .serviceRestarted:
            restartCapture(stalled: false)
        }
    }

    /// Reopens the same device (keeping the audio captured so far), or reports an
    /// interruption if the device is gone or keeps failing.
    private func restartCapture(stalled: Bool) {
        guard isCapturing, let device = activeDevice else { return }
        teardownCapture()
        guard CoreAudioDevices.isPresent(device.id) else {
            interrupt("\(device.name) was disconnected.")
            return
        }
        guard restartCount < 3 else {
            interrupt(stalled ? "No audio is coming from \(device.name)." : "\(device.name) stopped working.")
            return
        }
        restartCount += 1
        do {
            try startCapture(on: device)
        } catch {
            interrupt("Recording stopped: \(error.localizedDescription)")
        }
    }

    private func observeDeviceList() {
        deviceListObserver = AudioDeviceManager.shared.$inputDevices
            .dropFirst()
            .sink { [weak self] _ in
                MainActor.assumeIsolated {
                    guard let self, self.isCapturing, let device = self.activeDevice else { return }
                    if !CoreAudioDevices.isPresent(device.id) {
                        self.interrupt("\(device.name) was disconnected.")
                    }
                }
            }
    }

    private func interrupt(_ message: String) {
        guard isCapturing else { return }
        isCapturing = false
        teardownCapture()
        stopLevelTimer()
        deviceListObserver = nil
        onLevel?(0)
        onInterruption?(message)
    }

    // MARK: - Level meter

    private func startLevelTimer() {
        stopLevelTimer()
        levelPlayback = LevelPlayback(now: ProcessInfo.processInfo.systemUptime)
        let timer = Timer(timeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
        RunLoop.main.add(timer, forMode: .common)
        levelTimer = timer
    }

    private func stopLevelTimer() {
        levelTimer?.invalidate()
        levelTimer = nil
    }

    private func tick() {
        let now = ProcessInfo.processInfo.systemUptime
        if let level = levelPlayback.step(now: now, meter: meter) {
            onLevel?(level)
        }
        checkForStall(now: now)
    }

    /// A running device always delivers buffers, even silent ones. If none arrive, it stalled
    /// (seen with sleeping Continuity mics and half-connected Bluetooth headsets): reopen it
    /// once or twice, then give up. Bluetooth can take a second or two to deliver the first buffer.
    private func checkForStall(now: TimeInterval) {
        guard isCapturing, capture != nil else { return }
        let lastAudio = store.lastAppendUptime
        let stalled = lastAudio > captureStartUptime
            ? now - lastAudio > 2.5
            : now - captureStartUptime > 5
        if stalled {
            restartCapture(stalled: true)
        }
    }

    // MARK: - Helpers

    private static func checkMicrophoneAccess() throws {
        // Asking tccd takes ~8 ms; `PermissionsManager` is refreshed in the background on every press.
        if PermissionsManager.shared.microphone == .granted { return }
        switch AVCaptureDevice.authorizationStatus(for: .audio) {
        case .authorized:
            return
        case .notDetermined:
            // Show the system prompt now so the next attempt works.
            AVCaptureDevice.requestAccess(for: .audio) { _ in }
            throw AudioRecorderError.microphoneAccessNotDetermined
        default:
            throw AudioRecorderError.microphoneAccessDenied
        }
    }

    /// Built outside the main actor; events arrive on the main queue.
    private nonisolated static func makeEventHandler(
        _ recorder: AudioRecorder, generation: Int
    ) -> @Sendable (CoreAudioInputCapture.Event) -> Void {
        { [weak recorder] event in
            MainActor.assumeIsolated { recorder?.handle(event, generation: generation) }
        }
    }
}

/// A capture being built on a background queue while the hotkey's grace period runs.
private final class PreparedCapture: @unchecked Sendable {
    let deviceID: AudioDeviceID
    let generation: Int
    let sink: CaptureSink
    private let queue: DispatchQueue
    /// Confined to `queue`. Nil if the device couldn't be prepared.
    private var capture: CoreAudioInputCapture?

    init(
        deviceID: AudioDeviceID, generation: Int, sink: CaptureSink, queue: DispatchQueue,
        onEvent: @escaping @Sendable (CoreAudioInputCapture.Event) -> Void
    ) {
        self.deviceID = deviceID
        self.generation = generation
        self.sink = sink
        self.queue = queue
        queue.async { [self] in
            capture = try? CoreAudioInputCapture(deviceID: deviceID, sink: sink, onEvent: onEvent)
        }
    }

    /// Hands the capture over, waiting for it if it is still being built.
    func take() -> CoreAudioInputCapture? {
        queue.sync {
            defer { capture = nil }
            return capture
        }
    }

    func discard() {
        queue.async { [self] in
            capture?.stop()
            capture = nil
            sink.close()
        }
    }
}
