// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger

import android.Manifest
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.content.pm.ActivityInfo
import android.content.pm.PackageManager
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioManager
import android.media.AudioRecordingConfiguration
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.provider.OpenableColumns
import android.util.Log
import android.view.KeyEvent
import android.view.View
import android.window.OnBackInvokedCallback
import android.window.OnBackInvokedDispatcher
import androidx.activity.OnBackPressedCallback
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.content.ContextCompat
import androidx.core.view.ViewCompat
import androidx.core.view.WindowCompat
import androidx.core.view.WindowInsetsCompat
import com.google.androidgamesdk.GameActivity
import java.io.File
import java.io.FileOutputStream

/**
 * Primary Slint 1.19 Android Activity (`GameActivity` subclass).
 * - Loads `libn3k0_android.so` (Slint 1.19 + Skia GLES 3.0 + C11 HNM-PSOLA v2)
 * - Unpacks bundled ONNX models (1.14 MB: GTCRN + FlashSR + SwiftF0) atomically via version stamp
 * - Forwards edge-to-edge WindowInsetsCompat (cutout + nav bar + IME) to Slint
 * - Intercepts hardware Back so live Discord audio is never killed by accident
 * - Monitors headphones (feedback prevention) & PowerManager thermal headroom
 */
class N3k0MainActivity : GameActivity() {

    private var audioManager: AudioManager? = null
    private var powerManager: PowerManager? = null
    private var thermalListener: PowerManager.OnThermalStatusChangedListener? = null
    private var recordingCallback: AudioManager.AudioRecordingCallback? = null
    private var noisyReceiver: BroadcastReceiver? = null
    private var overlayBackCallback: OnBackInvokedCallback? = null
    private var pendingPickKind: String = ""

    private val audioDeviceCallback = object : AudioDeviceCallback() {
        override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) {
            N3k0PlatformBridge.emitHeadphonesChanged(N3k0PlatformBridge.isHeadphonesConnected())
        }

        override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) {
            N3k0PlatformBridge.emitHeadphonesChanged(N3k0PlatformBridge.isHeadphonesConnected())
        }
    }

    private val micPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { grants ->
        if (grants.containsKey(Manifest.permission.RECORD_AUDIO)) {
            val micOk = grants[Manifest.permission.RECORD_AUDIO] == true ||
                N3k0PlatformBridge.hasRecordPermission()
            N3k0PlatformBridge.emitRecordPermission(micOk)
        }
    }

    private val startupPermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions()
    ) { /* optional startup notifications & bluetooth permissions */ }

    private val phonePermissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestPermission()
    ) { /* optional: cellular call state monitoring & emergency guard */ }

    private val filePickerLauncher = registerForActivityResult(
        ActivityResultContracts.OpenDocument()
    ) { uri: Uri? ->
        val kind = pendingPickKind
        pendingPickKind = ""
        if (uri == null || kind.isEmpty()) return@registerForActivityResult
        Thread {
            val copied = copyUriToAppStorage(kind, uri)
            if (copied != null) {
                N3k0PlatformBridge.emitFilePicked(kind, copied.absolutePath)
            } else {
                N3k0PlatformBridge.emitToast("err", "Could not read selected file")
            }
        }.start()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        pendingPickKind = savedInstanceState?.getString(KEY_PENDING_PICK_KIND).orEmpty()

        // Extract bundled 1.14 MB ONNX models before Slint/Rust engine initializes
        extractBundledModels()

        // Ensure native Slint/Rust library is loaded before super.onCreate() invokes android_main
        System.loadLibrary("n3k0_android")
        N3k0PlatformBridge.markNativeLoaded()
        N3k0PlatformBridge.attachActivity(this)

        super.onCreate(savedInstanceState)

        // True edge-to-edge under Samsung S25 Ultra punch-hole & gesture pill + wide color gamut
        WindowCompat.setDecorFitsSystemWindows(window, false)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.O) {
            runCatching { window.colorMode = ActivityInfo.COLOR_MODE_WIDE_COLOR_GAMUT }
        }
        setupInsetsListener()
        setupBackInterceptor()
        registerDeviceAndThermalMonitors()
        requestStartupPermissions()

        // Seamlessly auto-reconnect UID 2000 Wireless Bridge on launch when already paired & authorized
        if (com.n3k0.voicechanger.adb.AdbBridgeManager.canAutoReconnectSilently() &&
            !com.n3k0.voicechanger.adb.AdbBridgeManager.isBridgeConnected()
        ) {
            com.n3k0.voicechanger.adb.AdbBridgeManager.reconnectBridge()
        }
    }

    override fun onSaveInstanceState(outState: Bundle) {
        super.onSaveInstanceState(outState)
        if (pendingPickKind.isNotEmpty()) {
            outState.putString(KEY_PENDING_PICK_KIND, pendingPickKind)
        }
    }

    override fun onStart() {
        super.onStart()
        // Drive GLES/Canvas pause strictly from onStart/onStop so dialogs, share sheets,
        // and Split-Screen multi-window keep live Vocal Prism visuals rendering smoothly!
        N3k0PlatformBridge.emitAppLifecycle(false)
    }

    override fun onResume() {
        super.onResume()
        N3k0PlatformBridge.attachActivity(this)
        N3k0PlatformBridge.emitHeadphonesChanged(N3k0PlatformBridge.isHeadphonesConnected())
        if (N3k0PlatformBridge.consumePendingOrbEnable() && android.provider.Settings.canDrawOverlays(this)) {
            com.n3k0.voicechanger.adb.AdbBridgeManager.setFloatingOrbEnabled(true)
            FloatingOrbService.start(this)
            com.n3k0.voicechanger.adb.AdbBridgeManager.probeAndEmitState()
        } else if (com.n3k0.voicechanger.adb.AdbBridgeManager.isFloatingOrbPrefEnabled() &&
            android.provider.Settings.canDrawOverlays(this) &&
            !FloatingOrbService.isRunning()
        ) {
            FloatingOrbService.start(this)
        }
        // Drain any external action queued by FloatingOrb / QuickTile while waiting for foreground resume
        // (required on Android 12-16 before starting any Foreground Service).
        N3k0PlatformBridge.drainPendingExternalAction()
        findViewById<View>(android.R.id.content)?.let { ViewCompat.requestApplyInsets(it) }
            ?: ViewCompat.requestApplyInsets(window.decorView)
    }

    override fun onStop() {
        N3k0PlatformBridge.emitAppLifecycle(true)
        super.onStop()
    }

    override fun onDestroy() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            overlayBackCallback?.let { cb ->
                runCatching { onBackInvokedDispatcher.unregisterOnBackInvokedCallback(cb) }
            }
            overlayBackCallback = null
        }
        unregisterDeviceAndThermalMonitors()
        N3k0PlatformBridge.detachActivity(this)
        // Preserve active UID 2000 bridge + Foreground Service across configuration changes
        // and OS background Activity reclamation (`!isFinishing`) so live Discord calls survive,
        // but never preserve when idle or running Standalone Tier 0!
        val preserveBridge = shouldPreserveBridgeOnDestroy(
            isChangingConfigurations = isChangingConfigurations,
            isFinishing = isFinishing,
            lastLiveState = N3k0PlatformBridge.lastLiveState,
            bridgeConnected = com.n3k0.voicechanger.adb.AdbBridgeManager.isBridgeConnected(),
            hasActiveBridge = com.n3k0.voicechanger.adb.AdbBridgeManager.hasActiveBridge(),
            liveIsBridge = N3k0PlatformBridge.lastLiveIsBridge
        )
        N3k0PlatformBridge.markRecreatingOnExit(isChangingConfigurations)
        N3k0PlatformBridge.markPreservingBridgeOnExit(preserveBridge)
        if (preserveBridge) {
            N3k0PlatformBridge.markRustNotReady()
        } else {
            N3k0PlatformBridge.onActivityDestroyed()
        }
        super.onDestroy()
    }

    override fun dispatchKeyEvent(event: KeyEvent): Boolean {
        if (event.keyCode == KeyEvent.KEYCODE_BACK) {
            if (event.action == KeyEvent.ACTION_UP && !event.isCanceled) {
                onBackPressedDispatcher.onBackPressed()
            }
            return true
        }
        return super.dispatchKeyEvent(event)
    }

    fun requestMicPermission() {
        runOnUiThread {
            val perms = mutableListOf(Manifest.permission.RECORD_AUDIO)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                perms.add(Manifest.permission.POST_NOTIFICATIONS)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                perms.add(Manifest.permission.BLUETOOTH_CONNECT)
            }
            micPermissionLauncher.launch(perms.toTypedArray())
        }
    }

    fun setSystemBarAppearance(lightBars: Boolean) {
        runOnUiThread {
            val ctrl = WindowCompat.getInsetsController(window, window.decorView)
            ctrl.isAppearanceLightStatusBars = lightBars
            ctrl.isAppearanceLightNavigationBars = lightBars
        }
    }

    fun requestPhoneStatePermissionIfNeeded() {
        if (ContextCompat.checkSelfPermission(this, Manifest.permission.READ_PHONE_STATE)
            != PackageManager.PERMISSION_GRANTED
        ) {
            runOnUiThread {
                phonePermissionLauncher.launch(Manifest.permission.READ_PHONE_STATE)
            }
        }
    }

    fun launchFilePicker(kind: String) {
        runOnUiThread {
            pendingPickKind = kind
            val mimeTypes = when (kind) {
                "offline_audio" -> arrayOf("audio/*", "application/ogg")
                "profile_import" -> arrayOf("application/json", "application/octet-stream", "*/*")
                else -> arrayOf("*/*")
            }
            runCatching { filePickerLauncher.launch(mimeTypes) }
                .onFailure {
                    pendingPickKind = ""
                    N3k0PlatformBridge.emitToast("err", "File picker unavailable: ${it.message}")
                }
        }
    }

    private fun requestStartupPermissions() {
        val missing = mutableListOf<String>()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.POST_NOTIFICATIONS)
            != PackageManager.PERMISSION_GRANTED
        ) {
            missing.add(Manifest.permission.POST_NOTIFICATIONS)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S &&
            ContextCompat.checkSelfPermission(this, Manifest.permission.BLUETOOTH_CONNECT)
            != PackageManager.PERMISSION_GRANTED
        ) {
            missing.add(Manifest.permission.BLUETOOTH_CONNECT)
        }
        if (missing.isNotEmpty()) {
            startupPermissionLauncher.launch(missing.toTypedArray())
        }
    }

    private fun setupInsetsListener() {
        // Attach to android.R.id.content rather than window.decorView because Slint 1.19's
        // SlintAndroidJavaHelper installs its own OnApplyWindowInsetsListener on decorView
        // (returning insets unconsumed), which would overwrite our IME & rotation listener!
        val target: View = findViewById(android.R.id.content) ?: window.decorView
        ViewCompat.setOnApplyWindowInsetsListener(target) { _, insets ->
            val sys = insets.getInsets(
                WindowInsetsCompat.Type.systemBars() or WindowInsetsCompat.Type.displayCutout()
            )
            var topPx = sys.top
            var botPx = sys.bottom
            var leftPx = sys.left
            var rightPx = sys.right
            // On Android 11+, merge getInsetsIgnoringVisibility() so transient/immersive frames
            // never collapse punch-hole cutout or gesture nav insets to 0.
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                runCatching {
                    val wmIns = windowManager.currentWindowMetrics.windowInsets.getInsetsIgnoringVisibility(
                        android.view.WindowInsets.Type.systemBars() or android.view.WindowInsets.Type.displayCutout()
                    )
                    topPx = maxOf(topPx, wmIns.top)
                    botPx = maxOf(botPx, wmIns.bottom)
                    leftPx = maxOf(leftPx, wmIns.left)
                    rightPx = maxOf(rightPx, wmIns.right)
                }
            }
            val ime = insets.getInsets(WindowInsetsCompat.Type.ime())
            val density = resources.displayMetrics.density.coerceAtLeast(1f)
            // On Android 10 (< API 30), windowSoftInputMode=adjustResize already shrinks the root
            // view height when IME opens; emitting ime.bottom would double-pad modals and bottom fields.
            @Suppress("DEPRECATION")
            val adjustResize = (window.attributes.softInputMode and
                android.view.WindowManager.LayoutParams.SOFT_INPUT_MASK_ADJUST) ==
                android.view.WindowManager.LayoutParams.SOFT_INPUT_ADJUST_RESIZE
            val imeDp = if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R && adjustResize) {
                0f
            } else {
                ime.bottom / density
            }
            N3k0PlatformBridge.emitSafeInsets(
                topPx / density,
                botPx / density,
                leftPx / density,
                rightPx / density,
                imeDp
            )
            insets
        }
        ViewCompat.requestApplyInsets(target)
    }

    private fun setupBackInterceptor() {
        val handleBack = {
            if (!N3k0PlatformBridge.emitBackPressed()) {
                moveTaskToBack(true)
            }
        }
        onBackPressedDispatcher.addCallback(this, object : OnBackPressedCallback(true) {
            override fun handleOnBackPressed() {
                handleBack()
            }
        })
        // On Android 13-16 (Samsung S25 Ultra, targetSdk 35), Slint 1.19 registers its own
        // OnBackInvokedCallback at PRIORITY_DEFAULT which finishes the Activity and kills live
        // Discord audio. Registering at PRIORITY_OVERLAY outranks Slint's callback reliably.
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            val cb = OnBackInvokedCallback { handleBack() }
            overlayBackCallback = cb
            onBackInvokedDispatcher.registerOnBackInvokedCallback(
                OnBackInvokedDispatcher.PRIORITY_OVERLAY,
                cb
            )
        }
    }

    private fun registerDeviceAndThermalMonitors() {
        audioManager = getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        val mainHandler = Handler(Looper.getMainLooper())
        audioManager?.registerAudioDeviceCallback(audioDeviceCallback, mainHandler)

        // Monitor standalone capture silenced state (Android 10+ concurrent mic policy)
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            val recCb = object : AudioManager.AudioRecordingCallback() {
                override fun onRecordingConfigChanged(configs: MutableList<AudioRecordingConfiguration>?) {
                    val silenced = configs?.any { it.isClientSilenced } == true
                    N3k0PlatformBridge.emitCaptureSilenced(silenced)
                }
            }
            recordingCallback = recCb
            runCatching { audioManager?.registerAudioRecordingCallback(recCb, mainHandler) }
        }

        // Immediately mute speaker monitor if wired/Bluetooth headphones are yanked mid-session
        val noisy = object : BroadcastReceiver() {
            override fun onReceive(context: Context?, intent: Intent?) {
                if (intent?.action == AudioManager.ACTION_AUDIO_BECOMING_NOISY) {
                    N3k0PlatformBridge.emitHeadphonesChanged(false)
                }
            }
        }
        noisyReceiver = noisy
        runCatching {
            val filter = IntentFilter(AudioManager.ACTION_AUDIO_BECOMING_NOISY)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                registerReceiver(noisy, filter, Context.RECEIVER_NOT_EXPORTED)
            } else {
                registerReceiver(noisy, filter)
            }
        }

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            powerManager = getSystemService(Context.POWER_SERVICE) as? PowerManager
            val mapThermal = { status: Int ->
                when {
                    status >= PowerManager.THERMAL_STATUS_SEVERE -> 2
                    status >= PowerManager.THERMAL_STATUS_MODERATE -> 1
                    else -> 0
                }
            }
            powerManager?.let { pm ->
                N3k0PlatformBridge.emitThermalLevel(mapThermal(pm.currentThermalStatus))
            }
            val listener = PowerManager.OnThermalStatusChangedListener { status ->
                N3k0PlatformBridge.emitThermalLevel(mapThermal(status))
            }
            thermalListener = listener
            runCatching { powerManager?.addThermalStatusListener(listener) }
        }
    }

    private fun unregisterDeviceAndThermalMonitors() {
        runCatching { audioManager?.unregisterAudioDeviceCallback(audioDeviceCallback) }
        recordingCallback?.let { cb ->
            runCatching { audioManager?.unregisterAudioRecordingCallback(cb) }
        }
        recordingCallback = null
        noisyReceiver?.let { r ->
            runCatching { unregisterReceiver(r) }
        }
        noisyReceiver = null
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            thermalListener?.let { l ->
                runCatching { powerManager?.removeThermalStatusListener(l) }
            }
        }
    }

    private fun extractBundledModels() {
        val modelsOut = File(filesDir, "assets/models")
        if (!modelsOut.exists()) modelsOut.mkdirs()
        val names = listOf("flashsr.onnx", "gtcrn_simple.onnx", "swiftf0.onnx")

        val lastUpdate = runCatching {
            packageManager.getPackageInfo(packageName, 0).lastUpdateTime
        }.getOrDefault(0L)
        val expectedStamp = "${BuildConfig.VERSION_CODE}:$lastUpdate"
        val stampFile = File(modelsOut, ".stamp")

        val allPresent = names.all { n ->
            val f = File(modelsOut, n)
            if (!f.isFile || f.length() <= 0L) return@all false
            val expectedLen = runCatching {
                assets.openFd("models/$n").use { it.length }
            }.getOrDefault(-1L)
            expectedLen <= 0L || f.length() == expectedLen
        }
        if (allPresent && stampFile.isFile && runCatching { stampFile.readText().trim() }.getOrNull() == expectedStamp) {
            return
        }

        var allOk = true
        for (name in names) {
            val dst = File(modelsOut, name)
            val tmp = File(modelsOut, "$name.tmp")
            val ok = runCatching {
                assets.open("models/$name").use { inp ->
                    FileOutputStream(tmp).use { out ->
                        inp.copyTo(out)
                        out.fd.sync()
                    }
                }
                if (tmp.length() <= 0L) {
                    tmp.delete()
                    return@runCatching false
                }
                if (!tmp.renameTo(dst)) {
                    tmp.copyTo(dst, overwrite = true)
                    tmp.delete()
                }
                true
            }.onFailure {
                Log.w(TAG, "Bundled model $name extraction skipped: ${it.message}")
                tmp.delete()
            }.getOrDefault(false)
            if (!ok) allOk = false
        }
        if (allOk) {
            runCatching {
                val stampTmp = File(modelsOut, ".stamp.tmp")
                FileOutputStream(stampTmp).use { out ->
                    out.write(expectedStamp.toByteArray(Charsets.UTF_8))
                    out.fd.sync()
                }
                if (!stampTmp.renameTo(stampFile)) {
                    stampTmp.copyTo(stampFile, overwrite = true)
                    stampTmp.delete()
                }
            }
        }
    }

    private fun copyUriToAppStorage(kind: String, uri: Uri): File? {
        val rawName = queryDisplayName(uri) ?: "imported_${System.currentTimeMillis()}"
        val cleaned = rawName.replace(Regex("[^A-Za-z0-9._-]"), "_").trimStart('.')
        // Preserve file extension when truncating long filenames so .onnx / .index / .wav never get chopped!
        val dot = cleaned.lastIndexOf('.')
        var safeName = if (dot > 0 && dot < cleaned.length - 1 && cleaned.length - dot <= 12) {
            val ext = cleaned.substring(dot)
            val base = cleaned.substring(0, dot).take((96 - ext.length).coerceAtLeast(8))
            base + ext
        } else {
            cleaned.take(96)
        }
        if (safeName.isEmpty() || safeName == "." || safeName == "..") {
            safeName = "file_${System.currentTimeMillis()}"
        }

        val isContentVec = (kind == "onnx") && isContentVecFilename(safeName)
        if (isContentVec) {
            // Canonicalize Chrome duplicate downloads like `vec-768-layer-12 (1).onnx` -> `vec-768-layer-12.onnx`
            safeName = "vec-768-layer-12.onnx"
        }

        val targetDir = when (kind) {
            "onnx", "index" -> {
                if (isContentVec) {
                    File(filesDir, "n3k0_data/models/rvc")
                } else {
                    File(filesDir, "n3k0_data/models/rvc/voices")
                }
            }
            "offline_audio" -> File(filesDir, "n3k0_data/recordings")
            else -> File(cacheDir, "imports")
        }
        if (!targetDir.exists()) targetDir.mkdirs()

        val canonicalDir = runCatching { targetDir.canonicalPath }.getOrNull() ?: return null
        val outFile = File(targetDir, safeName)
        val canonicalOut = runCatching { outFile.canonicalPath }.getOrNull() ?: return null
        if (!canonicalOut.startsWith(canonicalDir + File.separator)) {
            Log.w(TAG, "Rejected unsafe import path: $rawName")
            return null
        }

        val tmpFile = File(targetDir, ".import_${System.nanoTime()}.tmp")
        return runCatching {
            contentResolver.openInputStream(uri)?.use { inp ->
                FileOutputStream(tmpFile).use { out ->
                    val buf = ByteArray(64 * 1024)
                    var total = 0L
                    val maxBytes = 512L * 1024L * 1024L // 512 MiB safety cap (fits 378 MB ContentVec ONNX)
                    while (true) {
                        val n = inp.read(buf)
                        if (n <= 0) break
                        total += n
                        if (total > maxBytes) {
                            throw IllegalStateException("File exceeds 512 MiB safety cap")
                        }
                        out.write(buf, 0, n)
                    }
                    out.fd.sync()
                }
            } ?: run {
                tmpFile.delete()
                return null
            }
            if (!tmpFile.renameTo(outFile)) {
                tmpFile.copyTo(outFile, overwrite = true)
                tmpFile.delete()
            }
            outFile
        }.onFailure {
            Log.e(TAG, "copyUriToAppStorage failed: ${it.message}", it)
            tmpFile.delete()
        }.getOrNull()
    }

    private fun queryDisplayName(uri: Uri): String? {
        return runCatching {
            contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0) else null
            }
        }.getOrNull()
    }

    companion object {
        private const val TAG = "N3k0MainActivity"
        private const val KEY_PENDING_PICK_KIND = "n3k0_pending_pick_kind"

        /** Parity with `rust/src/domain/rvc.rs::is_contentvec_filename`. */
        internal fun isContentVecFilename(name: String): Boolean {
            val low = name.lowercase()
            return low.endsWith(".onnx") && (
                low.contains("contentvec") ||
                    low.contains("vec-768") ||
                    low.contains("vec_768") ||
                    low.contains("hubert_base") ||
                    low.contains("hubert-base")
                )
        }

        @JvmStatic
        internal fun shouldPreserveBridgeOnDestroy(
            isChangingConfigurations: Boolean,
            isFinishing: Boolean,
            lastLiveState: Boolean,
            bridgeConnected: Boolean,
            hasActiveBridge: Boolean = bridgeConnected,
            liveIsBridge: Boolean = true
        ): Boolean {
            if (!lastLiveState || !liveIsBridge) return false
            if (isChangingConfigurations || !isFinishing) return bridgeConnected || hasActiveBridge
            return false
        }
    }
}
