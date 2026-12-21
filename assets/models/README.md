# Bundled Neural Models (Optional Toggles)

All bundled models are small, permissively licensed, and run 100% locally via ONNX Runtime:

| File | Size | Purpose | License | Upstream |
|---|---:|---|---|---|
| `flashsr.onnx` | 487 KB | Optional **Neural Polish (FlashSR)** — 8.2–24 kHz high-band studio air restoration | Apache-2.0 | [YatharthS/FlashSR](https://huggingface.co/YatharthS/FlashSR) |
| `gtcrn_simple.onnx` | 524 KB | Optional **Neural Studio Denoiser (GTCRN)** — causal streaming removal of fans, mechanical keyboards & room noise (~2% CPU) | MIT / Apache-2.0 | [Xiaobin-Rong/gtcrn](https://github.com/Xiaobin-Rong/gtcrn) / [k2-fsa/sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) |
| `swiftf0.onnx` | 132 KB | Bundled **SwiftF0** neural pitch tracker (`47–2093 Hz`, 180× real-time CPU) — default zero-download F0 extractor for Persona RVC & optional high-noise tracking | MIT | [lars76/swift-f0](https://github.com/lars76/swift-f0) |

All models are loaded dynamically at runtime via `src/ort_shared.h`. If ONNX Runtime is absent, N3K0 Voice Changer falls back cleanly to 100% Pure DSP.
