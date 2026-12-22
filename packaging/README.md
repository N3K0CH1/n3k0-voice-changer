# Packaging Recipes & Templates

This folder contains distribution manifests for community package managers and Linux packaging formats.

| Target | File | Status | Notes |
|---|---|---|---|
| **Scoop (Windows)** | [`scoop/n3k0-voice-changer.json`](scoop/n3k0-voice-changer.json) | Ready | Pinned to the latest release portable `.zip` and SHA-256. |
| **WinGet (Windows)** | [`winget/N3K0CH1.N3K0VoiceChanger.yaml`](winget/N3K0CH1.N3K0VoiceChanger.yaml) | Ready | Pinned to the latest release Inno Setup `.exe` and SHA-256 (for `microsoft/winget-pkgs`). |
| **Arch Linux (AUR)** | [`aur/PKGBUILD`](aur/PKGBUILD) | Ready | Pinned to the latest release Linux tarball and SHA-256; builds the C engine & CLAP plugin and uses Arch's system `pyside6` + optional `onnxruntime`. |
| **AppImage (Linux)** | [`appimage/build_appimage.sh`](appimage/build_appimage.sh) | Template | Builds an `.AppImage` using `appimagetool`; currently expects host Python 3 + `PySide6` unless a relocatable Python runtime is layered in. |
| **Flatpak (Linux)** | [`flatpak/com.n3k0.VoiceChanger.yml`](flatpak/com.n3k0.VoiceChanger.yml) | WIP Template | Maintainer starting point; requires layering `io.qt.PySide.BaseApp` (or a `python3-pyside6` module), `pipewire-utils`, and `pulseaudio-utils` inside the sandbox. |

Official prebuilt binaries and `.sha256` checksum files for every release are published on [GitHub Releases](https://github.com/N3K0CH1/n3k0-voice-changer/releases/latest).
