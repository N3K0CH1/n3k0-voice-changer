// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.Handler
import android.os.Looper
import androidx.core.app.RemoteInput
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Receives the 6-digit Wireless Debugging pairing code directly from the notification
 * shade's inline `RemoteInput` bar so users never have to split-screen or leave Settings.
 * Uses `goAsync()` with a 7.5-second safety cap so Android 14–16 never hits the 10-second
 * foreground broadcast ANR watchdog even if `pm grant` or mDNS stalls.
 */
class PairingReplyReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val results = RemoteInput.getResultsFromIntent(intent) ?: return
        val code = results.getCharSequence(KEY_PAIRING_CODE)?.toString()?.trim().orEmpty()
        AdbBridgeManager.init(context.applicationContext)
        if (code.isEmpty()) {
            // Re-post notification so Android's inline RemoteInput spinner clears immediately
            AdbBridgeManager.showPairingNotification("Enter the 6-digit pairing code")
            return
        }

        val pending = goAsync()
        val finished = AtomicBoolean(false)
        val finishOnce = {
            if (finished.compareAndSet(false, true)) {
                runCatching { pending.finish() }
            }
        }
        val mainHandler = Handler(Looper.getMainLooper())
        val timeoutRunnable = Runnable { finishOnce() }
        mainHandler.postDelayed(timeoutRunnable, 7_500L)

        AdbBridgeManager.submitPairingCode(code) {
            mainHandler.removeCallbacks(timeoutRunnable)
            finishOnce()
        }
    }

    companion object {
        const val KEY_PAIRING_CODE = "n3k0_pairing_code"
    }
}
