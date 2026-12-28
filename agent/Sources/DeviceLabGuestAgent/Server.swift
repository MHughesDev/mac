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
    private var live: [ObjectIdentifier: (GuestSession, Connection)] = [:]

    public init(listener: Listener, registry: CapabilityRegistry, tokens: TokenSource, info: AgentInfo = AgentInfo(), log: @escaping LogSink = { _ in }) {
        self.listener = listener
        self.registry = registry
        self.tokens = tokens
        self.info = info
        self.log = log
    }

    /// The capabilities this build serves. MAC-6..MAC-8 add theirs here.
    /// The daemon serves `health`, `push_file`, `pull_file`, `install_app`
    /// and `list_apps` itself; with a `relay`, the session-helper methods
    /// (`exec`, `launch_app`, `terminate_app`) are relayed to the helper
    /// while it is connected.
    public static func defaultRegistry(relay: SessionRelay? = nil, files: FileTransfer = FileTransfer(),
                                       apps: AppInstaller = AppInstaller()) -> CapabilityRegistry {
        let registry = CapabilityRegistry()
        registry.register(HealthCapability(relay: relay))
        registry.register(FileCapability(transfer: files))
        registry.register(AppsCapability(installer: apps, relay: relay))
        if let relay { registry.attachRelay(relay) }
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

    /// The capability set may have changed (the session helper came or
    /// went): close every idle connection whose `hello` advertised another
    /// set, so its host reconnects and reads the new one. Busy connections
    /// are closed when they become idle.
    public func capabilitiesChanged() {
        lock.lock()
        let sessions = Array(live.values)
        lock.unlock()
        for (session, connection) in sessions where session.shouldCloseToRefreshCapabilities {
            log("closing a connection so its host re-reads the capabilities")
            connection.closeConnection()
        }
    }

    public func stop() {
        lock.lock()
        stopped = true
        lock.unlock()
        listener.closeListener()
    }

    /// Serves a connection the caller opened (dial-out) until the peer hangs up or the session closes it. Blocks.
    /// Authentication is the same as for an accepted connection: nothing is served before a valid `hello`.
    public func serve(connection: Connection) {
        run(connection)
    }

    /// Serves one connection until the peer hangs up or the session asks to
    /// close it.
    func run(_ connection: Connection) {
        let session = GuestSession(registry: registry, tokens: tokens, info: info, log: log)
        let key = ObjectIdentifier(connection)
        lock.lock()
        live[key] = (session, connection)
        lock.unlock()
        defer {
            lock.lock()
            live.removeValue(forKey: key)
            lock.unlock()
            connection.closeConnection()
            session.close()
        }
        // Replies may come from other threads (a long `exec`); the
        // connection serializes whole messages and drops any sent after it
        // closes.
        let respond: @Sendable (SessionReply) -> Void = { reply in
            guard connection.sendAll(LineFramer.frame(reply.message)) else { return }
            if reply.closeAfter { connection.closeConnection() }
        }
        let refresh: @Sendable () -> Void = {
            if session.shouldCloseToRefreshCapabilities { connection.closeConnection() }
        }
        var framer = LineFramer()
        var buffer = [UInt8](repeating: 0, count: 64 * 1024)
        while true {
            let n = connection.receive(into: &buffer)
            if n <= 0 { return }
            framer.append(buffer[0..<n])
            do {
                while let line = try framer.nextLine() {
                    session.handle(line: line, afterReply: refresh, respond: respond)
                }
            } catch {
                // Over 4 MiB: the guest cannot trust the framing after that, so it closes the connection without
                // answering (guest-protocol.md, "Messages").
                log("closing a connection: a request line exceeds \(framer.maxLineBytes) bytes")
                return
            }
        }
    }
}
