// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.bridge

import java.nio.ByteBuffer

/**
 * Pure-C11 JNI bridge (`libn3k0_bridge.so`, ~300 KB, zero Slint/OpenGL overhead) running inside
 * the `UID 2000` `N3k0AudioBridgeService` process.
 */
object NativeBridge {
    @Volatile
    private var loaded = false

    @Synchronized
    fun ensureLoaded(nativeLibDir: String? = null) {
        if (loaded) return
        if (!nativeLibDir.isNullOrBlank()) {
            val so = java.io.File(nativeLibDir, "libn3k0_bridge.so")
            if (so.isFile) {
                System.load(so.absolutePath)
                loaded = true
                return
            }
        }
        System.loadLibrary("n3k0_bridge")
        loaded = true
    }

    @JvmStatic external fun nativeConfigure(ortLibPath: String?, assetDir: String?)
    @JvmStatic external fun nativeSetAssetFd(relPath: String, fd: Int)
    @JvmStatic external fun nativeStart(
        shmFd: Int,
        outMode: String,
        lowLatency: Boolean,
        echoCancel: Boolean,
        f0Init: Double,
        timbreInit: Double,
        h12Init: Double,
        confInit: Double,
        paramKeys: Array<String>,
        paramVals: DoubleArray
    ): Boolean

    @JvmStatic external fun nativeStop()
    @JvmStatic external fun nativeIsAlive(): Boolean
    @JvmStatic external fun nativeSetParamId(paramId: Int, value: Double)
    @JvmStatic external fun nativeSetParamsBatch(ids: IntArray, vals: DoubleArray)
    @JvmStatic external fun nativeRelearn()
    @JvmStatic external fun nativeRecordStart(wetPath: String, dryPath: String)
    @JvmStatic external fun nativeRecordStop()
    @JvmStatic external fun nativeRvcLoad(
        voice: String,
        voice2: String,
        vec: String,
        fcpe: String,
        index: String
    )
    @JvmStatic external fun nativeRvcUnload()
    @JvmStatic external fun nativePushCapture(buf: ByteBuffer, frames: Int, sampleRate: Int)
    @JvmStatic external fun nativePopOutput(buf: ByteBuffer, frames: Int, sampleRate: Int): Int
    @JvmStatic external fun nativeSetMonitorAllowed(allowed: Boolean)
    @JvmStatic external fun nativeSetCaptureSilenced(silenced: Boolean)
    @JvmStatic external fun nativeGetCaptureSampleRate(): Int
}
