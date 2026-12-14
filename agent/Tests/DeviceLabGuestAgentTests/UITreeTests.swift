import DeviceLabGuestAgent
import Foundation
import XCTest

/// A `ui_tree` source that serves a fixed snapshot, standing in for the
/// macOS AX reader.
final class FixtureUITreeSource: UITreeSource, @unchecked Sendable {
    private let lock = NSLock()
    private var _snapshot: AXSnapshot
    private var _reason: String?
    private(set) var requests: [UITreeRequest] = []

    init(_ snapshot: AXSnapshot, unavailable reason: String? = nil) {
        _snapshot = snapshot
        _reason = reason
    }

    /// Nil: available; a string: why not (as without the Accessibility permission).
    var reason: String? {
        get { lock.lock(); defer { lock.unlock() }; return _reason }
        set { lock.lock(); _reason = newValue; lock.unlock() }
    }

    func unavailableReason() -> String? { reason }

    func snapshot(_ request: UITreeRequest) throws -> AXSnapshot {
        lock.lock()
        defer { lock.unlock() }
        requests.append(request)
        if let bundleID = request.bundleID, bundleID != _snapshot.app?.bundleID {
            throw ProtocolError(.failed, "no running app has the bundle id \(bundleID)")
        }
        return _snapshot
    }
}

/// The platform-independent half of `ui_tree`: AX snapshot -> unified tree.
/// Golden files: `Fixtures/uitree/<name>.snapshot.json` holds the call's
/// `params` and a fake AX snapshot; `<name>.expected.json` the exact result.
/// Regenerate with `UPDATE_GOLDEN=1 swift test --filter UITreeTests` and
/// review the diff.
final class UITreeTests: XCTestCase {
    private static let fixtures = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent()
        .appendingPathComponent("Fixtures/uitree")

    private struct Fixture: Decodable {
        var params: [String: JSONValue]
        var snapshot: AXSnapshot
    }

    private func golden(_ name: String, file: StaticString = #filePath, line: UInt = #line) throws {
        let input = Self.fixtures.appendingPathComponent("\(name).snapshot.json")
        let expectedURL = Self.fixtures.appendingPathComponent("\(name).expected.json")
        let fixture = try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: input))
        let result = try UITree.serve(fixture.params, source: FixtureUITreeSource(fixture.snapshot))

        let encoder = JSONEncoder()
        encoder.outputFormatting = [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes]
        var pretty = try encoder.encode(result)
        pretty.append(0x0A)
        if ProcessInfo.processInfo.environment["UPDATE_GOLDEN"] == "1" {
            try pretty.write(to: expectedURL)
        }
        let expected = try JSONValue.parse(Data(contentsOf: expectedURL))
        XCTAssertEqual(result, expected, "\(name): got\n\(String(decoding: pretty, as: UTF8.self))", file: file, line: line)
        try checkShape(result, file: file, line: line)
    }

    /// The checks DeviceLab's host client makes (`check_ui_tree` in
    /// `apps/api/app/engines/apple_common/guest.py`).
    private func checkShape(_ tree: JSONValue, file: StaticString = #filePath, line: UInt = #line) throws {
        guard case .array(let nodes)? = tree["nodes"], !nodes.isEmpty else {
            return XCTFail("no nodes", file: file, line: line)
        }
        var ids = Set<String>()
        for node in nodes {
            let id = try XCTUnwrap(node["id"]?.stringValue, file: file, line: line)
            XCTAssertTrue(ids.insert(id).inserted, "repeated id \(id)", file: file, line: line)
            XCTAssertNotNil(node["role"]?.stringValue, file: file, line: line)
            XCTAssertNotNil(node["name"]?.stringValue, file: file, line: line)
            for key in ["focused", "enabled", "secure"] {
                guard case .bool? = node[key] else { return XCTFail("\(id): \(key) not a bool", file: file, line: line) }
            }
            switch node["bounds"] {
            case .null?: break
            case .array(let b)? where b.count == 4 && b.allSatisfy({ $0.intValue != nil }): break
            default: XCTFail("\(id): bad bounds", file: file, line: line)
            }
            if node["secure"] == .bool(true) {
                XCTAssertEqual(node["value"], .null, "\(id): a secure node carries a value", file: file, line: line)
                XCTAssertEqual(node["children"], .array([]), file: file, line: line)
            }
        }
        for node in nodes {
            guard case .array(let children)? = node["children"] else { return XCTFail("children", file: file, line: line) }
            for child in children {
                XCTAssertTrue(ids.contains(child.stringValue ?? ""), "unknown child \(child)", file: file, line: line)
            }
        }
        XCTAssertTrue(ids.contains(tree["root"]?.stringValue ?? ""), file: file, line: line)
        XCTAssertNotNil(tree["screen"]?["w"]?.intValue, file: file, line: line)
        XCTAssertNotNil(tree["screen"]?["h"]?.intValue, file: file, line: line)
    }

    // MARK: golden files

    func testGoldenTextEdit() throws { try golden("textedit") }
    func testGoldenSecureFields() throws { try golden("secure-login") }
    func testGoldenNodeCap() throws { try golden("truncated") }
    func testGoldenNoFrontmostApp() throws { try golden("no-app") }

    // MARK: roles and bounds

    func testRoleMapping() {
        let cases: [(String, String?, String)] = [
            ("AXButton", nil, "button"), ("AXStaticText", nil, "statictext"),
            ("AXTextField", nil, "textbox"), ("AXTextArea", nil, "textbox"),
            ("AXTextField", "AXSecureTextField", "textbox"), ("AXCheckBox", nil, "checkbox"),
            ("AXCheckBox", "AXSwitch", "switch"), ("AXLink", nil, "link"),
            ("AXMenuItem", nil, "menuitem"), ("AXWindow", "AXDialog", "window"),
            ("AXSplitGroup", nil, "splitgroup"), ("AXPopUpButton", nil, "popupbutton"),
            ("AXScrollArea", nil, "scrollarea"), ("Custom Thing", nil, "customthing"), ("AX", nil, "unknown"),
        ]
        for (role, subrole, expected) in cases {
            XCTAssertEqual(UITree.unifiedRole(role: role, subrole: subrole), expected, "\(role)/\(subrole ?? "-")")
        }
    }

    func testPixelBounds() {
        XCTAssertEqual(UITree.pixelBounds(position: [10, 20], size: [30, 40], scale: 2),
                       .array([.int(20), .int(40), .int(60), .int(80)]))
        // Edges are rounded, so neighbours stay adjacent.
        XCTAssertEqual(UITree.pixelBounds(position: [0.3, 0], size: [0.4, 1], scale: 1),
                       .array([.int(0), .int(0), .int(1), .int(1)]))
        XCTAssertEqual(UITree.pixelBounds(position: nil, size: [1, 1], scale: 2), .null)
        XCTAssertEqual(UITree.pixelBounds(position: [1, 1], size: [-1, 1], scale: 2), .null)
        XCTAssertEqual(UITree.pixelBounds(position: [.nan, 1], size: [1, 1], scale: 2), .null)
        // A bad scale counts as 1.
        XCTAssertEqual(UITree.pixelBounds(position: [1, 2], size: [3, 4], scale: 0),
                       .array([.int(1), .int(2), .int(3), .int(4)]))
    }

    // MARK: caps

    private func wide(_ count: Int, text: String = "x") -> AXSnapshot {
        let buttons = (0..<count).map { AXElementSnapshot(role: "AXButton", title: "\(text)\($0)", position: [0, 0], size: [1, 1]) }
        return AXSnapshot(screen: .init(width: 100, height: 100, scale: 1), app: nil,
                          elements: [AXElementSnapshot(role: "AXWindow", title: "w", children: buttons)])
    }

    func testByteCapKeepsTheResultUnderTheMessageLimit() throws {
        // 3000 buttons with 4000-character names: about 12 MB uncut.
        let snapshot = wide(3000, text: String(repeating: "n", count: 4000))
        let tree = UITree.unified(snapshot, maxNodes: UITreeRequest.maxMaxNodes)
        XCTAssertEqual(tree["truncated"], .bool(true))
        let response = Response.result(id: 1, tree)
        XCTAssertLessThan(LineFramer.frame(response).count, GuestProtocol.maxLineBytes)
        try checkShape(tree)
    }

    func testLongTextIsCut() {
        let snapshot = AXSnapshot(screen: .init(width: 10, height: 10, scale: 1), app: nil, elements: [
            AXElementSnapshot(role: "AXTextArea", value: .string(String(repeating: "a", count: 10_000))),
        ])
        guard case .array(let nodes)? = UITree.unified(snapshot)["nodes"] else { return XCTFail("nodes") }
        XCTAssertEqual(nodes[1]["value"]?.stringValue?.count, UITree.maxText)
    }

    func testReaderTruncationIsReported() {
        var snapshot = wide(2)
        snapshot.truncated = true
        XCTAssertEqual(UITree.unified(snapshot)["truncated"], .bool(true))
        snapshot.truncated = nil
        XCTAssertNil(UITree.unified(snapshot)["truncated"])
    }

    func testMaxNodesOfOneIsJustTheDesktop() throws {
        let tree = try UITree.serve(["max_nodes": .int(1)], source: FixtureUITreeSource(wide(3)))
        XCTAssertEqual(tree["nodes"].map { node -> Int in
            if case .array(let a) = node { return a.count }
            return -1
        }, 1)
        XCTAssertEqual(tree["truncated"], .bool(true))
    }

    // MARK: params and availability

    func testParams() throws {
        XCTAssertEqual(try UITreeRequest.parse([:]), UITreeRequest(maxNodes: UITreeRequest.defaultMaxNodes))
        XCTAssertEqual(try UITreeRequest.parse(["max_nodes": .int(50), "bundle_id": .string("com.a.B")]),
                       UITreeRequest(maxNodes: 50, bundleID: "com.a.B"))
        XCTAssertEqual(try UITreeRequest.parse(["max_nodes": .int(1_000_000)]).maxNodes, UITreeRequest.maxMaxNodes)
        XCTAssertEqual(try UITreeRequest.parse(["max_nodes": .double(10)]).maxNodes, 10)
        XCTAssertEqual(try UITreeRequest.parse(["unknown": .bool(true)]), UITreeRequest())
        for bad: [String: JSONValue] in [
            ["max_nodes": .int(0)], ["max_nodes": .string("5")], ["max_nodes": .double(2.5)],
            ["bundle_id": .int(1)], ["bundle_id": .string("")],
        ] {
            XCTAssertThrowsError(try UITreeRequest.parse(bad)) { error in
                XCTAssertEqual((error as? ProtocolError)?.code, .badParams, "\(bad)")
            }
        }
    }

    func testUnavailableSourceIsUnsupported() {
        let source = FixtureUITreeSource(wide(1), unavailable: "the Accessibility permission is not granted")
        XCTAssertThrowsError(try UITree.serve([:], source: source)) { error in
            XCTAssertEqual(error as? ProtocolError, ProtocolError(.unsupported, "the Accessibility permission is not granted"))
        }
    }

    func testSnapshotsRoundTrip() throws {
        let fixture = Self.fixtures.appendingPathComponent("textedit.snapshot.json")
        let decoded = try JSONDecoder().decode(Fixture.self, from: Data(contentsOf: fixture)).snapshot
        let again = try JSONDecoder().decode(AXSnapshot.self, from: JSONEncoder().encode(decoded))
        XCTAssertEqual(decoded, again)
    }
}
