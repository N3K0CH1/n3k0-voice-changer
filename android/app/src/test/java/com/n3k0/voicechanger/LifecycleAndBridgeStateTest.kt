// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger

import com.n3k0.voicechanger.adb.AdbBridgeManager
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Regression tests for Activity lifecycle bridge preservation (M1) and Wireless ADB
 * toggle restore guards during bridge re-spawn / hot-swap (M5).
 */
class LifecycleAndBridgeStateTest {

    @Test
    fun preserveBridgeOnlyWhenLiveAndConnectedOnConfigChangeOrBackgroundReclaim() {
        // Active UID 2000 bridge call survives rotation and OS background reclamation
        assertTrue(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = true,
                isFinishing = false,
                lastLiveState = true,
                bridgeConnected = true,
                hasActiveBridge = true
            )
        )
        // Rotation with isFinishing=true still preserves active bridge call
        assertTrue(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = true,
                isFinishing = true,
                lastLiveState = true,
                bridgeConnected = true,
                hasActiveBridge = true
            )
        )
        // Transient Binder ping hiccup during rotation still preserves when activeBridge != null
        assertTrue(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = true,
                isFinishing = false,
                lastLiveState = true,
                bridgeConnected = false,
                hasActiveBridge = true
            )
        )
        assertTrue(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = false,
                isFinishing = false,
                lastLiveState = true,
                bridgeConnected = true,
                hasActiveBridge = true
            )
        )

        // M1 regression guard: rotating while idle or on Standalone Tier 0 must NOT skip cleanup
        assertFalse(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = true,
                isFinishing = false,
                lastLiveState = false,
                bridgeConnected = true,
                hasActiveBridge = true
            )
        )
        assertFalse(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = true,
                isFinishing = false,
                lastLiveState = true,
                bridgeConnected = false,
                hasActiveBridge = false
            )
        )
        assertFalse(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = true,
                isFinishing = false,
                lastLiveState = false,
                bridgeConnected = false,
                hasActiveBridge = false
            )
        )

        // User-initiated finish (Back / swipe away) stops bridge cleanly
        assertFalse(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = false,
                isFinishing = true,
                lastLiveState = true,
                bridgeConnected = true,
                hasActiveBridge = true
            )
        )

        // Background reclamation with transient Binder ping hiccup still preserves active bridge
        assertTrue(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = false,
                isFinishing = false,
                lastLiveState = true,
                bridgeConnected = false,
                hasActiveBridge = true,
                liveIsBridge = true
            )
        )

        // Standalone live session with an idle/stale bridge handle must NOT preserve bridge
        assertFalse(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = true,
                isFinishing = false,
                lastLiveState = true,
                bridgeConnected = true,
                hasActiveBridge = true,
                liveIsBridge = false
            )
        )
        assertFalse(
            N3k0MainActivity.shouldPreserveBridgeOnDestroy(
                isChangingConfigurations = false,
                isFinishing = false,
                lastLiveState = true,
                bridgeConnected = true,
                hasActiveBridge = true,
                liveIsBridge = false
            )
        )
    }

    @Test
    fun tryRestoreFlagPreservesStateOnFailureAndClearsOnRetrySuccess() {
        val flag = AtomicBoolean(true)

        // SecurityException or false return must keep flag armed for subsequent retry
        assertFalse(AdbBridgeManager.tryRestoreFlag(flag) { false })
        assertTrue(flag.get())

        assertFalse(AdbBridgeManager.tryRestoreFlag(flag) { throw SecurityException("transient") })
        assertTrue(flag.get())

        // Once Settings.Global write succeeds, flag clears and further calls are no-ops
        assertTrue(AdbBridgeManager.tryRestoreFlag(flag) { true })
        assertFalse(flag.get())
        assertFalse(AdbBridgeManager.tryRestoreFlag(flag) { true })
    }

    @Test
    fun wirelessWifiRestoreSkippedMidSpawnAndAllowedAfterDeath() {
        // M5 regression guard: clearing an old wireless bridge while spawning its replacement
        // must NOT turn off adb_wifi_enabled mid-spawn.
        assertFalse(
            AdbBridgeManager.shouldRestoreAdbWifiOnClear(
                wasWirelessTier = true,
                isWirelessSpawning = true
            )
        )
        assertTrue(
            AdbBridgeManager.shouldRestoreAdbWifiOnClear(
                wasWirelessTier = true,
                isWirelessSpawning = false
            )
        )
        assertFalse(
            AdbBridgeManager.shouldRestoreAdbWifiOnClear(
                wasWirelessTier = false,
                isWirelessSpawning = false
            )
        )
        assertFalse(
            AdbBridgeManager.shouldRestoreAdbWifiOnClear(
                wasWirelessTier = false,
                isWirelessSpawning = true
            )
        )
    }

    @Test
    fun emitExternalActionQueuesWhenNativeLoadedButRustNotReady() {
        N3k0PlatformBridge.clearPendingExternalActionForTest()
        N3k0PlatformBridge.markNativeLoaded()
        N3k0PlatformBridge.markRustNotReady()
        N3k0PlatformBridge.emitExternalAction("bypass")
        N3k0PlatformBridge.emitExternalAction("mute")
        N3k0PlatformBridge.emitExternalAction("toggle")
        org.junit.Assert.assertEquals(
            listOf("bypass", "mute", "toggle"),
            N3k0PlatformBridge.peekPendingExternalActionsForTest()
        )
        N3k0PlatformBridge.clearPendingExternalActionForTest()
        N3k0PlatformBridge.markNativeDestroyed()
    }
}
