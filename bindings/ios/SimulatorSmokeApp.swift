import Foundation
import BeixiaoguoCoreC
import UIKit
import Darwin

private final class SmokeOutcome {
    private let lock = NSLock()
    private var storedError: String?

    func record(_ error: Error) {
        lock.lock()
        storedError = String(describing: error)
        lock.unlock()
    }

    func errorMessage() -> String? {
        lock.lock()
        defer { lock.unlock() }
        return storedError
    }
}

private final class BlockingClientBridge: ClientBridge {
    let started = DispatchSemaphore(value: 0)
    let release = DispatchSemaphore(value: 0)
    let cancelCalled = DispatchSemaphore(value: 0)
    let profileCallbackReturned = DispatchSemaphore(value: 0)

    private let lock = NSLock()
    private var didClose = false
    private var didCloseAfterProfileReturn = false
    private var storedCloseGraceMillis: UInt32?

    func call(handle: UInt64, operation: String, argumentsJSON: String) throws -> String {
        switch operation {
        case "ProfileJSON":
            started.signal()
            guard release.wait(timeout: .now() + 8) == .success else {
                throw BeixiaoguoCoreError(code: "smoke_timeout", message: "Synthetic blocked operation timed out.")
            }
            profileCallbackReturned.signal()
            return success("{\"schema_version\":1}")
        case "Cancel":
            // This synchronous bridge delay consumes the same end-to-end Close budget.
            Thread.sleep(forTimeInterval: 0.15)
            cancelCalled.signal()
            release.signal()
            return success("")
        default:
            return success("")
        }
    }

    func close(handle: UInt64, graceMillis: UInt32) throws -> String {
        lock.lock()
        didClose = true
        storedCloseGraceMillis = graceMillis
        didCloseAfterProfileReturn = profileCallbackReturned.wait(timeout: .now()) == .success
        lock.unlock()
        return success("")
    }

    func closeGraceMillis() -> UInt32? {
        lock.lock()
        defer { lock.unlock() }
        return storedCloseGraceMillis
    }

    func closeWasCalled() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return didClose
    }

    func closeFollowedBlockedCallback() -> Bool {
        lock.lock()
        defer { lock.unlock() }
        return didCloseAfterProfileReturn
    }

    private func success(_ result: String) -> String {
        guard let data = try? JSONSerialization.data(
            withJSONObject: ["ok": true, "result": result],
            options: [.sortedKeys]
        ), let encoded = String(data: data, encoding: .utf8) else {
            return #"{"ok":false,"error":{"code":"smoke_json","message":"Unable to encode smoke response."}}"#
        }
        return encoded
    }
}

private func runClientConcurrencySmoke() throws {
    // Cancel must enter the bridge while an unrelated native call is blocked.
    let cancelBridge = BlockingClientBridge()
    let cancelClient = BeixiaoguoClient(handle: 101, bridge: cancelBridge)
    let cancelOutcome = SmokeOutcome()
    let blockedCall = DispatchGroup()
    blockedCall.enter()
    DispatchQueue.global(qos: .userInitiated).async {
        defer { blockedCall.leave() }
        do {
            _ = try cancelClient.profileJSON()
        } catch {
            cancelOutcome.record(error)
        }
    }
    guard cancelBridge.started.wait(timeout: .now() + 3) == .success else {
        throw BeixiaoguoCoreError(code: "smoke_timeout", message: "Blocked iOS call did not start.")
    }

    let cancelGroup = DispatchGroup()
    cancelGroup.enter()
    DispatchQueue.global(qos: .userInitiated).async {
        defer { cancelGroup.leave() }
        do {
            try cancelClient.cancel()
        } catch {
            cancelOutcome.record(error)
        }
    }
    guard cancelBridge.cancelCalled.wait(timeout: .now() + 3) == .success else {
        throw BeixiaoguoCoreError(code: "cancel_blocked", message: "Cancel was serialized behind a blocked native call.")
    }
    cancelBridge.release.signal()
    guard blockedCall.wait(timeout: .now() + 3) == .success,
          cancelGroup.wait(timeout: .now() + 3) == .success else {
        throw BeixiaoguoCoreError(code: "smoke_timeout", message: "Concurrent Cancel did not drain.")
    }
    if let error = cancelOutcome.errorMessage() {
        throw BeixiaoguoCoreError(code: "cancel_smoke_failed", message: error)
    }

    // Close must cancel first, drain admitted calls, and only then release the handle.
    let closeBridge = BlockingClientBridge()
    let closeClient = BeixiaoguoClient(handle: 102, bridge: closeBridge)
    let closeOutcome = SmokeOutcome()
    let closeBlockedCall = DispatchGroup()
    closeBlockedCall.enter()
    DispatchQueue.global(qos: .userInitiated).async {
        defer { closeBlockedCall.leave() }
        do {
            _ = try closeClient.profileJSON()
        } catch {
            closeOutcome.record(error)
        }
    }
    guard closeBridge.started.wait(timeout: .now() + 3) == .success else {
        throw BeixiaoguoCoreError(code: "smoke_timeout", message: "Blocked close-test call did not start.")
    }

    let closeStartedNanos = DispatchTime.now().uptimeNanoseconds
    let closing = DispatchGroup()
    closing.enter()
    DispatchQueue.global(qos: .userInitiated).async {
        defer { closing.leave() }
        do {
            try closeClient.close()
        } catch {
            closeOutcome.record(error)
        }
    }
    guard closeBridge.cancelCalled.wait(timeout: .now() + 3) == .success else {
        throw BeixiaoguoCoreError(code: "close_cancel_blocked", message: "Close could not issue cancellation concurrently.")
    }
    guard closeBlockedCall.wait(timeout: .now() + 3) == .success,
          closing.wait(timeout: .now() + 3) == .success else {
        throw BeixiaoguoCoreError(code: "smoke_timeout", message: "Close did not drain active calls.")
    }
    guard closeBridge.closeWasCalled(), closeBridge.closeFollowedBlockedCallback() else {
        throw BeixiaoguoCoreError(code: "close_order", message: "Close released the handle before the blocked bridge call returned.")
    }
    guard let nativeGrace = closeBridge.closeGraceMillis(), nativeGrace > 0, nativeGrace < 5_000 else {
        throw BeixiaoguoCoreError(code: "close_budget", message: "Native Close received the original grace budget instead of the remaining budget.")
    }
    guard DispatchTime.now().uptimeNanoseconds - closeStartedNanos < 5_500_000_000 else {
        throw BeixiaoguoCoreError(code: "close_budget", message: "Wrapper Close exceeded one end-to-end grace budget.")
    }
    if let error = closeOutcome.errorMessage() {
        throw BeixiaoguoCoreError(code: "close_smoke_failed", message: error)
    }
}

private func runNativeAbiSmoke() throws {
    guard bxg_abi_version() == BeixiaoguoClient.abiVersion else {
        throw BeixiaoguoCoreError(code: "abi_mismatch", message: "The simulator library reported an unexpected ABI version.")
    }
    let deviceJSON = #"{"brand":"Synthetic","model":"M7-Simulator","os_version":"15","os_api":35,"build":"M7-SMOKE","resolution":"2400*1080","dpi":420,"channel":"ci"}"#
    let configJSON = #"{"max_concurrent_operations":64,"max_concurrent_requests":64,"connect_timeout_ms":1000,"request_timeout_ms":3000}"#
    let client = try BeixiaoguoClient(deviceJSON: deviceJSON, configJSON: configJSON)
    let profileText = try client.profileJSON()
    guard let data = profileText.data(using: .utf8),
          let profile = try JSONSerialization.jsonObject(with: data) as? [String: Any],
          (profile["schema_version"] as? NSNumber)?.intValue == 1,
          let device = profile["device"] as? [String: Any],
          device["brand"] as? String == "Synthetic" else {
        throw BeixiaoguoCoreError(code: "profile_smoke", message: "ProfileJSON did not round-trip the synthetic profile.")
    }
    try client.setOperationTimeoutMillis(60_000)
    try client.resetNetworkPool()
    let mediaStatus = try client.mediaProxyStatus()
    guard !mediaStatus.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
        throw BeixiaoguoCoreError(code: "media_status_smoke", message: "MediaProxyStatus returned an empty response.")
    }
    try client.cancelPlayback()
    try client.close(graceMillis: 5_000)
}

@main
final class BeixiaoguoM7SmokeApp: UIResponder, UIApplicationDelegate {
    static func main() {
        _ = UIApplicationMain(
            CommandLine.argc,
            CommandLine.unsafeArgv,
            nil,
            NSStringFromClass(BeixiaoguoM7SmokeApp.self)
        )
    }

    func application(
        _ application: UIApplication,
        didFinishLaunchingWithOptions launchOptions: [UIApplication.LaunchOptionsKey: Any]? = nil
    ) -> Bool {
        DispatchQueue.global(qos: .userInitiated).async {
            let result: String
            do {
                try runNativeAbiSmoke()
                try runClientConcurrencySmoke()
                result = "PASS"
            } catch {
                result = "FAIL: \(error)"
            }

            DispatchQueue.main.async {
                do {
                    let documents = FileManager.default.urls(for: .documentDirectory, in: .userDomainMask)[0]
                    try FileManager.default.createDirectory(
                        at: documents,
                        withIntermediateDirectories: true
                    )
                    try result.write(
                        to: documents.appendingPathComponent("m7-smoke-result.txt"),
                        atomically: true,
                        encoding: .utf8
                    )
                } catch {
                    NSLog("Unable to persist M7 simulator smoke result: %@", String(describing: error))
                }
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) {
                    exit(0)
                }
            }
        }
        return true
    }
}
