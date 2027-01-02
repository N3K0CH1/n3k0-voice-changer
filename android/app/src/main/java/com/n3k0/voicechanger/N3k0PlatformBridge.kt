// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger

import android.Manifest
import android.app.Activity
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.net.Uri
import android.os.Build
import android.os.PowerManager
import android.os.VibrationEffect
import android.os.Vibrator
import android.os.VibratorManager
import android.provider.Settings
import android.util.Log
import android.view.HapticFeedbackConstants
import androidx.core.content.ContextCompat
import androidx.core.content.FileProvider
import com.n3k0.voicechanger.adb.AdbBridgeManager
import java.io.File
import java.lang.ref.WeakReference

/**
 * Static JNI bridge invoked by Rust (`android/rust/src/jni_bridge.rs`) and inbound
 * dispatcher from Kotlin Android Services/Activities back into Slint.
 */
object N3k0PlatformBridge {
    private const val TAG = "N3k0Bridge"

    @Volatile
    private var appContext: Context? = null

    @Volatile
    private var activityRef: WeakReference<N3k0MainActivity>? = null

    @Volatile
    private var nativeReady: Boolean = false

    @Volatile
    private var cachedInsets: FloatArray? = null
    @Volatile
    private var cachedThermalLevel: Int = 0
    @Volatile
    private var cachedCaptureSilenced: Boolean = false
    @Volatile
    private var preserveBridgeOnExit: Boolean = false
    @Volatile
    private var recreatingOnExit: Boolean = false
    private val pendingPickLock = Any()
    @Volatile
    private var rustReady: Boolean = false
    private var pendingPickedFile: Pair<String, String>? = null
    private val pendingExternalActions = ArrayDeque<String>()
    private const val MAX_PENDING_EXTERNAL_ACTIONS = 16
    private val pendingOrbEnable = java.util.concurrent.atomic.AtomicBoolean(false)
    private val contentVecDlRunning = java.util.concurrent.atomic.AtomicBoolean(false)
    private val contentVecDlCancel = java.util.concurrent.atomic.AtomicBoolean(false)
    private val activeContentVecConn =
        java.util.concurrent.atomic.AtomicReference<java.net.HttpURLConnection?>(null)
    private val mainHandler = android.os.Handler(android.os.Looper.getMainLooper())

    private const val CONTENTVEC_URL =
        "https://huggingface.co/ozada/onnx_rvc/resolve/73aba2944d5e02d7b64b99cb9fb6efb6d0ad0eea/vec-768-layer-12.onnx"
    private const val CONTENTVEC_SHA256 =
        "b3886e7dff1495cda514f94f4680a7b1261e05d6929f5c764cdb17934b413c2a"

    fun consumePendingOrbEnable(): Boolean = pendingOrbEnable.getAndSet(false)

    @Volatile
    var lastLiveState: Boolean = false
        private set

    @Volatile
    var lastLiveIsBridge: Boolean = false
        private set

    @Volatile
    var lastBypassedState: Boolean = false
        private set

    @Volatile
    var lastMutedState: Boolean = false
        private set

    @Volatile
    var lastSummary: String = "Ready"
        private set

    fun initApplication(ctx: Context) {
        appContext = ctx.applicationContext
        AdbBridgeManager.init(ctx.applicationContext)
    }

    fun attachActivity(activity: N3k0MainActivity) {
        appContext = activity.applicationContext
        activityRef = WeakReference(activity)
        preserveBridgeOnExit = false
        recreatingOnExit = false
        AdbBridgeManager.init(activity.applicationContext)
    }

    fun markPreservingBridgeOnExit(preserve: Boolean) {
        preserveBridgeOnExit = preserve
    }

    fun markRecreatingOnExit(recreating: Boolean) {
        recreatingOnExit = recreating
    }

    @JvmStatic
    fun shouldPreserveBridgeOnExit(): Boolean = preserveBridgeOnExit

    @JvmStatic
    fun isActivityRecreatingOnExit(): Boolean = recreatingOnExit

    @JvmStatic
    fun setLastLiveIsBridge(isBridge: Boolean) {
        lastLiveIsBridge = isBridge
    }

    @JvmStatic
    fun hasPreservedLiveBridgeSession(): Boolean =
        lastLiveState &&
            (AdbBridgeManager.isBridgeConnected() || AdbBridgeManager.hasActiveBridge()) &&
            bridgeIsAlive()

    @JvmStatic
    fun isLastBypassedState(): Boolean = lastBypassedState

    @JvmStatic
    fun isLastMutedState(): Boolean = lastMutedState

    fun detachActivity(activity: N3k0MainActivity) {
        if (activityRef?.get() === activity) {
            activityRef = null
        }
    }

    fun markNativeLoaded() {
        nativeReady = true
    }

    fun markRustNotReady() {
        synchronized(pendingPickLock) {
            rustReady = false
        }
    }

    @JvmStatic
    fun markNativeDestroyed() {
        synchronized(pendingPickLock) {
            rustReady = false
        }
        nativeReady = false
    }

    fun onActivityDestroyed() {
        synchronized(pendingPickLock) {
            rustReady = false
        }
        nativeReady = false
        lastLiveState = false
        lastLiveIsBridge = false
        AdbBridgeManager.stopDiscoveries()
        AdbBridgeManager.bridgeStopEngine()
        val ctx = appContext ?: return
        N3k0ForegroundService.syncState(ctx, false, lastBypassedState, lastMutedState, "Stopped")
        N3k0QuickTileService.requestSync(ctx)
        FloatingOrbService.syncState(false, lastBypassedState, lastMutedState)
    }

    fun forceStopWhenNativeUnavailable() {
        lastLiveState = false
        lastLiveIsBridge = false
        AdbBridgeManager.bridgeStopEngine()
        val ctx = appContext ?: return
        N3k0QuickTileService.requestSync(ctx)
        FloatingOrbService.syncState(false, lastBypassedState, lastMutedState)
    }

    fun isNativeReady(): Boolean = nativeReady

    // -------------------------------------------------------------------------
    // Outbound Rust -> Kotlin static JNI methods
    // -------------------------------------------------------------------------

    @JvmStatic
    fun onRustReady() {
        // Replay cached edge-to-edge WindowInsets, headphone/thermal/silenced state, & pre-ready picks
        cachedInsets?.let { ins ->
            if (ins.size == 5) {
                emitSafeInsets(ins[0], ins[1], ins[2], ins[3], ins[4])
            }
        }
        emitHeadphonesChanged(isHeadphonesConnected())
        emitThermalLevel(cachedThermalLevel)
        emitCaptureSilenced(cachedCaptureSilenced)
        val (pendingFile, pendingActs) = synchronized(pendingPickLock) {
            rustReady = true
            val p = pendingPickedFile
            pendingPickedFile = null
            val acts = pendingExternalActions.toList()
            pendingExternalActions.clear()
            p to acts
        }
        if (pendingFile != null && nativeReady) {
            runCatching { nativeOnFilePicked(pendingFile.first, pendingFile.second) }
        }
        if (nativeReady) {
            for (act in pendingActs) {
                runCatching { nativeOnExternalAction(act) }
            }
        }
    }

    @JvmStatic
    fun getDataDir(): String {
        val ctx = appContext ?: return "/data/local/tmp/n3k0"
        val dir = File(ctx.filesDir, "n3k0_data")
        if (!dir.exists()) dir.mkdirs()
        return dir.absolutePath
    }

    @JvmStatic
    fun getAssetDir(): String {
        val ctx = appContext ?: return ""
        val dir = File(ctx.filesDir, "assets")
        return dir.absolutePath
    }

    @JvmStatic
    fun getOrtLibPath(): String {
        val ctx = appContext ?: return ""
        val candidate = File(ctx.applicationInfo.nativeLibraryDir, "libonnxruntime.so")
        return if (candidate.isFile) candidate.absolutePath else ""
    }

    @JvmStatic
    fun hasRecordPermission(): Boolean {
        val ctx = appContext ?: return false
        return ContextCompat.checkSelfPermission(
            ctx,
            Manifest.permission.RECORD_AUDIO
        ) == PackageManager.PERMISSION_GRANTED
    }

    @JvmStatic
    fun requestRecordPermission() {
        activityRef?.get()?.requestMicPermission()
    }

    @JvmStatic
    fun isHeadphonesConnected(): Boolean {
        val ctx = appContext ?: return false
        val am = ctx.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return false
        val outs = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        return outs.any { dev ->
            when (dev.type) {
                AudioDeviceInfo.TYPE_WIRED_HEADSET,
                AudioDeviceInfo.TYPE_WIRED_HEADPHONES,
                AudioDeviceInfo.TYPE_USB_HEADSET,
                AudioDeviceInfo.TYPE_USB_DEVICE,
                AudioDeviceInfo.TYPE_BLUETOOTH_A2DP,
                AudioDeviceInfo.TYPE_BLUETOOTH_SCO,
                AudioDeviceInfo.TYPE_BLE_HEADSET,
                AudioDeviceInfo.TYPE_HEARING_AID -> true
                else -> false
            }
        }
    }

    @JvmStatic
    fun setSystemBarAppearance(lightBars: Boolean) {
        activityRef?.get()?.setSystemBarAppearance(lightBars)
    }

    @JvmStatic
    fun performHaptic(kind: Int) {
        val act = activityRef?.get()
        if (act != null) {
            act.runOnUiThread {
                val view = act.window?.decorView
                val flag = when (kind) {
                    1 -> HapticFeedbackConstants.CONFIRM
                    2 -> HapticFeedbackConstants.REJECT
                    else -> HapticFeedbackConstants.CLOCK_TICK
                }
                view?.performHapticFeedback(flag)
            }
            return
        }
        val ctx = appContext ?: return
        runCatching {
            val vib = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                (ctx.getSystemService(Context.VIBRATOR_MANAGER_SERVICE) as? VibratorManager)?.defaultVibrator
            } else {
                @Suppress("DEPRECATION")
                ctx.getSystemService(Context.VIBRATOR_SERVICE) as? Vibrator
            }
            vib?.vibrate(VibrationEffect.createOneShot(18L, VibrationEffect.DEFAULT_AMPLITUDE))
        }
    }

    @JvmStatic
    fun probeRouting() {
        onRustReady()
        AdbBridgeManager.probeAndEmitState()
    }

    @JvmStatic
    fun startWirelessWizard() {
        AdbBridgeManager.startPairingDiscovery()
    }

    @JvmStatic
    fun stopWirelessWizard() {
        AdbBridgeManager.stopDiscoveries()
    }

    @JvmStatic
    fun openWirelessSettings() {
        val ctx = activityRef?.get() ?: appContext ?: return
        AdbBridgeManager.startPairingDiscovery()
        AdbBridgeManager.showPairingNotification()
        val intents = listOf(
            Intent("android.settings.APPLICATION_DEVELOPMENT_SETTINGS"),
            Intent(Settings.ACTION_APPLICATION_DEVELOPMENT_SETTINGS),
            Intent(Settings.ACTION_DEVICE_INFO_SETTINGS)
        )
        for (intent in intents) {
            intent.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            runCatching {
                ctx.startActivity(intent)
                return
            }
        }
    }

    @JvmStatic
    fun submitPairingCode(code: String) {
        AdbBridgeManager.submitPairingCode(code)
    }

    @JvmStatic
    fun resetWirelessPairing() {
        AdbBridgeManager.resetPairing()
    }

    @JvmStatic
    fun downloadContentVec() {
        val ctx = appContext ?: return
        if (!contentVecDlRunning.compareAndSet(false, true)) return
        contentVecDlCancel.set(false)
        emitBaseDownloadProgress(true, 0.01f, "Connecting to HuggingFace (ContentVec v2 · 378 MB)…")
        Thread({
            val rvcDir = File(ctx.filesDir, "n3k0_data/models/rvc")
            rvcDir.mkdirs()
            val dst = File(rvcDir, "vec-768-layer-12.onnx")
            val part = File(rvcDir, "vec-768-layer-12.onnx.part")
            val maxBytes = 512L * 1024L * 1024L
            try {
                var connUrl = CONTENTVEC_URL
                var conn: java.net.HttpURLConnection? = null
                for (redirect in 0 until 6) {
                    if (contentVecDlCancel.get()) {
                        throw java.util.concurrent.CancellationException("Download cancelled")
                    }
                    val parsedUrl = java.net.URL(connUrl)
                    if (!parsedUrl.protocol.equals("https", ignoreCase = true)) {
                        throw java.io.IOException("Refused non-HTTPS URL scheme: ${parsedUrl.protocol}")
                    }
                    val c = (parsedUrl.openConnection() as java.net.HttpURLConnection).apply {
                        connectTimeout = 20_000
                        readTimeout = 30_000
                        instanceFollowRedirects = false
                        setRequestProperty("User-Agent", "N3K0VoiceChanger-Android")
                    }
                    activeContentVecConn.set(c)
                    val code = c.responseCode
                    if (code in 300..399) {
                        val loc = c.getHeaderField("Location")
                        activeContentVecConn.compareAndSet(c, null)
                        c.disconnect()
                        if (loc.isNullOrBlank()) throw java.io.IOException("Redirect missing Location")
                        val nextUrl = java.net.URL(parsedUrl, loc)
                        if (!nextUrl.protocol.equals("https", ignoreCase = true)) {
                            throw java.io.IOException("Refused non-HTTPS redirect: ${nextUrl.protocol}")
                        }
                        connUrl = nextUrl.toString()
                        continue
                    }
                    if (code != 200) {
                        activeContentVecConn.compareAndSet(c, null)
                        c.disconnect()
                        throw java.io.IOException("HTTP $code downloading ContentVec")
                    }
                    conn = c
                    break
                }
                val activeConn = conn ?: throw java.io.IOException("Too many HTTP redirects")
                try {
                    val hasContentEncoding = !activeConn.contentEncoding.isNullOrBlank()
                    val contentLen = if (hasContentEncoding) -1L else activeConn.contentLengthLong
                    if (contentLen > maxBytes) {
                        throw java.io.IOException("ContentVec response exceeds 512 MiB safety cap")
                    }
                    val total = contentLen.coerceAtLeast(378_000_000L)
                    val digest = java.security.MessageDigest.getInstance("SHA-256")
                    var downloaded = 0L
                    var lastEmitMs = 0L
                    activeConn.inputStream.use { inp ->
                        java.io.FileOutputStream(part).use { out ->
                            val buf = ByteArray(64 * 1024)
                            while (true) {
                                if (contentVecDlCancel.get()) {
                                    throw java.util.concurrent.CancellationException("Download cancelled")
                                }
                                val n = inp.read(buf)
                                if (n <= 0) break
                                downloaded += n
                                if (downloaded > maxBytes) {
                                    throw java.io.IOException("ContentVec stream exceeded 512 MiB safety cap")
                                }
                                out.write(buf, 0, n)
                                digest.update(buf, 0, n)
                                val now = android.os.SystemClock.elapsedRealtime()
                                if (now - lastEmitMs >= 180L) {
                                    lastEmitMs = now
                                    val prog = (downloaded.toFloat() / total.toFloat()).coerceIn(0.01f, 0.98f)
                                    val mb = downloaded / (1024 * 1024)
                                    val totMb = total / (1024 * 1024)
                                    emitBaseDownloadProgress(true, prog, "Downloading ContentVec v2 ($mb / $totMb MB)…")
                                }
                            }
                            out.fd.sync()
                        }
                    }
                    if (contentVecDlCancel.get()) {
                        throw java.util.concurrent.CancellationException("Download cancelled")
                    }
                    emitBaseDownloadProgress(true, 0.99f, "Verifying ContentVec SHA-256…")
                    val gotSha = digest.digest().joinToString("") { "%02x".format(it) }
                    if (!gotSha.equals(CONTENTVEC_SHA256, ignoreCase = true)) {
                        part.delete()
                        throw java.io.IOException("SHA-256 mismatch (download corrupted)")
                    }
                    if (contentVecDlCancel.get()) {
                        throw java.util.concurrent.CancellationException("Download cancelled")
                    }
                    if (!part.renameTo(dst)) {
                        part.copyTo(dst, overwrite = true)
                        part.delete()
                    }
                    emitBaseDownloadProgress(false, 1.0f, "ContentVec v2 installed & verified!")
                    emitFilePicked("onnx", dst.absolutePath)
                } finally {
                    activeContentVecConn.compareAndSet(activeConn, null)
                    activeConn.disconnect()
                }
            } catch (_: java.util.concurrent.CancellationException) {
                part.delete()
                emitBaseDownloadProgress(false, 0.0f, "ContentVec download cancelled")
                emitToast("info", "ContentVec download cancelled")
            } catch (t: Throwable) {
                part.delete()
                if (contentVecDlCancel.get()) {
                    emitBaseDownloadProgress(false, 0.0f, "ContentVec download cancelled")
                    emitToast("info", "ContentVec download cancelled")
                } else {
                    Log.e(TAG, "ContentVec download failed: ${t.message}", t)
                    emitBaseDownloadProgress(false, 0.0f, "Download failed: ${t.message}")
                    emitToast("err", "ContentVec download failed: ${t.message}")
                }
            } finally {
                activeContentVecConn.set(null)
                contentVecDlRunning.set(false)
            }
        }, "n3k0-contentvec-dl").apply {
            isDaemon = true
            start()
        }
    }

    @JvmStatic
    fun cancelContentVecDownload() {
        contentVecDlCancel.set(true)
        val c = activeContentVecConn.getAndSet(null)
        if (c != null) {
            Thread({ runCatching { c.disconnect() } }, "n3k0-cv-cancel").apply {
                isDaemon = true
                start()
            }
        }
    }

    @JvmStatic
    fun deleteRvcVoice(path: String): Boolean {
        val ctx = appContext ?: return false
        val target = File(path)
        val voicesRoot = runCatching { File(ctx.filesDir, "n3k0_data/models/rvc/voices").canonicalPath }.getOrNull()
            ?: return false
        val canonical = runCatching { target.canonicalPath }.getOrNull() ?: return false
        if (!canonical.startsWith(voicesRoot + File.separator)) return false
        return runCatching { target.delete() }.getOrDefault(false)
    }

    @JvmStatic
    fun attachShizuku() {
        AdbBridgeManager.attachShizuku()
    }

    @JvmStatic
    fun reconnectBridge() {
        AdbBridgeManager.reconnectBridge()
    }

    @JvmStatic
    fun disconnectBridge() {
        AdbBridgeManager.disconnectBridge()
    }

    @JvmStatic
    fun setBootAutoStart(enabled: Boolean) {
        AdbBridgeManager.setBootAutoStart(enabled)
    }

    @JvmStatic
    fun setAllAppsMode(enabled: Boolean) {
        AdbBridgeManager.setAllAppsMode(enabled)
    }

    @JvmStatic
    fun toggleTargetApp(pkg: String) {
        AdbBridgeManager.toggleTargetApp(pkg)
    }

    @JvmStatic
    fun runSelfTest() {
        AdbBridgeManager.runSelfTest()
    }

    @JvmStatic
    fun toggleFloatingOrb(enabled: Boolean) {
        val ctx = activityRef?.get() ?: appContext ?: return
        if (enabled && !Settings.canDrawOverlays(ctx)) {
            pendingOrbEnable.set(true)
            val intent = Intent(
                Settings.ACTION_MANAGE_OVERLAY_PERMISSION,
                Uri.parse("package:${ctx.packageName}")
            ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            runCatching { ctx.startActivity(intent) }
            emitToast("info", "Grant \"Display over other apps\" — Floating Orb will start automatically when you return")
            AdbBridgeManager.probeAndEmitState()
            return
        }
        pendingOrbEnable.set(false)
        AdbBridgeManager.setFloatingOrbEnabled(enabled)
        if (enabled) {
            FloatingOrbService.start(ctx)
        } else {
            FloatingOrbService.stop(ctx)
        }
        AdbBridgeManager.probeAndEmitState()
    }

    @JvmStatic
    fun openBatterySettings() {
        val ctx = activityRef?.get() ?: appContext ?: return
        val pm = ctx.getSystemService(Context.POWER_SERVICE) as? PowerManager
        if (pm != null && !pm.isIgnoringBatteryOptimizations(ctx.packageName)) {
            val req = Intent(
                Settings.ACTION_REQUEST_IGNORE_BATTERY_OPTIMIZATIONS,
                Uri.parse("package:${ctx.packageName}")
            ).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            runCatching {
                ctx.startActivity(req)
                return
            }
        }
        val fallback = Intent(Settings.ACTION_IGNORE_BATTERY_OPTIMIZATION_SETTINGS)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        runCatching { ctx.startActivity(fallback) }
    }

    @JvmStatic
    fun probeCallHal() {
        AdbBridgeManager.probeCallHal()
    }

    @JvmStatic
    fun setCallModeEnabled(enabled: Boolean) {
        if (enabled) {
            activityRef?.get()?.requestPhoneStatePermissionIfNeeded()
        }
        AdbBridgeManager.setCallModeEnabled(enabled)
    }

    @JvmStatic
    fun updateForegroundState(live: Boolean, bypassed: Boolean, muted: Boolean, summary: String) {
        lastLiveState = live
        lastBypassedState = bypassed
        lastMutedState = muted
        lastSummary = summary
        val ctx = appContext ?: return
        N3k0ForegroundService.syncState(ctx, live, bypassed, muted, summary)
        N3k0QuickTileService.requestSync(ctx)
        FloatingOrbService.syncState(live, bypassed, muted)
    }

    @JvmStatic
    fun pickFile(kind: String) {
        activityRef?.get()?.launchFilePicker(kind)
    }

    @JvmStatic
    fun shareFile(path: String, mime: String) {
        val ctx = activityRef?.get() ?: appContext ?: return
        val file = File(path)
        if (!file.isFile) {
            emitToast("err", "File not found to share")
            return
        }
        val allowedRoot = runCatching { File(ctx.filesDir, "n3k0_data").canonicalPath }.getOrNull()
        val canonical = runCatching { file.canonicalPath }.getOrNull()
        if (allowedRoot == null || canonical == null || !canonical.startsWith(allowedRoot + File.separator)) {
            Log.w(TAG, "Refused to share file outside n3k0_data: $path")
            emitToast("err", "Cannot share file outside app data folder")
            return
        }
        runCatching {
            val uri = FileProvider.getUriForFile(ctx, "${ctx.packageName}.fileprovider", file)
            val intent = Intent(Intent.ACTION_SEND).apply {
                type = mime.ifEmpty { "application/octet-stream" }
                putExtra(Intent.EXTRA_STREAM, uri)
                clipData = ClipData.newRawUri("", uri)
                addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
            }
            val chooser = Intent.createChooser(intent, "Share via N3K0 Voice Changer")
            if (ctx !is Activity) {
                chooser.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
            }
            ctx.startActivity(chooser)
        }.onFailure {
            Log.e(TAG, "shareFile failed: ${it.message}", it)
            emitToast("err", "Share failed: ${it.message}")
        }
    }

    @JvmStatic
    fun copyToClipboard(text: String) {
        val ctx = appContext ?: return
        mainHandler.post {
            runCatching {
                val cm = ctx.getSystemService(Context.CLIPBOARD_SERVICE) as? ClipboardManager ?: return@post
                cm.setPrimaryClip(ClipData.newPlainText("N3K0 Share Code", text))
            }.onFailure {
                Log.w(TAG, "copyToClipboard failed: ${it.message}")
            }
        }
    }

    // -------------------------------------------------------------------------
    // Remote UID 2000 EngineTransport JNI Calls (BridgeEngineTransport)
    // -------------------------------------------------------------------------

    @JvmStatic
    fun bridgeDupShmFd(): Int {
        return AdbBridgeManager.bridgeDupShmFd()
    }

    @JvmStatic
    fun bridgeStartEngine(
        lowLatency: Boolean,
        echoCancel: Boolean,
        f0Init: Double,
        timbreInit: Double,
        h12Init: Double,
        confInit: Double,
        paramKeys: Array<String>,
        paramVals: DoubleArray
    ): Boolean {
        return AdbBridgeManager.bridgeStartEngine(
            lowLatency,
            echoCancel,
            f0Init,
            timbreInit,
            h12Init,
            confInit,
            paramKeys,
            paramVals
        )
    }

    @JvmStatic
    fun bridgeStopEngine() {
        AdbBridgeManager.bridgeStopEngine()
    }

    @JvmStatic
    fun bridgeSetParamId(id: Int, value: Double) {
        AdbBridgeManager.withBridge { it.setParamId(id, value) }
    }

    @JvmStatic
    fun bridgeSetParamsBatch(ids: IntArray, vals: DoubleArray) {
        AdbBridgeManager.withBridge { it.setParamsBatch(ids, vals) }
    }

    @JvmStatic
    fun bridgeRelearn() {
        AdbBridgeManager.withBridge { it.relearn() }
    }

    @JvmStatic
    fun bridgeRecordStart(wetPath: String, dryPath: String) {
        AdbBridgeManager.bridgeRecordStart(wetPath, dryPath)
    }

    @JvmStatic
    fun bridgeRecordStop() {
        AdbBridgeManager.withBridge { it.recordStop() }
    }

    @JvmStatic
    fun bridgeRvcLoad(
        voice: String,
        voice2: String,
        vec: String,
        fcpe: String,
        index: String
    ) {
        AdbBridgeManager.bridgeRvcLoad(voice, voice2, vec, fcpe, index)
    }

    @JvmStatic
    fun bridgeRvcUnload() {
        AdbBridgeManager.withBridge { it.rvcUnload() }
    }

    @JvmStatic
    fun bridgeIsAlive(): Boolean {
        return AdbBridgeManager.isBridgeConnected()
    }

    // -------------------------------------------------------------------------
    // Safe Inbound Dispatchers (Kotlin -> Rust)
    // -------------------------------------------------------------------------

    fun emitSafeInsets(topDp: Float, bottomDp: Float, leftDp: Float, rightDp: Float, imeDp: Float) {
        cachedInsets = floatArrayOf(topDp, bottomDp, leftDp, rightDp, imeDp)
        if (!nativeReady) return
        runCatching { nativeOnSafeInsets(topDp, bottomDp, leftDp, rightDp, imeDp) }
    }

    fun emitBackPressed(): Boolean {
        if (!nativeReady) return false
        return runCatching { nativeOnBackPressed() }.getOrDefault(false)
    }

    fun emitAppLifecycle(paused: Boolean) {
        if (!nativeReady) return
        runCatching { nativeOnAppLifecycle(paused) }
    }

    fun emitRoutingState(
        detectedTier: Int,
        shizukuInstalled: Boolean,
        shizukuRunning: Boolean,
        shizukuAuthorized: Boolean,
        wirelessPaired: Boolean,
        writeSecureGranted: Boolean,
        bridgeConnected: Boolean,
        shmFd: Int,
        bootAutoStart: Boolean,
        allAppsMode: Boolean,
        targetAppsSummary: String,
        wizardStep: Int,
        wizardStatus: String,
        oemHint: String,
        floatingOrbEnabled: Boolean,
        overlayGranted: Boolean,
        batteryUnrestricted: Boolean,
        callHalProbed: Boolean,
        callHalSupported: Boolean,
        callHalSummary: String,
        callModeEnabled: Boolean,
        pairingBusy: Boolean = false
    ) {
        if (!nativeReady) return
        runCatching {
            nativeOnRoutingState(
                detectedTier,
                shizukuInstalled,
                shizukuRunning,
                shizukuAuthorized,
                wirelessPaired,
                writeSecureGranted,
                bridgeConnected,
                shmFd,
                bootAutoStart,
                allAppsMode,
                targetAppsSummary,
                wizardStep,
                wizardStatus,
                oemHint,
                floatingOrbEnabled,
                overlayGranted,
                batteryUnrestricted,
                callHalProbed,
                callHalSupported,
                callHalSummary,
                callModeEnabled,
                pairingBusy
            )
        }
    }

    fun emitBaseDownloadProgress(running: Boolean, progress: Float, status: String) {
        if (!nativeReady) return
        runCatching { nativeOnBaseDownloadProgress(running, progress, status) }
    }

    fun emitCaptureSilenced(silenced: Boolean) {
        cachedCaptureSilenced = silenced
        if (!nativeReady) return
        runCatching { nativeOnCaptureSilenced(silenced) }
    }

    fun emitTargetAppsJson(json: String) {
        if (!nativeReady) return
        runCatching { nativeOnTargetAppsJson(json) }
    }

    fun emitSelfTestResult(ok: Boolean, msg: String) {
        if (!nativeReady) return
        runCatching { nativeOnSelfTestResult(ok, msg) }
    }

    fun emitHeadphonesChanged(connected: Boolean) {
        if (!nativeReady) return
        runCatching { nativeOnHeadphonesChanged(connected) }
    }

    fun emitThermalLevel(level: Int) {
        cachedThermalLevel = level
        if (!nativeReady) return
        runCatching { nativeOnThermalLevel(level) }
    }

    fun emitExternalAction(action: String) {
        queueOrEmitExternalAction(action)
    }

    /** Queues an external action when native/Slint is cold-starting so it executes in FIFO order on `onRustReady()`. */
    fun queueOrEmitExternalAction(action: String) {
        synchronized(pendingPickLock) {
            if (!nativeReady || !rustReady) {
                if (pendingExternalActions.size >= MAX_PENDING_EXTERNAL_ACTIONS) {
                    pendingExternalActions.removeFirst()
                }
                pendingExternalActions.addLast(action)
                return
            }
        }
        runCatching { nativeOnExternalAction(action) }
    }

    /**
     * Always defers `action` until `N3k0MainActivity.onResume()` (when already running in background)
     * or `onRustReady()` (on cold start). Required on Android 14-16 before launching a standalone
     * `FOREGROUND_SERVICE_TYPE_MICROPHONE` from FloatingOrb / Quick Settings Tile.
     */
    fun queueExternalActionForResume(action: String) {
        synchronized(pendingPickLock) {
            if (pendingExternalActions.size >= MAX_PENDING_EXTERNAL_ACTIONS) {
                pendingExternalActions.removeFirst()
            }
            pendingExternalActions.addLast(action)
        }
    }

    /** Called by `N3k0MainActivity.onResume()` to execute any deferred foreground actions safely in FIFO order. */
    fun drainPendingExternalAction() {
        val actions = synchronized(pendingPickLock) {
            if (!nativeReady || !rustReady) return
            val acts = pendingExternalActions.toList()
            pendingExternalActions.clear()
            acts
        }
        for (action in actions) {
            runCatching { nativeOnExternalAction(action) }
        }
    }

    internal fun peekPendingExternalActionForTest(): String? =
        synchronized(pendingPickLock) { pendingExternalActions.firstOrNull() }

    internal fun peekPendingExternalActionsForTest(): List<String> =
        synchronized(pendingPickLock) { pendingExternalActions.toList() }

    internal fun clearPendingExternalActionForTest() {
        synchronized(pendingPickLock) { pendingExternalActions.clear() }
    }

    fun emitFilePicked(kind: String, path: String) {
        synchronized(pendingPickLock) {
            if (!nativeReady || !rustReady) {
                pendingPickedFile = kind to path
                return
            }
        }
        runCatching { nativeOnFilePicked(kind, path) }
    }

    fun emitRecordPermission(granted: Boolean) {
        if (!nativeReady) return
        runCatching { nativeOnRecordPermission(granted) }
    }

    fun emitToast(kind: String, text: String) {
        if (!nativeReady) return
        runCatching { nativeOnToast(kind, text) }
    }

    // -------------------------------------------------------------------------
    // Native declarations implemented in `android/rust/src/jni_bridge.rs`
    // -------------------------------------------------------------------------

    @JvmStatic
    private external fun nativeOnSafeInsets(
        topDp: Float,
        bottomDp: Float,
        leftDp: Float,
        rightDp: Float,
        imeDp: Float
    )

    @JvmStatic
    private external fun nativeOnBackPressed(): Boolean

    @JvmStatic
    private external fun nativeOnAppLifecycle(paused: Boolean)

    @JvmStatic
    private external fun nativeOnRoutingState(
        detectedTier: Int,
        shizukuInstalled: Boolean,
        shizukuRunning: Boolean,
        shizukuAuthorized: Boolean,
        wirelessPaired: Boolean,
        writeSecureGranted: Boolean,
        bridgeConnected: Boolean,
        shmFd: Int,
        bootAutoStart: Boolean,
        allAppsMode: Boolean,
        targetAppsSummary: String,
        wizardStep: Int,
        wizardStatus: String,
        oemHint: String,
        floatingOrbEnabled: Boolean,
        overlayGranted: Boolean,
        batteryUnrestricted: Boolean,
        callHalProbed: Boolean,
        callHalSupported: Boolean,
        callHalSummary: String,
        callModeEnabled: Boolean,
        pairingBusy: Boolean
    )

    @JvmStatic
    private external fun nativeOnBaseDownloadProgress(
        running: Boolean,
        progress: Float,
        status: String
    )

    @JvmStatic
    private external fun nativeOnCaptureSilenced(silenced: Boolean)

    @JvmStatic
    private external fun nativeOnTargetAppsJson(json: String)

    @JvmStatic
    private external fun nativeOnSelfTestResult(ok: Boolean, msg: String)

    @JvmStatic
    private external fun nativeOnHeadphonesChanged(connected: Boolean)

    @JvmStatic
    private external fun nativeOnThermalLevel(level: Int)

    @JvmStatic
    private external fun nativeOnExternalAction(action: String)

    @JvmStatic
    private external fun nativeOnFilePicked(kind: String, path: String)

    @JvmStatic
    private external fun nativeOnRecordPermission(granted: Boolean)

    @JvmStatic
    private external fun nativeOnToast(kind: String, text: String)
}
