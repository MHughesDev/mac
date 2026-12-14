import Foundation

/// Accepts connections and serves each on its own thread with its own
/// `GuestSession` (so authentication is per connection).
public final class AgentServer: @unchecked Sendable {
    private let listener: Listener
    private let registry: CapabilityRegistry
    private let tokens: TokenSource
    private let info: AgentInfo
    private let log: LogSink
    private let lock = NSLock()
    private var stopped = false

    public init(listener: Listener, registry: CapabilityRegistry, tokens: TokenSource, info: AgentInfo = AgentInfo(), log: @escaping LogSink = { _ in }) {
        self.listener = listener
        self.registry = registry
        self.tokens = tokens
        self.info = info
        self.log = log
    }

    /// The capabilities this build serves. MAC-5..MAC-8 add theirs here.
    public static func defaultRegistry() -> CapabilityRegistry {
        let registry = CapabilityRegistry()
        registry.register(HealthCapability())
        return registry
    }

    private var isStopped: Bool {
        lock.lock()
        defer { lock.unlock() }
        return stopped
    }

    /// Serves until `stop()`. Blocks the calling thread.
    public func serve() {
        ignoreSIGPIPE()
        log("listening on \(listener.endpoint); capabilities: \(registry.capabilities.joined(separator: ","))")
        while !isStopped {
            let connection: Connection
            do {
                connection = try listener.acceptConnection()
            } catch {
                if isStopped { break }
                log("accept failed: \(error)")
                Thread.sleep(forTimeInterval: 0.2)
                continue
            }
            let thread = Thread { [self] in
                self.run(connection)
            }
            thread.start()
        }
        log("stopped")
    }

    /// Runs `serve()` on a background thread.
    public func start() {
        let thread = Thread { [self] in self.serve() }
        thread.start()
    }

    public func stop() {
        lock.lock()
        stopped = true
        lock.unlock()
        listener.closeListener()
    }

    /// Serves one connection until the peer hangs up or the session asks to
    /// close it.
    func run(_ connection: Connection) {
        defer { connection.closeConnection() }
        let session = GuestSession(registry: registry, tokens: tokens, info: info, log: log)
        var framer = LineFramer()
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        while true {
            let n = connection.receive(into: &buffer)
            if n <= 0 { return }
            framer.append(buffer[0..<n])
            do {
                while let line = try framer.nextLine() {
                    let reply = session.handle(line: line)
                    guard connection.sendAll(LineFramer.frame(reply.message)) else { return }
                    if reply.closeAfter { return }
                }
            } catch {
                let tooLong = ProtocolError(.badParams, "request line exceeds \(framer.maxLineBytes) bytes")
                _ = connection.sendAll(LineFramer.frame(Response.error(id: nil, tooLong)))
                return
            }
        }
    }
}
