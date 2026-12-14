import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif
#if os(macOS)
import AppKit
#endif

// Apps, the session helper's half (plan item MAC-6): `launch_app`,
// `terminate_app` (DeviceLab `guest-protocol.md`) and the internal
// `running_apps` that the daemon's `list_apps` asks for. They need the
// logged-in user's GUI session (LaunchServices, NSWorkspace), so the daemon
// relays them to the helper. On macOS `WorkspaceAppController` does the work;
// elsewhere there is none, and the helper does not offer these methods (the
// tests give it a stand-in).

/// What the helper needs to launch, stop and list apps in the user session.
public protocol AppController: AnyObject, Sendable {
    /// Launches the app with `bundleID` (or brings it to the front when it
    /// runs already) and returns its pid when known. Throws `failed` when no
    /// app has that bundle id or it would not start.
    func launch(bundleID: String, arguments: [String]) throws -> Int32?
    /// Quits every running instance: asks first, forces after a grace period.
    /// False when none was running.
    func terminate(bundleID: String) throws -> Bool
    /// The apps running in the user's session.
    func runningApps() -> [RunningApp]
}

public enum AppControllers {
    /// The controller for this platform: NSWorkspace on macOS, none elsewhere.
    public static func platformDefault() -> AppController? {
        #if os(macOS)
        return WorkspaceAppController()
        #else
        return nil
        #endif
    }
}

/// The helper's handlers for the app methods.
public enum AppMethods {
    public static let launch = "launch_app"
    public static let terminate = "terminate_app"
    /// The methods the helper serves with an `AppController`.
    public static let helperMethods = [launch, terminate, SessionHelperProtocol.runningAppsMethod]

    static func bundleID(_ params: [String: JSONValue]) throws -> String {
        guard let id = params["bundle_id"]?.stringValue, !id.trimmingCharacters(in: .whitespaces).isEmpty else {
            throw ProtocolError(.badParams, "bundle_id must be a non-empty string")
        }
        return id
    }

    public static func handle(_ method: String, _ params: [String: JSONValue], controller: AppController) throws -> JSONValue {
        switch method {
        case launch:
            let id = try bundleID(params)
            var arguments: [String] = []
            switch params["args"] {
            case nil, .some(.null): break
            case .some(.array(let items)):
                arguments = try items.map { item in
                    guard let s = item.stringValue else { throw ProtocolError(.badParams, "args must be a list of strings") }
                    return s
                }
            default: throw ProtocolError(.badParams, "args must be a list of strings")
            }
            if let pid = try controller.launch(bundleID: id, arguments: arguments) {
                return .object(["pid": .int(Int(pid))])
            }
            return .object([:])
        case terminate:
            return .object(["terminated": .bool(try controller.terminate(bundleID: try bundleID(params)))])
        case SessionHelperProtocol.runningAppsMethod:
            return .object(["apps": .array(controller.runningApps().map(\.json))])
        default:
            throw ProtocolError(.unsupported, "the session helper does not serve \(method)")
        }
    }
}

/// A running process `AppTerminator` can quit.
public protocol TerminableApp {
    var pid: Int32 { get }
    /// Asks the app to quit (on macOS a Quit Apple event, as from its menu).
    func requestQuit()
    /// Kills it.
    func forceQuit()
}

/// Graceful, then forced: asks every instance to quit, waits up to
/// `graceful`, forces those still there and waits up to `forced`.
public enum AppTerminator {
    /// Short enough that the whole call fits the host's default 15 s.
    public static let defaultGraceful: TimeInterval = 7
    public static let defaultForced: TimeInterval = 3

    public static func terminate(_ apps: [TerminableApp], graceful: TimeInterval = defaultGraceful,
                                 forced: TimeInterval = defaultForced,
                                 isAlive: (Int32) -> Bool = AppTerminator.processExists) throws {
        for app in apps { app.requestQuit() }
        var left = waitGone(apps, within: graceful, isAlive: isAlive)
        if left.isEmpty { return }
        for app in left { app.forceQuit() }
        left = waitGone(left, within: forced, isAlive: isAlive)
        if !left.isEmpty {
            throw ProtocolError(.failed, "pid \(left.map { String($0.pid) }.joined(separator: ", ")) did not exit")
        }
    }

    private static func waitGone(_ apps: [TerminableApp], within: TimeInterval, isAlive: (Int32) -> Bool) -> [TerminableApp] {
        let deadline = Date().addingTimeInterval(within)
        var left = apps.filter { isAlive($0.pid) }
        while !left.isEmpty && Date() < deadline {
            Thread.sleep(forTimeInterval: 0.05)
            left = left.filter { isAlive($0.pid) }
        }
        return left
    }

    /// Whether a process with `pid` exists (`kill(pid, 0)`; `EPERM` means it
    /// exists but belongs to someone else).
    public static func processExists(_ pid: Int32) -> Bool {
        kill(pid_t(pid), 0) == 0 || errno == EPERM
    }
}

#if os(macOS)
/// Launches and quits apps through NSWorkspace / NSRunningApplication, in the
/// helper's (the console user's) GUI session.
///
/// NSRunningApplication's properties and `NSWorkspace.runningApplications`
/// change only while the main run loop runs, so the helper's `main` keeps it
/// running (`devicelab-guest-session/main.swift`); termination is checked
/// with `kill(pid, 0)`, which does not depend on it.
public final class WorkspaceAppController: AppController, @unchecked Sendable {
    /// How long to wait for LaunchServices to report the launch.
    public var launchTimeout: TimeInterval = 60

    public init() {}

    private final class LaunchBox: @unchecked Sendable {
        var pid: Int32?
        var error: Error?
    }

    public func launch(bundleID: String, arguments: [String]) throws -> Int32? {
        guard let url = NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundleID) else {
            throw ProtocolError(.failed, "no app with bundle id \(bundleID) is installed")
        }
        let configuration = NSWorkspace.OpenConfiguration()
        configuration.arguments = arguments
        configuration.activates = true
        let box = LaunchBox()
        let done = DispatchSemaphore(value: 0)
        NSWorkspace.shared.openApplication(at: url, configuration: configuration) { app, error in
            box.pid = app?.processIdentifier
            box.error = error
            done.signal()
        }
        if done.wait(timeout: .now() + launchTimeout) == .timedOut {
            throw ProtocolError(.failed, "\(bundleID) did not finish launching within \(Int(launchTimeout)) s")
        }
        if let error = box.error {
            throw ProtocolError(.failed, "\(bundleID) would not launch: \(error.localizedDescription)")
        }
        return box.pid
    }

    private struct Instance: TerminableApp {
        let app: NSRunningApplication
        var pid: Int32 { app.processIdentifier }
        func requestQuit() { _ = app.terminate() }
        func forceQuit() { _ = app.forceTerminate() }
    }

    public func terminate(bundleID: String) throws -> Bool {
        let instances = NSRunningApplication.runningApplications(withBundleIdentifier: bundleID)
            .filter { AppTerminator.processExists($0.processIdentifier) }
            .map(Instance.init(app:))
        if instances.isEmpty { return false }
        try AppTerminator.terminate(instances)
        return true
    }

    public func runningApps() -> [RunningApp] {
        NSWorkspace.shared.runningApplications.compactMap { app in
            guard app.activationPolicy != .prohibited, let id = app.bundleIdentifier,
                  AppTerminator.processExists(app.processIdentifier) else { return nil }
            return RunningApp(bundleID: id, name: app.localizedName ?? id, path: app.bundleURL?.path, pid: app.processIdentifier)
        }
    }
}
#endif
