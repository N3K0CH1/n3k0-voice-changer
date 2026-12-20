# PyInstaller spec for N3K0 Voice Changer (Windows x64 / onedir).
# voicechanger_engine.exe, MSYS2 UCRT64 DLLs, ONNX Runtime DirectML + DirectML.dll,
# and MSVC runtime DLLs are copied next to the exe in CI.

a = Analysis(
    ["app.py"],
    pathex=[],
    binaries=[],
    datas=[("assets", "assets")],
    hiddenimports=["PySide6.QtSvg", "winsound", "n3k0vc.rvc_tab", "ctypes.wintypes"],
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=["tkinter", "matplotlib", "numpy", "scipy"],
    noarchive=False,
)
pyz = PYZ(a.pure)

exe = EXE(
    pyz,
    a.scripts,
    [],
    exclude_binaries=True,
    name="N3K0VoiceChanger",
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,
    console=False,
    icon="assets/icon.ico",
)
coll = COLLECT(
    exe,
    a.binaries,
    a.datas,
    strip=False,
    upx=False,
    name="N3K0VoiceChanger",
)
