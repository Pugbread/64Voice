import ApplicationServices
import CoreGraphics
import Foundation
import os
import QuartzCore
import ScreenCaptureKit
import Vision

// Capture + analysis plumbing around the pure `PlacementEngine`. Nothing here runs on the main thread.

// MARK: - Text detection

enum PlacementTextDetector {
    /// Text boxes in the captured `region` (global top-left points), or nil if Vision failed.
    /// Vision's fast rectangle detector.
    static func detect(in image: CGImage, region: CGRect) -> [CGRect]? {
        let request = VNDetectTextRectanglesRequest()
        request.reportCharacterBoxes = false
        let handler = VNImageRequestHandler(cgImage: image, options: [:])
        do { try handler.perform([request]) } catch { return nil }
        return (request.results ?? []).map { observation in
            let box = observation.boundingBox // normalized, bottom-left origin
            return CGRect(x: region.minX + box.minX * region.width,
                          y: region.minY + (1 - box.maxY) * region.height,
                          width: box.width * region.width,
                          height: box.height * region.height)
        }
    }

    /// Vision loads its model lazily; do it once off the critical path.
    static func warmUp() {
        let ctx = CGContext(data: nil, width: 64, height: 32, bitsPerComponent: 8, bytesPerRow: 0,
                            space: CGColorSpaceCreateDeviceGray(), bitmapInfo: CGImageAlphaInfo.none.rawValue)
        guard let image = ctx?.makeImage() else { return }
        _ = detect(in: image, region: CGRect(x: 0, y: 0, width: 64, height: 32))
    }
}

// MARK: - Pipeline (shared by the live analyzer and offline tests)

enum PlacementPipeline {
    /// Text detection + busyness map + scoring on an already-captured image of `region`.
    /// `ownRectVisible`: our notch may appear in the image (the capture couldn't exclude it), so mask it out.
    static func run(image: CGImage, region: CGRect, request: PlacementRequest, caret: CGRect?,
                    ownRectVisible: Bool = false, tuning: PlacementTuning = .standard) -> PlacementAnalysis {
        let t0 = CACurrentMediaTime()
        let detected = PlacementTextDetector.detect(in: image, region: region)
        var boxes = detected ?? []
        let own = ownRectVisible ? request.ownRect?.insetBy(dx: -6, dy: -6) : nil
        if let own {
            boxes.removeAll { box in
                let i = box.intersection(own)
                return !i.isNull && i.width * i.height > 0.4 * box.width * box.height
            }
        }
        let t1 = CACurrentMediaTime()
        var map = PlacementEngine.makeBusyMap(image: image, region: region, tuning: tuning)
        map.markText(boxes, dilation: tuning.textDilation)
        if let own { map.neutralize(own) }
        map.buildIntegrals(peakThreshold: tuning.peakThreshold)
        let t2 = CACurrentMediaTime()
        var analysis = PlacementEngine.choose(request: request, map: map, textBoxes: boxes, caret: caret, tuning: tuning)
        analysis.textDetected = detected != nil
        let t3 = CACurrentMediaTime()
        analysis.timings.text = (t1 - t0) * 1000
        analysis.timings.map = (t2 - t1) * 1000
        analysis.timings.score = (t3 - t2) * 1000
        return analysis
    }
}

// MARK: - Caret (Accessibility)

enum PlacementCaretLocator {
    private static let queue = DispatchQueue(label: "sfv.overlay.caret", qos: .userInitiated)
    private static let busy = OSAllocatedUnfairLock(initialState: false)

    /// Bounds of the focused text caret / selection (global top-left points), or nil. Never blocks longer than
    /// `timeout`; a hung app just means no caret this time.
    static func caretRect(timeout: TimeInterval) async -> CGRect? {
        guard AXIsProcessTrusted() else { return nil }
        // A previous query is still stuck inside a hung app: don't pile up more.
        guard busy.withLock({ wasBusy in
            if wasBusy { return false }
            wasBusy = true
            return true
        }) else { return nil }

        return await withCheckedContinuation { continuation in
            let resumed = OSAllocatedUnfairLock(initialState: false)
            let finish: @Sendable (CGRect?) -> Void = { rect in
                let first = resumed.withLock { done -> Bool in
                    if done { return false }
                    done = true
                    return true
                }
                if first { continuation.resume(returning: rect) }
            }
            queue.async {
                let rect = locate()
                busy.withLock { $0 = false }
                finish(rect)
            }
            DispatchQueue.global(qos: .userInitiated).asyncAfter(deadline: .now() + timeout) { finish(nil) }
        }
    }

    private static func locate() -> CGRect? {
        let system = AXUIElementCreateSystemWide()
        AXUIElementSetMessagingTimeout(system, 0.06)
        var focusedRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(system, kAXFocusedUIElementAttribute as CFString, &focusedRef) == .success,
              let focusedRef, CFGetTypeID(focusedRef) == AXUIElementGetTypeID() else { return nil }
        let element = focusedRef as! AXUIElement // swiftlint:disable:this force_cast
        AXUIElementSetMessagingTimeout(element, 0.06)

        var rangeRef: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, kAXSelectedTextRangeAttribute as CFString, &rangeRef) == .success,
              let rangeRef, CFGetTypeID(rangeRef) == AXValueGetTypeID() else { return nil }
        var range = CFRange()
        guard AXValueGetValue(rangeRef as! AXValue, .cfRange, &range) else { return nil } // swiftlint:disable:this force_cast

        // A collapsed caret often reports an empty rect: fall back to the character before (or after) it.
        var probes: [(CFRange, Bool)] = [(range, false)]
        if range.length == 0 {
            if range.location > 0 { probes.append((CFRange(location: range.location - 1, length: 1), true)) }
            probes.append((CFRange(location: range.location, length: 1), false))
        }
        for (probe, useTrailingEdge) in probes {
            var r = probe
            guard let value = AXValueCreate(.cfRange, &r) else { continue }
            var boundsRef: CFTypeRef?
            guard AXUIElementCopyParameterizedAttributeValue(element, kAXBoundsForRangeParameterizedAttribute as CFString,
                                                             value, &boundsRef) == .success,
                  let boundsRef, CFGetTypeID(boundsRef) == AXValueGetTypeID() else { continue }
            var rect = CGRect.zero
            guard AXValueGetValue(boundsRef as! AXValue, .cgRect, &rect) else { continue } // swiftlint:disable:this force_cast
            guard rect.origin.x.isFinite, rect.origin.y.isFinite, rect.height >= 4, rect.height <= 200,
                  rect.width >= 0, rect.width < 4000 else { continue }
            if useTrailingEdge { rect = CGRect(x: rect.maxX, y: rect.minY, width: 1, height: rect.height) }
            return rect
        }
        return nil
    }
}

// MARK: - Live analyzer

struct PlacementOutcome: Sendable {
    var analysis: PlacementAnalysis
    var region: CGRect
    var request: PlacementRequest
}

/// Result of an under-notch watchdog check: what is beneath the notch's rect right now.
struct UnderNotchCheck: Sendable {
    var rect: CGRect
    var region: CGRect
    var coverage: UnderNotchCoverage
    var textBoxes: [CGRect]
    var textDetected: Bool
    var captureMs: Double
    var analysisMs: Double
}

/// Judges what is beneath the notch in a capture. The watchdog asks about three times a second and the screen has
/// usually not changed, so an identical capture gets the previous answer instead of another Vision pass.
struct UnderNotchInspector {
    private struct Last {
        var rect: CGRect
        var region: CGRect
        var ownRect: CGRect?
        var pixels: CFData
        var check: UnderNotchCheck
    }
    private var last: Last?
    /// The map behind the latest fresh check, for the debug dump.
    private(set) var map: PlacementBusyMap?

    /// `ownRect`: where our notch may appear in the image, if the capture couldn't exclude it.
    mutating func check(image: CGImage, rect: CGRect, region: CGRect, displayFrame: CGRect, ownRect: CGRect?) -> UnderNotchCheck {
        let start = CACurrentMediaTime()
        let pixels = image.dataProvider?.data
        if let pixels, let last, last.rect == rect, last.region == region, last.ownRect == ownRect, CFEqual(last.pixels, pixels) {
            var check = last.check
            check.analysisMs = (CACurrentMediaTime() - start) * 1000
            return check
        }

        let detected = PlacementTextDetector.detect(in: image, region: region)
        var boxes = detected ?? []
        var map = PlacementEngine.makeBusyMap(image: image, region: region)
        if let own = ownRect?.insetBy(dx: -6, dy: -6) {
            boxes.removeAll { box in
                let i = box.intersection(own)
                return !i.isNull && i.width * i.height > 0.4 * box.width * box.height
            }
            map.neutralize(own)
        }
        map.markText(boxes, dilation: PlacementTuning.standard.textDilation)
        map.buildIntegrals(peakThreshold: PlacementTuning.standard.peakThreshold)
        // Parts of the rect off the display can't hide anything; judge what is on screen.
        let onScreen = rect.intersection(displayFrame)
        let coverage = PlacementEngine.coverage(of: onScreen.isNull ? rect : onScreen, map: map, textBoxes: boxes)
        let check = UnderNotchCheck(rect: rect, region: region, coverage: coverage, textBoxes: boxes,
                                    textDetected: detected != nil, captureMs: 0,
                                    analysisMs: (CACurrentMediaTime() - start) * 1000)
        self.map = map
        last = pixels.map { Last(rect: rect, region: region, ownRect: ownRect, pixels: $0, check: check) }
        return check
    }

    mutating func reset() { self = UnderNotchInspector() }
}

/// Captures screen regions (always excluding our own windows, so it sees what is *beneath* the notch) and runs
/// the placement pipeline or the under-notch check on them.
actor ScreenAnalyzer {
    static let shared = ScreenAnalyzer()

    /// Capture resolution. Vision's text-rectangle detector misses UI-sized (11–13 pt) text at 1 px/pt but finds it
    /// reliably at 1.5 px/pt (~10–15 ms for a 700×580 pt region). The busyness map downsamples to 0.5 px/pt itself.
    static let pixelsPerPoint: CGFloat = 1.5
    /// Margin captured around the notch rect by the watchdog.
    static let watchMargin: CGFloat = 12
    /// How long to keep capture targets that couldn't exclude our own windows.
    private let incompleteTargetMaxAge: TimeInterval = 20
    private let accessMaxAge: TimeInterval = 5

    /// What to capture on a display. Building one lists every window and app on the system, so they are kept until
    /// the displays change or a capture fails. The filter excludes our app, not particular windows, so it doesn't age.
    private struct Target {
        let filter: SCContentFilter
        /// False if our app wasn't listed: then our windows may show up in the capture.
        let excludesUs: Bool
    }
    private var targets: [CGDirectDisplayID: Target] = [:]
    private var targetsDate = Date.distantPast
    /// Bumped when the displays change, so a list requested before that isn't kept.
    private var targetsEpoch = 0
    private var targetsTask: Task<[CGDirectDisplayID: Target], Never>?
    private var access = (granted: false, checked: Date.distantPast)
    private var inspector = UnderNotchInspector()
    private var warmedUp = false
    private var debugCounter = 0
    private var watchCounter = 0

    /// Set up the capture targets and load Vision ahead of the first `show`. No-op without permission.
    func prewarm() async {
        guard hasAccess() else { return }
        _ = await target(for: CGMainDisplayID())
        if !warmedUp {
            warmedUp = true
            PlacementTextDetector.warmUp()
        }
    }

    func invalidateContent() {
        targets = [:]
        targetsEpoch += 1
        access.checked = .distantPast
    }

    /// The notch is gone: let go of the last watchdog capture.
    func endSession() {
        inspector.reset()
    }

    /// Never call into ScreenCaptureKit without permission: that would raise the system prompt.
    /// Each lookup is a ~10 ms round trip to tccd (and as much CPU there), so the answer is reused for a few seconds.
    private func hasAccess() -> Bool {
        if Date().timeIntervalSince(access.checked) > accessMaxAge {
            access = (CGPreflightScreenCaptureAccess(), Date())
        }
        return access.granted
    }

    private func target(for displayID: CGDirectDisplayID) async -> Target? {
        if let target = targets[displayID],
           target.excludesUs || Date().timeIntervalSince(targetsDate) < incompleteTargetMaxAge { return target }
        if let targetsTask { return await targetsTask.value[displayID] }
        let epoch = targetsEpoch
        let task = Task { await Self.makeTargets() }
        targetsTask = task
        let fetched = await task.value
        targetsTask = nil
        if !fetched.isEmpty, epoch == targetsEpoch {
            targets = fetched
            targetsDate = Date()
        }
        return fetched[displayID]
    }

    private static func makeTargets() async -> [CGDirectDisplayID: Target] {
        guard let content = try? await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: false) else { return [:] }
        let pid = ProcessInfo.processInfo.processIdentifier
        let me = content.applications.first { $0.processID == pid }
        var targets: [CGDirectDisplayID: Target] = [:]
        for display in content.displays {
            let filter = me.map { SCContentFilter(display: display, excludingApplications: [$0], exceptingWindows: []) }
                ?? SCContentFilter(display: display, excludingWindows: [])
            targets[display.displayID] = Target(filter: filter, excludesUs: me != nil)
        }
        return targets
    }

    /// Captures `region` (global top-left points) of one display at `pixelsPerPoint`, excluding our app.
    /// `ownVisible` is true if our windows could not be excluded (then the caller masks the notch itself).
    private func capture(region: CGRect, displayFrame: CGRect,
                         displayID: CGDirectDisplayID) async -> (image: CGImage, ownVisible: Bool)? {
        guard hasAccess(), region.width >= 16, region.height >= 16,
              let target = await target(for: displayID) else { return nil }

        let config = SCStreamConfiguration()
        config.sourceRect = region.offsetBy(dx: -displayFrame.minX, dy: -displayFrame.minY)
        config.width = max(1, Int((region.width * Self.pixelsPerPoint).rounded()))
        config.height = max(1, Int((region.height * Self.pixelsPerPoint).rounded()))
        config.scalesToFit = true // otherwise the source is drawn at native scale into the corner of the buffer
        config.showsCursor = false
        config.pixelFormat = kCVPixelFormatType_32BGRA
        config.ignoreShadowsDisplay = true

        do {
            let image = try await SCScreenshotManager.captureImage(contentFilter: target.filter, configuration: config)
            return (image, !target.excludesUs)
        } catch {
            invalidateContent()
            return nil
        }
    }

    /// Full placement analysis around the cursor. Nil when there's no Screen Recording permission or the capture
    /// failed; the caller keeps its fallback.
    func analyze(_ request: PlacementRequest, displayID: CGDirectDisplayID) async -> PlacementOutcome? {
        guard hasAccess() else { return nil }
        let tStart = CACurrentMediaTime()
        async let caret = PlacementCaretLocator.caretRect(timeout: 0.08)
        let region = PlacementEngine.captureRegion(for: request)
        guard let shot = await capture(region: region, displayFrame: request.displayFrame, displayID: displayID) else {
            _ = await caret
            return nil
        }
        let tCaptured = CACurrentMediaTime()
        let caretValue = await caret
        let caretRect = caretValue.flatMap { $0.intersects(region) ? $0 : nil }

        var analysis = PlacementPipeline.run(image: shot.image, region: region, request: request, caret: caretRect,
                                             ownRectVisible: shot.ownVisible)
        analysis.timings.capture = (tCaptured - tStart) * 1000

        if let dir = Self.debugDirectory {
            debugCounter += 1
            let url = URL(fileURLWithPath: dir).appendingPathComponent(String(format: "placement-%03d.png", debugCounter))
            PlacementDebug.write(image: shot.image, region: region, request: request, analysis: analysis, to: url)
        }
        return PlacementOutcome(analysis: analysis, region: region, request: request)
    }

    /// Under-notch watchdog: captures just `rect` (+ a small margin) and reports whether text or strongly busy
    /// content is beneath it. About 400×64 pt → ~10 ms capture + ~3 ms analysis.
    func inspect(rect: CGRect, displayFrame: CGRect, displayID: CGDirectDisplayID, ownRect: CGRect?) async -> UnderNotchCheck? {
        let tStart = CACurrentMediaTime()
        let region = rect.insetBy(dx: -Self.watchMargin, dy: -Self.watchMargin).intersection(displayFrame).integral
        guard !region.isNull,
              let shot = await capture(region: region, displayFrame: displayFrame, displayID: displayID) else { return nil }
        let tCaptured = CACurrentMediaTime()

        var check = inspector.check(image: shot.image, rect: rect, region: region, displayFrame: displayFrame,
                                    ownRect: shot.ownVisible ? ownRect : nil)
        check.captureMs = (tCaptured - tStart) * 1000
        if let dir = Self.debugDirectory, let map = inspector.map {
            watchCounter += 1
            let url = URL(fileURLWithPath: dir).appendingPathComponent(String(format: "watch-%03d.png", watchCounter))
            PlacementDebug.writeWatch(image: shot.image, check: check, map: map, to: url)
        }
        return check
    }

    private static var debugDirectory: String? {
        guard let dir = ProcessInfo.processInfo.environment["SFV_PLACEMENT_DEBUG"], !dir.isEmpty else { return nil }
        return dir
    }
}
