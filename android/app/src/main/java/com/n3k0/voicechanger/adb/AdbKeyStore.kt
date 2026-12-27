// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyPermanentlyInvalidatedException
import android.security.keystore.KeyProperties
import android.util.Log
import org.conscrypt.Conscrypt
import java.io.ByteArrayInputStream
import java.io.ByteArrayOutputStream
import java.io.File
import java.io.FileOutputStream
import java.math.BigInteger
import java.net.Socket
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.security.KeyFactory
import java.security.KeyPair
import java.security.KeyPairGenerator
import java.security.KeyStore
import java.security.Principal
import java.security.PrivateKey
import java.security.Security
import java.security.Signature
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.interfaces.RSAPublicKey
import java.security.spec.InvalidKeySpecException
import java.security.spec.PKCS8EncodedKeySpec
import java.security.spec.X509EncodedKeySpec
import java.text.SimpleDateFormat
import java.util.Calendar
import java.util.Date
import java.util.Locale
import java.util.TimeZone
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec
import javax.net.ssl.SSLContext
import javax.net.ssl.TrustManager
import javax.net.ssl.X509ExtendedKeyManager
import javax.net.ssl.X509TrustManager

/**
 * Manages the persistent 2048-bit RSA ADB keypair encrypted at rest via Android Keystore
 * AES-256-GCM inside `noBackupFilesDir`, generates a pure-Kotlin RFC 5280 X.509 v3
 * self-signed certificate for Conscrypt TLS 1.3, and encodes AOSP's `android_pubkey` format.
 */
class AdbKeyStore(private val ctx: Context) {

    private val keyDir: File = ctx.noBackupFilesDir ?: ctx.filesDir
    private val privFile = File(keyDir, "adb_key.enc")
    private val pubFile = File(keyDir, "adb_key.pub.der")

    @Volatile
    private var cachedKeyPair: KeyPair? = null

    @Volatile
    private var cachedCert: X509Certificate? = null

    init {
        migrateLegacyKeyFiles()
    }

    private fun migrateLegacyKeyFiles() {
        val legacyPriv = File(ctx.filesDir, "adb_key.enc")
        val legacyPub = File(ctx.filesDir, "adb_key.pub.der")
        if (legacyPriv.absolutePath == privFile.absolutePath) return
        if ((!privFile.isFile || !pubFile.isFile) && legacyPriv.isFile && legacyPub.isFile) {
            runCatching {
                keyDir.mkdirs()
                if (!privFile.isFile) atomicWrite(privFile, legacyPriv.readBytes())
                if (!pubFile.isFile) atomicWrite(pubFile, legacyPub.readBytes())
                if (privFile.isFile && pubFile.isFile) {
                    legacyPriv.delete()
                    legacyPub.delete()
                }
            }
        } else if (privFile.isFile && pubFile.isFile) {
            if (legacyPriv.isFile) runCatching { legacyPriv.delete() }
            if (legacyPub.isFile) runCatching { legacyPub.delete() }
        }
    }

    @Synchronized
    fun getOrCreateKeyPair(): KeyPair {
        cachedKeyPair?.let { return it }
        if (privFile.isFile && pubFile.isFile) {
            var privDer: ByteArray? = null
            try {
                val enc = privFile.readBytes()
                if (enc.size > 12) {
                    val iv = enc.copyOfRange(0, 12)
                    val ct = enc.copyOfRange(12, enc.size)
                    val cipher = Cipher.getInstance("AES/GCM/NoPadding")
                    cipher.init(Cipher.DECRYPT_MODE, getOrCreateWrappingKey(), GCMParameterSpec(128, iv))
                    privDer = cipher.doFinal(ct)
                    val pubDer = pubFile.readBytes()
                    val kf = KeyFactory.getInstance("RSA")
                    val kp = KeyPair(
                        kf.generatePublic(X509EncodedKeySpec(pubDer)),
                        kf.generatePrivate(PKCS8EncodedKeySpec(privDer))
                    )
                    cachedKeyPair = kp
                    return kp
                }
            } catch (e: AEADBadTagException) {
                Log.w(TAG, "Stored ADB key permanently corrupted (GCM tag mismatch); regenerating: ${e.message}")
            } catch (e: KeyPermanentlyInvalidatedException) {
                Log.w(TAG, "Keystore wrapping key permanently invalidated; deleting entry & regenerating: ${e.message}")
                runCatching {
                    val ks = KeyStore.getInstance("AndroidKeyStore")
                    ks.load(null)
                    ks.deleteEntry(KEYSTORE_ALIAS)
                }
            } catch (e: InvalidKeySpecException) {
                Log.w(TAG, "Stored ADB key DER corrupted; regenerating: ${e.message}")
            } catch (e: IllegalArgumentException) {
                Log.w(TAG, "Stored ADB key malformed; regenerating: ${e.message}")
            } catch (e: Exception) {
                // Do NOT overwrite an existing paired keypair on transient Keystore/binder hiccups!
                Log.e(TAG, "Transient AndroidKeyStore error loading ADB keypair: ${e.message}", e)
                throw e
            } finally {
                privDer?.fill(0)
            }
        }

        val kpg = KeyPairGenerator.getInstance("RSA")
        kpg.initialize(2048)
        val kp = kpg.generateKeyPair()

        val encodedPriv = kp.private.encoded
        try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.ENCRYPT_MODE, getOrCreateWrappingKey())
            val iv = cipher.iv
            val ct = cipher.doFinal(encodedPriv)
            val blob = ByteArray(iv.size + ct.size)
            System.arraycopy(iv, 0, blob, 0, iv.size)
            System.arraycopy(ct, 0, blob, iv.size, ct.size)

            keyDir.mkdirs()
            atomicWrite(privFile, blob)
            atomicWrite(pubFile, kp.public.encoded)
        } finally {
            encodedPriv?.fill(0)
        }
        cachedKeyPair = kp
        cachedCert = null
        // Clear stale wireless_paired flag whenever a fresh RSA identity is generated so the user is never locked out of re-pairing.
        runCatching {
            ctx.applicationContext
                .getSharedPreferences("n3k0_routing_prefs", Context.MODE_PRIVATE)
                .edit()
                .putBoolean("wireless_paired", false)
                .apply()
        }
        return kp
    }

    private fun atomicWrite(dst: File, bytes: ByteArray) {
        val tmp = File(dst.parentFile, ".${dst.name}.${System.nanoTime()}.tmp")
        try {
            FileOutputStream(tmp).use { out ->
                out.write(bytes)
                out.fd.sync()
            }
            if (!tmp.renameTo(dst)) {
                tmp.copyTo(dst, overwrite = true)
                tmp.delete()
            }
        } catch (t: Throwable) {
            tmp.delete()
            throw t
        }
    }

    @Synchronized
    fun getOrCreateCertificate(): X509Certificate {
        cachedCert?.let { return it }
        val kp = getOrCreateKeyPair()
        val der = buildSelfSignedX509Der(kp, "CN=N3K0VoiceChanger")
        val cf = CertificateFactory.getInstance("X.509")
        val cert = cf.generateCertificate(ByteArrayInputStream(der)) as X509Certificate
        cachedCert = cert
        return cert
    }

    /** Returns the AOSP `RSAPublicKey` Base64 string + `" n3k0@android\0"` for `PeerInfo`. */
    fun getAdbPublicKeyBytes(): ByteArray {
        val pub = getOrCreateKeyPair().public as RSAPublicKey
        return encodeAdbRsaPublicKey(pub, "n3k0@android")
    }

    /** Creates a Conscrypt TLS 1.3 SSLContext presenting our ADB client certificate. */
    fun createTlsContext(): SSLContext {
        val kp = getOrCreateKeyPair()
        val cert = getOrCreateCertificate()
        val km = object : X509ExtendedKeyManager() {
            override fun getClientAliases(keyType: String?, issuers: Array<out Principal>?): Array<String> =
                arrayOf("adb")
            override fun chooseClientAlias(
                keyType: Array<out String>?,
                issuers: Array<out Principal>?,
                socket: Socket?
            ): String = "adb"
            override fun getServerAliases(keyType: String?, issuers: Array<out Principal>?): Array<String>? = null
            override fun chooseServerAlias(
                keyType: String?,
                issuers: Array<out Principal>?,
                socket: Socket?
            ): String? = null
            override fun getCertificateChain(alias: String?): Array<X509Certificate> = arrayOf(cert)
            override fun getPrivateKey(alias: String?): PrivateKey = kp.private
        }
        // Loopback adbd uses an ephemeral self-signed certificate authenticated by SPAKE2 / pinned RSA key
        val tm = object : X509TrustManager {
            override fun checkClientTrusted(chain: Array<out X509Certificate>?, authType: String?) = Unit
            override fun checkServerTrusted(chain: Array<out X509Certificate>?, authType: String?) = Unit
            override fun getAcceptedIssuers(): Array<X509Certificate> = emptyArray()
        }
        val provider = Security.getProvider("Conscrypt") ?: Conscrypt.newProvider()
        val sslCtx = SSLContext.getInstance("TLSv1.3", provider)
        sslCtx.init(arrayOf(km), arrayOf<TrustManager>(tm), null)
        return sslCtx
    }

    private fun getOrCreateWrappingKey(): SecretKey {
        val ks = KeyStore.getInstance("AndroidKeyStore")
        ks.load(null)
        (ks.getKey(KEYSTORE_ALIAS, null) as? SecretKey)?.let { return it }

        val kg = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
        val spec = KeyGenParameterSpec.Builder(
            KEYSTORE_ALIAS,
            KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT
        )
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256)
            .build()
        kg.init(spec)
        return kg.generateKey()
    }

    companion object {
        private const val TAG = "AdbKeyStore"
        private const val KEYSTORE_ALIAS = "n3k0_adb_rsa_wrap_v1"
        private const val ANDROID_PUBKEY_MODULUS_SIZE = 256
        private const val ANDROID_PUBKEY_MODULUS_WORDS = ANDROID_PUBKEY_MODULUS_SIZE / 4 // 64

        /**
         * Encodes a 2048-bit RSA public key in AOSP's `android_pubkey_encode` binary format:
         *   uint32 modulus_size_words (64)
         *   uint32 n0inv = -(N^-1 mod 2^32)
         *   uint32 modulus[64] (little-endian)
         *   uint32 rr[64] = (2^2048)^2 mod N (little-endian)
         *   uint32 exponent
         * followed by Base64 + `" <user>\0"`.
         */
        fun encodeAdbRsaPublicKey(pub: RSAPublicKey, user: String): ByteArray {
            val n = pub.modulus
            val r32 = BigInteger.ONE.shiftLeft(32)
            val r = BigInteger.ONE.shiftLeft(ANDROID_PUBKEY_MODULUS_SIZE * 8)
            val rr = r.multiply(r).mod(n)
            val n0inv = r32.subtract(n.mod(r32).modInverse(r32)).mod(r32)

            val buf = ByteBuffer.allocate(4 + 4 + ANDROID_PUBKEY_MODULUS_SIZE * 2 + 4)
                .order(ByteOrder.LITTLE_ENDIAN)
            buf.putInt(ANDROID_PUBKEY_MODULUS_WORDS)
            buf.putInt(n0inv.toInt())

            var remN = n
            for (i in 0 until ANDROID_PUBKEY_MODULUS_WORDS) {
                buf.putInt(remN.and(BigInteger.valueOf(0xFFFFFFFFL)).toInt())
                remN = remN.shiftRight(32)
            }
            var remRR = rr
            for (i in 0 until ANDROID_PUBKEY_MODULUS_WORDS) {
                buf.putInt(remRR.and(BigInteger.valueOf(0xFFFFFFFFL)).toInt())
                remRR = remRR.shiftRight(32)
            }
            buf.putInt(pub.publicExponent.toInt())

            val b64 = java.util.Base64.getEncoder().encodeToString(buf.array())
            return "$b64 $user\u0000".toByteArray(Charsets.US_ASCII)
        }

        /** Pure-Kotlin ASN.1 DER builder for an RFC 5280 compliant self-signed SHA256withRSA X.509 v3 cert. */
        fun buildSelfSignedX509Der(kp: KeyPair, cn: String): ByteArray {
            val now = System.currentTimeMillis()
            val notBefore = Date(now - 86_400_000L)
            val notAfter = Date(now + 10L * 365L * 86_400_000L)

            // OID 1.2.840.113549.1.1.11 (sha256WithRSAEncryption)
            val sigAlgId = derSeq(
                derOid(byteArrayOf(0x2A, 0x86.toByte(), 0x48, 0x86.toByte(), 0xF7.toByte(), 0x0D, 0x01, 0x01, 0x0B)),
                byteArrayOf(0x05, 0x00) // NULL
            )
            val cnName = cn.removePrefix("CN=")
            // OID 2.5.4.3 (commonName)
            val name = derSeq(
                derSet(
                    derSeq(
                        derOid(byteArrayOf(0x55, 0x04, 0x03)),
                        derTag(0x0C, cnName.toByteArray(Charsets.UTF_8))
                    )
                )
            )
            val validity = derSeq(derX509Time(notBefore), derX509Time(notAfter))
            val version = derTag(0xA0, derInt(BigInteger.valueOf(2))) // v3
            val serial = derInt(BigInteger.valueOf(now and 0x7FFFFFFFFFFFFFFFL).max(BigInteger.ONE))
            val spki = kp.public.encoded

            val tbs = derSeq(version, serial, sigAlgId, name, validity, name, spki)

            val sig = Signature.getInstance("SHA256withRSA")
            sig.initSign(kp.private)
            sig.update(tbs)
            val sigBytes = sig.sign()

            return derSeq(tbs, sigAlgId, derBitString(sigBytes))
        }

        private fun derLen(len: Int): ByteArray = when {
            len < 0x80 -> byteArrayOf(len.toByte())
            len < 0x100 -> byteArrayOf(0x81.toByte(), len.toByte())
            len < 0x10000 -> byteArrayOf(0x82.toByte(), (len ushr 8).toByte(), len.toByte())
            else -> byteArrayOf(
                0x83.toByte(),
                (len ushr 16).toByte(),
                (len ushr 8).toByte(),
                len.toByte()
            )
        }

        private fun derTag(tag: Int, content: ByteArray): ByteArray {
            val lb = derLen(content.size)
            val out = ByteArray(1 + lb.size + content.size)
            out[0] = tag.toByte()
            System.arraycopy(lb, 0, out, 1, lb.size)
            System.arraycopy(content, 0, out, 1 + lb.size, content.size)
            return out
        }

        private fun derSeq(vararg parts: ByteArray): ByteArray {
            val baos = ByteArrayOutputStream()
            for (p in parts) baos.write(p)
            return derTag(0x30, baos.toByteArray())
        }

        private fun derSet(vararg parts: ByteArray): ByteArray {
            val baos = ByteArrayOutputStream()
            for (p in parts) baos.write(p)
            return derTag(0x31, baos.toByteArray())
        }

        private fun derOid(encodedBody: ByteArray): ByteArray = derTag(0x06, encodedBody)

        private fun derInt(v: BigInteger): ByteArray = derTag(0x02, v.toByteArray())

        private fun derBitString(bytes: ByteArray): ByteArray {
            val content = ByteArray(1 + bytes.size)
            content[0] = 0
            System.arraycopy(bytes, 0, content, 1, bytes.size)
            return derTag(0x03, content)
        }

        /** RFC 5280 §4.1.2.5: UTCTime (0x17) through 2049, GeneralizedTime (0x18) from 2050 onward. */
        internal fun derX509Time(d: Date): ByteArray {
            val cal = Calendar.getInstance(TimeZone.getTimeZone("UTC"), Locale.US).apply {
                time = d
            }
            val year = cal.get(Calendar.YEAR)
            return if (year in 1950..2049) {
                val fmt = SimpleDateFormat("yyMMddHHmmss'Z'", Locale.US).apply {
                    timeZone = TimeZone.getTimeZone("UTC")
                }
                derTag(0x17, fmt.format(d).toByteArray(Charsets.US_ASCII))
            } else {
                val fmt = SimpleDateFormat("yyyyMMddHHmmss'Z'", Locale.US).apply {
                    timeZone = TimeZone.getTimeZone("UTC")
                }
                derTag(0x18, fmt.format(d).toByteArray(Charsets.US_ASCII))
            }
        }
    }
}
