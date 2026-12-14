import Foundation

/// Who the agent is, reported in `hello`.
public struct AgentInfo: Sendable, Equatable {
    public static let name = "devicelab-guest-agent"
    /// The release number, reported in `hello` as `guest.version`. It must
    /// equal `agent/VERSION` (VersionTests enforces it; `packaging/build-pkg.sh`
    /// and the release workflow check it too): bump both together.
    public static let version = "0.1.0"

    public var name: String
    public var version: String
    /// The guest OS version, as data for the host to display. Never used to
    /// gate a method: capabilities do that.
    public var osVersion: String

    public init(name: String = AgentInfo.name, version: String = AgentInfo.version, osVersion: String = AgentInfo.currentOSVersion()) {
        self.name = name
        self.version = version
        self.osVersion = osVersion
    }

    public static func currentOSVersion() -> String {
        // The `sw_vers -productVersion` form: "15.2", "15.1.1".
        let v = ProcessInfo.processInfo.operatingSystemVersion
        let base = "\(v.majorVersion).\(v.minorVersion)"
        return v.patchVersion == 0 ? base : "\(base).\(v.patchVersion)"
    }
}

/// The `health` method: `{"ok": true, "uptime_s": n}` while the agent is
/// serving. DeviceLab's health check for the device calls it. (`uptime_s` and
/// `session_helper` are extra result fields; the protocol lets hosts ignore
/// fields they do not know.)
///
/// With a session-helper relay, `session_helper` says whether the helper is
/// connected and, when it is not, `message` says which methods wait for it.
/// When the helper is connected but cannot serve a method now (`ui_tree`
/// without the Accessibility permission), `message` says why and the extra
/// field `unavailable` maps each such method to its reason.
/// `ok` is then false, as the protocol's `health` says: a missing permission
/// is a configuration problem someone can fix. A missing helper (nobody
/// logged in) is normal at the login window, so `ok` stays true then; the
/// methods it cannot serve are simply not advertised.
public struct HealthCapability: Capability {
    public let name = "health"
    private let started: Date
    private let relay: SessionRelay?

    public init(started: Date = Date(), relay: SessionRelay? = nil) {
        self.started = started
        self.relay = relay
    }

    public var methods: [String: MethodHandler] {
        let started = self.started
        let relay = self.relay
        return [
            "health": { _ in
                var result: [String: JSONValue] = [
                    "ok": .bool(true),
                    "uptime_s": .int(max(0, Int(Date().timeIntervalSince(started)))),
                ]
                if let relay {
                    let connected = !relay.availableMethods.isEmpty
                    result["session_helper"] = .bool(connected)
                    if !connected {
                        let names = SessionHelperProtocol.relayedMethods.joined(separator: ", ")
                        result["message"] = .string("the user session's helper is not connected (no user logged in to the GUI session); \(names) unavailable")
                    } else {
                        // Connected, but some methods cannot be served now
                        // (`ui_tree` without the Accessibility permission).
                        let reasons = relay.unavailableReasons
                        if !reasons.isEmpty {
                            result["message"] = .string(reasons.keys.sorted().map { "\($0) unavailable: \(reasons[$0] ?? "")" }.joined(separator: "; "))
                            result["unavailable"] = .object(reasons.mapValues { .string($0) })
                            result["ok"] = .bool(false)
                        }
                    }
                }
                return .object(result)
            },
        ]
    }
}
