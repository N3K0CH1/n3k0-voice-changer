// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.content.Context
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.net.wifi.WifiManager
import android.os.Build
import android.util.Log
import androidx.annotation.RequiresApi
import java.net.InetAddress
import java.net.NetworkInterface
import java.util.ArrayDeque
import java.util.HashMap
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean

/**
 * Discovers local Android Wireless Debugging mDNS services:
 *  - `_adb-tls-pairing._tcp.` (temporary pairing port shown in Wireless Debugging settings)
 *  - `_adb-tls-connect._tcp.` (active Wireless Debugging daemon port)
 *
 * Uses Android 14+ `registerServiceInfoCallback` (with serialized `resolveService` queue fallback
 * on Android 10–13) and matches BOTH IPv4 and IPv6 local interface raw address bytes so we handle
 * dual-stack Wi-Fi cleanly while NEVER connecting to another device on the same LAN!
 */
class AdbMdnsDiscovery(
    private val ctx: Context,
    private val serviceType: String,
    private val onEndpointFound: (host: String, port: Int) -> Unit,
    private val onServiceLostCallback: (() -> Unit)? = null
) {
    private val nsd = ctx.getSystemService(Context.NSD_SERVICE) as NsdManager
    private val running = AtomicBoolean(false)
    private var multicastLock: WifiManager.MulticastLock? = null
    private val lockObj = Any()

    // API 34+ ServiceInfoCallbacks deduplicated by serviceName for clean unregistration on stop()
    private val activeInfoCallbacks = HashMap<String, Any>()
    private val callbackExec = Executors.newSingleThreadExecutor { r ->
        Thread(r, "n3k0-mdns-cb").apply { isDaemon = true }
    }

    // Legacy API <34 serialized resolve queue (prevents FAILURE_ALREADY_ACTIVE)
    private val legacyQueue = ArrayDeque<Pair<NsdServiceInfo, Int>>()
    private var legacyResolving = false
    @Volatile
    private var localServiceName: String? = null

    private val discoveryListener = object : NsdManager.DiscoveryListener {
        override fun onStartDiscoveryFailed(type: String?, errorCode: Int) {
            Log.w(TAG, "NSD start failed ($type): code=$errorCode")
            running.set(false)
            releaseMulticastLock()
        }

        override fun onStopDiscoveryFailed(type: String?, errorCode: Int) {
            running.set(false)
            releaseMulticastLock()
        }

        override fun onDiscoveryStarted(type: String?) {
            Log.i(TAG, "NSD discovery started for $type")
        }

        override fun onDiscoveryStopped(type: String?) {
            running.set(false)
            releaseMulticastLock()
        }

        override fun onServiceFound(serviceInfo: NsdServiceInfo) {
            if (!running.get()) return
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                registerApi34ServiceCallback(serviceInfo)
            } else {
                enqueueLegacyResolve(serviceInfo)
            }
        }

        override fun onServiceLost(serviceInfo: NsdServiceInfo) {
            if (!running.get()) return
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                val key = serviceInfo.serviceName.orEmpty()
                val removed = synchronized(lockObj) { activeInfoCallbacks.remove(key) }
                if (removed != null) {
                    runCatching {
                        nsd.unregisterServiceInfoCallback(removed as NsdManager.ServiceInfoCallback)
                    }
                }
            }
            // Only clear local endpoint when the lost service actually matches this device's resolved service
            val knownLocal = localServiceName
            if (knownLocal != null && serviceInfo.serviceName == knownLocal) {
                localServiceName = null
                onServiceLostCallback?.invoke()
            }
        }
    }

    @RequiresApi(Build.VERSION_CODES.UPSIDE_DOWN_CAKE)
    private fun registerApi34ServiceCallback(serviceInfo: NsdServiceInfo) {
        val key = serviceInfo.serviceName.orEmpty()
        lateinit var cb: NsdManager.ServiceInfoCallback
        cb = object : NsdManager.ServiceInfoCallback {
            @Volatile
            private var matchedLocal = false

            override fun onServiceInfoCallbackRegistrationFailed(errorCode: Int) {
                Log.w(TAG, "NSD ServiceInfoCallback registration failed: code=$errorCode")
                synchronized(lockObj) {
                    if (activeInfoCallbacks[key] === cb) {
                        activeInfoCallbacks.remove(key)
                    }
                }
            }

            override fun onServiceUpdated(info: NsdServiceInfo) {
                if (!running.get()) return
                val port = info.port
                if (port <= 0) return
                val addrs = info.hostAddresses
                if (addrs.any { isLocalDeviceAddress(it) }) {
                    matchedLocal = true
                    localServiceName = info.serviceName
                    Log.i(TAG, "Discovered local $serviceType at 127.0.0.1:$port (API 34+)")
                    onEndpointFound("127.0.0.1", port)
                }
            }

            override fun onServiceLost() {
                if (!running.get() || !matchedLocal) return
                matchedLocal = false
                localServiceName = null
                onServiceLostCallback?.invoke()
            }

            override fun onServiceInfoCallbackUnregistered() = Unit
        }
        synchronized(lockObj) {
            if (!running.get() || callbackExec.isShutdown) return
            // Keep an already-registered callback intact on duplicate onServiceFound so an async
            // registration failure on a replacement can never leave this service unobserved.
            if (activeInfoCallbacks.containsKey(key)) return
            val regOk = runCatching {
                nsd.registerServiceInfoCallback(serviceInfo, callbackExec, cb)
                true
            }.onFailure {
                Log.w(TAG, "registerServiceInfoCallback failed: ${it.message}")
            }.getOrDefault(false)
            if (regOk) {
                activeInfoCallbacks[key] = cb
            }
        }
    }

    private fun enqueueLegacyResolve(info: NsdServiceInfo) {
        synchronized(lockObj) {
            if (!running.get()) return
            legacyQueue.addLast(info to 0)
            if (!legacyResolving) {
                drainNextLegacyResolveLocked()
            }
        }
    }

    private fun drainNextLegacyResolveLocked() {
        while (true) {
            if (!running.get()) {
                legacyQueue.clear()
                legacyResolving = false
                return
            }
            val next = legacyQueue.pollFirst()
            if (next == null) {
                legacyResolving = false
                return
            }
            val (serviceInfo, attempt) = next
            legacyResolving = true
            val dispatched = runCatching {
                @Suppress("DEPRECATION")
                nsd.resolveService(serviceInfo, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(info: NsdServiceInfo?, errorCode: Int) {
                        Log.w(TAG, "NSD resolve failed: code=$errorCode (attempt=$attempt)")
                        if (errorCode == NsdManager.FAILURE_ALREADY_ACTIVE &&
                            info != null &&
                            attempt < 3 &&
                            running.get() &&
                            !callbackExec.isShutdown
                        ) {
                            val scheduled = runCatching {
                                callbackExec.execute {
                                    runCatching { Thread.sleep(150) }
                                    synchronized(lockObj) {
                                        if (running.get()) legacyQueue.addLast(info to (attempt + 1))
                                        drainNextLegacyResolveLocked()
                                    }
                                }
                                true
                            }.getOrDefault(false)
                            if (!scheduled) {
                                synchronized(lockObj) { drainNextLegacyResolveLocked() }
                            }
                        } else {
                            synchronized(lockObj) { drainNextLegacyResolveLocked() }
                        }
                    }

                    override fun onServiceResolved(info: NsdServiceInfo) {
                        if (running.get()) {
                            @Suppress("DEPRECATION")
                            val hostAddr = info.host
                            val port = info.port
                            if (hostAddr != null && port > 0 && isLocalDeviceAddress(hostAddr)) {
                                localServiceName = info.serviceName
                                Log.i(TAG, "Discovered local $serviceType at 127.0.0.1:$port (via ${hostAddr.hostAddress})")
                                onEndpointFound("127.0.0.1", port)
                            }
                        }
                        synchronized(lockObj) { drainNextLegacyResolveLocked() }
                    }
                })
                true
            }.getOrDefault(false)
            if (dispatched) return
            // Dispatch failed synchronously — continue draining remaining queued services
        }
    }

    fun start() {
        synchronized(lockObj) {
            if (callbackExec.isShutdown) return
            if (!running.compareAndSet(false, true)) return
            runCatching {
                val wm = ctx.applicationContext.getSystemService(Context.WIFI_SERVICE) as? WifiManager
                multicastLock = wm?.createMulticastLock("n3k0_adb_mdns")?.apply {
                    setReferenceCounted(false)
                    acquire()
                }
                nsd.discoverServices(serviceType, NsdManager.PROTOCOL_DNS_SD, discoveryListener)
            }.onFailure {
                Log.w(TAG, "NSD start error: ${it.message}")
                running.set(false)
                releaseMulticastLock()
            }
        }
    }

    fun stop() {
        val wasRunning: Boolean
        synchronized(lockObj) {
            wasRunning = running.getAndSet(false)
            if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.UPSIDE_DOWN_CAKE) {
                for (cb in activeInfoCallbacks.values) {
                    runCatching {
                        nsd.unregisterServiceInfoCallback(cb as NsdManager.ServiceInfoCallback)
                    }
                }
                activeInfoCallbacks.clear()
            }
            legacyQueue.clear()
            legacyResolving = false
            localServiceName = null
        }
        if (wasRunning) {
            runCatching { nsd.stopServiceDiscovery(discoveryListener) }
        }
        releaseMulticastLock()
        runCatching { callbackExec.shutdownNow() }
    }

    private fun releaseMulticastLock() {
        synchronized(lockObj) {
            runCatching {
                multicastLock?.let { if (it.isHeld) it.release() }
            }
            multicastLock = null
        }
    }

    /**
     * Matches both IPv4 and IPv6 local device addresses by raw address bytes.
     * Deliberately rejects loopback-only mDNS answers (e.g. a rogue LAN peer spoofing 127.0.0.1)
     * so we ONLY trust services advertising a real local non-loopback interface address!
     */
    private fun isLocalDeviceAddress(resolved: InetAddress): Boolean {
        if (resolved.isLoopbackAddress) return false
        val targetBytes = resolved.address
        return runCatching {
            val ifaces = NetworkInterface.getNetworkInterfaces() ?: return false
            while (ifaces.hasMoreElements()) {
                val nif = ifaces.nextElement()
                if (nif.isLoopback || !nif.isUp) continue
                val addrs = nif.inetAddresses
                while (addrs.hasMoreElements()) {
                    val ia = addrs.nextElement()
                    if (!ia.isLoopbackAddress && ia.address.contentEquals(targetBytes)) {
                        return true
                    }
                }
            }
            false
        }.getOrDefault(false)
    }

    companion object {
        private const val TAG = "AdbMdnsDiscovery"
        const val TYPE_PAIRING = "_adb-tls-pairing._tcp."
        const val TYPE_CONNECT = "_adb-tls-connect._tcp."
    }
}
