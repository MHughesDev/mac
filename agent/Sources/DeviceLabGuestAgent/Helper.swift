import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// The session helper's side of the relay (`devicelab-guest-session`, a
/// LaunchAgent in the logged-in user's Aqua session). It connects to the
/// daemon's Unix socket, registers the methods it serves, and answers the
/// calls the daemon relays, as that user. It never talks to the host and
/// never sees the token: the daemon has authenticated every call it relays.
public final class SessionHelper: @unchecked Sendable {
    public enum Outcome: Equatable {
        /// Could not connect (the daemon is not running yet).
        case cannotConnect
        /// The daemon refused the registration (for example: not the console user).
        case refused(String)
        /// Served until the daemon hung up, or `stop()`.
        case disconnected
    }

    private let connect: () throws -> Connection
    private let execCwd: String
    private let apps: AppController?
    private let desktop: DesktopServices?
    private let uiTree: UITreeSource?
    private let offerPollInterval: TimeInterval
    private let desktopOnMainQueue: Bool
    private let log: LogSink
    private let lock = NSLock()
    private var connection: Connection?
    private var stopped = false

    /// `desktop` serves `open_url`, the clipboard and `set_display_size`
    /// (AppKit and CoreGraphics on macOS; nil on Linux, where the helper
    /// serves only `exec`; tests pass a double). `uiTree` serves `ui_tree`
    /// (the AX reader on macOS; none elsewhere). While connected, the helper
    /// checks every `offerPollInterval` whether what it can serve has changed
    /// (the Accessibility permission granted or revoked) and, if so,
    /// disconnects so it registers the new set.
    public init(connect: @escaping () throws -> Connection,
                execCwd: String = ExecRunner.userHome(),
                apps: AppController? = AppControllers.platformDefault(),
                desktop: DesktopServices? = Desktop.platformDefault(),
                uiTree: UITreeSource? = SessionHelper.platformUITreeSource(),
                offerPollInterval: TimeInterval = 2,
                desktopOnMainQueue: Bool = false,
                log: @escaping LogSink = { _ in }) {
        self.connect = connect
        self.execCwd = execCwd
        self.apps = apps
        self.desktop = desktop
        self.uiTree = uiTree
        self.offerPollInterval = offerPollInterval
        self.desktopOnMainQueue = desktopOnMainQueue
        self.log = log
    }

    /// The methods this helper always serves.
    public static let baseMethods = ["exec"]

    /// The `ui_tree` reader of this platform: AXUIElement on macOS, none
    /// elsewhere (so a Linux build never offers `ui_tree`).
    public static func platformUITreeSource() -> UITreeSource? {
        #if os(macOS)
        return AXUITreeSource()
        #else
        return nil
        #endif
    }

    /// What the helper registers: the methods it serves now, and the ones it
    /// could serve but cannot now, with the reason.
    public struct Offer: Equatable, Sendable {
        public var methods: [String]
        public var unavailable: [String: String]
    }

    /// `exec`, the app methods (and the internal `running_apps`) when it has
    /// an `AppController`, the desktop methods its `DesktopServices` can
    /// serve, and `ui_tree` while its source is available. All but `exec`
    /// exist on macOS only.
    public func currentOffer() -> Offer {
        let desktopMethods = desktop?.methods ?? []
        var methods = Self.baseMethods
            + (apps == nil ? [] : AppMethods.helperMethods)
            + Desktop.allMethods.filter { desktopMethods.contains($0) }
        var unavailable: [String: String] = [:]
        if let uiTree {
            if let reason = uiTree.unavailableReason() {
                unavailable["ui_tree"] = reason
            } else {
                methods.append("ui_tree")
            }
        }
        return Offer(methods: methods, unavailable: unavailable)
    }

    /// What this helper registers with the daemon now.
    public var methods: [String] { currentOffer().methods }

    private var isStopped: Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopped
    }

    public func stop() {
        lock.lock()
        stopped = true
        let c = connection
        lock.unlock()
        c?.closeConnection()
    }

    /// Connects, registers and serves until the daemon hangs up, then
    /// reconnects. `retry` is the wait between attempts; a refusal waits
    /// `refusedRetry` (the user may become the console user later). Blocks.
    public func runForever(retry: TimeInterval = 2, refusedRetry: TimeInterval = 10) {
        ignoreSIGPIPE()
        var lastOutcome: Outcome?
        while !isStopped {
            let outcome = runOnce()
            if outcome != lastOutcome {
                switch outcome {
                case .cannotConnect: log("daemon not reachable; retrying every \(Int(retry)) s")
                case .refused(let why): log("daemon refused this helper: \(why)")
                case .disconnected: log("daemon disconnected")
                }
            }
            lastOutcome = outcome
            if isStopped { break }
            if case .refused = outcome {
                Thread.sleep(forTimeInterval: refusedRetry)
            } else {
                Thread.sleep(forTimeInterval: retry)
            }
        }
    }

    /// Runs `runForever()` on a background thread.
    public func start(retry: TimeInterval = 2, refusedRetry: TimeInterval = 10) {
        let thread = Thread { [self] in self.runForever(retry: retry, refusedRetry: refusedRetry) }
        thread.start()
    }

    /// One connection's worth of service.
    public func runOnce() -> Outcome {
        guard let connection = try? connect() else { return .cannotConnect }
        lock.lock()
        if stopped {
            lock.unlock()
            connection.closeConnection()
            return .disconnected
        }
        self.connection = connection
        lock.unlock()
        defer {
            lock.lock()
            self.connection = nil
            lock.unlock()
            connection.closeConnection()
        }

        let offer = currentOffer()
        var registerParams: [String: JSONValue] = [
            "version": .string(AgentInfo.version),
            "methods": .array(offer.methods.map { .string($0) }),
        ]
        if !offer.unavailable.isEmpty {
            registerParams["unavailable"] = .object(offer.unavailable.mapValues { .string($0) })
        }
        let register = JSONValue.object([
            "id": .int(0), "method": .string("register"), "params": .object(registerParams),
        ])
        // The daemon checks the peer before it reads `register` and may
        // refuse, and hang up, before the register is written: the write then
        // fails (EPIPE), but the refusal is already in the receive buffer.
        // Read it, so the helper reports the refusal (and waits
        // `refusedRetry`) instead of a plain disconnect.
        let sent = connection.sendAll(LineFramer.frame(register))
        let watching = WatchFlag()
        defer { watching.stop() }

        var framer = LineFramer()
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        var registered = false
        while true {
            let n = connection.receive(into: &buffer)
            if n <= 0 {
                if registered || !sent { return .disconnected }
                return .refused("the daemon closed the connection")
            }
            framer.append(buffer[0..<n])
            while true {
                let line: Data
                do {
                    guard let next = try framer.nextLine() else { break }
                    line = next
                } catch {
                    return .disconnected
                }
                guard let message = try? JSONValue.parse(line) else { continue }
                if !registered {
                    if let error = message["error"] {
                        return .refused(error["message"]?.stringValue ?? "refused")
                    }
                    // Unsent register: whatever came is no acceptance of it.
                    guard sent else { return .disconnected }
                    registered = message["result"]?["ok"] == .bool(true)
                    if registered {
                        log("registered with the daemon: \(offer.methods.joined(separator: ","))"
                            + offer.unavailable.keys.sorted().map { "; \($0) unavailable: \(offer.unavailable[$0] ?? "")" }.joined())
                        watchOffer(offer, on: connection, while: watching)
                    }
                    continue
                }
                dispatch(message, on: connection)
            }
        }
    }

    /// Disconnects when what the helper can serve differs from `offer`, so
    /// `runForever` registers again with the new set (and the daemon closes
    /// host connections that advertised the old one).
    private func watchOffer(_ offer: Offer, on connection: Connection, while watching: WatchFlag) {
        guard uiTree != nil else { return } // nothing can change
        let interval = offerPollInterval
        let thread = Thread { [self] in
            while watching.isActive {
                Thread.sleep(forTimeInterval: interval)
                guard watching.isActive else { return }
                let now = self.currentOffer()
                if now != offer {
                    self.log("what this helper can serve changed (\(now.methods.joined(separator: ","))); registering again")
                    connection.closeConnection()
                    return
                }
            }
        }
        thread.start()
    }

    /// `exec`, `ui_tree` and the app methods run on their own threads, so a
    /// long command, a slow app or a slow quit holds up nothing. The desktop
    /// methods are quick and answered in order: on this thread, or on the
    /// main queue when `desktopOnMainQueue` is set (`devicelab-guest-session`
    /// on macOS, whose main thread runs the main run loop; AppKit prefers the
    /// main thread).
    private func dispatch(_ message: JSONValue, on connection: Connection) {
        let method = message["method"]?.stringValue ?? ""
        let params = message["params"]?.objectValue ?? [:]
        guard let id = message["id"]?.intValue else { return } // no notifications yet
        let respond: @Sendable (Result<JSONValue, ProtocolError>) -> Void = { outcome in
            let reply: JSONValue
            switch outcome {
            case .success(let value): reply = Response.result(id: id, value)
            case .failure(let error): reply = Response.error(id: id, error)
            }
            _ = connection.sendAll(LineFramer.frame(reply))
        }
        switch method {
        case "exec":
            let cwd = execCwd
            let thread = Thread {
                respond(Self.run { ExecRunner.result(try ExecRunner.run(try ExecRequest.parse(params), defaultCwd: cwd)) })
            }
            thread.start()
        case "ui_tree":
            guard let source = uiTree else {
                respond(.failure(ProtocolError(.unsupported, "the session helper does not serve ui_tree on this platform")))
                return
            }
            let thread = Thread {
                respond(Self.run { try UITree.serve(params, source: source) })
            }
            thread.start()
        case _ where AppMethods.helperMethods.contains(method):
            guard let apps else {
                respond(.failure(ProtocolError(.unsupported, "the session helper does not serve \(method)")))
                return
            }
            // terminate_app waits for the app to quit; launch_app for LaunchServices.
            Thread { respond(Self.run { try AppMethods.handle(method, params, controller: apps) }) }.start()
        case _ where Desktop.allMethods.contains(method):
            guard let desktop, desktop.methods.contains(method) else {
                return respond(.failure(ProtocolError(.unsupported, "the session helper does not serve \(method)")))
            }
            if desktopOnMainQueue && !Thread.isMainThread {
                respond(DispatchQueue.main.sync { Self.run { try Desktop.handle(method, params, with: desktop) } })
            } else {
                respond(Self.run { try Desktop.handle(method, params, with: desktop) })
            }
        default:
            respond(.failure(ProtocolError(.unsupported, "the session helper does not serve \(method)")))
        }
    }

    private static func run(_ body: () throws -> JSONValue) -> Result<JSONValue, ProtocolError> {
        do {
            return .success(try body())
        } catch let error as ProtocolError {
            return .failure(error)
        } catch {
            return .failure(ProtocolError(.failed, String(describing: error)))
        }
    }
}

/// Tells a watcher thread when its connection has ended.
private final class WatchFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var active = true

    var isActive: Bool {
        lock.lock()
        defer { lock.unlock() }
        return active
    }

    func stop() {
        lock.lock()
        active = false
        lock.unlock()
    }
}
