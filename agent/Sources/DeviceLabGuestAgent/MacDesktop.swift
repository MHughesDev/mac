#if os(macOS)
import AppKit
import CoreGraphics
import Foundation

/// `DesktopServices` on macOS, for the session helper in the user's Aqua
/// session: Launch Services through `NSWorkspace`, the general
/// `NSPasteboard` (text only) and the main display's mode through
/// CoreGraphics. Not exercised by the Linux tests; check it in a DeviceLab
/// macOS VM.
public final class MacDesktop: DesktopServices, @unchecked Sendable {
    public init() {}

    public var methods: Set<String> { Set(Desktop.allMethods) }

    public func openURL(_ url: URL) throws {
        let workspace = NSWorkspace.shared
        if workspace.open(url) { return }
        let scheme = url.scheme ?? "?"
        if workspace.urlForApplication(toOpen: url) == nil {
            throw ProtocolError(.failed, "no application opens \(scheme): URLs in this guest")
        }
        throw ProtocolError(.failed, "macOS could not open the \(scheme): URL")
    }

    public func clipboardText() throws -> String? {
        NSPasteboard.general.string(forType: .string)
    }

    public func setClipboardText(_ text: String) throws {
        let pasteboard = NSPasteboard.general
        pasteboard.clearContents()
        guard pasteboard.setString(text, forType: .string) else {
            throw ProtocolError(.failed, "the text could not be put on the clipboard")
        }
    }

    public func setDisplaySize(_ request: DisplaySizeRequest) throws -> DisplayMode {
        let display = CGMainDisplayID()
        let options = [kCGDisplayShowDuplicateLowResolutionModes as String: true] as CFDictionary
        let all = (CGDisplayCopyAllDisplayModes(display, options) as? [CGDisplayMode]) ?? []
        let usable = all.filter { $0.isUsableForDesktopGUI() }
        guard !usable.isEmpty else {
            throw ProtocolError(.failed, "the display offers no mode that can be set")
        }
        let current = CGDisplayCopyDisplayMode(display).map(Self.info)
        guard let index = DisplayMode.nearest(to: request, in: usable.map(Self.info), current: current) else {
            throw ProtocolError(.failed, "the display offers no mode that can be set")
        }
        let chosen = usable[index]
        if let mode = CGDisplayCopyDisplayMode(display), mode.ioDisplayModeID == chosen.ioDisplayModeID {
            return Self.info(chosen)
        }
        var pending: CGDisplayConfigRef?
        guard CGBeginDisplayConfiguration(&pending) == .success, let config = pending else {
            throw ProtocolError(.failed, "the display configuration could not be started")
        }
        let configured = CGConfigureDisplayWithDisplayMode(config, display, chosen, nil)
        guard configured == .success else {
            CGCancelDisplayConfiguration(config)
            throw ProtocolError(.failed, "the display mode could not be set (CoreGraphics error \(configured.rawValue))")
        }
        // Permanently: the mode stays for this user after logout and reboot.
        let completed = CGCompleteDisplayConfiguration(config, .permanently)
        guard completed == .success else {
            throw ProtocolError(.failed, "the display mode could not be set (CoreGraphics error \(completed.rawValue))")
        }
        return CGDisplayCopyDisplayMode(display).map(Self.info) ?? Self.info(chosen)
    }

    private static func info(_ mode: CGDisplayMode) -> DisplayMode {
        DisplayMode(width: mode.pixelWidth, height: mode.pixelHeight,
                    hiDPI: mode.pixelWidth > mode.width, refreshRate: mode.refreshRate)
    }
}
#endif
