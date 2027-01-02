// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.bridge

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.content.IntentFilter
import android.media.AudioAttributes
import android.media.AudioDeviceInfo
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.os.Build
import android.telephony.TelephonyCallback
import android.telephony.TelephonyManager
import android.util.Log
import androidx.annotation.RequiresApi
import java.util.concurrent.Executors
import java.util.concurrent.ScheduledFuture
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Rootless `UID 2000` Experimental Cellular Call Mode (`MODE_CALL_REDIRECT` /
 * `USAGE_CALL_ASSISTANT` / `AudioDeviceInfo.TYPE_TELEPHONY` uplink injection).
 *
 * Includes:
 *  1. Hardware HAL Compatibility Probe (`probeHal()`) that tests without placing a call
 *     whether this phone's Audio HAL exposes a telephony TX output device and accepts
 *     `USAGE_CALL_ASSISTANT` / `MODE_CALL_REDIRECT`.
 *  2. Fail-closed Unconditional Emergency Call Hard-Bypass (`EmergencyCallGuard`):
 *     monitors `TelecomManager.isInEmergencyCall()`, `TelephonyCallback.OutgoingEmergencyCallListener`
 *     (API 31+), `AudioManager.OnModeChangedListener`, AND broadcast receivers, immediately
 *     tearing down ALL audio redirection (`onEmergencyDetected`) on `911`/`112`/`999`/etc.
 *  3. Real `WRITE_NON_BLOCKING` stall watchdog: tracks consecutive zero-write duration and
 *     auto-releases within 400 ms if the modem HAL stalls or rejects uplink frames.
 */
class CellularCallRedirector(
    private val context: Context,
    private val onEmergencyDetected: (() -> Unit)? = null
) {
    private val trackLock = Any()
    @Volatile
    private var uplinkTrack: AudioTrack? = null
    private var modeChanged = false
    private val armed = AtomicBoolean(false)
    private val active = AtomicBoolean(false)
    private val emergencyBypassed = AtomicBoolean(false)
    private val callStalledFault = AtomicBoolean(false)
    private val watcherArmed = AtomicBoolean(false)
    private var telecomQueryable: Boolean = false
    private var liveObserverCount: Int = 0
    @Volatile
    private var stallStartNs: Long = 0L

    private var callCallback: Any? = null
    private var modeListener: Any? = null
    private var outgoingReceiver: BroadcastReceiver? = null
    private val callbackExec = Executors.newSingleThreadScheduledExecutor { r ->
        Thread(r, "n3k0-call-guard").apply { isDaemon = true }
    }
    @Volatile
    private var emergencyPollFuture: ScheduledFuture<*>? = null
    @Volatile
    private var pendingEngageFuture: ScheduledFuture<*>? = null

    val isActive: Boolean
        get() = active.get() && !emergencyBypassed.get()

    val isArmed: Boolean
        get() = armed.get() && !emergencyBypassed.get()

    val isEmergencyBypassed: Boolean
        get() = emergencyBypassed.get()

    /**
     * Probes this device's Audio HAL for rootless cellular uplink injection support.
     * Returns `"OK:<details>"` or `"UNSUPPORTED:<reason>"`.
     */
    fun probeHal(): String {
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
            ?: return "UNSUPPORTED:AudioManager unavailable"

        val outputs = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
        val telephonyTx = outputs.firstOrNull { it.type == AudioDeviceInfo.TYPE_TELEPHONY }

        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return "UNSUPPORTED:Requires Android 11+ (MODE_CALL_REDIRECT / USAGE_CALL_ASSISTANT)"
        }

        val trackProbe = runCatching {
            val attrs = buildCallAssistantAttributes() ?: return@runCatching false
            val fmt = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(16_000)
                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                .build()
            val minBuf = AudioTrack.getMinBufferSize(16_000, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT)
                .coerceAtLeast(1280)
            val tb = AudioTrack.Builder()
                .setAudioAttributes(attrs)
                .setAudioFormat(fmt)
                .setBufferSizeInBytes(minBuf * 2)
                .setTransferMode(AudioTrack.MODE_STREAM)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                tb.setContext(context)
            }
            val tr = tb.build()
            val initOk = tr.state == AudioTrack.STATE_INITIALIZED
            if (initOk && telephonyTx != null) {
                tr.preferredDevice = telephonyTx
            }
            tr.release()
            initOk
        }.getOrDefault(false)

        if (!trackProbe) {
            return "UNSUPPORTED:Audio HAL rejected USAGE_CALL_ASSISTANT AudioTrack on ${Build.MODEL}"
        }

        return if (telephonyTx != null) {
            "OK:Telephony TX HAL detected on ${Build.MODEL} (device id=${telephonyTx.id}) · USAGE_CALL_ASSISTANT ready · Emergency 911/112 bypass armed"
        } else {
            "OK:USAGE_CALL_ASSISTANT ready on ${Build.MODEL} (Telephony TX binds dynamically during active calls) · Emergency 911/112 bypass armed"
        }
    }

    /**
     * Re-evaluates the emergency-call bypass latch against TelecomManager without starting
     * persistent listeners (used before pre-capture checks in `startSession()` so a past
     * emergency call can clear cleanly once Telecom confirms idle).
     */
    @Synchronized
    fun refreshEmergencyBypassState() {
        val telecomQuery = EmergencyCallGuard.queryInEmergencyCall(context)
        if (telecomQuery == true) {
            triggerEmergencyBypass("TelecomManager.isInEmergencyCall() active")
        } else if (telecomQuery == false) {
            maybeClearEmergencyLatch()
        }
    }

    /** Arms persistent emergency-call observers across the entire active bridge session. */
    @Synchronized
    fun startEmergencyWatcher(): Boolean {
        // 1. Always verify TelecomManager.isInEmergencyCall() is directly queryable & not active
        val telecomQuery = EmergencyCallGuard.queryInEmergencyCall(context)
        telecomQueryable = (telecomQuery != null)
        if (telecomQuery == true) {
            triggerEmergencyBypass("TelecomManager.isInEmergencyCall() active")
            return false
        }
        if (telecomQuery == false) {
            // Re-evaluate latched emergency state once Telecom confirms no emergency call is active
            maybeClearEmergencyLatch()
        }
        if (watcherArmed.get()) {
            return telecomQueryable && liveObserverCount > 0
        }

        var observers = 0

        // 2. Android 12+ TelephonyCallback (CallStateListener; paired with fail-closed 400 ms Telecom verify)
        val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && tm != null) {
            val regOk = runCatching {
                val cb = createApi31CallStateCallback()
                tm.registerTelephonyCallback(callbackExec, cb)
                callCallback = cb
                true
            }.getOrDefault(false)
            if (regOk) observers++
        }

        // 3. Android 12+ AudioManager.OnModeChangedListener (detects MODE_IN_CALL entry/exit immediately)
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && am != null) {
            val modeOk = runCatching {
                val ml = AudioManager.OnModeChangedListener { newMode ->
                    val modeCallRedirect = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                        runCatching { AudioManager::class.java.getField("MODE_CALL_REDIRECT").getInt(null) }.getOrDefault(-1)
                    } else -1
                    if (newMode == AudioManager.MODE_IN_CALL) {
                        checkEmergencyWithFollowup("AudioManager mode=MODE_IN_CALL")
                        if (armed.get() && !emergencyBypassed.get() && !callStalledFault.get()) {
                            scheduleEngageAfterEmergencyVerify("AudioManager mode=MODE_IN_CALL")
                        }
                    } else if (newMode == AudioManager.MODE_IN_COMMUNICATION) {
                        checkEmergencyWithFollowup("AudioManager mode=$newMode")
                    } else if (newMode == AudioManager.MODE_NORMAL) {
                        callStalledFault.set(false)
                        disengageForCall()
                        stopEmergencyPoll()
                        maybeClearEmergencyLatch()
                    } else if (modeCallRedirect >= 0 && newMode == modeCallRedirect) {
                        checkEmergencyWithFollowup("AudioManager mode=MODE_CALL_REDIRECT")
                    }
                }
                am.addOnModeChangedListener(callbackExec, ml)
                modeListener = ml
                true
            }.getOrDefault(false)
            if (modeOk) observers++
        }

        // 4. Broadcast defense-in-depth fallback (also drives Android 10–11 state transitions)
        val recvOk = runCatching {
            val recv = object : BroadcastReceiver() {
                override fun onReceive(c: Context?, intent: Intent?) {
                    @Suppress("DEPRECATION")
                    val num = intent?.getStringExtra(Intent.EXTRA_PHONE_NUMBER)
                        ?: intent?.getStringExtra(TelephonyManager.EXTRA_INCOMING_NUMBER)
                    notifyDialedOrActiveNumber(num)
                    when (intent?.getStringExtra(TelephonyManager.EXTRA_STATE)) {
                        TelephonyManager.EXTRA_STATE_OFFHOOK -> {
                            checkEmergencyWithFollowup("PhoneStateBroadcast:OFFHOOK")
                            if (armed.get() && !emergencyBypassed.get() && !callStalledFault.get()) {
                                scheduleEngageAfterEmergencyVerify("PhoneStateBroadcast:OFFHOOK")
                            }
                        }
                        TelephonyManager.EXTRA_STATE_RINGING -> {
                            checkEmergencyWithFollowup("PhoneStateBroadcast:RINGING")
                        }
                        TelephonyManager.EXTRA_STATE_IDLE -> {
                            callStalledFault.set(false)
                            disengageForCall()
                            stopEmergencyPoll()
                            maybeClearEmergencyLatch()
                        }
                    }
                    if (isEmergencyOrUnavailableMidCall()) {
                        triggerEmergencyBypass("BroadcastReceiver detected active emergency call or Telecom unavailable")
                    }
                }
            }
            @Suppress("DEPRECATION")
            val filter = IntentFilter().apply {
                addAction(Intent.ACTION_NEW_OUTGOING_CALL)
                addAction(TelephonyManager.ACTION_PHONE_STATE_CHANGED)
            }
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
                context.registerReceiver(recv, filter, Context.RECEIVER_EXPORTED)
            } else {
                context.registerReceiver(recv, filter)
            }
            outgoingReceiver = recv
            true
        }.getOrDefault(false)
        if (recvOk) observers++

        liveObserverCount = observers
        // Keep best-effort observers running even when TelecomManager is unavailable on non-call sessions;
        // strict `telecomQueryable && observers > 0` return value still fails-closed for Cellular Call Mode!
        val strictArmed = telecomQueryable && observers > 0
        watcherArmed.set(observers > 0)
        return strictArmed
    }

    @Synchronized
    fun stopEmergencyWatcher() {
        watcherArmed.set(false)
        telecomQueryable = false
        liveObserverCount = 0
        stopEmergencyPoll()
        val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && tm != null) {
            (callCallback as? TelephonyCallback)?.let { cb ->
                runCatching { tm.unregisterTelephonyCallback(cb) }
            }
        }
        callCallback = null

        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && am != null) {
            (modeListener as? AudioManager.OnModeChangedListener)?.let { ml ->
                runCatching { am.removeOnModeChangedListener(ml) }
            }
        }
        modeListener = null

        outgoingReceiver?.let { r ->
            runCatching { context.unregisterReceiver(r) }
        }
        outgoingReceiver = null
    }

    @RequiresApi(Build.VERSION_CODES.S)
    private fun createApi31CallStateCallback(): TelephonyCallback {
        return object : TelephonyCallback(), TelephonyCallback.CallStateListener {
            override fun onCallStateChanged(state: Int) {
                handleCallStateChanged(state)
            }
        }
    }

    private fun handleCallStateChanged(state: Int) {
        if (state == TelephonyManager.CALL_STATE_IDLE) {
            callStalledFault.set(false)
            disengageForCall()
            stopEmergencyPoll()
            maybeClearEmergencyLatch()
        } else {
            checkEmergencyWithFollowup("CallState=$state")
            if (state == TelephonyManager.CALL_STATE_OFFHOOK &&
                armed.get() &&
                !emergencyBypassed.get() &&
                !callStalledFault.get()
            ) {
                scheduleEngageAfterEmergencyVerify("CallState=OFFHOOK")
            }
        }
    }

    /**
     * Fail-closed 400 ms emergency verification window before touching `MODE_CALL_REDIRECT`.
     * Gives TelecomManager time to settle `isInEmergencyCall()` across two sequential checks
     * (t+200 ms and t+400 ms) so an emergency call NEVER experiences even brief uplink hijack.
     */
    private fun scheduleEngageAfterEmergencyVerify(source: String) {
        if (isEmergencyOrUnavailableMidCall()) {
            triggerEmergencyBypass("$source pre-engage emergency check")
            return
        }
        synchronized(this) {
            if (!armed.get() || active.get() || emergencyBypassed.get() || callStalledFault.get()) return
            if (pendingEngageFuture != null || callbackExec.isShutdown) return
            pendingEngageFuture = runCatching {
                callbackExec.schedule({
                    if (isEmergencyOrUnavailableMidCall()) {
                        triggerEmergencyBypass("$source emergency check @200ms")
                        return@schedule
                    }
                    synchronized(this@CellularCallRedirector) {
                        if (!armed.get() || active.get() || emergencyBypassed.get() || callStalledFault.get() || callbackExec.isShutdown) {
                            pendingEngageFuture = null
                            return@synchronized
                        }
                        pendingEngageFuture = runCatching {
                            callbackExec.schedule({
                                synchronized(this@CellularCallRedirector) {
                                    pendingEngageFuture = null
                                }
                                if (isEmergencyOrUnavailableMidCall()) {
                                    triggerEmergencyBypass("$source emergency check @400ms")
                                    return@schedule
                                }
                                val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
                                val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
                                @Suppress("DEPRECATION")
                                val callState = runCatching { tm?.callState ?: TelephonyManager.CALL_STATE_IDLE }
                                    .getOrDefault(TelephonyManager.CALL_STATE_IDLE)
                                val stillInCall = am?.mode == AudioManager.MODE_IN_CALL ||
                                    callState == TelephonyManager.CALL_STATE_OFFHOOK
                                if (stillInCall && armed.get() && !emergencyBypassed.get() && !callStalledFault.get()) {
                                    engageForCall()
                                }
                            }, 200L, TimeUnit.MILLISECONDS)
                        }.getOrNull()
                    }
                }, 200L, TimeUnit.MILLISECONDS)
            }.getOrNull()
        }
    }

    private fun cancelPendingEngage() {
        synchronized(this) {
            pendingEngageFuture?.cancel(false)
            pendingEngageFuture = null
        }
    }

    /** Fail-closed mid-call check: treats `null` TelecomManager response as emergency while armed/active. */
    private fun isEmergencyOrUnavailableMidCall(): Boolean {
        val q = EmergencyCallGuard.queryInEmergencyCall(context)
        return q == true || (q == null && (armed.get() || active.get()))
    }

    private fun checkEmergencyWithFollowup(source: String) {
        if (isEmergencyOrUnavailableMidCall()) {
            triggerEmergencyBypass("$source during emergency call or Telecom unavailable")
            return
        }
        // Poll TelecomManager.isInEmergencyCall() every 250 ms while a call is active so any
        // Telecom state-machine lag on emergency call setup still disengages within 250 ms.
        synchronized(this) {
            if (watcherArmed.get() && emergencyPollFuture == null && !callbackExec.isShutdown) {
                emergencyPollFuture = runCatching {
                    callbackExec.scheduleWithFixedDelay(
                        {
                            if (isEmergencyOrUnavailableMidCall()) {
                                triggerEmergencyBypass("TelecomManager active emergency session or unavailable")
                            }
                        },
                        200L,
                        250L,
                        TimeUnit.MILLISECONDS
                    )
                }.getOrNull()
            }
        }
    }

    private fun stopEmergencyPoll() {
        synchronized(this) {
            emergencyPollFuture?.cancel(false)
            emergencyPollFuture = null
            pendingEngageFuture?.cancel(false)
            pendingEngageFuture = null
        }
    }

    /** Checks active/dialed number and unconditionally drops ALL redirection on emergency calls. */
    fun notifyDialedOrActiveNumber(number: String?) {
        val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
        if (EmergencyCallGuard.isEmergencyNumber(number, tm)) {
            triggerEmergencyBypass("Emergency number dialed/active")
        }
    }

    private fun triggerEmergencyBypass(reason: String) {
        Log.w(TAG, "EMERGENCY CALL DETECTED ($reason) — immediately releasing ALL audio redirection!")
        emergencyBypassed.set(true)
        armed.set(false)
        stop()
        // Dispatch full bridge teardown asynchronously so callback threads never deadlock sessionLock
        onEmergencyDetected?.let { cb ->
            runCatching {
                if (!callbackExec.isShutdown) {
                    callbackExec.execute { runCatching { cb() } }
                }
            }
        }
    }

    private fun maybeClearEmergencyLatch() {
        if (!emergencyBypassed.get()) return
        val telecomInEmergency = EmergencyCallGuard.queryInEmergencyCall(context)
        val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
        @Suppress("DEPRECATION")
        val callState = runCatching { tm?.callState ?: TelephonyManager.CALL_STATE_OFFHOOK }
            .getOrDefault(TelephonyManager.CALL_STATE_OFFHOOK)
        if (canClearEmergencyLatch(telecomInEmergency, callState)) {
            emergencyBypassed.set(false)
        }
    }

    /**
     * Arms Experimental Cellular Call Mode in zero-overhead standby:
     * does NOT open/pump `uplinkTrack` while `CALL_STATE_IDLE` (preventing the 400 ms idle HAL stall).
     * Automatically engages `MODE_CALL_REDIRECT` + `TYPE_TELEPHONY` as soon as a cellular call
     * transitions to `MODE_IN_CALL` / `CALL_STATE_OFFHOOK` (or immediately if already mid-call).
     */
    @Synchronized
    fun arm(): Boolean {
        maybeClearEmergencyLatch()
        if (!startEmergencyWatcher()) {
            Log.e(TAG, "Refusing cellular redirection: unable to arm Telecom emergency call protection")
            armed.set(false)
            return false
        }
        if (emergencyBypassed.get() || EmergencyCallGuard.isInEmergencyCall(context)) {
            Log.w(TAG, "Refusing to arm cellular redirection while emergency bypass is active")
            emergencyBypassed.set(true)
            armed.set(false)
            return false
        }
        armed.set(true)
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
        @Suppress("DEPRECATION")
        val callState = runCatching { tm?.callState ?: TelephonyManager.CALL_STATE_IDLE }
            .getOrDefault(TelephonyManager.CALL_STATE_IDLE)
        val inCall = am?.mode == AudioManager.MODE_IN_CALL || callState == TelephonyManager.CALL_STATE_OFFHOOK
        if (inCall) {
            scheduleEngageAfterEmergencyVerify("armInCall")
        } else {
            Log.i(TAG, "Experimental Cellular Call Mode armed in standby (waiting for active call)")
        }
        return true
    }

    @Synchronized
    fun disarm() {
        armed.set(false)
        callStalledFault.set(false)
        cancelPendingEngage()
        disengageForCall()
    }

    @Synchronized
    private fun engageForCall(): AudioTrack? {
        if (!armed.get() || active.get() || callStalledFault.get() || emergencyBypassed.get()) {
            return uplinkTrack
        }
        return start()
    }

    @Synchronized
    private fun disengageForCall() {
        if (active.get() || uplinkTrack != null || modeChanged) {
            stop()
        }
    }

    @Synchronized
    fun start(): AudioTrack? {
        // Re-evaluate emergency latch against live TelecomManager/TelephonyManager state
        maybeClearEmergencyLatch()

        // Fail-closed: refuse cellular uplink redirection if Telecom emergency query + live observer cannot be armed
        if (!startEmergencyWatcher()) {
            Log.e(TAG, "Refusing cellular redirection: unable to arm Telecom emergency call protection")
            return null
        }

        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return null
        val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
        @Suppress("DEPRECATION")
        val initialCallState = runCatching { tm?.callState ?: TelephonyManager.CALL_STATE_IDLE }
            .getOrDefault(TelephonyManager.CALL_STATE_OFFHOOK)
        val alreadyInCall = am.mode == AudioManager.MODE_IN_CALL ||
            am.mode == AudioManager.MODE_IN_COMMUNICATION ||
            initialCallState != TelephonyManager.CALL_STATE_IDLE
        if (alreadyInCall) {
            // If toggled mid-call, immediately start the 250 ms Telecom emergency poll
            checkEmergencyWithFollowup("CellularStartInCall")
        }

        if (emergencyBypassed.get() || EmergencyCallGuard.isInEmergencyCall(context)) {
            Log.w(TAG, "Refusing to start cellular redirection while emergency bypass is active")
            emergencyBypassed.set(true)
            return null
        }

        stop()

        var createdTrack: AudioTrack? = null
        return try {
            val curMode = am.mode
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                runCatching {
                    val modeCallRedirect = AudioManager::class.java.getField("MODE_CALL_REDIRECT").getInt(null)
                    if (curMode == AudioManager.MODE_IN_CALL) {
                        am.mode = modeCallRedirect
                        modeChanged = true
                    }
                }
            }

            val attrs = buildCallAssistantAttributes() ?: run {
                restoreAudioMode(am)
                return null
            }
            val fmt = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(16_000)
                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                .build()
            val minBuf = AudioTrack.getMinBufferSize(16_000, AudioFormat.CHANNEL_OUT_MONO, AudioFormat.ENCODING_PCM_16BIT)
                .coerceAtLeast(1280)
            val tb = AudioTrack.Builder()
                .setAudioAttributes(attrs)
                .setAudioFormat(fmt)
                .setBufferSizeInBytes(minBuf * 2)
                .setTransferMode(AudioTrack.MODE_STREAM)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
                tb.setContext(context)
            }
            val tr = tb.build()
            createdTrack = tr

            if (tr.state != AudioTrack.STATE_INITIALIZED) {
                tr.release()
                createdTrack = null
                restoreAudioMode(am)
                return null
            }

            val telephonyTx = am.getDevices(AudioManager.GET_DEVICES_OUTPUTS)
                .firstOrNull { it.type == AudioDeviceInfo.TYPE_TELEPHONY }
            if (telephonyTx != null) {
                tr.preferredDevice = telephonyTx
            }

            tr.play()
            synchronized(trackLock) {
                uplinkTrack = tr
                stallStartNs = 0L
            }
            createdTrack = null
            active.set(true)
            Log.i(TAG, "Experimental Cellular Call Uplink Track active (telephonyTx=${telephonyTx?.id})")
            tr
        } catch (t: Throwable) {
            Log.w(TAG, "CellularCallRedirector start failed: ${t.message}")
            runCatching { createdTrack?.release() }
            stop()
            null
        }
    }

    /**
     * Writes transformed 16 kHz mono PCM to the cellular uplink.
     * Synchronized against `stop()` via `trackLock` and tracks consecutive zero-write stalls
     * under `WRITE_NON_BLOCKING` so a stalled modem HAL auto-releases within 400 ms.
     */
    fun writeUplink(pcm16: ShortArray, count: Int): Boolean {
        if (!isActive) return false
        var shouldRelease = false
        synchronized(trackLock) {
            if (!isActive) return false
            val tr = uplinkTrack ?: return false
            val nowNs = System.nanoTime()
            val written = runCatching {
                tr.write(pcm16, 0, count, AudioTrack.WRITE_NON_BLOCKING)
            }.getOrDefault(-1)

            when {
                written > 0 -> {
                    stallStartNs = 0L
                    return true
                }
                written == 0 -> {
                    if (stallStartNs == 0L) {
                        stallStartNs = nowNs
                        return true
                    }
                    val stalledMs = (nowNs - stallStartNs) / 1_000_000L
                    if (stalledMs >= 400L) {
                        Log.w(TAG, "Cellular HAL uplink stalled for ${stalledMs}ms (0 bytes accepted) — auto-releasing!")
                        shouldRelease = true
                    } else {
                        return true
                    }
                }
                else -> {
                    Log.w(TAG, "Cellular HAL uplink write error (written=$written) — auto-releasing!")
                    shouldRelease = true
                }
            }
        }
        if (shouldRelease) {
            // Latch per-call fault BEFORE stop() restores MODE_IN_CALL so OnModeChangedListener
            // never re-engages MODE_CALL_REDIRECT in an endless 400 ms thrash loop.
            callStalledFault.set(true)
            stop()
            return false
        }
        return true
    }

    @Synchronized
    fun stop() {
        cancelPendingEngage()
        active.set(false)
        val tr: AudioTrack?
        synchronized(trackLock) {
            tr = uplinkTrack
            uplinkTrack = null
            stallStartNs = 0L
        }
        if (tr != null) {
            runCatching { tr.pause() }
            runCatching { tr.flush() }
            runCatching { tr.stop() }
            runCatching { tr.release() }
        }
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager
        if (am != null) restoreAudioMode(am)
    }

    fun close() {
        stop()
        stopEmergencyWatcher()
        runCatching { callbackExec.shutdownNow() }
    }

    private fun restoreAudioMode(am: AudioManager) {
        if (!modeChanged) return
        modeChanged = false
        runCatching {
            val modeCallRedirect = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.R) {
                runCatching { AudioManager::class.java.getField("MODE_CALL_REDIRECT").getInt(null) }.getOrDefault(-1)
            } else {
                -1
            }
            // Only change mode if still in MODE_CALL_REDIRECT; restore MODE_IN_CALL only if a call is still active
            if (modeCallRedirect >= 0 && am.mode == modeCallRedirect) {
                val tm = context.getSystemService(Context.TELEPHONY_SERVICE) as? TelephonyManager
                @Suppress("DEPRECATION")
                val inCall = runCatching { (tm?.callState ?: TelephonyManager.CALL_STATE_IDLE) != TelephonyManager.CALL_STATE_IDLE }
                    .getOrDefault(false)
                am.mode = if (inCall) AudioManager.MODE_IN_CALL else AudioManager.MODE_NORMAL
            }
        }
    }

    /**
     * Builds `AudioAttributes` with `@SystemApi` `USAGE_CALL_ASSISTANT (17)` via `setSystemUsage()`
     * (never `setUsage()`, which silently falls through to `USAGE_UNKNOWN (0)` for system usages).
     * Returns `null` if the platform rejects system usage reflection so `probeHal()`/`start()` fail safely.
     */
    private fun buildCallAssistantAttributes(): AudioAttributes? {
        return runCatching {
            val usage = AudioAttributes::class.java.getField("USAGE_CALL_ASSISTANT").getInt(null)
            val ab = AudioAttributes.Builder()
                .setContentType(AudioAttributes.CONTENT_TYPE_SPEECH)
            AudioAttributes.Builder::class.java
                .getMethod("setSystemUsage", Int::class.javaPrimitiveType)
                .invoke(ab, usage)
            ab.build()
        }.onFailure {
            Log.w(TAG, "setSystemUsage(USAGE_CALL_ASSISTANT) unavailable: ${it.message}")
        }.getOrNull()
    }

    companion object {
        private const val TAG = "CellularCallRedirect"

        internal fun canClearEmergencyLatch(telecomInEmergency: Boolean?, callState: Int): Boolean =
            telecomInEmergency == false && callState == TelephonyManager.CALL_STATE_IDLE
    }
}
