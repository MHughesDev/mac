import Foundation

/// Constants of the guest protocol, `devicelab-guest/1`.
///
/// The contract is DeviceLab's `docs/api/guest-protocol.md` (DeviceLab ADR-0029,
/// plan item DL-2). This repository implements it; it never changes it.
public enum GuestProtocol {
    /// The protocol identifier exchanged in `hello`.
    public static let identifier = "devicelab-guest/1"

    /// The vsock port the agent listens on inside the macOS VM. DeviceLab's
    /// host-side client connects to this port through the VM's
    /// `VZVirtioSocketDevice`.
    public static let defaultVsockPort: UInt32 = 7070

    /// The per-device token file DeviceLab provisions into the guest
    /// (owner root, mode 0600). Read on every `hello`, so it can be written or
    /// rotated without restarting the agent.
    public static let defaultTokenPath = "/Library/Application Support/DeviceLab/guest-token"

    /// The dial-out file DeviceLab's emulator provisions next to the token (one line, `ADDRESS:PORT`; see
    /// `DialConfigFile`). Absent on a guest that uses vsock.
    public static let defaultDialOutPath = "/Library/Application Support/DeviceLab/guest-dialout"

    /// Longest message, in bytes once encoded (4 MiB, per the protocol). A
    /// longer request line is answered with `bad_params` and the connection
    /// is closed.
    public static let maxLineBytes = 4 * 1024 * 1024
}

/// The protocol's error codes.
public enum ErrorCode: String, Sendable, CaseIterable {
    case unauthorized
    case unknownMethod = "unknown_method"
    case badParams = "bad_params"
    case unsupported
    case failed
    case timeout
}

/// An error a method handler returns to the host as an `error` response.
public struct ProtocolError: Error, Equatable, Sendable {
    public var code: ErrorCode
    public var message: String

    public init(_ code: ErrorCode, _ message: String) {
        self.code = code
        self.message = message
    }
}

/// A parsed request: `{"id": int, "method": str, "params": {}}`.
public struct Request: Equatable, Sendable {
    public var id: Int
    public var method: String
    public var params: [String: JSONValue]

    public init(id: Int, method: String, params: [String: JSONValue] = [:]) {
        self.id = id
        self.method = method
        self.params = params
    }

    /// Validates a decoded line. On failure returns the error and, when the
    /// line carried a usable integer `id`, that id (so the reply can echo it).
    public static func validate(_ value: JSONValue) -> Result<Request, RequestError> {
        guard case .object(let obj) = value else {
            return .failure(RequestError(id: nil, error: ProtocolError(.badParams, "request must be a JSON object")))
        }
        guard let id = obj["id"]?.intValue else {
            return .failure(RequestError(id: nil, error: ProtocolError(.badParams, "request needs an integer id")))
        }
        // The envelope checks run in the protocol's order: a method that is missing or not a string is
        // `unknown_method` (an empty name is a string, and reaches the lookup); then `params`, which when present
        // must be an object (`null` is not one).
        guard let method = obj["method"]?.stringValue else {
            return .failure(RequestError(id: id, error: ProtocolError(.unknownMethod, "request needs a method string")))
        }
        var params: [String: JSONValue] = [:]
        switch obj["params"] {
        case nil:
            break
        case .some(.object(let p)):
            params = p
        default:
            return .failure(RequestError(id: id, error: ProtocolError(.badParams, "params must be an object")))
        }
        return .success(Request(id: id, method: method, params: params))
    }
}

public struct RequestError: Error, Equatable, Sendable {
    public var id: Int?
    public var error: ProtocolError
}

/// Builds response lines.
public enum Response {
    public static func result(id: Int, _ result: JSONValue) -> JSONValue {
        .object(["id": .int(id), "result": result])
    }

    /// `id` is nil only when the request line had no usable id (unparseable
    /// JSON, or no integer `id`); the reply then carries `"id": null`.
    public static func error(id: Int?, _ error: ProtocolError) -> JSONValue {
        .object([
            "id": id.map { JSONValue.int($0) } ?? .null,
            "error": .object([
                "code": .string(error.code.rawValue),
                "message": .string(error.message),
            ]),
        ])
    }
}
