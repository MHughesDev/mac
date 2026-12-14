import DeviceLabGuestAgent
import Foundation
import XCTest

/// `agent/VERSION` is the release number: the release workflow checks the
/// `agent-v<version>` tag against it and names the `.pkg` after it, and the
/// agent reports `AgentInfo.version` in `hello` (`guest.version`). They must
/// be the same number, so bump both together.
final class VersionTests: XCTestCase {
    private static let versionFile = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent() // DeviceLabGuestAgentTests
        .deletingLastPathComponent() // Tests
        .deletingLastPathComponent() // agent
        .appendingPathComponent("VERSION")

    func testAgentInfoVersionMatchesVersionFile() throws {
        let text = try String(contentsOf: Self.versionFile, encoding: .utf8)
        let fileVersion = text.trimmingCharacters(in: .whitespacesAndNewlines)
        XCTAssertEqual(
            AgentInfo.version, fileVersion,
            "AgentInfo.version (Sources/DeviceLabGuestAgent/Health.swift) must equal agent/VERSION"
        )
    }

    func testVersionIsMajorMinorPatch() {
        let parts = AgentInfo.version.split(separator: ".", omittingEmptySubsequences: false)
        XCTAssertEqual(parts.count, 3, "version \(AgentInfo.version) is not MAJOR.MINOR.PATCH")
        for part in parts {
            XCTAssertNotNil(UInt(part), "version \(AgentInfo.version) is not MAJOR.MINOR.PATCH")
            XCTAssertFalse(part.count > 1 && part.hasPrefix("0"), "version \(AgentInfo.version) has a leading zero")
        }
    }
}
