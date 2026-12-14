#if os(macOS)
import AppKit
import ApplicationServices
import Foundation

/// `ui_tree`'s reader on macOS: walks the AXUIElement tree of the frontmost
/// app (or the app `bundle_id` names) in the session helper, which runs in
/// the logged-in user's GUI session and holds the Accessibility permission.
///
/// It only copies attributes into an `AXSnapshot`; mapping to the unified
/// tree (roles, pixels, secure fields) is `UITree.unified`, which is tested
/// on Linux. This file is compiled only on macOS and is checked inside a
/// DeviceLab macOS VM.
public final class AXUITreeSource: UITreeSource, @unchecked Sendable {
    /// Levels below a top-level element (window or menu bar).
    public var maxDepth = 40
    /// Children read per element (a long table stops here).
    public var maxChildren = 500
    /// Time the walk may take; the host gives `ui_tree` 15 s by default.
    public var budget: TimeInterval = 8
    /// The AX messaging timeout per call, so an app that does not answer
    /// costs at most this much per attribute.
    public var callTimeout: Float = 1

    public init() {}

    public func unavailableReason() -> String? {
        if AXIsProcessTrusted() { return nil }
        return "the Accessibility permission is not granted to devicelab-guest-session "
            + "(System Settings > Privacy & Security > Accessibility)"
    }

    /// Asks macOS to show its Accessibility prompt for this binary, which
    /// also adds it, switched off, to the list in System Settings so the
    /// user can switch it on. Shows nothing when the permission is granted.
    @discardableResult
    public static func promptForPermission() -> Bool {
        // The value of kAXTrustedCheckOptionPrompt.
        let options = ["AXTrustedCheckOptionPrompt": true] as CFDictionary
        return AXIsProcessTrustedWithOptions(options)
    }

    public func snapshot(_ request: UITreeRequest) throws -> AXSnapshot {
        guard AXIsProcessTrusted() else {
            throw ProtocolError(.unsupported, unavailableReason() ?? "the Accessibility permission is not granted")
        }
        let systemWide = AXUIElementCreateSystemWide()
        // On the system-wide element this sets the timeout for every element.
        _ = AXUIElementSetMessagingTimeout(systemWide, callTimeout)

        let screen = Self.mainScreen()
        guard let pid = try Self.targetPID(request.bundleID, systemWide: systemWide) else {
            // No frontmost app (for example the login window): an empty desktop.
            return AXSnapshot(screen: screen, app: nil, elements: [])
        }
        let running = NSRunningApplication(processIdentifier: pid)
        let app = AXSnapshot.App(bundleID: running?.bundleIdentifier ?? request.bundleID,
                                 name: running?.localizedName)
        let appElement = AXUIElementCreateApplication(pid)

        let walk = Walk(maxNodes: request.maxNodes, maxDepth: maxDepth, maxChildren: maxChildren,
                        deadline: Date().addingTimeInterval(budget))
        walk.focused = Self.element(appElement, "AXFocusedUIElement")
        walk.focusedWindow = Self.element(appElement, "AXFocusedWindow")

        var tops: [AXUIElement] = Self.elements(appElement, "AXWindows")
        if let menuBar = Self.element(appElement, "AXMenuBar") { tops.append(menuBar) }
        let elements = walk.run(tops)
        return AXSnapshot(screen: screen, app: app, elements: elements, truncated: walk.truncated ? true : nil)
    }

    // MARK: the app

    private static func targetPID(_ bundleID: String?, systemWide: AXUIElement) throws -> pid_t? {
        if let bundleID {
            guard let app = NSRunningApplication.runningApplications(withBundleIdentifier: bundleID)
                .first(where: { !$0.isTerminated })
            else {
                throw ProtocolError(.failed, "no running app has the bundle id \(bundleID)")
            }
            return app.processIdentifier
        }
        // The AX API's own idea of the frontmost app is current without a
        // run loop, unlike NSWorkspace's cached frontmostApplication.
        if let focusedApp = element(systemWide, "AXFocusedApplication") {
            var pid: pid_t = 0
            if AXUIElementGetPid(focusedApp, &pid) == .success, pid > 0 { return pid }
        }
        return NSWorkspace.shared.frontmostApplication?.processIdentifier
    }

    // MARK: the screen

    /// The main display in points, and its pixels per point from the current
    /// display mode (pixelWidth / width: the backing scale factor).
    static func mainScreen() -> AXSnapshot.Screen {
        let display = CGMainDisplayID()
        let bounds = CGDisplayBounds(display)
        var scale = 1.0
        if let mode = CGDisplayCopyDisplayMode(display), mode.width > 0 {
            scale = Double(mode.pixelWidth) / Double(mode.width)
        } else if let backing = NSScreen.main?.backingScaleFactor, backing > 0 {
            scale = Double(backing)
        }
        return AXSnapshot.Screen(width: Double(bounds.width), height: Double(bounds.height), scale: scale)
    }

    // MARK: attributes

    static func copy(_ element: AXUIElement, _ attribute: String) -> CFTypeRef? {
        var value: CFTypeRef?
        guard AXUIElementCopyAttributeValue(element, attribute as CFString, &value) == .success else { return nil }
        return value
    }

    static func element(_ element: AXUIElement, _ attribute: String) -> AXUIElement? {
        guard let value = copy(element, attribute), CFGetTypeID(value) == AXUIElementGetTypeID() else { return nil }
        return (value as! AXUIElement)
    }

    static func elements(_ element: AXUIElement, _ attribute: String) -> [AXUIElement] {
        guard let value = copy(element, attribute), CFGetTypeID(value) == CFArrayGetTypeID() else { return [] }
        return axElements(value as! NSArray)
    }

    static func string(_ element: AXUIElement, _ attribute: String) -> String? {
        guard let value = copy(element, attribute), CFGetTypeID(value) == CFStringGetTypeID() else { return nil }
        return value as? String
    }

    static func bool(_ element: AXUIElement, _ attribute: String) -> Bool? {
        guard let value = copy(element, attribute) else { return nil }
        if CFGetTypeID(value) == CFBooleanGetTypeID() { return CFBooleanGetValue((value as! CFBoolean)) }
        if CFGetTypeID(value) == CFNumberGetTypeID() { return (value as? NSNumber)?.boolValue }
        return nil
    }

    static func number(_ element: AXUIElement, _ attribute: String) -> Int? {
        guard let value = copy(element, attribute), CFGetTypeID(value) == CFNumberGetTypeID() else { return nil }
        return (value as? NSNumber)?.intValue
    }

    static func point(_ element: AXUIElement) -> [Double]? {
        guard let value = copy(element, "AXPosition"), CFGetTypeID(value) == AXValueGetTypeID() else { return nil }
        var p = CGPoint.zero
        guard AXValueGetValue((value as! AXValue), .cgPoint, &p) else { return nil }
        return [Double(p.x), Double(p.y)]
    }

    static func size(_ element: AXUIElement) -> [Double]? {
        guard let value = copy(element, "AXSize"), CFGetTypeID(value) == AXValueGetTypeID() else { return nil }
        var s = CGSize.zero
        guard AXValueGetValue((value as! AXValue), .cgSize, &s) else { return nil }
        return [Double(s.width), Double(s.height)]
    }

    /// `AXValue` when it is text, a number or a boolean.
    static func value(_ element: AXUIElement) -> JSONValue? {
        guard let value = copy(element, "AXValue") else { return nil }
        let type = CFGetTypeID(value)
        if type == CFStringGetTypeID() { return (value as? String).map { .string($0) } }
        if type == CFBooleanGetTypeID() { return .bool(CFBooleanGetValue((value as! CFBoolean))) }
        if type == CFNumberGetTypeID(), let n = value as? NSNumber {
            let d = n.doubleValue
            if d.isFinite, d == d.rounded(), abs(d) < 1e15 { return .int(Int(d)) }
            return d.isFinite ? .double(d) : nil
        }
        return nil
    }

    static func children(_ element: AXUIElement, max: Int) -> [AXUIElement] {
        guard max > 0 else { return [] }
        var values: CFArray?
        let err = AXUIElementCopyAttributeValues(element, "AXChildren" as CFString, 0, max, &values)
        guard err == .success, let values else { return [] }
        return axElements(values as NSArray)
    }

    /// The AXUIElements in an array (anything else is skipped).
    static func axElements(_ array: NSArray) -> [AXUIElement] {
        array.compactMap { item -> AXUIElement? in
            let ref = item as AnyObject
            guard CFGetTypeID(ref) == AXUIElementGetTypeID() else { return nil }
            return (ref as! AXUIElement)
        }
    }

    static func childCount(_ element: AXUIElement) -> Int {
        var count: CFIndex = 0
        guard AXUIElementGetAttributeValueCount(element, "AXChildren" as CFString, &count) == .success else { return 0 }
        return count
    }

    // MARK: the walk

    /// A breadth-first walk with node, depth, per-element children and time
    /// caps, so a cut still shows the windows and their upper levels.
    private final class Walk {
        final class Pending {
            let element: AXUIElement
            let depth: Int
            var snapshot: AXElementSnapshot
            var children: [Pending] = []
            init(element: AXUIElement, depth: Int, snapshot: AXElementSnapshot) {
                self.element = element
                self.depth = depth
                self.snapshot = snapshot
            }
        }

        let maxNodes: Int
        let maxDepth: Int
        let maxChildren: Int
        let deadline: Date
        var focused: AXUIElement?
        var focusedWindow: AXUIElement?
        var truncated = false
        private var count = 1 // the root the mapper adds

        init(maxNodes: Int, maxDepth: Int, maxChildren: Int, deadline: Date) {
            self.maxNodes = maxNodes
            self.maxDepth = maxDepth
            self.maxChildren = maxChildren
            self.deadline = deadline
        }

        func run(_ tops: [AXUIElement]) -> [AXElementSnapshot] {
            var roots: [Pending] = []
            var queue: [Pending] = []
            for element in tops {
                guard let pending = admit(element, depth: 0) else { break }
                roots.append(pending)
                queue.append(pending)
            }
            var head = 0
            walking: while head < queue.count {
                let parent = queue[head]
                head += 1
                if parent.snapshot.isSecure { continue } // a password field's children are never read
                if parent.depth >= maxDepth {
                    if AXUITreeSource.childCount(parent.element) > 0 { truncated = true }
                    continue
                }
                let total = AXUITreeSource.childCount(parent.element)
                if total > maxChildren { truncated = true }
                for child in AXUITreeSource.children(parent.element, max: min(total, maxChildren)) {
                    guard let pending = admit(child, depth: parent.depth + 1) else { break walking }
                    parent.children.append(pending)
                    queue.append(pending)
                }
            }
            return roots.map(Self.finish)
        }

        private static func finish(_ pending: Pending) -> AXElementSnapshot {
            var snapshot = pending.snapshot
            snapshot.children = pending.children.map(finish)
            return snapshot
        }

        /// Reads one element, or nil (and `truncated`) when a cap is reached.
        private func admit(_ element: AXUIElement, depth: Int) -> Pending? {
            if count >= maxNodes || Date() >= deadline {
                truncated = true
                return nil
            }
            count += 1
            return Pending(element: element, depth: depth, snapshot: read(element))
        }

        private func read(_ element: AXUIElement) -> AXElementSnapshot {
            let role = AXUITreeSource.string(element, "AXRole") ?? "AXUnknown"
            var snapshot = AXElementSnapshot(role: role)
            snapshot.subrole = AXUITreeSource.string(element, "AXSubrole")
            snapshot.title = AXUITreeSource.string(element, "AXTitle")
            snapshot.description = AXUITreeSource.string(element, "AXDescription")
            snapshot.position = AXUITreeSource.point(element)
            snapshot.size = AXUITreeSource.size(element)
            snapshot.enabled = AXUITreeSource.bool(element, "AXEnabled")
            snapshot.selected = AXUITreeSource.bool(element, "AXSelected")
            snapshot.expanded = AXUITreeSource.bool(element, "AXExpanded")
            if let focused, CFEqual(focused, element) {
                snapshot.focused = true
            } else if role == "AXWindow", let focusedWindow {
                snapshot.focused = CFEqual(focusedWindow, element)
            } else {
                snapshot.focused = AXUITreeSource.bool(element, "AXFocused")
            }
            if snapshot.isSecure {
                // Never read a password field's value; only whether it holds text.
                snapshot.filled = AXUITreeSource.number(element, "AXNumberOfCharacters").map { $0 > 0 }
            } else {
                snapshot.value = AXUITreeSource.value(element)
            }
            return snapshot
        }
    }
}
#endif
