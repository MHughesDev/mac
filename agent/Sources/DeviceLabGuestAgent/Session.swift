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
    private let registry: CapabilityRegistry
    private let tokens: TokenSource
    private let info: AgentInfo
    private let log: LogSink

    public init(registry: CapabilityRegistry, tokens: TokenSource, info: AgentInfo = AgentInfo(), log: @escaping LogSink = { _ in }) {
        self.registry = registry
        self.tokens = tokens
        self.info = info
        self.log = log
    }

    public var isAuthenticated: Bool { state == .authenticated }

    /// Handles one framed request line.
    public func handle(line: Data) -> SessionReply {
        let value: JSONValue
        do {
            value = try JSONValue.parse(line)
        } catch {
            return SessionReply(Response.error(id: nil, ProtocolError(.badParams, "request is not valid JSON")))
        }
        switch Request.validate(value) {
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
        guard state == .authenticated else {
            log("rejected \(request.method): no hello yet")
            return SessionReply(Response.error(id: request.id, ProtocolError(.unauthorized, "call hello first")))
        }
        switch registry.lookup(request.method) {
        case .handler(let handler):
            do {
                return SessionReply(Response.result(id: request.id, try handler(request.params)))
            } catch let error as ProtocolError {
                return SessionReply(Response.error(id: request.id, error))
            } catch {
                return SessionReply(Response.error(id: request.id, ProtocolError(.failed, String(describing: error))))
            }
        case .notServed:
            return SessionReply(Response.error(id: request.id, ProtocolError(.unsupported, "this agent does not serve \(request.method)")))
        case .unknown:
            return SessionReply(Response.error(id: request.id, ProtocolError(.unknownMethod, "unknown method \(request.method)")))
        }
    }

    private func hello(_ request: Request) -> SessionReply {
        if state == .authenticated {
            return SessionReply(Response.error(id: request.id, ProtocolError(.badParams, "already authenticated")))
        }
        func reject(_ error: ProtocolError) -> SessionReply {
            log("hello rejected: \(error.code.rawValue): \(error.message)")
            return SessionReply(Response.error(id: request.id, error), closeAfter: error.code == .unauthorized)
        }
        guard let proto = request.params["protocol"]?.stringValue else {
            return reject(ProtocolError(.badParams, "hello needs a protocol string"))
        }
        guard let presented = request.params["token"]?.stringValue else {
            return reject(ProtocolError(.badParams, "hello needs a token string"))
        }
        guard proto == GuestProtocol.identifier else {
            return reject(ProtocolError(.unsupported, "protocol \(proto) is not supported; this agent speaks \(GuestProtocol.identifier)"))
        }
        switch tokens.expectedToken() {
        case .failure(let why):
            return reject(ProtocolError(.unauthorized, why.reason))
        case .success(let expected):
            guard constantTimeEquals(presented, expected) else {
                return reject(ProtocolError(.unauthorized, "invalid token"))
            }
        }
        state = .authenticated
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
            "capabilities": .array(registry.capabilities.map { .string($0) }),
        ])))
    }
}
