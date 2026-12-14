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
    private let files: FileTransfer
    private let execCwd: String
    private let log: LogSink
    private let lock = NSLock()
    private var connection: Connection?
    private var stopped = false

    public init(connect: @escaping () throws -> Connection, files: FileTransfer = FileTransfer(),
                execCwd: String = ExecRunner.userHome(), log: @escaping LogSink = { _ in }) {
        self.connect = connect
        self.files = files
        self.execCwd = execCwd
        self.log = log
    }

    /// The methods this helper serves; the daemon relays only those.
    public static let methods = ["exec", "push_file", "pull_file"]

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
            // Unfinished uploads belonged to host connections relayed over
            // this link; they cannot be continued.
            files.abortAll()
        }

        let register = JSONValue.object([
            "id": .int(0), "method": .string("register"),
            "params": .object([
                "version": .string(AgentInfo.version),
                "methods": .array(Self.methods.map { .string($0) }),
            ]),
        ])
        guard connection.sendAll(LineFramer.frame(register)) else { return .disconnected }

        var framer = LineFramer()
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        var registered = false
        while true {
            let n = connection.receive(into: &buffer)
            if n <= 0 { return registered ? .disconnected : .refused("the daemon closed the connection") }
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
                    registered = message["result"]?["ok"] == .bool(true)
                    if registered { log("registered with the daemon: \(Self.methods.joined(separator: ","))") }
                    continue
                }
                dispatch(message, on: connection)
            }
        }
    }

    /// File methods are answered in order on the reading thread (the host
    /// sends `push_file` chunks in order and they must stay in order);
    /// `exec` runs on its own thread, so a long command holds up nothing.
    private func dispatch(_ message: JSONValue, on connection: Connection) {
        let method = message["method"]?.stringValue ?? ""
        let params = message["params"]?.objectValue ?? [:]
        guard let id = message["id"]?.intValue else {
            if method == "session_closed", let session = params["session"]?.intValue {
                files.sessionClosed(session)
            }
            return
        }
        let session = message["session"]?.intValue ?? 0
        let respond: @Sendable (Result<JSONValue, ProtocolError>) -> Void = { outcome in
            let reply: JSONValue
            switch outcome {
            case .success(let value): reply = Response.result(id: id, value)
            case .failure(let error): reply = Response.error(id: id, error)
            }
            _ = connection.sendAll(LineFramer.frame(reply))
        }
        switch method {
        case "push_file":
            respond(Self.run { try self.files.push(params, session: session) })
        case "pull_file":
            respond(Self.run { try self.files.pull(params) })
        case "exec":
            let cwd = execCwd
            let thread = Thread {
                respond(Self.run { ExecRunner.result(try ExecRunner.run(try ExecRequest.parse(params), defaultCwd: cwd)) })
            }
            thread.start()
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
