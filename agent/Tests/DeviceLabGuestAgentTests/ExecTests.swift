import DeviceLabGuestAgent
import Foundation
import XCTest
#if canImport(Darwin)
import Darwin
#elseif canImport(Glibc)
import Glibc
#endif

private func runExec(_ params: [String: JSONValue]) throws -> JSONValue {
    ExecRunner.result(try ExecRunner.run(try ExecRequest.parse(params), defaultCwd: NSTemporaryDirectory()))
}

/// Whether `pid` is still a running process. `kill(pid, 0)` alone is not
/// enough: it also succeeds for a zombie, a process that has died but not
/// been reaped. The program's background child is re-parented to PID 1 once
/// the program dies, and in a container whose PID 1 never reaps (GitHub's job
/// containers run `tail -f /dev/null` as PID 1) the killed child stays a
/// zombie for good. On Linux a zombie's state in /proc/<pid>/stat is `Z` (or
/// `X` while it is being torn down). On macOS launchd is PID 1 and reaps
/// orphans, so `kill` is the whole answer there.
private func isRunning(_ pid: pid_t) -> Bool {
    if kill(pid, 0) != 0 { return errno != ESRCH }
    #if os(Linux)
    guard let stat = try? String(contentsOfFile: "/proc/\(pid)/stat", encoding: .utf8) else { return false }
    // "pid (comm) state …": comm may hold spaces or parentheses, so take the
    // field after the last ")".
    guard let close = stat.lastIndex(of: ")") else { return true }
    let state = stat[stat.index(after: close)...].drop(while: { $0 == " " }).first
    return state != "Z" && state != "X"
    #else
    return true
    #endif
}

private func argv(_ items: String...) -> JSONValue { .array(items.map { .string($0) }) }

private func code(of body: () throws -> Any) -> String? {
    do {
        _ = try body()
        return nil
    } catch let error as ProtocolError {
        return error.code.rawValue
    } catch {
        return "other: \(error)"
    }
}

final class ExecTests: XCTestCase {
    func testSuccessReturnsExitCodeAndText() throws {
        let r = try runExec(["argv": argv("sh", "-c", "printf 'hello'; printf 'warn' >&2")])
        XCTAssertEqual(r["exit_code"], .int(0))
        XCTAssertEqual(r["stdout"], .string("hello"))
        XCTAssertEqual(r["stderr"], .string("warn"))
        XCTAssertNil(r["truncated"])
        XCTAssertNil(r["stdout_b64"])
    }

    func testNonzeroExit() throws {
        let r = try runExec(["argv": argv("sh", "-c", "echo oops >&2; exit 3")])
        XCTAssertEqual(r["exit_code"], .int(3))
        XCTAssertEqual(r["stderr"], .string("oops\n"))
    }

    func testSignalExitIs128PlusN() throws {
        let r = try runExec(["argv": argv("sh", "-c", "kill -TERM $$")])
        XCTAssertEqual(r["exit_code"], .int(128 + Int(SIGTERM)))
    }

    func testBinaryOutputIsBase64() throws {
        let r = try runExec(["argv": argv("sh", "-c", "printf '\\377\\376\\000A'")])
        XCTAssertNil(r["stdout"])
        XCTAssertEqual(r["stdout_b64"], .string(Data([0xFF, 0xFE, 0x00, 0x41]).base64EncodedString()))
        XCTAssertEqual(r["stderr"], .string(""))
    }

    func testStdinIsWrittenThenClosed() throws {
        let input = Data("line one\nline two\n".utf8).base64EncodedString()
        let r = try runExec(["argv": argv("cat"), "stdin_b64": .string(input)])
        XCTAssertEqual(r["stdout"], .string("line one\nline two\n"))
    }

    func testLargeStdinAndOutputDoNotDeadlock() throws {
        let big = Data(repeating: 0x61, count: 3 * 1024 * 1024)
        let r = try runExec(["argv": argv("cat"), "stdin_b64": .string(big.base64EncodedString()), "max_output": .int(10)])
        XCTAssertEqual(r["stdout"], .string("aaaaaaaaaa"))
        XCTAssertEqual(r["truncated"], .bool(true))
    }

    func testEmptyStdinByDefault() throws {
        let r = try runExec(["argv": argv("cat")])
        XCTAssertEqual(r["exit_code"], .int(0))
        XCTAssertEqual(r["stdout"], .string(""))
    }

    func testCwdAndEnv() throws {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("dlexec-\(UUID().uuidString.prefix(8))")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let r = try runExec([
            "argv": argv("sh", "-c", "pwd -P; printf '%s' \"$DL_TEST\""),
            "cwd": .string(dir.path),
            "env": .object(["DL_TEST": .string("merged")]),
        ])
        let real = realPath(dir.path)
        XCTAssertEqual(r["stdout"], .string("\(real)\nmerged"))
    }

    func testEnvIsMergedOverTheHelpersEnvironment() throws {
        let r = try runExec(["argv": argv("sh", "-c", "printf '%s' \"$PATH\""), "env": .object(["OTHER": .string("x")])])
        XCTAssertEqual(r["stdout"], .string(ProcessInfo.processInfo.environment["PATH"] ?? ""))
    }

    func testMaxOutputTruncates() throws {
        let r = try runExec(["argv": argv("sh", "-c", "printf '0123456789'"), "max_output": .int(4)])
        XCTAssertEqual(r["stdout"], .string("0123"))
        XCTAssertEqual(r["truncated"], .bool(true))
    }

    func testTruncationKeepsTextWhenItSplitsACharacter() throws {
        // "é" is two bytes; cutting after 3 bytes splits the second one.
        let r = try runExec(["argv": argv("sh", "-c", "printf 'aéé'"), "max_output": .int(4)])
        XCTAssertEqual(r["stdout"], .string("aé"))
        XCTAssertEqual(r["truncated"], .bool(true))
    }

    func testTimeoutKillsTheProcessGroup() throws {
        let pidFile = FileManager.default.temporaryDirectory.appendingPathComponent("dlexec-\(UUID().uuidString.prefix(8)).pid")
        defer { try? FileManager.default.removeItem(at: pidFile) }
        let started = Date()
        let error = code {
            try runExec([
                "argv": argv("sh", "-c", "sleep 30 & echo $! > '\(pidFile.path)'; sleep 30"),
                "timeout_s": .double(0.5),
            ])
        }
        XCTAssertEqual(error, "timeout")
        XCTAssertLessThan(Date().timeIntervalSince(started), 5)
        // The background child was in the same group and was killed too.
        let pid = try XCTUnwrap(Int32(String(decoding: try Data(contentsOf: pidFile), as: UTF8.self)
            .trimmingCharacters(in: .whitespacesAndNewlines)))
        // SIGKILL is delivered at once but the child dies asynchronously:
        // poll, with a deadline far beyond the usual few milliseconds.
        var gone = false
        let deadline = Date().addingTimeInterval(10)
        while Date() < deadline {
            if !isRunning(pid) { gone = true; break }
            Thread.sleep(forTimeInterval: 0.05)
        }
        XCTAssertTrue(gone, "background child \(pid) survived the timeout")
    }

    func testBackgroundChildHoldingStdoutDoesNotHangTheCall() throws {
        let started = Date()
        let r = try runExec(["argv": argv("sh", "-c", "sleep 5 & echo done")])
        XCTAssertEqual(r["stdout"], .string("done\n"))
        XCTAssertLessThan(Date().timeIntervalSince(started), 4)
    }

    func testProgramNotFoundIsFailed() {
        XCTAssertEqual(code { try runExec(["argv": argv("no-such-program-devicelab")]) }, "failed")
    }

    func testMissingCwdIsFailed() {
        XCTAssertEqual(code { try runExec(["argv": argv("true"), "cwd": .string("/no/such/dir/devicelab")]) }, "failed")
    }

    func testBadParams() {
        let cases: [[String: JSONValue]] = [
            [:],
            ["argv": .array([])],
            ["argv": .string("ls")],
            ["argv": .array([.int(1)])],
            ["argv": argv("")],
            ["argv": argv("true"), "timeout_s": .int(0)],
            ["argv": argv("true"), "timeout_s": .string("5")],
            ["argv": argv("true"), "max_output": .int(-1)],
            ["argv": argv("true"), "env": .object(["A": .int(1)])],
            ["argv": argv("true"), "stdin_b64": .string("***")],
            ["argv": argv("true"), "cwd": .int(3)],
        ]
        for params in cases {
            XCTAssertEqual(code { try ExecRequest.parse(params) }, "bad_params", "\(params)")
        }
    }

    func testResultIsShrunkToFitOneMessage() {
        let outcome = ExecOutcome(exitCode: 0, stdout: [UInt8](repeating: 0x41, count: 4000),
                                  stderr: [UInt8](repeating: 0xFF, count: 4000), truncated: false)
        let value = ExecRunner.result(outcome, maxMessageBytes: 2000)
        XCTAssertLessThanOrEqual(value.serialized().count + 64, 2000)
        XCTAssertEqual(value["truncated"], .bool(true))
        XCTAssertNotNil(value["stdout"]?.stringValue)
        XCTAssertNotNil(value["stderr_b64"]?.stringValue)
    }
}

/// The directory as `pwd -P` prints it. Foundation's `resolvingSymlinksInPath` maps `/private/var` back to `/var` on
/// macOS, so it cannot give the answer a process sees; `realpath` can.
func realPath(_ path: String) -> String {
    guard let resolved = realpath(path, nil) else { return path }
    defer { free(resolved) }
    return String(cString: resolved)
}
