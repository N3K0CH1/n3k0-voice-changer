// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger

import android.app.PendingIntent
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService
import com.n3k0.voicechanger.adb.AdbBridgeManager

/**
 * Android Quick Settings Tile allowing instant Live / A/B Bypass / Mute toggling from
 * the notification shade while inside Discord, WhatsApp, or games.
 */
class N3k0QuickTileService : TileService() {

    override fun onStartListening() {
        super.onStartListening()
        activeTileRef = java.lang.ref.WeakReference(this)
        refreshTile()
    }

    override fun onStopListening() {
        if (activeTileRef?.get() === this) {
            activeTileRef = null
        }
        super.onStopListening()
    }

    override fun onClick() {
        super.onClick()
        if (isLocked) {
            unlockAndRun { handleTileClick() }
        } else {
            handleTileClick()
        }
    }

    private fun handleTileClick() {
        // Android 14-16 requires a foreground Activity launch before starting a microphone FGS
        // in standalone mode; if native is not loaded yet, also launch N3k0MainActivity.
        val needsForegroundLaunch = !N3k0PlatformBridge.isNativeReady() ||
            (!N3k0PlatformBridge.lastLiveState &&
                !AdbBridgeManager.isBridgeConnected() &&
                Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE)

        if (needsForegroundLaunch) {
            if (!N3k0PlatformBridge.lastLiveState) {
                N3k0PlatformBridge.queueExternalActionForResume("toggle_live")
            }
            launchMainActivity()
            return
        }

        if (!N3k0PlatformBridge.lastLiveState) {
            N3k0PlatformBridge.emitExternalAction("toggle_live")
        } else if (N3k0PlatformBridge.lastMutedState) {
            // When tile displays "Muted", tapping unmutes instead of toggling A/B bypass underneath.
            N3k0PlatformBridge.emitExternalAction("toggle_mute")
        } else {
            // Cycle Live -> A/B Bypass -> Live when tapped quickly in a call
            N3k0PlatformBridge.emitExternalAction("toggle_bypass")
        }
        refreshTile()
    }

    private fun launchMainActivity() {
        val launch = packageManager.getLaunchIntentForPackage(packageName)
            ?.addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
            ?: return
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
            val pi = PendingIntent.getActivity(
                this,
                0,
                launch,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
            )
            startActivityAndCollapse(pi)
        } else {
            @Suppress("DEPRECATION")
            startActivityAndCollapse(launch)
        }
    }

    private fun refreshTile() {
        val tile = qsTile ?: return
        val live = N3k0PlatformBridge.lastLiveState
        val bypassed = N3k0PlatformBridge.lastBypassedState
        val muted = N3k0PlatformBridge.lastMutedState

        tile.state = when {
            live && !bypassed && !muted -> Tile.STATE_ACTIVE
            else -> Tile.STATE_INACTIVE
        }
        tile.label = "N3K0 Voice"
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            tile.subtitle = when {
                !live -> "Tap to go live"
                muted -> "Muted"
                bypassed -> "A/B Bypass"
                else -> "Live"
            }
        }
        tile.updateTile()
    }

    companion object {
        @Volatile
        private var activeTileRef: java.lang.ref.WeakReference<N3k0QuickTileService>? = null

        fun requestSync(ctx: Context) {
            activeTileRef?.get()?.let { svc ->
                runCatching { svc.refreshTile() }
            }
            runCatching {
                requestListeningState(ctx, ComponentName(ctx, N3k0QuickTileService::class.java))
            }
        }
    }
}
