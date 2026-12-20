#!/usr/bin/env python3
"""Entry point for the N3K0 Voice Changer GUI.

Options:
  --demo                 show the UI with simulated telemetry (no audio devices are touched)
  --screenshot PATH      save a screenshot of the window after --delay ms and exit
  --delay MS             delay before the screenshot (default 2500)
  --tab N                select a settings tab before the screenshot
"""
from __future__ import annotations

import argparse
import signal
import sys
import time

from PySide6.QtCore import QLockFile, Qt, QTimer
from PySide6.QtGui import QGuiApplication
from PySide6.QtWidgets import QApplication, QMessageBox

from n3k0vc import config as C
from n3k0vc import theme


def acquire_lock() -> QLockFile | None:
    C.CONFIG_DIR.mkdir(parents=True, exist_ok=True)
    # Pre-1.4 versions used fcntl.flock and left a 0-byte instance.lock behind;
    # QLockFile treats an empty file as locked forever, so clean it up if unheld.
    if C.LOCK_PATH.exists():
        try:
            st = C.LOCK_PATH.stat()
            # Only clean up an old (>5 s) 0-byte lock file left by pre-1.4 fcntl.flock,
            # avoiding a TOCTOU race with a concurrent QLockFile creating its lock file.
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
        # Also recover if a previous v1.4+ process crashed (dead PID).
        if lf.removeStaleLockFile() and lf.tryLock(100):
            return lf
        return None
    return lf


def main() -> int:
    ap = argparse.ArgumentParser(description=C.APP_NAME)
    ap.add_argument("--demo", action="store_true")
    ap.add_argument("--screenshot")
    ap.add_argument("--delay", type=int, default=2500)
    ap.add_argument("--tab", type=int, default=0)
    ap.add_argument("--mode", choices=["fem", "masc"], help="Override voice mode (for demos/screenshots)")
    ap.add_argument("--size", help="Override initial window size as WxH (e.g. 1320x920)")
    args, qt_args = ap.parse_known_args()

    QGuiApplication.setHighDpiScaleFactorRoundingPolicy(Qt.HighDpiScaleFactorRoundingPolicy.PassThrough)
    QGuiApplication.setDesktopFileName("n3k0-voice-changer")
    app = QApplication([sys.argv[0], *qt_args])
    app.setApplicationName(C.APP_NAME)
    app.setApplicationVersion(C.VERSION)
    app.setQuitOnLastWindowClosed(False)
    cfg_init = C.load()
    start_mode = (C.MODE_MASC if args.mode == "masc" else C.MODE_FEM) if args.mode else cfg_init.get("voice_mode", C.MODE_FEM)
    theme.set_mode(start_mode)
    theme.FONT_FAMILY = theme.pick_font_family()
    app.setFont(theme.font(10))
    app.setStyleSheet(theme.stylesheet((C.ASSETS / "chevron.svg").as_posix()))

    lock = None
    if not args.demo:
        lock = acquire_lock()
        if lock is None:
            QMessageBox.information(None, C.APP_NAME, "N3K0 Voice Changer is already running.")
            return 0

    from n3k0vc.main_window import MainWindow  # import after QApplication exists

    win = MainWindow(demo=args.demo, force_mode=start_mode if args.mode else None)
    if args.size and "x" in args.size.lower():
        try:
            sw, sh = (int(p) for p in args.size.lower().split("x", 1))
            win.resize(max(460, sw), max(500, sh))
        except ValueError:
            pass
    win.show()

    # Ctrl+C / SIGTERM -> clean shutdown via flag checked in Qt timer (async-signal-safe)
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
            win.tabs.setCurrentIndex(args.tab)
            QTimer.singleShot(300, lambda: (win.grab().save(args.screenshot), win.quit_app()))
        QTimer.singleShot(args.delay, shoot)

    rc = app.exec()
    win.shutdown()
    if lock is not None:
        lock.unlock()
    return rc


if __name__ == "__main__":
    sys.exit(main())
