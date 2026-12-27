// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.content.ContextCompat

/**
 * Persistent foreground service (`microphone|mediaPlayback` when `RECORD_AUDIO` is granted,
 * or `mediaPlayback` alone in UID 2000 Bridge mode) keeping N3K0 alive while the user talks
 * in Discord/WhatsApp/Games, with instant Bypass, Mute & Stop actions.
 */
class N3k0ForegroundService : Service() {

    @Volatile
    private var inForeground: Boolean = false

    override fun onCreate() {
        super.onCreate()
        runningInstance = this
    }

    override fun onDestroy() {
        inForeground = false
        if (runningInstance === this) {
            runningInstance = null
        }
        super.onDestroy()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    private fun stopSatisfyingForegroundContract() {
        if (!inForeground) {
            // Satisfy Android 12-16 startForegroundService() 5 s contract before stopping immediately.
            ensureChannel()
            val placeholder = buildNotification(
                N3k0PlatformBridge.lastBypassedState,
                N3k0PlatformBridge.lastMutedState,
                "Stopping voice studio…"
            )
            startForegroundSafe(placeholder)
        }
        runCatching { stopForeground(STOP_FOREGROUND_REMOVE) }
        inForeground = false
        stopSelf()
    }

    internal fun updateNotificationInPlace(bypassed: Boolean, muted: Boolean, summary: String) {
        if (!inForeground) return
        ensureChannel()
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager ?: return
        runCatching { nm.notify(NOTIF_ID, buildNotification(bypassed, muted, summary)) }
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_BYPASS -> {
                N3k0PlatformBridge.emitExternalAction("toggle_bypass")
                return START_NOT_STICKY
            }
            ACTION_MUTE -> {
                N3k0PlatformBridge.emitExternalAction("toggle_mute")
                return START_NOT_STICKY
            }
            ACTION_STOP -> {
                if (N3k0PlatformBridge.isNativeReady()) {
                    N3k0PlatformBridge.emitExternalAction("stop")
                } else {
                    N3k0PlatformBridge.forceStopWhenNativeUnavailable()
                }
                stopSatisfyingForegroundContract()
                return START_NOT_STICKY
            }
        }

        val live = intent?.getBooleanExtra(EXTRA_LIVE, N3k0PlatformBridge.lastLiveState)
            ?: N3k0PlatformBridge.lastLiveState
        val bypassed = intent?.getBooleanExtra(EXTRA_BYPASSED, N3k0PlatformBridge.lastBypassedState)
            ?: N3k0PlatformBridge.lastBypassedState
        val muted = intent?.getBooleanExtra(EXTRA_MUTED, N3k0PlatformBridge.lastMutedState)
            ?: N3k0PlatformBridge.lastMutedState
        val summary = intent?.getStringExtra(EXTRA_SUMMARY) ?: N3k0PlatformBridge.lastSummary

        if (!live) {
            stopSatisfyingForegroundContract()
            return START_NOT_STICKY
        }

        ensureChannel()
        val notif = buildNotification(bypassed, muted, summary)
        if (inForeground) {
            val nm = getSystemService(Context.NOTIFICATION_SERVICE) as? NotificationManager
            runCatching { nm?.notify(NOTIF_ID, notif) }
        } else if (startForegroundSafe(notif)) {
            inForeground = true
        } else {
            stopSelf()
            return START_NOT_STICKY
        }
        return START_NOT_STICKY
    }

    private fun startForegroundSafe(notif: Notification): Boolean {
        if (Build.VERSION.SDK_INT < Build.VERSION_CODES.R) {
            return runCatching {
                startForeground(NOTIF_ID, notif)
                true
            }.onFailure {
                Log.w(TAG, "startForeground failed: ${it.message}")
            }.getOrDefault(false)
        }

        val hasMicPerm = ContextCompat.checkSelfPermission(
            this,
            Manifest.permission.RECORD_AUDIO
        ) == PackageManager.PERMISSION_GRANTED
        val preferredType = if (hasMicPerm) {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_MICROPHONE or
                ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
        } else {
            ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
        }

        return try {
            startForeground(NOTIF_ID, notif, preferredType)
            true
        } catch (e: RuntimeException) {
            // Android 14-16 SecurityException / ForegroundServiceStartNotAllowedException fallback
            if (preferredType != ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK) {
                Log.w(TAG, "Microphone FGS rejected (${e.message}), falling back to MEDIA_PLAYBACK")
                runCatching {
                    startForeground(NOTIF_ID, notif, ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)
                    true
                }.onFailure { fallbackErr ->
                    Log.e(TAG, "Fallback MEDIA_PLAYBACK FGS also rejected: ${fallbackErr.message}")
                }.getOrDefault(false)
            } else {
                Log.e(TAG, "MEDIA_PLAYBACK FGS rejected: ${e.message}")
                false
            }
        }
    }

    private fun ensureChannel() {
        val nm = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        if (nm.getNotificationChannel(CHANNEL_ID) == null) {
            val ch = NotificationChannel(
                CHANNEL_ID,
                "N3K0 Live Voice Studio",
                NotificationManager.IMPORTANCE_LOW
            ).apply {
                description = "Active real-time voice changer status and quick controls"
                setShowBadge(false)
            }
            nm.createNotificationChannel(ch)
        }
    }

    private fun buildNotification(bypassed: Boolean, muted: Boolean, summary: String): Notification {
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, N3k0MainActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_SINGLE_TOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val bypassPi = PendingIntent.getService(
            this,
            1,
            Intent(this, N3k0ForegroundService::class.java).setAction(ACTION_BYPASS),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val mutePi = PendingIntent.getService(
            this,
            2,
            Intent(this, N3k0ForegroundService::class.java).setAction(ACTION_MUTE),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val stopPi = PendingIntent.getService(
            this,
            3,
            Intent(this, N3k0ForegroundService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )

        val title = when {
            muted -> "N3K0 Voice · MUTED"
            bypassed -> "N3K0 Voice · A/B Bypass (Natural)"
            else -> "N3K0 Voice · LIVE"
        }

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_tile_prism)
            .setContentTitle(title)
            .setContentText(summary)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setContentIntent(openIntent)
            .addAction(0, if (bypassed) "Resume FX" else "A/B Bypass", bypassPi)
            .addAction(0, if (muted) "Unmute" else "Mute", mutePi)
            .addAction(0, "Stop", stopPi)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .build()
    }

    companion object {
        private const val TAG = "N3k0FgService"
        private const val CHANNEL_ID = "n3k0_live_audio"
        private const val NOTIF_ID = 4101
        private const val ACTION_BYPASS = "com.n3k0.voicechanger.action.BYPASS"
        private const val ACTION_MUTE = "com.n3k0.voicechanger.action.MUTE"
        private const val ACTION_STOP = "com.n3k0.voicechanger.action.STOP"
        private const val EXTRA_LIVE = "live"
        private const val EXTRA_BYPASSED = "bypassed"
        private const val EXTRA_MUTED = "muted"
        private const val EXTRA_SUMMARY = "summary"

        @Volatile
        private var runningInstance: N3k0ForegroundService? = null

        fun syncState(
            ctx: Context,
            live: Boolean,
            bypassed: Boolean,
            muted: Boolean,
            summary: String
        ) {
            val inst = runningInstance
            if (live && inst != null && inst.inForeground) {
                inst.updateNotificationInPlace(bypassed, muted, summary)
                return
            }
            val intent = Intent(ctx, N3k0ForegroundService::class.java).apply {
                putExtra(EXTRA_LIVE, live)
                putExtra(EXTRA_BYPASSED, bypassed)
                putExtra(EXTRA_MUTED, muted)
                putExtra(EXTRA_SUMMARY, summary)
            }
            if (live) {
                runCatching { ContextCompat.startForegroundService(ctx, intent) }
                    .onFailure { Log.w(TAG, "syncState startForegroundService rejected: ${it.message}") }
            } else {
                runCatching { ctx.stopService(intent) }
            }
        }
    }
}
