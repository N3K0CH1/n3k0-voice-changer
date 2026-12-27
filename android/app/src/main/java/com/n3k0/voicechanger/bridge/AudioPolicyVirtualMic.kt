// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.bridge

import android.content.Context
import android.media.AudioAttributes
import android.media.AudioFormat
import android.media.AudioManager
import android.media.AudioTrack
import android.media.MediaRecorder
import android.os.Process
import android.util.Log

/**
 * Zero-root `UID 2000` (`MODIFY_AUDIO_ROUTING`) `AudioPolicy` virtual microphone injector.
 * Uses Android's `@SystemApi` `AudioPolicy` + `AudioMix(ROUTE_FLAG_LOOP_BACK)` +
 * attributed `USAGE_VIRTUAL_SOURCE` `AudioTrack` via `HiddenApiBypass` so Discord, WhatsApp,
 * Telegram, and games automatically capture N3K0's transformed 48 kHz audio without changing
 * any setting inside those apps.
 *
 * Crash safety: `stopTrackOnly()` unblocks active `AudioTrack.write` calls before `unregister()`
 * releases native resources and unregisters `AudioPolicy`.
 */
class AudioPolicyVirtualMic(private val context: Context) {

    @Volatile
    private var audioPolicy: Any? = null
    private var audioMix: Any? = null
    @Volatile
    private var injectTrack: AudioTrack? = null
    private var audioManager: AudioManager? = null

    val isActive: Boolean
        get() = audioPolicy != null && injectTrack != null

    /**
     * Registers a virtual microphone `AudioPolicy` injector and returns the started `AudioTrack`
     * whose PCM frames feed every matched app's `AudioRecord`.
     *
     * @param allAppsMode If true, matches ALL apps EXCEPT `excludeUids` (N3K0 app + bridge UID).
     * @param targetUids  When `allAppsMode == false`, intercepts ONLY these app UIDs (Smart App Scope).
     *                    If empty after filtering exclusions, returns `null` rather than escalating globally.
     * @param excludeUids UIDs that must NEVER be intercepted (prevents feedback self-capture!).
     */
    @Synchronized
    fun register(
        allAppsMode: Boolean,
        targetUids: IntArray,
        excludeUids: IntArray,
        sampleRate: Int = 48_000
    ): AudioTrack? {
        unregister()
        val am = context.getSystemService(Context.AUDIO_SERVICE) as? AudioManager ?: return null
        audioManager = am

        // Fail safely in Smart App Scope when no valid non-excluded targets exist (never silently escalate to All Apps!)
        if (!allAppsMode) {
            val validTargets = targetUids.filter { it >= 0 && it !in excludeUids }
            if (validTargets.isEmpty()) {
                Log.w(TAG, "Smart App Scope requested with zero valid target UIDs — refusing global fallback")
                return null
            }
        }

        val channelCandidates = intArrayOf(
            AudioFormat.CHANNEL_IN_MONO,
            AudioFormat.CHANNEL_OUT_MONO
        )

        for (chanMask in channelCandidates) {
            val result = tryRegisterWithFormat(am, allAppsMode, targetUids, excludeUids, sampleRate, chanMask)
            if (result != null) {
                return result
            }
        }
        Log.e(TAG, "Failed to register AudioPolicy virtual microphone on all channel mask candidates")
        return null
    }

    private fun tryRegisterWithFormat(
        am: AudioManager,
        allAppsMode: Boolean,
        targetUids: IntArray,
        excludeUids: IntArray,
        sampleRate: Int,
        channelMask: Int
    ): AudioTrack? {
        var policyCls: Class<*>? = null
        var registeredPolicy: Any? = null
        var track: AudioTrack? = null
        return try {
            val ruleCls = Class.forName("android.media.audiopolicy.AudioMixingRule")
            val ruleBuilderCls = Class.forName("android.media.audiopolicy.AudioMixingRule\$Builder")
            val mixCls = Class.forName("android.media.audiopolicy.AudioMix")
            val mixBuilderCls = Class.forName("android.media.audiopolicy.AudioMix\$Builder")
            policyCls = Class.forName("android.media.audiopolicy.AudioPolicy")
            val policyBuilderCls = Class.forName("android.media.audiopolicy.AudioPolicy\$Builder")

            val ruleMatchCapturePreset = ruleCls.getField("RULE_MATCH_ATTRIBUTE_CAPTURE_PRESET").getInt(null)
            val ruleMatchUid = ruleCls.getField("RULE_MATCH_UID").getInt(null)
            val ruleExcludeUid = ruleCls.getField("RULE_EXCLUDE_UID").getInt(null)
            val routeLoopback = mixCls.getField("ROUTE_FLAG_LOOP_BACK").getInt(null)

            val rb = ruleBuilderCls.getConstructor().newInstance()

            // Android 14+ (API 34-36): explicitly declare MIX_ROLE_INJECTOR when supported
            runCatching {
                val mixRoleInjector = ruleCls.getField("MIX_ROLE_INJECTOR").getInt(null)
                ruleBuilderCls.getMethod("setTargetMixRole", Int::class.javaPrimitiveType)
                    .invoke(rb, mixRoleInjector)
            }

            // Match voice communication & standard microphone capture presets
            val addRuleAttr = ruleBuilderCls.getMethod(
                "addRule",
                AudioAttributes::class.java,
                Int::class.javaPrimitiveType
            )
            val attrBuilderSetPreset = AudioAttributes.Builder::class.java
                .getMethod("setCapturePreset", Int::class.javaPrimitiveType)
            val presets = intArrayOf(
                MediaRecorder.AudioSource.VOICE_COMMUNICATION,
                MediaRecorder.AudioSource.MIC,
                MediaRecorder.AudioSource.VOICE_RECOGNITION,
                MediaRecorder.AudioSource.UNPROCESSED,
                MediaRecorder.AudioSource.CAMCORDER
            )
            for (preset in presets) {
                val ab = AudioAttributes.Builder()
                attrBuilderSetPreset.invoke(ab, preset)
                addRuleAttr.invoke(rb, ab.build(), ruleMatchCapturePreset)
            }

            val addMixRule = ruleBuilderCls.getMethod(
                "addMixRule",
                Int::class.javaPrimitiveType,
                Any::class.java
            )
            val excludeMixRule = runCatching {
                ruleBuilderCls.getMethod("excludeMixRule", Int::class.javaPrimitiveType, Any::class.java)
            }.getOrNull()

            // Apply Smart App Scope OR Global Mode (always excluding N3K0 & bridge UID, including UID 0!)
            if (!allAppsMode) {
                val validUids = targetUids.filter { it >= 0 && it !in excludeUids }.distinct()
                if (validUids.isEmpty()) return null
                for (uid in validUids) {
                    addMixRule.invoke(rb, ruleMatchUid, Integer.valueOf(uid))
                }
            } else {
                val selfExcludes = (excludeUids.toSet() + Process.myUid()).filter { it >= 0 }
                for (exUid in selfExcludes) {
                    if (excludeMixRule != null) {
                        excludeMixRule.invoke(rb, ruleMatchUid, Integer.valueOf(exUid))
                    } else {
                        addMixRule.invoke(rb, ruleExcludeUid, Integer.valueOf(exUid))
                    }
                }
            }

            val mixingRule = ruleBuilderCls.getMethod("build").invoke(rb)

            val fmt = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRate)
                .setChannelMask(channelMask)
                .build()

            val mb = mixBuilderCls.getConstructor(ruleCls).newInstance(mixingRule)
            mixBuilderCls.getMethod("setFormat", AudioFormat::class.java).invoke(mb, fmt)
            mixBuilderCls.getMethod("setRouteFlags", Int::class.javaPrimitiveType).invoke(mb, routeLoopback)
            val mix = mixBuilderCls.getMethod("build").invoke(mb)

            val pb = policyBuilderCls.getConstructor(Context::class.java).newInstance(context)
            policyBuilderCls.getMethod("addMix", mixCls).invoke(pb, mix)
            val policy = policyBuilderCls.getMethod("build").invoke(pb)

            val regStatus = AudioManager::class.java
                .getMethod("registerAudioPolicy", policyCls)
                .invoke(am, policy) as Int

            if (regStatus != 0) {
                Log.w(TAG, "registerAudioPolicy returned $regStatus for chanMask=$channelMask")
                return null
            }
            registeredPolicy = policy

            track = if (policy != null && mix != null) {
                createAttributedInjectorTrack(policyCls, mixCls, policy, mix, sampleRate)
            } else {
                null
            }
            if (track == null || track.state != AudioTrack.STATE_INITIALIZED) {
                Log.w(TAG, "createAudioTrackSource failed/uninitialized for chanMask=$channelMask")
                track?.let { runCatching { it.release() } }
                unregisterPolicySafe(am, policyCls, registeredPolicy)
                return null
            }

            track.play()
            audioPolicy = policy
            audioMix = mix
            injectTrack = track
            Log.i(
                TAG,
                "AudioPolicy Virtual Mic registered! sr=$sampleRate chanMask=$channelMask allApps=$allAppsMode targets=${targetUids.size}"
            )
            track
        } catch (t: Throwable) {
            Log.w(TAG, "tryRegisterWithFormat(chanMask=$channelMask) failed: ${t.cause?.message ?: t.message}")
            track?.let { runCatching { it.release() } }
            if (registeredPolicy != null && policyCls != null) {
                unregisterPolicySafe(am, policyCls, registeredPolicy)
            }
            null
        }
    }

    private fun unregisterPolicySafe(am: AudioManager, policyCls: Class<*>, policy: Any?) {
        if (policy == null) return
        runCatching {
            AudioManager::class.java.getMethod("unregisterAudioPolicy", policyCls).invoke(am, policy)
        }
    }

    /**
     * Creates the `AudioTrack` feeding our registered `AudioMix` virtual mic injector.
     * On Android 12–16 (`UID 2000` `app_process`), `AudioPolicy.createAudioTrackSource(mix)`
     * constructs `AudioTrack` without `.setContext(...)`, causing AudioFlinger to reject the
     * default `"android"` system attribution with `EX_SECURITY`. Building the track directly
     * with `USAGE_VIRTUAL_SOURCE` + `"addr=<mixRegistration>"` + `.setContext(shellContext)`
     * gives AudioFlinger a valid `{uid=2000, packageName="com.android.shell"}` AttributionSource!
     */
    private fun createAttributedInjectorTrack(
        policyCls: Class<*>,
        mixCls: Class<*>,
        policy: Any,
        mix: Any,
        sampleRate: Int
    ): AudioTrack? {
        val direct = runCatching {
            val registration = mixCls.getMethod("getRegistration").invoke(mix) as String
            val usageVirtualSource = AudioAttributes::class.java
                .getField("USAGE_VIRTUAL_SOURCE")
                .getInt(null)
            val ab = AudioAttributes.Builder()
            AudioAttributes.Builder::class.java
                .getMethod("setUsage", Int::class.javaPrimitiveType)
                .invoke(ab, usageVirtualSource)
            AudioAttributes.Builder::class.java
                .getMethod("addTag", String::class.java)
                .invoke(ab, "addr=$registration")

            val outFmt = AudioFormat.Builder()
                .setEncoding(AudioFormat.ENCODING_PCM_16BIT)
                .setSampleRate(sampleRate)
                .setChannelMask(AudioFormat.CHANNEL_OUT_MONO)
                .build()
            val minBuf = AudioTrack.getMinBufferSize(
                sampleRate,
                AudioFormat.CHANNEL_OUT_MONO,
                AudioFormat.ENCODING_PCM_16BIT
            ).coerceAtLeast(3840)

            val tb = AudioTrack.Builder()
                .setAudioAttributes(ab.build())
                .setAudioFormat(outFmt)
                .setBufferSizeInBytes(minBuf * 2)
                .setTransferMode(AudioTrack.MODE_STREAM)
            if (android.os.Build.VERSION.SDK_INT >= android.os.Build.VERSION_CODES.S) {
                tb.setContext(context)
            }
            val tr = tb.build()
            if (tr.state == AudioTrack.STATE_INITIALIZED) tr else {
                tr.release()
                null
            }
        }.onFailure {
            Log.w(TAG, "Attributed injector AudioTrack fallback: ${it.cause?.message ?: it.message}")
        }.getOrNull()

        if (direct != null) return direct

        // Fallback to framework helper when running inside a bound Application context (e.g. Shizuku)
        return runCatching {
            policyCls.getMethod("createAudioTrackSource", mixCls).invoke(policy, mix) as? AudioTrack
        }.getOrNull()
    }

    /**
     * Unblocks any thread inside `AudioTrack.write(..., WRITE_BLOCKING)` WITHOUT releasing the
     * `AudioTrack` so the caller can `join()` the writer thread safely before `unregister()`.
     */
    @Synchronized
    fun stopTrackOnly() {
        val tr = injectTrack ?: return
        runCatching { tr.pause() }
        runCatching { tr.flush() }
        runCatching { tr.stop() }
    }

    @Synchronized
    fun unregister() {
        val tr = injectTrack
        injectTrack = null
        if (tr != null) {
            runCatching { tr.pause() }
            runCatching { tr.flush() }
            runCatching { tr.stop() }
            runCatching { tr.release() }
        }

        val pol = audioPolicy
        audioPolicy = null
        audioMix = null
        val am = audioManager
        if (pol != null && am != null) {
            runCatching {
                val policyCls = Class.forName("android.media.audiopolicy.AudioPolicy")
                AudioManager::class.java.getMethod("unregisterAudioPolicy", policyCls)
                    .invoke(am, pol)
                Log.i(TAG, "AudioPolicy Virtual Mic unregistered cleanly")
            }.onFailure {
                Log.w(TAG, "unregisterAudioPolicy warning: ${it.message}")
            }
        }
    }

    companion object {
        private const val TAG = "AudioPolicyVMic"
    }
}
