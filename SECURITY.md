# Security Policy

## Supported Versions

Security fixes are applied to the latest `3.0.x` release line:

| Version | Supported |
|---|---|
| `3.0.x` | Yes |
| `< 3.0.0` | No |

## Reporting a Vulnerability

Please **do not** open a public GitHub issue for security vulnerabilities.

Instead, use **GitHub Private Vulnerability Reporting** on the repository's **Security → Advisories → Report a vulnerability** page:

<https://github.com/N3K0CH1/n3k0-voice-changer/security/advisories/new>

Please include:
- Affected version and OS (Linux PipeWire/PulseAudio or Windows 10/11)
- Clear reproduction steps or a minimal proof of concept
- Expected impact (e.g., local privilege escalation, arbitrary code execution, file overwrite, CSRF)

We aim to acknowledge reports within 72 hours and coordinate a fix before public disclosure.

## Security Architecture Notes

- **Local-only integrations (opt-in):** The HTTP REST API / OBS Browser Overlay (`127.0.0.1:18730`) and VRChat UDP OSC listener (`127.0.0.1:9001`) are disabled by default, bind strictly to loopback, and enforce cross-origin `Origin` / `Sec-Fetch-Site` checks on `POST /cmd`.
- **Per-user IPC socket:** On Linux/POSIX, `n3k0vc-ctl` and single-instance IPC prefer owner-only (`0700`) `$XDG_RUNTIME_DIR` over `/tmp`.
- **Artifact & model integrity:** Official release archives ship `.sha256` checksum files verified by `install-linux.sh`; optional RVC v2 base models (`vec-768-layer-12.onnx`, `fcpe.onnx`) are pinned to immutable commit hashes and verified against expected SHA-256 digests before installation.
- **User-supplied Persona models:** RVC v2 `.onnx` voice models and `.index`/`.npy` files are parsed locally by ONNX Runtime and a bounds-checked C FAISS reader, but you should only import models from sources you trust.
- **Unsigned Windows binaries:** Windows release installers are built transparently in GitHub Actions with SHA-256 checksums published alongside every release, but are not Authenticode code-signed.
