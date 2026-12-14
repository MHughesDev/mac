import Foundation
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

/// Where the agent gets the per-device token that `hello` must present.
public protocol TokenSource: Sendable {
    /// The expected token, or a reason there is none (never the token itself).
    func expectedToken() -> Result<String, TokenUnavailable>
}

public struct TokenUnavailable: Error, Equatable, Sendable {
    public var reason: String
    public init(_ reason: String) { self.reason = reason }
}

/// The token file DeviceLab provisions into the guest. It is read on every
/// `hello`, so DeviceLab can write or rotate it without restarting the agent.
///
/// Fails closed: a missing or empty file, or one readable or writable by
/// group or others (anything but mode 0600 / 0400), means no `hello` succeeds.
/// Surrounding whitespace (a trailing newline) is ignored.
public struct FileTokenSource: TokenSource {
    public let path: String

    public init(path: String = GuestProtocol.defaultTokenPath) {
        self.path = path
    }

    public func expectedToken() -> Result<String, TokenUnavailable> {
        var st = stat()
        guard stat(path, &st) == 0 else {
            return .failure(TokenUnavailable("guest token is not provisioned"))
        }
        if Int(st.st_mode) & 0o077 != 0 {
            return .failure(TokenUnavailable("guest token file permissions are too open (need 0600)"))
        }
        guard let data = FileManager.default.contents(atPath: path),
              let text = String(data: data, encoding: .utf8)
        else {
            return .failure(TokenUnavailable("guest token file is unreadable"))
        }
        let token = text.trimmingCharacters(in: .whitespacesAndNewlines)
        if token.isEmpty {
            return .failure(TokenUnavailable("guest token is not provisioned"))
        }
        return .success(token)
    }
}

/// A fixed token, for tests.
public struct StaticTokenSource: TokenSource {
    private let token: String?
    public init(_ token: String?) { self.token = token }

    public func expectedToken() -> Result<String, TokenUnavailable> {
        guard let token, !token.isEmpty else {
            return .failure(TokenUnavailable("guest token is not provisioned"))
        }
        return .success(token)
    }
}

/// Compares two tokens in time that depends only on their lengths.
public func constantTimeEquals(_ a: String, _ b: String) -> Bool {
    let x = Array(a.utf8)
    let y = Array(b.utf8)
    var diff: UInt8 = x.count == y.count ? 0 : 1
    let n = max(x.count, y.count)
    for i in 0..<n {
        let p: UInt8 = i < x.count ? x[i] : 0
        let q: UInt8 = i < y.count ? y[i] : 0
        diff |= p ^ q
    }
    return diff == 0
}
