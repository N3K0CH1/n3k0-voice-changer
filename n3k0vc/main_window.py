"""Main studio window of N3K0 Voice Changer v3.1 (6-workspace architecture)."""
from __future__ import annotations

import ctypes
import html
import json
import math
import os
import random
import re
import shutil
import struct
import subprocess
import tempfile
import threading
import time
import urllib.request
import wave
from datetime import datetime
from pathlib import Path

from PySide6.QtCore import QByteArray, QPoint, QSize, Qt, QTimer
from PySide6.QtGui import (QAction, QCloseEvent, QColor, QIcon, QKeySequence, QPainter, QPixmap, QShortcut,
                           QUndoCommand, QUndoStack)
from PySide6.QtWidgets import (QAbstractButton, QAbstractSpinBox, QApplication, QComboBox, QDialog, QFileDialog, QFrame,
                               QGridLayout, QHBoxLayout, QInputDialog, QLabel, QLineEdit, QMainWindow, QMenu,
                               QMessageBox, QPushButton, QScrollArea, QSizePolicy, QStackedWidget, QSystemTrayIcon,
                               QToolButton, QVBoxLayout, QWidget)

from . import audio
from . import config as C
from . import icons as IC
from . import theme as T
from .charts import ParametricEQCanvas, PitchGraph, ResonanceBar, SignalChainStrip, VocalWeightMeter, VowelSpaceWidget
from .dialogs import CalibrationDialog, DiagnosticsDialog, SetupWizardDialog, build_diagnostics_report
from .integrations import LocalAPIServer, LocalIPCServer, VRChatOSCListener
from .rvc_tab import PersonaTab
from .widgets import (Backdrop, Card, LevelMeter, Logo, MiniHUDWindow, ParamRow, PowerButton, PresetCard, Segmented,
                      ThinBar, ToastStack, ToggleRow, label)
from .workspaces import CoachWorkspace, SystemWorkspace, TestLabWorkspace

_WIN_WINTYPES = None
if C.IS_WIN:
    from ctypes import wintypes as _WIN_WINTYPES  # type: ignore[no-redef]


def _parse_semver(tag: str) -> tuple[int, int, int, int, str] | None:
    m = re.match(r"^[vV]?(\d+)\.(\d+)\.(\d+)(?:-(.+))?$", tag.strip())
    if not m:
        return None
    pre = m.group(4) or ""
    return (int(m.group(1)), int(m.group(2)), int(m.group(3)), 0 if pre else 1, pre)


def _decode_wav_stdlib(src: Path) -> list[float]:
    """Decode 16-bit PCM, 24-bit PCM, or 32-bit IEEE float WAV to 48 kHz mono float32 list without ffmpeg."""
    raw_file = src.read_bytes()
    if len(raw_file) < 12 or raw_file[:4] != b"RIFF" or raw_file[8:12] != b"WAVE":
        raise RuntimeError("Not a valid RIFF/WAVE file (install ffmpeg for MP3/FLAC/OGG/M4A)")
    fmt_tag = ch = sr = bits = 0
    data_bytes = b""
    pos = 12
    while pos + 8 <= len(raw_file):
        cid = raw_file[pos:pos + 4]
        csz = struct.unpack_from("<I", raw_file, pos + 4)[0]
        body_start = pos + 8
        body_end = min(len(raw_file), body_start + csz)
        if cid == b"fmt " and body_end - body_start >= 16:
            fmt_tag, ch, sr, _br, _ba, bits = struct.unpack_from("<HHIIHH", raw_file, body_start)
            if fmt_tag == 0xFFFE and body_end - body_start >= 40:
                fmt_tag = struct.unpack_from("<H", raw_file, body_start + 24)[0]
        elif cid == b"data":
            data_bytes = raw_file[body_start:body_end]
        pos = body_start + csz + (csz & 1)
    if ch <= 0 or sr <= 0 or not data_bytes:
        raise RuntimeError("Empty or unreadable WAV file")
    bytes_per_sample = bits // 8
    frame_bytes = ch * bytes_per_sample
    if bytes_per_sample == 0 or len(data_bytes) < frame_bytes:
        raise RuntimeError("WAV file contains no audio frames")
    nf = len(data_bytes) // frame_bytes
    usable = data_bytes[:nf * frame_bytes]
    if fmt_tag == 1 and bits == 16:
        samps = struct.unpack(f"<{nf * ch}h", usable)
        scale = 1.0 / (ch * 32768.0)
        mono = [sum(samps[i:i + ch]) * scale for i in range(0, len(samps), ch)]
    elif fmt_tag == 1 and bits == 24:
        mono = []
        inv = 1.0 / (ch * 8388608.0)
        mv = memoryview(usable)
        for fi in range(nf):
            acc = 0.0
            base = fi * frame_bytes
            for c in range(ch):
                o = base + c * 3
                v = mv[o] | (mv[o + 1] << 8) | (mv[o + 2] << 16)
                if v & 0x800000:
                    v -= 0x1000000
                acc += v
            mono.append(acc * inv)
    elif fmt_tag == 3 and bits == 32:
        samps = struct.unpack(f"<{nf * ch}f", usable)
        inv = 1.0 / ch
        mono = []
        for i in range(0, len(samps), ch):
            acc = 0.0
            for x in samps[i:i + ch]:
                acc += x if math.isfinite(x) else 0.0
            mono.append(max(-1.0, min(1.0, acc * inv)))
    else:
        raise RuntimeError(f"Without ffmpeg, only 16/24-bit PCM or 32-bit float WAV is supported (got fmt={fmt_tag}, {bits}-bit)")
    if sr != 48000 and mono:
        n_out = max(1, int(round(len(mono) * 48000.0 / sr)))
        last = len(mono) - 1
        ratio = sr / 48000.0
        mono = [
            mono[min(last, int(i * ratio))] * (1.0 - (i * ratio - min(last, int(i * ratio))))
            + mono[min(last, min(last, int(i * ratio)) + 1)] * (i * ratio - min(last, int(i * ratio)))
            for i in range(n_out)
        ]
    return mono


def pitch_word(hz: float) -> str:
    if not math.isfinite(hz) or hz <= 0:
        return ""
    if hz < 100:
        return "very deep"
    if hz < 135:
        return "typical male range"
    if hz < 165:
        return "between male and female"
    if hz < 255:
        return "typical female range"
    return "high"


def timbre_word(gm: float) -> str:
    if not math.isfinite(gm) or gm <= 0:
        return ""
    if gm < 1180:
        return "large, deep resonance"
    if gm < 1295:
        return "average male resonance"
    if gm < 1370:
        return "androgynous resonance"
    return "feminine resonance"


class _TabsFacade:
    """Backward-compatible facade over the v3.0 6-workspace QStackedWidget."""

    TITLES = ("Live Stage", "Voice Studio", "Persona / Neural", "Voice Coach", "Test Lab", "System")

    def __init__(self, win: "MainWindow") -> None:
        self._win = win

    def count(self) -> int:
        return len(self.TITLES)

    def tabText(self, idx: int) -> str:
        return self.TITLES[idx] if 0 <= idx < len(self.TITLES) else ""

    def currentIndex(self) -> int:
        return self._win.ws_stack.currentIndex()

    def setCurrentIndex(self, idx: int) -> None:
        self._win.switch_workspace(idx)


class _ParamUndoCmd(QUndoCommand):
    """Mergeable slider undo/redo command."""

    def __init__(self, win: "MainWindow", key: str, old_val: float, new_val: float) -> None:
        super().__init__(f"Change {key}")
        self._win = win
        self.key = key
        self.old_val = old_val
        self.new_val = new_val
        self._ts = time.monotonic()
        self._first = True

    def id(self) -> int:
        return 1000 + (hash(self.key) & 0xFFFF)

    def mergeWith(self, other: QUndoCommand) -> bool:
        if not isinstance(other, _ParamUndoCmd) or other.key != self.key:
            return False
        if other._ts - self._ts > 0.75:
            return False
        self.new_val = other.new_val
        self._ts = other._ts
        return True

    def redo(self) -> None:
        if self._first:
            self._first = False
            return
        self._win._apply_param_direct(self.key, self.new_val)

    def undo(self) -> None:
        self._win._apply_param_direct(self.key, self.old_val)


class _SnapshotUndoCmd(QUndoCommand):
    """Atomic multi-parameter undo/redo command (presets, imports, resets)."""

    def __init__(self, win: "MainWindow", desc: str, before: dict[str, float], after: dict[str, float],
                 preset_before: str, preset_after: str,
                 flags_before: dict | None = None, flags_after: dict | None = None) -> None:
        super().__init__(desc)
        self._win = win
        self._before = before
        self._after = after
        self._pb = preset_before
        self._pa = preset_after
        self._fb = flags_before
        self._fa = flags_after
        self._first = True

    def redo(self) -> None:
        if self._first:
            self._first = False
            return
        self._win._restore_param_snapshot(self._after, self._pa, self._fa)

    def undo(self) -> None:
        self._win._restore_param_snapshot(self._before, self._pb, self._fb)


def _vdivider(height: int = 22) -> QFrame:
    f = QFrame()
    f.setObjectName("Divider")
    f.setFixedSize(1, height)
    return f


def _osc_bool(val, fallback: bool) -> bool:
    if isinstance(val, bool):
        return val
    if isinstance(val, (int, float)):
        return float(val) != 0.0
    if isinstance(val, str):
        s = val.strip().lower()
        if s in ("0", "0.0", "false", "off", "no", ""):
            return False
        if s in ("1", "1.0", "true", "on", "yes"):
            return True
    return fallback


class MainWindow(QMainWindow):
    def __init__(self, demo: bool = False, force_mode: int | None = None, force_theme: str | None = None) -> None:
        super().__init__()
        self.demo = demo
        self._no_persist = demo or (force_mode is not None) or (force_theme is not None)
        self.cfg = dict(C.DEFAULTS) if demo else C.load()
        if demo:
            self.cfg["mode_profiles"] = {}
            self.cfg["custom_presets"] = {}
            self.cfg["persona_profiles"] = {}
            self.cfg["coach_history"] = []
            self.cfg["hotkeys"] = dict(C.DEFAULT_HOTKEYS)
            self.cfg["app_profiles"] = {}
            self.cfg["first_run_done"] = True
        if force_mode is not None:
            self.cfg["voice_mode"] = int(force_mode)
            preset = C.presets_for(self.cfg["voice_mode"])[self.cfg["preset"]]
            for k in C.PRESET_KEYS:
                self.cfg[k] = preset[k]
        if force_theme is not None:
            self.cfg["theme_name"] = force_theme
        T.REDUCED_MOTION = bool(self.cfg.get("reduced_motion", False))
        T.set_theme(
            theme_name=str(self.cfg.get("theme_name", "auto")),
            voice_mode=int(self.cfg.get("voice_mode", C.MODE_FEM)),
            custom_fem=str(self.cfg.get("custom_accent_fem", "#8b5cf6")),
            custom_masc=str(self.cfg.get("custom_accent_masc", "#2563eb")),
        )

        self.engine = audio.Engine()
        self.vmic = audio.VirtualMic()
        self.echo = audio.EchoCancel()
        self.state = "stopped"
        self.quitting = False
        self.prev_default_source: str | None = self.cfg.get("prev_default_source") or None
        self.sources: list[tuple[str, str]] = []
        self.sinks: list[tuple[str, str]] = []
        self.rec_win_active = False
        self._pending_unlinks: list = []
        self.play_proc: subprocess.Popen | None = None
        self._win_playing = False
        self.last_recording: Path | None = None
        self.last_dry_recording: Path | None = None
        self._active_rec_path: Path | None = None
        self._active_rec_dry_path: Path | None = None
        self._seek_tmp_wav: Path | None = None
        self._seek_seq = 0
        self._prev_recording: Path | None = None
        self._prev_dry_recording: Path | None = None
        self.rec_left = 0
        self.last_sw_count = 0
        self._last_rep = 0
        self._awaiting_relearn_epoch: int | None = None
        self._calib_end_t = 0.0
        self._calib_vbins = 0
        self._calib_dialog: CalibrationDialog | None = None
        self._calib_snapshot: dict | None = None
        self._np_state = 0
        self._np_unavailable = False
        self._np_warn_ts = 0.0
        self._rvc_active_state = 0
        self._last_meter: dict = {}
        self._connected_apps: list[str] = []
        self._warnings_log: list[str] = []
        self._graph_warn_ts = 0.0
        self._reconnect_tries = 0
        self._active_in_dev = ""
        self._active_mon_dev = ""
        self._quiet_bypass = False
        self._suppress_mode_toast = False
        self._rec_finalize_tries = 0
        self._workers: set[audio.AsyncWorker] = set()
        self._lifecycle_busy = False
        self._desired_state: str | None = None
        self._apps_worker: audio.AsyncWorker | None = None
        self._file_worker: audio.AsyncWorker | None = None
        self._file_proc_lock = threading.Lock()
        self._file_proc: subprocess.Popen | None = None
        self._update_worker: audio.AsyncWorker | None = None
        self._update_resp_lock = threading.Lock()
        self._update_resp = None
        self._hotkeys_registered = False
        self._hotkey_hwnd: int | None = None
        self._full_width = int(self.cfg.get("full_width", 1360))
        self._playing_dry: bool | None = None
        self._play_start_t = 0.0
        self._play_dur_s = 0.0
        self._pending_wizard_calib = False
        self._status_snap: dict = {}
        self._param_prev: dict[str, float] = {}
        self._muted = False
        self._hud: MiniHUDWindow | None = None
        self._ipc: LocalIPCServer | None = None
        self._api: LocalAPIServer | None = None
        self._osc: VRChatOSCListener | None = None
        self.manual_relearn_t = 0.0
        self.last_info_t = 0.0
        self.errors: list[str] = []
        self.undo_stack = QUndoStack(self)

        self.setWindowTitle(C.APP_NAME)
        icon_path = C.ASSETS / ("icon.ico" if C.IS_WIN else "icon.svg")
        self.app_icon = QIcon(str(icon_path)) if icon_path.exists() else QIcon()
        self.setWindowIcon(self.app_icon)

        self.save_timer = QTimer(self, singleShot=True, interval=600)
        self.save_timer.timeout.connect(self.save_config)
        self.rec_timer = QTimer(self, interval=1000)
        self.rec_timer.timeout.connect(self._rec_tick)
        self.win_play_timer = QTimer(self, singleShot=True, interval=120)
        self.win_play_timer.timeout.connect(self._poll_rec_finalized)
        self.win_play_end_timer = QTimer(self, singleShot=True)
        self.win_play_end_timer.timeout.connect(self._on_win_play_ended)
        self._play_progress_timer = QTimer(self, interval=50)
        self._play_progress_timer.timeout.connect(self._tick_playhead)
        self.autostart_timer = QTimer(self, singleShot=True, interval=400)
        self.autostart_timer.timeout.connect(self.start)
        self.apps_timer = QTimer(self, interval=4000)
        self.apps_timer.timeout.connect(self._poll_connected_apps)
        self.reconnect_timer = QTimer(self, singleShot=True, interval=2000)
        self.reconnect_timer.timeout.connect(self._attempt_reconnect)

        self.engine.ready.connect(self._on_ready)
        self.engine.meter.connect(self._on_meter)
        self.engine.spectrum.connect(self._on_spectrum)
        self.engine.warning.connect(self._on_warning)
        self.engine.error.connect(self._on_error)
        self.engine.exited.connect(self._on_exit)

        self._build()
        self.tabs = _TabsFacade(self)
        self._load_values()
        self._refresh_devices()
        self._shortcuts()
        self._tray()
        self._set_state("stopped")

        geo = self.cfg.get("geometry")
        if geo and not demo:
            self.restoreGeometry(QByteArray.fromBase64(geo.encode()))
        else:
            screen = QApplication.primaryScreen()
            if screen is not None:
                ag = screen.availableGeometry()
                self.resize(min(1360, max(1000, ag.width() - 40)), min(880, max(680, ag.height() - 60)))
            else:
                self.resize(1360, 880)

        if bool(self.cfg.get("simple_mode", False)) and not demo:
            self.simple_btn.blockSignals(True)
            self.simple_btn.setChecked(True)
            self.simple_btn.blockSignals(False)
            self._apply_simple_mode(True)
        if bool(self.cfg.get("compact_mode", False)) and not demo:
            self.compact_btn.blockSignals(True)
            self.compact_btn.setChecked(True)
            self.compact_btn.blockSignals(False)
            self._on_compact(True, save=False)
        elif not demo:
            last_ws = int(self.cfg.get("last_workspace", 0))
            if 0 <= last_ws <= 5 and not (self.simple_btn.isChecked() and last_ws in (1, 3)):
                self.switch_workspace(last_ws)
        if C.IS_WIN and not demo and bool(self.cfg.get("global_hotkeys", False)):
            self._set_global_hotkeys(True)
        if bool(self.cfg.get("hud_visible", False)) and not demo:
            self.hud_btn.setChecked(True)
        self._refresh_status_snapshot()

        if demo:
            self._start_demo()
        else:
            self._start_integrations()
            if not C.IS_WIN and self.prev_default_source:
                if audio.default_device("sources") == C.VIRTUAL_MIC:
                    try:
                        audio.set_default_source(self.prev_default_source)
                    except Exception:
                        pass
                self.prev_default_source = None
                self.cfg["prev_default_source"] = ""
                self._save_prev_default_source("")
            if self.cfg["autostart"]:
                self.autostart_timer.start()
            else:
                self._ensure_vmic_async()
            if not self.cfg.get("first_run_done", False):
                QTimer.singleShot(550, self._open_setup_wizard)

    # ================================================================== workers & helpers
    def _track_worker(self, w: audio.AsyncWorker) -> None:
        self._workers.add(w)

        def _cleanup() -> None:
            self._workers.discard(w)
            w.deleteLater()

        w.finished.connect(_cleanup)

    def _ensure_vmic_async(self) -> None:
        w = audio.AsyncWorker(self.vmic.ensure, self)
        self._track_worker(w)

        def on_done(ok, _exc):
            if self.quitting:
                return
            if C.IS_WIN and hasattr(self, "vmic_lbl"):
                self.vmic_lbl.setText(audio.virtual_mic_display_name(force=False))
            if not ok:
                msg = ("Virtual audio driver not found. Install VB-Cable or Virtual-Audio-Driver and restart."
                       if C.IS_WIN else "Could not create the virtual microphone (pw-loopback).")
                self.toast.show_message(msg, T.RED, 7000)

        w.done.connect(on_done)
        w.start()

    # ================================================================== UI construction (v3.0 6-Workspace Studio)
    def _build(self) -> None:
        root = Backdrop()
        root.setObjectName("Root")
        self.setCentralWidget(root)
        outer = QVBoxLayout(root)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(0)

        # ---- 1. Persistent Top Command Bar
        self.topbar = QFrame()
        self.topbar.setObjectName("TopBar")
        self.topbar.setFixedHeight(54)
        top = QHBoxLayout(self.topbar)
        top.setContentsMargins(10, 6, 10, 6)
        top.setSpacing(5)

        top.addWidget(Logo(34))
        tcol = QVBoxLayout()
        tcol.setSpacing(0)
        self.title_lbl = label(C.APP_NAME, "AppTitle")
        self.subtitle_lbl = label("", "AppSubtitle")
        tcol.addWidget(self.title_lbl)
        tcol.addWidget(self.subtitle_lbl)
        top.addLayout(tcol)

        self._top_div1 = _vdivider(24)
        top.addWidget(self._top_div1)

        self.engine_mode_pill = Segmented([
            (0, "Pure DSP", "Preserves your own voice identity · lowest latency (~85 ms)"),
            (1, "Hybrid", "Pure DSP + FlashSR neural air (48 kHz, +40 ms)"),
            (2, "Persona", "RVC v2 ONNX neural voice identity (replaces vocal timbre)"),
        ])
        self.engine_mode_pill.setFixedWidth(176)
        self.engine_mode_pill.setFixedHeight(32)
        self.engine_mode_pill.changed.connect(self._on_engine_mode_pill)
        top.addWidget(self.engine_mode_pill)

        top.addStretch(1)

        self.voice_mode_seg = Segmented([
            (C.MODE_FEM, "♀ Feminine", "Shift voice toward a natural feminine range"),
            (C.MODE_MASC, "♂ Masculine", "Shift voice toward a natural masculine range"),
        ])
        self.voice_mode_seg.setFixedWidth(166)
        self.voice_mode_seg.setFixedHeight(32)
        self.voice_mode_seg.changed.connect(self._on_voice_mode)
        top.addWidget(self.voice_mode_seg)

        self._top_div2 = _vdivider(24)
        top.addWidget(self._top_div2)

        mon_grp = QHBoxLayout()
        mon_grp.setContentsMargins(0, 0, 0, 0)
        mon_grp.setSpacing(2)
        self.mon_chip = QPushButton(" Monitor")
        self.mon_chip.setObjectName("AccentChip")
        self.mon_chip.setCheckable(True)
        self.mon_chip.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.mon_chip.setToolTip("Hear myself through headphones (M)")
        self.mon_chip.toggled.connect(self._on_mon_chip)
        mon_grp.addWidget(self.mon_chip)
        self.mon_menu_btn = QPushButton("▾")
        self.mon_menu_btn.setObjectName("IconBtn")
        self.mon_menu_btn.setFixedSize(22, 28)
        self.mon_menu_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.mon_menu_btn.setToolTip("Quick Monitor output device & volume")
        self.mon_menu_btn.clicked.connect(self._open_monitor_quick_menu)
        mon_grp.addWidget(self.mon_menu_btn)
        top.addLayout(mon_grp)

        self.bypass_btn = QPushButton("A/B Bypass")
        self.bypass_btn.setObjectName("Chip")
        self.bypass_btn.setCheckable(True)
        self.bypass_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.bypass_btn.setToolTip("Compare with your unprocessed real voice (B)")
        self.bypass_btn.toggled.connect(self._on_bypass)
        top.addWidget(self.bypass_btn)

        self.mute_btn = QPushButton("Mute")
        self.mute_btn.setObjectName("MuteChip")
        self.mute_btn.setCheckable(True)
        self.mute_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.mute_btn.setToolTip("Instant click-free virtual mic mute")
        self.mute_btn.toggled.connect(self._on_mute)
        top.addWidget(self.mute_btn)

        self._top_div3 = _vdivider(24)
        top.addWidget(self._top_div3)

        self.hud_btn = QPushButton("HUD")
        self.hud_btn.setObjectName("AccentChip")
        self.hud_btn.setCheckable(True)
        self.hud_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.hud_btn.setToolTip("Toggle floating always-on-top Mini-HUD pill for gaming/streaming")
        self.hud_btn.toggled.connect(self._on_hud_toggle)
        top.addWidget(self.hud_btn)

        self.compact_btn = QPushButton("Compact")
        self.compact_btn.setObjectName("AccentChip")
        self.compact_btn.setCheckable(True)
        self.compact_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.compact_btn.setToolTip("Toggle compact mini-window (hides graph & rail)")
        self.compact_btn.toggled.connect(self._on_compact)
        top.addWidget(self.compact_btn)

        self.ver_btn = QPushButton(f"v{C.VERSION}")
        self.ver_btn.setObjectName("Link")
        self.ver_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.ver_btn.setToolTip("Check GitHub for updates")
        self.ver_btn.clicked.connect(self._check_updates)
        top.addWidget(self.ver_btn)
        outer.addWidget(self.topbar)

        # ---- 2. Center Body: Slim Left Navigation Rail + 6-Workspace Stack
        mid = QHBoxLayout()
        mid.setContentsMargins(0, 0, 0, 0)
        mid.setSpacing(0)
        outer.addLayout(mid, 1)

        self.nav_rail = QFrame()
        self.nav_rail.setObjectName("NavRail")
        self.nav_rail.setFixedWidth(84)
        nlay = QVBoxLayout(self.nav_rail)
        nlay.setContentsMargins(7, 10, 7, 10)
        nlay.setSpacing(6)
        self.nav_btns: list[QToolButton] = []
        nav_specs = [
            (0, "Stage", "mic", "Live Stage — Power, Presets, Pitch & Voice Profile"),
            (1, "Studio", "sliders", "Voice Studio — Live 32-band EQ, 2D Vowel Space, Character & Dynamics"),
            (2, "Persona", "sparkles", "Persona / Neural — RVC v2 ONNX, FAISS .index & Dual-Voice Morph"),
            (3, "Coach", "coach", "Voice Coach — Natural pitch corridor & vowel resonance training"),
            (4, "Test Lab", "wave", "Test & Audition Lab — Waveform A/B scrubber, Re-Audition & Offline Files"),
            (5, "System", "settings", "Devices, 6 Themes, Hotkeys, VRChat OSC, OBS Overlay & Diagnostics"),
        ]
        for idx, text, icon_name, tip in nav_specs:
            btn = QToolButton()
            btn.setObjectName("NavBtn")
            btn.setText(text)
            btn.setToolTip(tip)
            btn.setCheckable(True)
            btn.setToolButtonStyle(Qt.ToolButtonStyle.ToolButtonTextUnderIcon)
            btn.setIconSize(QSize(19, 19))
            btn.setFixedSize(70, 56)
            btn.setCursor(Qt.CursorShape.PointingHandCursor)
            btn.setProperty("icon_name", icon_name)
            btn.clicked.connect(lambda _c, i=idx: self.switch_workspace(i))
            nlay.addWidget(btn)
            self.nav_btns.append(btn)
        nlay.addStretch(1)
        self.simple_btn = QPushButton("Simple")
        self.simple_btn.setObjectName("AccentChip")
        self.simple_btn.setCheckable(True)
        self.simple_btn.setFixedWidth(68)
        self.simple_btn.setToolTip("Simple Mode hides Studio & Coach for a streamlined essentials view")
        self.simple_btn.toggled.connect(self._on_simple_toggle)
        nlay.addWidget(self.simple_btn, 0, Qt.AlignmentFlag.AlignHCenter)
        mid.addWidget(self.nav_rail)

        # Workspace container
        ws_wrap = QWidget()
        ws_lay = QVBoxLayout(ws_wrap)
        ws_lay.setContentsMargins(16, 14, 16, 12)
        ws_lay.setSpacing(0)
        self.ws_stack = QStackedWidget()
        ws_lay.addWidget(self.ws_stack, 1)
        mid.addWidget(ws_wrap, 1)

        self.rows: dict[str, ParamRow] = {}
        self.ws_stack.addWidget(self._build_live_stage())       # 0
        self.ws_stack.addWidget(self._build_voice_studio())     # 1
        self.persona_tab = PersonaTab(self.cfg)
        self.persona_tab.paramChanged.connect(self._on_rvc_param)
        self.persona_tab.enableChanged.connect(self._on_rvc_enable)
        self.persona_tab.loadRequested.connect(self._on_rvc_load)
        self.persona_tab.loadMorphRequested.connect(self._on_rvc_load_morph)
        self.persona_tab.unloadRequested.connect(lambda: self.engine.send_line("rvc_unload"))
        self.persona_tab.configDirty.connect(self._schedule_save)
        self.persona_tab.toastRequested.connect(lambda msg, col, ms: self.toast.show_message(msg, col, ms))
        self.ws_stack.addWidget(self._scroll(self.persona_tab)) # 2

        self.coach_ws = CoachWorkspace(self.cfg, bypass_getter=self.bypass_btn.isChecked)
        self.coach_ws.bypassRequested.connect(self._on_coach_bypass)
        self.coach_ws.startEngineRequested.connect(self.start)
        self.coach_ws.historyUpdated.connect(self._schedule_save)
        self.coach_ws.toastRequested.connect(lambda msg, col, ms: self.toast.show_message(msg, col, ms))
        self.ws_stack.addWidget(self._scroll(self.coach_ws))    # 3

        self.test_ws = TestLabWorkspace(self.cfg)
        self.test_ws.recordRequested.connect(self.record_sample)
        self.test_ws.playChangedRequested.connect(lambda: self.play_sample(dry=False))
        self.test_ws.playOriginalRequested.connect(lambda: self.play_sample(dry=True))
        self.test_ws.auditionReprocessRequested.connect(self.audition_reprocess_dry_take)
        self.test_ws.processFileRequested.connect(self.process_audio_file)
        self.test_ws.openFolderRequested.connect(self.open_folder)
        self.test_ws.takeSelected.connect(self._on_take_selected)
        self.test_ws.deleteTakeRequested.connect(self._on_delete_take)
        self.test_ws.presetRequested.connect(self.apply_preset)
        self.test_ws.recordDurationChanged.connect(lambda _s: self._schedule_save())
        self.test_ws.fileDropped.connect(lambda p: self._run_offline_file(Path(p), label_prefix="test"))
        self.test_ws.waveform.seekRequested.connect(self._on_waveform_seek)
        self.rec_btn = self.test_ws.rec_btn
        self.play_btn = self.test_ws.play_btn
        self.play_dry_btn = self.test_ws.play_dry_btn
        self.test_file_btn = self.test_ws.test_file_btn
        self.rec_lbl = self.test_ws.rec_lbl
        self.ws_stack.addWidget(self._scroll(self.test_ws))     # 4

        self.system_ws = SystemWorkspace(self.cfg)
        self.in_combo = self.system_ws.in_combo
        self.mon_combo = self.system_ws.mon_combo
        self.mon_toggle = self.system_ws.mon_toggle
        self.lowlat = self.system_ws.lowlat
        self.echo_toggle = self.system_ws.echo_toggle
        self.defmic = self.system_ws.defmic
        self.autostart = self.system_ws.autostart
        self.tray_toggle = self.system_ws.tray_toggle
        self.close_tray = self.system_ws.close_tray
        self.hotkey_toggle = self.system_ws.hotkey_toggle
        self.upd_lbl = self.system_ws.update_lbl
        self.rows["mon_gain"] = self.system_ws.mon_gain_row
        self._param_prev["mon_gain"] = float(self.cfg["mon_gain"])
        self.system_ws.mon_gain_row.changed.connect(self._on_param)
        self.system_ws.mon_gain_row.reset.connect(self._reset_param)
        self.in_combo.popupOpened.connect(self._on_combo_popup)
        self.in_combo.activated.connect(lambda _i: self._devices_changed())
        self.mon_combo.popupOpened.connect(self._on_combo_popup)
        self.mon_combo.activated.connect(lambda _i: self._devices_changed())
        self.system_ws.refresh_btn.clicked.connect(lambda: self._refresh_devices(force=True))
        self.mon_toggle.toggle.toggled.connect(self._on_monitor)
        self.lowlat.toggle.toggled.connect(lambda _v: self._on_audio_option_changed())
        self.echo_toggle.toggle.toggled.connect(lambda _v: self._on_audio_option_changed())
        self.defmic.toggle.toggled.connect(self._on_default_mic)
        self.autostart.toggle.toggled.connect(lambda _v: self._schedule_save())
        self.tray_toggle.toggle.toggled.connect(self._on_tray_toggle)
        self.close_tray.toggle.toggled.connect(lambda _v: self._schedule_save())
        self.hotkey_toggle.toggle.toggled.connect(self._on_hotkey_toggle)
        self.system_ws.themeChanged.connect(self._on_theme_changed)
        self.system_ws.customAccentChanged.connect(self._on_custom_accent)
        self.system_ws.reducedMotionChanged.connect(self._on_reduced_motion)
        self.system_ws.wizardRequested.connect(self._open_setup_wizard)
        self.system_ws.diagnosticsRequested.connect(self._open_diagnostics)
        self.system_ws.backupExportRequested.connect(self._export_full_backup)
        self.system_ws.backupImportRequested.connect(self._import_full_backup)
        self.system_ws.oscToggled.connect(self._on_osc_toggled)
        self.system_ws.apiToggled.connect(self._on_api_toggled)
        self.system_ws.checkUpdateRequested.connect(self._check_updates)
        self.system_ws.hudOpacityChanged.connect(self._on_hud_opacity)
        self.system_ws.hudClickthroughChanged.connect(self._on_hud_clickthrough)
        self.system_ws.toastRequested.connect(lambda msg, col, ms: self.toast.show_message(msg, col, ms))
        self.ws_stack.addWidget(self.system_ws)                 # 5

        # ---- 3. Persistent Bottom I/O & Telemetry Strip
        self.bottom_strip = QFrame()
        self.bottom_strip.setObjectName("BottomStrip")
        self.bottom_strip.setFixedHeight(44)
        bl = QHBoxLayout(self.bottom_strip)
        bl.setContentsMargins(14, 4, 14, 4)
        bl.setSpacing(8)

        bl.addWidget(label("Mic", "Muted"))
        self.in_meter = LevelMeter(T.CYAN, T.INPUT_HI, draggable_marker=True)
        self.in_meter.setMinimumWidth(85)
        self.in_meter.setMaximumWidth(190)
        self.in_meter.setToolTip("Mic level (drag the yellow gate threshold directly; click red LED to clear clip)")
        self.in_meter.gateDragged.connect(self._on_meter_gate_dragged)
        bl.addWidget(self.in_meter, 1)
        self.in_db = label("–", "MonoMuted")
        self.in_db.setFixedWidth(44)
        bl.addWidget(self.in_db)

        bl.addWidget(label("Out", "Muted"))
        self.out_meter = LevelMeter(T.VIOLET, T.PINK)
        self.out_meter.setMinimumWidth(85)
        self.out_meter.setMaximumWidth(190)
        self.out_meter.setToolTip("Virtual mic output RMS + true-peak (-0.5 dBTP limiter)")
        bl.addWidget(self.out_meter, 1)
        self.out_db = label("–", "MonoMuted")
        self.out_db.setFixedWidth(44)
        bl.addWidget(self.out_db)

        self._bot_div1 = _vdivider(20)
        bl.addWidget(self._bot_div1)

        self.gate_lbl = label("○  ready", "StatusPill")
        self.gate_lbl.setMinimumWidth(90)
        self.gate_lbl.setAlignment(Qt.AlignmentFlag.AlignCenter)
        bl.addWidget(self.gate_lbl)
        self.telemetry_lbl = label("", "MonoMuted")
        bl.addWidget(self.telemetry_lbl, 2)
        self.level_hint = label("", "Faint")
        bl.addWidget(self.level_hint)
        self.lat_lbl = label("", "MonoMuted")
        bl.addWidget(self.lat_lbl)

        self._bot_div2 = _vdivider(20)
        bl.addWidget(self._bot_div2)

        self.undo_btn = QPushButton()
        self.undo_btn.setObjectName("IconBtn")
        self.undo_btn.setFixedSize(28, 28)
        self.undo_btn.setToolTip("Undo (Ctrl+Z)")
        self.undo_btn.setEnabled(False)
        self.undo_btn.clicked.connect(self.undo_stack.undo)
        self.redo_btn = QPushButton()
        self.redo_btn.setObjectName("IconBtn")
        self.redo_btn.setFixedSize(28, 28)
        self.redo_btn.setToolTip("Redo (Ctrl+Y)")
        self.redo_btn.setEnabled(False)
        self.redo_btn.clicked.connect(self.undo_stack.redo)
        self.undo_stack.canUndoChanged.connect(self.undo_btn.setEnabled)
        self.undo_stack.canRedoChanged.connect(self.redo_btn.setEnabled)
        bl.addWidget(self.undo_btn)
        bl.addWidget(self.redo_btn)
        outer.addWidget(self.bottom_strip)

        self.toast = ToastStack(root)
        self.switch_workspace(0)
        self._refresh_nav_icons()

    def _build_live_stage(self) -> QWidget:
        page = QWidget()
        cols = QHBoxLayout(page)
        cols.setContentsMargins(0, 0, 0, 0)
        cols.setSpacing(14)

        # ---- Left Column: Hero + Presets + Core Macros
        left = QVBoxLayout()
        left.setContentsMargins(0, 0, 6, 0)
        left.setSpacing(12)
        left_w = QWidget()
        left_w.setLayout(left)
        self.left_scroll = self._scroll(left_w)
        self.left_scroll.setMinimumWidth(380)
        self.left_scroll.setMaximumWidth(490)
        cols.addWidget(self.left_scroll)

        hero = Card()
        hl = QHBoxLayout()
        hl.setSpacing(14)
        self.power = PowerButton(80)
        self.power.setToolTip("Start / stop voice changer (Space)")
        self.power.clicked.connect(self.toggle)
        hl.addWidget(self.power)
        sc = QVBoxLayout()
        sc.setSpacing(3)
        sc.addStretch(1)
        self.status_title = label("Ready", "StatusTitle")
        sc.addWidget(self.status_title)
        self.status_detail = label("Press the button to start", "Muted", wrap=True)
        sc.addWidget(self.status_detail)
        mic_row = QHBoxLayout()
        mic_row.setSpacing(6)
        mic_row.addWidget(label("Apps use", "Faint"))
        self.vmic_lbl = label(C.VIRTUAL_MIC_DESC, "MicName", wrap=True)
        mic_row.addWidget(self.vmic_lbl, 1)
        sc.addLayout(mic_row)
        self.apps_badge_lbl = label("", "Faint", wrap=True)
        sc.addWidget(self.apps_badge_lbl)
        sc.addStretch(1)
        hl.addLayout(sc, 1)
        hero.body.addLayout(hl)
        left.addWidget(hero)

        self.stage_persona_banner = QFrame()
        self.stage_persona_banner.setObjectName("NoticeBanner")
        spb = QHBoxLayout(self.stage_persona_banner)
        spb.setContentsMargins(12, 8, 10, 8)
        spb.setSpacing(8)
        spb.addWidget(label("Persona (RVC v2) active — Pure-DSP controls below are bypassed.", "Muted", wrap=True), 1)
        open_p = QPushButton("Open")
        open_p.setObjectName("AccentChip")
        open_p.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        open_p.clicked.connect(lambda: self.switch_workspace(2))
        spb.addWidget(open_p)
        self.stage_persona_banner.hide()
        left.addWidget(self.stage_persona_banner)

        voice = Card("Voice", "presets 1 · 2 · 3")
        prow = QHBoxLayout()
        prow.setSpacing(8)
        self.preset_cards: dict[str, PresetCard] = {}
        for i, (name, p) in enumerate(C.PRESETS.items(), start=1):
            card = PresetCard(name, p["desc"], p["intensity"], str(i))
            card.clicked.connect(lambda _c=False, n=name: self.apply_preset(n))
            prow.addWidget(card)
            self.preset_cards[name] = card
        voice.body.addLayout(prow)

        crow = QHBoxLayout()
        crow.setSpacing(6)
        self.custom_combo = QComboBox()
        self.custom_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.custom_combo.setMinimumContentsLength(12)
        self.custom_combo.setToolTip("Saved custom presets for this voice mode")
        self.custom_combo.activated.connect(lambda _i: self._apply_custom_preset())
        crow.addWidget(self.custom_combo, 1)
        save_p = QPushButton("Save…")
        save_p.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        save_p.clicked.connect(self._save_custom_preset)
        crow.addWidget(save_p)
        del_p = QPushButton("✕")
        del_p.setObjectName("IconBtn")
        del_p.setFixedWidth(32)
        del_p.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        del_p.setToolTip("Delete selected custom preset")
        del_p.clicked.connect(self._delete_custom_preset)
        crow.addWidget(del_p)
        io_p = QPushButton("Share ▾")
        io_p.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        io_p.setToolTip("Copy/paste Discord share codes or export/import JSON")
        io_menu = QMenu(self)
        io_menu.addAction("Copy Discord Share Code (n3k0://…)", self._copy_share_code)
        io_menu.addAction("Paste Share Code (n3k0://…)", self._paste_share_code)
        io_menu.addSeparator()
        io_menu.addAction("Export settings to JSON…", self._export_preset_json)
        io_menu.addAction("Import settings from JSON…", self._import_preset_json)
        io_p.setMenu(io_menu)
        crow.addWidget(io_p)
        voice.body.addLayout(crow)

        voice.body.addSpacing(2)
        voice.body.addWidget(label("Pitch mode", "Muted"))
        self.mode = Segmented([
            (C.PITCH_AUTO, "Auto · speech", "Learns your average pitch and shifts toward Target pitch."),
            (C.PITCH_FIXED, "Fixed shift", "Always shifts by a constant number of semitones."),
            (C.PITCH_OFF, "Off · singing", "Keeps your pitch / key untouched — timbre only (True-Env Cepstral)."),
        ])
        self.mode.changed.connect(self._on_mode)
        voice.body.addWidget(self.mode)
        for key in ("formant", "target_hz", "pitch_st"):
            voice.body.addWidget(self._param_row(key, label_width=108))

        self.mode_hint = label("", "Faint", wrap=True)
        voice.body.addWidget(self.mode_hint)

        # Compact 1-line Quick Pre-Denoiser bar (works even in Simple Mode; full slider lives in Studio)
        qd = QHBoxLayout()
        qd.setSpacing(5)
        qd.addWidget(label("Denoiser", "Muted"))
        self._qd_btns: dict[str, QPushButton] = {}
        for qid, qtxt, qtip in (
            ("off", "Off", "Disable pre-denoiser (lowest latency)"),
            ("bark", "Bark 5ms", "Fast pure-DSP spectral denoiser for fans & hum"),
            ("gtcrn", "GTCRN", "Bundled neural studio denoiser (27 ms) — kills keyboard clacks"),
        ):
            qb = QPushButton(qtxt)
            qb.setObjectName("AccentChip")
            qb.setCheckable(True)
            qb.setFixedHeight(26)
            qb.setFocusPolicy(Qt.FocusPolicy.NoFocus)
            qb.setToolTip(qtip)
            qb.clicked.connect(lambda _c, mode_id=qid: self._on_quick_denoise(mode_id))
            qd.addWidget(qb)
            self._qd_btns[qid] = qb
        qd.addStretch(1)
        self._qd_tune = QPushButton("Tune →")
        self._qd_tune.setObjectName("Link")
        self._qd_tune.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self._qd_tune.setToolTip("Open Input Cleanup, EQ & Dynamics in Voice Studio")
        self._qd_tune.clicked.connect(self._jump_to_studio)
        qd.addWidget(self._qd_tune)
        voice.body.addLayout(qd)

        left.addWidget(voice)
        left.addStretch(1)

        # ---- Right Column: Live Pitch v2 + Voice Profile + Modular Signal Chain
        self.right_widget = QWidget()
        right = QVBoxLayout(self.right_widget)
        right.setContentsMargins(0, 0, 0, 0)
        right.setSpacing(12)
        cols.addWidget(self.right_widget, 1)

        graph_card = Card("Live pitch")
        legend = QHBoxLayout()
        legend.setSpacing(12)
        self.legend_you = label("● you")
        self.legend_out = label("● output")
        self.legend_tgt = label("╌ target (drag)")
        for l in (self.legend_you, self.legend_out, self.legend_tgt):
            legend.addWidget(l)
        legend.addSpacing(8)
        self.span_btns: dict[int, QPushButton] = {}
        for sec in (5, 10, 30):
            sb = QPushButton(f"{sec}s")
            sb.setObjectName("AccentChip")
            sb.setCheckable(True)
            sb.setChecked(sec == 10)
            sb.setFixedHeight(24)
            sb.setFocusPolicy(Qt.FocusPolicy.NoFocus)
            sb.clicked.connect(lambda _c, s=sec: self._set_graph_span(s))
            legend.addWidget(sb)
            self.span_btns[sec] = sb
        graph_card.header.addLayout(legend)
        self.graph = PitchGraph()
        self.graph.targetDragged.connect(self._on_graph_target_dragged)
        graph_card.body.addWidget(self.graph, 1)
        right.addWidget(graph_card, 5)

        prof = Card("Your voice profile", "learned automatically while you talk")
        self.calib_btn = QPushButton("Calibrate")
        self.calib_btn.setObjectName("Link")
        self.calib_btn.setToolTip("Guided 2-phase voice calibration with live vowel-cluster lock rings")
        self.calib_btn.clicked.connect(self.start_calibration)
        prof.header.addWidget(self.calib_btn)
        self.relearn_btn = QPushButton("Relearn")
        self.relearn_btn.setObjectName("Link")
        self.relearn_btn.setToolTip("Forget the learned voice (e.g., when someone else speaks)")
        self.relearn_btn.clicked.connect(self.relearn)
        prof.header.addWidget(self.relearn_btn)

        g = QGridLayout()
        g.setHorizontalSpacing(22)
        g.setVerticalSpacing(3)
        for col, title in enumerate(("Your pitch", "Your timbre", "Applied now")):
            g.addWidget(label(title, "Muted"), 0, col)
        self.p_val = label("–", "BigValue")
        self.t_val = label("–", "BigValue")
        self.a_val = label("–", "BigValue")
        g.addWidget(self.p_val, 1, 0)
        g.addWidget(self.t_val, 1, 1)
        g.addWidget(self.a_val, 1, 2)
        self.p_word = label("", "Faint")
        self.t_word = label("", "Faint")
        self.applied_lbl = label("", "Faint")
        g.addWidget(self.p_word, 2, 0)
        g.addWidget(self.t_word, 2, 1)
        g.addWidget(self.applied_lbl, 2, 2)
        self.p_bar, self.t_bar = ThinBar(), ThinBar()
        g.addWidget(self.p_bar, 3, 0)
        g.addWidget(self.t_bar, 3, 1)
        for c in range(3):
            g.setColumnStretch(c, 1)
        prof.body.addLayout(g)

        self.res_bar = ResonanceBar()
        self.res_bar.setToolTip("Live vocal-tract resonance zone and formant frequencies (F1 / F2)")
        prof.body.addWidget(self.res_bar)

        self.adapt = ToggleRow(
            "Adapt to my voice",
            "Learns your baseline pitch & vocal-tract length so presets fit deep, medium, or high voices.",
            True,
        )
        self.adapt.toggle.toggled.connect(self._on_adapt)
        prof.body.addWidget(self.adapt)
        right.addWidget(prof)

        chain_card = Card("Signal chain", "click any module to jump to its controls")
        self.signal_chain = SignalChainStrip()
        self.signal_chain.stageClicked.connect(self._on_chain_stage_clicked)
        chain_card.body.addWidget(self.signal_chain)
        right.addWidget(chain_card)
        return page

    def _build_voice_studio(self) -> QWidget:
        inner = QWidget()
        lay = QVBoxLayout(inner)
        lay.setContentsMargins(0, 0, 6, 8)
        lay.setSpacing(12)

        # Honest Persona-Active bypass notice
        self.studio_persona_banner = QFrame()
        self.studio_persona_banner.setObjectName("NoticeBanner")
        sbl = QHBoxLayout(self.studio_persona_banner)
        sbl.setContentsMargins(14, 9, 14, 9)
        sbl.addWidget(label(
            "Persona / Neural Mode (RVC v2) is currently active — Pure-DSP EQ, Formant & Character sliders "
            "are bypassed until you switch back to Pure DSP.", "Muted", wrap=True), 1)
        back_dsp = QPushButton("Switch to Pure DSP")
        back_dsp.setObjectName("Primary")
        back_dsp.clicked.connect(lambda: self._on_engine_mode_pill(0))
        sbl.addWidget(back_dsp)
        self.studio_persona_banner.hide()
        lay.addWidget(self.studio_persona_banner)

        # Top row: Interactive Parametric EQ + 32-band Live FFT | 2D Vowel Space + Vocal Weight
        vis = QHBoxLayout()
        vis.setSpacing(12)

        eq_card = Card("Parametric EQ & Live 32-Band Spectrum", "drag nodes or double-click to reset to 0 dB")
        self.eq_canvas = ParametricEQCanvas()
        self.eq_canvas.bandChanged.connect(self._on_eq_canvas_dragged)
        eq_card.body.addWidget(self.eq_canvas, 1)
        vis.addWidget(eq_card, 13)

        ac_card = Card("Resonance & Vocal Weight", "real-time F1×F2 vowel cloud + H1*−H2*")
        self.studio_vowel = VowelSpaceWidget()
        self.studio_weight = VocalWeightMeter()
        ac_card.body.addWidget(self.studio_vowel, 1)
        ac_card.body.addWidget(self.studio_weight)
        vis.addWidget(ac_card, 9)
        lay.addLayout(vis, 3)

        # Bottom row: Tone & Character | Input Cleanup, Dynamics & Polish
        bot = QHBoxLayout()
        bot.setSpacing(12)

        tc = Card("Tone & Character Shaping", "acoustic cues beyond pitch")
        rst = QPushButton("Reset to preset")
        rst.setObjectName("AccentChip")
        rst.clicked.connect(self.reset_to_preset)
        tc.header.addWidget(rst)
        tc.body.addWidget(label("Tone EQ (synced with graph above)", "Faint"))
        for k in C.TONE_KEYS:
            tc.body.addWidget(self._param_row(k, label_width=154))
        tc.body.addSpacing(4)
        tc.body.addWidget(label("Voice Character & Pitch Limits", "Faint"))
        for k in C.CHARACTER_KEYS:
            tc.body.addWidget(self._param_row(k, label_width=154))
        tc.body.addWidget(self._param_row("max_st", label_width=154))
        self.auto_cep_toggle = ToggleRow(
            "Zero-PSOLA bypass when pitch shift ≈ 0",
            "Switches to True-Envelope Cepstral when pitch change is near zero (−50 ms latency).",
            False,
        )
        self.auto_cep_toggle.toggle.toggled.connect(lambda v: self._send_flag("auto_cep", v))
        tc.body.addWidget(self.auto_cep_toggle)
        tc.body.addWidget(label("Click any value pill to type exact numbers · Shift+drag for fine tuning", "Faint"))
        tc.body.addStretch(1)
        bot.addWidget(tc, 1)

        dc = Card("Input Cleanup, Dynamics & Polish", "pre-denoiser, FlashSR air, gate & true-peak limiter")
        dn_hdr = QHBoxLayout()
        dn_hdr.setSpacing(8)
        dn_hdr.addWidget(label("Pre-Denoiser", "Muted"))
        self.denoise_mode_seg = Segmented([
            (C.DENOISE_BARK, "Bark DSP · 5 ms", "Ultra-fast spectral denoiser for PC fans & hum"),
            (C.DENOISE_GTCRN, "GTCRN Neural · 27 ms", "Bundled 524 KB ONNX studio denoiser — kills keyboards & room echo"),
        ])
        self.denoise_mode_seg.setFixedHeight(28)
        self.denoise_mode_seg.changed.connect(self._on_denoise_mode)
        dn_hdr.addWidget(self.denoise_mode_seg, 1)
        dc.body.addLayout(dn_hdr)
        dc.body.addWidget(self._param_row("denoise", label_width=136))

        self.neural_toggle = ToggleRow(
            "Neural Polish (FlashSR)",
            "Hybrid DSP + neural 48 kHz upper air (+40 ms latency).",
            False,
        )
        self.neural_toggle.toggle.toggled.connect(self._on_neural)
        dc.body.addWidget(self.neural_toggle)

        self.autogate = ToggleRow(
            "Automatic noise gate",
            "Tracks ambient noise floor and sets the 10 ms look-ahead gate just above it.",
            True,
        )
        self.autogate.toggle.toggled.connect(self._on_autogate)
        dc.body.addWidget(self.autogate)
        dc.body.addWidget(self._param_row("gate", label_width=136))
        self.autolevel = ToggleRow(
            "Automatic level (K-weighted LUFS)",
            "Keeps quiet and loud speech consistent around −20 LUFS.",
            True,
        )
        self.autolevel.toggle.toggled.connect(lambda v: self._send_flag("auto_level", v))
        dc.body.addWidget(self.autolevel)
        for k in ("comp", "input_gain", "makeup", "wet"):
            dc.body.addWidget(self._param_row(k, label_width=136))
        dc.body.addStretch(1)
        bot.addWidget(dc, 1)

        lay.addLayout(bot, 4)
        return self._scroll(inner)

    def _param_row(self, key: str, label_width: int = 166) -> ParamRow:
        title, lo, hi, step, fmt, tip, origin = C.PARAMS[key]
        val = float(self.cfg[key])
        row = ParamRow(key, title, lo, hi, step, fmt, val, tip, origin, label_width=label_width)
        row.changed.connect(self._on_param)
        row.reset.connect(self._reset_param)
        self.rows[key] = row
        self._param_prev[key] = val
        return row

    def _scroll(self, inner: QWidget) -> QScrollArea:
        sa = QScrollArea()
        sa.setWidgetResizable(True)
        sa.setFrameShape(QScrollArea.Shape.NoFrame)
        sa.viewport().setAutoFillBackground(False)
        sa.setWidget(inner)
        sa.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        return sa

    # ================================================================== workspace navigation & theming
    def switch_workspace(self, idx: int) -> None:
        idx = max(0, min(5, int(idx)))
        prev = self.ws_stack.currentIndex()
        if prev == 3 and idx != 3 and hasattr(self, "coach_ws"):
            self.coach_ws.stop_if_active()
        if idx != 0 and hasattr(self, "compact_btn") and self.compact_btn.isChecked():
            self.compact_btn.setChecked(False)
        self.ws_stack.setCurrentIndex(idx)
        for i in range(self.ws_stack.count()):
            w = self.ws_stack.widget(i)
            if w is not None:
                pol = QSizePolicy.Policy.Expanding if i == idx else QSizePolicy.Policy.Ignored
                w.setSizePolicy(pol, pol)
        for i, b in enumerate(self.nav_btns):
            b.blockSignals(True)
            b.setChecked(i == idx)
            b.blockSignals(False)
        self.cfg["last_workspace"] = idx
        # Only stream 32-band Bark FFT spectrum when Voice Studio is visible (zero idle IPC overhead!)
        self.engine.send("spectrum", 1.0 if idx == 1 else 0.0)
        if idx == 3 and hasattr(self, "coach_ws"):
            self._sync_coach_context()
        if idx == 4:
            self.test_ws.refresh_takes()
        self._refresh_nav_icons()

    def _jump_to_studio(self) -> None:
        if self.simple_btn.isChecked():
            self.simple_btn.setChecked(False)
        self.switch_workspace(1)

    def _on_quick_denoise(self, mode_id: str) -> None:
        if mode_id == "off":
            self.rows["denoise"].set_value(0.0, emit=True)
            self.toast.show_message("Pre-Denoiser off (lowest latency)", T.TEXT, 1800)
        elif mode_id == "bark":
            if self.denoise_mode_seg.value() != C.DENOISE_BARK:
                self.denoise_mode_seg.set_value(C.DENOISE_BARK, animate=False, emit=True)
            if self.rows["denoise"].value() < 0.05:
                self.rows["denoise"].set_value(0.50, emit=True)
        elif mode_id == "gtcrn":
            if self.denoise_mode_seg.value() != C.DENOISE_GTCRN:
                self.denoise_mode_seg.set_value(C.DENOISE_GTCRN, animate=False, emit=True)
            if self.rows["denoise"].value() < 0.05:
                self.rows["denoise"].set_value(0.85, emit=True)
        self._sync_stage_denoise_ui()

    def _sync_stage_denoise_ui(self) -> None:
        if not hasattr(self, "_qd_btns"):
            return
        dn_on = self.rows["denoise"].value() > 0.01
        active_id = "off" if not dn_on else ("gtcrn" if self.denoise_mode_seg.value() == C.DENOISE_GTCRN else "bark")
        for qid, qb in self._qd_btns.items():
            qb.blockSignals(True)
            qb.setChecked(qid == active_id)
            qb.blockSignals(False)

    def _open_monitor_quick_menu(self) -> None:
        menu = QMenu(self)
        act_tog = menu.addAction("Hear myself (M)")
        act_tog.setCheckable(True)
        act_tog.setChecked(self.mon_toggle.toggle.isChecked())
        act_tog.triggered.connect(lambda v: self.mon_toggle.toggle.setChecked(bool(v)))
        menu.addSeparator()
        vol_menu = menu.addMenu(f"Monitor volume ({self.rows['mon_gain'].value():+.1f} dB)")
        cur_vol = self.rows["mon_gain"].value()
        for db in (-18.0, -12.0, -6.0, -3.0, 0.0, 3.0):
            a = vol_menu.addAction(f"{db:+.0f} dB")
            a.setCheckable(True)
            a.setChecked(abs(cur_vol - db) < 1.6)
            a.triggered.connect(lambda _c, v=db: self.rows["mon_gain"].set_value(v, emit=True))
        if self.sinks:
            sink_menu = menu.addMenu("Output device")
            cur_sink = self._sel(self.mon_combo, self.sinks)
            for idx, (sname, sdesc) in enumerate(self.sinks):
                a = sink_menu.addAction(sdesc)
                a.setCheckable(True)
                a.setChecked(sname == cur_sink)
                a.triggered.connect(lambda _c, i=idx: self._select_monitor_sink(i))
        menu.addSeparator()
        menu.addAction("Audio Device Settings…", lambda: self.switch_workspace(5))
        menu.exec(self.mon_menu_btn.mapToGlobal(QPoint(0, self.mon_menu_btn.height())))

    def _select_monitor_sink(self, idx: int) -> None:
        if 0 <= idx < self.mon_combo.count():
            self.mon_combo.setCurrentIndex(idx)
            self._devices_changed()

    def _on_coach_bypass(self, on: bool) -> None:
        self._quiet_bypass = True
        try:
            self.bypass_btn.setChecked(bool(on))
        finally:
            self._quiet_bypass = False

    def _sync_coach_context(self) -> None:
        if hasattr(self, "coach_ws"):
            self.coach_ws.update_context(
                live=(self.state == "live"),
                auto_formant=self.adapt.toggle.isChecked(),
                persona_active=self.persona_tab.enable_row.toggle.isChecked(),
                connected_apps=self._connected_apps,
            )

    def _refresh_signal_chain_idle(self) -> None:
        if not hasattr(self, "signal_chain"):
            return
        rvc_on = self.persona_tab.enable_row.toggle.isChecked()
        dn_on = self.rows["denoise"].value() > 0.01
        dn_lbl = "GTCRN 27ms" if self.denoise_mode_seg.value() == C.DENOISE_GTCRN else "Bark 5ms"
        eng_lbl = "RVC v2" if rvc_on else ("TRUE-ENV CEP" if self.mode.value() == C.PITCH_OFF else "HNM-PSOLA")
        live = self.state == "live"
        lat = float(self._last_meter.get("lat", 0.0)) if live else 0.0
        voiced = live and float(self._last_meter.get("gate", 0.0)) > 0.5
        self.signal_chain.update_state(
            live,
            self.echo.active if live else self.echo_toggle.toggle.isChecked(),
            dn_lbl, dn_on,
            eng_lbl, f"{lat:.0f} ms" if (live and lat > 0) else "ready",
            not rvc_on, voiced,
            (self._np_state == 1) if live else (self.neural_toggle.toggle.isChecked() and not rvc_on),
            (f"{len(self._connected_apps)} app(s)" if self._connected_apps else "live") if live else "standby",
            bypassed=self.bypass_btn.isChecked(),
            muted=self._muted,
        )

    def _refresh_nav_icons(self) -> None:
        cur = self.ws_stack.currentIndex()
        pal = T.PALETTE
        for i, b in enumerate(self.nav_btns):
            col = pal.accent_hi if i == cur else pal.muted
            b.setIcon(IC.svg_icon(str(b.property("icon_name") or "info"), col, 19))
        self.mon_chip.setIcon(IC.svg_icon("headphones", pal.on_accent if self.mon_chip.isChecked() else pal.text, 15))
        self.undo_btn.setIcon(IC.svg_icon("undo", pal.text, 15))
        self.redo_btn.setIcon(IC.svg_icon("redo", pal.text, 15))

    def _on_simple_toggle(self, on: bool) -> None:
        self.cfg["simple_mode"] = bool(on)
        self._apply_simple_mode(on)
        self._schedule_save()

    def _apply_simple_mode(self, on: bool) -> None:
        if on and hasattr(self, "coach_ws"):
            self.coach_ws.stop_if_active()
        for idx in (1, 3):  # hide Voice Studio & Coach in Simple mode
            self.nav_btns[idx].setVisible(not on)
        if hasattr(self, "_qd_tune"):
            self._qd_tune.setVisible(not on)
        if on and self.ws_stack.currentIndex() in (1, 3):
            self.switch_workspace(0)

    def _on_chain_stage_clicked(self, stage_id: str) -> None:
        if stage_id in ("mic", "aec", "out"):
            self.switch_workspace(5)
        elif stage_id in ("studio", "gate", "denoise"):
            self._jump_to_studio()
        elif stage_id == "polish":
            self.neural_toggle.toggle.toggle()
        elif stage_id == "engine":
            target = 2 if self.persona_tab.enable_row.toggle.isChecked() else 1
            if target == 1:
                self._jump_to_studio()
            else:
                self.switch_workspace(target)

    def _set_graph_span(self, sec: int) -> None:
        self.graph.set_span(float(sec))
        for s, b in self.span_btns.items():
            b.blockSignals(True)
            b.setChecked(s == sec)
            b.blockSignals(False)

    def _on_graph_target_dragged(self, hz: float) -> None:
        if self.persona_tab.enable_row.toggle.isChecked() and self.persona_tab.auto_pitch.toggle.isChecked():
            self.persona_tab.rvc_rows["rvc_target_hz"].set_value(hz, emit=True)
        elif "target_hz" in self.rows:
            self.rows["target_hz"].set_value(hz, emit=True)

    def _sync_graph_target(self) -> None:
        rvc_on = self.persona_tab.enable_row.toggle.isChecked()
        rvc_auto = rvc_on and self.persona_tab.auto_pitch.toggle.isChecked()
        self.graph.target_range = (80.0, 320.0) if rvc_auto else (85.0, 260.0)
        if rvc_on:
            self.graph.target = self._effective_engine_target_hz() if rvc_auto else None
        elif self.mode.value() == C.PITCH_AUTO:
            self.graph.target = self._effective_engine_target_hz()
        else:
            self.graph.target = None
        self.graph.update()

    def _on_eq_canvas_dragged(self, key: str, db: float) -> None:
        if key in self.rows:
            self.rows[key].set_value(db, emit=True)

    def _on_meter_gate_dragged(self, db: float) -> None:
        if self.autogate.toggle.isChecked():
            self.autogate.toggle.setChecked(False)
        self.rows["gate"].set_value(db, emit=True)

    def _on_theme_changed(self, theme_name: str) -> None:
        self.cfg["theme_name"] = theme_name
        self._apply_voice_mode_ui(self.voice_mode_seg.value())
        self._schedule_save()

    def _on_custom_accent(self, voice_mode: int, hex_col: str) -> None:
        key = "custom_accent_masc" if voice_mode == 1 else "custom_accent_fem"
        self.cfg[key] = hex_col
        self.cfg["theme_name"] = "custom"
        self._apply_voice_mode_ui(self.voice_mode_seg.value())
        self._schedule_save()

    def _on_reduced_motion(self, on: bool) -> None:
        T.REDUCED_MOTION = bool(on)
        self.cfg["reduced_motion"] = bool(on)
        self.power._sync_timer()
        self.graph._sync_timer()
        self.coach_ws.pitch_graph._sync_timer()
        self._schedule_save()

    def _sync_engine_mode_pill(self) -> None:
        if self.persona_tab.enable_row.toggle.isChecked():
            val = 2
        elif self.neural_toggle.toggle.isChecked():
            val = 1
        else:
            val = 0
        self.engine_mode_pill.set_value(val, animate=False, emit=False)
        self.studio_persona_banner.setVisible(val == 2)
        self.stage_persona_banner.setVisible(val == 2)
        self.eq_canvas.set_flashsr(val == 1)

    def _on_engine_mode_pill(self, mode: int) -> None:
        self._suppress_mode_toast = True
        try:
            if mode == 0:
                changed = False
                if self.persona_tab.enable_row.toggle.isChecked():
                    self.persona_tab.enable_row.toggle.setChecked(False)
                    changed = True
                if self.neural_toggle.toggle.isChecked():
                    self.neural_toggle.toggle.setChecked(False)
                    changed = True
                if changed:
                    self.toast.show_message("Pure DSP mode (lowest latency)", T.TEXT, 1800)
            elif mode == 1:
                changed = False
                if self.persona_tab.enable_row.toggle.isChecked():
                    self.persona_tab.enable_row.toggle.setChecked(False)
                    changed = True
                if not self.neural_toggle.toggle.isChecked():
                    self.neural_toggle.toggle.setChecked(True)
                    changed = True
                if changed:
                    self.toast.show_message(
                        "Neural Polish unavailable – using pure DSP" if self._np_unavailable
                        else "Hybrid DSP + FlashSR Neural Polish on (+40 ms)",
                        T.AMBER if self._np_unavailable else T.PINK_HI, 2200,
                    )
            elif mode == 2:
                if not self.persona_tab.enable_row.toggle.isChecked():
                    self.persona_tab.enable_row.toggle.setChecked(True)
                    if self.persona_tab.enable_row.toggle.isChecked():
                        self.toast.show_message(
                            "Persona / Neural Mode enabled (RVC v2 — different voice identity)", T.AMBER, 2600
                        )
                    else:
                        # Missing ContentVec or .onnx -> jump directly to Persona workspace to set it up!
                        self.switch_workspace(2)
        finally:
            self._suppress_mode_toast = False
        self._sync_engine_mode_pill()

    # ================================================================== shortcuts & tray
    def _shortcuts(self) -> None:
        def _any_combo_open() -> bool:
            combos = (
                self.in_combo, self.mon_combo, self.custom_combo,
                self.persona_tab.voice_combo, self.persona_tab.voice2_combo,
                self.coach_ws.goal_combo, self.coach_ws.passage_combo,
                self.system_ws.theme_combo,
            )
            return any(cb.view().isVisible() for cb in combos)

        def guard(fn, skip_controls: bool = False):
            def run() -> None:
                if _any_combo_open():
                    return
                fw = self.focusWidget()
                if isinstance(fw, (QLineEdit, QAbstractSpinBox)):
                    return
                if skip_controls and isinstance(fw, (QAbstractButton, QComboBox)):
                    return
                fn()
            return run

        def smart_undo(is_redo: bool) -> None:
            if _any_combo_open():
                return
            fw = self.focusWidget()
            if isinstance(fw, QLineEdit):
                fw.redo() if is_redo else fw.undo()
                return
            if isinstance(fw, QAbstractSpinBox):
                le = fw.lineEdit()
                if le is not None:
                    le.redo() if is_redo else le.undo()
                return
            self.undo_stack.redo() if is_redo else self.undo_stack.undo()

        QShortcut(QKeySequence("Space"), self, activated=guard(self.toggle, skip_controls=True))
        for seq, fn in (
            ("B", lambda: self.bypass_btn.toggle()),
            ("M", lambda: self.mon_toggle.toggle.toggle()),
            ("1", lambda: self.apply_preset("Light")),
            ("2", lambda: self.apply_preset("Medium")),
            ("3", lambda: self.apply_preset("Strong")),
        ):
            QShortcut(QKeySequence(seq), self, activated=guard(fn))
        QShortcut(QKeySequence.StandardKey.Undo, self, activated=lambda: smart_undo(False))
        QShortcut(QKeySequence.StandardKey.Redo, self, activated=lambda: smart_undo(True))
        QShortcut(QKeySequence("Ctrl+Q"), self, activated=self.quit_app)

    def _badged_tray_icon(self) -> QIcon:
        base = self.app_icon.pixmap(32, 32)
        if base.isNull():
            return self.app_icon
        pm = QPixmap(base)
        p = QPainter(pm)
        p.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        if self._muted or self.state == "error":
            col = QColor(T.RED)
        elif self.bypass_btn.isChecked():
            col = QColor(T.AMBER)
        elif self.state == "live":
            col = QColor(T.GREEN)
        else:
            col = QColor(T.MUTED)
        p.setPen(QColor("#0a0b12"))
        p.setBrush(col)
        p.drawEllipse(pm.width() - 12, pm.height() - 12, 10, 10)
        p.end()
        return QIcon(pm)

    def _tray(self) -> None:
        self.tray = None
        if not QSystemTrayIcon.isSystemTrayAvailable():
            return
        self.tray = QSystemTrayIcon(self.app_icon, self)
        menu = QMenu(self)
        self.tray_start = QAction("Start", self, triggered=self.toggle)
        self.tray_bypass = QAction("A/B Bypass", self, checkable=True, triggered=lambda v: self.bypass_btn.setChecked(v))
        self.tray_mute = QAction("Mute Virtual Mic", self, checkable=True, triggered=lambda v: self.mute_btn.setChecked(v))
        menu.addAction(QAction("Show N3K0 Studio", self, triggered=self._show_window))
        menu.addAction(QAction("Toggle Mini-HUD", self, triggered=lambda: self.hud_btn.toggle()))
        menu.addSeparator()
        menu.addAction(self.tray_start)
        menu.addAction(self.tray_bypass)
        menu.addAction(self.tray_mute)
        pmenu = menu.addMenu("Preset")
        for pname in ("Light", "Medium", "Strong"):
            pmenu.addAction(pname, lambda n=pname: self.apply_preset(n))
        menu.addAction("Switch Feminine / Masculine", self._toggle_voice_mode)
        menu.addSeparator()
        menu.addAction(QAction("Quit", self, triggered=self.quit_app))
        self.tray.setContextMenu(menu)
        self.tray.activated.connect(lambda r: r == QSystemTrayIcon.ActivationReason.Trigger and self._show_window())
        self.tray.setToolTip(C.APP_NAME)
        self._sync_tray_state()
        if self.cfg["tray"]:
            self.tray.show()

    def _sync_tray_state(self) -> None:
        if not self.tray:
            return
        if self.state == "stopping":
            self.tray_start.setText("Stopping…")
            self.tray_start.setEnabled(False)
        else:
            active = self.state in ("starting", "live", "reconnecting")
            self.tray_start.setText("Stop" if active else "Start")
            self.tray_start.setEnabled(True)
        self.tray.setIcon(self._badged_tray_icon())
        self.tray.setToolTip(f"{C.APP_NAME} – {self.state}")
        if hasattr(self, "bypass_btn"):
            self.tray_bypass.setChecked(self.bypass_btn.isChecked())
        if hasattr(self, "mute_btn"):
            self.tray_mute.setChecked(self.mute_btn.isChecked())

    def _show_window(self) -> None:
        self.showNormal()
        self.raise_()
        self.activateWindow()

    def _toggle_voice_mode(self) -> None:
        nxt = C.MODE_MASC if self.voice_mode_seg.value() == C.MODE_FEM else C.MODE_FEM
        self.voice_mode_seg.set_value(nxt, animate=True, emit=True)

    # ================================================================== Mini-HUD & Integrations (IPC / HTTP / OSC)
    def _ensure_hud(self) -> MiniHUDWindow:
        if self._hud is None:
            self._hud = MiniHUDWindow()
            self._hud.setWindowOpacity(float(self.cfg.get("hud_opacity", 0.92)))
            self._hud.set_clickthrough(bool(self.cfg.get("hud_clickthrough", False)))
            self._hud.presetRequested.connect(self.apply_preset)
            self._hud.bypassToggled.connect(self.bypass_btn.setChecked)
            self._hud.monitorToggled.connect(self.mon_toggle.toggle.setChecked)
            self._hud.muteToggled.connect(self.mute_btn.setChecked)
            self._hud.openMainRequested.connect(self._show_window)
            self._hud.positionChanged.connect(self._on_hud_moved)
            self._hud.closed.connect(self._on_hud_closed)
            hp = self.cfg.get("hud_pos")
            if isinstance(hp, list) and len(hp) == 2:
                try:
                    hx, hy = int(hp[0]), int(hp[1])
                    sc = QApplication.screenAt(QPoint(hx, hy)) or QApplication.primaryScreen()
                    if sc is not None:
                        ag = sc.availableGeometry()
                        hx = max(ag.left(), min(ag.right() - self._hud.width(), hx))
                        hy = max(ag.top(), min(ag.bottom() - self._hud.height(), hy))
                    self._hud.move(hx, hy)
                except (TypeError, ValueError):
                    pass
        return self._hud

    def _on_hud_moved(self, x: int, y: int) -> None:
        if not self.quitting and not self.demo:
            self.cfg["hud_pos"] = [int(x), int(y)]
            self._schedule_save()

    def _on_hud_closed(self) -> None:
        if self.quitting:
            return
        self.cfg["hud_visible"] = False
        if self.hud_btn.isChecked():
            self.hud_btn.blockSignals(True)
            self.hud_btn.setChecked(False)
            self.hud_btn.blockSignals(False)
        self._schedule_save()

    def _on_hud_toggle(self, on: bool) -> None:
        self.cfg["hud_visible"] = bool(on)
        if on:
            hud = self._ensure_hud()
            hud.show()
            self._sync_hud()
        elif self._hud is not None:
            self._hud.hide()
        self._schedule_save()

    def _on_hud_opacity(self, val: float) -> None:
        self.cfg["hud_opacity"] = float(val)
        if self._hud is not None:
            self._hud.setWindowOpacity(float(val))
        self._schedule_save()

    def _on_hud_clickthrough(self, on: bool) -> None:
        self.cfg["hud_clickthrough"] = bool(on)
        if self._hud is not None:
            self._hud.set_clickthrough(bool(on))
        self._schedule_save()

    def _sync_hud(self, f0_out: float = 0.0) -> None:
        if self._hud is None or not self._hud.isVisible():
            return
        mode_s = "Persona" if self._rvc_active_state == 1 else ("Masc" if self.voice_mode_seg.value() == 1 else "Fem")
        lat = float(self._last_meter.get("lat", 0.0))
        out_db = float(self._last_meter.get("out", -90.0))
        self._hud.sync_state(
            self.state == "live", mode_s, self.cfg["preset"],
            self.bypass_btn.isChecked(), self.mon_toggle.toggle.isChecked(), f0_out, lat,
            muted=self._muted, out_db=out_db,
        )

    def _status_dict(self) -> dict:
        live = self.state == "live"
        persona_on = self.persona_tab.enable_row.toggle.isChecked()
        return {
            "version": C.VERSION,
            "state": self.state,
            "live": live,
            "mode": "Masculine" if self.voice_mode_seg.value() == C.MODE_MASC else "Feminine",
            "preset": self.cfg["preset"],
            "bypass": self.bypass_btn.isChecked(),
            "muted": self._muted,
            "monitor": self.mon_toggle.toggle.isChecked(),
            "flashsr": self.neural_toggle.toggle.isChecked() and not persona_on,
            "persona": persona_on,
            "f0_in": float(self._last_meter.get("f0", 0.0)) if live else 0.0,
            "f0_out": float(self._last_meter.get("f0_out", 0.0)) if live else 0.0,
            "lat_ms": float(self._last_meter.get("lat", 0.0)) if live else 0.0,
            "connected_apps": list(self._connected_apps),
        }

    def _refresh_status_snapshot(self) -> None:
        self._status_snap = self._status_dict()

    def _start_integrations(self) -> None:
        self._refresh_status_snapshot()
        self._ipc = LocalIPCServer(lambda: dict(self._status_snap), self, command_handler=self._handle_control_cmd)
        self._ipc.commandReceived.connect(self._handle_control_cmd)
        self._ipc.start()
        if self.cfg.get("ws_enable"):
            self._on_api_toggled(True, int(self.cfg.get("ws_port", 18730)))
        if self.cfg.get("osc_enable"):
            self._on_osc_toggled(True, int(self.cfg.get("osc_port", 9001)))

    def _handle_api_cmd_sync(self, cmd: str, done_ev, box: dict) -> None:
        try:
            ok, msg = self._handle_control_cmd(cmd)
            self._refresh_status_snapshot()
            box["ok"] = ok
            box["msg"] = msg
        except Exception as exc:
            box["ok"] = False
            box["msg"] = str(exc)
        finally:
            done_ev.set()

    def _on_api_toggled(self, on: bool, port: int) -> None:
        self.cfg["ws_enable"] = bool(on)
        self.cfg["ws_port"] = int(port)
        if self._api is None:
            self._api = LocalAPIServer(lambda: dict(self._status_snap), self)
            self._api.commandReceived.connect(self._handle_control_cmd)
            self._api.commandWithResult.connect(self._handle_api_cmd_sync)
            self._api.enable_sync_dispatch(True)
        if on:
            ok = self._api.start(port)
            if ok:
                self.toast.show_message(f"Local HTTP API & OBS Overlay active on 127.0.0.1:{self._api.port}", T.GREEN, 3000)
            elif self._api.port > 0:
                self.cfg["ws_enable"] = True
                self.cfg["ws_port"] = self._api.port
                self.system_ws.api_port.blockSignals(True)
                self.system_ws.api_port.setValue(self._api.port)
                self.system_ws.api_port.blockSignals(False)
                self.toast.show_message(f"Port {port} busy — keeping active port {self._api.port}", T.AMBER, 3500)
            else:
                self.cfg["ws_enable"] = False
                self.system_ws.api_toggle.toggle.blockSignals(True)
                self.system_ws.api_toggle.toggle.setChecked(False)
                self.system_ws.api_toggle.toggle.sync()
                self.system_ws.api_toggle.toggle.blockSignals(False)
                self.toast.show_message(f"Could not bind port {port}", T.AMBER, 3500)
        else:
            self._api.stop()
        self._schedule_save()

    def _on_osc_toggled(self, on: bool, port: int) -> None:
        self.cfg["osc_enable"] = bool(on)
        self.cfg["osc_port"] = int(port)
        if self._osc is None:
            self._osc = VRChatOSCListener(self)
            self._osc.oscEvent.connect(self._on_osc_event)
        if on:
            ok = self._osc.start(port)
            if ok:
                self.toast.show_message(f"VRChat OSC listening on UDP 127.0.0.1:{self._osc.port}", T.GREEN, 3000)
            elif self._osc.port > 0:
                self.cfg["osc_enable"] = True
                self.cfg["osc_port"] = self._osc.port
                self.system_ws.osc_port.blockSignals(True)
                self.system_ws.osc_port.setValue(self._osc.port)
                self.system_ws.osc_port.blockSignals(False)
                self.toast.show_message(f"OSC port {port} busy — keeping active port {self._osc.port}", T.AMBER, 3500)
            else:
                self.cfg["osc_enable"] = False
                self.system_ws.osc_toggle.toggle.blockSignals(True)
                self.system_ws.osc_toggle.toggle.setChecked(False)
                self.system_ws.osc_toggle.toggle.sync()
                self.system_ws.osc_toggle.toggle.blockSignals(False)
                self.toast.show_message(f"Could not bind OSC UDP port {port}", T.AMBER, 3500)
        else:
            self._osc.stop()
        self._schedule_save()

    def _on_osc_event(self, addr: str, args: list) -> None:
        if addr == "/n3k0/preset" and args and isinstance(args[0], str):
            self._handle_control_cmd(f"preset {args[0]}")
        elif addr == "/n3k0/bypass":
            val = _osc_bool(args[0], not self.bypass_btn.isChecked()) if args else (not self.bypass_btn.isChecked())
            self.bypass_btn.setChecked(val)
        elif addr == "/n3k0/mute":
            val = _osc_bool(args[0], not self.mute_btn.isChecked()) if args else (not self.mute_btn.isChecked())
            self.mute_btn.setChecked(val)
        elif addr == "/n3k0/monitor":
            val = _osc_bool(args[0], not self.mon_toggle.toggle.isChecked()) if args else (not self.mon_toggle.toggle.isChecked())
            self.mon_toggle.toggle.setChecked(val)
        elif addr == "/n3k0/persona":
            val = _osc_bool(args[0], not self.persona_tab.enable_row.toggle.isChecked()) if args else (not self.persona_tab.enable_row.toggle.isChecked())
            self.persona_tab.enable_row.toggle.setChecked(val)
        elif addr == "/n3k0/toggle":
            if not args or _osc_bool(args[0], True):
                self.toggle()
        elif addr == "/n3k0/mode" and args:
            self._handle_control_cmd(f"mode {args[0]}")
        elif addr == "/avatar/change" and args and isinstance(args[0], str):
            av_id = args[0]
            mapped = (self.cfg.get("app_profiles") or {}).get(av_id)
            if isinstance(mapped, str):
                self._handle_control_cmd(f"preset {mapped}")

    def _handle_control_cmd(self, raw: str) -> tuple[bool, str]:
        parts = raw.strip().split()
        if not parts:
            return False, "empty command"
        cmd = parts[0].lower()
        arg = parts[1] if len(parts) > 1 else ""
        arg_l = arg.lower()
        if cmd == "focus":
            self._show_window()
            return True, ""
        if cmd == "toggle":
            self.toggle()
            return True, ""
        if cmd == "start":
            self.start()
            return True, ""
        if cmd == "stop":
            self.stop()
            return True, ""
        if cmd == "bypass":
            self.bypass_btn.setChecked(not self.bypass_btn.isChecked() if arg_l in ("", "toggle") else arg_l in ("1", "on", "true"))
            return True, ""
        if cmd == "monitor":
            self.mon_toggle.toggle.setChecked(not self.mon_toggle.toggle.isChecked() if arg_l in ("", "toggle") else arg_l in ("1", "on", "true"))
            return True, ""
        if cmd == "mute":
            self.mute_btn.setChecked(not self.mute_btn.isChecked() if arg_l in ("", "toggle") else arg_l in ("1", "on", "true"))
            return True, ""
        if cmd == "flashsr":
            want = not self.neural_toggle.toggle.isChecked() if arg_l in ("", "toggle") else arg_l in ("1", "on", "true")
            self.neural_toggle.toggle.setChecked(want)
            return True, ""
        if cmd == "mode":
            if arg_l in ("fem", "feminine", "0", "0.0", "false"):
                self.voice_mode_seg.set_value(C.MODE_FEM, animate=True, emit=True)
            elif arg_l in ("masc", "masculine", "1", "1.0", "true"):
                self.voice_mode_seg.set_value(C.MODE_MASC, animate=True, emit=True)
            else:
                self._toggle_voice_mode()
            return True, ""
        if cmd == "preset":
            if not arg:
                return False, "missing preset name"
            pname = " ".join(parts[1:]).strip()
            pl = pname.lower()
            builtin = {k.lower(): k for k in self._cur_presets()}
            if pl in builtin:
                self.apply_preset(builtin[pl])
                return True, ""
            cmap = {k.lower(): k for k in self._mode_custom_map()}
            if pl in cmap:
                real_name = cmap[pl]
                idx = self.custom_combo.findData(real_name)
                if idx >= 0:
                    self.custom_combo.setCurrentIndex(idx)
                    self._apply_custom_preset()
                    return True, ""
            return False, f"unknown preset: {pname}"
        if cmd == "persona":
            want = not self.persona_tab.enable_row.toggle.isChecked() if arg_l in ("", "toggle") else arg_l in ("1", "on", "true")
            self.persona_tab.enable_row.toggle.setChecked(want)
            ok = (self.persona_tab.enable_row.toggle.isChecked() == want)
            return (True, "") if ok else (False, "persona model not ready")
        if cmd == "hud":
            self.hud_btn.setChecked(not self.hud_btn.isChecked() if arg_l in ("", "toggle") else arg_l in ("1", "on", "show", "true"))
            return True, ""
        if cmd == "workspace" and arg.isdigit():
            widx = int(arg)
            if not (0 <= widx <= 5):
                return False, f"workspace out of range: {widx}"
            if widx in (1, 3) and self.simple_btn.isChecked():
                self.simple_btn.setChecked(False)
            self.switch_workspace(widx)
            return True, ""
        return False, f"unknown command: {cmd}"

    # ================================================================== dialogs (Setup Wizard, Calibration, Diagnostics)
    def _open_setup_wizard(self) -> None:
        if self.quitting:
            return
        wiz = SetupWizardDialog(
            self.sources,
            self._sel(self.in_combo, self.sources),
            self,
            ws_port=int(self.cfg.get("ws_port", 18730)),
            current_denoise=(self.denoise_mode_seg.value(), self.rows["denoise"].value()),
        )
        wiz.deviceSelected.connect(self._wizard_select_mic)
        wiz.recommendDenoise.connect(self._wizard_set_denoise)
        wiz.launchCalibrationRequested.connect(self._wizard_launch_calib)
        wiz.exec()
        self.cfg["first_run_done"] = True
        self._schedule_save()

    def _wizard_select_mic(self, mic_name: str) -> None:
        idx = self.in_combo.findData(mic_name)
        if idx < 0:
            self._refresh_devices(force=True)
            idx = self.in_combo.findData(mic_name)
        if idx >= 0:
            self.in_combo.setCurrentIndex(idx)
            self._devices_changed()

    def _wizard_set_denoise(self, mode: int, strength: float) -> None:
        self.denoise_mode_seg.set_value(mode, animate=False, emit=True)
        self.rows["denoise"].set_value(strength, emit=True)
        self._sync_stage_denoise_ui()

    def _wizard_launch_calib(self) -> None:
        if not self.adapt.toggle.isChecked():
            self.adapt.toggle.setChecked(True)
        if self.mode.value() != C.PITCH_AUTO:
            self.mode.set_value(C.PITCH_AUTO, animate=False, emit=True)
        if self.state != "live":
            self._pending_wizard_calib = True
            self.start()
        else:
            self.start_calibration()

    def _open_diagnostics(self) -> None:
        self.save_config()
        rep = build_diagnostics_report(self.cfg, self.state, self._last_meter, self._connected_apps, self._warnings_log)
        DiagnosticsDialog(rep, self).exec()

    # ================================================================== values & config
    def _load_values(self) -> None:
        cfg = self.cfg
        self.voice_mode_seg.set_value(int(cfg.get("voice_mode", C.MODE_FEM)), animate=False)
        self.mode.set_value(int(cfg["pitch_mode"]), animate=False)
        self.denoise_mode_seg.set_value(int(cfg.get("denoise_mode", 0)), animate=False)
        for t, key in (
            (self.adapt, "auto_formant"), (self.auto_cep_toggle, "auto_cep"),
            (self.neural_toggle, "neural_polish"),
            (self.autogate, "auto_gate"), (self.autolevel, "auto_level"),
            (self.mon_toggle, "mon_enable"), (self.lowlat, "low_latency"),
            (self.echo_toggle, "echo_cancel"), (self.defmic, "set_default_mic"),
            (self.autostart, "autostart"), (self.tray_toggle, "tray"),
            (self.close_tray, "close_to_tray"), (self.hotkey_toggle, "global_hotkeys"),
        ):
            t.toggle.blockSignals(True)
            t.toggle.setChecked(bool(cfg[key]))
            t.toggle.sync()
            t.toggle.blockSignals(False)
        self.mon_chip.blockSignals(True)
        self.mon_chip.setChecked(bool(cfg["mon_enable"]))
        self.mon_chip.blockSignals(False)
        self.persona_tab.load_from_cfg()
        self._apply_voice_mode_ui(int(cfg.get("voice_mode", C.MODE_FEM)))
        self._sync_eq_canvas()
        self._sync_engine_mode_pill()
        self._sync_stage_denoise_ui()
        self._update_mode_ui()
        self._update_presets()
        self._refresh_custom_presets()
        self.test_ws.sync_preset(str(cfg.get("preset", "Medium")))
        self.rows["gate"].setEnabled(not cfg["auto_gate"])
        self._update_profile({})
        self._sync_coach_context()
        self._refresh_signal_chain_idle()

    def _sync_eq_canvas(self) -> None:
        self.eq_canvas.set_gains({k: self.rows[k].value() for k in C.TONE_KEYS if k in self.rows})

    def _cur_presets(self) -> dict[str, dict]:
        return C.presets_for(self.voice_mode_seg.value())

    def _snapshot_mode_profile(self) -> dict:
        return {
            "preset": self.cfg["preset"],
            "pitch_mode": self.mode.value(),
            "auto_formant": self.adapt.toggle.isChecked(),
            "auto_cep": self.auto_cep_toggle.toggle.isChecked(),
            **{k: round(self.rows[k].value(), 4) for k in C.PRESET_KEYS},
        }

    def _on_voice_mode(self, mode: int) -> None:
        old_mode = int(self.cfg.get("voice_mode", C.MODE_FEM))
        if mode != old_mode:
            profiles = self.cfg.setdefault("mode_profiles", {})
            profiles[str(old_mode)] = self._snapshot_mode_profile()
            self.undo_stack.clear()
        self.cfg["voice_mode"] = int(mode)
        saved = self.cfg.get("mode_profiles", {}).get(str(mode))
        mode_presets = C.presets_for(mode)
        batch_vals: dict[str, float] = {}
        if isinstance(saved, dict) and isinstance(saved.get("preset"), str) and saved["preset"] in mode_presets:
            pm = saved.get("pitch_mode", self.mode.value())
            if isinstance(pm, int) and not isinstance(pm, bool) and pm in (C.PITCH_OFF, C.PITCH_FIXED, C.PITCH_AUTO):
                self.mode.set_value(int(pm), animate=False)
                batch_vals["pitch_mode"] = float(pm)
            if isinstance(saved.get("auto_formant"), bool):
                af = saved["auto_formant"]
                self.adapt.toggle.blockSignals(True)
                self.adapt.toggle.setChecked(af)
                self.adapt.toggle.sync()
                self.adapt.toggle.blockSignals(False)
                batch_vals["auto_formant"] = 1.0 if af else 0.0
            if isinstance(saved.get("auto_cep"), bool):
                ac = saved["auto_cep"]
                self.auto_cep_toggle.toggle.blockSignals(True)
                self.auto_cep_toggle.toggle.setChecked(ac)
                self.auto_cep_toggle.toggle.sync()
                self.auto_cep_toggle.toggle.blockSignals(False)
                batch_vals["auto_cep"] = 1.0 if ac else 0.0
            self.cfg["preset"] = saved["preset"]
            fallback = mode_presets[saved["preset"]]
            for k in C.PRESET_KEYS:
                fv = C._safe_finite_float(saved.get(k))
                _t, lo, hi, *_r = C.PARAMS[k]
                val = float(min(hi, max(lo, fv if fv is not None else float(fallback[k]))))
                self.rows[k].set_value(val)
                self._param_prev[k] = val
                batch_vals[k] = val
        else:
            self.cfg["preset"] = self.cfg["preset"] if self.cfg["preset"] in mode_presets else "Medium"
            preset = mode_presets[self.cfg["preset"]]
            for k in C.PRESET_KEYS:
                val = float(preset[k])
                self.rows[k].set_value(val)
                self._param_prev[k] = val
                batch_vals[k] = val
        batch_vals["voice_mode"] = float(mode)
        batch_vals["target_hz"] = self._effective_engine_target_hz()
        self.engine.send_batch(batch_vals)
        self._apply_voice_mode_ui(mode)
        self._sync_eq_canvas()
        self._update_presets()
        self._refresh_custom_presets()
        self.test_ws.sync_preset(self.cfg["preset"])
        self.coach_ws.sync_voice_mode(mode)
        self._update_mode_ui()
        self._sync_hud()
        self._refresh_status_snapshot()
        if self.mode.value() != C.PITCH_AUTO or not self.adapt.toggle.isChecked():
            self._calib_end_t = 0.0
        if self.demo:
            self._reset_demo_history()
        label_name = "Masculine" if mode == C.MODE_MASC else "Feminine"
        self.toast.show_message(f"{label_name} mode · {mode_presets[self.cfg['preset']]['desc']}", T.TEXT, 1800)
        self._schedule_save()

    def _apply_voice_mode_ui(self, mode: int) -> None:
        masc = mode == C.MODE_MASC
        T.set_theme(
            theme_name=str(self.cfg.get("theme_name", "auto")),
            voice_mode=mode,
            custom_fem=str(self.cfg.get("custom_accent_fem", "#8b5cf6")),
            custom_masc=str(self.cfg.get("custom_accent_masc", "#2563eb")),
        )
        app = QApplication.instance()
        if app is not None:
            app.setStyleSheet(T.stylesheet((C.ASSETS / "chevron.svg").as_posix()))
        self.subtitle_lbl.setText("Masculine voice studio" if masc else "Feminine voice studio")
        self.in_meter.ca, self.in_meter.cb = T.CYAN, T.INPUT_HI
        self.out_meter.ca, self.out_meter.cb = T.VIOLET, T.PINK
        self.legend_you.setStyleSheet(f"color: {T.CYAN}; font-size: 9pt; font-weight: 700;")
        self.legend_out.setStyleSheet(f"color: {T.PINK_HI}; font-size: 9pt; font-weight: 700;")
        self.legend_tgt.setStyleSheet(f"color: {T.PALETTE.target_line}; font-size: 9pt; font-weight: 700;")
        presets = C.presets_for(mode)
        for name, card in self.preset_cards.items():
            card.desc = presets[name]["desc"]
        if "light" in self.rows:
            self.rows["light"].name.setText("Heavier voice weight" if masc else "Lighter voice weight")
        if "fric" in self.rows:
            self.rows["fric"].name.setText("Deeper s-sounds" if masc else "Brighter s-sounds")
        if "intonation" in self.rows:
            self.rows["intonation"].name.setText("Pitch variation" if masc else "Livelier melody")
        if "warp" in self.rows:
            self.rows["warp"].name.setText("Male resonance shape" if masc else "Female resonance shape")
        self._refresh_nav_icons()
        if self.state == "live":
            self._refresh_hero_status()
        elif self.state == "stopped":
            self.status_title.setStyleSheet("")
        elif self.state == "error":
            self.status_title.setStyleSheet(f"color: {T.RED};")
        else:
            self.status_title.setStyleSheet(f"color: {T.AMBER};")
        voiced_now = self.state == "live" and float(self._last_meter.get("gate", 0.0)) > 0.5
        self.gate_lbl.setStyleSheet(f"color: {T.GREEN if voiced_now else T.MUTED};")
        self._render_connected_apps()
        self.persona_tab.refresh_theme()
        self.toast.refresh_theme()
        if self._calib_dialog is not None:
            self._calib_dialog.refresh_theme()
        if self._hud is not None:
            self._hud.update()
            self._sync_hud()
        for w in self.findChildren(QWidget):
            w.update()
        self.update()

    def _schedule_save(self) -> None:
        self.save_timer.start()

    def save_config(self) -> None:
        c = self.cfg
        for k, row in self.rows.items():
            c[k] = round(row.value(), 4)
        c.update(
            voice_mode=self.voice_mode_seg.value(),
            pitch_mode=self.mode.value(),
            auto_formant=self.adapt.toggle.isChecked(),
            auto_cep=self.auto_cep_toggle.toggle.isChecked(),
            neural_polish=self.neural_toggle.toggle.isChecked(),
            denoise_mode=self.denoise_mode_seg.value(),
            auto_gate=self.autogate.toggle.isChecked(),
            auto_level=self.autolevel.toggle.isChecked(),
            mon_enable=self.mon_toggle.toggle.isChecked(),
            low_latency=self.lowlat.toggle.isChecked(),
            echo_cancel=self.echo_toggle.toggle.isChecked(),
            set_default_mic=self.defmic.toggle.isChecked(),
            autostart=self.autostart.toggle.isChecked(),
            tray=self.tray_toggle.toggle.isChecked(),
            close_to_tray=self.close_tray.toggle.isChecked(),
            compact_mode=self.compact_btn.isChecked(),
            full_width=self._full_width,
            global_hotkeys=self.hotkey_toggle.toggle.isChecked(),
            osc_enable=self.system_ws.osc_toggle.toggle.isChecked(),
            osc_port=int(self.system_ws.osc_port.value()),
            ws_enable=self.system_ws.api_toggle.toggle.isChecked(),
            ws_port=int(self.system_ws.api_port.value()),
            input_device=(
                self._sel(self.in_combo, self.sources)
                if (not c["input_device"] or any(n == c["input_device"] for n, _d in self.sources))
                else c["input_device"]
            ),
            monitor_device=(
                self._sel(self.mon_combo, self.sinks)
                if (not c["monitor_device"] or any(n == c["monitor_device"] for n, _d in self.sinks))
                else c["monitor_device"]
            ),
            geometry=bytes(self.saveGeometry().toBase64()).decode(),
        )
        self.persona_tab.save_into_cfg()
        if not self._no_persist:
            C.save(c)

    def _effective_engine_target_hz(self) -> float:
        if self.persona_tab.enable_row.toggle.isChecked() and self.persona_tab.auto_pitch.toggle.isChecked():
            return float(self.persona_tab.rvc_rows["rvc_target_hz"].value())
        return float(self.rows["target_hz"].value())

    def engine_params(self) -> dict[str, float]:
        p = {k: row.value() for k, row in self.rows.items()}
        p["voice_mode"] = float(self.voice_mode_seg.value())
        p["pitch_mode"] = float(self.mode.value())
        p["auto_formant"] = float(self.adapt.toggle.isChecked())
        p["auto_cep"] = float(self.auto_cep_toggle.toggle.isChecked())
        p["neural_polish"] = float(self.neural_toggle.toggle.isChecked())
        p["denoise_mode"] = float(self.denoise_mode_seg.value())
        p["auto_gate"] = float(self.autogate.toggle.isChecked())
        p["auto_level"] = float(self.autolevel.toggle.isChecked())
        p["mon_enable"] = float(self.mon_toggle.toggle.isChecked())
        p["bypass"] = float(self.bypass_btn.isChecked())
        p["mute"] = float(self._muted)
        p["spectrum"] = 1.0 if self.ws_stack.currentIndex() == 1 else 0.0
        p.update(self.persona_tab.engine_params())
        p["target_hz"] = self._effective_engine_target_hz()
        return p

    # ================================================================== presets, parameters, undo/redo & share codes
    def _clear_custom_selection(self) -> None:
        if hasattr(self, "custom_combo") and self.custom_combo.count() > 0:
            self.custom_combo.blockSignals(True)
            self.custom_combo.setCurrentIndex(0)
            self.custom_combo.blockSignals(False)

    def _apply_param_direct(self, key: str, value: float) -> None:
        if key in self.rows:
            self.rows[key].set_value(value, emit=False)
            self._param_prev[key] = value
        self.engine.send(key, self._effective_engine_target_hz() if key == "target_hz" else value)
        if key in C.TONE_KEYS:
            self._sync_eq_canvas()
        if key in C.PRESET_KEYS:
            self._clear_custom_selection()
            self._update_presets()
        if key == "target_hz":
            self._sync_graph_target()
        if key == "denoise":
            self._sync_stage_denoise_ui()
            self._refresh_signal_chain_idle()
        self._update_mode_ui()
        self._schedule_save()

    def _restore_param_snapshot(self, snap: dict[str, float], preset_name: str, flags: dict | None = None) -> None:
        self.cfg["preset"] = preset_name
        out_snap = dict(snap)
        if isinstance(flags, dict):
            pm = flags.get("pitch_mode")
            if isinstance(pm, int) and pm in (C.PITCH_OFF, C.PITCH_FIXED, C.PITCH_AUTO):
                self.mode.set_value(pm, animate=False, emit=False)
                out_snap["pitch_mode"] = float(pm)
            af = flags.get("auto_formant")
            if isinstance(af, bool):
                self.adapt.toggle.blockSignals(True)
                self.adapt.toggle.setChecked(af)
                self.adapt.toggle.sync()
                self.adapt.toggle.blockSignals(False)
                out_snap["auto_formant"] = 1.0 if af else 0.0
        for k, v in snap.items():
            if k in self.rows:
                self.rows[k].set_value(v, emit=False)
                self._param_prev[k] = v
        if "target_hz" in out_snap:
            out_snap["target_hz"] = self._effective_engine_target_hz()
        self.engine.send_batch(out_snap)
        self._clear_custom_selection()
        self._sync_eq_canvas()
        self._update_presets()
        self.test_ws.sync_preset(preset_name)
        self._update_mode_ui()
        self._sync_coach_context()
        self._sync_hud()
        self._refresh_status_snapshot()
        self._schedule_save()

    def apply_preset(self, name: str, silent: bool = False) -> None:
        before = {k: self.rows[k].value() for k in C.PRESET_KEYS}
        prev_name = self.cfg["preset"]
        preset = self._cur_presets()[name]
        after = {k: float(preset[k]) for k in C.PRESET_KEYS}
        for k, v in after.items():
            self.rows[k].set_value(v)
            self._param_prev[k] = v
        out_batch = dict(after)
        out_batch["target_hz"] = self._effective_engine_target_hz()
        self.engine.send_batch(out_batch)
        self.cfg["preset"] = name
        self.undo_stack.push(_SnapshotUndoCmd(self, f"Preset {name}", before, after, prev_name, name))
        self._clear_custom_selection()
        self._sync_eq_canvas()
        self._update_presets()
        self.test_ws.sync_preset(name)
        self._update_mode_ui()
        self._sync_hud()
        self._refresh_status_snapshot()
        self._sync_graph_target()
        if not silent:
            self.toast.show_message(f"{name} · {preset['desc']}", T.TEXT, 1600)
        self._schedule_save()

    def reset_to_preset(self) -> None:
        self.apply_preset(self.cfg["preset"])

    def _reset_param(self, key: str) -> None:
        val = self._cur_presets()[self.cfg["preset"]][key] if key in C.PRESET_KEYS else C.DEFAULTS[key]
        self.rows[key].set_value(float(val))
        self._on_param(key, float(val))

    def _on_param(self, key: str, value: float) -> None:
        old = self._param_prev.get(key, value)
        self._param_prev[key] = value
        if abs(old - value) > 1e-6:
            self.undo_stack.push(_ParamUndoCmd(self, key, old, value))
        self.engine.send(key, self._effective_engine_target_hz() if key == "target_hz" else value)
        if key in C.TONE_KEYS:
            self._sync_eq_canvas()
        if key in C.PRESET_KEYS:
            self._clear_custom_selection()
            self._update_presets()
        if key == "target_hz":
            self._sync_graph_target()
        if key == "denoise":
            self._sync_stage_denoise_ui()
            self._refresh_signal_chain_idle()
        self._update_mode_ui()
        self._schedule_save()

    def _update_presets(self) -> None:
        active = self.cfg["preset"]
        presets = self._cur_presets()
        cur_p = presets.get(active, {})
        for k in C.PRESET_KEYS:
            if k in self.rows and k in cur_p:
                self.rows[k].set_default_marker(float(cur_p[k]))
        for name, card in self.preset_cards.items():
            card.setChecked(name == active)
            card.modified = name == active and any(
                abs(self.rows[k].value() - presets[name][k]) > 1e-6 for k in C.PRESET_KEYS)
            card.update()

    # ---- Named custom presets, Discord share codes, JSON export/import, .n3k0profile backups
    def _mode_custom_map(self) -> dict[str, dict[str, float]]:
        mkey = str(self.voice_mode_seg.value())
        return self.cfg.setdefault("custom_presets", {}).setdefault(mkey, {})

    def _refresh_custom_presets(self) -> None:
        cmap = self._mode_custom_map()
        self.custom_combo.blockSignals(True)
        self.custom_combo.clear()
        self.custom_combo.addItem("Custom presets…", "")
        for name in sorted(cmap.keys(), key=str.lower):
            self.custom_combo.addItem(f"★  {name}", name)
        self.custom_combo.blockSignals(False)

    def _apply_custom_preset(self) -> None:
        name = self.custom_combo.currentData()
        if not name:
            return
        vals = self._mode_custom_map().get(name)
        if not vals:
            return
        before = {k: self.rows[k].value() for k in C.PRESET_KEYS}
        batch = {}
        for k in C.PRESET_KEYS:
            if k in vals:
                fv = float(vals[k])
                self.rows[k].set_value(fv)
                self._param_prev[k] = fv
                batch[k] = fv
        out_batch = dict(batch)
        if "target_hz" in out_batch:
            out_batch["target_hz"] = self._effective_engine_target_hz()
        self.engine.send_batch(out_batch)
        if batch:
            after = {k: self.rows[k].value() for k in C.PRESET_KEYS}
            self.undo_stack.push(_SnapshotUndoCmd(self, f"Custom {name}", before, after, self.cfg["preset"], self.cfg["preset"]))
        self._sync_eq_canvas()
        self._update_presets()
        self._update_mode_ui()
        self._sync_hud()
        self.toast.show_message(f"Loaded custom preset: {name}", T.PINK_HI, 1800)
        self._schedule_save()

    def _save_custom_preset(self) -> None:
        current = str(self.custom_combo.currentData() or "")
        name, ok = QInputDialog.getText(self, "Save Custom Preset", "Preset name:", text=current)
        if not ok or not name.strip():
            return
        clean = name.strip()[:40]
        self._mode_custom_map()[clean] = {k: round(self.rows[k].value(), 4) for k in C.PRESET_KEYS}
        self._refresh_custom_presets()
        idx = self.custom_combo.findData(clean)
        if idx >= 0:
            self.custom_combo.setCurrentIndex(idx)
        self.toast.show_message(f"Saved preset: {clean}", T.GREEN, 2000)
        self._schedule_save()

    def _delete_custom_preset(self) -> None:
        name = self.custom_combo.currentData()
        if not name:
            self.toast.show_message("Select a custom preset first", T.AMBER, 2000)
            return
        cmap = self._mode_custom_map()
        if name in cmap:
            del cmap[name]
            self._refresh_custom_presets()
            self.toast.show_message(f"Deleted preset: {name}", T.TEXT, 1800)
            self._schedule_save()

    def _preset_payload(self) -> dict:
        return {
            "app": C.APP_NAME,
            "version": C.VERSION,
            "voice_mode": self.voice_mode_seg.value(),
            "pitch_mode": self.mode.value(),
            "auto_formant": self.adapt.toggle.isChecked(),
            "params": {k: round(self.rows[k].value(), 4) for k in C.PRESET_KEYS},
        }

    def _apply_imported_payload(self, data: dict, source_label: str) -> None:
        params = data.get("params") if isinstance(data, dict) else None
        if not isinstance(params, dict):
            raise ValueError("Missing 'params' object")
        valid_params: dict[str, float] = {}
        for k in C.PRESET_KEYS:
            fv = C._safe_finite_float(params.get(k))
            if fv is not None:
                _t, lo, hi, *_r = C.PARAMS[k]
                valid_params[k] = float(min(hi, max(lo, fv)))
        if not valid_params:
            raise ValueError("No valid preset parameters found")
        vm_raw = data.get("voice_mode")
        if isinstance(vm_raw, int) and not isinstance(vm_raw, bool) and vm_raw in (C.MODE_FEM, C.MODE_MASC):
            if vm_raw != self.voice_mode_seg.value():
                self.voice_mode_seg.set_value(vm_raw, animate=False, emit=True)
        flags_before = {"pitch_mode": self.mode.value(), "auto_formant": self.adapt.toggle.isChecked()}
        before = {k: self.rows[k].value() for k in C.PRESET_KEYS}
        pm_raw = data.get("pitch_mode")
        if isinstance(pm_raw, int) and not isinstance(pm_raw, bool) and pm_raw in (C.PITCH_OFF, C.PITCH_FIXED, C.PITCH_AUTO):
            self.mode.set_value(pm_raw, animate=False)
            self.engine.send("pitch_mode", float(pm_raw))
        af_raw = data.get("auto_formant")
        if isinstance(af_raw, bool):
            self.adapt.toggle.blockSignals(True)
            self.adapt.toggle.setChecked(af_raw)
            self.adapt.toggle.sync()
            self.adapt.toggle.blockSignals(False)
            self.engine.send("auto_formant", 1.0 if af_raw else 0.0)
        if self.mode.value() != C.PITCH_AUTO or not self.adapt.toggle.isChecked():
            self._calib_end_t = 0.0
        for k, fv in valid_params.items():
            self.rows[k].set_value(fv)
            self._param_prev[k] = fv
        out_batch = dict(valid_params)
        if "target_hz" in out_batch:
            out_batch["target_hz"] = self._effective_engine_target_hz()
        self.engine.send_batch(out_batch)
        after = {k: self.rows[k].value() for k in C.PRESET_KEYS}
        flags_after = {"pitch_mode": self.mode.value(), "auto_formant": self.adapt.toggle.isChecked()}
        self.undo_stack.push(_SnapshotUndoCmd(
            self, f"Import {source_label}", before, after, self.cfg["preset"], self.cfg["preset"],
            flags_before, flags_after,
        ))
        self._clear_custom_selection()
        self._sync_eq_canvas()
        self._update_presets()
        self._update_mode_ui()
        self._sync_coach_context()
        self._sync_hud()
        self._schedule_save()
        self.toast.show_message(f"Imported {len(valid_params)} settings from {source_label}", T.GREEN, 2500)

    def _copy_share_code(self) -> None:
        code = C.encode_share_code(self._preset_payload())
        QApplication.clipboard().setText(code)
        self.toast.show_message("Copied n3k0:// preset share code to clipboard!", T.GREEN, 2600)

    def _paste_share_code(self) -> None:
        clip = QApplication.clipboard().text().strip()
        initial = clip if clip.startswith("n3k0:") else ""
        code, ok = QInputDialog.getText(self, "Paste Share Code", "Paste n3k0://preset/... code:", text=initial)
        if not ok or not code.strip():
            return
        data = C.decode_share_code(code)
        if data is None:
            self.toast.show_message("Invalid n3k0:// share code", T.RED, 3500)
            return
        try:
            self._apply_imported_payload(data, "share code")
        except Exception as exc:
            self.toast.show_message(f"Share code error: {exc}", T.RED, 3500)

    def _export_preset_json(self) -> None:
        path_str, _ = QFileDialog.getSaveFileName(
            self, "Export Voice Preset", str(Path.home() / "n3k0-preset.json"), "JSON Files (*.json)"
        )
        if not path_str:
            return
        if not path_str.lower().endswith(".json"):
            path_str += ".json"
        try:
            Path(path_str).write_text(json.dumps(self._preset_payload(), indent=2), encoding="utf-8")
            self.toast.show_message(f"Exported preset to {Path(path_str).name}", T.GREEN, 2500)
        except OSError as exc:
            self.toast.show_message(f"Export failed: {exc}", T.RED, 4000)

    def _import_preset_json(self) -> None:
        path_str, _ = QFileDialog.getOpenFileName(
            self, "Import Voice Preset", str(Path.home()), "JSON Files (*.json)"
        )
        if not path_str:
            return
        try:
            data = json.loads(Path(path_str).read_text(encoding="utf-8"))
            self._apply_imported_payload(data, Path(path_str).name)
        except Exception as exc:
            self.toast.show_message(f"Import failed: {exc}", T.RED, 4000)

    def _export_full_backup(self) -> None:
        self.save_config()
        path_str, _ = QFileDialog.getSaveFileName(
            self, "Backup Full Profile", str(Path.home() / "n3k0-backup.n3k0profile"), "N3K0 Profile (*.n3k0profile)"
        )
        if not path_str:
            return
        if not path_str.lower().endswith(".n3k0profile"):
            path_str += ".n3k0profile"
        try:
            C.export_full_profile(Path(path_str), self.cfg)
            self.toast.show_message(f"Saved full backup to {Path(path_str).name}", T.GREEN, 3000)
        except OSError as exc:
            self.toast.show_message(f"Backup failed: {exc}", T.RED, 4000)

    def _import_full_backup(self) -> None:
        path_str, _ = QFileDialog.getOpenFileName(
            self, "Restore Full Profile", str(Path.home()), "N3K0 Profile (*.n3k0profile);;All Files (*)"
        )
        if not path_str:
            return
        settings = C.import_full_profile(Path(path_str))
        if not settings:
            self.toast.show_message("Invalid .n3k0profile backup file", T.RED, 3500)
            return
        machine_local = {
            "input_device", "monitor_device", "prev_default_source", "geometry", "hud_pos",
            "rvc_voice_path", "rvc_voice2_path", "rvc_index_path", "rvc_voice2",
        }
        old_ws_on, old_ws_port = bool(self.cfg.get("ws_enable", False)), int(self.cfg.get("ws_port", 18730))
        old_osc_on, old_osc_port = bool(self.cfg.get("osc_enable", False)), int(self.cfg.get("osc_port", 9001))
        merged = dict(self.cfg)
        for k, v in settings.items():
            if k in C.DEFAULTS and k not in machine_local:
                merged[k] = v
        old_lowlat = bool(self.cfg.get("low_latency", False))
        old_echo = bool(self.cfg.get("echo_cancel", False))
        old_defmic = bool(self.cfg.get("set_default_mic", False))
        sanitized = C.sanitize(merged)
        self.cfg.clear()
        self.cfg.update(sanitized)
        self.undo_stack.clear()
        for k, row in self.rows.items():
            fv = float(self.cfg[k])
            row.set_value(fv, emit=False)
            self._param_prev[k] = fv
        self._load_values()
        # Validate Persona models exist on this machine before keeping Persona enabled
        self.persona_tab.refresh_models()
        if self.persona_tab.enable_row.toggle.isChecked() and self.state == "live":
            self.persona_tab.request_load_if_ready()
        # Sync System, Test Lab, Coach, Simple Mode, HUD, Tray, Hotkeys, HTTP/OSC & Compact controls
        tidx = self.system_ws.theme_combo.findData(self.cfg.get("theme_name", "auto"))
        if tidx >= 0:
            self.system_ws.theme_combo.blockSignals(True)
            self.system_ws.theme_combo.setCurrentIndex(tidx)
            self.system_ws.theme_combo.blockSignals(False)
        self.system_ws.refresh_accent_swatches()
        for tog, key in (
            (self.system_ws.reduced_motion, "reduced_motion"),
            (self.system_ws.hud_clickthrough, "hud_clickthrough"),
            (self.system_ws.osc_toggle, "osc_enable"),
            (self.system_ws.api_toggle, "ws_enable"),
        ):
            tog.toggle.blockSignals(True)
            tog.toggle.setChecked(bool(self.cfg.get(key, False)))
            tog.toggle.sync()
            tog.toggle.blockSignals(False)
        T.REDUCED_MOTION = bool(self.cfg.get("reduced_motion", False))
        self.power._sync_timer()
        self.graph._sync_timer()
        self.coach_ws.pitch_graph._sync_timer()
        self.system_ws.hud_opacity.set_value(float(self.cfg.get("hud_opacity", 0.92)), emit=False)
        self.system_ws.osc_port.blockSignals(True)
        self.system_ws.osc_port.setValue(int(self.cfg.get("osc_port", 9001)))
        self.system_ws.osc_port.blockSignals(False)
        self.system_ws.api_port.blockSignals(True)
        self.system_ws.api_port.setValue(int(self.cfg.get("ws_port", 18730)))
        self.system_ws.api_port.blockSignals(False)
        if not self.demo:
            new_ws_on, new_ws_port = bool(self.cfg.get("ws_enable", False)), int(self.cfg.get("ws_port", 18730))
            new_osc_on, new_osc_port = bool(self.cfg.get("osc_enable", False)), int(self.cfg.get("osc_port", 9001))
            if new_ws_on != old_ws_on or (new_ws_on and new_ws_port != old_ws_port):
                self._on_api_toggled(new_ws_on, new_ws_port)
            if new_osc_on != old_osc_on or (new_osc_on and new_osc_port != old_osc_port):
                self._on_osc_toggled(new_osc_on, new_osc_port)
            self._on_tray_toggle(bool(self.cfg.get("tray", True)))
            new_defmic = bool(self.cfg.get("set_default_mic", False))
            if (new_defmic != old_defmic and self.state == "live") or (not new_defmic and self.prev_default_source):
                self._apply_default_mic(new_defmic)
            if C.IS_WIN:
                self._set_global_hotkeys(bool(self.cfg.get("global_hotkeys", False)))
            self._on_hud_opacity(float(self.cfg.get("hud_opacity", 0.92)))
            self._on_hud_clickthrough(bool(self.cfg.get("hud_clickthrough", False)))
            want_hud = bool(self.cfg.get("hud_visible", False))
            if self.hud_btn.isChecked() != want_hud:
                self.hud_btn.setChecked(want_hud)
        self.test_ws.dur_spin.blockSignals(True)
        self.test_ws.dur_spin.setValue(int(self.cfg.get("record_seconds", 8)))
        self.test_ws.dur_spin.blockSignals(False)
        self.test_ws.rec_btn.setText(f"Record {int(self.cfg.get('record_seconds', 8))} s")
        self.coach_ws._refresh_history()
        sm = bool(self.cfg.get("simple_mode", False))
        self.simple_btn.blockSignals(True)
        self.simple_btn.setChecked(sm)
        self.simple_btn.blockSignals(False)
        self._apply_simple_mode(sm)
        cm = bool(self.cfg.get("compact_mode", False))
        if not self.demo and self.compact_btn.isChecked() != cm:
            self.compact_btn.setChecked(cm)
        if not self._no_persist:
            C.save(self.cfg)
        self.engine.send_batch(self.engine_params())
        if self.state in ("starting", "live") and (
            bool(self.cfg.get("low_latency", False)) != old_lowlat
            or bool(self.cfg.get("echo_cancel", False)) != old_echo
        ):
            self.restart()
        self._sync_hud()
        self._refresh_status_snapshot()
        self.toast.show_message(f"Restored profile from {Path(path_str).name}", T.GREEN, 3000)

    # ================================================================== Persona / RVC handlers
    def _on_rvc_param(self, key: str, value: float) -> None:
        if key == "rvc_target_hz":
            self.engine.send("target_hz", self._effective_engine_target_hz())
            self._sync_graph_target()
            return
        self.engine.send(key, value)
        if key == "rvc_auto_pitch":
            self.engine.send("target_hz", self._effective_engine_target_hz())
            self._sync_graph_target()

    def _on_rvc_enable(self, on: bool) -> None:
        self.engine.send("target_hz", self._effective_engine_target_hz())
        if on and self.state == "live":
            self.persona_tab.request_load_if_ready()
        elif self.state != "live":
            self.persona_tab.update_telemetry({}, False)
        self._sync_engine_mode_pill()
        self._sync_graph_target()
        self._refresh_hero_status()
        self._refresh_signal_chain_idle()
        self._sync_coach_context()
        self._refresh_status_snapshot()
        if not self._suppress_mode_toast:
            self.toast.show_message(
                "Persona / Neural Mode enabled (RVC v2 — different voice identity)" if on else "Switched back to Pure DSP mode",
                T.AMBER if on else T.TEXT,
                2600,
            )

    def _on_rvc_load(self, voice: str, vec: str, fcpe: str, index: str) -> None:
        if any(("|" in p or "\n" in p or "\r" in p) for p in (voice, vec, fcpe, index)):
            self.persona_tab.reset_load_failed()
            self.toast.show_message("Model path cannot contain '|' or newline characters", T.RED, 4500)
            return
        self.engine.send_line(f"rvc_load {voice}|{vec}|{fcpe}|{index}")

    def _on_rvc_load_morph(self, voice: str, vec: str, fcpe: str, index: str, voice2: str) -> None:
        if any(("|" in p or "\n" in p or "\r" in p) for p in (voice, vec, fcpe, index, voice2)):
            self.persona_tab.reset_load_failed()
            self.toast.show_message("Model path cannot contain '|' or newline characters", T.RED, 4500)
            return
        self.engine.send_line(f"rvc_load {voice}|{vec}|{fcpe}|{index}|{voice2}")

    def _rvc_effective_pitch_st(self, f0e: float) -> float:
        if self.persona_tab.auto_pitch.toggle.isChecked():
            if math.isfinite(f0e) and f0e > 55.0:
                tgt = float(self.persona_tab.rvc_rows["rvc_target_hz"].value())
                return max(-16.0, min(16.0, 12.0 * math.log2(tgt / f0e)))
            return self.persona_tab.pitch_row.value()
        return self.persona_tab.pitch_row.value()

    def _refresh_hero_status(self) -> None:
        if self.state != "live":
            return
        if self._muted:
            self.status_title.setText("Live · Muted")
            self.status_title.setStyleSheet(f"color: {T.RED};")
            self.status_detail.setText("Virtual microphone is muted — click Mute in the top bar to unmute")
            return
        if self.bypass_btn.isChecked():
            self.status_title.setText("Live · Bypassed")
            self.status_title.setStyleSheet(f"color: {T.AMBER};")
            self.status_detail.setText("A/B Bypass active — streaming your unprocessed original voice")
            return
        if self._rvc_active_state == 1 or (self.persona_tab.enable_row.toggle.isChecked() and self._rvc_active_state == 3):
            self.status_title.setText("Live · Persona")
            self.status_title.setStyleSheet(f"color: {T.AMBER};")
            self.status_detail.setText("RVC v2 Persona active (different voice identity) · streaming to virtual mic")
        elif self._np_state == 1:
            self.status_title.setText("Live · Hybrid")
            self.status_title.setStyleSheet(f"color: {T.GREEN};")
            self.status_detail.setText("Pure DSP + FlashSR Neural Polish · select the virtual mic in Discord, OBS…")
        else:
            self.status_title.setText("Live")
            self.status_title.setStyleSheet(f"color: {T.GREEN};")
            self.status_detail.setText("Select the virtual mic in Discord, OBS, your browser…")

    # ================================================================== compact mode, global hotkeys, updates
    def _on_compact(self, on: bool, save: bool = True) -> None:
        if on:
            if not self.right_widget.isHidden() and self.width() >= 900:
                self._full_width = max(960, self.width())
            if self.isMaximized():
                self.showNormal()
            self.switch_workspace(0)
            self.nav_rail.hide()
            self.right_widget.hide()
            self.title_lbl.hide()
            self.subtitle_lbl.hide()
            self._top_div1.hide()
            self._top_div2.hide()
            self._top_div3.hide()
            self.engine_mode_pill.hide()
            self.mon_chip.hide()
            self.mon_menu_btn.hide()
            self.hud_btn.hide()
            self.ver_btn.hide()
            self._bot_div1.hide()
            self._bot_div2.hide()
            self.gate_lbl.hide()
            self.telemetry_lbl.hide()
            self.level_hint.hide()
            self.undo_btn.hide()
            self.redo_btn.hide()
            self.bypass_btn.setText("A/B")
            self.voice_mode_seg.set_labels(["♀", "♂"])
            self.voice_mode_seg.setFixedWidth(84)
            self.in_meter.setMinimumWidth(54)
            self.out_meter.setMinimumWidth(54)
            self.left_scroll.setMinimumWidth(340)
            self.left_scroll.setMaximumWidth(16777215)
            self._invalidate_nested_layouts()
            target_w = max(self.minimumSizeHint().width(), min(468, self.width()))
            self.resize(target_w, self.height())
            QTimer.singleShot(0, lambda: self._apply_compact_width() if self.compact_btn.isChecked() else None)
            QTimer.singleShot(30, lambda: self._apply_compact_width() if self.compact_btn.isChecked() else None)
        else:
            self.nav_rail.show()
            self.right_widget.show()
            self.title_lbl.show()
            self.subtitle_lbl.show()
            self._top_div1.show()
            self._top_div2.show()
            self._top_div3.show()
            self.engine_mode_pill.show()
            self.mon_chip.show()
            self.mon_menu_btn.show()
            self.hud_btn.show()
            self.ver_btn.show()
            self._bot_div1.show()
            self._bot_div2.show()
            self.gate_lbl.show()
            self.telemetry_lbl.show()
            self.level_hint.show()
            self.undo_btn.show()
            self.redo_btn.show()
            self.bypass_btn.setText("A/B Bypass")
            self.voice_mode_seg.set_labels(["♀ Feminine", "♂ Masculine"])
            self.voice_mode_seg.setFixedWidth(178)
            self.in_meter.setMinimumWidth(85)
            self.out_meter.setMinimumWidth(85)
            self.left_scroll.setMinimumWidth(380)
            self.left_scroll.setMaximumWidth(490)
            self._invalidate_nested_layouts()
            self.resize(max(self._full_width, 1080), self.height())
        if save:
            self._schedule_save()

    def _invalidate_nested_layouts(self) -> None:
        for w in (self.topbar, self.bottom_strip, self.ws_stack.widget(0), self.ws_stack, self.centralWidget()):
            if w is not None:
                if w.layout() is not None:
                    w.layout().invalidate()
                    w.layout().activate()
                w.updateGeometry()
        self.updateGeometry()

    def _apply_compact_width(self) -> None:
        if self.quitting or not self.compact_btn.isChecked():
            return
        self._invalidate_nested_layouts()
        w = max(self.minimumSizeHint().width(), 468)
        if self.width() > w + 4:
            self.resize(w, self.height())

    def _on_hotkey_toggle(self, on: bool) -> None:
        if C.IS_WIN:
            ok = self._set_global_hotkeys(on)
            if on and not self._hotkeys_registered:
                self.hotkey_toggle.toggle.blockSignals(True)
                self.hotkey_toggle.toggle.setChecked(False)
                self.hotkey_toggle.toggle.sync()
                self.hotkey_toggle.toggle.blockSignals(False)
                self.toast.show_message("Could not register global hotkeys (already claimed by another app)", T.AMBER, 3500)
            elif on and not ok:
                self.toast.show_message("Some global hotkeys could not be registered (already in use)", T.AMBER, 3500)
            elif on:
                self.toast.show_message("Global hotkeys active: Ctrl+Alt+Space / B / M / U / P / 1-3 / G", T.GREEN, 2600)
        elif on:
            self.hotkey_toggle.toggle.blockSignals(True)
            self.hotkey_toggle.toggle.setChecked(False)
            self.hotkey_toggle.toggle.sync()
            self.hotkey_toggle.toggle.blockSignals(False)
            self.toast.show_message("On Linux Wayland, bind desktop shortcuts to `n3k0vc-ctl`", T.AMBER, 3800)
        self._schedule_save()

    def _set_global_hotkeys(self, enable: bool) -> bool:
        if not C.IS_WIN or _WIN_WINTYPES is None:
            return False
        if not enable and not self._hotkeys_registered and self._hotkey_hwnd is None:
            return True
        try:
            u32 = ctypes.windll.user32
            u32.RegisterHotKey.argtypes = [_WIN_WINTYPES.HWND, ctypes.c_int, _WIN_WINTYPES.UINT, _WIN_WINTYPES.UINT]
            u32.RegisterHotKey.restype = _WIN_WINTYPES.BOOL
            u32.UnregisterHotKey.argtypes = [_WIN_WINTYPES.HWND, ctypes.c_int]
            u32.UnregisterHotKey.restype = _WIN_WINTYPES.BOOL
            if self._hotkey_hwnd is not None:
                for hid in (101, 102, 103, 104, 105, 106, 107, 108, 109):
                    u32.UnregisterHotKey(self._hotkey_hwnd, hid)
            self._hotkeys_registered = False
            if not enable:
                self._hotkey_hwnd = None
                return True
            hwnd = int(self.winId())
            if hwnd != self._hotkey_hwnd:
                for hid in (101, 102, 103, 104, 105, 106, 107, 108, 109):
                    u32.UnregisterHotKey(hwnd, hid)
            self._hotkey_hwnd = hwnd
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT = 0x0001, 0x0002, 0x4000
            mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT
            res = [
                bool(u32.RegisterHotKey(hwnd, 101, mods, 0x42)),  # B (Bypass)
                bool(u32.RegisterHotKey(hwnd, 102, mods, 0x4D)),  # M (Monitor)
                bool(u32.RegisterHotKey(hwnd, 103, mods, 0x20)),  # Space (Start/Stop)
                bool(u32.RegisterHotKey(hwnd, 104, mods, 0x31)),  # 1 (Light)
                bool(u32.RegisterHotKey(hwnd, 105, mods, 0x32)),  # 2 (Medium)
                bool(u32.RegisterHotKey(hwnd, 106, mods, 0x33)),  # 3 (Strong)
                bool(u32.RegisterHotKey(hwnd, 107, mods, 0x47)),  # G (Fem/Masc)
                bool(u32.RegisterHotKey(hwnd, 108, mods, 0x55)),  # U (Mute)
                bool(u32.RegisterHotKey(hwnd, 109, mods, 0x50)),  # P (Persona)
            ]
            self._hotkeys_registered = any(res)
            return all(res)
        except Exception:
            return False

    def nativeEvent(self, eventType, message):
        if (C.IS_WIN and self._hotkeys_registered and _WIN_WINTYPES is not None
                and eventType in (b"windows_generic_MSG", b"windows_dispatcher_MSG")):
            try:
                msg = _WIN_WINTYPES.MSG.from_address(int(message))
                if msg.message == 0x0312:
                    actions = {
                        101: self.bypass_btn.toggle,
                        102: self.mon_toggle.toggle.toggle,
                        103: self.toggle,
                        104: lambda: self.apply_preset("Light"),
                        105: lambda: self.apply_preset("Medium"),
                        106: lambda: self.apply_preset("Strong"),
                        107: self._toggle_voice_mode,
                        108: self.mute_btn.toggle,
                        109: self.persona_tab.enable_row.toggle.toggle,
                    }
                    fn = actions.get(msg.wParam)
                    if fn:
                        fn()
                        return True, 0
            except Exception:
                pass
        return super().nativeEvent(eventType, message)

    def _check_updates(self) -> None:
        if self._update_worker and self._update_worker.isRunning():
            return
        self.upd_lbl.setText("Checking GitHub releases…")

        def fetch():
            req = urllib.request.Request(
                "https://api.github.com/repos/N3K0CH1/n3k0-voice-changer/releases/latest",
                headers={"User-Agent": f"N3K0-Voice-Changer/{C.VERSION}", "Accept": "application/vnd.github+json"},
            )
            with urllib.request.urlopen(req, timeout=8) as resp:
                with self._update_resp_lock:
                    self._update_resp = resp
                try:
                    return json.loads(resp.read().decode("utf-8"))
                finally:
                    with self._update_resp_lock:
                        self._update_resp = None

        w = audio.AsyncWorker(fetch, self)
        self._update_worker = w
        self._track_worker(w)

        def on_done(data, err):
            if self._update_worker is w:
                self._update_worker = None
            if self.quitting:
                return
            if err or not isinstance(data, dict):
                self.upd_lbl.setText(f"Installed: v{C.VERSION} (could not check — offline or rate-limited)")
                self.toast.show_message("Could not check GitHub for updates (offline or rate-limited)", T.AMBER, 3000)
                return
            tag = str(data.get("tag_name") or "").lstrip("vV")
            if not tag:
                self.upd_lbl.setText(f"Installed: v{C.VERSION}")
                return
            remote_v, local_v = _parse_semver(tag), _parse_semver(C.VERSION)
            if remote_v and local_v and remote_v > local_v:
                url = str(data.get("html_url") or "")
                if url.startswith("https://github.com/"):
                    safe_url = html.escape(url, quote=True)
                    safe_tag = html.escape(tag)
                    self.upd_lbl.setText(
                        f'Update available: v{safe_tag} · '
                        f'<a href="{safe_url}" style="color: {T.PINK_HI};">Open release</a>'
                    )
                    self.upd_lbl.setOpenExternalLinks(True)
                else:
                    self.upd_lbl.setText(f"Update available: v{tag} (installed v{C.VERSION})")
                self.ver_btn.setText(f"↑ v{tag}")
                self.toast.show_message(f"New version v{tag} available on GitHub Releases!", T.GREEN, 5000)
            else:
                self.upd_lbl.setText(f"Up to date (v{C.VERSION})")
                self.toast.show_message(f"You are on the latest version (v{C.VERSION})", T.TEXT, 2500)

        w.done.connect(on_done)
        w.start()

    # ================================================================== mode & flag handlers
    def _on_mode(self, mode: int) -> None:
        self.engine.send("pitch_mode", float(mode))
        if mode != C.PITCH_AUTO:
            self._calib_end_t = 0.0
        if self._calib_dialog is not None:
            self._calib_dialog.set_warning(
                "Pitch learning paused — switch back to Auto · speech to finish calibration."
                if mode != C.PITCH_AUTO else ""
            )
        self._update_mode_ui()
        self._refresh_signal_chain_idle()
        self._schedule_save()

    def _on_denoise_mode(self, mode: int) -> None:
        self.cfg["denoise_mode"] = int(mode)
        self.engine.send("denoise_mode", float(mode))
        if mode == C.DENOISE_GTCRN and self.rows["denoise"].value() < 0.05:
            self.rows["denoise"].set_value(0.85, emit=True)
        self._sync_stage_denoise_ui()
        self._refresh_signal_chain_idle()
        lbl = "GTCRN Neural Studio Denoiser (27 ms)" if mode == C.DENOISE_GTCRN else "Bark Pure-DSP Denoiser (5 ms)"
        self.toast.show_message(lbl, T.PINK_HI if mode == C.DENOISE_GTCRN else T.TEXT, 2200)
        self._schedule_save()

    def _update_mode_ui(self) -> None:
        mode = self.mode.value()
        self.rows["target_hz"].setVisible(mode == C.PITCH_AUTO)
        self.rows["pitch_st"].setVisible(mode == C.PITCH_FIXED)
        if "intonation" in self.rows:
            self.rows["intonation"].setEnabled(mode == C.PITCH_AUTO)
        if "max_st" in self.rows:
            self.rows["max_st"].setEnabled(mode == C.PITCH_AUTO)
        self._sync_graph_target()
        self.graph.singing_grid = (mode == C.PITCH_OFF)
        self.graph.update()
        self.persona_tab.set_target_hz_hint(self.rows["target_hz"].value())
        if mode == C.PITCH_AUTO:
            hint = (f"Average pitch moves to ≈{self.rows['target_hz'].value():.0f} Hz "
                    f"(up to ±{self.rows['max_st'].value():.1f} st); natural intonation kept.")
        elif mode == C.PITCH_FIXED:
            val = self.rows["pitch_st"].value()
            hint = f"Pitch is always {'lowered' if val < 0 else 'raised'} by {abs(val):.1f} semitones."
        else:
            hint = "Pitch & key stay untouched — timbre only (True-Envelope Cepstral, ideal for singing)."
        self.mode_hint.setText(hint)

    def _on_adapt(self, on: bool) -> None:
        self._send_flag("auto_formant", on)
        if not on:
            self._calib_end_t = 0.0
        if self._calib_dialog is not None:
            self._calib_dialog.set_warning(
                "Voice adaptation paused — turn Adapt to my voice back on to finish calibration."
                if not on else ""
            )
        self._sync_coach_context()
        self.toast.show_message("Adapting to your voice" if on else "Using fixed preset amounts", T.TEXT, 1600)

    def _on_neural(self, on: bool) -> None:
        self._send_flag("neural_polish", on)
        self._sync_engine_mode_pill()
        self._refresh_signal_chain_idle()
        self._refresh_status_snapshot()
        if not self._suppress_mode_toast:
            if on and self._np_unavailable:
                self._np_warn_ts = time.monotonic()
                self.toast.show_message("Neural Polish unavailable – using pure DSP", T.AMBER, 3000)
            else:
                self.toast.show_message(
                    "Hybrid DSP + FlashSR Neural Polish on (+40 ms)" if on else "Pure DSP mode (lowest latency)",
                    T.PINK_HI if on else T.TEXT, 1800)

    def _on_autogate(self, on: bool) -> None:
        self.rows["gate"].setEnabled(not on)
        self._send_flag("auto_gate", on)

    def _send_flag(self, key: str, on: bool) -> None:
        self.engine.send(key, 1.0 if on else 0.0)
        self._schedule_save()

    def _on_bypass(self, on: bool) -> None:
        self.engine.send("bypass", 1.0 if on else 0.0)
        self._refresh_hero_status()
        self._refresh_signal_chain_idle()
        self._sync_tray_state()
        self._sync_hud()
        self._refresh_status_snapshot()
        if not self._quiet_bypass:
            if hasattr(self, "coach_ws"):
                self.coach_ws.on_external_bypass_changed(bool(on))
            self.toast.show_message("Bypass on – you hear your real voice" if on else "Bypass off", T.AMBER if on else T.TEXT, 1400)

    def _on_mute(self, on: bool) -> None:
        self._muted = bool(on)
        self.engine.send("mute", 1.0 if on else 0.0)
        self._refresh_hero_status()
        self._refresh_signal_chain_idle()
        self._sync_tray_state()
        self._sync_hud()
        self._refresh_status_snapshot()
        self.toast.show_message("Virtual mic muted" if on else "Virtual mic unmuted", T.RED if on else T.GREEN, 1600)

    def _on_mon_chip(self, on: bool) -> None:
        if self.mon_toggle.toggle.isChecked() != on:
            self.mon_toggle.toggle.setChecked(on)
        self._refresh_nav_icons()

    def _on_monitor(self, on: bool) -> None:
        self.mon_chip.blockSignals(True)
        self.mon_chip.setChecked(on)
        self.mon_chip.blockSignals(False)
        self._refresh_nav_icons()
        self.engine.send("mon_enable", 1.0 if on else 0.0)
        self._sync_hud()
        self._refresh_status_snapshot()
        self._schedule_save()

    def relearn(self) -> None:
        self.cfg["f0_est"] = 0.0
        self.cfg["timbre_est"] = 0.0
        self.cfg["h12_est"] = None
        self.cfg["profile_conf"] = 0.0
        self._calib_end_t = 0.0
        self._awaiting_relearn_epoch = (self._last_rep + 1) if (self.state == "live" and not self.demo) else None
        self.manual_relearn_t = time.monotonic()
        self.engine.send("relearn", 1.0)
        self._update_profile({})
        self.toast.show_message("Voice profile cleared – just keep talking", T.TEXT)
        self._schedule_save()

    def _on_calib_closed(self, res: int, dlg: CalibrationDialog) -> None:
        if self._calib_dialog is dlg:
            self._calib_dialog = None
        snap, self._calib_snapshot = self._calib_snapshot, None
        if self.quitting:
            return
        if res == int(QDialog.DialogCode.Accepted):
            f0, vtl, h12, conf = dlg.learned_profile()
            updated = False
            if math.isfinite(f0) and f0 > 40.0:
                self.cfg["f0_est"] = round(f0, 1)
                updated = True
            if math.isfinite(vtl) and vtl > 400.0:
                self.cfg["timbre_est"] = round(vtl, 0)
                updated = True
            if math.isfinite(h12) and vtl > 400.0:
                self.cfg["h12_est"] = round(h12, 1)
            if math.isfinite(conf) and conf > 0.0:
                self.cfg["profile_conf"] = round(conf, 2)
            if updated:
                self._update_profile({})
                self._schedule_save()
                self.toast.show_message("Calibration saved to your voice profile", T.GREEN, 2400)
        elif snap is not None:
            self.cfg.update(snap)
            self._awaiting_relearn_epoch = None
            self._update_profile({})
            self._schedule_save()
            if self.state == "live" and not self.demo:
                if float(snap.get("f0_est") or 0.0) > 0.0 or float(snap.get("timbre_est") or 0.0) > 0.0:
                    self.restart()
                else:
                    self._awaiting_relearn_epoch = self._last_rep + 1
                    self.engine.send("relearn", 1.0)
            self.toast.show_message("Calibration cancelled — previous profile restored", T.MUTED, 2200)

    def start_calibration(self) -> None:
        if self.demo:
            self.toast.show_message("Calibration is disabled in demo mode", T.AMBER)
            return
        if self.state != "live":
            self.toast.show_message("Press Start first, then click Calibrate", T.AMBER)
            return
        if not self.adapt.toggle.isChecked() or self.mode.value() != C.PITCH_AUTO:
            self.toast.show_message("Turn on Adapt to my voice and Auto pitch mode to calibrate", T.AMBER, 3500)
            return
        if self._calib_dialog is not None:
            self._calib_dialog.raise_()
            self._calib_dialog.activateWindow()
            return
        self._calib_snapshot = {
            "f0_est": float(self.cfg.get("f0_est", 0.0)),
            "timbre_est": float(self.cfg.get("timbre_est", 0.0)),
            "h12_est": self.cfg.get("h12_est"),
            "profile_conf": float(self.cfg.get("profile_conf", 0.0)),
        }
        self.relearn()
        self._calib_vbins = 0
        self._calib_end_t = time.monotonic() + 18.0
        dlg = CalibrationDialog(self)
        dlg.setAttribute(Qt.WidgetAttribute.WA_DeleteOnClose, True)
        dlg.relearnRequested.connect(self.relearn)
        self._calib_dialog = dlg
        dlg.finished.connect(lambda r, d=dlg: self._on_calib_closed(r, d))
        dlg.show()

    # ================================================================== devices & connected apps
    def _on_combo_popup(self) -> None:
        if not self.demo and not self._lifecycle_busy:
            self._refresh_devices(force=True)

    def _refresh_devices(self, force: bool = False) -> None:
        cur_in = self._sel(self.in_combo, self.sources) or self.cfg["input_device"]
        cur_mon = self._sel(self.mon_combo, self.sinks) or self.cfg["monitor_device"]
        if self.demo:
            self.sources = [("demo_mic", "USB Studio Microphone")]
            self.sinks = [("demo_out", "Studio Headphones")]
        else:
            self.sources = audio.list_devices("sources", force=force)
            self.sinks = audio.list_devices("sinks", force=(False if C.IS_WIN else force))
            if C.IS_WIN and hasattr(self, "vmic_lbl"):
                self.vmic_lbl.setText(audio.virtual_mic_display_name(force=False))
        self._fill(self.in_combo, self.sources, cur_in,
                   "" if self.demo else audio.default_device("sources"))
        self._fill(self.mon_combo, self.sinks, cur_mon,
                   "" if self.demo else audio.default_device("sinks"))
        if not self.sources:
            self.toast.show_message("No microphone found – plug one in and press ↻ in System", T.AMBER, 5000)

    def _poll_connected_apps(self) -> None:
        if self.demo or C.IS_WIN or self.state != "live" or self.quitting:
            return
        if self._apps_worker is not None and self._apps_worker.isRunning():
            return
        my_pid = self.engine.pid
        real_mic = self._sel(self.in_combo, self.sources)
        mon_sink = self._sel(self.mon_combo, self.sinks)
        echo_on = self.echo.active

        def probe():
            info = audio.inspect_virtual_graph(my_pid)
            evacuated: list[str] = []
            if info["stray_writers"]:
                evacuated = audio.evacuate_stray_sink_writers(C.VIRTUAL_SINK, mon_sink)
            fixed_fb = 0
            if info["self_capture"] and real_mic:
                fixed_fb = audio.ensure_no_feedback(real_mic, echo_active=echo_on)
            return info, evacuated, fixed_fb

        w = audio.AsyncWorker(probe, self)
        self._apps_worker = w
        self._track_worker(w)

        def on_done(res, _err):
            if self._apps_worker is w:
                self._apps_worker = None
            if self.quitting or not res or self.state != "live" or self.engine.pid != my_pid:
                return
            info, evacuated, fixed_fb = res
            apps = info.get("connected_apps")
            if isinstance(apps, list):
                self._connected_apps = apps
                self._render_connected_apps()
            now = time.monotonic()
            if evacuated:
                names = ", ".join(evacuated[:3])
                msg = f"Moved {names} off N3K0's internal virtual sink to prevent mixed audio"
                self._warnings_log.append(f"{datetime.now().strftime('%H:%M:%S')} GUARD: {msg}")
                del self._warnings_log[:-40]
                self.toast.show_message(msg, T.AMBER, 4500)
            if info.get("duplicate_n3k0") and (now - self._graph_warn_ts > 12.0):
                self._graph_warn_ts = now
                msg = "Double-voice warning: another N3K0 engine is writing to the virtual mic!"
                self._warnings_log.append(f"{datetime.now().strftime('%H:%M:%S')} GUARD: {msg}")
                del self._warnings_log[:-40]
                self.toast.show_message(msg, T.RED, 6000)
            elif info.get("self_capture") and (now - self._graph_warn_ts > 8.0):
                self._graph_warn_ts = now
                msg = ("Blocked microphone feedback loop automatically" if fixed_fb
                       else "Feedback warning: capture stream linked to virtual mic!")
                self._warnings_log.append(f"{datetime.now().strftime('%H:%M:%S')} GUARD: {msg}")
                del self._warnings_log[:-40]
                self.toast.show_message(msg, T.AMBER, 5000)
            elif info.get("aec_bad_mon") and (now - self._graph_warn_ts > 12.0):
                self._graph_warn_ts = now
                msg = "Echo cancellation monitor linked to virtual sink — select your headphones in System"
                self._warnings_log.append(f"{datetime.now().strftime('%H:%M:%S')} GUARD: {msg}")
                del self._warnings_log[:-40]
                self.toast.show_message(msg, T.AMBER, 5000)

        w.done.connect(on_done)
        w.start()

    def _render_connected_apps(self) -> None:
        if self._connected_apps:
            joined = " · ".join(self._connected_apps[:4])
            self.apps_badge_lbl.setText(f"Connected: {joined}")
            self.apps_badge_lbl.setStyleSheet(f"color: {T.GREEN}; font-weight: 600; font-size: 8.6pt;")
            self.system_ws.connected_lbl.setText(f"Connected apps: {joined}")
        else:
            self.apps_badge_lbl.setText("")
            self.system_ws.connected_lbl.setText("Connected apps: none listening yet")
        self._sync_coach_context()
        self._refresh_status_snapshot()

    @staticmethod
    def _fill(combo: QComboBox, items: list[tuple[str, str]], wanted: str, fallback: str = "") -> None:
        existing = [(combo.itemData(i), combo.itemText(i)) for i in range(combo.count())]
        combo.blockSignals(True)
        if existing != items:
            combo.clear()
            for name, desc in items:
                combo.addItem(desc, name)
        idx = next((i for i, (n, _d) in enumerate(items) if wanted and n == wanted), -1)
        if idx < 0 and fallback:
            idx = next((i for i, (n, _d) in enumerate(items) if n == fallback), -1)
        if idx < 0:
            idx = 0
        if items and combo.currentIndex() != idx:
            combo.setCurrentIndex(idx)
        combo.blockSignals(False)

    @staticmethod
    def _sel(combo: QComboBox, items: list[tuple[str, str]]) -> str:
        i = combo.currentIndex()
        return items[i][0] if 0 <= i < len(items) else ""

    def _devices_changed(self) -> None:
        old_in = self._active_in_dev if self.state in ("starting", "live") else self.cfg.get("input_device", "")
        old_mon = self._active_mon_dev if self.state in ("starting", "live") else self.cfg.get("monitor_device", "")
        new_in = self._sel(self.in_combo, self.sources) or old_in
        new_mon = self._sel(self.mon_combo, self.sinks) or old_mon
        if new_in == old_in and new_mon == old_mon:
            return
        self.cfg["input_device"] = new_in
        self.cfg["monitor_device"] = new_mon
        self._schedule_save()
        if self.state in ("starting", "live"):
            self.restart()

    def _on_audio_option_changed(self) -> None:
        self._refresh_signal_chain_idle()
        self._schedule_save()
        if self.state in ("starting", "live"):
            self.restart()

    def _save_prev_default_source(self, val: str) -> None:
        if self.demo:
            return
        if self._no_persist:
            disk = C.load()
            disk["prev_default_source"] = val
            C.save(disk)
        else:
            self.cfg["prev_default_source"] = val
            C.save(self.cfg)

    def _on_warning(self, proc, msg: str) -> None:
        if proc is not self.engine.proc:
            return
        self._warnings_log.append(f"{datetime.now().strftime('%H:%M:%S')} WARN: {msg}")
        del self._warnings_log[:-40]
        if "Neural Polish unavailable" in msg or "Neural Polish init failed" in msg:
            self._np_unavailable = True
            self._np_warn_ts = time.monotonic()
        self.toast.show_message(msg, T.AMBER, 4000)

    def _on_default_mic(self, on: bool) -> None:
        if self.state == "live" or (not on and self.prev_default_source):
            self._apply_default_mic(on)
        self._schedule_save()

    def _apply_default_mic(self, enable: bool) -> None:
        if self.demo or C.IS_WIN:
            return
        try:
            current = audio.default_device("sources")
            virtual_names = C.ALL_VIRTUAL_NAMES
            if enable:
                if current and current not in virtual_names:
                    self.prev_default_source = current
                    self.cfg["prev_default_source"] = current
                    self._save_prev_default_source(current)
                    try:
                        audio.set_default_source(C.VIRTUAL_MIC)
                    except Exception:
                        self.prev_default_source = None
                        self.cfg["prev_default_source"] = ""
                        self._save_prev_default_source("")
                        raise
                    real_mic = self._sel(self.in_combo, self.sources) or current
                    audio.ensure_no_feedback(real_mic, echo_active=self.echo.active)
                    QTimer.singleShot(300, lambda m=real_mic: self._guard_no_feedback(m))
                elif not current:
                    self.toast.show_message("Could not read current default mic – keeping it unchanged", T.AMBER)
                elif current == C.VIRTUAL_MIC:
                    if self.prev_default_source:
                        real_mic = self._sel(self.in_combo, self.sources) or self.prev_default_source
                        audio.ensure_no_feedback(real_mic, echo_active=self.echo.active)
                        QTimer.singleShot(300, lambda m=real_mic: self._guard_no_feedback(m))
                    else:
                        self.toast.show_message(
                            "Virtual mic is already the system default (no previous mic saved)", T.AMBER)
                else:
                    self.toast.show_message(f"Default mic is a virtual device ({current}) – keeping it unchanged", T.AMBER)
            elif not enable and self.prev_default_source:
                prev = self.prev_default_source
                try:
                    if current == C.VIRTUAL_MIC and prev not in virtual_names:
                        target = prev if audio.source_exists(prev) else ""
                        if not target:
                            sel = self._sel(self.in_combo, self.sources)
                            if sel and sel not in virtual_names and audio.source_exists(sel):
                                target = sel
                            else:
                                reals = audio.list_devices("sources", force=True)
                                target = reals[0][0] if reals else ""
                        if target and target not in virtual_names:
                            audio.set_default_source(target)
                finally:
                    self.prev_default_source = None
                    self.cfg["prev_default_source"] = ""
                    self._save_prev_default_source("")
        except Exception as exc:
            self.toast.show_message(f"Could not change the default mic: {exc}", T.AMBER)

    def _guard_no_feedback(self, real_mic: str) -> None:
        if self.demo or C.IS_WIN or self.state not in ("starting", "live"):
            return
        audio.ensure_no_feedback(real_mic, echo_active=self.echo.active)

    def _on_tray_toggle(self, on: bool) -> None:
        if on and not self.tray:
            self._tray()
        if self.tray:
            self.tray.setVisible(on)
        elif on:
            self.toast.show_message("System tray is unavailable on this desktop", T.AMBER)
        self._schedule_save()

    # ================================================================== engine lifecycle (async + hotplug auto-reconnect)
    def toggle(self) -> None:
        if self.state in ("starting", "live", "reconnecting"):
            self.stop()
        elif self.state != "stopping":
            self.start()

    def start(self, *, _reconnecting: bool = False) -> None:
        if self.quitting:
            return
        self.reconnect_timer.stop()
        if not _reconnecting:
            self._reconnect_tries = 0
        if self.demo:
            if self.state != "live":
                self._set_state("live")
                if hasattr(self, "demo_timer") and not self.demo_timer.isActive():
                    self.demo_timer.start()
            return
        if self._lifecycle_busy:
            if self.state == "stopping":
                self._desired_state = "live"
            return
        if self.state in ("starting", "live"):
            return
        if not C.ENGINE_BIN.exists():
            self._reconnect_tries = 0
            self._close_echo_async()
            if self.prev_default_source:
                self._apply_default_mic(False)
            hint = "Re-extract the release archive." if C.IS_WIN else "Run ./build.sh"
            QMessageBox.critical(self, C.APP_NAME, f"The audio engine is missing:\n{C.ENGINE_BIN}\n\n{hint}")
            self._set_state("error", "Audio engine binary missing")
            return
        mic = self._sel(self.in_combo, self.sources)
        if not mic:
            self._refresh_devices(force=True)
            mic = self._sel(self.in_combo, self.sources)
        if not mic:
            self._reconnect_tries = 0
            self._close_echo_async()
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._set_state("error", "No microphone selected")
            return
        if audio.is_own_virtual_mic(mic):
            self._reconnect_tries = 0
            self._close_echo_async()
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._set_state("error", "Cannot capture our own virtual microphone (would cause feedback)")
            return

        want_echo = self.echo_toggle.toggle.isChecked()
        mon_sink = self._sel(self.mon_combo, self.sinks)
        self.errors.clear()
        self._lifecycle_busy = True
        self._desired_state = None
        self._set_state("starting")

        def prepare():
            warn_msg = ""
            if C.IS_WIN:
                out_dev = audio.find_vbcable_sink(force=True)
                if not out_dev:
                    return None, "Virtual audio driver not found – install VB-Cable or Virtual-Audio-Driver", "", True
                return (mic, out_dev, ["1"] if want_echo else ["0"]), "", "", True
            if not want_echo:
                self.echo.close()
            if not self.vmic.ensure():
                self.echo.close()
                return None, "Could not create the virtual microphone – is PipeWire running?", "", True
            # Single-writer guard: refuse to silently stack a second N3K0 engine onto the same virtual mic
            writers = audio.list_sink_writers(C.VIRTUAL_SINK)
            if any(wr["is_n3k0"] for wr in writers):
                self.echo.close()
                return (
                    None,
                    "Another N3K0 audio engine is already using the virtual mic – close it first to avoid doubled voice",
                    "",
                    False,
                )
            if any(not wr["is_n3k0"] for wr in writers):
                audio.evacuate_stray_sink_writers(C.VIRTUAL_SINK, mon_sink)
            out_dev = C.VIRTUAL_SINK
            in_dev = mic
            if want_echo:
                if self.echo.ensure(mic, mon_sink):
                    in_dev = C.ECHO_MIC
                else:
                    warn_msg = "Echo cancellation unavailable – using raw microphone"
            return (in_dev, out_dev, []), "", warn_msg, True

        w = audio.AsyncWorker(prepare, self)
        self._track_worker(w)

        def on_prepared(res, exc):
            self._lifecycle_busy = False
            if self.quitting:
                self.echo.close()
                return
            if self._desired_state == "stopped":
                self._desired_state = None
                self._run_async_stop(None, close_echo=True)
                return
            if self._desired_state in ("restart", "live"):
                keep_calib = self._pending_wizard_calib
                self._desired_state = None
                self._set_state("stopped")
                self._pending_wizard_calib = keep_calib
                self.start()
                return
            if self.state != "starting":
                self._close_echo_async()
                if self.prev_default_source:
                    self._apply_default_mic(False)
                return
            if exc is not None or not res:
                self._close_echo_async()
                if self.prev_default_source:
                    self._apply_default_mic(False)
                if self._reconnect_tries > 0 and self._reconnect_tries < 3 and not self.quitting:
                    self._reconnect_tries += 1
                    self._set_state("reconnecting", f"Waiting for audio devices ({self._reconnect_tries}/3)…")
                    self.reconnect_timer.start()
                    return
                self._reconnect_tries = 0
                self._set_state("error", f"Could not prepare audio devices: {exc}")
                return
            devs, err_msg, warn_msg, retryable = res
            if warn_msg:
                self.toast.show_message(warn_msg, T.AMBER, 5000)
            if err_msg or not devs:
                self._close_echo_async()
                if self.prev_default_source:
                    self._apply_default_mic(False)
                if retryable and self._reconnect_tries > 0 and self._reconnect_tries < 3 and not self.quitting:
                    self._reconnect_tries += 1
                    self._set_state("reconnecting", f"Waiting for audio devices ({self._reconnect_tries}/3)…")
                    self.reconnect_timer.start()
                    return
                self._reconnect_tries = 0
                self._set_state("error", err_msg or "Failed to prepare audio engine")
                return
            in_dev, out_dev, echo_arg = devs
            low_lat = self.lowlat.toggle.isChecked()
            mon = self._sel(self.mon_combo, self.sinks)
            params = self.engine_params()
            f0_init = float(self.cfg["f0_est"])
            timbre_init = float(self.cfg["timbre_est"])
            conf_init = float(self.cfg.get("profile_conf", 0.0))
            h12_init = self.cfg.get("h12_est")
            rvc_armed = self.persona_tab.enable_row.toggle.isChecked()
            v_p, c_p, f_p, i_p, v2_p = self.persona_tab.active_paths_tuple5() if rvc_armed else ("", "", "", "", "")
            args = [
                "--in", in_dev, "--out", out_dev, "--low-latency", "1" if low_lat else "0",
                "--f0-init", f"{f0_init:.2f}", "--timbre-init", f"{timbre_init:.1f}",
                "--conf-init", f"{conf_init:.2f}",
            ]
            if h12_init is not None and not isinstance(h12_init, bool) and math.isfinite(float(h12_init)):
                args += ["--h12-init", f"{float(h12_init):.1f}"]
            if echo_arg:
                args += ["--echo-cancel", echo_arg[0]]
            elif not C.IS_WIN and self.echo.active:
                args += ["--echo-cancel", "1"]
            if mon:
                args += ["--mon", mon]
            if v_p and c_p:
                args += ["--rvc-voice", v_p, "--rvc-vec", c_p]
                if f_p:
                    args += ["--rvc-fcpe", f_p]
                if i_p:
                    args += ["--rvc-index", i_p]
                if v2_p:
                    args += ["--rvc-voice2", v2_p]
            for k, v in params.items():
                args += ["--set", f"{k}={v:.6f}"]
            try:
                self._active_in_dev = mic
                self._active_mon_dev = mon
                self.engine.start(args)
                if v_p and c_p:
                    self.persona_tab.mark_cli_loaded()
            except OSError as oexc:
                self._active_in_dev = ""
                self._active_mon_dev = ""
                self._close_echo_async()
                if self.prev_default_source:
                    self._apply_default_mic(False)
                self._set_state("error", f"Could not start the audio engine: {oexc}")

        w.done.connect(on_prepared)
        w.start()

    def _close_echo_async(self) -> None:
        gen = self.echo.generation
        w = audio.AsyncWorker(lambda g=gen: self.echo.close(expected_gen=g), self)
        self._track_worker(w)
        w.start()

    def _run_async_stop(self, proc: subprocess.Popen | None, close_echo: bool) -> None:
        self._lifecycle_busy = True
        self._set_state("stopping")

        def do_stop():
            audio.Engine.stop_proc(proc)
            if close_echo:
                self.echo.close()
            return True

        w = audio.AsyncWorker(do_stop, self)
        self._track_worker(w)

        def on_stopped(_res, _exc):
            self._lifecycle_busy = False
            self._flush_pending_unlinks()
            want = self._desired_state
            self._desired_state = None
            if want in ("restart", "live") and not self.quitting:
                keep_calib = self._pending_wizard_calib
                self._reset_engine_state()
                self._set_state("stopped")
                self._pending_wizard_calib = keep_calib
                self.start()
                return
            if not close_echo and self.echo.active:
                self._close_echo_async()
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._reset_engine_state()
            self._set_state("stopped")

        w.done.connect(on_stopped)
        w.start()

    def stop(self) -> None:
        self.reconnect_timer.stop()
        self._reconnect_tries = 0
        self._cancel_recording()
        self._stop_playback()
        if self.demo:
            if hasattr(self, "demo_timer"):
                self.demo_timer.stop()
            self._set_state("stopped")
            return
        if self._lifecycle_busy:
            self._desired_state = "stopped"
            if self.state != "stopping":
                self._set_state("stopping")
            return
        proc = self.engine.detach()
        if proc is None and self.state in ("stopped", "reconnecting") and not self.echo.active:
            if self.prev_default_source:
                self._apply_default_mic(False)
            if self.state != "stopped":
                self._set_state("stopped")
            return
        self._desired_state = None
        self._run_async_stop(proc, close_echo=True)

    def restart(self) -> None:
        if self.demo or self.quitting:
            return
        self._cancel_recording()
        self._stop_playback()
        if self._lifecycle_busy:
            self._desired_state = "restart"
            if self.state != "stopping":
                self._set_state("stopping")
            return
        proc = self.engine.detach()
        self._desired_state = "restart"
        self._run_async_stop(proc, close_echo=False)

    def _on_ready(self, proc, info: dict) -> None:
        if self.state != "starting" or proc is not self.engine.proc:
            return
        self._reconnect_tries = 0
        if C.IS_WIN:
            self.echo.set_win_active(info.get("aec") == "1")
            if self.echo_toggle.toggle.isChecked() and not self.echo.active:
                self.toast.show_message("Echo cancellation unavailable – using raw microphone", T.AMBER, 5000)
        lat = info.get("latency_ms")
        try:
            self.lat_lbl.setText(f"≈ {float(lat):.0f} ms")
        except (TypeError, ValueError):
            self.lat_lbl.setText(f"≈ {lat or '?'} ms")
        self._set_state("live")
        if self.persona_tab.enable_row.toggle.isChecked():
            self.persona_tab.request_load_if_ready()
        if self.defmic.toggle.isChecked():
            self._apply_default_mic(True)
        self._poll_connected_apps()
        self.apps_timer.start()
        if self._pending_wizard_calib:
            self._pending_wizard_calib = False
            QTimer.singleShot(120, self.start_calibration)

    def _on_error(self, proc, msg: str) -> None:
        if proc is self.engine.proc:
            self.errors.append(msg)
            self._warnings_log.append(f"{datetime.now().strftime('%H:%M:%S')} ERR: {msg}")
            del self._warnings_log[:-40]

    def _on_exit(self, proc, rc: int) -> None:
        if self.state not in ("starting", "live") or proc is not self.engine.proc:
            return
        was_live = self.state == "live"
        self._cancel_recording()
        self.engine.detach()
        self._close_echo_async()
        if self.prev_default_source:
            self._apply_default_mic(False)
        msg = self.errors[-1] if self.errors else f"Audio engine exited (code {rc})."
        if (was_live or self._reconnect_tries > 0) and not self.quitting and self._reconnect_tries < 3:
            self._reconnect_tries += 1
            self._set_state("reconnecting", f"Audio device disconnected — retrying ({self._reconnect_tries}/3)…")
            self.toast.show_message(
                "Audio device disconnected — auto-reconnecting…", T.AMBER, 3000,
                "Cancel", lambda: self.stop() if self.state in ("reconnecting", "starting") else None,
            )
            self.reconnect_timer.start()
            return
        self._reconnect_tries = 0
        self._set_state("error", msg)

    def _attempt_reconnect(self) -> None:
        if self.quitting or self.state != "reconnecting":
            return
        saved_mic = self.cfg.get("input_device", "")
        self._refresh_devices(force=True)
        if saved_mic and self._reconnect_tries < 3 and not any(n == saved_mic for n, _d in self.sources):
            self._reconnect_tries += 1
            self._set_state("reconnecting", f"Waiting for saved microphone to return ({self._reconnect_tries}/3)…")
            self.reconnect_timer.start()
            return
        chosen = self._sel(self.in_combo, self.sources)
        if not chosen:
            if self._reconnect_tries < 3:
                self._reconnect_tries += 1
                self._set_state("reconnecting", f"Waiting for microphone to return ({self._reconnect_tries}/3)…")
                self.reconnect_timer.start()
            else:
                self._reconnect_tries = 0
                self._set_state("error", "Microphone stayed disconnected")
            return
        if saved_mic and chosen != saved_mic:
            desc = next((d for n, d in self.sources if n == chosen), chosen)
            self.toast.show_message(f"Saved microphone stayed offline — switched to {desc}", T.AMBER, 4200)
        self.state = "stopped"
        self.start(_reconnecting=True)

    def _reset_engine_state(self) -> None:
        self.last_sw_count = 0
        self._last_rep = 0
        self._awaiting_relearn_epoch = None
        self._calib_end_t = 0.0
        self._np_state = 0
        self._np_unavailable = False
        self._rvc_active_state = 0
        self._active_in_dev = ""
        self._active_mon_dev = ""
        self._last_meter = {}
        self._connected_apps = []
        self._render_connected_apps()
        self.apps_timer.stop()

    def _set_state(self, state: str, detail: str = "") -> None:
        self.state = state
        self.power.set_state("starting" if state == "stopping" else state)
        live = state == "live"
        titles = {
            "stopped": ("Ready", "Press the button to start", T.TEXT),
            "starting": ("Starting…", "Opening microphone and virtual mic", T.AMBER),
            "stopping": ("Stopping…", "Closing audio streams cleanly", T.AMBER),
            "reconnecting": ("Reconnecting…", "Waiting for audio device to return", T.AMBER),
            "live": ("Live", "Select the virtual mic in Discord, OBS, your browser…", T.GREEN),
            "error": ("Error", detail, T.RED),
        }
        t, d, col = titles[state]
        self.status_title.setText(t)
        self.status_title.setStyleSheet("" if state == "stopped" else f"color: {col};")
        self.status_detail.setText(detail or d)
        self.graph.set_live(live)
        self._sync_tray_state()
        self._sync_hud()
        if not live:
            self._reset_engine_state()
            if state in ("stopped", "error"):
                self._pending_wizard_calib = False
            if self._calib_dialog is not None:
                dlg = self._calib_dialog
                self._calib_dialog = None
                dlg.close()
            self.in_meter.reset()
            self.out_meter.reset()
            self.in_db.setText("–")
            self.out_db.setText("–")
            self.gate_lbl.setText("○  ready")
            self.gate_lbl.setStyleSheet(f"color: {T.MUTED};")
            self.telemetry_lbl.setText("")
            self.level_hint.setText("")
            self.power.set_level(0.0)
            self.res_bar.set_values(float(self.cfg.get("timbre_est", 0.0)), 0.0, 0.0)
            self.persona_tab.update_telemetry({}, False)
            self.coach_ws.feed_telemetry({}, False)
            if state not in ("starting", "stopping", "reconnecting"):
                self.lat_lbl.setText("")
            self._refresh_signal_chain_idle()
        else:
            self.persona_tab._engine_live = True
            self.coach_ws._engine_live = True
            self._refresh_hero_status()
            self._refresh_signal_chain_idle()
        self._sync_coach_context()
        if state == "error":
            self.toast.show_message(detail, T.RED, 6000)
        self._update_profile({})
        self._refresh_status_snapshot()

    # ================================================================== telemetry & spectrum
    def _on_spectrum(self, proc, pre_db: list[float], post_db: list[float]) -> None:
        if proc is not self.engine.proc and not self.demo:
            return
        if self.ws_stack.currentIndex() == 1:
            self.eq_canvas.set_spectrum(pre_db, post_db)

    def _on_meter(self, proc, m: dict) -> None:
        if proc is not self.engine.proc and not self.demo:
            return
        if self.state != "live":
            return
        g = m.get
        in_db, out_db, peak = g("in", -90), g("out", -90), g("peak", -90)
        in_pk = g("inpk", in_db + 3.0)
        gthr = g("gthr", -90)
        self.in_meter.set(in_db, in_pk, gthr if self.autogate.toggle.isChecked() or gthr > -89 else None)
        self.out_meter.set(out_db, peak)
        self.in_db.setText(f"{in_db:.0f} dB" if in_db > -89 else "–")
        self.out_db.setText(f"{out_db:.0f} dB" if out_db > -89 else "–")
        self.power.set_level((out_db + 50) / 40)

        lat = g("lat", 0.0)
        if math.isfinite(lat) and lat > 0:
            txt = f"≈ {lat:.0f} ms"
            if self.lat_lbl.text() != txt:
                self.lat_lbl.setText(txt)

        np_st = int(g("np", 0.0)) if math.isfinite(g("np", 0.0)) else 0
        if np_st == -1:
            self._np_unavailable = True
            if self._np_state != -1 and self.neural_toggle.toggle.isChecked():
                if time.monotonic() - self._np_warn_ts > 2.0:
                    self.toast.show_message("Neural Polish unavailable – using pure DSP", T.AMBER, 3500)
        elif np_st == 1:
            self._np_unavailable = False
        prev_np = self._np_state
        self._np_state = np_st

        rvc_st = int(g("rvc", 0.0)) if math.isfinite(g("rvc", 0.0)) else 0
        prev_rvc = self._rvc_active_state
        self._rvc_active_state = rvc_st
        if rvc_st != prev_rvc or np_st != prev_np:
            self._refresh_hero_status()
        self.persona_tab.update_telemetry(m, True)

        f0, st = g("f0", 0.0), g("st", 0.0)
        if rvc_st == 1:
            st_out = 0.0 if self.bypass_btn.isChecked() else self._rvc_effective_pitch_st(g("f0est", 0.0))
        else:
            st_out = 0.0 if self.bypass_btn.isChecked() else st + g("ct", 0.0)
        f_out = 0.0
        if math.isfinite(f0) and f0 > 0 and math.isfinite(st_out):
            try:
                cand_out = f0 * 2 ** max(-36.0, min(36.0, st_out / 12.0))
                if math.isfinite(cand_out):
                    f_out = cand_out
            except OverflowError:
                f_out = 0.0
        self.graph.add(f0 if math.isfinite(f0) else 0.0, f_out)
        m_copy = dict(m)
        m_copy["f0_out"] = f_out
        self._last_meter = m_copy
        self._refresh_status_snapshot()

        bk = int(g("bk", 1.0)) if math.isfinite(g("bk", 1.0)) else 1
        badge = "RVC v2" if rvc_st == 1 else ("TRUE-ENV CEP" if bk == 0 else "HNM-PSOLA")
        self.graph.set_backend_badge(badge)

        voiced = g("gate", 0) > 0.5
        gr_db = g("gr", 0.0)
        gr_str = f" · GR {gr_db:.1f} dB" if math.isfinite(gr_db) and gr_db < -0.3 else ""
        self.gate_lbl.setText("●  voice" if voiced else "○  silence")
        self.gate_lbl.setStyleSheet(f"color: {T.GREEN if voiced else T.MUTED};")
        self.telemetry_lbl.setText(f"noise {g('noise', -90):.0f} dB · lvl {g('lvl', 0):+.1f} dB{gr_str}")

        pready = g("pready", 0.0)
        sw_count = int(g("sw", 0.0)) if math.isfinite(g("sw", 0.0)) else self.last_sw_count
        vbins = int(g("vbins", 0.0)) if math.isfinite(g("vbins", 0.0)) else 0
        rep = int(g("rep", 0.0)) if math.isfinite(g("rep", 0.0)) else self._last_rep
        self._last_rep = rep
        if self._awaiting_relearn_epoch is not None and rep >= self._awaiting_relearn_epoch:
            self._awaiting_relearn_epoch = None
        awaiting_reset = self._awaiting_relearn_epoch is not None

        # Update Studio visualizers & Coach workspace & Calibration dialog & Mini-HUD
        f1, f2 = g("f1", 0.0), g("f2", 0.0)
        if self.ws_stack.currentIndex() == 1:
            if f1 > 0 and f2 > 0:
                self.studio_vowel.add(f1, f2)
            self.studio_weight.set_values(g("h12", 8.0), g("h1", 0.0))
        if self.ws_stack.currentIndex() == 3 or self.coach_ws._active:
            self.coach_ws.feed_telemetry(m, True)
        if self._calib_dialog is not None and not awaiting_reset:
            self._calib_dialog.feed_telemetry(m)
        self._sync_hud(f_out)

        conf = float(g("conf", 0.0)) if math.isfinite(g("conf", 0.0)) else 0.0
        if sw_count > self.last_sw_count and time.monotonic() - self.manual_relearn_t > 3:
            self.toast.show_message("New voice detected – adapting…", T.PINK_HI)
        self.last_sw_count = sw_count

        now = time.monotonic()
        if now - self.last_info_t > 0.25:
            self.last_info_t = now
            dnm_raw = g("dnm", g("dn_mode", self.denoise_mode_seg.value()))
            dn_mode = int(dnm_raw) if math.isfinite(dnm_raw) else self.denoise_mode_seg.value()
            dn_on = self.rows["denoise"].value() > 0.01
            self.signal_chain.update_state(
                True, self.echo.active,
                "GTCRN 27ms" if dn_mode == 1 else "Bark 5ms", dn_on,
                badge, f"{lat:.0f} ms", rvc_st != 1, voiced, np_st == 1,
                f"{len(self._connected_apps)} app(s)" if self._connected_apps else "live",
                bypassed=self.bypass_btn.isChecked(),
                muted=self._muted,
            )
            if peak > -1.0:
                self.level_hint.setText("Hitting limiter – lower Mic gain")
            elif in_db < -52 and voiced:
                self.level_hint.setText("Mic quiet – raise Mic gain")
            else:
                self.level_hint.setText("")
            self._update_profile({} if awaiting_reset else m)
            if not self.demo and not awaiting_reset and self._calib_dialog is None:
                changed = False
                tprog = float(g("tprog", 0.0)) if math.isfinite(g("tprog", 0.0)) else 0.0
                f0e, tim, h12 = float(g("f0est", 0.0)), float(g("timbre", 0.0)), float(g("h12", 0.0))
                if pready > 0.5 and conf >= 0.50 and math.isfinite(f0e) and abs(f0e - float(self.cfg["f0_est"])) > 1.5:
                    self.cfg["f0_est"] = round(f0e, 1)
                    changed = True
                if tprog >= 0.65 and math.isfinite(tim) and abs(tim - float(self.cfg["timbre_est"])) > 4.0:
                    self.cfg["timbre_est"] = round(tim, 0)
                    changed = True
                prev_h12 = self.cfg.get("h12_est")
                if tprog >= 0.65 and math.isfinite(h12) and (prev_h12 is None or abs(h12 - float(prev_h12)) > 0.5):
                    self.cfg["h12_est"] = round(h12, 1)
                    changed = True
                if conf >= 0.65 and abs(conf - float(self.cfg.get("profile_conf", 0.0))) > 0.05:
                    self.cfg["profile_conf"] = round(conf, 2)
                    changed = True
                if changed:
                    self._schedule_save()

    def _update_profile(self, m: dict) -> None:
        live = self.state == "live"
        vbins = 0
        if m:
            f0e, pprog, tim, tprog = m.get("f0est", 0), m.get("pprog", 0), m.get("timbre", 0), m.get("tprog", 0)
            vb_raw = m.get("vbins", 0)
            vbins = int(vb_raw) if math.isfinite(vb_raw) else 0
        else:
            f0e, pprog = float(self.cfg["f0_est"]), 1.0 if self.cfg["f0_est"] else 0.0
            tim = float(self.cfg["timbre_est"])
            tprog = (float(self.cfg.get("profile_conf", 0.0)) or 0.6) if tim > 0 else 0.0
        mode = self.mode.value()
        adapt = self.adapt.toggle.isChecked()
        rvc_auto = self.persona_tab.enable_row.toggle.isChecked() and self.persona_tab.auto_pitch.toggle.isChecked()
        self.p_val.setText(f"{f0e:.0f} Hz" if f0e > 0 else "–")
        self.t_val.setText(f"{tim:.0f} Hz" if tim > 0 else "–")
        if f0e > 0:
            pw = pitch_word(f0e)
            if live and not rvc_auto and mode == C.PITCH_FIXED:
                self.p_word.setText(f"{pw} · paused (fixed shift)")
            elif live and not rvc_auto and mode == C.PITCH_OFF:
                self.p_word.setText(f"{pw} · paused (singing mode)")
            else:
                self.p_word.setText(pw)
        elif not live:
            self.p_word.setText("not learned yet")
        elif not rvc_auto and mode == C.PITCH_FIXED:
            self.p_word.setText("paused (fixed shift)")
        elif not rvc_auto and mode == C.PITCH_OFF:
            self.p_word.setText("paused (singing mode)")
        else:
            self.p_word.setText(f"learning… {pprog:.0%}")
        if tim > 0:
            tw = timbre_word(tim)
            if live and not adapt:
                self.t_word.setText(f"{tw} · paused (adapt off)")
            elif live and adapt and vbins > 0:
                self.t_word.setText(f"{tw} · {vbins}/4 vowels")
            else:
                self.t_word.setText(tw)
        elif not live:
            self.t_word.setText("not learned yet")
        elif not adapt:
            self.t_word.setText("paused (adapt off)")
        else:
            self.t_word.setText(f"learning… {vbins}/4 vowels")
        self.p_bar.set(pprog)
        self.t_bar.set(tprog)
        if m and live:
            self.res_bar.set_values(tim, m.get("f1", 0.0), m.get("f2", 0.0))
        else:
            self.res_bar.set_values(tim, 0.0, 0.0)
        if m and live:
            if self._rvc_active_state == 1:
                st_rvc = self._rvc_effective_pitch_st(f0e)
                self.a_val.setText(f"{st_rvc:+.1f} st")
                self.applied_lbl.setText("RVC v2 Persona active")
                return
            st, fr = m.get("st", 0), m.get("formant", 1)
            if mode == C.PITCH_OFF:
                self.a_val.setText("0.0 st")
                self.applied_lbl.setText(f"timbre {fr:.2f}× (key kept)")
            else:
                self.a_val.setText(f"{st:+.1f} st")
                self.applied_lbl.setText(f"pitch shift  ·  timbre {fr:.2f}×")
        elif live:
            self.a_val.setText("–")
            self.applied_lbl.setText("paused" if (mode != C.PITCH_AUTO and not adapt) else "relearning…")
        else:
            self.a_val.setText("–")
            self.applied_lbl.setText("remembered between sessions")

    # ================================================================== Test Lab: Recording, Playback, Audition Loop & Files
    def _is_playing(self) -> bool:
        if C.IS_WIN:
            return self._win_playing
        return self.play_proc is not None and self.play_proc.poll() is None

    def _reset_play_buttons(self) -> None:
        self.win_play_end_timer.stop()
        self._play_progress_timer.stop()
        was_dry = bool(self._playing_dry) if self._playing_dry is not None else False
        self._win_playing = False
        self._playing_dry = None
        self.play_btn.setText("▶  Play changed")
        self.play_dry_btn.setText("▶  Play original")
        self.test_ws.waveform.set_playhead(0.0, playing_original=was_dry)

    def _tick_playhead(self) -> None:
        if not self._is_playing() or self._play_dur_s <= 0.0:
            self._play_progress_timer.stop()
            return
        frac = min(1.0, (time.monotonic() - self._play_start_t) / self._play_dur_s)
        self.test_ws.waveform.set_playhead(frac, playing_original=bool(self._playing_dry))

    def _cleanup_seek_tmp(self) -> None:
        p, self._seek_tmp_wav = self._seek_tmp_wav, None
        if p is not None:
            try:
                p.unlink(missing_ok=True)
            except OSError:
                if p not in self._pending_unlinks:
                    self._pending_unlinks.append(p)
                QTimer.singleShot(400, lambda pp=p: self._unlink_with_retry(pp, 2))

    def _stop_playback(self) -> None:
        self.win_play_timer.stop()
        self.win_play_end_timer.stop()
        if self.play_proc and self.play_proc.poll() is None:
            self.play_proc.terminate()
            try:
                self.play_proc.wait(timeout=1)
            except subprocess.TimeoutExpired:
                self.play_proc.kill()
                try:
                    self.play_proc.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    pass
        self.play_proc = None
        self._reset_play_buttons()
        if C.IS_WIN:
            try:
                import winsound
                winsound.PlaySound(None, 0)
            except Exception:
                pass
        self._cleanup_seek_tmp()

    def _unlink_with_retry(self, path, retries: int = 1) -> None:
        if not path or path not in self._pending_unlinks:
            return
        try:
            if path.exists():
                path.unlink()
            if path in self._pending_unlinks:
                self._pending_unlinks.remove(path)
        except OSError:
            if retries > 0:
                QTimer.singleShot(400, lambda p=path, r=retries - 1: self._unlink_with_retry(p, r))

    def _flush_pending_unlinks(self) -> None:
        for path in list(self._pending_unlinks):
            try:
                if path.exists():
                    path.unlink()
                self._pending_unlinks.remove(path)
            except OSError:
                pass

    def _cancel_recording(self) -> None:
        self.win_play_timer.stop()
        if not self.rec_win_active and not self.rec_timer.isActive():
            return
        self.rec_timer.stop()
        was_win_rec = self.rec_win_active
        cancelled_path = (self._active_rec_path or self.last_recording) if self.rec_win_active else None
        cancelled_dry = (self._active_rec_dry_path or self.last_dry_recording) if self.rec_win_active else None
        if self.rec_win_active:
            self.engine.send_line("record_stop")
            self.rec_win_active = False
        self._active_rec_path = None
        self._active_rec_dry_path = None
        if was_win_rec and cancelled_path is not None:
            for cp in (cancelled_path, cancelled_dry):
                if cp is not None:
                    if cp not in self._pending_unlinks:
                        self._pending_unlinks.append(cp)
                    QTimer.singleShot(300, lambda p=cp: self._unlink_with_retry(p, 1))
        if cancelled_path is not None and self.last_recording == cancelled_path:
            self.last_recording = self._prev_recording
            self._prev_recording = None
        if cancelled_dry is not None and self.last_dry_recording == cancelled_dry:
            self.last_dry_recording = self._prev_dry_recording
            self._prev_dry_recording = None
        secs = int(self.cfg.get("record_seconds", C.RECORD_SECONDS))
        self.test_ws.dur_spin.setEnabled(True)
        self.test_ws.waveform.set_interactive(True)
        self.rec_btn.setText(f"Record {secs} s")
        self.rec_btn.setObjectName("Primary")
        self.rec_btn.style().unpolish(self.rec_btn)
        self.rec_btn.style().polish(self.rec_btn)
        self.rec_lbl.setText(f"Recordings are saved in {C.RECORD_DIR}")

    def record_sample(self) -> None:
        self._stop_playback()
        if self.rec_win_active:
            self.rec_left = 0
            self._rec_tick()
            return
        if self._file_worker and self._file_worker.isRunning():
            self.toast.show_message("Wait for audio processing to finish", T.AMBER)
            return
        if self.demo:
            self.toast.show_message("Recording is disabled in demo mode", T.AMBER)
            return
        if self.state != "live":
            self.toast.show_message("Start the voice changer first", T.AMBER)
            return
        try:
            C.RECORD_DIR.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            self.toast.show_message(f"Could not create recording folder: {exc}", T.RED)
            return
        stamp = datetime.now().strftime("%Y%m%d-%H%M%S-%f")[:-3]
        path = C.RECORD_DIR / f"sample-{stamp}.wav"
        dry_path = C.RECORD_DIR / f"sample-{stamp}-original.wav"
        self.engine.send_line(f"record_pair {path}|{dry_path}")
        self.rec_win_active = True
        self._active_rec_path = path
        self._active_rec_dry_path = dry_path
        self._prev_recording = self.last_recording
        self._prev_dry_recording = self.last_dry_recording
        self.rec_left = int(self.cfg.get("record_seconds", C.RECORD_SECONDS))
        self.test_ws.dur_spin.setEnabled(False)
        self.test_ws.waveform.set_interactive(False)
        self.rec_btn.setObjectName("Danger")
        self.rec_btn.style().unpolish(self.rec_btn)
        self.rec_btn.style().polish(self.rec_btn)
        self._rec_tick()
        self.rec_timer.start()

    def _rec_tick(self) -> None:
        if not self.rec_win_active:
            self.rec_timer.stop()
            return
        if self.rec_left > 0:
            self.rec_btn.setText(f"⏹  Stop ({self.rec_left}s)")
            self.rec_lbl.setText("Talk now! (capturing Original + Changed simultaneously — click Stop to finish early)")
            self.rec_left -= 1
            return
        self.rec_timer.stop()
        self.engine.send_line("record_stop")
        self.rec_win_active = False
        if self._active_rec_path is not None:
            self.last_recording = self._active_rec_path
            self.last_dry_recording = self._active_rec_dry_path
        self._active_rec_path = None
        self._active_rec_dry_path = None
        self._prev_recording = None
        self._prev_dry_recording = None
        secs = int(self.cfg.get("record_seconds", C.RECORD_SECONDS))
        self.test_ws.dur_spin.setEnabled(True)
        self.test_ws.waveform.set_interactive(True)
        self.rec_btn.setText(f"Record {secs} s")
        self.rec_btn.setObjectName("Primary")
        self.rec_btn.style().unpolish(self.rec_btn)
        self.rec_btn.style().polish(self.rec_btn)
        self.rec_lbl.setText(f"Finalizing {self.last_recording.name if self.last_recording else 'take'}…")
        self._rec_finalize_tries = 15
        self.win_play_timer.start()

    def _poll_rec_finalized(self) -> None:
        if self.quitting:
            return
        target = self.last_recording
        ready = False
        if target and target.exists():
            try:
                with wave.open(str(target), "rb") as wf:
                    ready = wf.getnframes() > 0
            except Exception:
                ready = False
        if not ready and self._rec_finalize_tries > 1:
            self._rec_finalize_tries -= 1
            self.win_play_timer.start()
            return
        self._rec_finalize_tries = 0
        self.play_sample(auto_play=True)

    def _on_delete_take(self, wet_s: str, dry_s: str) -> None:
        if self.rec_win_active:
            self.toast.show_message("Wait for the recording to finish before deleting", T.AMBER)
            return
        if self._file_worker and self._file_worker.isRunning():
            self.toast.show_message("Wait for audio processing to finish before deleting", T.AMBER)
            return
        self._stop_playback()
        wet_p = Path(wet_s) if wet_s else None
        dry_p = Path(dry_s) if dry_s else None
        deleted_any = False
        owned_dry: Path | None = None
        if wet_p and wet_p.exists():
            try:
                wet_p.unlink()
                deleted_any = True
            except OSError as exc:
                self.toast.show_message(f"Could not delete {wet_p.name}: {exc}", T.RED, 3500)
                return
            # Only delete dry pair if it is owned exclusively by this take (not shared by an audition take!)
            owned_dry = wet_p.with_name(wet_p.stem + "-original.wav")
            if dry_p and dry_p == owned_dry and dry_p.exists():
                try:
                    dry_p.unlink()
                except OSError:
                    pass
        if owned_dry and self.last_dry_recording == owned_dry and not owned_dry.exists():
            self.last_dry_recording = None
        if wet_p and self.last_recording == wet_p:
            self.last_recording = None
            if dry_p and self.last_dry_recording == dry_p and not dry_p.exists():
                self.last_dry_recording = None
            self.test_ws.waveform.set_waveforms([], [], 0.0)
        self.test_ws.refresh_takes()
        if deleted_any and wet_p:
            self.rec_lbl.setText(f"Deleted {wet_p.name}")
            self.toast.show_message(f"Deleted {wet_p.name}", T.TEXT, 1800)

    def _on_take_selected(self, wet_s: str, dry_s: str) -> None:
        if self.rec_win_active:
            return
        self._stop_playback()
        self.last_recording = Path(wet_s) if wet_s else None
        self.last_dry_recording = Path(dry_s) if dry_s else None
        self.test_ws.load_waveforms(self.last_recording, self.last_dry_recording)
        if self.last_recording:
            self.rec_lbl.setText(f"Selected take: {self.last_recording.name}")

    def _on_waveform_seek(self, frac: float) -> None:
        if self.rec_win_active or self.demo:
            return
        dry = bool(self._playing_dry) if self._playing_dry is not None else bool(self.test_ws.waveform.playing_original)
        target = self.last_dry_recording if dry else self.last_recording
        if not target or not target.exists():
            return
        self.play_sample(auto_play=False, dry=dry, start_frac=max(0.0, min(0.98, float(frac))), seek=True)

    def _slice_wav_from(self, src: Path, start_frac: float) -> Path | None:
        try:
            with wave.open(str(src), "rb") as wf:
                nf = wf.getnframes()
                start_f = int(nf * start_frac)
                if start_f <= 0 or start_f >= nf - 256:
                    return None
                params = wf.getparams()
                wf.setpos(start_f)
                body = wf.readframes(nf - start_f)
            self._cleanup_seek_tmp()
            self._seek_seq += 1
            tmp = Path(tempfile.gettempdir()) / f"n3k0-seek-{os.getpid()}-{self._seek_seq}.wav"
            with wave.open(str(tmp), "wb") as out_wf:
                out_wf.setparams(params)
                out_wf.writeframes(body)
            self._seek_tmp_wav = tmp
            return tmp
        except Exception:
            return None

    @staticmethod
    def _wav_duration_ms(path: Path) -> int:
        try:
            with wave.open(str(path), "rb") as wf:
                sr, nf = wf.getframerate(), wf.getnframes()
                if sr > 0 and nf > 0:
                    return max(500, min(600_000, int(1000.0 * nf / sr) + 350))
        except Exception:
            pass
        return 10_000

    def play_sample(self, auto_play: bool = False, dry: bool = False, start_frac: float = 0.0, seek: bool = False) -> bool:
        if not auto_play and self.rec_win_active:
            self.toast.show_message("Wait for the recording to finish", T.AMBER)
            return False
        if not auto_play and not seek and start_frac <= 0.0 and self._is_playing() and self._playing_dry == dry:
            self._stop_playback()
            return False
        self._stop_playback()
        target = self.last_dry_recording if dry else self.last_recording
        if not target or not target.exists():
            if auto_play:
                self.rec_lbl.setText("Recording failed – no audio was saved")
                self.toast.show_message("Recording failed – no audio was saved", T.RED, 3500)
                return False
            if dry and self.last_recording and self.last_recording.exists():
                paired = self.test_ws.find_paired_dry(self.last_recording)
                if paired is not None:
                    self.last_dry_recording = paired
                    target = paired
                else:
                    self.toast.show_message("The selected take does not have a paired original recording", T.AMBER, 2800)
                    return False
            if not target or not target.exists():
                pat = "*-original.wav" if dry else "*.wav"
                dated: list[tuple[float, Path]] = []
                for p in (C.RECORD_DIR.glob(pat) if C.RECORD_DIR.exists() else []):
                    if p in self._pending_unlinks or (not dry and p.name.endswith("-original.wav")):
                        continue
                    try:
                        dated.append((p.stat().st_mtime, p))
                    except OSError:
                        continue
                dated.sort(key=lambda item: item[0])
                files = [p for _mt, p in dated]
                if not files:
                    self.toast.show_message(
                        "No original recording yet – record a sample first" if dry else "Nothing recorded yet", T.AMBER
                    )
                    return False
                target = files[-1]
                if dry:
                    self.last_dry_recording = target
                else:
                    self.last_recording = target
                    self.last_dry_recording = self.test_ws.find_paired_dry(target)
        wf = self.test_ws.waveform
        if auto_play and self.last_recording and self.last_recording.exists():
            self.test_ws.load_waveforms(self.last_recording, self.last_dry_recording)
            self.test_ws.refresh_takes()
        elif (dry and not wf.dry_peaks) or (not dry and not wf.wet_peaks):
            self.test_ws.load_waveforms(self.last_recording, self.last_dry_recording)
        dur_ms = self._wav_duration_ms(target)
        self._play_dur_s = max(0.2, (dur_ms - 350) / 1000.0)
        play_target = target
        rem_ms = dur_ms
        if start_frac > 0.01:
            sliced = self._slice_wav_from(target, start_frac)
            if sliced is not None:
                play_target = sliced
                rem_ms = max(400, int(self._play_dur_s * (1.0 - start_frac) * 1000.0) + 350)
            else:
                start_frac = 0.0
        if C.IS_WIN:
            try:
                import winsound
                winsound.PlaySound(str(play_target), winsound.SND_FILENAME | winsound.SND_ASYNC | winsound.SND_NODEFAULT)
                self._win_playing = True
                self._playing_dry = dry
                self._play_start_t = time.monotonic() - start_frac * self._play_dur_s
                self.test_ws.waveform.set_playhead(start_frac, playing_original=dry)
                self._play_progress_timer.start()
                (self.play_dry_btn if dry else self.play_btn).setText("⏹  Stop")
                self.win_play_end_timer.start(rem_ms)
                if auto_play and self.last_recording and self.last_recording.exists():
                    self.rec_lbl.setText(f"Saved {self.last_recording.name} (+ original) – playing back changed voice")
                return True
            except Exception as exc:
                self._cleanup_seek_tmp()
                self.toast.show_message(f"Playback failed: {exc}", T.RED)
                return False
        args = ["pw-play"]
        mon = self._sel(self.mon_combo, self.sinks)
        if mon:
            args += ["--target", mon]
        try:
            proc = subprocess.Popen(args + [str(play_target)], stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL, preexec_fn=audio.set_pdeathsig)
            self.play_proc = proc
            self._playing_dry = dry
            self._play_start_t = time.monotonic() - start_frac * self._play_dur_s
            self.test_ws.waveform.set_playhead(start_frac, playing_original=dry)
            self._play_progress_timer.start()
            (self.play_dry_btn if dry else self.play_btn).setText("⏹  Stop")
            if auto_play and self.last_recording and self.last_recording.exists():
                self.rec_lbl.setText(f"Saved {self.last_recording.name} (+ original) – playing back changed voice")
            QTimer.singleShot(250, lambda p=proc: self._poll_play_proc(p))
            return True
        except FileNotFoundError:
            self._cleanup_seek_tmp()
            self.toast.show_message("pw-play is not installed", T.RED)
            return False
        except OSError as exc:
            self._cleanup_seek_tmp()
            self.toast.show_message(f"Could not start playback: {exc}", T.RED)
            return False

    def _on_win_play_ended(self) -> None:
        self._reset_play_buttons()
        self._cleanup_seek_tmp()

    def _poll_play_proc(self, proc: subprocess.Popen) -> None:
        if proc is not self.play_proc or self.quitting:
            return
        if proc.poll() is not None:
            self.play_proc = None
            self._reset_play_buttons()
            self._cleanup_seek_tmp()
        else:
            QTimer.singleShot(250, lambda p=proc: self._poll_play_proc(p))

    def audition_reprocess_dry_take(self) -> None:
        """Audition Loop: re-run the latest recorded DRY take through current settings and play it back!"""
        if self.demo:
            self.toast.show_message("Audition Loop is disabled in demo mode", T.AMBER)
            return
        dry = self.last_dry_recording
        if not dry or not dry.exists():
            dated: list[tuple[float, Path]] = []
            for p in (C.RECORD_DIR.glob("*-original.wav") if C.RECORD_DIR.exists() else []):
                if p in self._pending_unlinks:
                    continue
                try:
                    dated.append((p.stat().st_mtime, p))
                except OSError:
                    continue
            dated.sort(key=lambda item: item[0])
            if not dated:
                self.toast.show_message("Record a sample first to use Re-Audition Dry Take!", T.AMBER, 3200)
                return
            dry = dated[-1][1]
            self.last_dry_recording = dry
        self._run_offline_file(dry, label_prefix="audition")

    def process_audio_file(self) -> None:
        if self.demo:
            self.toast.show_message("Offline file processing is disabled in demo mode", T.AMBER)
            return
        src_str, _ = QFileDialog.getOpenFileName(
            self, "Select Audio File to Test", str(Path.home()),
            "Audio Files (*.wav *.mp3 *.flac *.ogg *.m4a);;All Files (*)",
        )
        if src_str:
            self._run_offline_file(Path(src_str), label_prefix="test")

    def _run_offline_file(self, src: Path, label_prefix: str = "test") -> None:
        if self.demo:
            self.toast.show_message("Offline file processing is disabled in demo mode", T.AMBER)
            return
        if self.rec_win_active:
            self.toast.show_message("Wait for the recording to finish", T.AMBER)
            return
        if self._file_worker and self._file_worker.isRunning():
            self.toast.show_message("Already processing an audio file…", T.AMBER)
            return
        if not C.ENGINE_BIN.exists():
            self.toast.show_message("Audio engine binary is missing", T.RED)
            return
        try:
            C.RECORD_DIR.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            self.toast.show_message(f"Could not create output folder: {exc}", T.RED)
            return
        base_stem = src.stem
        if label_prefix == "audition":
            if base_stem.endswith("-original"):
                base_stem = base_stem[:-9]
            for pfx in ("audition-", "test-"):
                if base_stem.startswith(pfx):
                    base_stem = base_stem[len(pfx):]
        safe_stem = "".join(ch if ch.isalnum() or ch in "._-" else "_" for ch in base_stem)[:48] or "audio"
        stamp = datetime.now().strftime("%H%M%S-%f")[:-3]
        out_wav = C.RECORD_DIR / f"{label_prefix}-{safe_stem}-{stamp}.wav"
        reuse_orig = (label_prefix == "audition" and src.suffix.lower() == ".wav" and src.exists())
        orig_wav = src if reuse_orig else (C.RECORD_DIR / f"{label_prefix}-{safe_stem}-{stamp}-original.wav")
        params = self.engine_params()
        params["bypass"] = 0.0
        params["mute"] = 0.0
        rvc_armed = self.persona_tab.enable_row.toggle.isChecked()
        rvc_paths = self.persona_tab.active_paths_tuple5() if rvc_armed else ("", "", "", "", "")
        low_lat = self.lowlat.toggle.isChecked()
        f0_init = float(self.cfg["f0_est"])
        timbre_init = float(self.cfg["timbre_est"])
        conf_init = float(self.cfg.get("profile_conf", 0.0))
        h12_init = self.cfg.get("h12_est")

        self.test_file_btn.setEnabled(False)
        self.rec_btn.setEnabled(False)
        self.test_ws.audition_btn.setEnabled(False)
        self.rec_lbl.setText(f"Processing {src.name} with current settings…")

        def _run_cancellable(cmd: list[str], capture_err: bool = True, is_engine: bool = False) -> tuple[int, str]:
            with self._file_proc_lock:
                if self.quitting:
                    raise InterruptedError("cancelled")
                proc = subprocess.Popen(
                    cmd, stdout=subprocess.DEVNULL,
                    stderr=subprocess.PIPE if capture_err else subprocess.DEVNULL,
                    **audio._popen_kwargs(is_engine=is_engine),
                )
                audio._attach_win_job(proc)
                self._file_proc = proc
            try:
                _out, err = proc.communicate()
                return proc.returncode, (err.decode("utf-8", errors="replace") if err else "")
            finally:
                with self._file_proc_lock:
                    if self._file_proc is proc:
                        self._file_proc = None

        def run_job():
            with tempfile.TemporaryDirectory() as td:
                fi, fo = Path(td) / "in.f32", Path(td) / "out.f32"
                tmp_orig, tmp_out = Path(td) / "orig.wav", Path(td) / "out.wav"
                decoded = False
                try:
                    rc, err_txt = _run_cancellable(
                        ["ffmpeg", "-y", "-v", "error", "-i", str(src), "-ac", "1", "-ar", "48000", "-f", "f32le", str(fi)]
                    )
                    if rc != 0:
                        raise RuntimeError(f"ffmpeg decode failed: {err_txt.strip()}")
                    decoded = True
                except FileNotFoundError:
                    if src.suffix.lower() != ".wav":
                        raise RuntimeError("Install ffmpeg (or choose a 16/24-bit PCM or 32-bit float WAV file)")
                if not decoded:
                    mono = _decode_wav_stdlib(src)
                    fi.write_bytes(struct.pack(f"<{len(mono)}f", *mono))
                raw_in = fi.read_bytes()
                n_in = len(raw_in) // 4
                if n_in == 0:
                    raise RuntimeError("Input audio file contains no samples")
                in_floats = struct.unpack(f"<{n_in}f", raw_in[:n_in * 4])
                orig_pcm = struct.pack(
                    f"<{n_in}h",
                    *(max(-32768, min(32767, int(round((x if math.isfinite(x) else 0.0) * 32767.0)))) for x in in_floats),
                )
                with wave.open(str(tmp_orig), "wb") as wf:
                    wf.setnchannels(1)
                    wf.setsampwidth(2)
                    wf.setframerate(48000)
                    wf.writeframes(orig_pcm)
                with open(fi, "ab") as fp:
                    fp.write(b"\x00" * (4 * 28800))
                cmd = [
                    str(C.ENGINE_BIN), "--offline", str(fi), str(fo),
                    "--low-latency", "1" if low_lat else "0",
                    "--f0-init", f"{f0_init:.2f}", "--timbre-init", f"{timbre_init:.1f}",
                    "--conf-init", f"{conf_init:.2f}",
                ]
                if h12_init is not None and not isinstance(h12_init, bool) and math.isfinite(float(h12_init)):
                    cmd += ["--h12-init", f"{float(h12_init):.1f}"]
                v_p, c_p, f_p, i_p, v2_p = rvc_paths
                if v_p and c_p:
                    cmd += ["--rvc-voice", v_p, "--rvc-vec", c_p]
                    if f_p:
                        cmd += ["--rvc-fcpe", f_p]
                    if i_p:
                        cmd += ["--rvc-index", i_p]
                    if v2_p:
                        cmd += ["--rvc-voice2", v2_p]
                for k, v in params.items():
                    cmd += ["--set", f"{k}={v:.6f}"]
                rc, err_txt = _run_cancellable(cmd, is_engine=True)
                if rc != 0:
                    raise RuntimeError(err_txt.strip() or f"engine exited with {rc}")
                ready_kv: dict[str, str] = {}
                done_kv: dict[str, str] = {}
                for line in err_txt.splitlines():
                    ls = line.strip()
                    if ls.startswith("READY "):
                        ready_kv = dict(tok.split("=", 1) for tok in ls.split()[1:] if "=" in tok)
                    elif ls.startswith("DONE "):
                        done_kv = dict(tok.split("=", 1) for tok in ls.split()[1:] if "=" in tok)
                lat = 0
                for cand in (done_kv.get("final_latency"), ready_kv.get("latency_samples")):
                    if cand is not None:
                        try:
                            lat = max(0, int(cand))
                            break
                        except ValueError:
                            pass
                used_backend = done_kv.get("backend", "")
                raw_out = fo.read_bytes()
                total_out = len(raw_out) // 4
                floats = struct.unpack(f"<{total_out}f", raw_out[:total_out * 4])
                sliced = floats[lat:lat + n_in]
                pcm = struct.pack(
                    f"<{len(sliced)}h",
                    *(max(-32768, min(32767, int(round((x if math.isfinite(x) else 0.0) * 32767.0)))) for x in sliced),
                )
                with wave.open(str(tmp_out), "wb") as wf:
                    wf.setnchannels(1)
                    wf.setsampwidth(2)
                    wf.setframerate(48000)
                    wf.writeframes(pcm)
                if not reuse_orig:
                    shutil.copy2(tmp_orig, orig_wav)
                shutil.copy2(tmp_out, out_wav)
            return out_wav, orig_wav, used_backend

        w = audio.AsyncWorker(run_job, self)
        self._file_worker = w
        self._track_worker(w)

        def on_done(res, exc):
            if self._file_worker is w:
                self._file_worker = None
            if self.quitting:
                return
            self.test_file_btn.setEnabled(True)
            self.rec_btn.setEnabled(True)
            self.test_ws.audition_btn.setEnabled(True)
            if exc is not None or not res:
                self.rec_lbl.setText(f"Processing failed: {exc}")
                self.toast.show_message(f"Processing failed: {exc}", T.RED, 5000)
                return
            if self.rec_win_active:
                return
            path_out, path_orig, used_backend = res
            self.last_recording = path_out
            self.last_dry_recording = path_orig
            self.rec_lbl.setText(f"Processed {path_out.name} (+ original)")
            if rvc_armed and used_backend and used_backend != "rvc":
                self.toast.show_message(
                    "Persona model failed to initialize offline — processed with Pure DSP fallback", T.AMBER, 4200
                )
            self.play_sample(auto_play=True, dry=False)

        w.done.connect(on_done)
        w.start()

    def open_folder(self) -> None:
        try:
            C.RECORD_DIR.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            self.toast.show_message(f"Could not create recording folder: {exc}", T.RED)
            return
        if C.IS_WIN:
            try:
                os.startfile(str(C.RECORD_DIR))
            except OSError as exc:
                self.toast.show_message(f"Could not open folder: {exc}", T.RED)
            return
        try:
            subprocess.Popen(["xdg-open", str(C.RECORD_DIR)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except FileNotFoundError:
            self.toast.show_message("xdg-open is not installed", T.RED)
        except OSError as exc:
            self.toast.show_message(f"Could not open folder: {exc}", T.RED)

    # ================================================================== demo mode (hermetic screenshots)
    def _start_demo(self) -> None:
        self.state = "stopped"
        self._set_state("live")
        self.lat_lbl.setText("≈ 85 ms")
        self._connected_apps = ["Discord", "OBS Studio"]
        self._render_connected_apps()
        self.demo_t0 = time.monotonic()
        self.demo_timer = QTimer(self, interval=45)
        self.demo_timer.timeout.connect(self._demo_tick)
        self.demo_timer.start()
        self._reset_demo_history()
        # Seed synthetic waveforms in Test Lab for attractive demo screenshots
        self.test_ws.waveform.set_waveforms(
            [abs(math.sin(i * 0.24) * math.cos(i * 0.07)) * 0.85 + 0.08 for i in range(110)],
            [abs(math.sin(i * 0.24 + 0.3) * math.cos(i * 0.07)) * 0.72 + 0.06 for i in range(110)],
            8.0,
        )

    def _reset_demo_history(self) -> None:
        self.graph.points.clear()
        self.coach_ws.pitch_graph.points.clear()
        self.studio_vowel.clear()
        self.coach_ws.vowel_space.clear()
        now = time.monotonic()
        masc = self.voice_mode_seg.value() == C.MODE_MASC
        st = -9.0 if masc else 7.6
        for i in range(220):
            t = now - 10 + i * 10 / 220
            f_in = self._demo_f0(t - now + 30, masc)
            f_out = f_in * 2 ** (st / 12) if f_in else 0.0
            self.graph.points.append((t, f_in, f_out))
            self.coach_ws.pitch_graph.points.append((t, f_in, f_in))
        # Seed 2D vowel cloud trail
        demo_vowels = [(340, 2450), (520, 1980), (740, 1340), (420, 1080), (580, 1860)]
        for f1, f2 in demo_vowels:
            self.studio_vowel.add(f1, f2)
            self.coach_ws.vowel_space.add(f1, f2)

    @staticmethod
    def _demo_f0(t: float, masc: bool = False) -> float:
        phrase = t % 2.6
        if phrase > 1.9 or (0.8 < phrase < 0.92):
            return 0.0
        base = 206.0 if masc else 112.0
        return base * (1 + 0.10 * math.sin(t * 5.1) + 0.05 * math.sin(t * 13.7)) * (1.06 - 0.05 * phrase)

    def _demo_tick(self) -> None:
        t = time.monotonic() - self.demo_t0 + 30
        masc = self.voice_mode_seg.value() == C.MODE_MASC
        f0 = self._demo_f0(t, masc)
        voiced = f0 > 0
        f1 = (490 if masc else 590) + 70 * math.sin(t * 2.3)
        f2 = (1460 if masc else 1880) + 220 * math.cos(t * 1.7)
        self._on_meter(None, {
            "in": -24 + random.uniform(-3, 3) if voiced else -63,
            "inpk": -14 + random.uniform(-2, 2) if voiced else -60,
            "out": -19 + random.uniform(-3, 2) if voiced else -95,
            "peak": -6.5 + random.uniform(-2, 1) if voiced else -90,
            "gate": 1.0 if voiced else 0.0,
            "f0": f0, "f0est": 206.3 if masc else 112.4,
            "st": -9.0 if masc else 8.0, "pready": 1, "pprog": 1,
            "formant": 0.81 if masc else 1.19, "timbre": 1413 if masc else 1239, "tprog": 1,
            "gthr": -51, "noise": -63, "lvl": 3.2 if masc else 4.5, "ct": -0.3 if masc else 0.4,
            "h1": -1.2 if masc else 1.5, "gr": -1.8 if voiced else 0.0,
            "lat": 37 if self.mode.value() == C.PITCH_OFF else 85,
            "bk": 0 if self.mode.value() == C.PITCH_OFF else 1,
            "vbins": 4, "sw": 0, "h12": 10.4 if not masc else 4.2, "conf": 1.0,
            "np": 1 if self.neural_toggle.toggle.isChecked() else 0,
            "f1": f1, "f2": f2, "dn": 0.0, "dnm": self.denoise_mode_seg.value(), "dn_mode": self.denoise_mode_seg.value(),
            "rvc": 0, "rvc_ms": 0.0, "rvc_ep": 0, "rvc_sr": 0,
        })
        if self.ws_stack.currentIndex() == 1:
            pre = [-26 - 0.9 * b + 7.0 * math.sin(b * 0.45 + t * 3.0) + (-12 if not voiced else 0) for b in range(32)]
            post = [pre[b] + (3.5 if b > 10 else -2.5) for b in range(32)]
            self.eq_canvas.set_spectrum(pre, post)

    # ================================================================== shutdown
    def closeEvent(self, e: QCloseEvent) -> None:
        if not self.quitting and self.tray and self.tray.isVisible() and self.close_tray.toggle.isChecked():
            e.ignore()
            self.hide()
            self.tray.showMessage(C.APP_NAME, "Still running in the tray.", self.app_icon, 2500)
            return
        self.shutdown()
        e.accept()
        QApplication.quit()

    def quit_app(self) -> None:
        self.quitting = True
        self.close()

    def shutdown(self) -> None:
        if getattr(self, "_shut", False):
            return
        self._shut = True
        self.quitting = True
        self._desired_state = None
        for tm in (self.autostart_timer, self.win_play_timer, self.win_play_end_timer,
                   self._play_progress_timer, self.save_timer, self.apps_timer, self.reconnect_timer):
            tm.stop()
        if hasattr(self, "demo_timer"):
            self.demo_timer.stop()
        if hasattr(self, "coach_ws"):
            self.coach_ws.stop_if_active()
        if self._hud is not None:
            self._hud.close()
        if self._ipc is not None:
            self._ipc.stop()
        if self._api is not None:
            self._api.stop()
        if self._osc is not None:
            self._osc.stop()
        self._set_global_hotkeys(False)
        self.persona_tab.shutdown()
        with self._update_resp_lock:
            ur = self._update_resp
        if ur is not None:
            try:
                ur.close()
            except Exception:
                pass
        with self._file_proc_lock:
            fp = self._file_proc
        if fp is not None and fp.poll() is None:
            try:
                fp.terminate()
            except OSError:
                pass
        for wk in list(self._workers):
            if wk.isRunning() and not wk.wait(3000):
                for sig in (wk.done, wk.finished):
                    try:
                        sig.disconnect()
                    except (RuntimeError, TypeError):
                        pass
                wk.setParent(None)
        self.save_config()
        self._cancel_recording()
        self._stop_playback()
        fallback_mic = self.prev_default_source or self._sel(self.in_combo, self.sources)
        if self.prev_default_source:
            self._apply_default_mic(False)
        elif not C.IS_WIN and not self.demo and self.vmic.owned:
            try:
                if audio.default_device("sources") == C.VIRTUAL_MIC and fallback_mic:
                    audio.set_default_source(fallback_mic)
            except Exception:
                pass
        self.engine.stop()
        self._flush_pending_unlinks()
        self.echo.close()
        if not C.IS_WIN and not self.demo and self.vmic.owned:
            moved = audio.detach_virtual_clients(fallback_mic or "")
            if moved > 0:
                time.sleep(0.2)
        self.vmic.close()
        if self.tray:
            self.tray.hide()

    def resizeEvent(self, e) -> None:
        super().resizeEvent(e)
        if self.toast.isVisible():
            self.toast.reposition()
