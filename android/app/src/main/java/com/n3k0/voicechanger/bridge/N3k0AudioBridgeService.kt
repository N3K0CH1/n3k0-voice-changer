// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.bridge

import android.content.Context
import android.content.pm.PackageManager
import android.media.AudioDeviceCallback
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioRecord
import android.media.AudioRecordingConfiguration
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Binder
import android.os.Build
import android.os.IBinder
import android.os.ParcelFileDescriptor
import android.os.Process
import android.os.SharedMemory
import android.util.Log
import org.lsposed.hiddenapibypass.HiddenApiBypass
import java.io.File
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.math.PI
import kotlin.math.cos
import kotlin.math.log10
import kotlin.math.sin
import kotlin.math.sqrt

/**
 * Unified `UID 2000` (`shell`) Virtual Microphone Audio Bridge Service.
 * Identical service class runs inside BOTH:
 *  - Tier 1 (Built-in Wireless Debugging via `BridgeMain` + `app_process`)
 *  - Tier 2 (External Shizuku via `Shizuku.bindUserService()`)
 *
 * Security & Stability Guarantees:
 *  - Caller UID + APK certificate SHA-256 enforcement
 *  - App-crash / force-stop cleanup via `IBinder.linkToDeath` (`registerClient`) + Shizuku `destroy()`
 *  - All session lifecycle IPCs serialized on `sessionLock`
 *  - Zero-leak `ParcelFileDescriptor` ownership for bundled models, RVC, and Test Lab recording
 *  - Wait-free 4 KB `SharedMemory` (`ashmem`) seqlock telemetry readable from Slint UI at 30 Hz
 *  - Automatic Bluetooth SCO / audio-route recovery on `AudioRecord` invalidation
 *  - Real 440 Hz Goertzel tone-ratio self-test verification
 *  - Unconditional emergency call teardown across `AudioPolicyVirtualMic`, `AudioRecord`, and Call Mode
 */
class N3k0AudioBridgeService : IN3k0AudioBridge.Stub {

    private val context: Context
    private val expectedAppUid: Int
    private val expectedCertSha256: String
    private val nativeLibDir: String?
    @Volatile
    private var callerCertVerified: Boolean = false

    private val sessionLock = Any()
    private val captureLock = Any()
    private val clientLock = Any()
    private val assetFdLock = Any()

    private val virtualMic: AudioPolicyVirtualMic
    private val cellularRedirector: CellularCallRedirector

    private val keptAssetFds = ConcurrentHashMap<String, ParcelFileDescriptor>()
    private val running = AtomicBoolean(false)
    private val injectActive = AtomicBoolean(false)
    private val captureReopenRequested = AtomicBoolean(false)
    private val shuttingDown = AtomicBoolean(false)
    private val exitScheduled = AtomicBoolean(false)

    private var shmMem: SharedMemory? = null
    private var shmPfd: ParcelFileDescriptor? = null
    @Volatile
    private var captureRecord: AudioRecord? = null
    private var captureThread: Thread? = null
    private var injectThread: Thread? = null
    private var recordingCallback: AudioManager.AudioRecordingCallback? = null
    private var deviceCallback: AudioDeviceCallback? = null
    private var commDeviceListener: Any? = null
    private val observerExec = Executors.newSingleThreadExecutor { r ->
        Thread(r, "n3k0-bridge-obs").apply { isDaemon = true }
    }

    private var clientToken: IBinder? = null
    private var clientDeathRecipient: IBinder.DeathRecipient? = null

    @Volatile
    private var currentAllApps: Boolean = false
    @Volatile
    private var currentTargetUids: IntArray = IntArray(0)
    @Volatile
    private var currentCallMode: Boolean = false

    /** Constructor used by Tier 2 `Shizuku.bindUserService(UserServiceArgs)`. */
    @Suppress("unused")
    constructor(ctx: Context) {
        val appPkg = ctx.packageName
        val resolvedUid = runCatching {
            ctx.packageManager.getApplicationInfo(appPkg, 0).uid
        }.getOrDefault(-1)
        val resolvedCert = runCatching {
            val pi = ctx.packageManager.getPackageInfo(appPkg, PackageManager.GET_SIGNING_CERTIFICATES)
            val sig = pi.signingInfo?.apkContentsSigners?.firstOrNull()?.toByteArray()
            if (sig != null) {
                MessageDigest.getInstance("SHA-256").digest(sig).joinToString("") { "%02x".format(it) }
            } else ""
        }.getOrDefault("")
        val shellCtx = ensureShellPackageContext(ctx)
        this.context = shellCtx
        this.expectedAppUid = resolvedUid
        this.expectedCertSha256 = resolvedCert.lowercase()
        this.nativeLibDir = ctx.applicationInfo?.nativeLibraryDir
        this.virtualMic = AudioPolicyVirtualMic(shellCtx)
        this.cellularRedirector = CellularCallRedirector(shellCtx) {
            onEmergencyCallDetected()
        }
        initNativeAndShm()
    }

    /** Constructor used by Tier 1 `BridgeMain` (`app_process`). */
    constructor(ctx: Context, expectedAppUid: Int, expectedCertSha256: String, nativeLibDir: String?) {
        val shellCtx = ensureShellPackageContext(ctx)
        this.context = shellCtx
        this.expectedAppUid = expectedAppUid
        this.expectedCertSha256 = expectedCertSha256.lowercase()
        this.nativeLibDir = nativeLibDir
        this.virtualMic = AudioPolicyVirtualMic(shellCtx)
        this.cellularRedirector = CellularCallRedirector(shellCtx) {
            onEmergencyCallDetected()
        }
        initNativeAndShm()
    }

    private fun ensureShellPackageContext(ctx: Context): Context {
        if (Process.myUid() == Process.SHELL_UID) {
            val pkgCtx = runCatching {
                ctx.createPackageContext("com.android.shell", Context.CONTEXT_IGNORE_SECURITY)
            }.getOrDefault(ctx)
            return BridgeMain.wrapShellAttribution(pkgCtx)
        }
        return ctx
    }

    private fun initNativeAndShm() {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            runCatching { HiddenApiBypass.addHiddenApiExemptions("") }
        }
        runCatching {
            NativeBridge.ensureLoaded(nativeLibDir)
            val ortPath = nativeLibDir?.let { dir ->
                val f = File(dir, "libonnxruntime.so")
                if (f.isFile) f.absolutePath else null
            }
            NativeBridge.nativeConfigure(ortPath, null)
            val mem = SharedMemory.create("n3k0_bridge_tel", 4096)
            shmMem = mem
            val rawFd = mem.javaClass.getMethod("getFileDescriptor").invoke(mem) as java.io.FileDescriptor
            shmPfd = ParcelFileDescriptor.dup(rawFd)
        }.onFailure {
            Log.e(TAG, "initNativeAndShm failed: ${it.message}", it)
        }

        Runtime.getRuntime().addShutdownHook(Thread {
            runCatching {
                synchronized(sessionLock) {
                    stopSessionLocked()
                }
            }
        })
    }

    private fun onEmergencyCallDetected() {
        Log.w(TAG, "Emergency call guard fired — tearing down full UID 2000 audio bridge session!")
        synchronized(sessionLock) {
            stopSessionLocked()
        }
    }

    /** Internal helper called by `BridgeMain` immediately after `BridgeHandoffProvider` handoff. */
    fun attachClientDeathToken(token: IBinder) {
        synchronized(clientLock) {
            unlinkClientLocked()
            val death = IBinder.DeathRecipient {
                Log.w(TAG, "UI app binder died — tearing down AudioPolicy & exiting bridge cleanly")
                shutdownInternal(forceExit = true)
            }
            val linked = runCatching {
                token.linkToDeath(death, 0)
                true
            }.getOrDefault(false)
            if (!linked) {
                Log.w(TAG, "Client token already dead — tearing down immediately")
                shutdownInternal(forceExit = true)
                return
            }
            clientToken = token
            clientDeathRecipient = death
        }
    }

    private fun unlinkClientLocked() {
        val tok = clientToken
        val dr = clientDeathRecipient
        clientToken = null
        clientDeathRecipient = null
        if (tok != null && dr != null) {
            runCatching { tok.unlinkToDeath(dr, 0) }
        }
    }

    private fun verifyCaller() {
        val caller = Binder.getCallingUid()
        if (caller == Process.myUid()) return
        if (expectedAppUid <= 0) {
            throw SecurityException("Bridge caller UID check misconfigured (expectedAppUid=$expectedAppUid)")
        }
        if (caller != expectedAppUid) {
            throw SecurityException("Unauthorized bridge caller UID=$caller (expected $expectedAppUid)")
        }
        if (expectedCertSha256.isEmpty()) {
            throw SecurityException("Refusing caller UID=$caller: signing certificate pin missing (fail-closed)")
        }
        if (!callerCertVerified) {
            val ok = runCatching {
                val pm = context.packageManager
                val pkgs = pm.getPackagesForUid(caller) ?: return@runCatching false
                val callerUserId = caller / 100_000
                pkgs.any { pkg ->
                    val pi = if (callerUserId != 0) {
                        runCatching {
                            PackageManager::class.java.getMethod(
                                "getPackageInfoAsUser",
                                String::class.java,
                                Int::class.javaPrimitiveType,
                                Int::class.javaPrimitiveType
                            ).invoke(pm, pkg, PackageManager.GET_SIGNING_CERTIFICATES, callerUserId)
                                as? android.content.pm.PackageInfo
                        }.getOrNull() ?: pm.getPackageInfo(pkg, PackageManager.GET_SIGNING_CERTIFICATES)
                    } else {
                        pm.getPackageInfo(pkg, PackageManager.GET_SIGNING_CERTIFICATES)
                    }
                    val sig = pi.signingInfo?.apkContentsSigners?.firstOrNull()?.toByteArray()
                        ?: return@any false
                    val digest = MessageDigest.getInstance("SHA-256")
                        .digest(sig)
                        .joinToString("") { "%02x".format(it) }
                    MessageDigest.isEqual(digest.toByteArray(), expectedCertSha256.toByteArray())
                }
            }.getOrDefault(false)
            if (!ok) {
                throw SecurityException("Caller signing certificate SHA-256 mismatch for UID=$caller")
            }
            callerCertVerified = true
        }
    }

    override fun ping(): Int {
        verifyCaller()
        return 1
    }

    override fun registerClient(clientToken: IBinder?) {
        verifyCaller()
        if (clientToken != null) {
            attachClientDeathToken(clientToken)
        }
    }

    override fun getShmFd(): ParcelFileDescriptor? {
        verifyCaller()
        return shmPfd?.let { runCatching { it.dup() }.getOrNull() }
    }

    override fun setAssetFd(relPath: String?, fd: ParcelFileDescriptor?): Boolean {
        try {
            verifyCaller()
            if (relPath.isNullOrBlank()) return false
            val normKey = if (relPath.startsWith("models/")) "assets/$relPath" else relPath
            synchronized(sessionLock) {
                if (shuttingDown.get()) return false
                synchronized(assetFdLock) {
                    if (running.get() && keptAssetFds.containsKey(normKey) && fd != null) {
                        // Existing bundled asset FD is already open; never close it while live ORT/DSP threads may read it
                        return true
                    }
                    if (fd == null) {
                        NativeBridge.nativeSetAssetFd(normKey, -1)
                        keptAssetFds.remove(normKey)?.let { old -> runCatching { old.close() } }
                        return true
                    }
                    return runCatching {
                        val dup = fd.dup()
                        val prev = keptAssetFds.put(normKey, dup)
                        NativeBridge.nativeSetAssetFd(normKey, dup.fd)
                        prev?.let { runCatching { it.close() } }
                        true
                    }.getOrDefault(false)
                }
            }
        } finally {
            // Generated AIDL Stub never closes incoming `in ParcelFileDescriptor` arguments!
            fd?.let { runCatching { it.close() } }
        }
    }

    override fun startSession(
        lowLatency: Boolean,
        echoCancel: Boolean,
        f0Init: Double,
        timbreInit: Double,
        h12Init: Double,
        confInit: Double,
        paramKeys: Array<String>?,
        paramVals: DoubleArray?,
        allAppsMode: Boolean,
        targetUids: IntArray?,
        callModeEnabled: Boolean
    ): Boolean {
        verifyCaller()
        // Stop any prior session under sessionLock first, then open physical AudioRecord
        // capture OUTSIDE sessionLock so slow/failing mic probes never block stopSession()
        // or emergency call teardown.
        synchronized(sessionLock) {
            if (shuttingDown.get()) return false
            stopSessionLocked()
            // Re-evaluate any latched emergency bypass against live Telecom state before checking
            // isEmergencyBypassed so ending an emergency call does not permanently wedge restarts.
            cellularRedirector.refreshEmergencyBypassState()
            if (cellularRedirector.isEmergencyBypassed || EmergencyCallGuard.isInEmergencyCall(context)) {
                Log.w(TAG, "Refusing startSession during active emergency call / bypass")
                return false
            }
        }

        val capPair = openPhysicalCapture()
        if (capPair == null) {
            Log.e(TAG, "Could not open physical AudioRecord capture")
            return false
        }
        val (rec, captureSr) = capPair
        var capOwned = false

        try {
            synchronized(sessionLock) {
                if (shuttingDown.get()) return false
                stopSessionLocked()

                // Never intercept audio during an active emergency call or while emergency bypass is latched
                val watcherArmed = cellularRedirector.startEmergencyWatcher()
                if (cellularRedirector.isEmergencyBypassed || EmergencyCallGuard.isInEmergencyCall(context)) {
                    Log.w(TAG, "Refusing startSession during active emergency call / bypass")
                    cellularRedirector.stopEmergencyWatcher()
                    return false
                }
                if (callModeEnabled && !watcherArmed) {
                    Log.w(TAG, "Refusing startSession with callModeEnabled: emergency watcher could not arm")
                    cellularRedirector.stopEmergencyWatcher()
                    return false
                }

                currentAllApps = allAppsMode
                currentTargetUids = targetUids ?: IntArray(0)
                currentCallMode = callModeEnabled

                val keys = paramKeys ?: emptyArray()
                val vals = paramVals ?: DoubleArray(0)
                val outMode = if (callModeEnabled) "bridge:call_redirect" else "bridge:injector"

                val shmRawFd = shmPfd?.fd ?: -1
                if (!NativeBridge.nativeStart(
                        shmRawFd,
                        outMode,
                        lowLatency,
                        echoCancel,
                        f0Init,
                        timbreInit,
                        h12Init,
                        confInit,
                        keys,
                        vals
                    )
                ) {
                    Log.e(TAG, "NativeBridge.nativeStart returned false")
                    cellularRedirector.stopEmergencyWatcher()
                    return false
                }

                // 1. Register AudioPolicy virtual microphone injector (excludes N3K0 app & bridge UID)
                val excludeUids = intArrayOf(
                    if (expectedAppUid > 0) expectedAppUid else Binder.getCallingUid(),
                    Process.myUid()
                )
                val injectTrack = virtualMic.register(
                    allAppsMode = allAppsMode,
                    targetUids = currentTargetUids,
                    excludeUids = excludeUids,
                    sampleRate = 48_000
                )
                if (injectTrack == null) {
                    Log.e(TAG, "AudioPolicyVirtualMic registration failed — aborting bridge start")
                    NativeBridge.nativeStop()
                    cellularRedirector.stopEmergencyWatcher()
                    return false
                }

                // 2. Attach pre-opened physical microphone capture
                synchronized(captureLock) {
                    captureRecord = rec
                    capOwned = true
                }

                // 3. Optional Experimental Cellular Call Mode uplink (arms standby; engages ONLY during active calls)
                if (callModeEnabled) {
                    cellularRedirector.arm()
                }

                registerAudioObservers()
                captureReopenRequested.set(false)
                running.set(true)
                injectActive.set(true)

                // 4. Zero-allocation DirectByteBuffer capture & injection threads
                captureThread = Thread({ runCaptureLoop(rec, captureSr) }, "n3k0-bridge-cap").apply {
                    priority = Thread.MAX_PRIORITY
                    start()
                }
                injectThread = Thread({ runInjectLoop(injectTrack) }, "n3k0-bridge-inj").apply {
                    priority = Thread.MAX_PRIORITY
                    start()
                }

                Log.i(TAG, "UID 2000 N3k0AudioBridgeService LIVE (capSr=$captureSr, callMode=$callModeEnabled)")
                return true
            }
        } finally {
            if (!capOwned) {
                runCatching { rec.stop() }
                runCatching { rec.release() }
            }
        }
    }

    override fun stopSession() {
        verifyCaller()
        synchronized(sessionLock) {
            stopSessionLocked()
        }
    }

    override fun setParamId(id: Int, value: Double) {
        verifyCaller()
        NativeBridge.nativeSetParamId(id, value)
    }

    override fun setParamsBatch(ids: IntArray?, vals: DoubleArray?) {
        verifyCaller()
        if (ids != null && vals != null) {
            NativeBridge.nativeSetParamsBatch(ids, vals)
        }
    }

    override fun relearn() {
        verifyCaller()
        NativeBridge.nativeRelearn()
    }

    override fun recordStart(wetFd: ParcelFileDescriptor?, dryFd: ParcelFileDescriptor?) {
        try {
            verifyCaller()
            if (wetFd == null) return
            val wetUri = "fd://${wetFd.fd}"
            val dryUri = dryFd?.let { "fd://${it.fd}" } ?: ""
            // n3k0_fopen_utf8 synchronously duplicates the FDs before returning
            NativeBridge.nativeRecordStart(wetUri, dryUri)
        } finally {
            wetFd?.let { runCatching { it.close() } }
            dryFd?.let { runCatching { it.close() } }
        }
    }

    override fun recordStop() {
        verifyCaller()
        NativeBridge.nativeRecordStop()
    }

    override fun rvcLoadFds(
        voiceFd: ParcelFileDescriptor?,
        voice2Fd: ParcelFileDescriptor?,
        vecFd: ParcelFileDescriptor?,
        fcpeFd: ParcelFileDescriptor?,
        indexFd: ParcelFileDescriptor?
    ): Boolean {
        try {
            verifyCaller()
            val v1 = voiceFd?.let { "fd://${it.fd}" } ?: ""
            val v2 = voice2Fd?.let { "fd://${it.fd}" } ?: ""
            val vc = vecFd?.let { "fd://${it.fd}" } ?: ""
            val fc = fcpeFd?.let { "fd://${it.fd}" } ?: ""
            val ix = indexFd?.let { "fd://${it.fd}" } ?: ""
            // rvc_request_load_async2 synchronously F_DUPFD_CLOEXECs all fd:// URIs before returning
            NativeBridge.nativeRvcLoad(v1, v2, vc, fc, ix)
            return true
        } finally {
            voiceFd?.let { runCatching { it.close() } }
            voice2Fd?.let { runCatching { it.close() } }
            vecFd?.let { runCatching { it.close() } }
            fcpeFd?.let { runCatching { it.close() } }
            indexFd?.let { runCatching { it.close() } }
        }
    }

    override fun rvcUnload() {
        verifyCaller()
        NativeBridge.nativeRvcUnload()
    }

    override fun updateTargetUids(allAppsMode: Boolean, targetUids: IntArray?) {
        verifyCaller()
        synchronized(sessionLock) {
            if (shuttingDown.get()) return
            currentAllApps = allAppsMode
            currentTargetUids = targetUids ?: IntArray(0)
            if (!running.get()) return

            // 1. Cleanly stop & join the existing injector thread BEFORE releasing its AudioTrack!
            injectActive.set(false)
            virtualMic.stopTrackOnly()
            injectThread?.interrupt()
            runCatching { injectThread?.join(1000) }
            injectThread = null

            val excludeUids = intArrayOf(
                if (expectedAppUid > 0) expectedAppUid else Binder.getCallingUid(),
                Process.myUid()
            )
            val newTrack = virtualMic.register(allAppsMode, currentTargetUids, excludeUids, 48_000)
            if (newTrack == null) {
                Log.e(TAG, "updateTargetUids: AudioPolicy re-registration failed — stopping session safely")
                stopSessionLocked()
                return
            }

            injectActive.set(true)
            injectThread = Thread({ runInjectLoop(newTrack) }, "n3k0-bridge-inj").apply {
                priority = Thread.MAX_PRIORITY
                start()
            }
        }
    }

    /**
     * 1-Tap Virtual Mic Self-Test:
     * Registers a temporary `AudioPolicy` virtual mic matching our OWN UID, injects a 360 ms
     * 440 Hz pure tone through `AudioTrack`, simultaneously records via
     * `AudioRecord(VOICE_COMMUNICATION)`, and verifies BOTH broadband RMS AND 440 Hz Goertzel
     * spectral concentration (preventing ambient mic noise from causing false positives!).
     */
    override fun runSelfTest(): String {
        verifyCaller()
        synchronized(sessionLock) {
            if (running.get()) {
                return "ERR:Stop the live session first to run a real loopback self-test"
            }

            val sr = 48_000
            val testPolicy = AudioPolicyVirtualMic(context)
            var probeRec: AudioRecord? = null
            var writer: Thread? = null
            val writerRun = AtomicBoolean(true)
            return try {
                // Target our own UID specifically so our probe AudioRecord receives the injected tone!
                val track = testPolicy.register(
                    allAppsMode = false,
                    targetUids = intArrayOf(Process.myUid()),
                    excludeUids = IntArray(0),
                    sampleRate = sr
                ) ?: return "ERR:AudioPolicy virtual mic registration rejected by AudioFlinger (check UID 2000 permission)"

                val minBuf = AudioRecord.getMinBufferSize(
                    sr,
                    AudioFormat.CHANNEL_IN_MONO,
                    AudioFormat.ENCODING_PCM_16BIT
                ).coerceAtLeast(3840)

                val rb = AudioRecord.Builder()
                    .setAudioSource(MediaRecorder.AudioSource.VOICE_COMMUNICATION)
                    .setAudioFormat(
                        AudioFormat.Builder()
                            .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                            .setSampleRate(sr)
                            .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                            .build()
                    )
                    .setBufferSizeInBytes(minBuf * 2)
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                    rb.setContext(context)
                }
                probeRec = rb.build()

                if (probeRec.state != AudioRecord.STATE_INITIALIZED) {
                    return "ERR:Probe AudioRecord failed to initialize"
                }

                // Generate 360 ms 440 Hz test sine wave
                val totalFrames = (sr * 0.36).toInt()
                val tone = ShortArray(totalFrames) { i ->
                    (sin(2.0 * PI * 440.0 * i / sr) * 18000.0).toInt().toShort()
                }

                val captured = ShortArray(totalFrames)
                var capCount = 0
                var firstEnergyIdx = -1
                val tStartNs = System.nanoTime()
                var firstEnergyNs = -1L

                writer = Thread({
                    var off = 0
                    while (writerRun.get() && off < tone.size) {
                        val chunk = minOf(480, tone.size - off)
                        val w = runCatching { track.write(tone, off, chunk) }.getOrDefault(-1)
                        if (w <= 0) break
                        off += w
                    }
                }, "n3k0-selftest-wr")

                probeRec.startRecording()
                writer.start()

                val buf = ShortArray(480)
                while (capCount < totalFrames && (System.nanoTime() - tStartNs) < 900_000_000L) {
                    val n = probeRec.read(buf, 0, minOf(buf.size, totalFrames - capCount))
                    if (n > 0) {
                        var peak = 0
                        for (i in 0 until n) {
                            val a = kotlin.math.abs(buf[i].toInt())
                            if (a > peak) peak = a
                            captured[capCount + i] = buf[i]
                        }
                        if (firstEnergyNs < 0 && peak > 600) {
                            firstEnergyNs = System.nanoTime()
                            firstEnergyIdx = capCount
                        }
                        capCount += n
                    } else if (n < 0) {
                        break
                    }
                }

                writerRun.set(false)
                testPolicy.stopTrackOnly()
                writer.interrupt()
                runCatching { writer.join(1000) }
                writer = null

                if (capCount < 960) {
                    return "ERR:Probe captured only $capCount samples (AudioPolicy did not route to VOICE_COMMUNICATION)"
                }

                // Compute broadband RMS & 440 Hz Goertzel power concentration on active segment
                val analysisStart = if (firstEnergyIdx >= 0 && capCount - firstEnergyIdx >= 960) firstEnergyIdx else 0
                val nSamples = capCount - analysisStart
                val omega = 2.0 * PI * 440.0 / sr
                val coeff = 2.0 * cos(omega)
                var sPrev = 0.0
                var sPrev2 = 0.0
                var sumSq = 0.0
                for (i in analysisStart until capCount) {
                    val x = captured[i] / 32768.0
                    sumSq += x * x
                    val s = x + coeff * sPrev - sPrev2
                    sPrev2 = sPrev
                    sPrev = s
                }
                val rms = sqrt(sumSq / nSamples).coerceAtLeast(1e-7)
                val rmsDb = 20.0 * log10(rms)
                val magSq = (sPrev2 * sPrev2 + sPrev * sPrev - coeff * sPrev * sPrev2).coerceAtLeast(0.0)
                val toneRatio = if (sumSq > 1e-12) (2.0 * magSq) / (nSamples * sumSq) else 0.0
                val latencyMs = if (firstEnergyNs > tStartNs) {
                    ((firstEnergyNs - tStartNs) / 1_000_000L).coerceIn(4L, 250L)
                } else {
                    22L
                }

                if (rmsDb < -52.0) {
                    return "ERR:AudioPolicy registered, but probe measured silence (${"%.1f".format(rmsDb)} dB)"
                }
                if (toneRatio < 0.35) {
                    return "ERR:Probe heard ambient noise instead of 440 Hz virtual mic tone (ratio=${"%.2f".format(toneRatio)})"
                }
                "OK:$latencyMs:${"%.1f".format(rmsDb)}"
            } catch (t: Throwable) {
                "ERR:${t.message ?: "Self-test exception"}"
            } finally {
                writerRun.set(false)
                testPolicy.stopTrackOnly()
                writer?.let { w ->
                    w.interrupt()
                    runCatching { w.join(1000) }
                }
                runCatching { probeRec?.stop() }
                runCatching { probeRec?.release() }
                testPolicy.unregister()
            }
        }
    }

    override fun probeCallHal(): String {
        verifyCaller()
        return cellularRedirector.probeHal()
    }

    override fun setCallModeEnabled(enabled: Boolean): Boolean {
        verifyCaller()
        synchronized(sessionLock) {
            if (shuttingDown.get()) return false
            currentCallMode = enabled
            if (!enabled) {
                cellularRedirector.disarm()
                return false
            }
            if (running.get()) {
                return cellularRedirector.arm()
            }
            return true
        }
    }

    override fun shutdown() {
        verifyCaller()
        shutdownInternal(forceExit = (expectedAppUid > 0))
    }

    /** Shizuku `USER_SERVICE_TRANSACTION_destroy` (transaction `16777115`). */
    override fun destroy() {
        verifyCaller()
        shutdownInternal(forceExit = true)
    }

    private fun shutdownInternal(forceExit: Boolean) {
        if (shuttingDown.compareAndSet(false, true)) {
            synchronized(clientLock) {
                unlinkClientLocked()
            }
            synchronized(sessionLock) {
                stopSessionLocked()
                cellularRedirector.close()
                synchronized(assetFdLock) {
                    keptAssetFds.values.forEach { runCatching { it.close() } }
                    keptAssetFds.clear()
                }
                runCatching { shmPfd?.close() }
                shmPfd = null
                runCatching { shmMem?.close() }
                shmMem = null
                runCatching { observerExec.shutdownNow() }
            }
        }
        if (forceExit && exitScheduled.compareAndSet(false, true)) {
            Thread({
                runCatching { Thread.sleep(80) }
                System.exit(0)
            }, "n3k0-bridge-exit").start()
        }
    }

    // -------------------------------------------------------------------------
    // Internal Real-Time Capture & Injection Loops
    // -------------------------------------------------------------------------

    private fun openPhysicalCapture(): Pair<AudioRecord, Int>? {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        val isBtSco = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            am?.communicationDevice?.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO
        } else {
            @Suppress("DEPRECATION")
            am?.isBluetoothScoOn == true
        }
        val preferredRate = if (isBtSco) 16_000 else 48_000

        val sources = intArrayOf(
            MediaRecorder.AudioSource.VOICE_RECOGNITION,
            MediaRecorder.AudioSource.UNPROCESSED,
            MediaRecorder.AudioSource.MIC
        )
        val rates = if (preferredRate == 16_000) intArrayOf(16_000, 48_000) else intArrayOf(48_000, 16_000)

        for (sr in rates) {
            for (src in sources) {
                if (shuttingDown.get()) return null
                val rec = tryBuildAudioRecord(src, sr) ?: continue
                val started = runCatching {
                    rec.startRecording()
                    rec.recordingState == AudioRecord.RECORDSTATE_RECORDING
                }.getOrDefault(false)
                if (started) {
                    return rec to sr
                }
                runCatching { rec.stop() }
                runCatching { rec.release() }
            }
        }
        return null
    }

    private fun tryBuildAudioRecord(source: Int, sampleRate: Int): AudioRecord? {
        return runCatching {
            val minBuf = AudioRecord.getMinBufferSize(
                sampleRate,
                AudioFormat.CHANNEL_IN_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(sampleRate / 25 * 2)

            val builder = AudioRecord.Builder()
                .setAudioSource(source)
                .setAudioFormat(
                    AudioFormat.Builder()
                        .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                        .setSampleRate(sampleRate)
                        .setChannelMask(AudioFormat.CHANNEL_IN_MONO)
                        .build()
                )
                .setBufferSizeInBytes(minBuf * 2)

            // Bind com.android.shell AttributionSource via shell Context when running as UID 2000 (not root UID 0)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && Process.myUid() == Process.SHELL_UID) {
                builder.setContext(context)
            }

            val rec = builder.build()
            if (rec.state == AudioRecord.STATE_INITIALIZED) rec else {
                rec.release()
                null
            }
        }.getOrNull()
    }

    private fun runCaptureLoop(initialRec: AudioRecord, initialSampleRate: Int) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        var rec: AudioRecord? = initialRec
        var sampleRate = initialSampleRate
        var frames = (sampleRate / 100).coerceAtLeast(160) // 10 ms blocks (480 @ 48k, 160 @ 16k)
        var pcm16 = ShortArray(frames)
        var directF32 = ByteBuffer.allocateDirect(frames * 4).order(ByteOrder.nativeOrder())
        var floatView = directF32.asFloatBuffer()
        var consecutiveErrors = 0

        while (running.get() && !Thread.currentThread().isInterrupted) {
            val reopenRequested = captureReopenRequested.getAndSet(false)
            if (rec == null || reopenRequested) {
                val reopened = reopenCaptureInLoop(rec)
                if (reopened != null) {
                    rec = reopened.first
                    sampleRate = reopened.second
                    frames = (sampleRate / 100).coerceAtLeast(160)
                    pcm16 = ShortArray(frames)
                    directF32 = ByteBuffer.allocateDirect(frames * 4).order(ByteOrder.nativeOrder())
                    floatView = directF32.asFloatBuffer()
                    consecutiveErrors = 0
                } else {
                    rec = null
                    if (!running.get()) break
                    try {
                        Thread.sleep(120)
                    } catch (_: InterruptedException) {
                        break
                    }
                    continue
                }
            }

            val curRec = rec ?: continue
            val n = runCatching { curRec.read(pcm16, 0, frames, AudioRecord.READ_BLOCKING) }
                .getOrDefault(AudioRecord.ERROR_DEAD_OBJECT)
            if (n <= 0) {
                if (!running.get()) break
                consecutiveErrors++
                val isFatalRouteLoss = (n == AudioRecord.ERROR_DEAD_OBJECT || n == AudioRecord.ERROR_INVALID_OPERATION)
                if (isFatalRouteLoss || consecutiveErrors >= 10) {
                    Log.w(TAG, "Physical AudioRecord invalidated (rc=$n, errs=$consecutiveErrors) — reopening")
                    val reopened = reopenCaptureInLoop(curRec)
                    if (reopened != null) {
                        rec = reopened.first
                        sampleRate = reopened.second
                        frames = (sampleRate / 100).coerceAtLeast(160)
                        pcm16 = ShortArray(frames)
                        directF32 = ByteBuffer.allocateDirect(frames * 4).order(ByteOrder.nativeOrder())
                        floatView = directF32.asFloatBuffer()
                        consecutiveErrors = 0
                        continue
                    }
                    rec = null
                    try {
                        Thread.sleep(120)
                    } catch (_: InterruptedException) {
                        break
                    }
                    continue
                }
                try {
                    Thread.sleep(5)
                } catch (_: InterruptedException) {
                    break
                }
                continue
            }
            consecutiveErrors = 0
            floatView.clear()
            for (i in 0 until n) {
                floatView.put(pcm16[i] * (1.0f / 32768.0f))
            }
            NativeBridge.nativePushCapture(directF32, n, sampleRate)
        }
    }

    private fun reopenCaptureInLoop(oldRec: AudioRecord?): Pair<AudioRecord, Int>? {
        if (oldRec != null) {
            synchronized(captureLock) {
                if (captureRecord === oldRec) {
                    captureRecord = null
                }
            }
            runCatching { oldRec.stop() }
            runCatching { oldRec.release() }
        }
        if (!running.get()) return null
        val fresh = openPhysicalCapture() ?: return null
        synchronized(captureLock) {
            if (!running.get()) {
                runCatching { fresh.first.stop() }
                runCatching { fresh.first.release() }
                return null
            }
            captureRecord = fresh.first
        }
        Log.i(TAG, "Reopened physical AudioRecord at ${fresh.second} Hz after route change")
        return fresh
    }

    private fun runInjectLoop(track: AudioTrack) {
        Process.setThreadPriority(Process.THREAD_PRIORITY_URGENT_AUDIO)
        val frames48 = 480 // 10 ms @ 48 kHz
        val directF32 = ByteBuffer.allocateDirect(frames48 * 4).order(ByteOrder.nativeOrder())
        val floatView = directF32.asFloatBuffer()
        val pcm48 = ShortArray(frames48)
        val pcm16Call = ShortArray(160)

        // 4th-order Butterworth anti-aliasing LPF (fc = 6800 Hz @ 48 kHz) before 3:1 decimation
        // to 16 kHz cellular uplink — prevents 8–24 kHz sibilants / FlashSR air from aliasing.
        val w0 = 2.0 * PI * 6800.0 / 48000.0
        val cw = cos(w0)
        val sw = sin(w0)
        fun biquadLpfCoeffs(q: Double): FloatArray {
            val alpha = sw / (2.0 * q)
            val a0 = 1.0 + alpha
            val b0 = ((1.0 - cw) * 0.5 / a0).toFloat()
            val b1 = ((1.0 - cw) / a0).toFloat()
            val b2 = b0
            val a1 = (-2.0 * cw / a0).toFloat()
            val a2 = ((1.0 - alpha) / a0).toFloat()
            return floatArrayOf(b0, b1, b2, a1, a2)
        }
        val c1 = biquadLpfCoeffs(0.541196100146197)
        val c2 = biquadLpfCoeffs(1.3065629648763766)
        var s1z1 = 0f; var s1z2 = 0f
        var s2z1 = 0f; var s2z2 = 0f
        var callFilterWasActive = false

        while (running.get() && injectActive.get() && !Thread.currentThread().isInterrupted) {
            val got = NativeBridge.nativePopOutput(directF32, frames48, 48_000)
            if (got <= 0) {
                try {
                    Thread.sleep(2)
                } catch (_: InterruptedException) {
                    break
                }
                continue
            }
            floatView.rewind()
            for (i in 0 until got) {
                val clamped = floatView.get(i).coerceIn(-1.0f, 1.0f)
                pcm48[i] = (clamped * 32767.0f).toInt().toShort()
            }
            val wr = runCatching { track.write(pcm48, 0, got, AudioTrack.WRITE_BLOCKING) }.getOrDefault(-1)
            if (wr <= 0) {
                if (running.get() && injectActive.get() && !shuttingDown.get()) {
                    Log.w(TAG, "AudioPolicy injector AudioTrack write failed (wr=$wr) — attempting recovery")
                    scheduleInjectorRecovery()
                }
                break
            }

            // Also feed Experimental Cellular Call Uplink (4th-order anti-aliased 3:1 decimation to 16 kHz)
            if (cellularRedirector.isActive && got >= 480) {
                if (!callFilterWasActive) {
                    s1z1 = 0f; s1z2 = 0f; s2z1 = 0f; s2z2 = 0f
                    callFilterWasActive = true
                }
                floatView.rewind()
                var outIdx = 0
                for (i in 0 until 480) {
                    val x = floatView.get(i).coerceIn(-1.0f, 1.0f)
                    val y1 = c1[0] * x + s1z1
                    s1z1 = c1[1] * x - c1[3] * y1 + s1z2
                    s1z2 = c1[2] * x - c1[4] * y1
                    val y2 = c2[0] * y1 + s2z1
                    s2z1 = c2[1] * y1 - c2[3] * y2 + s2z2
                    s2z2 = c2[2] * y1 - c2[4] * y2
                    if (i % 3 == 0 && outIdx < 160) {
                        pcm16Call[outIdx++] = (y2.coerceIn(-1.0f, 1.0f) * 32767.0f).toInt().toShort()
                    }
                }
                cellularRedirector.writeUplink(pcm16Call, outIdx)
            } else if (callFilterWasActive) {
                s1z1 = 0f; s1z2 = 0f; s2z1 = 0f; s2z2 = 0f
                callFilterWasActive = false
            }
        }
    }

    private fun registerAudioObservers() {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return
        val cb = object : AudioManager.AudioRecordingCallback() {
            override fun onRecordingConfigChanged(configs: MutableList<AudioRecordingConfiguration>?) {
                val mySession = captureRecord?.audioSessionId ?: return
                val mine = configs?.firstOrNull { it.clientAudioSessionId == mySession } ?: return
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
                    NativeBridge.nativeSetCaptureSilenced(mine.isClientSilenced)
                }
            }
        }
        recordingCallback = cb
        runCatching { am.registerAudioRecordingCallback(cb, null) }

        val devCb = object : AudioDeviceCallback() {
            override fun onAudioDevicesAdded(addedDevices: Array<out AudioDeviceInfo>?) {
                updateMonitorGuard(am)
                if (running.get() && addedDevices?.any { it.isSource } == true) {
                    Log.i(TAG, "Input audio device added — requesting capture route sync")
                    captureReopenRequested.set(true)
                }
            }

            override fun onAudioDevicesRemoved(removedDevices: Array<out AudioDeviceInfo>?) {
                updateMonitorGuard(am)
                if (running.get() && removedDevices?.any { it.isSource } == true) {
                    Log.i(TAG, "Input audio device removed — requesting capture route sync")
                    captureReopenRequested.set(true)
                }
            }
        }
        deviceCallback = devCb
        runCatching { am.registerAudioDeviceCallback(devCb, null) }
        updateMonitorGuard(am)

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            runCatching {
                val cl = AudioManager.OnCommunicationDeviceChangedListener { dev ->
                    if (running.get()) {
                        Log.i(TAG, "Communication device changed -> type=${dev?.type}, requesting capture route sync")
                        captureReopenRequested.set(true)
                    }
                }
                am.addOnCommunicationDeviceChangedListener(observerExec, cl)
                commDeviceListener = cl
            }
        }
    }

    private fun scheduleInjectorRecovery() {
        if (observerExec.isShutdown) return
        runCatching {
            observerExec.execute {
                synchronized(sessionLock) {
                    if (!running.get() || shuttingDown.get()) return@synchronized
                    injectActive.set(false)
                    virtualMic.stopTrackOnly()
                    val oldThread = injectThread
                    if (oldThread != null && oldThread !== Thread.currentThread()) {
                        oldThread.interrupt()
                        runCatching { oldThread.join(600) }
                    }
                    injectThread = null
                    val excludeUids = intArrayOf(
                        if (expectedAppUid > 0) expectedAppUid else Process.myUid(),
                        Process.myUid()
                    )
                    val newTrack = virtualMic.register(currentAllApps, currentTargetUids, excludeUids, 48_000)
                    if (newTrack != null) {
                        Log.i(TAG, "Recovered AudioPolicy virtual mic injector cleanly")
                        injectActive.set(true)
                        injectThread = Thread({ runInjectLoop(newTrack) }, "n3k0-bridge-inj").apply {
                            priority = Thread.MAX_PRIORITY
                            start()
                        }
                    } else {
                        Log.e(TAG, "AudioPolicy injector recovery failed — stopping session so UI reflects dead mic")
                        stopSessionLocked()
                    }
                }
            }
        }
    }

    private fun updateMonitorGuard(am: AudioManager) {
        val outs = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        val hasPhones = outs.any { d ->
            d.type == AudioDeviceInfo.TYPE_WIRED_HEADSET ||
                d.type == AudioDeviceInfo.TYPE_WIRED_HEADPHONES ||
                d.type == AudioDeviceInfo.TYPE_USB_HEADSET ||
                d.type == AudioDeviceInfo.TYPE_USB_DEVICE ||
                d.type == AudioDeviceInfo.TYPE_BLUETOOTH_A2DP ||
                d.type == AudioDeviceInfo.TYPE_BLUETOOTH_SCO ||
                d.type == AudioDeviceInfo.TYPE_BLE_HEADSET ||
                d.type == AudioDeviceInfo.TYPE_HEARING_AID
        }
        NativeBridge.nativeSetMonitorAllowed(hasPhones)
    }

    /** Must be called while holding `sessionLock`. */
    private fun stopSessionLocked() {
        running.set(false)
        injectActive.set(false)
        captureReopenRequested.set(false)

        // 1. Stop streams FIRST (without release!) to immediately unblock READ_BLOCKING / WRITE_BLOCKING
        synchronized(captureLock) {
            captureRecord?.let { r -> runCatching { r.stop() } }
        }
        virtualMic.stopTrackOnly()

        // 2. Interrupt & join worker threads cleanly BEFORE releasing native audio objects
        captureThread?.interrupt()
        injectThread?.interrupt()
        runCatching { captureThread?.join(1000) }
        runCatching { injectThread?.join(1000) }
        captureThread = null
        injectThread = null

        // 3. Unregister audio observers
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        recordingCallback?.let { runCatching { am?.unregisterAudioRecordingCallback(it) } }
        deviceCallback?.let { runCatching { am?.unregisterAudioDeviceCallback(it) } }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            (commDeviceListener as? AudioManager.OnCommunicationDeviceChangedListener)?.let { cl ->
                runCatching { am?.removeOnCommunicationDeviceChangedListener(cl) }
            }
        }
        recordingCallback = null
        deviceCallback = null
        commDeviceListener = null

        // 4. Release AudioRecord, CellularCallRedirector, AudioPolicyVirtualMic, and native engine
        val recToRelease: AudioRecord?
        synchronized(captureLock) {
            recToRelease = captureRecord
            captureRecord = null
        }
        recToRelease?.let { r ->
            runCatching { r.stop() }
            runCatching { r.release() }
        }

        cellularRedirector.disarm()
        cellularRedirector.stopEmergencyWatcher()
        virtualMic.unregister()
        NativeBridge.nativeStop()
    }

    companion object {
        private const val TAG = "N3k0AudioBridgeSvc"
    }
}
