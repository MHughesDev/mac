import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

// The daemon <-> session-helper relay.
//
// The root LaunchDaemon is the only vsock endpoint and owns authentication.
// It serves what needs no user session itself (`health`, `push_file`,
// `pull_file`, `install_app`, `list_apps`). Methods that need the logged-in
// user's GUI session (`exec`, which runs as that user; `launch_app` /
// `terminate_app`; `open_url`, the clipboard and `set_display_size`; later
// `ui_tree`) are served by a per-user
// LaunchAgent, `devicelab-guest-session`, which connects to the daemon over a
// local Unix socket. The daemon checks the peer's uid and accepts only the
// console user, then relays those methods to it.
//
// Internal framing is the protocol's JSON-lines codec. Messages:
//
//   helper -> daemon  {"id":0,"method":"register","params":{"version":"…","methods":["exec",…],
//                      "unavailable":{"ui_tree":"why not"}}}
//   daemon -> helper  {"id":0,"result":{"ok":true}}   (or an error, then the daemon closes)
//   daemon -> helper  {"id":n,"method":"exec","params":{…},"session":s}
//   helper -> daemon  {"id":n,"result":{…}}  or  {"id":n,"error":{"code":…,"message":…}}
//
// `id`s here are the relay's own, not the host's; `session` names the host
// connection a call came from (for logs and per-connection state later).
// `unavailable` (optional) names relayed methods the helper could serve but
// cannot right now, with the reason (`ui_tree` without the Accessibility
// permission); the daemon reports it in `health` and in the `unsupported`
// error for a call. When what it can serve changes, the helper disconnects
// and registers again.
// Besides the relayed protocol methods, the daemon asks the helper one
// question of its own, `running_apps` (for `list_apps`), with `session` 0
// or the host connection that called `list_apps`.

/// What the daemon's capability registry needs from the relay. The hub
/// implements it; tests may fake it.
public protocol SessionRelay: AnyObject, Sendable {
    /// The methods the connected helper serves (empty when none is connected).
    var availableMethods: Set<String> { get }
    /// Relays one call. Throws the helper's `ProtocolError`, or `unsupported`
    /// when no helper serves `method`.
    func call(method: String, params: [String: JSONValue], session: Int, timeout: TimeInterval) throws -> JSONValue
    /// Relayed methods the connected helper does not serve now, with the
    /// reason it gave (for example `ui_tree` without the Accessibility
    /// permission). Empty when no helper is connected.
    var unavailableReasons: [String: String] { get }
}

extension SessionRelay {
    public var unavailableReasons: [String: String] { [:] }
}

public enum SessionHelperProtocol {
    /// Where the daemon listens for the helper. `/var/run/devicelab` is
    /// created by the daemon, owned by root, mode 0755; the socket is 0666
    /// and the daemon checks the peer's uid instead of relying on file modes.
    public static let defaultSocketPath = "/var/run/devicelab/session.sock"

    /// The methods the daemon relays to the helper (DeviceLab
    /// `guest-protocol.md`, "macOS guest internals"): MAC-5 `exec`, MAC-6
    /// `launch_app` and `terminate_app`, MAC-8 `open_url`, the clipboard and
    /// `set_display_size` (see `Desktop.swift`), MAC-7 `ui_tree`.
    public static let relayedMethods = ["exec", "launch_app", "terminate_app"] + Desktop.allMethods + ["ui_tree"]

    /// The daemon's own question to the helper for `list_apps`: which apps
    /// run in the user session. Internal to the relay, never a protocol
    /// method: the host cannot call it (it gets `unknown_method`).
    public static let runningAppsMethod = "running_apps"

    /// Relay methods the daemon calls for itself; never advertised.
    public static let internalMethods = [runningAppsMethod]

    /// The relay's own wait for a helper answer, beyond which the call fails
    /// with `timeout` (the host has given up by then). `exec` gets its
    /// `timeout_s` plus a margin.
    public static func relayTimeout(method: String, params: [String: JSONValue]) -> TimeInterval {
        if method == "exec" {
            let t: Double
            switch params["timeout_s"] {
            case .some(.int(let i)) where i > 0: t = Double(i)
            case .some(.double(let d)) where d > 0 && d.isFinite: t = d
            default: t = ExecRequest.defaultTimeout
            }
            return t + 30
        }
        if method == "launch_app" { return 90 }
        return 120
    }

    static func unavailableMessage(_ method: String) -> String {
        "\(method) needs the user session's helper, which is not connected (no user is logged in to the macOS GUI session, or the helper is not running)"
    }
}

/// Who may connect as the session helper.
public typealias PeerPolicy = @Sendable (_ uid: UInt32) -> Bool

public enum ConsoleUser {
    /// The uid of the user logged in at the console (owner of `/dev/console`),
    /// nil at the login window (root owns it then).
    public static func uid() -> UInt32? {
        var st = stat()
        guard stat("/dev/console", &st) == 0, st.st_uid != 0 else { return nil }
        return UInt32(st.st_uid)
    }

    /// Accepts only the console user, never root.
    public static let policy: PeerPolicy = { uid in
        uid != 0 && uid == ConsoleUser.uid()
    }
}

/// The daemon's side of the relay: accepts helper connections on a Unix
/// socket, keeps the newest accepted helper, and forwards calls to it.
public final class SessionHelperHub: SessionRelay, @unchecked Sendable {
    private let listener: Listener
    private let policy: PeerPolicy
    private let log: LogSink
    private let lock = NSLock()
    private var current: HelperLink?
    private var stopped = false

    public init(listener: Listener, policy: @escaping PeerPolicy = ConsoleUser.policy, log: @escaping LogSink = { _ in }) {
        self.listener = listener
        self.policy = policy
        self.log = log
    }

    public var endpoint: String { listener.endpoint }

    /// Accepts helpers on a background thread.
    public func start() {
        ignoreSIGPIPE()
        let thread = Thread { [self] in self.acceptLoop() }
        thread.start()
    }

    public func stop() {
        lock.lock()
        stopped = true
        let link = current
        current = nil
        lock.unlock()
        listener.closeListener()
        link?.close()
    }

    /// The live helper, if its user is still allowed (the console user can
    /// change under fast user switching; a helper whose user is no longer at
    /// the console is dropped).
    private func liveHelper() -> HelperLink? {
        lock.lock()
        guard let link = current else {
            lock.unlock()
            return nil
        }
        if link.isClosed || !policy(link.uid) {
            current = nil
            lock.unlock()
            if !link.isClosed { log("session helper uid \(link.uid) is no longer the console user; dropping it") }
            link.close()
            return nil
        }
        lock.unlock()
        return link
    }

    public var isHelperConnected: Bool { liveHelper() != nil }

    public var availableMethods: Set<String> {
        guard let link = liveHelper() else { return [] }
        return link.methods
    }

    public var unavailableReasons: [String: String] {
        guard let link = liveHelper() else { return [:] }
        return link.unavailable
    }

    /// Waits until a helper is (or is no longer) connected. For tests.
    @discardableResult
    public func waitForHelper(connected: Bool = true, timeout: TimeInterval) -> Bool {
        let deadline = Date().addingTimeInterval(timeout)
        while isHelperConnected != connected {
            if Date() >= deadline { return false }
            Thread.sleep(forTimeInterval: 0.02)
        }
        return true
    }

    public func call(method: String, params: [String: JSONValue], session: Int, timeout: TimeInterval) throws -> JSONValue {
        guard let link = liveHelper(), link.methods.contains(method) else {
            throw ProtocolError(.unsupported, SessionHelperProtocol.unavailableMessage(method))
        }
        return try link.call(method: method, params: params, session: session, timeout: timeout)
    }

    /// Called (on the hub's thread) when a helper connects or disconnects,
    /// so the server can close connections whose capabilities went stale.
    public var onChange: (@Sendable () -> Void)? {
        get { lock.lock(); defer { lock.unlock() }; return changeHandler }
        set { lock.lock(); changeHandler = newValue; lock.unlock() }
    }

    private var changeHandler: (@Sendable () -> Void)?

    private func acceptLoop() {
        log("session helper socket listening on \(listener.endpoint)")
        while true {
            lock.lock()
            let isStopped = stopped
            lock.unlock()
            if isStopped { return }
            let connection: Connection
            do {
                connection = try listener.acceptConnection()
            } catch {
                lock.lock()
                let isStopped = stopped
                lock.unlock()
                if isStopped { return }
                log("session helper accept failed: \(error)")
                Thread.sleep(forTimeInterval: 0.2)
                continue
            }
            let thread = Thread { [self] in self.admit(connection) }
            thread.start()
        }
    }

    /// Checks the peer, reads its `register` and makes it the current helper.
    private func admit(_ connection: Connection) {
        func refuse(_ message: String) {
            log("session helper refused: \(message)")
            _ = connection.sendAll(LineFramer.frame(Response.error(id: 0, ProtocolError(.unauthorized, message))))
            connection.closeConnection()
        }
        guard let uid = connection.peerUID() else {
            return refuse("cannot determine the peer's uid")
        }
        guard policy(uid) else {
            return refuse("uid \(uid) is not the console user")
        }
        let link = HelperLink(connection: connection, uid: uid, log: log)
        guard let register = link.readRegister() else {
            return refuse("expected a register message")
        }
        let offered = register["methods"].flatMap { value -> [String]? in
            guard case .array(let items) = value else { return nil }
            return items.compactMap(\.stringValue)
        } ?? []
        link.methods = Set(offered).intersection(SessionHelperProtocol.relayedMethods + SessionHelperProtocol.internalMethods)
        var unavailable: [String: String] = [:]
        for (method, reason) in register["unavailable"]?.objectValue ?? [:]
        where SessionHelperProtocol.relayedMethods.contains(method) && !link.methods.contains(method) {
            unavailable[method] = reason.stringValue ?? "the session helper cannot serve \(method) now"
        }
        link.unavailable = unavailable
        let version = register["version"]?.stringValue ?? "?"
        guard connection.sendAll(LineFramer.frame(Response.result(id: 0, .object(["ok": .bool(true)])))) else {
            connection.closeConnection()
            return
        }

        lock.lock()
        if stopped {
            lock.unlock()
            link.close()
            return
        }
        let previous = current
        current = link
        lock.unlock()
        previous?.close()
        log("session helper connected: uid \(uid), version \(version), methods \(link.methods.sorted().joined(separator: ","))"
            + unavailable.keys.sorted().map { "; \($0) unavailable: \(unavailable[$0] ?? "")" }.joined())
        onChange?()

        link.readLoop()

        lock.lock()
        if current === link { current = nil }
        lock.unlock()
        log("session helper disconnected: uid \(uid)")
        onChange?()
    }
}

/// One connected helper: a request/response multiplexer over its socket.
final class HelperLink: @unchecked Sendable {
    let connection: Connection
    let uid: UInt32
    var methods: Set<String> = []
    var unavailable: [String: String] = [:]
    private let log: LogSink
    private var framer = LineFramer()
    private let lock = NSLock()
    private var nextID = 1
    private var pending: [Int: Pending] = [:]
    private var closed = false

    final class Pending {
        let done = DispatchSemaphore(value: 0)
        var outcome: Result<JSONValue, ProtocolError>?
    }

    init(connection: Connection, uid: UInt32, log: @escaping LogSink) {
        self.connection = connection
        self.uid = uid
        self.log = log
    }

    var isClosed: Bool {
        lock.lock()
        defer { lock.unlock() }
        return closed
    }

    /// Reads the first message, which must be `register`; returns its params.
    func readRegister() -> [String: JSONValue]? {
        guard let message = readMessage(),
              message["method"]?.stringValue == "register",
              let params = message["params"]?.objectValue
        else { return nil }
        return params
    }

    private func readMessage() -> JSONValue? {
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        while true {
            do {
                if let line = try framer.nextLine() {
                    return try? JSONValue.parse(line)
                }
            } catch {
                return nil
            }
            let n = connection.receive(into: &buffer)
            if n <= 0 { return nil }
            framer.append(buffer[0..<n])
        }
    }

    /// Delivers responses to their waiting calls until the helper hangs up.
    func readLoop() {
        while let message = readMessage() {
            guard let id = message["id"]?.intValue else { continue }
            let outcome: Result<JSONValue, ProtocolError>
            if let result = message["result"] {
                outcome = .success(result)
            } else if let error = message["error"] {
                let code = error["code"]?.stringValue.flatMap(ErrorCode.init(rawValue:)) ?? .failed
                outcome = .failure(ProtocolError(code, error["message"]?.stringValue ?? "session helper error"))
            } else {
                outcome = .failure(ProtocolError(.failed, "malformed answer from the session helper"))
            }
            lock.lock()
            let waiter = pending.removeValue(forKey: id)
            lock.unlock()
            if let waiter {
                waiter.outcome = outcome
                waiter.done.signal()
            }
        }
        close()
    }

    func call(method: String, params: [String: JSONValue], session: Int, timeout: TimeInterval) throws -> JSONValue {
        let waiter = Pending()
        lock.lock()
        if closed {
            lock.unlock()
            throw ProtocolError(.unsupported, SessionHelperProtocol.unavailableMessage(method))
        }
        let id = nextID
        nextID += 1
        pending[id] = waiter
        lock.unlock()

        let request = JSONValue.object([
            "id": .int(id), "method": .string(method), "params": .object(params), "session": .int(session),
        ])
        guard connection.sendAll(LineFramer.frame(request)) else {
            lock.lock()
            pending.removeValue(forKey: id)
            lock.unlock()
            close()
            throw ProtocolError(.failed, "the session helper disconnected")
        }
        if waiter.done.wait(timeout: .now() + timeout) == .timedOut {
            lock.lock()
            pending.removeValue(forKey: id)
            lock.unlock()
            throw ProtocolError(.timeout, "the session helper did not answer \(method) in time")
        }
        switch waiter.outcome {
        case .success(let value)?: return value
        case .failure(let error)?: throw error
        case nil: throw ProtocolError(.failed, "the session helper disconnected")
        }
    }

    /// Closes the link; every waiting call fails.
    func close() {
        lock.lock()
        let wasClosed = closed
        closed = true
        let waiters = pending
        pending.removeAll()
        lock.unlock()
        if !wasClosed { connection.closeConnection() }
        for waiter in waiters.values { waiter.done.signal() } // outcome nil: disconnected
    }
}
