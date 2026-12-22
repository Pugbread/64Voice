import ApplicationServices
import Foundation

/// Peeks at the focused text field so back-to-back dictations don't run together ("one.Two").
@MainActor
enum CaretContext {
    /// Starts reading the field in the background, so the answer is there by the time the transcript is.
    /// Reading it takes three calls into the focused app, up to 50 ms each when that app is busy.
    static func prefetch() {
        lookup = Lookup()
    }

    /// True when the character right before the caret is visible text and `text` doesn't start
    /// with punctuation. Returns false whenever the field can't be read.
    static func needsLeadingSpace(before text: String) -> Bool {
        guard let first = text.first, !first.isPunctuation else { return false }
        let prefetched = lookup.flatMap { $0.age < maximumAge ? $0 : nil }
        lookup = nil
        // Looking again happens right here: if the field is in our own Settings window, a background lookup
        // would need the main thread that is waiting for it.
        guard let previous = prefetched.map({ $0.character() }) ?? characterBeforeCaret() else { return false }
        return !previous.isWhitespace && !"([{\"'“‘/-".contains(previous)
    }

    /// A slow transcription (long clip, model still loading) leaves time to click elsewhere: look again.
    private static let maximumAge: TimeInterval = 0.3
    private static var lookup: Lookup?

    private final class Lookup: @unchecked Sendable {
        private static let queue = DispatchQueue(label: "64Voice.caret-context", qos: .userInteractive)
        private let started = ProcessInfo.processInfo.systemUptime
        private let done = DispatchGroup()
        /// Written once on `queue`, read after `done`.
        private var result: Character?

        init() {
            Self.queue.async(group: done) { [self] in result = characterBeforeCaret() }
        }

        var age: TimeInterval { ProcessInfo.processInfo.systemUptime - started }

        func character() -> Character? {
            done.wait()
            return result
        }
    }

    private nonisolated static func characterBeforeCaret() -> Character? {
        guard AXIsProcessTrusted() else { return nil }

        let system = AXUIElementCreateSystemWide()
        AXUIElementSetMessagingTimeout(system, 0.05)

        var focusedValue: CFTypeRef?
        guard AXUIElementCopyAttributeValue(system, kAXFocusedUIElementAttribute as CFString, &focusedValue) == .success,
              let focusedValue, CFGetTypeID(focusedValue) == AXUIElementGetTypeID()
        else { return nil }
        let focused = focusedValue as! AXUIElement
        AXUIElementSetMessagingTimeout(focused, 0.05)

        var rangeValue: CFTypeRef?
        guard AXUIElementCopyAttributeValue(focused, kAXSelectedTextRangeAttribute as CFString, &rangeValue) == .success,
              let rangeValue, CFGetTypeID(rangeValue) == AXValueGetTypeID()
        else { return nil }
        var selection = CFRange()
        guard AXValueGetValue(rangeValue as! AXValue, .cfRange, &selection), selection.location > 0 else { return nil }

        var previousRange = CFRange(location: selection.location - 1, length: 1)
        guard let previousRangeValue = AXValueCreate(.cfRange, &previousRange) else { return nil }
        var stringValue: CFTypeRef?
        guard AXUIElementCopyParameterizedAttributeValue(
            focused,
            kAXStringForRangeParameterizedAttribute as CFString,
            previousRangeValue,
            &stringValue
        ) == .success,
            let string = stringValue as? String
        else { return nil }
        return string.last
    }
}
