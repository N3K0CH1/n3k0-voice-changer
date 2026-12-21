# PyInstaller spec for N3K0 Voice Changer (Windows x64 / onedir).
# voicechanger_engine.exe, MSYS2 UCRT64 DLLs, ONNX Runtime DirectML + DirectML.dll,
# and MSVC runtime DLLs are copied next to the exe in CI.

a = Analysis(
    ["app.py"],
    pathex=[],
    binaries=[],
    datas=[("assets", "assets")],
    hiddenimports=[
        "PySide6.QtSvg", "PySide6.QtNetwork", "winsound", "ctypes.wintypes",
        "n3k0vc.rvc_tab", "n3k0vc.design_tokens", "n3k0vc.icons", "n3k0vc.charts",
        "n3k0vc.dialogs", "n3k0vc.integrations", "n3k0vc.workspaces",
        "n3k0vc.workspaces.coach", "n3k0vc.workspaces.test_lab", "n3k0vc.workspaces.system",
    ],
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
ctl_a = Analysis(
    ["bin/n3k0vc-ctl"],
    pathex=["."],
    binaries=[],
    datas=[],
    hiddenimports=["PySide6.QtCore", "PySide6.QtNetwork", "n3k0vc.integrations"],
    hookspath=[],
    hooksconfig={},
    runtime_hooks=[],
    excludes=["tkinter", "matplotlib", "numpy", "scipy"],
    noarchive=False,
)
ctl_pyz = PYZ(ctl_a.pure)
ctl_exe = EXE(
    ctl_pyz,
    ctl_a.scripts,
    [],
    exclude_binaries=True,
    name="n3k0vc-ctl",
    debug=False,
    bootloader_ignore_signals=False,
    strip=False,
    upx=False,
    console=True,
)

coll = COLLECT(
    exe,
    a.binaries,
    a.datas,
    ctl_exe,
    ctl_a.binaries,
    ctl_a.datas,
    strip=False,
    upx=False,
    name="N3K0VoiceChanger",
)
