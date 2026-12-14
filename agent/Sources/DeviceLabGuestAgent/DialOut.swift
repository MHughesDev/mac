import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

// Dial-out: the transport for a macOS guest under QEMU, which has no vsock or
// virtio-serial driver. The agent opens the TCP connection itself, over the
// guest's normal network, to an address QEMU's user-mode network forwards to
// the emulator on the host (`guestfwd`, e.g. 10.0.2.100:7070). What runs on
// that connection is devicelab-guest/1, unchanged: the same JSON lines, the
// same `hello` with the token, the same methods. The only difference is who
// opens the TCP connection. The agent never sends anything first and never
// sends its token: the host still has to authenticate before anything is served.

/// Where to dial: an IPv4 address and a TCP port.
public struct DialTarget: Equatable, Sendable, CustomStringConvertible {
    public var address: String
    public var port: UInt16

    public init(address: String, port: UInt16) {
        self.address = address
        self.port = port
    }

    public var description: String { "\(address):\(port)" }

    /// Parses `ADDRESS:PORT`, the address a dotted-quad IPv4 literal (no name lookup, so a wrong DNS can never
    /// send the agent somewhere else) and the port 1...65535.
    public static func parse(_ text: String) throws -> DialTarget {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let colon = trimmed.lastIndex(of: ":") else {
            throw DialConfigError("expected ADDRESS:PORT, got \"\(trimmed)\"")
        }
        let address = String(trimmed[..<colon])
        let portText = String(trimmed[trimmed.index(after: colon)...])
        var probe = in_addr()
        guard !address.isEmpty, inet_pton(AF_INET, address, &probe) == 1 else {
            throw DialConfigError("\"\(address)\" is not an IPv4 address")
        }
        guard let port = UInt16(portText), port != 0 else {
            throw DialConfigError("\"\(portText)\" is not a TCP port")
        }
        return DialTarget(address: address, port: port)
    }
}

public struct DialConfigError: Error, Equatable, CustomStringConvertible {
    public let description: String
    public init(_ description: String) { self.description = description }
}

/// The dial-out file DeviceLab's emulator provisions next to the token
/// (`GuestProtocol.defaultDialOutPath`): one line, `ADDRESS:PORT`. Blank lines and lines starting with `#` are
/// ignored. Read before every connection attempt, so it can be written, changed or removed without restarting the
/// agent. A missing file means "do not dial out" (a VZ guest has none).
public enum DialConfigFile {
    public enum Reading: Equatable {
        case missing
        case invalid(String)
        case target(DialTarget)
    }

    public static func read(path: String) -> Reading {
        guard FileManager.default.fileExists(atPath: path) else { return .missing }
        guard let data = FileManager.default.contents(atPath: path), let text = String(data: data, encoding: .utf8) else {
            return .invalid("the file is unreadable")
        }
        let lines = text.split(whereSeparator: \.isNewline)
            .map { $0.trimmingCharacters(in: .whitespaces) }
            .filter { !$0.isEmpty && !$0.hasPrefix("#") }
        guard lines.count == 1 else { return .invalid("expected exactly one ADDRESS:PORT line, found \(lines.count)") }
        do {
            return .target(try DialTarget.parse(lines[0]))
        } catch {
            return .invalid("\(error)")
        }
    }
}

/// Opens the outbound connection.
public protocol Dialer: Sendable {
    /// Connects, or throws. `cancelled` is polled while waiting, so `stop()` is prompt.
    func connect(to target: DialTarget, cancelled: @escaping @Sendable () -> Bool) throws -> Connection
}

/// A plain TCP connect, with a timeout (a guest network that is not up yet must not hang the agent).
public struct TCPDialer: Dialer {
    public var timeout: TimeInterval

    public init(timeout: TimeInterval = 5) {
        self.timeout = timeout
    }

    public func connect(to target: DialTarget, cancelled: @escaping @Sendable () -> Bool) throws -> Connection {
        try SocketConnection.connectTCP(address: target.address, port: target.port, timeout: timeout, cancelled: cancelled)
    }
}

/// Time for the dial-out loop, so tests can run it without real waiting.
public protocol DialClock: AnyObject, Sendable {
    /// Monotonic seconds.
    func now() -> TimeInterval
    /// Waits `seconds`. Returns false when `cancel()` ended the wait (or came earlier).
    func sleep(_ seconds: TimeInterval) -> Bool
    /// Ends every wait, now and later.
    func cancel()
}

public final class SystemDialClock: DialClock, @unchecked Sendable {
    private let cond = NSCondition()
    private var cancelled = false

    public init() {}

    public func now() -> TimeInterval { ProcessInfo.processInfo.systemUptime }

    public func sleep(_ seconds: TimeInterval) -> Bool {
        let deadline = Date(timeIntervalSinceNow: max(0, seconds))
        cond.lock()
        defer { cond.unlock() }
        while !cancelled {
            if !cond.wait(until: deadline) { return !cancelled }
        }
        return false
    }

    public func cancel() {
        cond.lock()
        cancelled = true
        cond.broadcast()
        cond.unlock()
    }
}

/// How long to wait before dial-out attempt number `n` (0 is the first retry): exponential from `initial`,
/// capped at `maximum`, so a host that is not there yet costs a connect every `maximum` seconds at most and the
/// agent never spins.
public struct DialBackoff: Equatable, Sendable {
    public var initial: TimeInterval
    public var maximum: TimeInterval
    public var factor: Double
    /// A connection that lasted at least this long (the host was really there) starts the schedule over.
    public var stableAfter: TimeInterval
    /// Delays vary by up to plus or minus this fraction, so many guests do not redial in step.
    public var jitter: Double

    public init(initial: TimeInterval = 1, maximum: TimeInterval = 15, factor: Double = 2, stableAfter: TimeInterval = 30,
                jitter: Double = 0.2) {
        self.initial = initial
        self.maximum = maximum
        self.factor = factor
        self.stableAfter = stableAfter
        self.jitter = jitter
    }

    public func delay(forAttempt attempt: Int) -> TimeInterval {
        let raw = initial * pow(factor, Double(min(max(attempt, 0), 60)))
        return min(maximum, raw)
    }
}

/// Keeps one outbound connection to the host, serving the guest protocol on it.
///
/// One connection at a time: while a connection is up the client does not dial again. When the host closes it
/// (or the connection breaks, or the session refuses a `hello` and closes), the client waits per the backoff and
/// dials a fresh one, which is also how the host replaces a connection: it closes the old one and accepts the
/// next. The loop starts the schedule over after a connection that lasted `stableAfter`.
public final class DialOutClient: @unchecked Sendable {
    private let server: AgentServer
    private let target: @Sendable () -> DialConfigFile.Reading
    private let dialer: Dialer
    private let clock: DialClock
    private let backoff: DialBackoff
    private let random: @Sendable () -> Double
    private let log: LogSink
    private let lock = NSLock()
    private var stopped = false
    private var current: Connection?
    private var loggedConfig: String?
    private var thread: Thread?
    private let finished = DispatchSemaphore(value: 0)

    /// `target` is asked before every attempt. `random` returns a value in 0..<1 (for the jitter).
    public init(server: AgentServer, target: @escaping @Sendable () -> DialConfigFile.Reading, dialer: Dialer = TCPDialer(),
                clock: DialClock = SystemDialClock(), backoff: DialBackoff = DialBackoff(),
                random: @escaping @Sendable () -> Double = { Double.random(in: 0..<1) }, log: @escaping LogSink = { _ in }) {
        self.server = server
        self.target = target
        self.dialer = dialer
        self.clock = clock
        self.backoff = backoff
        self.random = random
        self.log = log
    }

    private var isStopped: Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopped
    }

    /// Runs the loop on a background thread.
    public func start() {
        let thread = Thread { [self] in
            self.run()
            self.finished.signal()
        }
        lock.lock()
        self.thread = thread
        lock.unlock()
        thread.start()
    }

    /// Ends the loop: closes the live connection, wakes any wait, and (when `start()` was used) returns once the
    /// loop has ended.
    public func stop() {
        lock.lock()
        stopped = true
        let connection = current
        let started = thread != nil
        thread = nil
        lock.unlock()
        clock.cancel()
        connection?.closeConnection()
        if started { finished.wait() }
    }

    private func logOnce(_ message: String) {
        lock.lock()
        let repeated = loggedConfig == message
        loggedConfig = message
        lock.unlock()
        if !repeated { log(message) }
    }

    private func delay(forAttempt attempt: Int) -> TimeInterval {
        let base = backoff.delay(forAttempt: attempt)
        let spread = backoff.jitter * (2 * random() - 1)
        return max(0, base * (1 + spread))
    }

    /// The loop. Blocks until `stop()`.
    public func run() {
        var attempt = 0
        while !isStopped {
            switch target() {
            case .missing:
                // Nothing to dial (a VZ guest, or the emulator has not written the file yet): look again later.
                logOnce("dial-out is not configured")
                if !clock.sleep(backoff.maximum) { return }
                continue
            case .invalid(let why):
                logOnce("dial-out configuration is invalid: \(why)")
                if !clock.sleep(backoff.maximum) { return }
                continue
            case .target(let target):
                let started = clock.now()
                do {
                    let connection = try dialer.connect(to: target, cancelled: { [self] in self.isStopped })
                    lock.lock()
                    let late = stopped
                    if !late { current = connection }
                    lock.unlock()
                    if late {
                        connection.closeConnection()
                        return
                    }
                    log("dial-out: connected to \(target)")
                    server.serve(connection: connection)
                    lock.lock()
                    current = nil
                    loggedConfig = nil
                    lock.unlock()
                    log("dial-out: connection to \(target) ended")
                    if clock.now() - started >= backoff.stableAfter { attempt = 0 }
                } catch {
                    if isStopped { return }
                    // Every failure while the host is not there looks alike; say it at the start, then now and then.
                    if attempt < 2 || attempt % 20 == 0 { log("dial-out: cannot connect to \(target): \(error)") }
                }
            }
            if isStopped { return }
            let wait = delay(forAttempt: attempt)
            attempt += 1
            if !clock.sleep(wait) { return }
        }
    }
}

/// A listener that never accepts anything: an agent serving only over dial-out (no vsock under QEMU) hands this
/// to its `AgentServer`, whose `serve()` then just waits for `stop()`.
public final class IdleListener: Listener, @unchecked Sendable {
    public let endpoint: String
    private let gate = DispatchSemaphore(value: 0)
    private let lock = NSLock()
    private var closed = false

    public init(endpoint: String = "none") {
        self.endpoint = endpoint
    }

    public func acceptConnection() throws -> Connection {
        gate.wait()
        gate.signal() // every waiter and every later call returns at once
        throw TransportError(message: "accept: the listener is closed")
    }

    public func closeListener() {
        lock.lock()
        let first = !closed
        closed = true
        lock.unlock()
        if first { gate.signal() }
    }
}
