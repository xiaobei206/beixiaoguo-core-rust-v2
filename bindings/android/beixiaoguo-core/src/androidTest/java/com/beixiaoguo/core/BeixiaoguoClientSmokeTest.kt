package com.beixiaoguo.core

import androidx.test.ext.junit.runners.AndroidJUnit4
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.json.JSONObject
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicInteger

@RunWith(AndroidJUnit4::class)
class BeixiaoguoClientSmokeTest {
    @Test
    fun testPackagedJniAndRustCoreLifecycle() {
        assertEquals(2L, BeixiaoguoClient.ABI_VERSION)
        val client = BeixiaoguoClient.newClient(DEVICE_JSON)
        try {
            client.resetNetworkPool()
            val profile = JSONObject(client.profileJSON())
            assertEquals(1, profile.optInt("schema_version"))
            assertEquals("Synthetic", profile.getJSONObject("device").optString("brand"))
        } finally {
            client.close()
        }
    }

    @Test
    fun testCancelCanRunWhileAnotherNativeCallIsBlocked() {
        val bridge = BlockingBridge()
        val client = BeixiaoguoClient(7L, bridge)
        val operationFailure = arrayOfNulls<Throwable>(1)
        val operation = Thread {
            try {
                client.profileJSON()
            } catch (error: Throwable) {
                operationFailure[0] = error
            }
        }
        operation.start()
        assertTrue("blocked operation did not start", bridge.started.await(2, TimeUnit.SECONDS))

        val cancelFailure = arrayOfNulls<Throwable>(1)
        val cancel = Thread {
            try {
                client.cancel()
            } catch (error: Throwable) {
                cancelFailure[0] = error
            }
        }
        cancel.start()
        assertTrue(
            "Cancel was serialized behind the blocked operation",
            bridge.cancelCalled.await(2, TimeUnit.SECONDS)
        )
        bridge.release.countDown()
        cancel.join(2_000)
        operation.join(2_000)
        assertFalse("Cancel thread remained blocked", cancel.isAlive)
        assertFalse("operation thread remained blocked", operation.isAlive)
        assertNull(cancelFailure[0])
        assertNull(operationFailure[0])
    }

    @Test
    fun testCloseTimeoutDoesNotRetryConsumedNativeHandle() {
        val bridge = CloseTimeoutBridge()
        val client = BeixiaoguoClient(9L, bridge)

        val failure = try {
            client.close()
            null
        } catch (error: CoreException) {
            error
        }

        assertEquals("close_timeout must remain the original close error", "close_timeout", failure?.code)
        assertEquals("a consumed native handle must be closed exactly once", 1, bridge.closeCalls.get())
        assertTrue(
            "close_timeout must not be polluted by a redundant invalid_handle retry",
            failure != null && failure.suppressed.isEmpty()
        )
    }

    @Test
    fun testCloseCancelsAndCallsNativeCloseAfterBlockedCallReturns() {
        val bridge = BlockingBridge()
        val client = BeixiaoguoClient(8L, bridge)
        val operationFailure = arrayOfNulls<Throwable>(1)
        val operation = Thread {
            try {
                client.profileJSON()
            } catch (error: Throwable) {
                operationFailure[0] = error
            }
        }
        operation.start()
        assertTrue("blocked operation did not start", bridge.started.await(2, TimeUnit.SECONDS))

        val closeFailure = arrayOfNulls<Throwable>(1)
        val closeStartedNanos = System.nanoTime()
        val closer = Thread {
            try {
                client.close()
            } catch (error: Throwable) {
                closeFailure[0] = error
            }
        }
        closer.start()
        assertTrue(
            "Close did not issue cancellation independently of the blocked call",
            bridge.cancelCalled.await(2, TimeUnit.SECONDS)
        )
        bridge.release.countDown()
        closer.join(7_000)
        operation.join(2_000)
        assertFalse("close thread remained blocked", closer.isAlive)
        assertFalse("operation thread remained blocked", operation.isAlive)
        assertTrue("native close did not run", bridge.closeCalled.get())
        assertTrue("native close ran before the blocked native call returned", bridge.profileReturned.get())
        assertTrue(
            "native close restarted the full grace budget",
            bridge.closeGraceMillis.get() in 1 until 5_000
        )
        assertTrue(
            "Close exceeded one end-to-end grace budget",
            System.nanoTime() - closeStartedNanos <
                TimeUnit.MILLISECONDS.toNanos(5_500)
        )
        assertNull(closeFailure[0])
        assertNull(operationFailure[0])
    }

    private class CloseTimeoutBridge : ClientBridge {
        val closeCalls = AtomicInteger(0)

        override fun call(handle: Long, operation: String, argumentsJson: String): String =
            JSONObject().put("ok", true).put("result", "").toString()

        override fun close(handle: Long, graceMillis: Int): String {
            closeCalls.incrementAndGet()
            return JSONObject()
                .put("ok", false)
                .put(
                    "error",
                    JSONObject()
                        .put("code", "close_timeout")
                        .put("message", "The client is closed; admitted calls did not drain.")
                )
                .toString()
        }
    }

    private class BlockingBridge : ClientBridge {
        val started = CountDownLatch(1)
        val release = CountDownLatch(1)
        val cancelCalled = CountDownLatch(1)
        val profileReturned = AtomicBoolean(false)
        val closeCalled = AtomicBoolean(false)
        val closeGraceMillis = java.util.concurrent.atomic.AtomicInteger(-1)

        override fun call(handle: Long, operation: String, argumentsJson: String): String =
            when (operation) {
                "ProfileJSON" -> {
                    started.countDown()
                    if (!release.await(8, TimeUnit.SECONDS)) {
                        throw IllegalStateException("test callback timed out")
                    }
                    profileReturned.set(true)
                    success("""{"schema_version":1,"device":{"brand":"Synthetic"}}""")
                }
                "Cancel" -> {
                    cancelCalled.countDown()
                    // The synchronous cancellation bridge consumes the same Close budget.
                    Thread.sleep(150)
                    release.countDown()
                    success("")
                }
                else -> success("")
            }

        override fun close(handle: Long, graceMillis: Int): String {
            closeGraceMillis.set(graceMillis)
            closeCalled.set(true)
            return success("")
        }

        private fun success(result: String): String =
            JSONObject().put("ok", true).put("result", result).toString()
    }

    private companion object {
        const val DEVICE_JSON =
            """{"brand":"Synthetic","model":"M7-Emulator","os_version":"15","os_api":35,"build":"M7-SMOKE","resolution":"2400*1080","dpi":420,"channel":"ci"}"""
    }
}
