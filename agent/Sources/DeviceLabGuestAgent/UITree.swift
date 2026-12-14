import Foundation

// `ui_tree` (DeviceLab `guest-protocol.md`, "ui_tree"; plan item MAC-7).
//
// Two halves:
//
// - The platform-independent half, here: a plain snapshot of what the
//   accessibility API reported (`AXSnapshot`, in points, with AX role names)
//   and the mapping from it to DeviceLab's unified UI tree (roles, bounds in
//   screen pixels, secure fields, the node and size caps). It builds and is
//   tested on Linux, with golden files (`Tests/.../Fixtures/uitree`).
// - The macOS half, `AXUITreeSource` in `AXReader.swift`: walks AXUIElement
//   in the session helper and fills an `AXSnapshot`. Only it touches Darwin.

/// What the accessibility API reported, before mapping. Coordinates are the
/// AX API's: points, origin at the top left of the main display.
public struct AXSnapshot: Codable, Equatable, Sendable {
    public struct Screen: Codable, Equatable, Sendable {
        /// The main display's size in points.
        public var width: Double
        public var height: Double
        /// Pixels per point (the display's backing scale factor: 2 on Retina).
        public var scale: Double

        public init(width: Double, height: Double, scale: Double) {
            self.width = width
            self.height = height
            self.scale = scale
        }
    }

    public struct App: Codable, Equatable, Sendable {
        public var bundleID: String?
        public var name: String?

        public init(bundleID: String?, name: String?) {
            self.bundleID = bundleID
            self.name = name
        }

        enum CodingKeys: String, CodingKey {
            case bundleID = "bundle_id"
            case name
        }
    }

    public var screen: Screen
    /// The app read (the frontmost one, or the one `bundle_id` named); nil
    /// when there is none (for example at the login window).
    public var app: App?
    /// The app's top-level elements: its windows, then its menu bar.
    public var elements: [AXElementSnapshot]
    /// The reader stopped early (node, depth or time cap).
    public var truncated: Bool?

    public init(screen: Screen, app: App?, elements: [AXElementSnapshot], truncated: Bool? = nil) {
        self.screen = screen
        self.app = app
        self.elements = elements
        self.truncated = truncated
    }
}

/// One AXUIElement as read: its attributes, already copied out.
public struct AXElementSnapshot: Codable, Equatable, Sendable {
    /// `AXRole`, for example `AXButton`.
    public var role: String
    public var subrole: String?
    public var title: String?
    public var description: String?
    /// `AXValue` when it is text, a number or a boolean. The reader never
    /// reads it for a secure field; the mapper drops it there regardless.
    public var value: JSONValue?
    /// `AXPosition` (`[x, y]`) and `AXSize` (`[w, h]`), in points.
    public var position: [Double]?
    public var size: [Double]?
    public var enabled: Bool?
    public var focused: Bool?
    public var selected: Bool?
    public var expanded: Bool?
    /// Secure fields only: whether they hold text (from `AXNumberOfCharacters`).
    public var filled: Bool?
    public var children: [AXElementSnapshot]?

    public init(role: String, subrole: String? = nil, title: String? = nil, description: String? = nil,
                value: JSONValue? = nil, position: [Double]? = nil, size: [Double]? = nil,
                enabled: Bool? = nil, focused: Bool? = nil, selected: Bool? = nil, expanded: Bool? = nil,
                filled: Bool? = nil, children: [AXElementSnapshot]? = nil) {
        self.role = role
        self.subrole = subrole
        self.title = title
        self.description = description
        self.value = value
        self.position = position
        self.size = size
        self.enabled = enabled
        self.focused = focused
        self.selected = selected
        self.expanded = expanded
        self.filled = filled
        self.children = children
    }

    /// A password field: `AXSecureTextField` as the role or (as AppKit
    /// reports it) the subrole of an `AXTextField`.
    public var isSecure: Bool {
        role == "AXSecureTextField" || subrole == "AXSecureTextField"
    }
}

/// `ui_tree`'s parameters.
public struct UITreeRequest: Equatable, Sendable {
    /// The guest's own cap when the host sends no `max_nodes`.
    public static let defaultMaxNodes = 2500
    /// A larger `max_nodes` is lowered to this.
    public static let maxMaxNodes = 20_000

    public var maxNodes: Int
    /// Read this app instead of the frontmost one (an optional, additive
    /// parameter: an app's bundle identifier).
    public var bundleID: String?

    public init(maxNodes: Int = UITreeRequest.defaultMaxNodes, bundleID: String? = nil) {
        self.maxNodes = maxNodes
        self.bundleID = bundleID
    }

    public static func parse(_ params: [String: JSONValue]) throws -> UITreeRequest {
        var request = UITreeRequest()
        switch params["max_nodes"] {
        case nil, .some(.null):
            break
        case .some(.int(let n)) where n >= 1:
            request.maxNodes = min(n, maxMaxNodes)
        case .some(.double(let d)) where d >= 1 && d.isFinite && d == d.rounded():
            request.maxNodes = d >= Double(maxMaxNodes) ? maxMaxNodes : Int(d)
        default:
            throw ProtocolError(.badParams, "max_nodes must be a positive integer")
        }
        switch params["bundle_id"] {
        case nil, .some(.null):
            break
        case .some(.string(let s)) where !s.isEmpty:
            request.bundleID = s
        default:
            throw ProtocolError(.badParams, "bundle_id must be a non-empty string")
        }
        return request
    }
}

/// Where `ui_tree` reads from: the AX API on macOS (`AXUITreeSource`), a
/// fixture in tests.
public protocol UITreeSource: Sendable {
    /// Nil when `ui_tree` can be served now; otherwise why not (for example
    /// the Accessibility permission is missing). Cheap: polled every few
    /// seconds by the session helper.
    func unavailableReason() -> String?
    /// Reads the tree. Throws a `ProtocolError` (`failed` for an app that is
    /// not running, `unsupported` when the permission went away).
    func snapshot(_ request: UITreeRequest) throws -> AXSnapshot
}

public enum UITree {
    /// What a whole `ui_tree` result may take once encoded, leaving room
    /// under the protocol's 4 MiB message limit for the response envelope.
    public static let defaultMaxBytes = GuestProtocol.maxLineBytes - 64 * 1024
    /// Longest `name` or `value` kept, in characters; longer text is cut.
    public static let maxText = 4096

    /// Serves one `ui_tree` call from `source`.
    public static func serve(_ params: [String: JSONValue], source: UITreeSource) throws -> JSONValue {
        let request = try UITreeRequest.parse(params)
        if let reason = source.unavailableReason() {
            throw ProtocolError(.unsupported, reason)
        }
        let snapshot = try source.snapshot(request)
        return unified(snapshot, maxNodes: request.maxNodes)
    }

    // MARK: roles

    /// AX roles with a word in the unified vocabulary (the words DeviceLab's
    /// other engines use). Any other role keeps its AX name, lower case,
    /// without the `AX` prefix (`AXSplitGroup` -> `splitgroup`).
    static let roleMap: [String: String] = [
        "AXButton": "button",
        "AXStaticText": "statictext",
        "AXTextField": "textbox",
        "AXTextArea": "textbox",
        "AXSecureTextField": "textbox",
        "AXComboBox": "combobox",
        "AXCheckBox": "checkbox",
        "AXRadioButton": "radiobutton",
        "AXLink": "link",
        "AXMenuItem": "menuitem",
        "AXMenuBarItem": "menuitem",
        "AXMenuBar": "menubar",
        "AXWindow": "window",
        "AXSlider": "slider",
        "AXImage": "image",
        "AXHeading": "heading",
        "AXToolbar": "toolbar",
        "AXTabGroup": "tablist",
        "AXCell": "cell",
        "AXWebArea": "document",
    ]

    /// Subroles that make a role more specific.
    static let subroleMap: [String: [String: String]] = [
        "AXCheckBox": ["AXSwitch": "switch", "AXToggle": "togglebutton"],
        "AXRadioButton": ["AXTabButton": "tab"],
    ]

    /// The unified role for an AX role and subrole.
    public static func unifiedRole(role: String, subrole: String? = nil) -> String {
        if let subrole, let specific = subroleMap[role]?[subrole] { return specific }
        if let mapped = roleMap[role] { return mapped }
        var name = Substring(role)
        if name.hasPrefix("AX") { name = name.dropFirst(2) }
        let lowered = name.lowercased().filter { !$0.isWhitespace }
        return lowered.isEmpty ? "unknown" : lowered
    }

    /// Roles whose `AXValue` is an on/off state (0, 1, 2 = mixed), reported
    /// as `checked` rather than `value`.
    static let checkableRoles: Set<String> = ["AXCheckBox", "AXRadioButton"]

    // MARK: bounds

    /// `[x, y, w, h]` in screen pixels from AX points, or null when the
    /// element has no usable position and size. Edges are rounded, so
    /// adjacent elements stay adjacent.
    public static func pixelBounds(position: [Double]?, size: [Double]?, scale: Double) -> JSONValue {
        guard let position, let size, position.count == 2, size.count == 2 else { return .null }
        let s = scale.isFinite && scale > 0 ? scale : 1
        let x = position[0], y = position[1], w = size[0], h = size[1]
        guard [x, y, w, h].allSatisfy({ $0.isFinite }), w >= 0, h >= 0 else { return .null }
        let x0 = pixel(x * s), y0 = pixel(y * s)
        let x1 = pixel((x + w) * s), y1 = pixel((y + h) * s)
        return .array([.int(x0), .int(y0), .int(max(0, x1 - x0)), .int(max(0, y1 - y0))])
    }

    private static func pixel(_ v: Double) -> Int {
        let r = v.rounded()
        if r >= Double(Int32.max) { return Int(Int32.max) }
        if r <= Double(Int32.min) { return Int(Int32.min) }
        return Int(r)
    }

    // MARK: the tree

    /// Maps a snapshot to the unified tree: a `desktop` root the size of the
    /// screen whose children are the app's top-level elements. At most
    /// `maxNodes` nodes (root included) and `maxBytes` encoded, taken
    /// breadth first, so a cut tree still shows the windows and their upper
    /// levels; a cut sets the extra top-level field `truncated: true`.
    public static func unified(_ snapshot: AXSnapshot, maxNodes: Int = UITreeRequest.defaultMaxNodes,
                               maxBytes: Int = UITree.defaultMaxBytes) -> JSONValue {
        let scale = snapshot.screen.scale.isFinite && snapshot.screen.scale > 0 ? snapshot.screen.scale : 1
        let screenW = max(0, pixel(snapshot.screen.width * scale))
        let screenH = max(0, pixel(snapshot.screen.height * scale))

        var top: [String: JSONValue] = [
            "root": .string("root"),
            "screen": .object(["w": .int(screenW), "h": .int(screenH)]),
        ]
        if let bundleID = snapshot.app?.bundleID, !bundleID.isEmpty {
            top["app"] = .string(bundleID)
        }
        let windows = snapshot.elements.filter { $0.role == "AXWindow" }
        if let window = windows.first(where: { $0.focused == true }) ?? windows.first {
            let title = clip(window.title ?? "")
            if !title.isEmpty { top["title"] = .string(title) }
        }

        // Breadth-first admission. `parent` indexes into `admitted`.
        struct Admitted {
            var id: String
            var fields: [String: JSONValue]
            var children: [Int] = []
        }
        let root: [String: JSONValue] = [
            "role": .string("desktop"), "name": .string(""), "value": .null,
            "bounds": .array([.int(0), .int(0), .int(screenW), .int(screenH)]),
            "focused": .bool(false), "enabled": .bool(true), "secure": .bool(false),
        ]
        var admitted = [Admitted(id: "root", fields: root)]
        // The envelope and the root, roughly; each node adds its own size.
        var bytes = JSONValue.object(top).serialized().count + nodeJSON(id: "root", root, children: []).serialized().count + 16
        var truncated = snapshot.truncated == true
        let nodeCap = max(1, maxNodes)

        var queue: [(element: AXElementSnapshot, parent: Int)] = snapshot.elements.map { ($0, 0) }
        var head = 0
        while head < queue.count {
            let (element, parent) = queue[head]
            head += 1
            if admitted.count >= nodeCap {
                truncated = true
                break
            }
            let id = "n\(admitted.count)"
            let fields = nodeFields(element, scale: scale)
            // This node, plus its id in the parent's `children`.
            let cost = nodeJSON(id: id, fields, children: []).serialized().count + id.count + 4
            if bytes + cost > maxBytes {
                truncated = true
                break
            }
            bytes += cost
            let index = admitted.count
            admitted.append(Admitted(id: id, fields: fields))
            admitted[parent].children.append(index)
            if !element.isSecure {
                for child in element.children ?? [] { queue.append((child, index)) }
            }
        }

        // Emit depth first (document order), which reads like the screen.
        var nodes: [JSONValue] = []
        nodes.reserveCapacity(admitted.count)
        var stack = [0]
        while let index = stack.popLast() {
            let node = admitted[index]
            nodes.append(nodeJSON(id: node.id, node.fields, children: node.children.map { admitted[$0].id }))
            stack.append(contentsOf: node.children.reversed())
        }
        top["nodes"] = .array(nodes)
        if truncated { top["truncated"] = .bool(true) }
        return .object(top)
    }

    private static func nodeJSON(id: String, _ fields: [String: JSONValue], children: [String]) -> JSONValue {
        var node = fields
        node["id"] = .string(id)
        node["children"] = .array(children.map { .string($0) })
        return .object(node)
    }

    /// One node's fields, without `id` and `children`.
    static func nodeFields(_ element: AXElementSnapshot, scale: Double) -> [String: JSONValue] {
        let secure = element.isSecure
        let role = unifiedRole(role: element.role, subrole: element.subrole)

        var name = element.title ?? ""
        if name.isEmpty { name = element.description ?? "" }
        var value: JSONValue = .null
        var checked: JSONValue?
        if !secure {
            if checkableRoles.contains(element.role) {
                // A tab's state is `selected`, not `checked`.
                if role != "tab" { checked = checkedState(element.value) }
            } else if element.role == "AXStaticText" {
                // A label's text is its AXValue; it is the label's name.
                if name.isEmpty, case .string(let text)? = element.value { name = text }
            } else {
                value = plainValue(element.value)
            }
        }

        var fields: [String: JSONValue] = [
            "role": .string(role),
            "name": .string(clip(name)),
            "value": value,
            "bounds": pixelBounds(position: element.position, size: element.size, scale: scale),
            "focused": .bool(element.focused ?? false),
            "enabled": .bool(element.enabled ?? true),
            "secure": .bool(secure),
        ]
        if let checked { fields["checked"] = checked }
        if let selected = element.selected { fields["selected"] = .bool(selected) }
        if let expanded = element.expanded { fields["expanded"] = .bool(expanded) }
        if secure, let filled = element.filled { fields["filled"] = .bool(filled) }
        return fields
    }

    /// A value the unified tree can carry: a string (cut to `maxText`) or a
    /// finite number. Booleans and anything else are dropped.
    static func plainValue(_ value: JSONValue?) -> JSONValue {
        switch value {
        case .string(let s)?: return .string(clip(s))
        case .int(let i)?: return .int(i)
        case .double(let d)? where d.isFinite:
            if d == d.rounded(), abs(d) < 1e15 { return .int(Int(d)) }
            return .double(d)
        default: return .null
        }
    }

    /// AX on/off values: 0 off, 1 on, 2 mixed.
    static func checkedState(_ value: JSONValue?) -> JSONValue {
        switch value {
        case .int(2)?: return .string("mixed")
        case .double(let d)? where d == 2: return .string("mixed")
        case .int(let i)?: return .bool(i != 0)
        case .double(let d)?: return .bool(d != 0)
        case .bool(let b)?: return .bool(b)
        default: return .bool(false)
        }
    }

    static func clip(_ s: String) -> String {
        s.count <= maxText ? s : String(s.prefix(maxText))
    }
}
