// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.Manifest
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.content.ServiceConnection
import android.content.SharedPreferences
import android.content.pm.PackageManager
import android.os.Binder
import android.os.Build
import android.os.IBinder
import android.os.ParcelFileDescriptor
import android.os.PowerManager
import android.os.Process
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.RemoteInput
import androidx.core.content.ContextCompat
import com.n3k0.voicechanger.BuildConfig
import com.n3k0.voicechanger.N3k0PlatformBridge
import com.n3k0.voicechanger.R
import com.n3k0.voicechanger.bridge.BridgeMain
import com.n3k0.voicechanger.bridge.IN3k0AudioBridge
import com.n3k0.voicechanger.bridge.N3k0AudioBridgeService
import org.json.JSONArray
import org.json.JSONObject
import rikka.shizuku.Shizuku
import java.io.File
import java.security.MessageDigest
import java.security.SecureRandom
import java.util.concurrent.CountDownLatch
import java.util.concurrent.Executors
import java.util.concurrent.TimeUnit

/**
 * Unified "Best of Both" Virtual Mic Routing Coordinator:
 *  - Tier 2 (External Shizuku): Auto-detects running Shizuku (`Shizuku.pingBinder()`) and
 *    binds `N3k0AudioBridgeService` via `Shizuku.bindUserService()` in 1 tap.
 *  - Tier 1 (Built-in Wireless Debugging): Zero external apps, zero PC — uses `AdbMdnsDiscovery`
 *    + `AdbPairingClient` (TLS 1.3 + SPAKE2 + inline `RemoteInput` notification) + `AdbClient`
 *    to spawn the exact same `N3k0AudioBridgeService` (`UID 2000`) via `app_process` and self-grant
 *    `WRITE_SECURE_SETTINGS` for zero-tap Wi-Fi auto-reconnect after reboot.
 *  - Tier 0 (Standalone): Clean local `AAudio` monitoring fallback requiring zero permissions beyond mic.
 */
object AdbBridgeManager {
    private const val TAG = "AdbBridgeManager"
    private const val PREFS_NAME = "n3k0_routing_prefs"
    private const val KEY_PAIRED = "wireless_paired"
    private const val KEY_BOOT_AUTO = "boot_auto_start"
    private const val KEY_ALL_APPS = "all_apps_mode"
    private const val KEY_TARGET_PKGS = "target_pkgs"
    private const val KEY_ORB_ENABLED = "floating_orb"
    private const val KEY_CALL_ENABLED = "call_mode_enabled"
    private const val PAIR_CHANNEL_ID = "n3k0_wireless_pair"
    private const val PAIR_NOTIF_ID = 4102
    private const val SHIZUKU_REQ_CODE = 7401
    // Linux TASK_COMM_LEN - 1 == 15 chars max so `toybox pkill -x` matches /proc/<pid>/comm cleanly!
    private const val BRIDGE_PROC_NICE_NAME = "n3k0_vbridge"
    private const val HANDOFF_TTL_MS = 10_000L
    private const val DISCOVERY_AUTO_STOP_MS = 300_000L

    private data class KnownApp(val pkg: String, val label: String, val defaultSelected: Boolean)

    private val KNOWN_APPS = listOf(
        KnownApp("com.discord", "Discord", true),
        KnownApp("com.whatsapp", "WhatsApp", true),
        KnownApp("org.telegram.messenger", "Telegram", true),
        KnownApp("org.thoughtcrime.securesms", "Signal", false),
        KnownApp("com.facebook.orca", "Messenger", false),
        KnownApp("us.zoom.videomeetings", "Zoom", false),
        KnownApp("com.microsoft.teams", "Microsoft Teams", false),
        KnownApp("com.Slack", "Slack", false),
        KnownApp("com.instagram.android", "Instagram", false),
        KnownApp("com.snapchat.android", "Snapchat", false),
        KnownApp("com.vrchat.mobile", "VRChat", true),
        KnownApp("com.roblox.client", "Roblox", false),
        KnownApp("com.tencent.ig", "PUBG Mobile", false),
        KnownApp("com.activision.callofduty.shooter", "Call of Duty Mobile", false),
        KnownApp("com.miHoYo.GenshinImpact", "Genshin Impact", false)
    )

    private val executor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "n3k0-bridge-mgr").apply { isDaemon = true }
    }
    private val probeExecutor = Executors.newSingleThreadExecutor { r ->
        Thread(r, "n3k0-bridge-probe").apply { isDaemon = true }
    }
    private val probeQueued = java.util.concurrent.atomic.AtomicBoolean(false)
    private data class CachedLauncherApp(val pkg: String, val label: String)
    @Volatile
    private var cachedLauncherApps: List<CachedLauncherApp> = emptyList()
    @Volatile
    private var cachedLauncherAppsAtMs: Long = 0L

    /** Process-scoped live Binder token passed to the UID 2000 bridge for `linkToDeath` crash cleanup. */
    val clientDeathToken: IBinder = Binder()

    @Volatile
    private var appCtx: Context? = null
    @Volatile
    private var prefs: SharedPreferences? = null
    @Volatile
    private var keyStore: AdbKeyStore? = null

    @Volatile
    private var activeBridge: IN3k0AudioBridge? = null
    @Volatile
    private var activeBridgeDeath: Pair<IBinder, IBinder.DeathRecipient>? = null
    @Volatile
    private var activeTier: Int = 0 // 0=Standalone, 1=Built-in Wireless, 2=Shizuku
    @Volatile
    private var activeShmPfd: ParcelFileDescriptor? = null
    private var activeBridgeEpoch: Int = 0
    private val adbWifiToggledByUs = java.util.concurrent.atomic.AtomicBoolean(false)
    private val wirelessSpawning = java.util.concurrent.atomic.AtomicBoolean(false)
    private val pairingInProgress = java.util.concurrent.atomic.AtomicBoolean(false)
    private val discoveryLock = Any()
    private val discoveryHandler = android.os.Handler(android.os.Looper.getMainLooper())
    private val discoveryTimeoutRunnable = Runnable {
        Log.i(TAG, "Auto-stopping idle Wireless Debugging mDNS discovery after 5 min")
        stopDiscoveries()
    }

    @Volatile
    private var pairingDiscovery: AdbMdnsDiscovery? = null
    @Volatile
    private var connectDiscovery: AdbMdnsDiscovery? = null
    @Volatile
    private var discoveredPairingEndpoint: Pair<String, Int>? = null
    @Volatile
    private var discoveredConnectEndpoint: Pair<String, Int>? = null

    // All three handoff fields are guarded by synchronized(this)
    private var pendingHandoffToken: String? = null
    private var pendingHandoffLatch: CountDownLatch? = null
    private var pendingHandoffExpiryMs: Long = 0L

    @Volatile
    private var wizardStep: Int = 0
    @Volatile
    private var wizardStatus: String = "Ready to pair over local Wireless Debugging (no PC required)"

    @Volatile
    private var callHalProbed: Boolean = false
    @Volatile
    private var callHalSupported: Boolean = false
    @Volatile
    private var callHalSummary: String = "Run hardware probe to test this phone's cellular Audio HAL"

    @Volatile
    private var shizukuListenersRegistered: Boolean = false

    private val shizukuUserServiceArgs: Shizuku.UserServiceArgs by lazy {
        val ctx = requireNotNull(appCtx)
        Shizuku.UserServiceArgs(ComponentName(ctx.packageName, N3k0AudioBridgeService::class.java.name))
            .daemon(false)
            .processNameSuffix("n3k0_bridge")
            .debuggable(BuildConfig.DEBUG)
            .version(BuildConfig.VERSION_CODE)
    }

    private val shizukuConn = object : ServiceConnection {
        override fun onServiceConnected(name: ComponentName?, service: IBinder?) {
            val binder = service ?: return
            executor.execute {
                val bridge = IN3k0AudioBridge.Stub.asInterface(binder) ?: return@execute
                stopDiscoveries()
                runCatching { bridge.registerClient(clientDeathToken) }
                installActiveBridge(bridge, tier = 2)
                wizardStep = 3
                wizardStatus = "Connected to Shizuku Virtual Mic Bridge!"
                probeAndEmitState()
            }
        }

        override fun onServiceDisconnected(name: ComponentName?) {
            executor.execute {
                if (activeTier == 2) {
                    clearActiveBridge("Shizuku bridge disconnected")
                }
            }
        }
    }

    @Synchronized
    fun init(ctx: Context) {
        if (appCtx != null) return
        appCtx = ctx.applicationContext
        prefs = ctx.applicationContext.getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)
        keyStore = AdbKeyStore(ctx.applicationContext)
        registerShizukuListeners()
    }

    private fun registerShizukuListeners() {
        if (shizukuListenersRegistered) return
        shizukuListenersRegistered = true
        runCatching {
            Shizuku.addBinderReceivedListenerSticky {
                probeAndEmitState()
            }
            Shizuku.addBinderDeadListener {
                if (activeTier == 2) {
                    clearActiveBridge("Shizuku service stopped")
                } else {
                    probeAndEmitState()
                }
            }
            Shizuku.addRequestPermissionResultListener { requestCode, grantResult ->
                if (requestCode == SHIZUKU_REQ_CODE && grantResult == PackageManager.PERMISSION_GRANTED) {
                    bindShizukuService()
                } else {
                    probeAndEmitState()
                }
            }
        }
    }

    fun hasActiveBridge(): Boolean = activeBridge != null

    fun isBridgeConnected(): Boolean {
        val b = activeBridge ?: return false
        return runCatching { b.ping() == 1 }.getOrDefault(false)
    }

    fun isFloatingOrbPrefEnabled(): Boolean =
        prefs?.getBoolean(KEY_ORB_ENABLED, false) == true

    fun isWirelessPaired(): Boolean = prefs?.getBoolean(KEY_PAIRED, false) == true

    fun canAutoReconnectSilently(): Boolean {
        val ctx = appCtx ?: return false
        return isWirelessPaired() && hasWriteSecureSettings() && isWifiConnected(ctx)
    }

    fun shouldAutoStartOnBoot(): Boolean {
        val p = prefs ?: return false
        return p.getBoolean(KEY_BOOT_AUTO, true) &&
            p.getBoolean(KEY_PAIRED, false) &&
            hasWriteSecureSettings()
    }

    fun withBridge(block: (IN3k0AudioBridge) -> Unit) {
        val b = activeBridge ?: return
        runCatching { block(b) }.onFailure {
            Log.w(TAG, "Bridge IPC call failed: ${it.message}")
        }
    }

    /**
     * Returns a freshly duplicated, caller-owned shared-memory FD (`detachFd`) for Rust's
     * `SharedMemTelemetryReader::map_fd`, eliminating cross-thread close/reuse races!
     */
    @Synchronized
    fun bridgeDupShmFd(): Int {
        val pfd = activeShmPfd ?: return -1
        return runCatching { pfd.dup().detachFd() }.getOrDefault(-1)
    }

    fun probeAndEmitState() {
        if (!probeQueued.compareAndSet(false, true)) return
        probeExecutor.execute {
            probeQueued.set(false)
            probeAndEmitStateSync()
        }
    }

    private fun probeAndEmitStateSync() {
        val ctx = appCtx ?: return
        val p = prefs ?: return

        val shizukuInstalled = isPackageInstalled(ctx, "moe.shizuku.privileged.api")
        val shizukuRunning = runCatching { Shizuku.pingBinder() }.getOrDefault(false)
        val shizukuAuth = shizukuRunning && runCatching {
            Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED
        }.getOrDefault(false)

        val paired = p.getBoolean(KEY_PAIRED, false)
        val writeSecure = hasWriteSecureSettings()
        val connected = isBridgeConnected()
        val detectedTier = when {
            connected -> activeTier
            shizukuRunning -> 2
            paired -> 1
            else -> 0
        }

        val allApps = p.getBoolean(KEY_ALL_APPS, false)
        val selectedPkgs = getSelectedTargetPackages()
        val targetSummary = buildTargetSummary(selectedPkgs)
        val overlayOk = Settings.canDrawOverlays(ctx)
        val pm = ctx.getSystemService(Context.POWER_SERVICE) as? PowerManager
        val batteryOk = pm?.isIgnoringBatteryOptimizations(ctx.packageName) ?: false

        // Emit monotonic epoch (not raw POSIX fd number) so same-tier bridge hot-swaps never collide!
        val shmFd = synchronized(this) { if (activeShmPfd != null) activeBridgeEpoch else -1 }

        N3k0PlatformBridge.emitRoutingState(
            detectedTier = detectedTier,
            shizukuInstalled = shizukuInstalled,
            shizukuRunning = shizukuRunning,
            shizukuAuthorized = shizukuAuth,
            wirelessPaired = paired,
            writeSecureGranted = writeSecure,
            bridgeConnected = connected,
            shmFd = shmFd,
            bootAutoStart = p.getBoolean(KEY_BOOT_AUTO, true),
            allAppsMode = allApps,
            targetAppsSummary = targetSummary,
            wizardStep = wizardStep,
            wizardStatus = wizardStatus,
            oemHint = detectOemHint(),
            floatingOrbEnabled = com.n3k0.voicechanger.FloatingOrbService.isRunning() && overlayOk,
            overlayGranted = overlayOk,
            batteryUnrestricted = batteryOk,
            callHalProbed = callHalProbed,
            callHalSupported = callHalSupported,
            callHalSummary = callHalSummary,
            callModeEnabled = p.getBoolean(KEY_CALL_ENABLED, false) && callHalSupported,
            pairingBusy = pairingInProgress.get()
        )
        emitTargetAppsList(ctx, selectedPkgs)
    }

    // -------------------------------------------------------------------------
    // Tier 2: External Shizuku 1-Tap Attach
    // -------------------------------------------------------------------------

    fun attachShizuku() {
        runCatching {
            if (!Shizuku.pingBinder()) {
                N3k0PlatformBridge.emitToast("warn", "Shizuku is not running — start Shizuku or use Built-in Wireless Setup")
                return
            }
            if (Shizuku.checkSelfPermission() != PackageManager.PERMISSION_GRANTED) {
                Shizuku.requestPermission(SHIZUKU_REQ_CODE)
            } else {
                bindShizukuService()
            }
        }.onFailure {
            N3k0PlatformBridge.emitToast("err", "Shizuku error: ${it.message}")
        }
    }

    private fun bindShizukuService() {
        runCatching {
            Shizuku.bindUserService(shizukuUserServiceArgs, shizukuConn)
            wizardStep = 2
            wizardStatus = "Binding Shizuku UID 2000 Virtual Mic service…"
            probeAndEmitState()
        }.onFailure {
            Log.e(TAG, "Shizuku.bindUserService failed: ${it.message}", it)
            N3k0PlatformBridge.emitToast("err", "Shizuku bind failed: ${it.message}")
        }
    }

    // -------------------------------------------------------------------------
    // Tier 1: Built-in Zero-PC Wireless Debugging Pairing & Spawning
    // -------------------------------------------------------------------------

    fun resetPairing() {
        val p = prefs ?: return
        stopDiscoveries()
        p.edit().putBoolean(KEY_PAIRED, false).apply()
        wizardStep = 1
        wizardStatus = "Cleared saved pairing state — open Wireless Debugging → Pair device with pairing code."
        startPairingDiscovery()
    }

    fun startPairingDiscovery() {
        val ctx = appCtx ?: return
        stopDiscoveries()
        wizardStep = 1
        val devEnabled = runCatching {
            Settings.Global.getInt(ctx.contentResolver, Settings.Global.DEVELOPMENT_SETTINGS_ENABLED, 0) == 1
        }.getOrDefault(true)
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
        val notifsOk = nm?.areNotificationsEnabled() ?: true
        wizardStatus = when {
            !isWifiConnected(ctx) ->
                "Connect to Wi-Fi first — Android Wireless Debugging requires an active Wi-Fi connection."
            !devEnabled ->
                "Enable Developer Options (tap Build Number 7× in About Phone), then turn on Wireless Debugging."
            !notifsOk ->
                "Tip: Enable notifications for N3K0 to reply with the 6-digit code inline from Settings, or paste it below."
            else ->
                "Searching for local Wireless Debugging pairing service…"
        }
        probeAndEmitState()

        synchronized(discoveryLock) {
            pairingDiscovery = AdbMdnsDiscovery(
                ctx,
                AdbMdnsDiscovery.TYPE_PAIRING,
                onEndpointFound = { host, port ->
                    if (pairingInProgress.get()) return@AdbMdnsDiscovery
                    val ep = host to port
                    val changed = synchronized(discoveryLock) {
                        val same = (discoveredPairingEndpoint == ep)
                        discoveredPairingEndpoint = ep
                        !same
                    }
                    if (!changed) return@AdbMdnsDiscovery
                    wizardStep = 2
                    wizardStatus = "Pairing port $port found! Enter the 6-digit code in the notification or below."
                    showPairingNotification()
                    probeAndEmitState()
                },
                onServiceLostCallback = {
                    synchronized(discoveryLock) { discoveredPairingEndpoint = null }
                }
            ).also { it.start() }

            connectDiscovery = AdbMdnsDiscovery(
                ctx,
                AdbMdnsDiscovery.TYPE_CONNECT,
                onEndpointFound = { host, port ->
                    discoveredConnectEndpoint = host to port
                },
                onServiceLostCallback = {
                    discoveredConnectEndpoint = null
                }
            ).also { it.start() }

            discoveryHandler.removeCallbacks(discoveryTimeoutRunnable)
            discoveryHandler.postDelayed(discoveryTimeoutRunnable, DISCOVERY_AUTO_STOP_MS)
        }
    }

    fun showPairingNotification(errorHint: String? = null) {
        val ctx = appCtx ?: return
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (nm.getNotificationChannel(PAIR_CHANNEL_ID) == null) {
            val ch = NotificationChannel(
                PAIR_CHANNEL_ID,
                "N3K0 Wireless Pairing",
                NotificationManager.IMPORTANCE_HIGH
            ).apply {
                description = "Enter the 6-digit Wireless Debugging pairing code directly from Settings"
            }
            nm.createNotificationChannel(ch)
        }

        val remoteInput = RemoteInput.Builder(PairingReplyReceiver.KEY_PAIRING_CODE)
            .setLabel("Enter 6-digit pairing code")
            .build()
        val replyIntent = Intent(ctx, PairingReplyReceiver::class.java)
        val replyFlags = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE
        } else {
            PendingIntent.FLAG_UPDATE_CURRENT
        }
        val replyPi = PendingIntent.getBroadcast(ctx, 4102, replyIntent, replyFlags)
        val action = NotificationCompat.Action.Builder(
            R.drawable.ic_tile_prism,
            if (errorHint != null) "Retry 6-Digit Code" else "Enter 6-Digit Code",
            replyPi
        ).addRemoteInput(remoteInput).build()

        val body = errorHint
            ?: discoveredPairingEndpoint?.let { "Pairing port ${it.second} detected — tap Enter 6-Digit Code" }
            ?: "Open Wireless Debugging → Pair device with pairing code, then reply here"

        val notif = NotificationCompat.Builder(ctx, PAIR_CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_tile_prism)
            .setContentTitle(if (errorHint != null) "Pairing Failed — Tap to Retry" else "N3K0 Virtual Mic Pairing Ready")
            .setContentText(body)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setAutoCancel(false)
            .addAction(action)
            .build()

        runCatching { nm.notify(PAIR_NOTIF_ID, notif) }
    }

    private fun dismissPairingNotification() {
        val ctx = appCtx ?: return
        val nm = ctx.getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        nm.cancel(PAIR_NOTIF_ID)
    }

    fun submitPairingCode(code: String, onDone: (() -> Unit)? = null) {
        val ks = keyStore ?: run {
            onDone?.invoke()
            return
        }
        val cleanCode = code.filter { it.isDigit() }
        if (cleanCode.length != 6) {
            wizardStep = 4
            wizardStatus = "Enter the exact 6-digit pairing code shown in Wireless Debugging."
            probeAndEmitState()
            onDone?.invoke()
            return
        }
        if (!pairingInProgress.compareAndSet(false, true)) {
            onDone?.invoke()
            return
        }
        probeAndEmitState()
        executor.execute {
            try {
                var endpoint = synchronized(discoveryLock) { discoveredPairingEndpoint }
                if (endpoint == null) {
                    val ctx = appCtx
                    if (ctx != null) {
                        val latch = CountDownLatch(1)
                        val tempPair = AdbMdnsDiscovery(ctx, AdbMdnsDiscovery.TYPE_PAIRING, { host, port ->
                            val found = host to port
                            endpoint = found
                            synchronized(discoveryLock) { discoveredPairingEndpoint = found }
                            latch.countDown()
                        })
                        try {
                            tempPair.start()
                            latch.await(3, TimeUnit.SECONDS)
                        } finally {
                            tempPair.stop()
                        }
                    }
                }
                if (endpoint == null) {
                    wizardStep = 4
                    wizardStatus = "Pairing service not found yet — open Wireless Debugging → Pair device with pairing code first."
                    showPairingNotification("Pairing service not found — open Pair with pairing code first")
                    probeAndEmitState()
                    return@execute
                }

                wizardStep = 2
                wizardStatus = "Authenticating with local Wireless Debugging (TLS 1.3 + SPAKE2)…"
                probeAndEmitState()

                val ep = endpoint!!
                val client = AdbPairingClient(ks)
                when (val res = client.pair(ep.first, ep.second, cleanCode)) {
                    is AdbPairingClient.PairingResult.Failure -> {
                        wizardStep = 4
                        wizardStatus = "Pairing failed: ${res.reason}"
                        // Re-post notification to clear Android's RemoteInput spinner and show retry!
                        showPairingNotification(res.reason)
                        probeAndEmitState()
                    }
                    is AdbPairingClient.PairingResult.Success -> {
                        prefs?.edit()?.putBoolean(KEY_PAIRED, true)?.apply()
                        synchronized(discoveryLock) {
                            pairingDiscovery?.stop()
                            pairingDiscovery = null
                            discoveredPairingEndpoint = null
                        }
                        dismissPairingNotification()
                        wizardStep = 2
                        wizardStatus = "Paired! Starting UID 2000 Virtual Mic Bridge & enabling Boot Auto-Start…"
                        probeAndEmitState()
                        spawnWirelessBridgeLocked(allowToggleWifiAdb = false)
                    }
                }
            } finally {
                pairingInProgress.set(false)
                probeAndEmitState()
                onDone?.invoke()
            }
        }
    }

    fun reconnectBridge() {
        executor.execute {
            reconnectBridgeInternal()
        }
    }

    /** Synchronous reconnect entry point for `BootBridgeJobService`. */
    fun reconnectBridgeBlocking() {
        val latch = CountDownLatch(1)
        executor.execute {
            try {
                reconnectBridgeInternal()
            } finally {
                latch.countDown()
            }
        }
        runCatching { latch.await(55, TimeUnit.SECONDS) }
    }

    internal fun tryRestoreFlag(
        flag: java.util.concurrent.atomic.AtomicBoolean,
        writeAction: () -> Boolean
    ): Boolean {
        if (!flag.get()) return false
        val ok = runCatching { writeAction() }.getOrDefault(false)
        if (ok) {
            flag.set(false)
        }
        return ok
    }

    fun isWirelessSpawning(): Boolean = wirelessSpawning.get()

    /** Synchronously restores `adb_wifi_enabled = 0` if toggled by us (clears flag only on write success). */
    fun restoreAdbWifiIfToggled() {
        val ctx = appCtx ?: return
        val restored = tryRestoreFlag(adbWifiToggledByUs) {
            Settings.Global.putInt(ctx.contentResolver, "adb_wifi_enabled", 0)
        }
        if (restored) {
            discoveredConnectEndpoint = null
        }
    }

    private fun reconnectBridgeInternal() {
        if (isBridgeConnected()) {
            probeAndEmitState()
            return
        }
        // Prefer external Shizuku if running and authorized
        val shizukuAuth = runCatching {
            Shizuku.pingBinder() && Shizuku.checkSelfPermission() == PackageManager.PERMISSION_GRANTED
        }.getOrDefault(false)
        if (shizukuAuth) {
            bindShizukuService()
            return
        }
        spawnWirelessBridgeLocked(allowToggleWifiAdb = hasWriteSecureSettings())
    }

    private fun spawnWirelessBridgeLocked(allowToggleWifiAdb: Boolean) {
        val ctx = appCtx ?: return
        val ks = keyStore ?: return
        var bridgeStartedOk = false
        wirelessSpawning.set(true)

        try {
            if (allowToggleWifiAdb) {
                if (!isWifiConnected(ctx)) {
                    wizardStep = 4
                    wizardStatus = "Connect to Wi-Fi to auto-reconnect the Wireless Virtual Mic Bridge."
                    probeAndEmitState()
                    return
                }
                val cur = Settings.Global.getInt(ctx.contentResolver, "adb_wifi_enabled", 0)
                if (cur == 0) {
                    // Android assigns a fresh random port whenever adb_wifi_enabled transitions 0 -> 1
                    discoveredConnectEndpoint = null
                    Settings.Global.putInt(ctx.contentResolver, "adb_wifi_enabled", 1)
                    adbWifiToggledByUs.set(true)
                }
            }

            // Snapshot current connect endpoint under discoveryLock and avoid NsdManager collision
            var ep: Pair<String, Int>? = synchronized(discoveryLock) { discoveredConnectEndpoint }
            if (ep == null) {
                synchronized(discoveryLock) {
                    connectDiscovery?.stop()
                    connectDiscovery = null
                }
                val connectLatch = CountDownLatch(1)
                val tempDisc = AdbMdnsDiscovery(ctx, AdbMdnsDiscovery.TYPE_CONNECT, { host, port ->
                    val found = host to port
                    ep = found
                    synchronized(discoveryLock) { discoveredConnectEndpoint = found }
                    connectLatch.countDown()
                })
                try {
                    tempDisc.start()
                    connectLatch.await(6, TimeUnit.SECONDS)
                } finally {
                    tempDisc.stop()
                }
            }

            if (ep == null) {
                wizardStep = 4
                wizardStatus = "Enable Wireless Debugging briefly (or connect to Wi-Fi) to start the bridge."
                probeAndEmitState()
                return
            }
            val targetEp = ep!!

            var adb = AdbClient(ks)
            if (!adb.connectTls(targetEp.first, targetEp.second)) {
                adb.close()
                // Clear stale port cache and retry ONCE with a fresh mDNS discovery in case Wireless Debugging rotated ports!
                synchronized(discoveryLock) { discoveredConnectEndpoint = null }
                var freshEp: Pair<String, Int>? = null
                val retryLatch = CountDownLatch(1)
                val retryDisc = AdbMdnsDiscovery(ctx, AdbMdnsDiscovery.TYPE_CONNECT, { host, port ->
                    freshEp = host to port
                    synchronized(discoveryLock) { discoveredConnectEndpoint = host to port }
                    retryLatch.countDown()
                })
                try {
                    retryDisc.start()
                    retryLatch.await(4, TimeUnit.SECONDS)
                } finally {
                    retryDisc.stop()
                }
                val retryTarget = freshEp
                adb = AdbClient(ks)
                if (retryTarget == null || !adb.connectTls(retryTarget.first, retryTarget.second)) {
                    adb.close()
                    synchronized(discoveryLock) { discoveredConnectEndpoint = null }
                    wizardStep = 4
                    wizardStatus = "Could not connect to local Wireless Debugging (port ${targetEp.second}). Tap Re-pair if the key was revoked."
                    probeAndEmitState()
                    return
                }
            }

            try {
                // 1. Self-grant WRITE_SECURE_SETTINGS once for zero-tap post-reboot auto-start!
                if (!hasWriteSecureSettings()) {
                    adb.execShell("pm grant ${ctx.packageName} android.permission.WRITE_SECURE_SETTINGS")
                }

                // 2. Cleanly stop any prior orphan instance in a SEPARATE shell invocation
                //    (using `--nice-name=n3k0_audio_bridge` + `pkill -x` so we NEVER kill our own `sh -c`!)
                runCatching {
                    adb.execShell("pkill -x $BRIDGE_PROC_NICE_NAME >/dev/null 2>&1 || true", timeoutMs = 4_000)
                }

                // 3. Generate 256-bit expiring one-time session token for authenticated Binder handoff
                val tokenBytes = ByteArray(32)
                SecureRandom().nextBytes(tokenBytes)
                val token = tokenBytes.joinToString("") { "%02x".format(it) }
                val handoffLatch = CountDownLatch(1)
                synchronized(this) {
                    pendingHandoffToken = token
                    pendingHandoffLatch = handoffLatch
                    pendingHandoffExpiryMs = SystemClock.elapsedRealtime() + HANDOFF_TTL_MS
                }

                val apkPath = ctx.applicationInfo.sourceDir
                val libDir = ctx.applicationInfo.nativeLibraryDir
                val appUid = Process.myUid()
                val certDigest = computeSigningCertSha256(ctx)

                // Pass handoff token via env var (not argv) so it never appears in /proc/<pid>/cmdline!
                val cmd = buildString {
                    append("CLASSPATH=").append(shellQuote(apkPath))
                    append(' ').append(BridgeMain.ENV_HANDOFF_TOKEN).append('=').append(shellQuote(token))
                    append(" nohup app_process -Djava.library.path=").append(shellQuote(libDir))
                    append(" /system/bin --nice-name=").append(BRIDGE_PROC_NICE_NAME)
                    append(" com.n3k0.voicechanger.bridge.BridgeMain ")
                    append(shellQuote(ctx.packageName)).append(' ')
                    append(appUid).append(' ')
                    append(shellQuote(certDigest)).append(' ')
                    append(shellQuote(libDir))
                    append(" >/dev/null 2>&1 </dev/null &")
                }
                val ok = try {
                    adb.execShell(cmd, timeoutMs = 8_000)
                    handoffLatch.await(8, TimeUnit.SECONDS)
                } finally {
                    synchronized(this) {
                        pendingHandoffToken = null
                        pendingHandoffLatch = null
                        pendingHandoffExpiryMs = 0L
                    }
                }

                if (ok && isBridgeConnected()) {
                    bridgeStartedOk = true
                    wizardStep = 3
                    wizardStatus = "Virtual Mic Bridge active (UID 2000) · Boot Auto-Start enabled!"
                    stopDiscoveries()
                } else {
                    wizardStep = 4
                    wizardStatus = "Bridge process started but did not complete Binder handoff. Retry or use Shizuku."
                }
            } finally {
                adb.close()
            }
        } catch (e: Exception) {
            Log.e(TAG, "spawnWirelessBridgeLocked error: ${e.message}", e)
            wizardStep = 4
            wizardStatus = "Bridge startup error: ${e.message}"
        } finally {
            wirelessSpawning.set(false)
            // Only turn off adb_wifi_enabled immediately if bridge spawn failed OR USB adb_enabled == 1
            // keeps adbd alive; turning off adb_wifi_enabled on Android 11-16 while wireless-only
            // SIGKILLs the freshly spawned BridgeMain child process! Cleanup runs in disconnectBridge/clearActiveBridge.
            val usbAdbOn = runCatching {
                Settings.Global.getInt(ctx.contentResolver, Settings.Global.ADB_ENABLED, 0) == 1
            }.getOrDefault(false)
            if (!bridgeStartedOk || usbAdbOn) {
                restoreAdbWifiIfToggled()
            }
            probeAndEmitState()
        }
    }

    fun verifyAndAcceptHandoff(token: String, binder: IBinder?): Boolean {
        val bridge: IN3k0AudioBridge
        val latch: CountDownLatch?
        synchronized(this) {
            val expected = pendingHandoffToken
            if (binder == null || expected.isNullOrEmpty()) return false
            if (SystemClock.elapsedRealtime() > pendingHandoffExpiryMs) {
                pendingHandoffToken = null
                pendingHandoffExpiryMs = 0L
                return false
            }
            // Verify constant-time cryptographic token FIRST — never issue IPC (`interfaceDescriptor`) on an unauthenticated binder!
            if (!MessageDigest.isEqual(expected.toByteArray(), token.toByteArray())) return false
            // Consume the valid one-shot token immediately so a rejected binder can never replay it.
            pendingHandoffToken = null
            pendingHandoffExpiryMs = 0L
            val desc = runCatching { binder.interfaceDescriptor }.getOrNull()
            if (desc != IN3k0AudioBridge.DESCRIPTOR) return false
            bridge = IN3k0AudioBridge.Stub.asInterface(binder) ?: return false
            latch = pendingHandoffLatch
        }
        val installed = try {
            installActiveBridge(bridge, tier = 1)
        } finally {
            // Token is already consumed; always release the waiter so dead binders fail fast.
            latch?.countDown()
        }
        return installed
    }

    private fun installActiveBridge(bridge: IN3k0AudioBridge, tier: Int): Boolean {
        val prevBridge: IN3k0AudioBridge?
        val prevTier: Int
        val newBinder = bridge.asBinder()
        val recipient = IBinder.DeathRecipient {
            clearActiveBridgeIfMatches(newBinder, "Virtual Mic bridge process ended")
        }

        val linked = runCatching { newBinder.linkToDeath(recipient, 0) }.isSuccess
        if (!linked) {
            Log.w(TAG, "Refusing to install already-dead bridge binder (tier=$tier)")
            return false
        }

        synchronized(this) {
            prevBridge = activeBridge
            prevTier = activeTier
            activeBridgeDeath?.let { (oldBinder, oldRecipient) ->
                runCatching { oldBinder.unlinkToDeath(oldRecipient, 0) }
            }
            activeBridgeDeath = null
            runCatching { activeShmPfd?.close() }
            activeShmPfd = null

            activeBridge = bridge
            activeTier = tier
            activeBridgeDeath = newBinder to recipient
        }

        // Cleanly tear down any previous bridge when hot-swapping between Tier 1 (Wireless) and Tier 2 (Shizuku)
        if (prevBridge != null && prevBridge.asBinder() !== newBinder) {
            val toStop = prevBridge
            val unbindShizuku = (prevTier == 2 && tier != 2)
            val restoreWirelessWifi = (prevTier == 1 && tier != 1)
            executor.execute {
                runCatching { toStop.stopSession() }
                runCatching { toStop.shutdown() }
                if (unbindShizuku) {
                    runCatching { Shizuku.unbindUserService(shizukuUserServiceArgs, shizukuConn, true) }
                }
                if (restoreWirelessWifi) {
                    restoreAdbWifiIfToggled()
                }
            }
        }

        // Perform blocking Binder IPC strictly OUTSIDE the monitor lock to prevent UI/Binder stalls
        val fetchedShm = runCatching { bridge.shmFd }.getOrNull()
        var stillActive = false
        synchronized(this) {
            if (activeBridge?.asBinder() === newBinder) {
                activeShmPfd = fetchedShm
                if (fetchedShm != null) {
                    activeBridgeEpoch = (activeBridgeEpoch + 1).coerceAtLeast(1)
                }
                stillActive = true
            }
        }
        if (stillActive) {
            pushBundledModelFdsToBridge(bridge)
        } else {
            runCatching { fetchedShm?.close() }
        }
        return stillActive
    }

    @Synchronized
    private fun clearActiveBridgeIfMatches(deadBinder: IBinder, reason: String) {
        if (activeBridge?.asBinder() !== deadBinder) return
        clearActiveBridge(reason)
    }

    internal fun shouldRestoreAdbWifiOnClear(wasWirelessTier: Boolean, isWirelessSpawning: Boolean): Boolean =
        wasWirelessTier && !isWirelessSpawning

    @Synchronized
    private fun clearActiveBridge(reason: String) {
        Log.i(TAG, "Clearing active bridge: $reason")
        val wasWirelessTier = (activeTier == 1)
        activeBridgeDeath?.let { (b, dr) ->
            runCatching { b.unlinkToDeath(dr, 0) }
        }
        activeBridgeDeath = null
        activeBridge = null
        activeTier = 0
        runCatching { activeShmPfd?.close() }
        activeShmPfd = null
        if (shouldRestoreAdbWifiOnClear(wasWirelessTier, wirelessSpawning.get())) {
            restoreAdbWifiIfToggled()
        }
        probeAndEmitState()
    }

    fun disconnectBridge() {
        executor.execute {
            val b = activeBridge
            if (b != null) {
                runCatching { b.stopSession() }
                runCatching { b.shutdown() }
            }
            if (activeTier == 2) {
                runCatching { Shizuku.unbindUserService(shizukuUserServiceArgs, shizukuConn, true) }
            }
            clearActiveBridge("User detached bridge")
            restoreAdbWifiIfToggled()
        }
    }

    // -------------------------------------------------------------------------
    // Remote Engine Control & Zero-Temp-File Model / Recording FD Transfer
    // -------------------------------------------------------------------------

    private fun pushBundledModelFdsToBridge(bridge: IN3k0AudioBridge) {
        val ctx = appCtx ?: return
        val modelsDir = File(ctx.filesDir, "assets/models")
        val names = listOf("flashsr.onnx", "gtcrn_simple.onnx", "swiftf0.onnx")
        for (name in names) {
            val f = File(modelsDir, name)
            if (!f.isFile) continue
            runCatching {
                ParcelFileDescriptor.open(f, ParcelFileDescriptor.MODE_READ_ONLY).use { pfd ->
                    bridge.setAssetFd("assets/models/$name", pfd)
                }
            }.onFailure {
                Log.w(TAG, "Failed to transfer model FD $name: ${it.message}")
            }
        }
    }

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
        val b = activeBridge ?: return false
        val p = prefs ?: return false
        val allApps = p.getBoolean(KEY_ALL_APPS, false)
        val uids = resolveTargetUids()
        if (!allApps && uids.isEmpty()) {
            N3k0PlatformBridge.emitToast(
                "warn",
                "Select at least one installed target app (or enable All Apps) in Routing"
            )
            return false
        }
        val callEnabled = p.getBoolean(KEY_CALL_ENABLED, false) && callHalSupported
        return runCatching {
            pushBundledModelFdsToBridge(b)
            b.startSession(
                lowLatency,
                echoCancel,
                f0Init,
                timbreInit,
                h12Init,
                confInit,
                paramKeys,
                paramVals,
                allApps,
                uids,
                callEnabled
            )
        }.onFailure {
            Log.e(TAG, "bridgeStartEngine failed: ${it.message}", it)
        }.getOrDefault(false)
    }

    fun bridgeStopEngine() {
        withBridge { it.stopSession() }
    }

    /**
     * Opens writable `ParcelFileDescriptor`s inside our app-private recordings directory and
     * transfers them to the UID 2000 bridge so recording works without `EACCES`.
     */
    fun bridgeRecordStart(wetPath: String, dryPath: String) {
        val b = activeBridge ?: return
        fun openRw(path: String): ParcelFileDescriptor? {
            if (path.isBlank()) return null
            val f = File(path)
            f.parentFile?.mkdirs()
            return runCatching {
                ParcelFileDescriptor.open(
                    f,
                    ParcelFileDescriptor.MODE_CREATE or
                        ParcelFileDescriptor.MODE_TRUNCATE or
                        ParcelFileDescriptor.MODE_READ_WRITE
                )
            }.onFailure {
                Log.w(TAG, "Failed to open writable recording FD for $path: ${it.message}")
            }.getOrNull()
        }

        val wetPfd = openRw(wetPath) ?: return
        val dryPfd = openRw(dryPath)
        try {
            runCatching { b.recordStart(wetPfd, dryPfd) }
        } finally {
            runCatching { wetPfd.close() }
            runCatching { dryPfd?.close() }
        }
    }

    fun bridgeRvcLoad(voice: String, voice2: String, vec: String, fcpe: String, index: String) {
        val b = activeBridge ?: return
        fun openRo(path: String): ParcelFileDescriptor? {
            if (path.isBlank()) return null
            val f = File(path)
            return if (f.isFile) runCatching { ParcelFileDescriptor.open(f, ParcelFileDescriptor.MODE_READ_ONLY) }.getOrNull() else null
        }
        val f1 = openRo(voice)
        val f2 = openRo(voice2)
        val fv = openRo(vec)
        val ff = openRo(fcpe)
        val fi = openRo(index)
        try {
            runCatching { b.rvcLoadFds(f1, f2, fv, ff, fi) }
        } finally {
            listOf(f1, f2, fv, ff, fi).forEach { runCatching { it?.close() } }
        }
    }

    // -------------------------------------------------------------------------
    // Routing Scope, Self-Test & Experimental Cellular Call Mode
    // -------------------------------------------------------------------------

    fun setBootAutoStart(enabled: Boolean) {
        prefs?.edit()?.putBoolean(KEY_BOOT_AUTO, enabled)?.apply()
        probeAndEmitState()
    }

    fun setAllAppsMode(enabled: Boolean) {
        prefs?.edit()?.putBoolean(KEY_ALL_APPS, enabled)?.apply()
        executor.execute {
            withBridge { it.updateTargetUids(enabled, resolveTargetUids()) }
            probeAndEmitState()
        }
    }

    fun toggleTargetApp(pkg: String) {
        val set = getSelectedTargetPackages().toMutableSet()
        if (set.contains(pkg)) set.remove(pkg) else set.add(pkg)
        prefs?.edit()?.putStringSet(KEY_TARGET_PKGS, set)?.apply()
        val allApps = prefs?.getBoolean(KEY_ALL_APPS, false) ?: false
        executor.execute {
            withBridge { it.updateTargetUids(allApps, resolveTargetUids()) }
            probeAndEmitState()
        }
    }

    fun setFloatingOrbEnabled(enabled: Boolean) {
        prefs?.edit()?.putBoolean(KEY_ORB_ENABLED, enabled)?.apply()
    }

    fun runSelfTest() {
        executor.execute {
            val b = activeBridge
            if (b == null) {
                N3k0PlatformBridge.emitSelfTestResult(false, "Connect Virtual Mic Bridge first")
                return@execute
            }
            val raw = runCatching { b.runSelfTest() }.getOrElse { "ERR:${it.message}" }
            if (raw.startsWith("OK:")) {
                val parts = raw.removePrefix("OK:").split(":")
                val ms = parts.getOrNull(0) ?: "?"
                val db = parts.getOrNull(1) ?: "?"
                N3k0PlatformBridge.emitSelfTestResult(
                    true,
                    "Virtual Mic Verified! Loopback energy $db dB · latency ${ms} ms"
                )
            } else {
                N3k0PlatformBridge.emitSelfTestResult(
                    false,
                    raw.removePrefix("ERR:").ifBlank { "Virtual Mic self-test failed" }
                )
            }
        }
    }

    fun probeCallHal() {
        executor.execute {
            val b = activeBridge
            if (b == null) {
                N3k0PlatformBridge.emitToast("warn", "Connect Virtual Mic Bridge before probing cellular HAL")
                return@execute
            }
            val res = runCatching { b.probeCallHal() }.getOrElse { "UNSUPPORTED:${it.message}" }
            callHalProbed = true
            if (res.startsWith("OK:")) {
                callHalSupported = true
                callHalSummary = res.removePrefix("OK:")
                N3k0PlatformBridge.emitToast("ok", "Cellular HAL probe passed — Experimental Call Mode available!")
            } else {
                callHalSupported = false
                callHalSummary = res.removePrefix("UNSUPPORTED:")
                prefs?.edit()?.putBoolean(KEY_CALL_ENABLED, false)?.apply()
                N3k0PlatformBridge.emitToast("warn", "Cellular Audio HAL does not expose uplink redirect on this ROM")
            }
            probeAndEmitState()
        }
    }

    fun setCallModeEnabled(enabled: Boolean) {
        executor.execute {
            val b = activeBridge
            val finalEnabled = if (enabled && b != null && callHalSupported) {
                runCatching { b.setCallModeEnabled(true) }.getOrDefault(false)
            } else {
                runCatching { b?.setCallModeEnabled(false) }
                false
            }
            prefs?.edit()?.putBoolean(KEY_CALL_ENABLED, finalEnabled)?.apply()
            probeAndEmitState()
        }
    }

    // -------------------------------------------------------------------------
    // Helpers
    // -------------------------------------------------------------------------

    fun stopDiscoveries() {
        synchronized(discoveryLock) {
            discoveryHandler.removeCallbacks(discoveryTimeoutRunnable)
            pairingDiscovery?.stop()
            pairingDiscovery = null
            connectDiscovery?.stop()
            connectDiscovery = null
            discoveredPairingEndpoint = null
            discoveredConnectEndpoint = null
        }
    }

    private fun hasWriteSecureSettings(): Boolean {
        val ctx = appCtx ?: return false
        return ContextCompat.checkSelfPermission(
            ctx,
            Manifest.permission.WRITE_SECURE_SETTINGS
        ) == PackageManager.PERMISSION_GRANTED
    }

    private fun getSelectedTargetPackages(): Set<String> {
        val p = prefs ?: return KNOWN_APPS.filter { it.defaultSelected }.map { it.pkg }.toSet()
        val stored = p.getStringSet(KEY_TARGET_PKGS, null)
        return stored ?: KNOWN_APPS.filter { it.defaultSelected }.map { it.pkg }.toSet()
    }

    private fun resolveTargetUids(): IntArray {
        val ctx = appCtx ?: return IntArray(0)
        val pm = ctx.packageManager
        val uids = mutableListOf<Int>()
        for (pkg in getSelectedTargetPackages()) {
            runCatching {
                val ai = pm.getApplicationInfo(pkg, 0)
                uids.add(ai.uid)
            }
        }
        return uids.toIntArray()
    }

    private fun isWifiConnected(ctx: Context): Boolean {
        val cm = ctx.getSystemService(Context.CONNECTIVITY_SERVICE) as? android.net.ConnectivityManager
            ?: return true
        val net = cm.activeNetwork ?: return false
        val caps = cm.getNetworkCapabilities(net) ?: return false
        return caps.hasTransport(android.net.NetworkCapabilities.TRANSPORT_WIFI)
    }

    private fun buildTargetSummary(selectedPkgs: Set<String>): String {
        val ctx = appCtx
        val knownMap = KNOWN_APPS.associate { it.pkg to it.label }
        val labels = selectedPkgs.map { pkg ->
            knownMap[pkg] ?: ctx?.let { c ->
                runCatching {
                    val ai = c.packageManager.getApplicationInfo(pkg, 0)
                    c.packageManager.getApplicationLabel(ai).toString()
                }.getOrNull()
            } ?: pkg.substringAfterLast('.')
        }.sorted()
        return when {
            labels.isEmpty() -> "No apps selected"
            labels.size <= 3 -> labels.joinToString(", ")
            else -> "${labels.take(2).joinToString(", ")} +${labels.size - 2}"
        }
    }

    private fun emitTargetAppsList(ctx: Context, selected: Set<String>) {
        val pm = ctx.packageManager
        val seen = LinkedHashSet<String>()
        data class AppEntry(val pkg: String, val label: String, val selected: Boolean, val installed: Boolean, val curated: Boolean)
        val entries = mutableListOf<AppEntry>()

        for (app in KNOWN_APPS) {
            seen.add(app.pkg)
            entries.add(AppEntry(app.pkg, app.label, selected.contains(app.pkg), isPackageInstalled(ctx, app.pkg), true))
        }

        // Also include all other installed launchable apps (cached 30 s off-thread)
        val nowMs = SystemClock.elapsedRealtime()
        var launcherApps = cachedLauncherApps
        if (launcherApps.isEmpty() || nowMs - cachedLauncherAppsAtMs >= 30_000L) {
            val fresh = mutableListOf<CachedLauncherApp>()
            runCatching {
                val mainIntent = Intent(Intent.ACTION_MAIN).addCategory(Intent.CATEGORY_LAUNCHER)
                val resolved = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                    pm.queryIntentActivities(mainIntent, PackageManager.ResolveInfoFlags.of(0L))
                } else {
                    @Suppress("DEPRECATION")
                    pm.queryIntentActivities(mainIntent, 0)
                }
                val uniq = LinkedHashSet<String>()
                for (ri in resolved) {
                    val pkg = ri.activityInfo?.packageName ?: continue
                    if (pkg == ctx.packageName || !uniq.add(pkg)) continue
                    val label = runCatching { ri.loadLabel(pm).toString().trim() }
                        .getOrDefault(pkg.substringAfterLast('.'))
                        .ifEmpty { pkg.substringAfterLast('.') }
                    fresh.add(CachedLauncherApp(pkg, label))
                }
            }
            cachedLauncherApps = fresh
            cachedLauncherAppsAtMs = nowMs
            launcherApps = fresh
        }
        for (app in launcherApps) {
            if (!seen.add(app.pkg)) continue
            entries.add(AppEntry(app.pkg, app.label, selected.contains(app.pkg), true, false))
        }

        entries.sortWith(
            compareByDescending<AppEntry> { it.selected }
                .thenByDescending { it.curated && it.installed }
                .thenByDescending { it.installed }
                .thenBy(String.CASE_INSENSITIVE_ORDER) { it.label }
        )

        val arr = JSONArray()
        for (app in entries.take(80)) {
            val obj = JSONObject()
            obj.put("pkg", app.pkg)
            obj.put("label", app.label)
            obj.put("selected", app.selected)
            obj.put("installed", app.installed)
            arr.put(obj)
        }
        N3k0PlatformBridge.emitTargetAppsJson(arr.toString())
    }

    private fun isPackageInstalled(ctx: Context, pkg: String): Boolean {
        return runCatching {
            ctx.packageManager.getPackageInfo(pkg, 0)
            true
        }.getOrDefault(false)
    }

    private fun computeSigningCertSha256(ctx: Context): String {
        return runCatching {
            val pi = ctx.packageManager.getPackageInfo(
                ctx.packageName,
                PackageManager.GET_SIGNING_CERTIFICATES
            )
            val sig = pi.signingInfo?.apkContentsSigners?.firstOrNull()?.toByteArray() ?: return ""
            MessageDigest.getInstance("SHA-256").digest(sig).joinToString("") { "%02x".format(it) }
        }.getOrDefault("")
    }

    private fun detectOemHint(): String {
        val mfr = Build.MANUFACTURER.lowercase()
        return when {
            mfr.contains("samsung") ->
                "Samsung One UI tip: In App Info → Battery, set N3K0 to \"Unrestricted\" so Discord calls stay uninterrupted."
            mfr.contains("xiaomi") || mfr.contains("redmi") || mfr.contains("poco") ->
                "Xiaomi HyperOS tip: Enable \"USB debugging (Security settings)\" in Developer Options for local Wireless Bridge."
            mfr.contains("oneplus") || mfr.contains("oppo") || mfr.contains("realme") ->
                "OxygenOS / ColorOS tip: Enable \"Disable permission monitoring\" in Developer Options if pairing stalls."
            else -> ""
        }
    }

    private fun shellQuote(s: String): String = "'${s.replace("'", "'\\''")}'"
}
