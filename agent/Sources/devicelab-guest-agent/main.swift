// devicelab-guest-agent: the DeviceLab macOS guest agent (DeviceLab ADR-0029).
//
// Runs as a launchd daemon inside a DeviceLab macOS VM and serves the guest
// protocol (devicelab-guest/1) to the host over vsock.

import DeviceLabGuestAgent
import Foundation

let usage = """
    usage: devicelab-guest-agent [--listen ENDPOINT] [--token-file PATH]
           devicelab-guest-agent --version

      --listen      vsock:PORT (default vsock:\(GuestProtocol.defaultVsockPort), macOS only),
                    unix:PATH or tcp:PORT (127.0.0.1 only; for tests)
      --token-file  the per-device token DeviceLab provisions
                    (default \(GuestProtocol.defaultTokenPath), mode 0600)

    """

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("devicelab-guest-agent: \(message)\n".utf8))
    exit(2)
}

let logSink: LogSink = { message in
    let stamp = ISO8601DateFormatter().string(from: Date())
    FileHandle.standardError.write(Data("\(stamp) \(message)\n".utf8))
}

var listenSpec = "vsock:\(GuestProtocol.defaultVsockPort)"
var tokenPath = GuestProtocol.defaultTokenPath

var args = Array(CommandLine.arguments.dropFirst())
while !args.isEmpty {
    let arg = args.removeFirst()
    switch arg {
    case "--version":
        print("\(AgentInfo.name) \(AgentInfo.version) (\(GuestProtocol.identifier))")
        exit(0)
    case "-h", "--help":
        print(usage, terminator: "")
        exit(0)
    case "--listen":
        guard !args.isEmpty else { fail("--listen needs a value") }
        listenSpec = args.removeFirst()
    case "--token-file":
        guard !args.isEmpty else { fail("--token-file needs a value") }
        tokenPath = args.removeFirst()
    default:
        fail("unknown argument \(arg)\n\(usage)")
    }
}

func makeListener(_ spec: String) throws -> Listener {
    guard let colon = spec.firstIndex(of: ":") else { fail("bad --listen \(spec)") }
    let scheme = String(spec[..<colon])
    let value = String(spec[spec.index(after: colon)...])
    switch scheme {
    case "vsock":
        #if os(macOS)
        guard let port = UInt32(value) else { fail("bad vsock port \(value)") }
        return try SocketListener.vsock(port: port)
        #else
        fail("vsock is only available on macOS; use unix:PATH or tcp:PORT")
        #endif
    case "unix":
        return try SocketListener.unix(path: value)
    case "tcp":
        guard let port = UInt16(value) else { fail("bad tcp port \(value)") }
        return try SocketListener.loopbackTCP(port: port)
    default:
        fail("bad --listen scheme \(scheme)")
    }
}

do {
    let listener = try makeListener(listenSpec)
    let server = AgentServer(
        listener: listener,
        registry: AgentServer.defaultRegistry(),
        tokens: FileTokenSource(path: tokenPath),
        log: logSink
    )
    logSink("\(AgentInfo.name) \(AgentInfo.version) starting; token file \(tokenPath)")
    server.serve()
} catch {
    fail("cannot listen on \(listenSpec): \(error)")
}
