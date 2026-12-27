// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.bridge

import android.content.AttributionSource
import android.content.Context
import android.content.ContextWrapper
import android.os.Binder
import android.os.Build
import android.os.Bundle
import android.os.IBinder
import android.os.Looper
import android.os.Process
import android.util.Log
import androidx.annotation.RequiresApi
import com.n3k0.voicechanger.adb.BridgeHandoffProvider
import org.lsposed.hiddenapibypass.HiddenApiBypass

/**
 * Standalone `UID 2000` (`app_process`) entry point spawned by N3K0's built-in Wireless Debugging
 * client (Tier 1). Initializes an Android system Context, instantiates `N3k0AudioBridgeService`,
 * delivers its `IN3k0AudioBridge` Binder into `BridgeHandoffProvider` using the one-time 256-bit
 * token (passed via `N3K0_HANDOFF_TOKEN` env var so it never appears in `/proc/<pid>/cmdline`),
 * and binds `linkToDeath` to the UI app's returned client token so app crashes/force-stops
 * immediately unregister `AudioPolicy` and exit cleanly.
 *
 * Args: `<packageName> <expectedAppUid> <certSha256> <nativeLibDir>`
 */
object BridgeMain {
    private const val TAG = "N3k0BridgeMain"
    const val ENV_HANDOFF_TOKEN = "N3K0_HANDOFF_TOKEN"

    @JvmStatic
    fun main(args: Array<String>) {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            runCatching { HiddenApiBypass.addHiddenApiExemptions("") }
        }

        // Built-in UID 2000 diagnostic self-test mode (CLI-only, verifies AudioPolicy & Call HAL)
        if (args.size >= 2 && args[0] == "--diag") {
            @Suppress("DEPRECATION")
            Looper.prepareMainLooper()
            val sysCtx = createShellSystemContext()
            if (sysCtx == null) {
                System.err.println("DIAG_FAIL: no system context")
                System.exit(3)
                return
            }
            val svc = N3k0AudioBridgeService(sysCtx, -1, "", args[1])
            val selfTest = svc.runSelfTest()
            val halProbe = svc.probeCallHal()
            println("DIAG_UID=${Process.myUid()}")
            println("DIAG_SELF_TEST=$selfTest")
            println("DIAG_CALL_HAL=$halProbe")
            svc.shutdown()
            System.exit(0)
            return
        }

        // Prefer token from environment variable (keeps secret out of `/proc/pid/cmdline`);
        // accept 5-arg legacy form for backwards compatibility.
        val pkgName: String
        val sessionToken: String
        val expectedAppUid: Int
        val expectedCertSha256: String
        val nativeLibDir: String

        val envToken = System.getenv(ENV_HANDOFF_TOKEN)?.trim().orEmpty()
        if (envToken.isNotEmpty() && args.size >= 4) {
            pkgName = args[0]
            sessionToken = envToken
            expectedAppUid = args[1].toIntOrNull() ?: -1
            expectedCertSha256 = args[2]
            nativeLibDir = args[3]
        } else if (args.size >= 5) {
            pkgName = args[0]
            sessionToken = args[1]
            expectedAppUid = args[2].toIntOrNull() ?: -1
            expectedCertSha256 = args[3]
            nativeLibDir = args[4]
        } else {
            System.err.println("Usage: BridgeMain <pkg> <appUid> <certSha256> <nativeLibDir> (with $ENV_HANDOFF_TOKEN)")
            System.exit(2)
            return
        }
        if (expectedAppUid <= 0) {
            System.err.println("N3k0BridgeMain: invalid expectedAppUid=$expectedAppUid")
            System.exit(2)
            return
        }

        @Suppress("DEPRECATION")
        Looper.prepareMainLooper()

        val sysCtx = createShellSystemContext()
        if (sysCtx == null) {
            System.err.println("N3k0BridgeMain: failed to obtain system context")
            System.exit(3)
            return
        }

        val service = N3k0AudioBridgeService(sysCtx, expectedAppUid, expectedCertSha256, nativeLibDir)
        val authority = "$pkgName.bridge_handoff"
        val userId = if (expectedAppUid >= 0) expectedAppUid / 100_000 else 0

        val clientToken = deliverBinderToApp(authority, userId, sessionToken, service.asBinder())
        if (clientToken == null) {
            System.err.println("N3k0BridgeMain: failed to deliver binder to $authority (userId=$userId)")
            runCatching { service.shutdown() }
            System.exit(4)
            return
        }
        // Fail-safe crash cleanup: if UI app crashes / is force-stopped, tear down AudioPolicy immediately!
        service.attachClientDeathToken(clientToken)

        Log.i(TAG, "BridgeMain live at UID=${Process.myUid()} (userId=$userId), entering main looper")
        Looper.loop()
    }

    private fun createShellSystemContext(): Context? {
        return runCatching {
            val atCls = Class.forName("android.app.ActivityThread")
            val at = atCls.getMethod("systemMain").invoke(null)
            val base = atCls.getMethod("getSystemContext").invoke(at) as Context
            if (Process.myUid() != Process.SHELL_UID) {
                return@runCatching base
            }
            val pkgCtx = runCatching {
                base.createPackageContext("com.android.shell", Context.CONTEXT_IGNORE_SECURITY)
            }.getOrDefault(base)
            wrapShellAttribution(pkgCtx)
        }.onFailure {
            Log.e(TAG, "createShellSystemContext failed: ${it.message}", it)
        }.getOrNull()
    }

    /**
     * Wraps `base` with `com.android.shell` attribution without loading `AttributionSource`
     * in class descriptors on Android 10–11 (`minSdk = 29`).
     */
    fun wrapShellAttribution(base: Context): Context {
        if (Process.myUid() != Process.SHELL_UID) return base
        return if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            ShellAttributionContextApi31(base)
        } else {
            ShellAttributionContextLegacy(base)
        }
    }

    private open class ShellAttributionContextLegacy(base: Context) : ContextWrapper(base) {
        override fun getPackageName(): String = "com.android.shell"
        override fun getOpPackageName(): String = "com.android.shell"
        override fun getAttributionTag(): String = "n3k0_bridge"
    }

    @RequiresApi(Build.VERSION_CODES.S)
    private class ShellAttributionContextApi31(base: Context) : ShellAttributionContextLegacy(base) {
        override fun getAttributionSource(): AttributionSource {
            return AttributionSource.Builder(Process.SHELL_UID)
                .setPackageName("com.android.shell")
                .setAttributionTag("n3k0_bridge")
                .build()
        }
    }

    /**
     * Delivers `serviceBinder` to the app's `BridgeHandoffProvider` and returns the app-owned
     * live `IBinder` client death token on success, or `null` if rejected/failed.
     */
    private fun deliverBinderToApp(
        authority: String,
        userId: Int,
        token: String,
        serviceBinder: IBinder
    ): IBinder? {
        return runCatching {
            val amnCls = Class.forName("android.app.ActivityManager")
            val iAm = amnCls.getMethod("getService").invoke(null)
            val callerToken = Binder()

            val holder = iAm.javaClass.getMethod(
                "getContentProviderExternal",
                String::class.java,
                Int::class.javaPrimitiveType,
                IBinder::class.java,
                String::class.java
            ).invoke(iAm, authority, userId, callerToken, "n3k0_bridge") ?: return null

            try {
                val provider = holder.javaClass.getField("provider").get(holder) ?: return null
                val extras = Bundle().apply {
                    putBinder(BridgeHandoffProvider.EXTRA_BRIDGE_BINDER, serviceBinder)
                }

                val callingPkg = if (Process.myUid() == Process.SHELL_UID) "com.android.shell" else "android"
                val reply: Bundle? = when {
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.S -> {
                        val attrSrc = AttributionSource.Builder(Process.myUid())
                            .setPackageName(callingPkg)
                            .build()
                        provider.javaClass.getMethod(
                            "call",
                            AttributionSource::class.java,
                            String::class.java,
                            String::class.java,
                            String::class.java,
                            Bundle::class.java
                        ).invoke(
                            provider,
                            attrSrc,
                            authority,
                            BridgeHandoffProvider.METHOD_REGISTER_BRIDGE,
                            token,
                            extras
                        ) as? Bundle
                    }
                    Build.VERSION.SDK_INT >= Build.VERSION_CODES.R -> {
                        provider.javaClass.getMethod(
                            "call",
                            String::class.java,
                            String::class.java,
                            String::class.java,
                            String::class.java,
                            String::class.java,
                            Bundle::class.java
                        ).invoke(
                            provider,
                            callingPkg,
                            null,
                            authority,
                            BridgeHandoffProvider.METHOD_REGISTER_BRIDGE,
                            token,
                            extras
                        ) as? Bundle
                    }
                    else -> {
                        // Android 10 (API 29): 5-arg IContentProvider.call(callingPkg, authority, method, arg, extras)
                        provider.javaClass.getMethod(
                            "call",
                            String::class.java,
                            String::class.java,
                            String::class.java,
                            String::class.java,
                            Bundle::class.java
                        ).invoke(
                            provider,
                            callingPkg,
                            authority,
                            BridgeHandoffProvider.METHOD_REGISTER_BRIDGE,
                            token,
                            extras
                        ) as? Bundle
                    }
                }

                if (reply?.getBoolean("accepted", false) == true) {
                    reply.getBinder(BridgeHandoffProvider.EXTRA_CLIENT_TOKEN)
                } else {
                    null
                }
            } finally {
                runCatching {
                    iAm.javaClass.getMethod(
                        "removeContentProviderExternalAsUser",
                        String::class.java,
                        IBinder::class.java,
                        Int::class.javaPrimitiveType
                    ).invoke(iAm, authority, callerToken, userId)
                }
            }
        }.onFailure {
            Log.e(TAG, "deliverBinderToApp failed: ${it.cause?.message ?: it.message}", it)
        }.getOrNull()
    }
}
