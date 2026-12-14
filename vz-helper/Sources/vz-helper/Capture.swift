// Screen capture of the VM window with ScreenCaptureKit (macOS 14). Virtualization.framework draws a guest display
// only into a VZVirtualMachineView, so the helper keeps the VM in a window and captures that. Needs the Screen
// Recording permission for this helper (macOS asks the first time). Adapted from the DeviceLab apple_vz helper.

import CoreGraphics
import Foundation
import ScreenCaptureKit

final class ResultBox<T> {
    private let lock = NSLock()
    private var value: Result<T, Error>?

    func set(_ v: Result<T, Error>) {
        lock.lock()
        value = v
        lock.unlock()
    }

    func get() -> Result<T, Error>? {
        lock.lock()
        defer { lock.unlock() }
        return value
    }
}

final class WindowCapture {
    private let windowID: CGWindowID
    private let lock = NSLock()
    private var filter: SCContentFilter?

    init(windowID: CGWindowID) {
        self.windowID = windowID
    }

    func capture(width: Int, height: Int) throws -> CGImage {
        lock.lock()
        defer { lock.unlock() }
        let box = ResultBox<(CGImage, SCContentFilter)>()
        let done = DispatchSemaphore(value: 0)
        let existing = filter
        let wid = windowID
        Task.detached {
            do {
                let f: SCContentFilter
                if let existing {
                    f = existing
                } else {
                    let content = try await SCShareableContent.excludingDesktopWindows(
                        false, onScreenWindowsOnly: false
                    )
                    guard let window = content.windows.first(where: { $0.windowID == wid }) else {
                        throw HelperFailure("the VM window is not available for capture", code: "no_window")
                    }
                    f = SCContentFilter(desktopIndependentWindow: window)
                }
                let cfg = SCStreamConfiguration()
                cfg.width = width
                cfg.height = height
                cfg.showsCursor = false
                let image = try await SCScreenshotManager.captureImage(contentFilter: f, configuration: cfg)
                box.set(.success((image, f)))
            } catch {
                box.set(.failure(error))
            }
            done.signal()
        }
        if done.wait(timeout: .now() + 10) == .timedOut {
            throw HelperFailure("screen capture timed out", code: "timeout")
        }
        switch box.get() {
        case let .success((image, f))?:
            filter = f
            return image
        case let .failure(error)?:
            filter = nil
            if let f = error as? HelperFailure {
                throw f
            }
            throw HelperFailure(
                "screen capture failed: \(error.localizedDescription)",
                code: "capture_failed",
                hint: "Allow vz-helper in System Settings > Privacy & Security > "
                    + "Screen & System Audio Recording, then stop and start the VM."
            )
        case nil:
            throw HelperFailure("screen capture returned nothing", code: "capture_failed")
        }
    }
}
