// The helper's wire: JSON lines. One-shot commands print JSON lines on stdout; `run` reads requests from stdin and
// writes replies and events to stdout (README.md). Adapted from the DeviceLab apple_common Wire.swift, which
// served the same requests over a token-protected loopback TCP socket.

import Foundation

let helperVersion = "2.0.0"
let megabyte: UInt64 = 1024 * 1024

struct HelperFailure: Error, CustomStringConvertible {
    let message: String
    let code: String
    let hint: String?

    init(_ message: String, code: String = "failed", hint: String? = nil) {
        self.message = message
        self.code = code
        self.hint = hint
    }

    var description: String { message }
}

/// What a command answers: extra fields for the reply line, and optionally raw bytes after it.
struct Reply {
    var fields: [String: Any] = [:]
    var payload: Data?

    init(_ fields: [String: Any] = [:], payload: Data? = nil) {
        self.fields = fields
        self.payload = payload
    }
}

extension Dictionary where Key == String, Value == Any {
    func string(_ key: String) -> String? { self[key] as? String }
    func int(_ key: String) -> Int? { (self[key] as? NSNumber)?.intValue }
    func double(_ key: String) -> Double? { (self[key] as? NSNumber)?.doubleValue }
    func bool(_ key: String) -> Bool? { (self[key] as? NSNumber)?.boolValue }
}

func argValue(_ name: String) -> String? {
    let args = CommandLine.arguments
    guard let i = args.firstIndex(of: name), i + 1 < args.count else {
        return nil
    }
    return args[i + 1]
}

func intArg(_ name: String, _ fallback: Int) -> Int {
    Int(argValue(name) ?? "") ?? fallback
}

let outputLock = NSLock()

/// One JSON object per line on stdout, followed by `payload` when there is one (the line then carries `bytes`).
/// Lines from different threads never interleave.
func emit(_ object: [String: Any], payload: Data? = nil) {
    var object = object
    if let payload {
        object["bytes"] = payload.count
    }
    guard JSONSerialization.isValidJSONObject(object),
          var data = try? JSONSerialization.data(withJSONObject: object, options: [])
    else {
        return
    }
    data.append(0x0A)
    if let payload {
        data.append(payload)
    }
    outputLock.lock()
    FileHandle.standardOutput.write(data)
    outputLock.unlock()
}

func logLine(_ message: String) {
    FileHandle.standardError.write(Data((message + "\n").utf8))
}

func fail(_ message: String) -> Never {
    emit(["error": message])
    logLine("vz-helper: \(message)")
    exit(1)
}

func writeAll(_ fd: Int32, _ data: Data) -> Bool {
    return data.withUnsafeBytes { (raw: UnsafeRawBufferPointer) -> Bool in
        guard var p = raw.baseAddress else {
            return true
        }
        var left = raw.count
        while left > 0 {
            let n = Darwin.write(fd, p, left)
            if n < 0 {
                if errno == EINTR {
                    continue
                }
                return false
            }
            left -= n
            p = p.advanced(by: n)
        }
        return true
    }
}

/// Reads requests from stdin until it closes, one at a time and in order, and answers each on stdout.
final class StdioServer {
    private let handler: (String, [String: Any]) throws -> Reply

    init(handler: @escaping (String, [String: Any]) throws -> Reply) {
        self.handler = handler
    }

    /// Blocks until stdin reaches end of file.
    func serve() {
        while let line = readLine(strippingNewline: true) {
            guard let data = line.data(using: .utf8),
                  let object = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any]
            else {
                continue
            }
            let id: Any = object["id"] ?? NSNull()
            guard let cmd = object.string("cmd") else {
                emit(["id": id, "ok": false, "error": "a request needs cmd", "code": "bad_request"])
                continue
            }
            do {
                let reply = try handler(cmd, object)
                var fields = reply.fields
                fields["id"] = id
                fields["ok"] = true
                emit(fields, payload: reply.payload)
            } catch let failure as HelperFailure {
                var fields: [String: Any] = [
                    "id": id, "ok": false, "error": failure.message, "code": failure.code,
                ]
                if let hint = failure.hint {
                    fields["hint"] = hint
                }
                emit(fields)
            } catch {
                emit(["id": id, "ok": false, "error": "\(error.localizedDescription)", "code": "failed"])
            }
        }
    }
}

/// Runs `body` on the main thread and waits for the completion it is handed (a Virtualization.framework call
/// that answers later). Blocks the calling (request) thread; the main thread stays free.
func awaitMain(timeout: TimeInterval = 600, _ body: @escaping (@escaping (Error?) -> Void) throws -> Void) throws {
    let done = DispatchSemaphore(value: 0)
    let lock = NSLock()
    var outcome: Error?
    var finished = false
    let finish: (Error?) -> Void = { error in
        lock.lock()
        if !finished {
            finished = true
            outcome = error
        }
        lock.unlock()
        done.signal()
    }
    DispatchQueue.main.async {
        do {
            try body(finish)
        } catch {
            finish(error)
        }
    }
    if done.wait(timeout: .now() + timeout) == .timedOut {
        throw HelperFailure("the VM did not answer in time", code: "timeout")
    }
    lock.lock()
    let error = outcome
    lock.unlock()
    if let error {
        throw error
    }
}

func onMain<T>(_ body: () throws -> T) rethrows -> T {
    if Thread.isMainThread {
        return try body()
    }
    return try DispatchQueue.main.sync(execute: body)
}
