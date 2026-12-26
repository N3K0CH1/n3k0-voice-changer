# Third-Party Licenses & Notices

**N3K0 Voice Changer** is licensed under the **GNU General Public License v3.0 or later (`GPL-3.0-or-later`)**. See [LICENSE](LICENSE) for the full text.

---

## GPL-3.0 System, Runtime Linking & Font Embedding Clarification

As an additional permission under Section 7 of the GNU General Public License version 3, the copyright holder(s) of N3K0 Voice Changer grant permission to dynamically load, interface with, and distribute alongside binary releases the unmodified runtime libraries required for hardware acceleration and platform execution on Windows and Linux — specifically **Microsoft DirectML (`DirectML.dll`)**, **Microsoft Visual C++ Redistributable runtime DLLs (`vcruntime140*.dll`, `msvcp140*.dll`)**, **ONNX Runtime**, **PipeWire / PulseAudio**, **D-Bus / RTKit**, **Fontconfig / OpenGL / Wayland / X11**, and **WASAPI** — provided that all other terms of the GPL-3.0-or-later and the respective upstream third-party licenses are respected.

**SIL OFL 1.1 Font Embedding Notice:** The bundled fonts (`SpaceGrotesk.ttf`, `Inter.ttf`, `JetBrainsMono.ttf`) are embedded unmodified as UI typography assets and remain strictly licensed under the **SIL Open Font License, Version 1.1** (never relicensed under GPL-3.0). Full OFL 1.1 texts and copyright notices are distributed in `assets/fonts/OFL-*.txt` and `licenses/OFL-*.txt`.

---

## Bundled & Linked Components

### 1. Vendored C/C++ Source & Headers

| Component | License | Copyright / Upstream |
|---|---|---|
| **miniaudio** (`third_party/miniaudio.h`, v0.11.26) | Public Domain (Unlicense) / MIT-0 | Copyright © David Reid — <https://github.com/mackron/miniaudio> |
| **ONNX Runtime C API headers** (`third_party/ort/*.h`) | MIT License | Copyright © Microsoft Corporation — <https://github.com/microsoft/onnxruntime> |
| **CLAP 1.2 ABI definitions** (`plugins/clap/n3k0_clap.c`) | MIT License | Copyright © Alexandre Bique & CLAP contributors — <https://github.com/free-audio/clap> |

### 2. Bundled Neural Models (`assets/models/`)

| Model | License | Copyright / Upstream |
|---|---|---|
| **FlashSR** (`assets/models/flashsr.onnx`, 487 KB) | Apache License 2.0 | YatharthS — <https://huggingface.co/YatharthS/FlashSR> |
| **GTCRN** (`assets/models/gtcrn_simple.onnx`, 524 KB) | MIT License (ONNX export: Apache-2.0) | Copyright © 2024 Rong Xiaobin — <https://github.com/Xiaobin-Rong/gtcrn> / <https://github.com/k2-fsa/sherpa-onnx> |
| **SwiftF0** (`assets/models/swiftf0.onnx`, 132 KB) | MIT License | Lars Nieradzik — <https://github.com/lars76/swift-f0> |

### 2b. Bundled Typography (`assets/fonts/`)

| Font | License | Upstream |
|---|---|---|
| **Space Grotesk** (`assets/fonts/SpaceGrotesk.ttf`) | SIL Open Font License 1.1 (`assets/fonts/OFL-SpaceGrotesk.txt`) | Florian Karsten — <https://github.com/floriankarsten/space-grotesk> |
| **Inter** (`assets/fonts/Inter.ttf`) | SIL Open Font License 1.1 (`assets/fonts/OFL-Inter.txt`) | Rasmus Andersson — <https://github.com/rsms/inter> |
| **JetBrains Mono** (`assets/fonts/JetBrainsMono.ttf`) | SIL Open Font License 1.1 (`assets/fonts/OFL-JetBrainsMono.txt`) | JetBrains — <https://github.com/JetBrains/JetBrainsMono> |

### 3. Linked Rust Crates (`Cargo.toml` / `Cargo.lock`)

| Crate / Component | License | Upstream |
|---|---|---|
| **Slint** (`slint`, `slint-build`, v1.19) | GPL-3.0-only (used under GPL-3.0 compatibility) | <https://slint.dev/> — <https://github.com/slint-ui/slint> |
| **winit** / **glutin** / **femtovg** / **accesskit** (via Slint) | Apache-2.0 / MIT | <https://github.com/rust-windowing/winit> |
| **tiny-skia** (`0.12`) | BSD-3-Clause | <https://github.com/RazrFalcon/tiny-skia> |
| **glow** (`0.18`) (OpenGL 3-layer GPU pipeline) | MIT OR Apache-2.0 OR Zlib | <https://github.com/grovesNL/glow> |
| **ab_glyph** (`0.2`) | Apache-2.0 | <https://github.com/alexheretic/ab-glyph> |
| **fontdb** (`0.24`) | MIT | <https://github.com/RazrFalcon/fontdb> |
| **symphonia** (`0.5`) (native MP3/FLAC/OGG/AAC/M4A/WAV decoding) | MPL-2.0 (GPL-3.0 compatible) | <https://github.com/pdeljanov/Symphonia> |
| **png** (`0.18`), **flate2** (`1`), **serde** / **serde_json** (`1`), **sha2** (`0.10`), **base64** (`0.23`), **rosc** (`0.11`), **chrono** (`0.4`), **libc** (`0.2`), **cc** (`1`) | MIT OR Apache-2.0 | <https://crates.io/> |
| **ureq** (`3`) & **rustls** (`0.23`) / **ring** / **webpki-roots** | MIT OR Apache-2.0 / Apache-2.0 AND ISC (ring) / CDLA-Permissive-2.0 (webpki-roots) | <https://github.com/algesten/ureq> · <https://github.com/rustls/rustls> |
| **rfd** (`0.15`), **arboard** (`3`), **webbrowser** (`1`), **windows-sys** (`0.59`, including native Win32 tray) | MIT (rfd) / MIT OR Apache-2.0 | <https://crates.io/> |
| **ksni** (`0.3`) (Linux StatusNotifierItem tray) | Unlicense | <https://github.com/iovxw/ksni> |

### 4. Runtime & Packaged Libraries (Release Archives)

| Component | Platform | License | Upstream |
|---|---|---|---|
| **ONNX Runtime** (`libonnxruntime.so` / `onnxruntime.dll`) | Linux & Windows | MIT License | <https://github.com/microsoft/onnxruntime> |
| **Microsoft DirectML** (`DirectML.dll`) | Windows | Microsoft Software License Terms (redistributable unmodified; see bundled `licenses/DirectML-LICENSE.txt`) | <https://www.nuget.org/packages/Microsoft.AI.DirectML> |
| **Microsoft Visual C++ Runtime** (`vcruntime140*.dll`, `msvcp140*.dll`) | Windows | Microsoft Software License Terms (app-local redistributable runtime required by official `onnxruntime.dll`) | <https://learn.microsoft.com/cpp/windows/redistributing-visual-cpp-files> |
| **webrtc-audio-processing** | Windows | BSD-3-Clause | <https://gitlab.freedesktop.org/pulseaudio/webrtc-audio-processing> |
| **Abseil C++ (`abseil-cpp`)** | Windows | Apache License 2.0 | <https://github.com/abseil/abseil-cpp> |
| **MinGW-w64 / GCC Runtime** (`libgcc`, `libstdc++`, `libwinpthread`) | Windows | GPL-3.0-with-GCC-exception / MIT | <https://www.mingw-w64.org/> |

### 5. Optional On-Demand Downloads (Persona Mode & Windows Virtual Cable)

Not bundled in the repository, Windows installer, or release archives; optionally downloaded directly from upstream when initiated by the user (SHA-256 verified):

| Component | License | Upstream |
|---|---|---|
| **ContentVec v2** (`vec-768-layer-12.onnx`) | MIT License | <https://github.com/auspicious3000/contentvec> (ONNX mirror: <https://huggingface.co/ozada/onnx_rvc>) |
| **FCPE** (`fcpe.onnx`, optional) | MIT License | <https://github.com/CNChTu/FCPE> (ONNX mirror: <https://huggingface.co/Scicom-intl/fcpe-onnx>) |
| **VB-CABLE** (`VBCABLE_Driver_Pack46.zip`, Windows optional 1-click helper) | Proprietary Donationware (Copyright © V. Burel / VB-Audio Software — unmodified official download; all participations are welcome) | <https://www.vb-cable.com/> · <https://vb-audio.com/Services/licensing.htm> |

---

## Standard Permissive License Notices

### MIT License (ONNX Runtime, GTCRN, SwiftF0, CLAP, ContentVec, FCPE, Rust crates)

> Permission is hereby granted, free of charge, to any person obtaining a copy of this software and associated documentation files (the "Software"), to deal in the Software without restriction, including without limitation the rights to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software, and to permit persons to whom the Software is furnished to do so, subject to the following conditions:
>
> The above copyright notice and this permission notice shall be included in all copies or substantial portions of the Software.
>
> THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE SOFTWARE.

### Apache License 2.0 (FlashSR, Abseil C++, sherpa-onnx ONNX export, Rust crates)

> Licensed under the Apache License, Version 2.0 (the "License"); you may not use these components except in compliance with the License. You may obtain a copy of the License at <https://www.apache.org/licenses/LICENSE-2.0>. Unless required by applicable law or agreed to in writing, software distributed under the License is distributed on an "AS IS" BASIS, WITHOUT WARRANTY OF ANY KIND, either express or implied.

### BSD 3-Clause License (webrtc-audio-processing, tiny-skia)

> Redistribution and use in source and binary forms, with or without modification, are permitted provided that the following conditions are met: (1) Redistributions of source code must retain the above copyright notice, this list of conditions and the following disclaimer; (2) Redistributions in binary form must reproduce the above copyright notice, this list of conditions and the following disclaimer in the documentation and/or other materials provided with the distribution; (3) Neither the name of the copyright holder nor the names of its contributors may be used to endorse or promote products derived from this software without specific prior written permission.
>
> THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE ARE DISCLAIMED.

### Mozilla Public License 2.0 (Symphonia)

> Symphonia (<https://github.com/pdeljanov/Symphonia>) is licensed under the Mozilla Public License, Version 2.0 (<https://www.mozilla.org/en-US/MPL/2.0/>) and linked unmodified under its GPL-3.0 compatibility provisions.

### Slint GPL-3.0 Notice

> The Slint UI toolkit (<https://slint.dev/>) is used under the terms of the GNU General Public License version 3.0, matching N3K0 Voice Changer's `GPL-3.0-or-later` license.

### SIL Open Font License 1.1 (Space Grotesk, Inter, JetBrains Mono)

> The bundled typography assets are distributed unmodified under the **SIL Open Font License, Version 1.1** (<https://openfontlicense.org/>) with Reserved Font Names **Space Grotesk** (Copyright © Florian Karsten), **Inter** (Copyright © The Inter Project Authors / Rasmus Andersson), and **JetBrains Mono** (Copyright © 2020 JetBrains s.r.o.). Complete license texts are included in `assets/fonts/OFL-SpaceGrotesk.txt`, `assets/fonts/OFL-Inter.txt`, and `assets/fonts/OFL-JetBrainsMono.txt` (and copied into `licenses/` in release packages).
