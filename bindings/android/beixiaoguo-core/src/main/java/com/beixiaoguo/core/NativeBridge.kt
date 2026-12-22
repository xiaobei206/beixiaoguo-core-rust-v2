package com.beixiaoguo.core

internal class NativeBridge {
    external fun nativeCreate(
        deviceJson: String,
        profileJson: String,
        configJson: String
    ): String
    external fun nativeCall(handle: Long, operation: String, argumentsJson: String): String
    external fun nativeClose(handle: Long, graceMillis: Int): String

    companion object {
        init {
            System.loadLibrary("bxg_jni")
        }

        val instance: NativeBridge = NativeBridge()
    }
}
