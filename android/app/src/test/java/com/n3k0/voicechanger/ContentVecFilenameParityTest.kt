// SPDX-License-Identifier: GPL-3.0-or-later
package com.n3k0.voicechanger

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Verifies 1:1 parity between `N3k0MainActivity.isContentVecFilename` and
 * `rust/src/domain/rvc.rs::is_contentvec_filename`.
 */
class ContentVecFilenameParityTest {

    @Test
    fun detectsCanonicalAndChromeRenamedContentVecModels() {
        assertTrue(N3k0MainActivity.isContentVecFilename("vec-768-layer-12.onnx"))
        assertTrue(N3k0MainActivity.isContentVecFilename("vec-768-layer-12 (1).onnx"))
        assertTrue(N3k0MainActivity.isContentVecFilename("vec_768_layer_12.onnx"))
        assertTrue(N3k0MainActivity.isContentVecFilename("ContentVec.ONNX"))
        assertTrue(N3k0MainActivity.isContentVecFilename("hubert_base.onnx"))
        assertTrue(N3k0MainActivity.isContentVecFilename("hubert-base-v2.onnx"))
    }

    @Test
    fun ignoresNormalVoicesAndNonOnnxFiles() {
        assertFalse(N3k0MainActivity.isContentVecFilename("anime_voice_v2.onnx"))
        assertFalse(N3k0MainActivity.isContentVecFilename("my_persona.onnx"))
        assertFalse(N3k0MainActivity.isContentVecFilename("vec-768-layer-12.index"))
        assertFalse(N3k0MainActivity.isContentVecFilename("contentvec.pt"))
        assertFalse(N3k0MainActivity.isContentVecFilename(""))
    }
}
