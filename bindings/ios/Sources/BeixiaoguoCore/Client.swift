import Foundation
import BeixiaoguoCoreC

internal protocol ClientBridge {
    func call(handle: UInt64, operation: String, argumentsJSON: String) throws -> String
    func close(handle: UInt64, graceMillis: UInt32) throws -> String
}

private func takeCoreString(_ raw: UnsafeMutablePointer<CChar>?) throws -> String {
    guard let raw else {
        throw BeixiaoguoCoreError(code: "invalid_response", message: "Core returned a null response pointer.")
    }
    defer { bxg_free_string(raw) }
    return String(cString: raw)
}

private final class NativeClientBridge: ClientBridge {
    func call(handle: UInt64, operation: String, argumentsJSON: String) throws -> String {
        let operationBytes = Array(operation.utf8)
        let argumentsData = Data(argumentsJSON.utf8)
        let raw = operationBytes.withUnsafeBufferPointer { operationBuffer in
            argumentsData.withUnsafeBytes { argumentBuffer in
                bxg_client_call_json(
                    handle,
                    operationBuffer.baseAddress,
                    operationBuffer.count,
                    argumentBuffer.bindMemory(to: UInt8.self).baseAddress,
                    argumentBuffer.count
                )
            }
        }
        return try takeCoreString(raw)
    }

    func close(handle: UInt64, graceMillis: UInt32) throws -> String {
        try takeCoreString(bxg_client_close(handle, graceMillis))
    }
}

public struct BeixiaoguoCoreError: Error, CustomStringConvertible {
    public let code: String
    public let message: String
    public var description: String { "\(code): \(message)" }
}


public final class BeixiaoguoClient {
    public static let abiVersion: UInt32 = 2
    private let condition = NSCondition()
    private let bridge: ClientBridge
    private var handle: UInt64 = 0
    private var activeCalls = 0
    private var closing = false

    public convenience init(
        deviceJSON: String,
        profileJSON: String = "",
        configJSON: String = ""
    ) throws {
        let encodedDevice = Array(deviceJSON.utf8)
        let encodedProfile = Array(profileJSON.utf8)
        let encodedConfig = Array(configJSON.utf8)
        let raw = encodedDevice.withUnsafeBufferPointer { device in
            encodedProfile.withUnsafeBufferPointer { profile in
                encodedConfig.withUnsafeBufferPointer { config in
                    bxg_client_create_json(
                        device.baseAddress, device.count,
                        profile.baseAddress, profile.count,
                        config.baseAddress, config.count
                    )
                }
            }
        }
        let rawText = try Self.takeString(raw)
        let result: String
        do {
            result = try Self.unwrapEnvelope(rawText)
        } catch {
            Self.closeLeakedHandle(in: rawText)
            throw error
        }

        let object: [String: Any]
        do {
            guard let data = result.data(using: .utf8),
                  let parsed = try JSONSerialization.jsonObject(with: data) as? [String: Any] else {
                throw BeixiaoguoCoreError(code: "invalid_handle", message: "Core returned an invalid client handle.")
            }
            object = parsed
        } catch {
            Self.closeLeakedHandle(in: result)
            throw error
        }
        guard let value = object["handle"] as? NSNumber, value.uint64Value > 0 else {
            Self.closeLeakedHandle(in: result)
            throw BeixiaoguoCoreError(code: "invalid_handle", message: "Core returned an invalid client handle.")
        }
        self.init(handle: value.uint64Value, bridge: NativeClientBridge())
    }

    internal init(handle: UInt64, bridge: ClientBridge) {
        self.handle = handle
        self.bridge = bridge
    }

    deinit {
        condition.lock()
        let oldHandle = handle
        handle = 0
        condition.unlock()
        if oldHandle != 0 {
            _ = try? bridge.close(handle: oldHandle, graceMillis: 0)
        }
    }

    private static func takeString(_ raw: UnsafeMutablePointer<CChar>?) throws -> String {
        try takeCoreString(raw)
    }

    private static func unwrapEnvelope(_ raw: UnsafeMutablePointer<CChar>?) throws -> String {
        try unwrapEnvelope(takeString(raw))
    }

    /// Best-effort cleanup if Core created a handle but its create JSON cannot
    /// be decoded. Only a positive integer "handle" is ever acted on.
    private static func closeLeakedHandle(in text: String) {
        guard let key = text.range(of: "\"handle\"") else { return }
        let tail = text[key.upperBound...]
        guard let colon = tail.firstIndex(of: ":") else { return }
        let digitsStart = tail.index(after: colon)
        let candidate = tail[digitsStart...].drop(while: { $0.isWhitespace })
        let digits = String(candidate.prefix(while: { $0 >= "0" && $0 <= "9" }))
        guard let handle = UInt64(digits), handle > 0 else { return }
        _ = try? NativeClientBridge().close(handle: handle, graceMillis: 0)
    }

    private static func unwrapEnvelope(_ text: String) throws -> String {
        guard let data = text.data(using: .utf8),
              let envelope = try JSONSerialization.jsonObject(with: data) as? [String: Any],
              let ok = envelope["ok"] as? Bool else {
            throw BeixiaoguoCoreError(code: "invalid_response", message: "Core returned a malformed response envelope.")
        }
        if !ok {
            let error = envelope["error"] as? [String: Any]
            throw BeixiaoguoCoreError(
                code: error?["code"] as? String ?? "unknown_error",
                message: error?["message"] as? String ?? "Core call failed."
            )
        }
        guard let value = envelope["result"] else { return "" }
        if value is NSNull { return "" }
        if let value = value as? String { return value }
        let result = try JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed, .sortedKeys])
        return String(data: result, encoding: .utf8) ?? ""
    }

    private func call(_ operation: String, _ arguments: [String: Any] = [:]) throws -> String {
        let argumentsData = try JSONSerialization.data(withJSONObject: arguments, options: [.sortedKeys])
        guard let argumentsJSON = String(data: argumentsData, encoding: .utf8) else {
            throw BeixiaoguoCoreError(code: "serialization_error", message: "Operation arguments could not be encoded.")
        }
        return try callEncoded(operation, argumentsJSON: argumentsJSON)
    }

    private func callRaw(_ operation: String, argumentsJSON: String) throws -> String {
        guard let argumentsData = argumentsJSON.data(using: .utf8),
              let parsed = try? JSONSerialization.jsonObject(with: argumentsData),
              parsed is [String: Any] else {
            throw BeixiaoguoCoreError(
                code: "invalid_argument",
                message: "Operation arguments must be a valid JSON object."
            )
        }
        // Preserve the original JSON representation, including large integer literals.
        return try callEncoded(operation, argumentsJSON: argumentsJSON)
    }

    private func callEncoded(_ operation: String, argumentsJSON: String) throws -> String {
        condition.lock()
        guard handle != 0 && !closing else {
            condition.unlock()
            throw BeixiaoguoCoreError(code: "closed", message: "Client is closed.")
        }
        let activeHandle = handle
        activeCalls += 1
        condition.unlock()

        defer {
            condition.lock()
            activeCalls -= 1
            if activeCalls == 0 { condition.broadcast() }
            condition.unlock()
        }

        let raw = try bridge.call(handle: activeHandle, operation: operation, argumentsJSON: argumentsJSON)
        return try Self.unwrapEnvelope(raw)
    }

    public func planDualSourceSearch(requestJSON: String) throws -> String {
        try callRaw("PlanDualSourceSearch", argumentsJSON: requestJSON)
    }

    public func recordSearchSourceResult(sourceID: String, success: Bool, nowMS: UInt64? = nil) throws -> String {
        var arguments: [String: Any] = ["source_id": sourceID, "success": success]
        if let nowMS { arguments["now_ms"] = NSNumber(value: nowMS) }
        return try call("RecordSearchSourceResult", arguments)
    }

    public func mergeSearchSuggestions(requestJSON: String) throws -> String {
        try callRaw("MergeSearchSuggestions", argumentsJSON: requestJSON)
    }

    public func filterForYouFeed(requestJSON: String) throws -> String {
        try callRaw("FilterForYouFeed", argumentsJSON: requestJSON)
    }

    public func selectCdnEndpoint(requestJSON: String) throws -> String {
        try callRaw("SelectCdnEndpoint", argumentsJSON: requestJSON)
    }

    public func plan1080pPrewarm(requestJSON: String) throws -> String {
        try callRaw("Plan1080pPrewarm", argumentsJSON: requestJSON)
    }

    public func mergeDanmakuPool(requestJSON: String) throws -> String {
        try callRaw("MergeDanmakuPool", argumentsJSON: requestJSON)
    }

    public func searchCatalog(query: String, cursor: String, pageSize: Int32) throws -> String {
        try call("SearchCatalog", ["query": query, "cursor": cursor, "pageSize": pageSize])
    }
    public func searchCatalogWithOptions(optionsJSON: String) throws -> String {
        try call("SearchCatalogWithOptions", ["optionsJSON": optionsJSON])
    }
    public func searchSuggestions(prefix: String) throws -> String { try call("SearchSuggestions", ["prefix": prefix]) }
    public func searchCues() throws -> String { try call("SearchCues") }
    public func hotSearch() throws -> String { try call("HotSearch") }
    public func seriesBatch(seriesIDsJSON: String) throws -> String { try call("SeriesBatch", ["seriesIDsJSON": seriesIDsJSON]) }
    public func seriesRecommendations(seriesID: String) throws -> String { try call("SeriesRecommendations", ["seriesID": seriesID]) }
    public func seriesSeasons(seriesID: String) throws -> String { try call("SeriesSeasons", ["seriesID": seriesID]) }
    public func shortRank(content: String, board: String, cursor: String) throws -> String {
        try call("ShortRank", ["content": content, "board": board, "cursor": cursor])
    }
    public func newReleases(date: String, cursor: String) throws -> String {
        try call("NewReleases", ["date": date, "cursor": cursor])
    }
    public func person(userID: String) throws -> String { try call("Person", ["userID": userID]) }
    public func personWorks(userID: String, cursor: String) throws -> String {
        try call("PersonWorks", ["userID": userID, "cursor": cursor])
    }
    public func shortFilterPanel(genre: String) throws -> String { try call("ShortFilterPanel", ["genre": genre]) }
    public func shortFilter(selectionsJSON: String, cursor: String) throws -> String {
        try call("ShortFilter", ["selectionsJSON": selectionsJSON, "cursor": cursor])
    }
    public func catalogCategories(categoryID: String) throws -> String { try call("CatalogCategories", ["categoryID": categoryID]) }
    public func catalogCategoryLanding(categoryID: String, tab: String, filtersJSON: String, cursor: String) throws -> String {
        try call("CatalogCategoryLanding", ["categoryID": categoryID, "tab": tab, "filtersJSON": filtersJSON, "cursor": cursor])
    }
    public func discoverCatalog(channel: String, cursor: String) throws -> String {
        try call("DiscoverCatalog", ["channel": channel, "cursor": cursor])
    }
    public func catalogRankGroups() throws -> String { try call("CatalogRankGroups") }
    public func catalogRankRows(cellID: String, offset: Int32) throws -> String {
        try call("CatalogRankRows", ["cellID": cellID, "offset": offset])
    }
    public func getSeriesDetail(seriesID: String) throws -> String { try call("GetSeriesDetail", ["seriesID": seriesID]) }
    public func listDanmaku(
        seriesID: String,
        episodeID: String,
        cursor: String,
        startMS: Int64,
        pageSize: Int32,
        durationMS: Int64? = nil
    ) throws -> String {
        var arguments: [String: Any] = [
            "seriesID": seriesID,
            "episodeID": episodeID,
            "cursor": cursor,
            "startMS": startMS,
            "pageSize": pageSize
        ]
        if let durationMS, durationMS > 0 {
            arguments["durationMS"] = durationMS
        }
        return try call("ListDanmaku", arguments)
    }
    public func catalogAlbum(albumID: String) throws -> String { try call("CatalogAlbum", ["albumID": albumID]) }
    public func ensureActiveDevice() throws -> String { try call("EnsureActiveDevice") }
    public func resolvePlayback(episodeID: String, optionsJSON: String) throws -> String {
        try call("ResolvePlayback", ["episodeID": episodeID, "optionsJSON": optionsJSON])
    }
    /// Starts a loopback-only proxy. Keep its X-BXG-Capability header native-only.
    public func startMediaProxy(url: String, includePathTokenURL: Bool = false) throws -> String {
        try call("StartMediaProxy", ["url": url, "include_path_token_url": includePathTokenURL])
    }
    public func stopMediaProxy() throws -> String { try call("StopMediaProxy") }
    public func mediaProxyStatus() throws -> String { try call("GetMediaProxyStatus") }
    /// Per-stream cache (0...64 MiB) with an optional global cap (0...1024 MiB).
    public func setMediaProxyCacheLimitBytes(_ maxBytes: UInt64, maxTotalBytes: UInt64? = nil) throws -> String {
        var args: [String: Any] = ["max_bytes": NSNumber(value: min(maxBytes,64*1024*1024))]
        if let maxTotalBytes { args["max_total_bytes"]=NSNumber(value:min(maxTotalBytes,1024*1024*1024)) }
        return try call("SetMediaProxyCacheLimit",args)
    }
    /// Active stream cap (4...64; default 16).
    public func setMediaProxyStreamLimit(_ maxStreams: Int32) throws -> String {
        let value=min(max(maxStreams,4),64)
        return try call("SetMediaProxyStreamLimit",["max_streams":NSNumber(value:value)])
    }
    /// Registers a concurrent stream on the resident loopback proxy. Keep X-BXG-Capability native-only.
    public func registerMediaProxyStream(url: String, includePathTokenURL: Bool = false) throws -> String {
        try call("RegisterMediaProxyStream", ["url": url, "include_path_token_url": includePathTokenURL])
    }
    public func unregisterMediaProxyStream(streamID: String) throws -> String {
        try call("UnregisterMediaProxyStream", ["stream_id": streamID])
    }
    public func resetProfile() throws -> String { try call("ResetProfile") }
    public func replaceDeviceProfile() throws -> String { try call("ReplaceDeviceProfile") }
    public func profileJSON() throws -> String { try call("ProfileJSON") }
    public func validateUpdateManifest(_ manifestJSON: String) throws -> String {
        try call("ValidateUpdateManifest", ["manifest_json": manifestJSON])
    }
    public func verifyUpdateAsset(
        manifestJSON: String,
        platform: String,
        architecture: String,
        actualSHA256: String,
        actualSizeBytes: UInt64,
        actualCoreVersion: String,
        actualABIVersion: UInt32 = BeixiaoguoClient.abiVersion
    ) throws -> String {
        try call("VerifyUpdateAsset", [
            "manifest_json": manifestJSON,
            "platform": platform,
            "architecture": architecture,
            "actual_sha256": actualSHA256,
            "actual_size_bytes": actualSizeBytes,
            "actual_core_version": actualCoreVersion,
            "actual_abi_version": actualABIVersion
        ])
    }

    public func setOperationTimeoutMillis(_ milliseconds: Int64) throws {
        _ = try call("SetOperationTimeoutMillis", ["milliseconds": milliseconds])
    }

    public func cancel() throws { _ = try call("Cancel") }
    public func cancelPlayback() throws { _ = try call("CancelPlayback") }
    public func resetNetworkPool() throws { _ = try call("ResetNetworkPool") }

    public func close(graceMillis: UInt32 = 5_000) throws {
        let effectiveGraceMillis = min(graceMillis, 30_000)
        let graceNanos = UInt64(effectiveGraceMillis) * 1_000_000
        let closeDeadlineNanos = DispatchTime.now().uptimeNanoseconds &+ graceNanos

        condition.lock()
        if handle == 0 {
            while closing { condition.wait() }
            condition.unlock()
            return
        }
        closing = true
        let oldHandle = handle
        handle = 0
        condition.unlock()

        var cancellationFailure: Error?
        do {
            let raw = try bridge.call(handle: oldHandle, operation: "Cancel", argumentsJSON: "{}")
            _ = try Self.unwrapEnvelope(raw)
        } catch {
            cancellationFailure = error
        }

        condition.lock()
        while activeCalls > 0 {
            let now = DispatchTime.now().uptimeNanoseconds
            if now >= closeDeadlineNanos { break }
            let remainingSeconds = Double(closeDeadlineNanos - now) / 1_000_000_000
            if !condition.wait(until: Date(timeIntervalSinceNow: remainingSeconds)) {
                break
            }
        }
        let operationsDrained = activeCalls == 0
        condition.unlock()

        let now = DispatchTime.now().uptimeNanoseconds
        let remainingNanos = closeDeadlineNanos > now ? closeDeadlineNanos - now : 0
        let remainingGraceMillis = UInt32(
            min(remainingNanos / 1_000_000, UInt64(effectiveGraceMillis))
        )
        var closeFailure: Error?
        do {
            let raw = try bridge.close(handle: oldHandle, graceMillis: remainingGraceMillis)
            _ = try Self.unwrapEnvelope(raw)
        } catch {
            closeFailure = error
        }

        condition.lock()
        closing = false
        condition.broadcast()
        condition.unlock()

        if let closeFailure { throw closeFailure }
        if let cancellationFailure { throw cancellationFailure }
        if !operationsDrained {
            throw BeixiaoguoCoreError(
                code: "close_timeout",
                message: "The client closed, but active calls did not drain before the grace deadline."
            )
        }
    }
}
