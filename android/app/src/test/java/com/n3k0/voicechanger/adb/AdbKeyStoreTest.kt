// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger.adb

import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test
import java.io.ByteArrayInputStream
import java.security.KeyPairGenerator
import java.security.cert.CertificateFactory
import java.security.cert.X509Certificate
import java.security.interfaces.RSAPublicKey
import java.util.Base64
import java.util.Calendar
import java.util.TimeZone

class AdbKeyStoreTest {

    @Test
    fun selfSignedX509DerVerifiesCleanlyAndUsesUtcTimePre2050() {
        val kpg = KeyPairGenerator.getInstance("RSA")
        kpg.initialize(2048)
        val kp = kpg.generateKeyPair()

        val der = AdbKeyStore.buildSelfSignedX509Der(kp, "CN=N3K0VoiceChanger")
        val cf = CertificateFactory.getInstance("X.509")
        val cert = cf.generateCertificate(ByteArrayInputStream(der)) as X509Certificate
        cert.checkValidity()
        cert.verify(kp.public)
        assertTrue(cert.subjectX500Principal.name.contains("N3K0VoiceChanger"))

        // RFC 5280 §4.1.2.5: dates before 2050 MUST use UTCTime (tag 0x17)
        val cal2026 = Calendar.getInstance(TimeZone.getTimeZone("UTC")).apply {
            set(2026, Calendar.JUNE, 15, 12, 0, 0)
        }
        assertEquals(0x17.toByte(), AdbKeyStore.derX509Time(cal2026.time)[0])

        // Dates >= 2050 MUST use GeneralizedTime (tag 0x18)
        val cal2055 = Calendar.getInstance(TimeZone.getTimeZone("UTC")).apply {
            set(2055, Calendar.JANUARY, 1, 0, 0, 0)
        }
        assertEquals(0x18.toByte(), AdbKeyStore.derX509Time(cal2055.time)[0])
    }

    @Test
    fun adbRsaPublicKeyHasExact524ByteStruct() {
        val kpg = KeyPairGenerator.getInstance("RSA")
        kpg.initialize(2048)
        val pub = kpg.generateKeyPair().public as RSAPublicKey

        val encoded = AdbKeyStore.encodeAdbRsaPublicKey(pub, "n3k0@android")
        assertEquals(0.toByte(), encoded.last())
        val str = String(encoded, 0, encoded.size - 1, Charsets.US_ASCII)
        assertTrue(str.endsWith(" n3k0@android"))
        val b64Part = str.substringBefore(' ')
        assertTrue(b64Part.isNotEmpty())
        val raw = Base64.getDecoder().decode(b64Part)
        assertEquals(524, raw.size)
    }
}
