// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.bridge

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EmergencyCallGuardTest {

    @Test
    fun detectsGlobalEmergencyNumbersUnconditionally() {
        assertTrue(EmergencyCallGuard.isEmergencyNumber("911"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("112"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("999"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("000"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("110"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("111"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("119"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("190"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("192"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("193"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("10111"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("+911"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("0-112"))
        assertTrue(EmergencyCallGuard.isEmergencyNumber("9-911"))
    }

    @Test
    fun ignoresNormalPhoneNumbersAndBlankStrings() {
        assertFalse(EmergencyCallGuard.isEmergencyNumber(null))
        assertFalse(EmergencyCallGuard.isEmergencyNumber(""))
        assertFalse(EmergencyCallGuard.isEmergencyNumber("+1 555 123 4567"))
        assertFalse(EmergencyCallGuard.isEmergencyNumber("01701234567"))
        assertFalse(EmergencyCallGuard.isEmergencyNumber("1234567890"))
    }

    @Test
    fun failClosedTreatsNullOrTrueTelecomStateAsEmergency() {
        assertTrue(EmergencyCallGuard.isEmergencyFailClosedResult(true))
        assertTrue(EmergencyCallGuard.isEmergencyFailClosedResult(null))
        assertFalse(EmergencyCallGuard.isEmergencyFailClosedResult(false))
    }

    @Test
    fun emergencyLatchClearsOnlyWhenTelecomConfirmsFalseAndCallStateIdle() {
        assertTrue(
            CellularCallRedirector.canClearEmergencyLatch(
                telecomInEmergency = false,
                callState = android.telephony.TelephonyManager.CALL_STATE_IDLE
            )
        )
        assertFalse(
            CellularCallRedirector.canClearEmergencyLatch(
                telecomInEmergency = true,
                callState = android.telephony.TelephonyManager.CALL_STATE_IDLE
            )
        )
        assertFalse(
            CellularCallRedirector.canClearEmergencyLatch(
                telecomInEmergency = null,
                callState = android.telephony.TelephonyManager.CALL_STATE_IDLE
            )
        )
        assertFalse(
            CellularCallRedirector.canClearEmergencyLatch(
                telecomInEmergency = false,
                callState = android.telephony.TelephonyManager.CALL_STATE_OFFHOOK
            )
        )
    }
}
