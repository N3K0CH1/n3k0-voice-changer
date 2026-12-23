#!/usr/bin/env python3
"""Entry point for the N3K0 Voice Changer Studio GUI (v3.1).

Options:
  --demo                 show the UI with simulated telemetry (no audio devices are touched)
  --screenshot PATH      save a screenshot of the window after --delay ms and exit
  --delay MS             delay before the screenshot (default 2500)
  --workspace N          select a workspace 0..5 before showing / screenshot
  --tab N                alias for --workspace N
  --mode fem|masc        override voice mode (for demos/screenshots)
  --theme NAME           override theme (auto, midnight, abyss, daylight, oled, high_contrast, custom)
  --size WxH             override initial window size (e.g. 1360x880)
  --ctl CMD              send a command to an already-running instance via local IPC and exit
"""
from __future__ import annotations

import argparse
import os
import signal
import sys
import time

from PySide6.QtCore import QCoreApplication, QLockFile, Qt, QTimer
from PySide6.QtGui import QGuiApplication
from PySide6.QtWidgets import QApplication, QMessageBox

from n3k0vc import config as C
from n3k0vc import theme
from n3k0vc.integrations import send_ipc_command


def acquire_lock() -> QLockFile | None:
    C.CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    if C.LOCK_PATH.exists():
        try:
            st = C.LOCK_PATH.stat()
            if st.st_size == 0 and (time.time() - st.st_mtime) > 5.0:
                if not C.IS_WIN:
                    import fcntl
                    with open(C.LOCK_PATH, "r+") as fh:
                        try:
                            fcntl.flock(fh, fcntl.LOCK_EX | fcntl.LOCK_NB)
                        except OSError:
                            return None
                if C.LOCK_PATH.exists() and C.LOCK_PATH.stat().st_size == 0:
                    C.LOCK_PATH.unlink()
        except OSError:
            pass
    lf = QLockFile(str(C.LOCK_PATH))
    lf.setStaleLockTime(0)
    if not lf.tryLock(100):
        if lf.removeStaleLockFile() and lf.tryLock(100):
            return lf
        return None
    return lf


def main() -> int:
    ap = argparse.ArgumentParser(description=C.APP_NAME)
    ap.add_argument("--demo", action="store_true")
    ap.add_argument("--screenshot")
    ap.add_argument("--delay", type=int, default=2500)
    ap.add_argument("--tab", type=int, default=None)
    ap.add_argument("--workspace", type=int, default=None)
    ap.add_argument("--mode", choices=["fem", "masc"], help="Override voice mode (for demos/screenshots)")
    ap.add_argument("--theme", choices=["auto", "midnight", "abyss", "daylight", "oled", "high_contrast", "custom"])
    ap.add_argument("--size", help="Override initial window size as WxH (e.g. 1360x880)")
    ap.add_argument("--ctl", help="Send a control command to a running N3K0 instance and exit")
    args, qt_args = ap.parse_known_args()

    if args.ctl:
        import json
        _core_app = QCoreApplication([sys.argv[0]])
        resp = send_ipc_command(args.ctl)
        if resp is None:
            print("N3K0 Voice Changer is not running.", file=sys.stderr)
            return 1
        if resp:
            print(resp)
            try:
                parsed = json.loads(resp)
                if isinstance(parsed, dict) and parsed.get("ok") is False:
                    return 1
            except ValueError:
                pass
        return 0

    QGuiApplication.setHighDpiScaleFactorRoundingPolicy(Qt.HighDpiScaleFactorRoundingPolicy.PassThrough)
    QGuiApplication.setDesktopFileName(os.environ.get("FLATPAK_ID") or "n3k0-voice-changer")
    app = QApplication([sys.argv[0], *qt_args])
    app.setApplicationName(C.APP_NAME)
    app.setApplicationVersion(C.VERSION)
    app.setQuitOnLastWindowClosed(False)

    cfg_init = C.load()
    start_mode = (C.MODE_MASC if args.mode == "masc" else C.MODE_FEM) if args.mode else cfg_init.get("voice_mode", C.MODE_FEM)
    start_theme = args.theme or cfg_init.get("theme_name", "auto")
    theme.REDUCED_MOTION = bool(cfg_init.get("reduced_motion", False))
    theme.FONT_FAMILY = theme.pick_font_family()
    theme.MONO_FAMILY = theme.pick_mono_family()
    theme.set_theme(
        theme_name=start_theme,
        voice_mode=start_mode,
        custom_fem=cfg_init.get("custom_accent_fem", "#8b5cf6"),
        custom_masc=cfg_init.get("custom_accent_masc", "#2563eb"),
    )
    app.setFont(theme.font(10))
    app.setStyleSheet(theme.stylesheet((C.ASSETS / "chevron.svg").as_posix()))

    lock = None
    if not args.demo:
        lock = acquire_lock()
        if lock is None:
            # Silently raise & focus the already-running instance via single-instance IPC!
            if send_ipc_command("focus") is not None:
                return 0
            QMessageBox.information(None, C.APP_NAME, "N3K0 Voice Changer is already running.")
            return 0

    from n3k0vc.main_window import MainWindow  # import after QApplication exists

    win = MainWindow(
        demo=args.demo,
        force_mode=start_mode if args.mode else None,
        force_theme=args.theme,
    )
    if args.size and "x" in args.size.lower():
        try:
            sw, sh = (int(p) for p in args.size.lower().split("x", 1))
            if sw > 500 and getattr(win, "compact_btn", None) is not None and win.compact_btn.isChecked():
                win.compact_btn.setChecked(False)
            win.resize(max(440, sw), max(500, sh))
        except ValueError:
            pass

    ws_idx = args.workspace if args.workspace is not None else args.tab
    if ws_idx is not None and 0 <= ws_idx <= 5:
        win.switch_workspace(ws_idx)

    win.show()

    quit_requested = False

    def _on_sig(_signum, _frame) -> None:
        nonlocal quit_requested
        quit_requested = True

    signal.signal(signal.SIGINT, _on_sig)
    signal.signal(signal.SIGTERM, _on_sig)
    pulse = QTimer()
    pulse.start(200)

    def _poll_sig() -> None:
        if quit_requested:
            pulse.stop()
            win.quit_app()

    pulse.timeout.connect(_poll_sig)

    if args.screenshot:
        def shoot() -> None:
            if ws_idx is not None and 0 <= ws_idx <= 5:
                win.switch_workspace(ws_idx)
            QTimer.singleShot(350, lambda: (win.grab().save(args.screenshot), win.quit_app()))
        QTimer.singleShot(args.delay, shoot)

    def _on_commit_data(_mgr) -> None:
        win.quitting = True
        win.shutdown()

    app.commitDataRequest.connect(_on_commit_data)

    rc = app.exec()
    win.shutdown()
    if lock is not None:
        lock.unlock()
    return rc


if __name__ == "__main__":
    sys.exit(main())
