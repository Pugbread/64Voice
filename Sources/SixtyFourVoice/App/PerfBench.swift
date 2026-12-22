import AppKit
import AVFoundation
import CoreAudio
import Darwin
import ServiceManagement

/// Developer benchmarks: `SixtyFourVoice --perf-bench <mode> [seconds]`. Prints medians and exits.
///
/// Never types, never touches the user's clipboard (it uses a private pasteboard) and never moves the
/// cursor. `mic` opens the microphone for a few short recordings; `overlay` shows the notch.
@MainActor
enum PerfBench {
    /// `session` runs the real app instead of a bare NSApplication; AppDelegate hands over to `runSessions`.
    private(set) static var wantsSessions = false

    static func run(_ args: [String]) -> Never {
        let mode = args.first ?? "calls"
        if mode == "session" {
            wantsSessions = true
            SixtyFourVoiceApp.main()
            exit(0)
        }
        let seconds = args.dropFirst().first.flatMap(Double.init)
        let app = NSApplication.shared
        app.setActivationPolicy(.accessory)
        Task { @MainActor in
            switch mode {
            case "env": env()
            case "calls": calls()
            case "mic": await mic()
            case "overlay": await overlay(moving: false, seconds: seconds ?? 6)
            case "overlay-moving": await overlay(moving: true, seconds: seconds ?? 6)
            case "overlay-live": await overlay(moving: nil, seconds: seconds ?? 6)
            case "capture": await capture(seconds: seconds ?? 6)
            case "placement": await placement()
            case "pasteboard": pasteboard()
            case "audio": audio()
            case "memory": await memory()
            default: print("modes: env calls mic session overlay overlay-moving overlay-live capture placement pasteboard audio memory")
            }
            exit(0)
        }
        app.run()
        exit(0)
    }

    // MARK: Measuring

    private static func report(_ name: String, _ samples: [Double], unit: String = "us") {
        let sorted = samples.sorted()
        guard !sorted.isEmpty else { return }
        let p90 = sorted[min(sorted.count - 1, Int(Double(sorted.count) * 0.9))]
        print(String(format: "%-34@ median %10.2f %@   min %10.2f   p90 %10.2f   n=%d",
                     name as NSString, sorted[sorted.count / 2], unit, sorted[0], p90, sorted.count))
    }

    @discardableResult
    private static func time(_ name: String, repeats: Int = 200, _ body: () -> Void) -> Double {
        var samples: [Double] = []
        for _ in 0..<repeats {
            let start = DispatchTime.now().uptimeNanoseconds
            body()
            samples.append(Double(DispatchTime.now().uptimeNanoseconds - start) / 1000)
        }
        report(name, samples)
        return samples.sorted()[samples.count / 2]
    }

    struct Usage {
        var cpuMs = 0.0, instructions = 0.0, energyMJ = 0.0, wakeups = 0.0, footprintMB = 0.0, peakMB = 0.0
        var uptime = 0.0

        static func now() -> Usage {
            var info = rusage_info_v6()
            let status = withUnsafeMutablePointer(to: &info) { pointer in
                pointer.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) {
                    proc_pid_rusage(getpid(), RUSAGE_INFO_V6, $0)
                }
            }
            guard status == 0 else { return Usage() }
            var timebase = mach_timebase_info_data_t()
            mach_timebase_info(&timebase)
            let toMs = Double(timebase.numer) / Double(timebase.denom) / 1e6
            return Usage(cpuMs: Double(info.ri_user_time + info.ri_system_time) * toMs,
                         instructions: Double(info.ri_instructions),
                         energyMJ: Double(info.ri_energy_nj) / 1e6,
                         wakeups: Double(info.ri_interrupt_wkups + info.ri_pkg_idle_wkups),
                         footprintMB: Double(info.ri_phys_footprint) / 1_048_576,
                         peakMB: Double(info.ri_lifetime_max_phys_footprint) / 1_048_576,
                         uptime: ProcessInfo.processInfo.systemUptime)
        }

        func printRate(since start: Usage, _ name: String) {
            let s = uptime - start.uptime
            print(String(format: "%-18@ cpu %6.2f %%  instr %7.1f M/s  energy %7.2f mW  wakeups %6.0f /s  footprint %.1f MB",
                         name as NSString, (cpuMs - start.cpuMs) / s / 10, (instructions - start.instructions) / s / 1e6,
                         (energyMJ - start.energyMJ) / s, (wakeups - start.wakeups) / s, footprintMB))
        }
    }

    /// Always the built-in mic: opening a Bluetooth headset would knock it out of its music profile.
    private static var benchMic: AudioInputDevice? {
        AudioDeviceManager.shared.inputDevices.first { $0.transport == "builtIn" }
    }

    // MARK: Modes

    private static func env() {
        print("mic", AVCaptureDevice.authorizationStatus(for: .audio).rawValue, "ax", AXIsProcessTrusted(),
              "screen", CGPreflightScreenCaptureAccess())
        for s in NSScreen.screens {
            print(s.localizedName, s.frame, s.backingScaleFactor, "max fps", s.maximumFramesPerSecond)
        }
        for d in AudioDeviceManager.shared.inputDevices { print("input", d.name, d.transport ?? "-") }
        print("default", AudioDeviceManager.shared.systemDefaultInput?.name ?? "-",
              "preferred", AppSettings.shared.preferredMicName ?? "-")
    }

    private static func calls() {
        time("SMAppService.status", repeats: 40) { _ = SMAppService.mainApp.status }
        time("CGPreflightScreenCaptureAccess") { _ = CGPreflightScreenCaptureAccess() }
        time("AXIsProcessTrusted") { _ = AXIsProcessTrusted() }
        time("AVCapture authorizationStatus") { _ = AVCaptureDevice.authorizationStatus(for: .audio) }
        time("physicalModifiersHeld") { _ = TextInserter.physicalModifiersHeld() }
        time("PasteKeyResolver.resolveCurrent") { _ = PasteKeyResolver.resolveCurrent() }
        time("CaretContext", repeats: 40) { _ = CaretContext.needsLeadingSpace(before: "x") }
        let mouse = NSEvent.mouseLocation
        time("NSEvent.mouseLocation") { _ = NSEvent.mouseLocation }
        time("NSScreen.overlayScreen") { _ = NSScreen.overlayScreen(containing: mouse) }
        if let screen = NSScreen.main {
            time("overlayDisplayID") { _ = screen.overlayDisplayID }
            time("visibleFrame") { _ = screen.visibleFrame }
        }
        time("primaryHeight") { _ = OverlayScreenSpace.primaryHeight }
        time("reduceMotion") { _ = NSWorkspace.shared.accessibilityDisplayShouldReduceMotion }
        let devices = AudioDeviceManager.shared
        time("devices.refresh", repeats: 40) { devices.refresh() }
        if let device = devices.resolvedInput(preferredUID: AppSettings.shared.preferredMicUID) {
            time("isAlive") { _ = CoreAudioDevices.isAlive(device.id) }
            time("isPresent") { _ = CoreAudioDevices.isPresent(device.id) }
        }
    }

    private static func mic() async {
        guard AVCaptureDevice.authorizationStatus(for: .audio) == .authorized else { return print("mic: no access") }
        guard let device = benchMic else { return print("mic: no built-in mic") }
        let preferred = device.uid
        print("device:", device.name)
        var prepare: [Double] = [], start: [Double] = [], first: [Double] = [], stop: [Double] = []
        for _ in 0..<5 {
            let store = SampleStore()
            let sink = CaptureSink(store: store, meter: LevelMeter())
            let t0 = DispatchTime.now().uptimeNanoseconds
            guard let capture = try? CoreAudioInputCapture(deviceID: device.id, sink: sink, onEvent: { _ in }) else { return }
            let t1 = DispatchTime.now().uptimeNanoseconds
            guard (try? capture.start()) != nil else { return }
            let t2 = DispatchTime.now().uptimeNanoseconds
            while store.count == 0, DispatchTime.now().uptimeNanoseconds - t0 < 3_000_000_000 {
                try? await Task.sleep(for: .microseconds(500))
            }
            let t3 = DispatchTime.now().uptimeNanoseconds
            try? await Task.sleep(for: .milliseconds(150))
            let t4 = DispatchTime.now().uptimeNanoseconds
            capture.stop()
            sink.close()
            let t5 = DispatchTime.now().uptimeNanoseconds
            prepare.append(Double(t1 - t0) / 1e6)
            start.append(Double(t2 - t1) / 1e6)
            first.append(Double(t3 - t0) / 1e6)
            stop.append(Double(t5 - t4) / 1e6)
            try? await Task.sleep(for: .milliseconds(600))
        }
        report("capture init", prepare, unit: "ms")
        report("AudioDeviceStart", start, unit: "ms")
        report("init -> first sample", first, unit: "ms")
        report("stop", stop, unit: "ms")

        let recorder = AudioRecorder()
        var recorderStart: [Double] = [], recorderStop: [Double] = []
        for _ in 0..<4 {
            let t0 = DispatchTime.now().uptimeNanoseconds
            guard (try? recorder.start(preferredUID: preferred)) != nil else { return }
            let t1 = DispatchTime.now().uptimeNanoseconds
            try? await Task.sleep(for: .milliseconds(400))
            let t2 = DispatchTime.now().uptimeNanoseconds
            _ = recorder.stop()
            recorderStart.append(Double(t1 - t0) / 1e6)
            recorderStop.append(Double(DispatchTime.now().uptimeNanoseconds - t2) / 1e6)
            try? await Task.sleep(for: .milliseconds(600))
        }
        report("recorder.start (main thread)", recorderStart, unit: "ms")
        report("recorder.stop (main thread)", recorderStop, unit: "ms")
    }

    /// CPU and energy of recording alone (no overlay).
    private static func capture(seconds: Double) async {
        let recorder = AudioRecorder()
        recorder.onLevel = { _ in }
        guard let device = benchMic, (try? recorder.start(preferredUID: device.uid)) != nil else { return print("capture: no built-in mic") }
        try? await Task.sleep(for: .seconds(1))
        let before = Usage.now()
        try? await Task.sleep(for: .seconds(seconds))
        Usage.now().printRate(since: before, "capture")
        recorder.cancel()
    }

    /// `moving`: follow a scripted path (true), a fixed point (false) or the real cursor (nil).
    private static func overlay(moving: Bool?, seconds: Double) async {
        let start = ProcessInfo.processInfo.systemUptime
        let home = NSEvent.mouseLocation
        if let moving { OverlayController.cursorProvider = {
            guard moving else { return home }
            let t = ProcessInfo.processInfo.systemUptime - start
            return NSPoint(x: home.x + 180 * sin(t * 1.3), y: home.y + 90 * sin(t * 2.1))
        } }
        let overlay = OverlayController.shared
        try? await Task.sleep(for: .seconds(1.2)) // prewarm
        let idle = Usage.now()
        try? await Task.sleep(for: .seconds(1))
        Usage.now().printRate(since: idle, "hidden")

        var frames = 0
        overlay.onFrame = { _, _, _ in frames += 1 }
        overlay.show(phase: .listening)
        let timer = Timer(timeInterval: 1.0 / 60, repeats: true) { _ in
            MainActor.assumeIsolated {
                let t = ProcessInfo.processInfo.systemUptime
                overlay.setLevel(Float(min(1, max(0, 0.35 + 0.35 * sin(t * 9) * sin(t * 2.3)))))
            }
        }
        RunLoop.main.add(timer, forMode: .common)
        try? await Task.sleep(for: .seconds(1.5))
        let before = Usage.now()
        frames = 0
        var travelled = 0.0
        var last = NSEvent.mouseLocation
        while ProcessInfo.processInfo.systemUptime - before.uptime < seconds {
            try? await Task.sleep(for: .milliseconds(50))
            let mouse = NSEvent.mouseLocation
            travelled += hypot(mouse.x - last.x, mouse.y - last.y)
            last = mouse
        }
        let after = Usage.now()
        after.printRate(since: before, moving.map { $0 ? "overlay moving" : "overlay still" } ?? "overlay live")
        print(String(format: "frames %.0f /s, real mouse travelled %.0f pt", Double(frames) / (after.uptime - before.uptime), travelled))
        timer.invalidate()
        overlay.hide()
        try? await Task.sleep(for: .seconds(0.6))
    }

    private static func placement() async {
        let screen = CGRect(x: 0, y: 0, width: 2560, height: 1440)
        let request = PlacementRequest(cursor: CGPoint(x: 1200, y: 700), notchSize: CGSize(width: 360, height: 40),
                                       displayFrame: screen, visibleFrame: screen.insetBy(dx: 0, dy: 30), current: nil, ownRect: nil)
        let region = PlacementEngine.captureRegion(for: request)
        guard let image = syntheticScreen(region) else { return }
        let boxes = PlacementTextDetector.detect(in: image, region: region) ?? []
        print("region \(region.size), \(boxes.count) text boxes")
        time("vision text", repeats: 30) { _ = PlacementTextDetector.detect(in: image, region: region) }
        time("makeBusyMap", repeats: 60) { _ = PlacementEngine.makeBusyMap(image: image, region: region) }
        var map = PlacementEngine.makeBusyMap(image: image, region: region)
        map.markText(boxes, dilation: PlacementTuning.standard.textDilation)
        time("buildIntegrals", repeats: 60) { map.buildIntegrals(peakThreshold: PlacementTuning.standard.peakThreshold) }
        var own = request
        own.ownRect = CGRect(x: 1230, y: 730, width: 120, height: 40)
        time("choose", repeats: 60) { _ = PlacementEngine.choose(request: own, map: map, textBoxes: boxes, caret: nil) }
        let picked = PlacementEngine.choose(request: own, map: map, textBoxes: boxes, caret: nil)
        print("picked \(picked.rect) cost \(picked.cost) busySum \(map.busy.reduce(0, +))")

        // Watchdog on a capture of the notch's slot: over text, unchanged, changed.
        let slot = CGRect(x: region.minX + 40, y: region.minY + 40, width: 360, height: 40)
        let watched = slot.insetBy(dx: -ScreenAnalyzer.watchMargin, dy: -ScreenAnalyzer.watchMargin)
        if let crop = image.cropping(to: watched.pixels(in: region))?.redrawn(),
           let same = image.cropping(to: watched.pixels(in: region))?.redrawn(),
           let other = image.cropping(to: watched.offsetBy(dx: 0, dy: 300).pixels(in: region))?.redrawn() {
            var inspector = UnderNotchInspector()
            func check(_ image: CGImage) -> UnderNotchCheck {
                inspector.check(image: image, rect: slot, region: watched, displayFrame: screen, ownRect: nil)
            }
            let (a, b, c) = (check(crop), check(same), check(other))
            print("watchdog mustMove: text \(a.coverage.mustMove), unchanged \(b.coverage.mustMove), blank \(c.coverage.mustMove)")
            time("watchdog, changed capture", repeats: 40) { inspector.reset(); _ = check(crop) }
            var flip = false
            time("watchdog, unchanged capture", repeats: 40) { flip.toggle(); _ = check(flip ? same : crop) }
        }

        guard CGPreflightScreenCaptureAccess(), let main = NSScreen.main else { return }
        await ScreenAnalyzer.shared.prewarm()
        let frame = OverlayScreenSpace.topLeft(main.frame)
        let live = PlacementRequest(cursor: CGPoint(x: frame.midX, y: frame.midY), notchSize: CGSize(width: 360, height: 40),
                                    displayFrame: frame, visibleFrame: OverlayScreenSpace.topLeft(main.visibleFrame), current: nil, ownRect: nil)
        var total: [Double] = [], shot: [Double] = [], watch: [Double] = [], watchAnalysis: [Double] = []
        for _ in 0..<15 {
            let t0 = CACurrentMediaTime()
            guard let outcome = await ScreenAnalyzer.shared.analyze(live, displayID: main.overlayDisplayID) else { break }
            total.append((CACurrentMediaTime() - t0) * 1000)
            shot.append(outcome.analysis.timings.capture)
            let liveSlot = CGRect(x: frame.midX + 20, y: frame.midY + 30, width: 360, height: 40)
            let t1 = CACurrentMediaTime()
            if let check = await ScreenAnalyzer.shared.inspect(rect: liveSlot, displayFrame: frame, displayID: main.overlayDisplayID, ownRect: nil) {
                watch.append((CACurrentMediaTime() - t1) * 1000)
                watchAnalysis.append(check.analysisMs)
            }
        }
        report("live analyze total", total, unit: "ms")
        report("live capture", shot, unit: "ms")
        report("watchdog total", watch, unit: "ms")
        report("watchdog analysis", watchAnalysis, unit: "ms")
        await ScreenAnalyzer.shared.invalidateContent()
        let t0 = CACurrentMediaTime()
        _ = await ScreenAnalyzer.shared.analyze(live, displayID: main.overlayDisplayID)
        print(String(format: "analyze with cold content %.1f ms", (CACurrentMediaTime() - t0) * 1000))
    }

    private static func syntheticScreen(_ region: CGRect) -> CGImage? {
        let scale = ScreenAnalyzer.pixelsPerPoint
        guard let ctx = CGContext(data: nil, width: Int(region.width * scale), height: Int(region.height * scale), bitsPerComponent: 8,
                                  bytesPerRow: 0, space: CGColorSpaceCreateDeviceRGB(),
                                  bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue) else { return nil }
        ctx.scaleBy(x: scale, y: scale)
        ctx.setFillColor(CGColor(gray: 0.96, alpha: 1))
        ctx.fill(CGRect(origin: .zero, size: region.size))
        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
        let attributes: [NSAttributedString.Key: Any] = [.font: NSFont.systemFont(ofSize: 13), .foregroundColor: NSColor.black]
        for line in 0..<12 {
            ("The quick brown fox jumps over the lazy dog, line \(line)" as NSString)
                .draw(at: NSPoint(x: 30, y: region.height - 40 - CGFloat(line) * 20), withAttributes: attributes)
        }
        NSGraphicsContext.restoreGraphicsState()
        ctx.setFillColor(CGColor(red: 0.2, green: 0.4, blue: 0.9, alpha: 1))
        ctx.fill(CGRect(x: 600, y: 60, width: 160, height: 90))
        return ctx.makeImage()
    }

    private static func pasteboard() {
        let board = NSPasteboard(name: NSPasteboard.Name("com.pug64.64voice.bench"))
        defer { board.releaseGlobally() }
        board.clearContents()
        board.setString(String(repeating: "Some copied text. ", count: 40), forType: .string)
        time("snapshot text", repeats: 60) { _ = PasteboardSnapshot(board) }
        if let image = syntheticScreen(CGRect(x: 0, y: 0, width: 1280, height: 800)),
           let tiff = NSBitmapImageRep(cgImage: image).tiffRepresentation {
            board.clearContents()
            board.setData(tiff, forType: .tiff)
            time("snapshot \(tiff.count / 1_048_576) MB image", repeats: 20) { _ = PasteboardSnapshot(board) }
        }
    }

    private static func audio() {
        let frames = 512
        var input = (0..<frames * 2).map { Float(sin(Double($0) * 0.05)) * 0.3 }
        var output = [Float](repeating: 0, count: 256 * 2)
        var format = AudioStreamBasicDescription()
        format.mFormatID = kAudioFormatLinearPCM
        format.mFormatFlags = kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked
        format.mSampleRate = 48_000
        format.mBitsPerChannel = 32
        format.mChannelsPerFrame = 1
        format.mBytesPerFrame = 4
        guard let layout = InputLayout(format) else { return }
        input.withUnsafeMutableBytes { inBytes in
            output.withUnsafeMutableBytes { outBytes in
                var inList = AudioBufferList(mNumberBuffers: 1, mBuffers: AudioBuffer(
                    mNumberChannels: 1, mDataByteSize: UInt32(256 * 4), mData: inBytes.baseAddress))
                var outList = AudioBufferList(mNumberBuffers: 1, mBuffers: AudioBuffer(
                    mNumberChannels: 2, mDataByteSize: UInt32(outBytes.count), mData: outBytes.baseAddress))
                let gate = MicGate()
                time("gate.render x100", repeats: 300) {
                    for _ in 0..<100 { gate.render(from: &inList, to: &outList, layout: layout, fallStep: 0.004, riseStep: 0.001) }
                }
                inList.mBuffers.mDataByteSize = UInt32(frames * 4)
                let ring = SampleRing(capacityLog2: 18)
                let scratch = UnsafeMutablePointer<Float>.allocate(capacity: 16_384)
                defer { scratch.deallocate() }
                time("ring write+read x100", repeats: 300) {
                    for _ in 0..<100 {
                        ring.write(from: &inList, layout: layout)
                        _ = ring.read(into: scratch, maxCount: 16_384)
                    }
                }
            }
        }
        time("ring alloc", repeats: 50) { _ = SampleRing(capacityLog2: 18) }
        time("store.reset(60 s)", repeats: 50) { SampleStore().reset(reservingSeconds: 60) }

        let meter = LevelMeter()
        let block = [Float](repeating: 0.1, count: 170)
        _ = block.withUnsafeBufferPointer { samples in
            time("meter.ingest x100", repeats: 300) {
                for _ in 0..<100 { meter.ingest(samples); _ = meter.consume(upTo: 1) }
            }
        }
        let store = SampleStore()
        let sink = CaptureSink(store: store, meter: meter)
        let mono = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48_000, channels: 1, interleaved: false)!
        for size in [480, 960, 1440] {
            let buffer = AVAudioPCMBuffer(pcmFormat: mono, frameCapacity: AVAudioFrameCount(size))!
            buffer.frameLength = AVAudioFrameCount(size)
            for i in 0..<size { buffer.floatChannelData![0][i] = input[i % 512] }
            time("sink 1 s of audio, \(size)-frame blocks", repeats: 40) {
                for _ in 0..<(48_000 / size) { sink.process(buffer) }
            }
        }
        time("store.tail(12 s)", repeats: 50) { _ = store.tail(12 * 16_000) }
    }

    /// Press-to-notch timing and main-thread stalls of real sessions. Every session is cancelled, so nothing is
    /// transcribed or pasted. Run it with the settings it needs, which last for this process only:
    /// `--perf-bench session -sfv.preferredMicUID BuiltInMicrophoneDevice -sfv.feedVirtualMic NO -sfv.playSounds NO`
    static func runSessions() {
        guard !AppSettings.shared.feedVirtualMic, let mic = benchMic, AppSettings.shared.preferredMicUID == mic.uid else {
            print("session: pass -sfv.preferredMicUID BuiltInMicrophoneDevice -sfv.feedVirtualMic NO")
            exit(1)
        }
        Task { @MainActor in
            let app = AppState.shared
            app.start()
            try? await Task.sleep(for: .seconds(4))
            let probe = StallProbe()
            probe.start()
            try? await Task.sleep(for: .seconds(1))

            var recording: [Double] = [], notch: [Double] = [], stall: [Double] = [], blocked: [Double] = [], endStall: [Double] = []
            for _ in 0..<8 {
                var firstFrame: Double?
                OverlayController.shared.onFrame = { _, _, _ in
                    if firstFrame == nil, OverlayController.shared.debugState.contains("launched=true") { firstFrame = CACurrentMediaTime() }
                }
                let press = CACurrentMediaTime()
                app.hotkeyDown()
                while app.status != .recording, CACurrentMediaTime() - press < 3 { try? await Task.sleep(for: .milliseconds(1)) }
                recording.append((CACurrentMediaTime() - press) * 1000)
                try? await Task.sleep(for: .milliseconds(500))
                notch.append(((firstFrame ?? .nan) - press) * 1000)
                let during = probe.latencies(since: press)
                stall.append(during.max() ?? 0)
                blocked.append(during.filter { $0 > 2 }.reduce(0, +))
                let end = CACurrentMediaTime()
                app.hotkeyChord() // cancels
                try? await Task.sleep(for: .milliseconds(700))
                endStall.append(probe.latencies(since: end).max() ?? 0)
            }
            report("press -> recording (140 = grace)", recording, unit: "ms")
            report("press -> notch launched", notch, unit: "ms")
            report("longest main stall after press", stall, unit: "ms")
            report("total main stall after press", blocked, unit: "ms")
            report("longest main stall after end", endStall, unit: "ms")
            exit(0)
        }
    }

    /// Pings the main queue from a background thread and records how long each ping waited.
    private final class StallProbe: @unchecked Sendable {
        private let lock = NSLock()
        private var samples: [(at: Double, ms: Double)] = []

        func start() {
            let thread = Thread { [self] in
                let done = DispatchSemaphore(value: 0)
                while true {
                    let sent = CACurrentMediaTime()
                    DispatchQueue.main.async { done.signal() }
                    done.wait()
                    let ms = (CACurrentMediaTime() - sent) * 1000
                    lock.withLock { samples.append((sent, ms)) }
                    usleep(1000)
                }
            }
            thread.qualityOfService = .userInteractive
            thread.start()
        }

        func latencies(since start: Double) -> [Double] {
            lock.withLock { samples.filter { $0.at >= start }.map(\.ms) }
        }
    }

    private static func memory() async {
        func show(_ name: String) {
            let u = Usage.now()
            print(String(format: "%-34@ footprint %6.1f MB  peak %6.1f MB", name as NSString, u.footprintMB, u.peakMB))
        }
        show("launch")
        _ = OverlayController.shared
        try? await Task.sleep(for: .seconds(1.5))
        show("overlay prewarmed")
        await TranscriptionEngine.shared.prepare()
        show("model loaded")
        let speech: [Float] = (0..<12 * 16_000).map { (index: Int) -> Float in
            let t = Double(index)
            return Float(sin(t * 0.12) * sin(t * 0.0007) * 0.2)
        }
        for _ in 0..<12 { _ = try? await TranscriptionEngine.shared.transcribe(speech) }
        show("12 transcriptions")
        try? await Task.sleep(for: .seconds(2))
        show("2 s later")
    }
}

private extension CGImage {
    /// A copy with pixels of its own, like the next screenshot of the same thing.
    func redrawn() -> CGImage? {
        let context = CGContext(data: nil, width: width, height: height, bitsPerComponent: 8, bytesPerRow: 0,
                                space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue)
        context?.draw(self, in: CGRect(x: 0, y: 0, width: width, height: height))
        return context?.makeImage()
    }
}

private extension CGRect {
    /// Pixel rect of this screen rect in a capture of `region`.
    func pixels(in region: CGRect) -> CGRect {
        let scale = ScreenAnalyzer.pixelsPerPoint
        return CGRect(x: (minX - region.minX) * scale, y: (minY - region.minY) * scale, width: width * scale, height: height * scale)
    }
}
