package com.beixiaoguo.core.releaseaar.smoke

import androidx.test.ext.junit.runners.AndroidJUnit4
import com.beixiaoguo.core.BeixiaoguoClient
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith

@RunWith(AndroidJUnit4::class)
class ReleaseAarSmokeTest {
    @Test
    fun exactReleaseAarExportsAbiV2AndRunsCreateProfileAndClose() {
        assertEquals(2L, BeixiaoguoClient.ABI_VERSION)
        val client = BeixiaoguoClient.newClient(DEVICE_JSON)
        try {
            val profile = JSONObject(client.profileJSON())
            assertEquals(1, profile.optInt("schema_version"))
            assertEquals("Synthetic", profile.getJSONObject("device").optString("brand"))
        } finally {
            client.close()
        }
    }

    @Test
    fun minifiedReleaseConsumerPreservesNativeConfigAndNetworkApis() {
        val configJSON = """{"max_concurrent_operations":64,"max_concurrent_requests":64}"""
        val client = BeixiaoguoClient.newClient(DEVICE_JSON, "", configJSON)
        try {
            client.resetNetworkPool()
            client.cancelPlayback()
            assertTrue("Media proxy status should be non-empty", client.mediaProxyStatus().isNotBlank())
            assertEquals("Synthetic", JSONObject(client.profileJSON()).getJSONObject("device").optString("brand"))
        } finally {
            client.close()
        }
    }

    private companion object {
        const val DEVICE_JSON =
            """{"brand":"Synthetic","model":"M7-Minified-Release-AAR","os_version":"15","os_api":35,"build":"M7-R8-RELEASE-SMOKE","resolution":"2400*1080","dpi":420,"channel":"ci"}"""
    }
}
