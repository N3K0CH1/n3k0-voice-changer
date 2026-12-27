// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.app.job.JobInfo
import android.app.job.JobScheduler
import android.content.BroadcastReceiver
import android.content.ComponentName
import android.content.Context
import android.content.Intent
import android.net.NetworkCapabilities
import android.net.NetworkRequest
import android.util.Log

/**
 * Schedules `BootBridgeJobService` (`TRANSPORT_WIFI`) after device reboot or app update
 * so the `UID 2000` Virtual Mic Bridge reconnects cleanly once Wi-Fi comes up without being
 * frozen mid-flight by Android 14–16 cgroup v2 broadcast limits.
 */
class BootAutoStartReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val action = intent.action ?: return
        if (action != Intent.ACTION_BOOT_COMPLETED && action != Intent.ACTION_MY_PACKAGE_REPLACED) {
            return
        }
        val appCtx = context.applicationContext
        AdbBridgeManager.init(appCtx)
        if (!AdbBridgeManager.shouldAutoStartOnBoot()) {
            return
        }

        val scheduler = appCtx.getSystemService(Context.JOB_SCHEDULER_SERVICE) as? JobScheduler ?: return
        val wifiRequest = NetworkRequest.Builder()
            .addTransportType(NetworkCapabilities.TRANSPORT_WIFI)
            .build()
        val job = JobInfo.Builder(
            BootBridgeJobService.JOB_ID,
            ComponentName(appCtx, BootBridgeJobService::class.java)
        )
            .setRequiredNetwork(wifiRequest)
            .setBackoffCriteria(10_000L, JobInfo.BACKOFF_POLICY_EXPONENTIAL)
            .build()

        val rc = runCatching { scheduler.schedule(job) }.getOrDefault(JobScheduler.RESULT_FAILURE)
        Log.i(TAG, "Scheduled BootBridgeJobService for Wi-Fi reconnect (rc=$rc)")
    }

    companion object {
        private const val TAG = "BootAutoStart"
    }
}
