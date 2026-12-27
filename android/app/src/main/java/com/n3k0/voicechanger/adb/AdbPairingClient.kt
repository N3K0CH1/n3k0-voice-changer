// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.util.Log
import org.conscrypt.Conscrypt
import java.io.DataInputStream
import java.io.DataOutputStream
import java.net.InetSocketAddress
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import javax.net.ssl.SSLSocket

/**
 * Native Android 11–16 Wireless Debugging Pairing Client (`_adb-tls-pairing._tcp`).
 * Performs TLS 1.3 + RFC 5705 keying material export (`"adb-label\0"`) + BoringSSL SPAKE2 +
 * AES-128-GCM `PeerInfo` exchange without bundling any `adb` executable.
 */
class AdbPairingClient(
    private val keyStore: AdbKeyStore
) {
    sealed class PairingResult {
        data class Success(val deviceGuid: String) : PairingResult()
        data class Failure(val reason: String) : PairingResult()
    }

    fun pair(host: String, port: Int, pairingCode: String): PairingResult {
        val trimmedCode = pairingCode.filter { it.isDigit() }
        if (trimmedCode.length != 6) {
            return PairingResult.Failure("Pairing code must be 6 digits")
        }

        var rawSocket: Socket? = null
        var sslSocket: SSLSocket? = null
        return try {
            val raw = Socket()
            rawSocket = raw
            raw.connect(InetSocketAddress(host, port), 5_000)
            raw.soTimeout = 10_000
            raw.tcpNoDelay = true

            val sslCtx = keyStore.createTlsContext()
            sslSocket = sslCtx.socketFactory.createSocket(raw, host, port, true) as SSLSocket
            sslSocket.enabledProtocols = arrayOf("TLSv1.3")
            sslSocket.startHandshake()

            // AOSP `tls_connection.cpp` passes `sizeof("adb-label")` == 10 (including NUL!)
            val exportedKey = Conscrypt.exportKeyingMaterial(
                sslSocket,
                "adb-label\u0000",
                null,
                64
            ) ?: return PairingResult.Failure("TLS keying material export unavailable")

            val pinBytes = trimmedCode.toByteArray(Charsets.UTF_8)
            val combinedPassword = ByteArray(pinBytes.size + exportedKey.size)
            System.arraycopy(pinBytes, 0, combinedPassword, 0, pinBytes.size)
            System.arraycopy(exportedKey, 0, combinedPassword, pinBytes.size, exportedKey.size)

            val inp = DataInputStream(sslSocket.inputStream)
            val out = DataOutputStream(sslSocket.outputStream)

            // 1. SPAKE2 message exchange
            val spake = Spake2(
                Spake2.Role.CLIENT_ALICE,
                Spake2.ADB_CLIENT_NAME,
                Spake2.ADB_SERVER_NAME
            )
            val myMsg = spake.generateMessage(combinedPassword)
            writePacket(out, TYPE_SPAKE2_MSG, myMsg)

            val (peerType, peerMsg) = readPacket(inp)
                ?: return PairingResult.Failure("Connection closed during SPAKE2 handshake")
            if (peerType != TYPE_SPAKE2_MSG) {
                return PairingResult.Failure("Unexpected pairing packet type=$peerType (expected SPAKE2)")
            }

            val sharedKey = spake.processMessage(peerMsg)
                ?: return PairingResult.Failure("SPAKE2 authentication failed (check 6-digit code)")

            // 2. AES-128-GCM PeerInfo exchange (8192 bytes packed struct)
            val cipher = Spake2.PairingCipher(sharedKey)
            val ourPeerInfo = ByteArray(PEER_INFO_SIZE)
            ourPeerInfo[0] = PEER_INFO_RSA_PUB_KEY
            val pubKey = keyStore.getAdbPublicKeyBytes()
            val copyLen = minOf(pubKey.size, PEER_INFO_SIZE - 1)
            System.arraycopy(pubKey, 0, ourPeerInfo, 1, copyLen)

            val encryptedOurs = cipher.encrypt(ourPeerInfo)
            writePacket(out, TYPE_PEER_INFO, encryptedOurs)

            val (infoType, encryptedTheirs) = readPacket(inp)
                ?: return PairingResult.Failure("Pairing rejected — verify the 6-digit code is current")
            if (infoType != TYPE_PEER_INFO) {
                return PairingResult.Failure("Unexpected pairing packet type=$infoType (expected PEER_INFO)")
            }

            val decrypted = runCatching { cipher.decrypt(encryptedTheirs) }.getOrNull()
                ?: return PairingResult.Failure("Wrong pairing code (AES-GCM verification failed)")

            // PeerInfo byte 0 is type; scan NUL terminator starting at index 1!
            var guidEnd = 1
            while (guidEnd < decrypted.size && decrypted[guidEnd] != 0.toByte()) {
                guidEnd++
            }
            val guid = if (decrypted.size > 1 && guidEnd > 1) {
                String(decrypted, 1, minOf(guidEnd - 1, 256), Charsets.UTF_8).trim()
            } else {
                ""
            }
            Log.i(TAG, "Wireless Debugging pairing succeeded! Device GUID=$guid")
            PairingResult.Success(guid)
        } catch (e: Exception) {
            Log.e(TAG, "Pairing failed: ${e.message}", e)
            PairingResult.Failure(e.message ?: "Pairing connection error")
        } finally {
            runCatching { (sslSocket ?: rawSocket)?.close() }
        }
    }

    private fun writePacket(out: DataOutputStream, type: Byte, payload: ByteArray) {
        val header = ByteBuffer.allocate(6).order(ByteOrder.BIG_ENDIAN)
        header.put(PROTOCOL_VERSION)
        header.put(type)
        header.putInt(payload.size)
        out.write(header.array())
        out.write(payload)
        out.flush()
    }

    private fun readPacket(inp: DataInputStream): Pair<Byte, ByteArray>? {
        val hdr = ByteArray(6)
        runCatching { inp.readFully(hdr) }.onFailure { return null }
        val bb = ByteBuffer.wrap(hdr).order(ByteOrder.BIG_ENDIAN)
        val version = bb.get()
        val type = bb.get()
        val len = bb.int
        if (version != PROTOCOL_VERSION || len <= 0 || len > MAX_PAYLOAD_SIZE) {
            return null
        }
        val payload = ByteArray(len)
        runCatching { inp.readFully(payload) }.onFailure { return null }
        return type to payload
    }

    companion object {
        private const val TAG = "AdbPairingClient"
        private const val PROTOCOL_VERSION: Byte = 1
        private const val TYPE_SPAKE2_MSG: Byte = 0
        private const val TYPE_PEER_INFO: Byte = 1
        private const val PEER_INFO_SIZE = 8192
        private const val MAX_PAYLOAD_SIZE = PEER_INFO_SIZE * 2
        private const val PEER_INFO_RSA_PUB_KEY: Byte = 0
    }
}
