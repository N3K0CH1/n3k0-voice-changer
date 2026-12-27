// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import java.io.ByteArrayOutputStream
import java.math.BigInteger
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.MessageDigest
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.Mac
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

/**
 * Pure-Kotlin BoringSSL-compatible SPAKE2 over Edwards25519 + AOSP ADB pairing AES-128-GCM.
 * Matches `google/boringssl/crypto/curve25519/spake25519.cc` and
 * `packages/modules/adb/pairing_auth/{pairing_auth,aes_128_gcm}.cpp` bit-for-bit.
 */
class Spake2(
    private val role: Role,
    private val myName: ByteArray,
    private val theirName: ByteArray,
    private val random: SecureRandom = SecureRandom()
) {
    enum class Role { CLIENT_ALICE, SERVER_BOB }
    private enum class State { INIT, GENERATED, PROCESSED }

    private var state: State = State.INIT
    private var privateKey: BigInteger = BigInteger.ZERO
    private var passwordScalar: BigInteger = BigInteger.ZERO
    private var passwordHash: ByteArray = ByteArray(0)
    private var myMsg: ByteArray = ByteArray(0)

    /** Generates our 32-byte SPAKE2 public message `P* = x*B + w*(M or N)`. */
    fun generateMessage(password: ByteArray): ByteArray {
        check(state == State.INIT) { "Spake2.generateMessage() already called" }
        val privTmp = ByteArray(64)
        var xModL: BigInteger
        do {
            random.nextBytes(privTmp)
            xModL = fromLittleEndian(privTmp).mod(L)
        } while (xModL == BigInteger.ZERO)
        privTmp.fill(0)
        // x = (privTmp mod L) * 8  (clears cofactor 8)
        privateKey = xModL.shiftLeft(3)

        val pPoint = scalarMul(BASE_B, privateKey)

        // w = SHA512(password) mod L, then BoringSSL cofactor-hack (adds multiples of L until divisible by 8)
        val sha512 = MessageDigest.getInstance("SHA-512")
        passwordHash = sha512.digest(password)
        var w = fromLittleEndian(passwordHash).mod(L)
        if (w.testBit(0)) w = w.add(L)
        if (w.testBit(1)) w = w.add(L.shiftLeft(1))
        if (w.testBit(2)) w = w.add(L.shiftLeft(2))
        passwordScalar = w

        val maskPoint = scalarMul(if (role == Role.CLIENT_ALICE) POINT_M else POINT_N, passwordScalar)
        val pStar = pointAdd(pPoint, maskPoint)
        myMsg = encodePoint(pStar)
        state = State.GENERATED
        return myMsg.copyOf()
    }

    /** Processes peer's 32-byte message and returns the 64-byte shared SPAKE2 key material. */
    fun processMessage(theirMsg: ByteArray): ByteArray? {
        if (state != State.GENERATED) return null
        state = State.PROCESSED
        if (theirMsg.size != 32 || myMsg.size != 32) return null
        val qStar = decodePoint(theirMsg) ?: return null

        val peerMaskBase = if (role == Role.CLIENT_ALICE) POINT_N else POINT_M
        val peerMask = scalarMul(peerMaskBase, passwordScalar)
        val q = pointAdd(qStar, pointNegate(peerMask))
        val dhShared = scalarMul(q, privateKey)
        // Reject identity / Ed25519 small-order points (order dividing 8)
        if (isIdentityPoint(dhShared)) return null
        val dhEncoded = encodePoint(dhShared)

        val sha = MessageDigest.getInstance("SHA-512")
        fun feed(data: ByteArray) {
            val lenBuf = ByteBuffer.allocate(8).order(ByteOrder.LITTLE_ENDIAN).putLong(data.size.toLong())
            sha.update(lenBuf.array())
            sha.update(data)
        }

        if (role == Role.CLIENT_ALICE) {
            feed(myName)
            feed(theirName)
            feed(myMsg)
            feed(theirMsg)
        } else {
            feed(theirName)
            feed(myName)
            feed(theirMsg)
            feed(myMsg)
        }
        feed(dhEncoded)
        feed(passwordHash)
        return sha.digest()
    }

    /** AOSP ADB pairing AES-128-GCM cipher with HKDF-SHA256 key derivation and sequence nonces. */
    class PairingCipher(keyMaterial: ByteArray) {
        private val aesKey: SecretKeySpec
        private var encSeq: Long = 0L
        private var decSeq: Long = 0L

        init {
            val info = "adb pairing_auth aes-128-gcm key".toByteArray(Charsets.US_ASCII)
            val derived = hkdfSha256(keyMaterial, ByteArray(0), info, 16)
            aesKey = SecretKeySpec(derived, "AES")
        }

        fun encrypt(plaintext: ByteArray): ByteArray {
            val nonce = ByteArray(12)
            ByteBuffer.wrap(nonce, 0, 8).order(ByteOrder.LITTLE_ENDIAN).putLong(encSeq)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, aesKey, GCMParameterSpec(128, nonce))
            val out = cipher.doFinal(plaintext)
            encSeq += 1L
            return out
        }

        fun decrypt(ciphertext: ByteArray): ByteArray {
            val nonce = ByteArray(12)
            ByteBuffer.wrap(nonce, 0, 8).order(ByteOrder.LITTLE_ENDIAN).putLong(decSeq)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, aesKey, GCMParameterSpec(128, nonce))
            val out = cipher.doFinal(ciphertext)
            decSeq += 1L
            return out
        }
    }

    // Extended Twisted Edwards coordinates (X:Y:Z:T) where x=X/Z, y=Y/Z, x*y=T/Z on -x^2 + y^2 = 1 + d*x^2*y^2
    internal data class EdPoint(
        val x: BigInteger,
        val y: BigInteger,
        val z: BigInteger,
        val t: BigInteger
    )

    companion object {
        // AOSP pairing_auth.cpp passes `sizeof(kClientName)` (includes NUL terminator!)
        val ADB_CLIENT_NAME = "adb pair client\u0000".toByteArray(Charsets.US_ASCII)
        val ADB_SERVER_NAME = "adb pair server\u0000".toByteArray(Charsets.US_ASCII)

        // Edwards25519 prime p = 2^255 - 19
        internal val P: BigInteger = BigInteger.ONE.shiftLeft(255).subtract(BigInteger.valueOf(19))
        // Prime subgroup order L = 2^252 + 27742317777372353535851937790883648493
        internal val L: BigInteger = BigInteger.ONE.shiftLeft(252)
            .add(BigInteger("27742317777372353535851937790883648493"))

        // d = -121665 / 121666 mod p
        private val D: BigInteger = BigInteger.valueOf(-121665)
            .multiply(BigInteger.valueOf(121666).modInverse(P))
            .mod(P)
        private val TWO_D: BigInteger = D.shiftLeft(1).mod(P)

        // sqrt(-1) mod p = 2^((p-1)/4) mod p
        private val SQRT_M1: BigInteger = BigInteger.valueOf(2)
            .modPow(P.subtract(BigInteger.ONE).shiftRight(2), P)

        internal val IDENTITY = EdPoint(BigInteger.ZERO, BigInteger.ONE, BigInteger.ONE, BigInteger.ZERO)

        // Standard Ed25519 base point B
        internal val BASE_B: EdPoint = affine(
            BigInteger("15112221349535400772501151409588531511454012693041857206046113283949847762202"),
            BigInteger("46316835694926478169428394003475163141307993866256225615783033603165251855960")
        )

        // BoringSSL SPAKE2 M point (from google/boringssl/crypto/curve25519/spake25519.cc)
        internal val POINT_M: EdPoint = affine(
            BigInteger("31406539342727633121250288103050113562375374900226415211311216773867585644232"),
            BigInteger("21177308356423958466833845032658859666296341766942662650232962324899758529114")
        )

        // BoringSSL SPAKE2 N point (from google/boringssl/crypto/curve25519/spake25519.cc)
        internal val POINT_N: EdPoint = affine(
            BigInteger("49918732221787544735331783592030787422991506689877079631459872391322455579424"),
            BigInteger("54629554431565467720832445949441049581317094546788069926228343916274969994000")
        )

        private fun affine(x: BigInteger, y: BigInteger): EdPoint =
            EdPoint(x.mod(P), y.mod(P), BigInteger.ONE, x.multiply(y).mod(P))

        private fun modP(v: BigInteger): BigInteger = v.mod(P)

        internal fun isIdentityPoint(pt: EdPoint): Boolean {
            return pt.x.mod(P) == BigInteger.ZERO && pt.y.mod(P) == pt.z.mod(P)
        }

        private fun pointNegate(pt: EdPoint): EdPoint =
            EdPoint(modP(pt.x.negate()), pt.y, pt.z, modP(pt.t.negate()))

        // Complete unified Edwards25519 addition (RFC 8032 §5.1.4)
        internal fun pointAdd(p1: EdPoint, p2: EdPoint): EdPoint {
            val a = modP(p1.y.subtract(p1.x).multiply(p2.y.subtract(p2.x)))
            val b = modP(p1.y.add(p1.x).multiply(p2.y.add(p2.x)))
            val c = modP(p1.t.multiply(TWO_D).multiply(p2.t))
            val d = modP(p1.z.shiftLeft(1).multiply(p2.z))
            val e = modP(b.subtract(a))
            val f = modP(d.subtract(c))
            val g = modP(d.add(c))
            val h = modP(b.add(a))
            return EdPoint(
                modP(e.multiply(f)),
                modP(g.multiply(h)),
                modP(f.multiply(g)),
                modP(e.multiply(h))
            )
        }

        internal fun scalarMul(base: EdPoint, scalar: BigInteger): EdPoint {
            var acc = IDENTITY
            var addend = base
            val bits = scalar.bitLength()
            for (i in 0 until bits) {
                if (scalar.testBit(i)) {
                    acc = pointAdd(acc, addend)
                }
                addend = pointAdd(addend, addend)
            }
            return acc
        }

        internal fun encodePoint(pt: EdPoint): ByteArray {
            val zInv = pt.z.modInverse(P)
            val x = modP(pt.x.multiply(zInv))
            val y = modP(pt.y.multiply(zInv))
            val out = toLittleEndian32(y)
            if (x.testBit(0)) {
                out[31] = (out[31].toInt() or 0x80).toByte()
            }
            return out
        }

        internal fun decodePoint(enc: ByteArray): EdPoint? {
            if (enc.size != 32) return null
            val sign = (enc[31].toInt() ushr 7) and 1
            val yBytes = enc.copyOf()
            yBytes[31] = (yBytes[31].toInt() and 0x7F).toByte()
            val y = fromLittleEndian(yBytes)
            if (y >= P) return null

            val y2 = modP(y.multiply(y))
            val u = modP(y2.subtract(BigInteger.ONE))
            val v = modP(D.multiply(y2).add(BigInteger.ONE))
            val v3 = modP(v.multiply(v).multiply(v))
            val v7 = modP(v3.multiply(v3).multiply(v))
            val exp = P.subtract(BigInteger.valueOf(5)).shiftRight(3)
            var x = modP(u.multiply(v3).multiply(u.multiply(v7).modPow(exp, P)))
            val vx2 = modP(v.multiply(x).multiply(x))
            if (vx2 != u) {
                if (vx2 == modP(u.negate())) {
                    x = modP(x.multiply(SQRT_M1))
                } else {
                    return null
                }
            }
            if (x == BigInteger.ZERO && sign == 1) return null
            if (x.testBit(0) != (sign == 1)) {
                x = modP(P.subtract(x))
            }
            return affine(x, y)
        }

        private fun fromLittleEndian(le: ByteArray): BigInteger {
            val be = ByteArray(le.size + 1)
            for (i in le.indices) {
                be[be.size - 1 - i] = le[i]
            }
            return BigInteger(be)
        }

        private fun toLittleEndian32(v: BigInteger): ByteArray {
            val be = v.toByteArray()
            val out = ByteArray(32)
            var idx = 0
            for (i in be.size - 1 downTo 0) {
                if (idx >= 32) break
                out[idx++] = be[i]
            }
            return out
        }

        /** Standard RFC 5869 HKDF-SHA256. */
        internal fun hkdfSha256(
            ikm: ByteArray,
            salt: ByteArray,
            info: ByteArray,
            length: Int
        ): ByteArray {
            val actualSalt = if (salt.isEmpty()) ByteArray(32) else salt
            val prk = hmacSha256(actualSalt, ikm)
            val okm = ByteArrayOutputStream(length)
            var prev = ByteArray(0)
            var counter = 1
            while (okm.size() < length) {
                val input = ByteArrayOutputStream(prev.size + info.size + 1)
                input.write(prev)
                input.write(info)
                input.write(counter)
                prev = hmacSha256(prk, input.toByteArray())
                okm.write(prev)
                counter++
            }
            return okm.toByteArray().copyOf(length)
        }

        private fun hmacSha256(key: ByteArray, data: ByteArray): ByteArray {
            val mac = Mac.getInstance("HmacSHA256")
            mac.init(SecretKeySpec(key, "HmacSHA256"))
            return mac.doFinal(data)
        }
    }
}
