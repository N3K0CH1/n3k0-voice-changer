// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.util.Log
import java.io.ByteArrayOutputStream
import java.io.DataInputStream
import java.io.DataOutputStream
import java.io.IOException
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import javax.net.ssl.SSLSocket

/**
 * Minimal pure-Kotlin ADB TLS 1.3 Client (`_adb-tls-connect._tcp`) for executing shell
 * commands locally (`pm grant WRITE_SECURE_SETTINGS`, launching `UID 2000` `BridgeMain` via
 * `app_process`) with zero bundled `adb` binary. Enforces mandatory TLS 1.3 upgrade.
 */
class AdbClient(private val keyStore: AdbKeyStore) {

    data class AdbPacket(
        val command: Int,
        val arg0: Int,
        val arg1: Int,
        val data: ByteArray
    )

    private var socket: Socket? = null
    private var inp: DataInputStream? = null
    private var out: DataOutputStream? = null
    private var maxPayload: Int = 65536
    private var nextLocalId: Int = 1

    fun connectTls(host: String, port: Int): Boolean {
        try {
            val raw = Socket()
            socket = raw
            raw.connect(InetSocketAddress(host, port), 5_000)
            raw.soTimeout = 10_000
            raw.tcpNoDelay = true
            inp = DataInputStream(raw.inputStream)
            out = DataOutputStream(raw.outputStream)

            // 1. Send CNXN; Android Wireless Debugging MUST reply with A_STLS to upgrade to TLS 1.3
            writePacket(A_CNXN, A_VERSION, MAX_DATA, "host::n3k0-android\u0000".toByteArray(Charsets.UTF_8))

            var tlsUpgraded = false
            while (true) {
                val pkt = readPacket()
                when (pkt.command) {
                    A_STLS -> {
                        if (tlsUpgraded) {
                            Log.w(TAG, "Rejected repeated A_STLS packet")
                            close()
                            return false
                        }
                        writePacket(A_STLS, A_STLS_VERSION, 0, ByteArray(0))
                        val sslCtx = keyStore.createTlsContext()
                        val ssl = sslCtx.socketFactory.createSocket(raw, host, port, true) as SSLSocket
                        socket = ssl
                        ssl.enabledProtocols = arrayOf("TLSv1.3")
                        ssl.startHandshake()
                        inp = DataInputStream(ssl.inputStream)
                        out = DataOutputStream(ssl.outputStream)
                        tlsUpgraded = true
                    }
                    A_CNXN -> {
                        if (!tlsUpgraded) {
                            Log.w(TAG, "Rejected plaintext ADB CNXN downgrade without TLS 1.3")
                            close()
                            return false
                        }
                        maxPayload = pkt.arg1.coerceIn(4096, MAX_DATA)
                        Log.i(TAG, "ADB TLS connected (maxPayload=$maxPayload)")
                        return true
                    }
                    else -> {
                        Log.w(TAG, "Unexpected ADB handshake cmd=0x${pkt.command.toString(16)}")
                        close()
                        return false
                    }
                }
            }
        } catch (e: Exception) {
            Log.e(TAG, "ADB TLS connect failed: ${e.message}", e)
            close()
            return false
        }
    }

    /** Executes an ADB shell command (`shell:<cmd>`) and returns combined stdout/stderr. */
    fun execShell(command: String, timeoutMs: Int = 12_000): String {
        val sock = socket ?: throw IOException("Not connected")
        try {
            sock.soTimeout = timeoutMs
            val localId = nextLocalId++
            val dest = "shell:$command\u0000".toByteArray(Charsets.UTF_8)
            writePacket(A_OPEN, localId, 0, dest)

            var remoteId = 0
            val output = ByteArrayOutputStream()
            while (true) {
                val pkt = readPacket()
                when (pkt.command) {
                    A_OKAY -> {
                        if (pkt.arg1 == localId) {
                            remoteId = pkt.arg0
                        }
                    }
                    A_WRTE -> {
                        if (pkt.arg1 == localId) {
                            if (remoteId == 0) remoteId = pkt.arg0
                            output.write(pkt.data)
                            writePacket(A_OKAY, localId, remoteId, ByteArray(0))
                        }
                    }
                    A_CLSE -> {
                        if (pkt.arg1 == localId) {
                            if (remoteId == 0 && output.size() == 0) {
                                throw IOException("ADB server rejected A_OPEN stream for shell command")
                            }
                            if (remoteId != 0) {
                                runCatching { writePacket(A_CLSE, localId, remoteId, ByteArray(0)) }
                            }
                            break
                        }
                    }
                }
            }
            return output.toString(Charsets.UTF_8.name())
        } catch (e: IOException) {
            // Never leave a desynchronized TLS stream open after timeout/framing failure
            close()
            throw e
        }
    }

    fun close() {
        runCatching { socket?.close() }
        socket = null
        inp = null
        out = null
    }

    private fun writePacket(command: Int, arg0: Int, arg1: Int, data: ByteArray) {
        val o = out ?: throw IOException("Stream closed")
        if (data.size > maxPayload) {
            throw IOException("ADB packet payload ${data.size} exceeds maxPayload $maxPayload")
        }
        var sum = 0
        for (b in data) sum += (b.toInt() and 0xFF)
        val hdr = ByteBuffer.allocate(24).order(ByteOrder.LITTLE_ENDIAN)
        hdr.putInt(command)
        hdr.putInt(arg0)
        hdr.putInt(arg1)
        hdr.putInt(data.size)
        hdr.putInt(sum)
        hdr.putInt(command xor -1)
        o.write(hdr.array())
        if (data.isNotEmpty()) {
            o.write(data)
        }
        o.flush()
    }

    private fun readPacket(): AdbPacket {
        val i = inp ?: throw IOException("Stream closed")
        val hdr = ByteArray(24)
        i.readFully(hdr)
        val bb = ByteBuffer.wrap(hdr).order(ByteOrder.LITTLE_ENDIAN)
        val cmd = bb.int
        val arg0 = bb.int
        val arg1 = bb.int
        val len = bb.int
        bb.int // checksum (unused on TLS / protocol v1.0.0.1+)
        val magic = bb.int
        if (magic != (cmd xor -1) || len < 0 || len > MAX_DATA * 2) {
            throw IOException("Invalid ADB packet header (cmd=0x${cmd.toString(16)}, len=$len)")
        }
        val data = ByteArray(len)
        if (len > 0) {
            i.readFully(data)
        }
        return AdbPacket(cmd, arg0, arg1, data)
    }

    companion object {
        private const val TAG = "AdbClient"
        private const val A_CNXN = 0x4e584e43 // "CNXN"
        private const val A_STLS = 0x534c5453 // "STLS"
        private const val A_OPEN = 0x4e45504f // "OPEN"
        private const val A_OKAY = 0x59414b4f // "OKAY"
        private const val A_CLSE = 0x45534c43 // "CLSE"
        private const val A_WRTE = 0x45545257 // "WRTE"
        private const val A_VERSION = 0x01000001
        private const val A_STLS_VERSION = 0x01000000
        private const val MAX_DATA = 1024 * 1024
    }
}
