// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.content.ContentProvider
import android.content.ContentValues
import android.database.Cursor
import android.net.Uri
import android.os.Binder
import android.os.Bundle
import android.os.Process
import android.util.Log
import com.n3k0.voicechanger.bridge.IN3k0AudioBridge

/**
 * Authenticated Binder handoff endpoint allowing our spawned `UID 2000` (`app_process`)
 * `BridgeMain` server to deliver its live `IN3k0AudioBridge` Binder directly into the app,
 * receiving back our live `EXTRA_CLIENT_TOKEN` so the bridge binds `linkToDeath` for crash safety.
 *
 * Security boundary:
 *  1. Strictly enforces `Binder.getCallingUid() == Process.SHELL_UID (2000)` (or root `0`).
 *  2. Requires the 256-bit one-time expiring cryptographic `sessionToken` generated immediately
 *     prior to spawning `app_process`.
 *  3. Verifies `binder.interfaceDescriptor == IN3k0AudioBridge.DESCRIPTOR`.
 */
class BridgeHandoffProvider : ContentProvider() {

    override fun onCreate(): Boolean = true

    override fun call(method: String, arg: String?, extras: Bundle?): Bundle? {
        if (method != METHOD_REGISTER_BRIDGE) return null
        val callingUid = Binder.getCallingUid()
        if (callingUid != Process.SHELL_UID && callingUid != 0) {
            Log.w(TAG, "Rejected bridge handoff from untrusted UID=$callingUid")
            return null
        }
        val token = arg ?: return null
        val binder = extras?.getBinder(EXTRA_BRIDGE_BINDER) ?: return null
        // Verify one-time cryptographic token & TTL BEFORE touching any IPC method on the untrusted binder!
        if (!AdbBridgeManager.verifyAndAcceptHandoff(token, binder)) {
            Log.w(TAG, "Rejected bridge handoff: invalid, expired, or unexpected binder")
            return null
        }
        return Bundle().apply {
            putBoolean("accepted", true)
            putBinder(EXTRA_CLIENT_TOKEN, AdbBridgeManager.clientDeathToken)
        }
    }

    override fun query(
        uri: Uri,
        projection: Array<out String>?,
        selection: String?,
        selectionArgs: Array<out String>?,
        sortOrder: String?
    ): Cursor? = null

    override fun getType(uri: Uri): String? = null
    override fun insert(uri: Uri, values: ContentValues?): Uri? = null
    override fun delete(uri: Uri, selection: String?, selectionArgs: Array<out String>?): Int = 0
    override fun update(
        uri: Uri,
        values: ContentValues?,
        selection: String?,
        selectionArgs: Array<out String>?
    ): Int = 0

    companion object {
        private const val TAG = "BridgeHandoff"
        const val METHOD_REGISTER_BRIDGE = "register_bridge"
        const val EXTRA_BRIDGE_BINDER = "bridge"
        const val EXTRA_CLIENT_TOKEN = "client_token"
    }
}
