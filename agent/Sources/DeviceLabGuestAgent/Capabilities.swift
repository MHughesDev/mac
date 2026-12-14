import Foundation

/// Handles one method call. Throw a `ProtocolError` to answer with an error;
/// any other thrown error is reported as `failed`.
public typealias MethodHandler = @Sendable (_ params: [String: JSONValue]) throws -> JSONValue

/// A module of protocol methods the agent serves.
///
/// In `devicelab-guest/1` each capability name is the method's name: every
/// method a module registers is advertised in `hello`'s `capabilities`. Later
/// plan items each plug in one module without touching the session or the
/// transport: MAC-5 (`exec`, `push_file`, `pull_file`), MAC-6 (`install_app`,
/// `list_apps`, `launch_app`, `terminate_app`), MAC-7 (`ui_tree`), MAC-8
/// (`open_url`, `clipboard_get`, `clipboard_set`, `set_display_size`).
///
/// The host gates what it calls on the advertised names, never on the macOS
/// version, and so does the agent: a module registers a method only when it
/// can really serve it (for example `ui_tree` only with the Accessibility
/// permission), never because of the OS version.
public protocol Capability: Sendable {
    /// A name for logs.
    var name: String { get }
    /// The methods this module serves, by protocol method name.
    var methods: [String: MethodHandler] { get }
}

/// The methods the agent serves. Built once at start-up and read-only
/// afterwards, so it is shared by every connection.
public final class CapabilityRegistry: @unchecked Sendable {
    public enum Lookup {
        case handler(MethodHandler)
        /// A protocol method this agent does not serve.
        case notServed
        case unknown
    }

    private var order: [String] = []
    private var handlers: [String: MethodHandler] = [:]

    public init() {}

    /// Methods the session handles itself; no module may claim them.
    public static let sessionMethods: Set<String> = ["hello"]

    public func register(_ capability: Capability) {
        for (method, handler) in capability.methods.sorted(by: { $0.key < $1.key }) {
            precondition(!Self.sessionMethods.contains(method), "\(method) is handled by the session")
            precondition(handlers[method] == nil, "method \(method) registered twice")
            handlers[method] = handler
            order.append(method)
        }
    }

    /// The capability names advertised in `hello`: every served method, in
    /// registration order.
    public var capabilities: [String] { order }

    public func lookup(_ method: String) -> Lookup {
        if let handler = handlers[method] { return .handler(handler) }
        if ProtocolMethods.all.contains(method) { return .notServed }
        return .unknown
    }
}

/// Every method `devicelab-guest/1` defines (DeviceLab
/// `docs/api/guest-protocol.md`, "Capabilities"), for either guest. Calling one
/// this agent does not serve gets `unsupported`; any other unserved name gets
/// `unknown_method`. Additive protocol changes add names here.
public enum ProtocolMethods {
    public static let all: Set<String> = [
        "hello", "health",
        // macOS agent
        "exec", "push_file", "pull_file", "install_app", "list_apps",
        "launch_app", "terminate_app", "ui_tree", "open_url",
        "clipboard_get", "clipboard_set", "set_display_size",
        // iOS runner
        "tap", "type_text", "swipe", "alerts",
    ]
}
