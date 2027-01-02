// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.app.job.JobParameters
import android.app.job.JobService
import android.util.Log
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Runs post-reboot Wireless Debugging bridge reconnect synchronously inside a `JobService`
 * once Wi-Fi (`NETWORK_TYPE_UNMETERED`) is active, guaranteeing `adb_wifi_enabled = 0`
 * cleanup always executes without broadcast-receiver freezing.
 */
class BootBridgeJobService : JobService() {

    private val cancelled = AtomicBoolean(false)
    private var worker: Thread? = null

    override fun onStartJob(params: JobParameters): Boolean {
        cancelled.set(false)
        val appCtx = applicationContext
        AdbBridgeManager.init(appCtx)
        if (!AdbBridgeManager.shouldAutoStartOnBoot()) {
            return false
        }

        worker = Thread({
            var retry = false
            try {
                Log.i(TAG, "Wi-Fi ready — running post-reboot Virtual Mic Bridge auto-start")
                AdbBridgeManager.reconnectBridgeBlocking()
                val prefs = appCtx.getSharedPreferences(PREFS_BOOT, MODE_PRIVATE)
                if (AdbBridgeManager.isBridgeConnected()) {
                    prefs.edit().putInt(KEY_RETRIES, 0).apply()
                } else {
                    val attempts = prefs.getInt(KEY_RETRIES, 0) + 1
                    if (attempts < MAX_RETRIES) {
                        prefs.edit().putInt(KEY_RETRIES, attempts).apply()
                        retry = true
                    } else {
                        prefs.edit().putInt(KEY_RETRIES, 0).apply()
                    }
                }
            } catch (t: Throwable) {
                Log.w(TAG, "BootBridgeJobService error: ${t.message}")
            } finally {
                if (!cancelled.get()) {
                    jobFinished(params, retry)
                }
            }
        }, "n3k0-boot-bridge").apply {
            isDaemon = true
            start()
        }
        return true
    }

    override fun onStopJob(params: JobParameters): Boolean {
        cancelled.set(true)
        worker?.interrupt()
        // Synchronously restore adb_wifi_enabled = 0 only if no bridge is connected/active and
        // none is actively mid-spawn, so a transient ping blip never SIGKILLs a live BridgeMain.
        val connectedOrActive =
            AdbBridgeManager.isBridgeConnected() || AdbBridgeManager.hasActiveBridge()
        if (!connectedOrActive && !AdbBridgeManager.isWirelessSpawning()) {
            AdbBridgeManager.restoreAdbWifiIfToggled()
        }
        val prefs = applicationContext.getSharedPreferences(PREFS_BOOT, MODE_PRIVATE)
        val attempts = prefs.getInt(KEY_RETRIES, 0)
        return !connectedOrActive && attempts < MAX_RETRIES
    }

    companion object {
        private const val TAG = "BootBridgeJob"
        private const val PREFS_BOOT = "n3k0_boot_job"
        private const val KEY_RETRIES = "retry_count"
        private const val MAX_RETRIES = 3
        const val JOB_ID = 4109
    }
}
