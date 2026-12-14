import Foundation

// The GUI-session methods of MAC-8 (DeviceLab `docs/api/guest-protocol.md`):
// `open_url`, `clipboard_get`, `clipboard_set` and `set_display_size`.
//
// They need the logged-in user's GUI session (Launch Services, the general
// pasteboard, the WindowServer's display configuration), so the session
// helper serves them and the daemon relays them, like `exec`. This file holds
// the portable part (parameter checks, result shapes, the display-mode
// choice); the macOS calls are behind `DesktopServices`, implemented with
// AppKit and CoreGraphics in `MacDesktop.swift`. On Linux there is no
// implementation, so a helper built there does not offer these methods, and
// tests plug in a double.

/// What the GUI-session methods need from the operating system. Each call
/// throws a `ProtocolError` (or any error, reported as `failed`).
public protocol DesktopServices: Sendable {
    /// The protocol methods this implementation can serve. The helper
    /// registers only these with the daemon, so only these are advertised.
    var methods: Set<String> { get }
    /// Opens `url` with its default handler (`NSWorkspace.open`).
    func openURL(_ url: URL) throws
    /// The general pasteboard's text, nil when it holds none.
    func clipboardText() throws -> String?
    /// Replaces the general pasteboard's contents with `text`.
    func setClipboardText(_ text: String) throws
    /// Sets the main display's mode to the one nearest `width` x `height`
    /// pixels and returns the mode actually set, in pixels.
    func setDisplaySize(_ request: DisplaySizeRequest) throws -> DisplayMode
}

public enum Desktop {
    /// The methods `DesktopServices` covers, in the order they are advertised.
    public static let allMethods = ["open_url", "clipboard_get", "clipboard_set", "set_display_size"]

    /// The real implementation on macOS; nil elsewhere (a Linux build of the
    /// helper serves only `exec`).
    public static func platformDefault() -> DesktopServices? {
        #if os(macOS)
        return MacDesktop()
        #else
        return nil
        #endif
    }

    /// Serves one desktop method. Bad params are `bad_params`; the method
    /// must be one of `allMethods`.
    public static func handle(_ method: String, _ params: [String: JSONValue], with desktop: DesktopServices,
                              maxMessageBytes: Int = GuestProtocol.maxLineBytes) throws -> JSONValue {
        switch method {
        case "open_url":
            try desktop.openURL(try parseURL(params))
            return .object([:])
        case "clipboard_get":
            return try clipboardResult(try desktop.clipboardText(), maxMessageBytes: maxMessageBytes)
        case "clipboard_set":
            guard let text = params["text"]?.stringValue else {
                throw ProtocolError(.badParams, "clipboard_set needs text, a string")
            }
            try desktop.setClipboardText(text)
            return .object([:])
        case "set_display_size":
            let mode = try desktop.setDisplaySize(try DisplaySizeRequest.parse(params))
            return .object(["width": .int(mode.width), "height": .int(mode.height)])
        default:
            throw ProtocolError(.unsupported, "the session helper does not serve \(method)")
        }
    }

    /// `open_url`'s `url`: an absolute URL with a scheme. The protocol opens
    /// it "with the default handler" and names no allowed schemes, so any
    /// well-formed scheme is accepted (`https:`, `mailto:`, `file:`, an app's
    /// own scheme); one no app handles fails when opened.
    public static func parseURL(_ params: [String: JSONValue]) throws -> URL {
        guard let text = params["url"]?.stringValue, !text.isEmpty else {
            throw ProtocolError(.badParams, "open_url needs url, a non-empty string")
        }
        if text.unicodeScalars.contains(where: { $0.properties.isWhitespace || $0.value < 0x20 || $0.value == 0x7F }) {
            throw ProtocolError(.badParams, "url must not contain spaces or control characters")
        }
        guard let colon = text.firstIndex(of: ":"), isScheme(text[..<colon]),
              let url = URL(string: text), url.scheme != nil
        else {
            throw ProtocolError(.badParams, "url must be an absolute URL with a scheme, such as https://example.com")
        }
        return url
    }

    /// RFC 3986: `ALPHA *( ALPHA / DIGIT / "+" / "-" / "." )`.
    static func isScheme(_ s: Substring) -> Bool {
        guard let first = s.unicodeScalars.first, first.isASCII, CharacterSet.letters.contains(first) else { return false }
        return s.unicodeScalars.allSatisfy { c in
            c.isASCII && (CharacterSet.alphanumerics.contains(c) || c == "+" || c == "-" || c == ".")
        }
    }

    /// `{"text": "…"}` or `{"text": null}`. Text whose answer would not fit
    /// in one message is `failed` (the protocol has no chunked clipboard).
    static func clipboardResult(_ text: String?, maxMessageBytes: Int) throws -> JSONValue {
        guard let text else { return .object(["text": .null]) }
        let value = JSONValue.object(["text": .string(text)])
        // Room for the response envelope ({"id":…,"result":…} and the newline).
        if value.serialized().count + 64 > maxMessageBytes {
            throw ProtocolError(.failed, "the clipboard's text (\(text.utf8.count) bytes) is too large for one message of at most \(maxMessageBytes) bytes")
        }
        return value
    }
}

/// `set_display_size`'s params: `{"width": n, "height": n, "dpi"?: n}`.
public struct DisplaySizeRequest: Equatable, Sendable {
    /// Larger than any display mode macOS offers; anything beyond is a mistake.
    public static let maxPixels = 16384

    public var width: Int
    public var height: Int
    public var dpi: Int?

    public init(width: Int, height: Int, dpi: Int? = nil) {
        self.width = width
        self.height = height
        self.dpi = dpi
    }

    public static func parse(_ params: [String: JSONValue]) throws -> DisplaySizeRequest {
        func pixels(_ name: String) throws -> Int {
            guard let n = params[name]?.intValue, n > 0, n <= maxPixels else {
                throw ProtocolError(.badParams, "set_display_size needs \(name), an integer from 1 to \(maxPixels)")
            }
            return n
        }
        var request = DisplaySizeRequest(width: try pixels("width"), height: try pixels("height"))
        switch params["dpi"] {
        case nil, .some(.null): break
        case .some(.int(let d)) where d > 0 && d <= 1000: request.dpi = d
        default: throw ProtocolError(.badParams, "dpi must be a positive integer")
        }
        return request
    }

    /// The agent's reading of `dpi`: 144 or more asks for a HiDPI (Retina,
    /// 2x) mode, less for a 1x mode. Without it the current scale is kept.
    public var wantsHiDPI: Bool? { dpi.map { $0 >= 144 } }
}

/// A display mode as the choice needs it.
public struct DisplayMode: Equatable, Sendable {
    /// Size in pixels (what DeviceLab's frames show).
    public var width: Int
    public var height: Int
    /// True when the mode draws at 2x (its points are half its pixels).
    public var hiDPI: Bool
    public var refreshRate: Double

    public init(width: Int, height: Int, hiDPI: Bool = false, refreshRate: Double = 0) {
        self.width = width
        self.height = height
        self.hiDPI = hiDPI
        self.refreshRate = refreshRate
    }

    /// The mode nearest the request: least pixel distance from the asked
    /// size, then the asked (or current) scale, then the current refresh
    /// rate. nil when there are no modes.
    public static func nearest(to request: DisplaySizeRequest, in modes: [DisplayMode], current: DisplayMode?) -> Int? {
        let hiDPI = request.wantsHiDPI ?? current?.hiDPI ?? false
        let rate = current?.refreshRate ?? 0
        func key(_ m: DisplayMode) -> (Int, Int, Double) {
            (abs(m.width - request.width) + abs(m.height - request.height),
             m.hiDPI == hiDPI ? 0 : 1,
             abs(m.refreshRate - rate))
        }
        return modes.indices.min { key(modes[$0]) < key(modes[$1]) }
    }
}
