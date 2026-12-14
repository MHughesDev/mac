// devicelab-guest-session: the DeviceLab guest agent's session helper.
//
// A LaunchAgent loaded in the logged-in user's Aqua session. It connects to
// the root daemon (devicelab-guest-agent) over a local Unix socket and serves
// the methods that need that user's GUI session: `exec` (as the user),
// `open_url`, `clipboard_get`, `clipboard_set` and `set_display_size`.
// It never listens on a port, never talks to the host and never sees the
// device token; the daemon authenticates every call it relays.

import DeviceLabGuestAgent
import Foundation

let usage = """
    usage: devicelab-guest-session [--connect PATH] [--log-file PATH]
           devicelab-guest-session --version

      --connect   the daemon's session socket (default \(SessionHelperProtocol.defaultSocketPath))
      --log-file  append the log here instead of standard error (a leading ~
                  is the user's home)

    """

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data("devicelab-guest-session: \(message)\n".utf8))
    exit(2)
}

var socketPath = SessionHelperProtocol.defaultSocketPath
var logPath: String?

var args = Array(CommandLine.arguments.dropFirst())
while !args.isEmpty {
    let arg = args.removeFirst()
    switch arg {
    case "--version":
        print("devicelab-guest-session \(AgentInfo.version) (\(GuestProtocol.identifier))")
        exit(0)
    case "-h", "--help":
        print(usage, terminator: "")
        exit(0)
    case "--connect":
        guard !args.isEmpty else { fail("--connect needs a value") }
        socketPath = args.removeFirst()
    case "--log-file":
        guard !args.isEmpty else { fail("--log-file needs a value") }
        logPath = args.removeFirst()
    default:
        fail("unknown argument \(arg)\n\(usage)")
    }
}

var logHandle = FileHandle.standardError
if let logPath {
    let path = (logPath as NSString).expandingTildeInPath
    let dir = (path as NSString).deletingLastPathComponent
    try? FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true)
    if !FileManager.default.fileExists(atPath: path) {
        FileManager.default.createFile(atPath: path, contents: nil, attributes: [.posixPermissions: 0o600])
    }
    if let handle = FileHandle(forWritingAtPath: path) {
        handle.seekToEndOfFile()
        logHandle = handle
    }
}
let sink = logHandle
let logSink: LogSink = { message in
    let stamp = ISO8601DateFormatter().string(from: Date())
    sink.write(Data("\(stamp) \(message)\n".utf8))
}

logSink("devicelab-guest-session \(AgentInfo.version) starting as uid \(getuid()); daemon socket \(socketPath)")
let helper = SessionHelper(
    connect: { try SocketConnection.connectUnix(path: socketPath) },
    log: logSink
)
helper.runForever()
