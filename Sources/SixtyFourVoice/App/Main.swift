import AppKit
import SwiftUI

@main
@MainActor
enum Main {
    static func main() {
        let args = CommandLine.arguments
        if DevTools.startCommand(args) {
            NSApplication.shared.run()
        }

        // Dev: `64Voice --perf-bench <mode>` prints timings and exits.
        if let index = args.firstIndex(of: "--perf-bench") {
            PerfBench.run(Array(args[(index + 1)...]))
        }

        SixtyFourVoiceApp.main()
    }
}

struct SixtyFourVoiceApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate

    // Must not observe AppState: re-running this body rebuilds `MenuBarContentView`, whose launch-at-login
    // lookup blocks the main thread for ~40 ms, right when a recording starts or a transcript is pasted.
    var body: some Scene {
        MenuBarExtra {
            MenuBarContentView()
        } label: {
            MenuBarIcon()
        }
        .menuBarExtraStyle(.menu)
    }
}

private struct MenuBarIcon: View {
    @ObservedObject private var state = AppState.shared

    var body: some View {
        Image(systemName: state.status == .idle ? "waveform" : "waveform.circle.fill")
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_: Notification) {
        if Self.anotherInstanceIsRunning() {
            NSApp.terminate(nil)
            return
        }

        MainActor.assumeIsolated {
            if CommandLine.arguments.contains("--demo-overlay") {
                DevTools.runOverlayDemo()
                return
            }
            if PerfBench.wantsSessions {
                PerfBench.runSessions()
                return
            }

            AppState.shared.start()

            let permissions = PermissionsManager.shared
            if !permissions.accessibility || permissions.microphone != .granted {
                SettingsWindowController.shared.show()
            }
        }
    }

    /// Opening the app again (Spotlight, Finder) shows Settings, in case the menu bar icon is
    /// hidden behind the notch on a crowded menu bar.
    func applicationShouldHandleReopen(_: NSApplication, hasVisibleWindows _: Bool) -> Bool {
        MainActor.assumeIsolated { SettingsWindowController.shared.show() }
        return false
    }

    private static func anotherInstanceIsRunning() -> Bool {
        guard let bundleID = Bundle.main.bundleIdentifier else { return false }
        let others = NSRunningApplication.runningApplications(withBundleIdentifier: bundleID)
            .filter { $0.processIdentifier != ProcessInfo.processInfo.processIdentifier }
        others.first?.activate()
        return !others.isEmpty
    }
}
