import Foundation

/// Who the agent is, reported in `hello`.
public struct AgentInfo: Sendable, Equatable {
    public static let name = "devicelab-guest-agent"
    /// Bumped by the release process (`packaging/build-pkg.sh` checks it
    /// matches the VERSION it is given).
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
/// serving. DeviceLab's health check for the device calls it. (`uptime_s` is an
/// extra result field; the protocol lets hosts ignore fields they do not know.)
public struct HealthCapability: Capability {
    public let name = "health"
    private let started: Date

    public init(started: Date = Date()) {
        self.started = started
    }

    public var methods: [String: MethodHandler] {
        let started = self.started
        return [
            "health": { _ in
                .object([
                    "ok": .bool(true),
                    "uptime_s": .int(max(0, Int(Date().timeIntervalSince(started)))),
                ])
            },
        ]
    }
}
