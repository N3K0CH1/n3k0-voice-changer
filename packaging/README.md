# Packaging Recipes & Templates

This folder contains distribution manifests for community package managers and Linux packaging formats (v4.0+ native Rust + Slint single-binary builds — zero Python or Qt runtime required).

| Target | File | Status | Notes |
|---|---|---|---|
| **Scoop (Windows)** | [`scoop/n3k0-voice-changer.json`](scoop/n3k0-voice-changer.json) | Ready | Pinned to the latest release portable `.zip` and SHA-256. |
| **WinGet (Windows)** | [`winget/N3K0CH1.N3K0VoiceChanger.yaml`](winget/N3K0CH1.N3K0VoiceChanger.yaml) | Ready | Pinned to the latest release Inno Setup `.exe` and SHA-256 (for `microsoft/winget-pkgs`). |
| **Arch Linux (AUR)** | [`aur/PKGBUILD`](aur/PKGBUILD) | Ready | Builds the native Rust+Slint binaries & CLAP plugin from the release source tarball; uses Arch's system `fontconfig`, `pipewire`, and optional `onnxruntime`. |
| **AppImage (Linux)** | [`appimage/build_appimage.sh`](appimage/build_appimage.sh) | Ready | Builds a self-contained native x86_64 `.AppImage` (zero Python/Qt dependencies) using `appimagetool`. |
| **Flatpak (Linux)** | [`flatpak/com.n3k0.VoiceChanger.yml`](flatpak/com.n3k0.VoiceChanger.yml) | Template | Maintainer starting point on `org.freedesktop.Platform` 24.08 + `rust-stable` SDK extension (requires offline `cargo-sources.json` and `pipewire-utils`/`pulseaudio-utils` inside the sandbox). |

Official prebuilt Linux & Windows binaries and `.sha256` checksum files for every release are published on [GitHub Releases](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest).
