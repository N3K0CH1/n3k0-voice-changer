// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.fail
import org.junit.Test
import java.math.BigInteger
import java.security.MessageDigest
import java.security.SecureRandom
import javax.crypto.AEADBadTagException

class Spake2Test {

    @Test
    fun boringSslPointEncodingMatchesUpstreamHex() {
        val mHex = Spake2.encodePoint(Spake2.POINT_M).joinToString("") { "%02x".format(it) }
        val nHex = Spake2.encodePoint(Spake2.POINT_N).joinToString("") { "%02x".format(it) }
        // Exact upstream hex constants from google/boringssl/crypto/curve25519/spake25519.cc
        assertEquals("5ada7e4bf6ddd9adb6626d32131c6b5c51a1e347a3478f53cfcf441b88eed12e", mHex)
        assertEquals("10e3df0ae37d8e7a99b5fe74b44672103dbddcbd06af680d71329a11693bc778", nHex)
    }

    @Test
    fun clientAndServerDeriveIdenticalKeyAndExchangePeerInfo() {
        val tlsExport = ByteArray(64) { (it * 7 + 3).toByte() }
        val password = "482910".toByteArray(Charsets.UTF_8) + tlsExport

        val alice = Spake2(
            Spake2.Role.CLIENT_ALICE,
            Spake2.ADB_CLIENT_NAME,
            Spake2.ADB_SERVER_NAME,
            SecureRandom.getInstance("SHA1PRNG")
        )
        val bob = Spake2(
            Spake2.Role.SERVER_BOB,
            Spake2.ADB_SERVER_NAME,
            Spake2.ADB_CLIENT_NAME,
            SecureRandom.getInstance("SHA1PRNG")
        )

        val aliceMsg = alice.generateMessage(password)
        val bobMsg = bob.generateMessage(password)
        assertEquals(32, aliceMsg.size)
        assertEquals(32, bobMsg.size)

        val aliceKey = alice.processMessage(bobMsg)
        val bobKey = bob.processMessage(aliceMsg)
        assertNotNull(aliceKey)
        assertNotNull(bobKey)
        assertEquals(64, aliceKey!!.size)
        assertArrayEquals(aliceKey, bobKey)

        // One-shot state guard: calling processMessage a second time returns null
        assertNull(alice.processMessage(bobMsg))

        // Verify AES-128-GCM sequence-nonce PeerInfo encryption roundtrip
        val cAlice = Spake2.PairingCipher(aliceKey)
        val cBob = Spake2.PairingCipher(bobKey!!)
        val peerInfo = ByteArray(8192).apply {
            this[0] = 0
            "AAAAB3NzaC1test n3k0@android\u0000".toByteArray(Charsets.US_ASCII).copyInto(this, 1)
        }
        val enc = cAlice.encrypt(peerInfo)
        val dec = cBob.decrypt(enc)
        assertArrayEquals(peerInfo, dec)
    }

    @Test
    fun rejectsSmallOrderIdentityPeerMessage() {
        val password = "482910".toByteArray(Charsets.UTF_8) + ByteArray(64) { 1 }
        val alice = Spake2(Spake2.Role.CLIENT_ALICE, Spake2.ADB_CLIENT_NAME, Spake2.ADB_SERVER_NAME)
        alice.generateMessage(password)

        // Compute w * N (peerMask + IDENTITY) so q = IDENTITY and dhShared = IDENTITY!
        val hash = MessageDigest.getInstance("SHA-512").digest(password)
        val be = ByteArray(hash.size + 1)
        for (i in hash.indices) be[be.size - 1 - i] = hash[i]
        var w = BigInteger(be).mod(Spake2.L)
        if (w.testBit(0)) w = w.add(Spake2.L)
        if (w.testBit(1)) w = w.add(Spake2.L.shiftLeft(1))
        if (w.testBit(2)) w = w.add(Spake2.L.shiftLeft(2))
        val forgedPeerMsg = Spake2.encodePoint(Spake2.scalarMul(Spake2.POINT_N, w))

        assertNull(alice.processMessage(forgedPeerMsg))
    }

    @Test
    fun wrongPinFailsGcmAuthentication() {
        val tlsExport = ByteArray(64) { it.toByte() }
        val alice = Spake2(Spake2.Role.CLIENT_ALICE, Spake2.ADB_CLIENT_NAME, Spake2.ADB_SERVER_NAME)
        val bob = Spake2(Spake2.Role.SERVER_BOB, Spake2.ADB_SERVER_NAME, Spake2.ADB_CLIENT_NAME)

        val aliceMsg = alice.generateMessage("123456".toByteArray() + tlsExport)
        val bobMsg = bob.generateMessage("654321".toByteArray() + tlsExport)

        val kAlice = alice.processMessage(bobMsg)!!
        val kBob = bob.processMessage(aliceMsg)!!
        assertFalse(kAlice.contentEquals(kBob))

        val ct = Spake2.PairingCipher(kAlice).encrypt("secret-peer-info".toByteArray())
        try {
            Spake2.PairingCipher(kBob).decrypt(ct)
            fail("Expected AEADBadTagException when pairing PINs differ")
        } catch (_: AEADBadTagException) {
            // Expected
        }
    }
}
