// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.bridge

import android.content.Context
import android.telecom.TelecomManager
import android.telephony.TelephonyManager

/**
 * Unconditional Emergency Call Hard-Bypass Guard for Experimental Cellular Call Mode
 * and active UID 2000 virtual mic sessions.
 * Whenever an emergency number is dialed or `TelecomManager.isInEmergencyCall()` reports
 * an active emergency session (911, 112, 999, 000, 110, 111, 119, 190, 192, 193, 10111, etc.),
 * N3K0 MUST immediately disengage ALL audio redirection and restore untouched physical mic audio.
 */
object EmergencyCallGuard {
    private val EMERGENCY_NUMBERS = setOf(
        "911", "112", "999", "000", "110", "111", "113", "114", "115", "117", "118", "119",
        "190", "192", "193", "991", "993", "995", "997", "998",
        "100", "101", "102", "108", "120", "122", "133", "144",
        "15", "17", "18", "08", "060", "10111", "10177"
    )

    fun isEmergencyNumber(rawNumber: String?, tm: TelephonyManager? = null): Boolean {
        if (rawNumber.isNullOrBlank()) return false
        val digits = rawNumber.filter { it.isDigit() }
        if (digits.isEmpty()) return false
        if (digits in EMERGENCY_NUMBERS) return true
        // Strip leading international/carrier prefixes if 3-digit emergency core matches
        if (digits.length == 4 && (digits.startsWith("0") || digits.startsWith("9")) &&
            digits.substring(1) in EMERGENCY_NUMBERS
        ) {
            return true
        }
        if (tm != null) {
            val sysFlag = runCatching { tm.isEmergencyNumber(rawNumber) }.getOrDefault(false)
            if (sysFlag) return true
        }
        return false
    }

    /**
     * Queries `TelecomManager.isInEmergencyCall()` (available to UID 2000 `com.android.shell`
     * via `READ_ACTIVE_EMERGENCY_SESSION` / `MODIFY_PHONE_STATE`). Returns `null` if unavailable.
     */
    fun queryInEmergencyCall(context: Context): Boolean? {
        return runCatching {
            val telecom = context.getSystemService(Context.TELECOM_SERVICE) as? TelecomManager
                ?: return@runCatching null
            TelecomManager::class.java.getMethod("isInEmergencyCall").invoke(telecom) as? Boolean
        }.getOrNull()
    }

    fun isInEmergencyCall(context: Context): Boolean {
        return queryInEmergencyCall(context) == true
    }

    /** Pure fail-closed predicate: `null` (Telecom unavailable) or `true` both disengage redirect. */
    internal fun isEmergencyFailClosedResult(telecomResult: Boolean?): Boolean {
        return telecomResult != false
    }

    /** Fail-closed variant: returns `true` when Telecom reports active emergency OR is unavailable (`null`). */
    fun isEmergencyFailClosed(context: Context): Boolean {
        return isEmergencyFailClosedResult(queryInEmergencyCall(context))
    }
}
