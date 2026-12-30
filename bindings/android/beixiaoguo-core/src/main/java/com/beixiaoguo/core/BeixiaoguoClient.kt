package com.beixiaoguo.core

import org.json.JSONObject

class CoreException(val code: String, message: String) : IllegalStateException(message)

internal interface ClientBridge {
    fun call(handle: Long, operation: String, argumentsJson: String): String
    fun close(handle: Long, graceMillis: Int): String
}

private class JniClientBridge : ClientBridge {
    private val native = NativeBridge.instance
    override fun call(handle: Long, operation: String, argumentsJson: String): String =
        native.nativeCall(handle, operation, argumentsJson)

    override fun close(handle: Long, graceMillis: Int): String =
        native.nativeClose(handle, graceMillis)
}



class BeixiaoguoClient internal constructor(
    private var handle: Long,
    private val bridge: ClientBridge
) : AutoCloseable {
    private val stateLock = java.util.concurrent.locks.ReentrantLock()
    private val drained = stateLock.newCondition()
    private var activeCalls = 0
    private var closing = false

    companion object {
        const val ABI_VERSION: Long = 2L

        @JvmStatic
        @JvmOverloads
        fun newClient(
            deviceJSON: String,
            profileJSON: String = "",
            configJSON: String = ""
        ): BeixiaoguoClient {
            val result = unwrapEnvelope(bridgeCreate(deviceJSON, profileJSON, configJSON))
            val handle = JSONObject(result).optLong("handle", 0L)
            if (handle <= 0L) {
                throw CoreException("invalid_handle", "Core returned an invalid client handle.")
            }
            return BeixiaoguoClient(handle, JniClientBridge())
        }

        private fun bridgeCreate(
            deviceJSON: String,
            profileJSON: String,
            configJSON: String
        ): String = NativeBridge.instance.nativeCreate(deviceJSON, profileJSON, configJSON)

        private fun unwrapEnvelope(raw: String): String {
            val envelope = try {
                JSONObject(raw)
            } catch (_: Exception) {
                throw CoreException("invalid_response", "Core returned a malformed response envelope.")
            }
            if (!envelope.optBoolean("ok", false)) {
                val error = envelope.optJSONObject("error")
                throw CoreException(
                    error?.optString("code", "unknown_error") ?: "unknown_error",
                    error?.optString("message", "Core call failed.") ?: "Core call failed."
                )
            }
            val value = envelope.opt("result")
            return when {
                value == null || value == JSONObject.NULL -> ""
                value is String -> value
                else -> value.toString()
            }
        }
    }

    private fun call(operation: String, vararg values: Pair<String, Any?>): String {
        val args = JSONObject()
        values.forEach { (key, value) -> args.put(key, value ?: JSONObject.NULL) }
        return callEncoded(operation, args.toString())
    }

    private fun callEncoded(operation: String, encodedArgs: String): String {
        val activeHandle = stateLock.run {
            lock()
            try {
                if (handle <= 0L || closing) {
                    throw CoreException("closed", "Client is closed.")
                }
                activeCalls += 1
                handle
            } finally {
                unlock()
            }
        }
        try {
            return unwrapEnvelope(bridge.call(activeHandle, operation, encodedArgs))
        } finally {
            stateLock.lock()
            try {
                activeCalls -= 1
                if (activeCalls == 0) drained.signalAll()
            } finally {
                stateLock.unlock()
            }
        }
    }

    private fun callRaw(operation: String, argumentsJSON: String): String {
        try {
            JSONObject(argumentsJSON)
        } catch (_: Exception) {
            throw CoreException("invalid_argument", "Operation arguments must be a valid JSON object.")
        }
        return callEncoded(operation, argumentsJSON)
    }

    fun planDualSourceSearch(requestJSON: String): String =
        callRaw("PlanDualSourceSearch", requestJSON)

    @JvmOverloads
    fun recordSearchSourceResult(sourceID: String, success: Boolean, nowMS: Long? = null): String =
        if (nowMS != null) {
            call("RecordSearchSourceResult", "source_id" to sourceID, "success" to success, "now_ms" to nowMS)
        } else {
            call("RecordSearchSourceResult", "source_id" to sourceID, "success" to success)
        }

    fun mergeSearchSuggestions(requestJSON: String): String =
        callRaw("MergeSearchSuggestions", requestJSON)

    fun filterForYouFeed(requestJSON: String): String =
        callRaw("FilterForYouFeed", requestJSON)

    fun selectCdnEndpoint(requestJSON: String): String =
        callRaw("SelectCdnEndpoint", requestJSON)

    fun plan1080pPrewarm(requestJSON: String): String =
        callRaw("Plan1080pPrewarm", requestJSON)

    fun mergeDanmakuPool(requestJSON: String): String =
        callRaw("MergeDanmakuPool", requestJSON)

    fun searchCatalog(query: String, cursor: String, pageSize: Int): String =
        call("SearchCatalog", "query" to query, "cursor" to cursor, "pageSize" to pageSize)

    fun searchCatalogWithOptions(optionsJSON: String): String =
        call("SearchCatalogWithOptions", "optionsJSON" to optionsJSON)

    fun searchSuggestions(prefix: String): String = call("SearchSuggestions", "prefix" to prefix)
    fun searchCues(): String = call("SearchCues")
    fun hotSearch(): String = call("HotSearch")
    fun seriesBatch(seriesIDsJSON: String): String = call("SeriesBatch", "seriesIDsJSON" to seriesIDsJSON)
    fun seriesRecommendations(seriesID: String): String = call("SeriesRecommendations", "seriesID" to seriesID)
    fun seriesSeasons(seriesID: String): String = call("SeriesSeasons", "seriesID" to seriesID)
    fun shortRank(content: String, board: String, cursor: String): String =
        call("ShortRank", "content" to content, "board" to board, "cursor" to cursor)
    fun newReleases(date: String, cursor: String): String =
        call("NewReleases", "date" to date, "cursor" to cursor)
    fun person(userID: String): String = call("Person", "userID" to userID)
    fun personWorks(userID: String, cursor: String): String =
        call("PersonWorks", "userID" to userID, "cursor" to cursor)
    fun shortFilterPanel(genre: String): String = call("ShortFilterPanel", "genre" to genre)
    fun shortFilter(selectionsJSON: String, cursor: String): String =
        call("ShortFilter", "selectionsJSON" to selectionsJSON, "cursor" to cursor)
    fun catalogCategories(categoryID: String): String = call("CatalogCategories", "categoryID" to categoryID)
    fun catalogCategoryLanding(categoryID: String, tab: String, filtersJSON: String, cursor: String): String =
        call("CatalogCategoryLanding", "categoryID" to categoryID, "tab" to tab, "filtersJSON" to filtersJSON, "cursor" to cursor)
    fun discoverCatalog(channel: String, cursor: String): String =
        call("DiscoverCatalog", "channel" to channel, "cursor" to cursor)
    fun catalogRankGroups(): String = call("CatalogRankGroups")
    fun catalogRankRows(cellID: String, offset: Int): String =
        call("CatalogRankRows", "cellID" to cellID, "offset" to offset)
    fun getSeriesDetail(seriesID: String): String = call("GetSeriesDetail", "seriesID" to seriesID)
    @JvmOverloads
    fun listDanmaku(
        seriesID: String,
        episodeID: String,
        cursor: String,
        startMS: Long,
        pageSize: Int,
        durationMS: Long = 0L
    ): String =
        if (durationMS > 0L) {
            call(
                "ListDanmaku",
                "seriesID" to seriesID,
                "episodeID" to episodeID,
                "cursor" to cursor,
                "startMS" to startMS,
                "pageSize" to pageSize,
                "durationMS" to durationMS
            )
        } else {
            call(
                "ListDanmaku",
                "seriesID" to seriesID,
                "episodeID" to episodeID,
                "cursor" to cursor,
                "startMS" to startMS,
                "pageSize" to pageSize
            )
        }
    fun catalogAlbum(albumID: String): String = call("CatalogAlbum", "albumID" to albumID)
    fun ensureActiveDevice(): String = call("EnsureActiveDevice")
    fun resolvePlayback(episodeID: String, optionsJSON: String): String =
        call("ResolvePlayback", "episodeID" to episodeID, "optionsJSON" to optionsJSON)

    /** Starts an opt-in loopback proxy. Keep its X-BXG-Capability header native-only. */
    @JvmOverloads
    fun startMediaProxy(url: String, includePathTokenURL: Boolean = false): String =
        call("StartMediaProxy", "url" to url, "include_path_token_url" to includePathTokenURL)
    fun stopMediaProxy(): String = call("StopMediaProxy")
    fun mediaProxyStatus(): String = call("GetMediaProxyStatus")
    /** Set bounded per-stream cache (0..64 MiB) and an optional aggregate cap (0..1024 MiB). */
    @JvmOverloads
    fun setMediaProxyCacheLimitBytes(maxBytes: Long, maxTotalBytes: Long? = null): String =
        if (maxTotalBytes != null) {
            call("SetMediaProxyCacheLimit",
                "max_bytes" to maxBytes.coerceIn(0L,64L*1024L*1024L),
                "max_total_bytes" to maxTotalBytes.coerceIn(0L,1024L*1024L*1024L))
        } else call("SetMediaProxyCacheLimit","max_bytes" to maxBytes.coerceIn(0L,64L*1024L*1024L))
    /** Set active stream cap (4..64; default 16). */
    fun setMediaProxyStreamLimit(maxStreams: Int): String =
        call("SetMediaProxyStreamLimit","max_streams" to maxStreams.coerceIn(4,64))
    /** Registers a concurrent stream on the resident loopback proxy. Keep X-BXG-Capability native-only. */
    @JvmOverloads
    fun registerMediaProxyStream(url: String, includePathTokenURL: Boolean = false): String =
        call("RegisterMediaProxyStream", "url" to url, "include_path_token_url" to includePathTokenURL)
    fun unregisterMediaProxyStream(streamID: String): String = call("UnregisterMediaProxyStream", "stream_id" to streamID)
    fun resetProfile(): String = call("ResetProfile")
    fun replaceDeviceProfile(): String = call("ReplaceDeviceProfile")
    fun profileJSON(): String = call("ProfileJSON")
    fun validateUpdateManifest(manifestJSON: String): String =
        call("ValidateUpdateManifest", "manifest_json" to manifestJSON)
    fun verifyUpdateAsset(
        manifestJSON: String,
        platform: String,
        architecture: String,
        actualSHA256: String,
        actualSizeBytes: Long,
        actualCoreVersion: String,
        actualABIVersion: Long = ABI_VERSION
    ): String = call(
        "VerifyUpdateAsset",
        "manifest_json" to manifestJSON,
        "platform" to platform,
        "architecture" to architecture,
        "actual_sha256" to actualSHA256,
        "actual_size_bytes" to actualSizeBytes,
        "actual_core_version" to actualCoreVersion,
        "actual_abi_version" to actualABIVersion
    )

    fun setOperationTimeoutMillis(milliseconds: Long) {
        call("SetOperationTimeoutMillis", "milliseconds" to milliseconds)
    }

    fun cancel() {
        call("Cancel")
    }

    /** Cancels active playback resolution without aborting independent catalog requests. */
    fun cancelPlayback() {
        call("CancelPlayback")
    }

    /** Rebuilds the native HTTP connection pool after a network interface change. */
    fun resetNetworkPool() {
        call("ResetNetworkPool")
    }

    override fun close() {
        val closeDeadlineNanos =
            System.nanoTime() + java.util.concurrent.TimeUnit.SECONDS.toNanos(5)
        val oldHandle = stateLock.run {
            lock()
            try {
                if (handle <= 0L) {
                    while (closing) {
                        try {
                            drained.await()
                        } catch (interrupted: InterruptedException) {
                            Thread.currentThread().interrupt()
                            throw CoreException(
                                "close_interrupted",
                                "Close was interrupted while waiting for another close to finish."
                            )
                        }
                    }
                    return
                }
                closing = true
                val previous = handle
                handle = 0L
                previous
            } finally {
                unlock()
            }
        }

        var cancellationFailure: Throwable? = null
        var closeFailure: Throwable? = null
        var operationsDrained = false
        var nativeCloseAttempted = false
        try {
            try {
                unwrapEnvelope(bridge.call(oldHandle, "Cancel", "{}"))
            } catch (error: Throwable) {
                if (error is InterruptedException) Thread.currentThread().interrupt()
                cancellationFailure = error
            }

            stateLock.lock()
            try {
                var remaining = closeDeadlineNanos - System.nanoTime()
                while (activeCalls > 0 && remaining > 0) {
                    remaining = try {
                        drained.awaitNanos(remaining)
                    } catch (interrupted: InterruptedException) {
                        Thread.currentThread().interrupt()
                        if (cancellationFailure == null) {
                            cancellationFailure = CoreException(
                                "close_interrupted",
                                "Close was interrupted while waiting for active calls to drain."
                            )
                        }
                        0L
                    }
                    if (activeCalls > 0) {
                        remaining = closeDeadlineNanos - System.nanoTime()
                    }
                }
                operationsDrained = activeCalls == 0
            } finally {
                stateLock.unlock()
            }

            val nativeGraceMillis = ((closeDeadlineNanos - System.nanoTime()).coerceAtLeast(0L) /
                java.util.concurrent.TimeUnit.MILLISECONDS.toNanos(1))
                .coerceAtMost(5_000L)
                .toInt()
            nativeCloseAttempted = true
            unwrapEnvelope(bridge.close(oldHandle, nativeGraceMillis))
        } catch (error: Throwable) {
            if (error is InterruptedException) Thread.currentThread().interrupt()
            closeFailure = error
        } finally {
            // If cancellation or waiting threw an Error before native close was ever invoked,
            // make one best-effort zero-grace close attempt without double-closing a consumed handle.
            if (!nativeCloseAttempted) {
                try {
                    unwrapEnvelope(bridge.close(oldHandle, 0))
                } catch (cleanupError: Throwable) {
                    if (cleanupError is InterruptedException) Thread.currentThread().interrupt()
                    val previousFailure = closeFailure
                    if (previousFailure == null) {
                        closeFailure = cleanupError
                    } else if (previousFailure !== cleanupError) {
                        previousFailure.addSuppressed(cleanupError)
                    }
                }
            }
            stateLock.lock()
            try {
                closing = false
                drained.signalAll()
            } finally {
                stateLock.unlock()
            }
        }

        val failure = closeFailure
        if (failure != null) {
            cancellationFailure?.let {
                if (failure !== it) failure.addSuppressed(it)
            }
            throw failure
        }
        cancellationFailure?.let { throw it }
        if (!operationsDrained) {
            throw CoreException(
                "close_timeout",
                "The client closed, but active calls did not drain before the grace deadline."
            )
        }
    }
}
