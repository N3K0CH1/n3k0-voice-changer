// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger

import android.app.Application
import android.os.Build
import android.util.Log
import org.conscrypt.Conscrypt
import org.lsposed.hiddenapibypass.HiddenApiBypass
import java.security.Security

class N3k0Application : Application() {
    override fun onCreate() {
        super.onCreate()
        instance = this

        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.P) {
            runCatching { HiddenApiBypass.addHiddenApiExemptions("") }
                .onFailure { Log.w(TAG, "HiddenApiBypass init warning: ${it.message}") }
        }

        // Install Conscrypt provider for TLS 1.3 + RFC 5705 keying material export (Wireless ADB)
        runCatching {
            if (Security.getProvider("Conscrypt") == null) {
                Security.insertProviderAt(Conscrypt.newProvider(), 1)
            }
        }.onFailure { Log.w(TAG, "Conscrypt init warning: ${it.message}") }

        N3k0PlatformBridge.initApplication(this)
    }

    companion object {
        private const val TAG = "N3k0App"
        @Volatile
        lateinit var instance: N3k0Application
            private set
    }
}
