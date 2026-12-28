import Foundation

/// What the session answers to one request line.
public struct SessionReply: Equatable {
    public var message: JSONValue
    /// The connection must be closed after `message` is sent (a `hello`
    /// refused as `unauthorized`).
    public var closeAfter: Bool

    public init(_ message: JSONValue, closeAfter: Bool = false) {
        self.message = message
        self.closeAfter = closeAfter
    }
}

public typealias LogSink = @Sendable (String) -> Void

/// The protocol state of one connection.
///
/// Every connection starts unauthenticated. The first request must be a
/// `hello` carrying the protocol identifier and the device token; until it
/// succeeds every other request gets `unauthorized`. A `hello` refused as
/// `unauthorized` is answered and then the connection is closed, so a wrong
/// token costs a reconnect. The token is never logged or echoed.
public final class GuestSession {
    private enum State { case awaitingHello, authenticated }

    private var state = State.awaitingHello
    private let lock = NSLock()
    private let registry: CapabilityRegistry
    /// Names this connection to the session helper (uploads are tied to it).
    public let connectionID: Int
    /// What `hello` advertised on this connection.
    private var advertised: Set<String>?
    private var inFlight = 0
    private let tokens: TokenSource
    private let info: AgentInfo
    private let log: LogSink

    public init(registry: CapabilityRegistry, tokens: TokenSource, info: AgentInfo = AgentInfo(), log: @escaping LogSink = { _ in }) {
        self.registry = registry
        self.tokens = tokens
        self.info = info
        self.log = log
        connectionID = GuestSession.nextConnectionID()
    }

    private static let idLock = NSLock()
    private static var lastID = 0

    private static func nextConnectionID() -> Int {
        idLock.lock()
        defer { idLock.unlock() }
        lastID += 1
        return lastID
    }

    public var isAuthenticated: Bool {
        lock.lock()
        defer { lock.unlock() }
        return state == .authenticated
    }

    /// Handles one framed line and answers through `respond`: at once for
    /// most requests, from another thread later for a `concurrentMethods`
    /// call (such as `exec`), so a long command does not hold up the
    /// connection. `respond` may therefore be called from any thread.
    public func handle(line: Data, afterReply: @escaping @Sendable () -> Void = {},
                       respond: @escaping @Sendable (SessionReply) -> Void) {
        // A reply remains in flight until the transport has finished writing it.
        // The hub can announce a helper disconnect on another thread while we
        // are still sending that helper's failure response.
        lock.lock()
        inFlight += 1
        lock.unlock()
        let deliver: @Sendable (SessionReply) -> Void = { [self] reply in
            respond(reply)
            lock.lock()
            inFlight -= 1
            lock.unlock()
            afterReply()
        }
        guard case .success(let request) = parse(line), isAuthenticated,
              CapabilityRegistry.concurrentMethods.contains(request.method)
        else {
            deliver(handle(line: line))
            return
        }
        Thread { [self] in deliver(self.handle(request)) }.start()
    }

    /// The connection has ended: modules drop what they kept for it
    /// (unfinished uploads).
    public func close() {
        registry.connectionClosed(connectionID)
    }

    /// True when this connection should be closed so the host reconnects and
    /// reads a new capability set (the protocol allows that): the set has
    /// changed since `hello` (the session helper came or went), no call is
    /// running, and no upload is half done.
    public var shouldCloseToRefreshCapabilities: Bool {
        lock.lock()
        let advertised = self.advertised
        let busy = inFlight > 0
        lock.unlock()
        guard let advertised, !busy, !registry.holdsState(connectionID: connectionID) else { return false }
        return advertised != Set(registry.capabilities)
    }

    private func parse(_ line: Data) -> Result<Request, RequestError> {
        guard let value = try? JSONValue.parse(line) else {
            return .failure(RequestError(id: nil, error: ProtocolError(.badParams, "request is not valid JSON")))
        }
        return Request.validate(value)
    }

    /// Handles one framed request line.
    public func handle(line: Data) -> SessionReply {
        switch parse(line) {
        case .failure(let bad):
            return SessionReply(Response.error(id: bad.id, bad.error))
        case .success(let request):
            return handle(request)
        }
    }

    public func handle(_ request: Request) -> SessionReply {
        if request.method == "hello" {
            return hello(request)
        }
        guard isAuthenticated else {
            log("rejected \(request.method): no hello yet")
            return SessionReply(Response.error(id: request.id, ProtocolError(.unauthorized, "call hello first")))
        }
        switch registry.lookup(request.method) {
        case .handler(let handler):
            do {
                return SessionReply(Response.result(id: request.id, try handler(request.params, CallContext(connectionID: connectionID))))
            } catch let error as ProtocolError {
                return SessionReply(Response.error(id: request.id, error))
            } catch {
                return SessionReply(Response.error(id: request.id, ProtocolError(.failed, String(describing: error))))
            }
        case .relayed(let relay):
            do {
                let timeout = SessionHelperProtocol.relayTimeout(method: request.method, params: request.params)
                let result = try relay.call(method: request.method, params: request.params, session: connectionID, timeout: timeout)
                return SessionReply(Response.result(id: request.id, result))
            } catch let error as ProtocolError {
                return SessionReply(Response.error(id: request.id, error))
            } catch {
                return SessionReply(Response.error(id: request.id, ProtocolError(.failed, String(describing: error))))
            }
        case .unavailable(let message):
            return SessionReply(Response.error(id: request.id, ProtocolError(.unsupported, message)))
        case .notServed:
            return SessionReply(Response.error(id: request.id, ProtocolError(.unsupported, "this agent does not serve \(request.method)")))
        case .unknown:
            return SessionReply(Response.error(id: request.id, ProtocolError(.unknownMethod, "unknown method \(request.method)")))
        }
    }

    private func hello(_ request: Request) -> SessionReply {
        if isAuthenticated {
            return SessionReply(Response.error(id: request.id, ProtocolError(.badParams, "already authenticated")))
        }
        func reject(_ error: ProtocolError) -> SessionReply {
            log("hello rejected: \(error.code.rawValue): \(error.message)")
            return SessionReply(Response.error(id: request.id, error), closeAfter: error.code == .unauthorized)
        }
        // The token is checked first: a missing, non-string or wrong token is `unauthorized` (and the connection
        // closes) whatever `protocol` says. Only with the right token is `protocol` looked at.
        guard let presented = request.params["token"]?.stringValue else {
            return reject(ProtocolError(.unauthorized, "hello needs the device token"))
        }
        switch tokens.expectedToken() {
        case .failure(let why):
            return reject(ProtocolError(.unauthorized, why.reason))
        case .success(let expected):
            guard constantTimeEquals(presented, expected) else {
                return reject(ProtocolError(.unauthorized, "invalid token"))
            }
        }
        guard let proto = request.params["protocol"]?.stringValue else {
            return reject(ProtocolError(.badParams, "hello needs a protocol string"))
        }
        guard proto == GuestProtocol.identifier else {
            return reject(ProtocolError(.unsupported, "protocol \(proto) is not supported; this agent speaks \(GuestProtocol.identifier)"))
        }
        let capabilities = registry.capabilities
        lock.lock()
        state = .authenticated
        advertised = Set(capabilities)
        lock.unlock()
        log("hello accepted")
        return SessionReply(Response.result(id: request.id, .object([
            "protocol": .string(GuestProtocol.identifier),
            "guest": .object([
                "name": .string(info.name),
                "version": .string(info.version),
            ]),
            "os": .object([
                "family": .string("macos"),
                "version": .string(info.osVersion),
            ]),
            "capabilities": .array(capabilities.map { .string($0) }),
        ])))
    }
}
