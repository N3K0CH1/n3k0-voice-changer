"""Main window of the N3K0 Voice Changer."""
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

from PySide6.QtCore import QByteArray, QPoint, QSize, Qt, QThread, QTimer
from PySide6.QtGui import QAction, QCloseEvent, QIcon, QKeySequence, QShortcut
from PySide6.QtWidgets import (QAbstractButton, QAbstractSpinBox, QApplication, QComboBox, QFileDialog, QGridLayout,
                               QHBoxLayout, QInputDialog, QLineEdit, QMainWindow, QMenu, QMessageBox, QPushButton,
                               QScrollArea, QSizePolicy, QSystemTrayIcon, QTabWidget, QVBoxLayout, QWidget)

from . import audio
from . import config as C
from . import theme as T
from .rvc_tab import PersonaTab
from .widgets import (AutoRefreshComboBox, Backdrop, Card, LevelMeter, Logo, ParamRow, PitchGraph, PowerButton,
                      PresetCard, ResonanceBar, Segmented, ThinBar, Toast, ToggleRow, label)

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
            if fmt_tag == 0xFFFE and body_end - body_start >= 40:  # WAVE_FORMAT_EXTENSIBLE
                sub_fmt = struct.unpack_from("<H", raw_file, body_start + 24)[0]
                fmt_tag = sub_fmt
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
        rs = []
        ratio = sr / 48000.0
        for i in range(n_out):
            p = i * ratio
            i0 = min(last, int(p))
            i1 = min(last, i0 + 1)
            frac = p - i0
            rs.append(mono[i0] * (1.0 - frac) + mono[i1] * frac)
        mono = rs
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


class MainWindow(QMainWindow):
    def __init__(self, demo: bool = False, force_mode: int | None = None) -> None:
        super().__init__()
        self.demo = demo
        self._no_persist = demo or (force_mode is not None)
        self.cfg = C.load()
        if force_mode is not None:
            self.cfg["voice_mode"] = int(force_mode)
            preset = C.presets_for(self.cfg["voice_mode"])[self.cfg["preset"]]
            for k in C.PRESET_KEYS:
                self.cfg[k] = preset[k]
        T.set_mode(int(self.cfg.get("voice_mode", C.MODE_FEM)))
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
        self.last_recording = None
        self.last_dry_recording = None
        self._prev_recording = None
        self._prev_dry_recording = None
        self.rec_left = 0
        self.last_sw_count = 0
        self._last_rep = 0
        self._awaiting_relearn_epoch: int | None = None
        self._calib_end_t = 0.0
        self._calib_vbins = 0
        self._np_state = 0
        self._np_unavailable = False
        self._np_warn_ts = 0.0
        self._rvc_active_state = 0
        self._workers: set[QThread] = set()
        self._lifecycle_busy = False
        self._desired_state: str | None = None
        self._file_worker: audio.AsyncWorker | None = None
        self._file_proc_lock = threading.Lock()
        self._file_proc: subprocess.Popen | None = None
        self._update_worker: audio.AsyncWorker | None = None
        self._update_resp_lock = threading.Lock()
        self._update_resp = None
        self._hotkeys_registered = False
        self._hotkey_hwnd: int | None = None
        self._full_width = int(self.cfg.get("full_width", 1320))
        self._playing_dry: bool | None = None
        self.manual_relearn_t = 0.0
        self.last_info_t = 0.0
        self.errors: list[str] = []

        self.setWindowTitle(C.APP_NAME)
        icon_path = C.ASSETS / ("icon.ico" if C.IS_WIN else "icon.svg")
        self.app_icon = QIcon(str(icon_path)) if icon_path.exists() else QIcon()
        self.setWindowIcon(self.app_icon)

        self.save_timer = QTimer(self, singleShot=True, interval=600)
        self.save_timer.timeout.connect(self.save_config)
        self.rec_timer = QTimer(self, interval=1000)
        self.rec_timer.timeout.connect(self._rec_tick)
        self.win_play_timer = QTimer(self, singleShot=True, interval=300)
        self.win_play_timer.timeout.connect(lambda: self.play_sample(auto_play=True))
        self.win_play_end_timer = QTimer(self, singleShot=True)
        self.win_play_end_timer.timeout.connect(self._reset_play_buttons)
        self.autostart_timer = QTimer(self, singleShot=True, interval=400)
        self.autostart_timer.timeout.connect(self.start)

        self.engine.ready.connect(self._on_ready)
        self.engine.meter.connect(self._on_meter)
        self.engine.warning.connect(self._on_warning)
        self.engine.error.connect(self._on_error)
        self.engine.exited.connect(self._on_exit)

        self._build()
        self._load_values()
        self._refresh_devices()
        self._shortcuts()
        self._tray()
        self._set_state("stopped")

        geo = self.cfg.get("geometry")
        if geo:
            self.restoreGeometry(QByteArray.fromBase64(geo.encode()))
        else:
            screen = QApplication.primaryScreen()
            if screen is not None:
                ag = screen.availableGeometry()
                self.resize(min(1340, max(960, ag.width() - 40)), min(960, max(680, ag.height() - 60)))
            else:
                self.resize(1320, 960)
        if bool(self.cfg.get("compact_mode", False)):
            self.compact_btn.blockSignals(True)
            self.compact_btn.setChecked(True)
            self.compact_btn.blockSignals(False)
            self._on_compact(True, save=False)
        if C.IS_WIN and not demo and bool(self.cfg.get("global_hotkeys", False)):
            self._set_global_hotkeys(True)

        if demo:
            self._start_demo()
        else:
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

    def _track_worker(self, w: QThread) -> None:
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
                msg = ("Virtual audio driver not found. Install VB-Cable (vb-audio.com/Cable) or Virtual-Audio-Driver and restart."
                       if C.IS_WIN else "Could not create the virtual microphone (pw-loopback).")
                self.toast.show_message(msg, T.RED, 7000)

        w.done.connect(on_done)
        w.start()

    # ================================================================== UI construction
    def _build(self) -> None:
        root = Backdrop()
        root.setObjectName("Root")
        self.setCentralWidget(root)
        outer = QVBoxLayout(root)
        outer.setContentsMargins(22, 18, 22, 20)
        outer.setSpacing(16)

        # ---- top bar
        top = QHBoxLayout()
        top.setSpacing(14)
        top.addWidget(Logo(46))
        tcol = QVBoxLayout()
        tcol.setSpacing(0)
        self.title_lbl = label(C.APP_NAME, "AppTitle")
        tcol.addWidget(self.title_lbl)
        self.subtitle_lbl = label("", "AppSubtitle")
        tcol.addWidget(self.subtitle_lbl)
        top.addLayout(tcol)
        top.addStretch(1)
        self.voice_mode_seg = Segmented([
            (C.MODE_FEM, "♀ Feminine", "Shift voice toward a natural feminine range (violet/pink theme)."),
            (C.MODE_MASC, "♂ Masculine", "Shift voice toward a natural masculine range (blue/cyan theme)."),
        ])
        self.voice_mode_seg.setFixedWidth(250)
        self.voice_mode_seg.setFixedHeight(34)
        self.voice_mode_seg.changed.connect(self._on_voice_mode)
        top.addWidget(self.voice_mode_seg)
        self.bypass_btn = QPushButton("A/B  Bypass")
        self.bypass_btn.setObjectName("Chip")
        self.bypass_btn.setCheckable(True)
        self.bypass_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.bypass_btn.setToolTip("Compare with your unprocessed voice (B)")
        self.bypass_btn.toggled.connect(self._on_bypass)
        top.addWidget(self.bypass_btn)
        self.compact_btn = QPushButton("Compact")
        self.compact_btn.setObjectName("AccentChip")
        self.compact_btn.setCheckable(True)
        self.compact_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.compact_btn.setToolTip("Toggle compact mini-mode (hides graph and tabs)")
        self.compact_btn.toggled.connect(self._on_compact)
        top.addWidget(self.compact_btn)
        self.ver_lbl = label(f"v{C.VERSION}", "Faint")
        top.addWidget(self.ver_lbl)
        outer.addLayout(top)

        cols = QHBoxLayout()
        cols.setSpacing(16)
        outer.addLayout(cols, 1)

        # ---------------------------------------------------------- left column
        left = QVBoxLayout()
        left.setContentsMargins(0, 0, 6, 0)
        left.setSpacing(14)
        left_w = QWidget()
        left_w.setLayout(left)
        self.left_scroll = self._scroll(left_w)
        self.left_scroll.setMinimumWidth(420)
        self.left_scroll.setMaximumWidth(500)
        cols.addWidget(self.left_scroll)

        hero = Card()
        hl = QHBoxLayout()
        hl.setSpacing(14)
        self.power = PowerButton(92)
        self.power.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.power.setToolTip("Start / stop (Space)")
        self.power.clicked.connect(self.toggle)
        hl.addWidget(self.power)
        sc = QVBoxLayout()
        sc.setSpacing(3)
        sc.addStretch(1)
        self.status_title = label("Ready", "StatusTitle")
        sc.addWidget(self.status_title)
        self.status_detail = label("Press the button to start", "Muted", wrap=True)
        sc.addWidget(self.status_detail)
        sc.addSpacing(6)
        mic_row = QHBoxLayout()
        mic_row.setSpacing(6)
        mic_row.addWidget(label("Apps use", "Faint"))
        self.vmic_lbl = label(C.VIRTUAL_MIC_DESC, "MicName", wrap=True)
        mic_row.addWidget(self.vmic_lbl, 1)
        sc.addLayout(mic_row)
        sc.addStretch(1)
        hl.addLayout(sc, 1)
        hero.body.addLayout(hl)
        left.addWidget(hero)

        voice = Card("Voice", "presets 1 · 2 · 3")
        prow = QHBoxLayout()
        prow.setSpacing(10)
        self.preset_cards: dict[str, PresetCard] = {}
        for i, (name, p) in enumerate(C.PRESETS.items(), start=1):
            card = PresetCard(name, p["desc"], p["intensity"], str(i))
            card.setFocusPolicy(Qt.FocusPolicy.NoFocus)
            card.clicked.connect(lambda _c=False, n=name: self.apply_preset(n))
            prow.addWidget(card)
            self.preset_cards[name] = card
        voice.body.addLayout(prow)
        crow = QHBoxLayout()
        crow.setSpacing(6)
        self.custom_combo = QComboBox()
        self.custom_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.custom_combo.setMinimumContentsLength(14)
        self.custom_combo.setToolTip("Your saved custom presets for this voice mode")
        self.custom_combo.activated.connect(lambda _i: self._apply_custom_preset())
        crow.addWidget(self.custom_combo, 1)
        save_p = QPushButton("Save…")
        save_p.setToolTip("Save current sliders as a named custom preset")
        save_p.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        save_p.clicked.connect(self._save_custom_preset)
        crow.addWidget(save_p)
        del_p = QPushButton("✕")
        del_p.setToolTip("Delete selected custom preset")
        del_p.setFixedWidth(34)
        del_p.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        del_p.clicked.connect(self._delete_custom_preset)
        crow.addWidget(del_p)
        io_p = QPushButton("⋯")
        io_p.setToolTip("Export or import presets JSON")
        io_p.setFixedWidth(34)
        io_p.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        io_menu = QMenu(self)
        io_menu.addAction("Export current settings to JSON…", self._export_preset_json)
        io_menu.addAction("Import settings from JSON…", self._import_preset_json)
        io_p.setMenu(io_menu)
        crow.addWidget(io_p)
        voice.body.addLayout(crow)
        voice.body.addSpacing(4)
        voice.body.addWidget(label("Pitch", "Muted"))
        self.mode = Segmented([
            (C.PITCH_AUTO, "Auto · speech",
             "Learns your average pitch and moves it to the target pitch. Keeps your intonation."),
            (C.PITCH_FIXED, "Fixed shift", "Always shifts by a fixed number of semitones."),
            (C.PITCH_OFF, "Off · singing", "Keeps your pitch / key and only changes the timbre."),
        ])
        self.mode.changed.connect(self._on_mode)
        voice.body.addWidget(self.mode)
        self.rows: dict[str, ParamRow] = {}
        for key in ("formant", "target_hz", "pitch_st"):
            voice.body.addWidget(self._param_row(key))
        self.adapt = ToggleRow("Adapt to my voice",
                               "Measures your pitch and vocal-tract size and tailors the shift, "
                               "so it works for deep, average and already-high voices.", True)
        self.adapt.toggle.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.adapt.toggle.toggled.connect(self._on_adapt)
        voice.body.addWidget(self.adapt)
        self.neural_toggle = ToggleRow(
            "Neural Polish (FlashSR)",
            "Hybrid DSP + neural high-band air (48 kHz) · adds ~40 ms latency",
            False)
        self.neural_toggle.toggle.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.neural_toggle.toggle.toggled.connect(self._on_neural)
        voice.body.addWidget(self.neural_toggle)
        self.mode_hint = label("", "Faint", wrap=True)
        voice.body.addWidget(self.mode_hint)
        left.addWidget(voice)

        lv = Card("Levels")
        self.lat_lbl = label("", "Faint")
        lv.header.addWidget(self.lat_lbl)
        lg = QGridLayout()
        lg.setHorizontalSpacing(10)
        lg.setVerticalSpacing(8)
        lg.addWidget(label("Mic", "Muted"), 0, 0)
        self.in_meter = LevelMeter(T.CYAN, T.INPUT_HI)
        lg.addWidget(self.in_meter, 0, 1)
        self.in_db = label("–", "Faint")
        self.in_db.setMinimumWidth(52)
        lg.addWidget(self.in_db, 0, 2)
        lg.addWidget(label("Output", "Muted"), 1, 0)
        self.out_meter = LevelMeter(T.VIOLET, T.PINK)
        lg.addWidget(self.out_meter, 1, 1)
        self.out_db = label("–", "Faint")
        lg.addWidget(self.out_db, 1, 2)
        lg.setColumnStretch(1, 1)
        lv.body.addLayout(lg)
        self.gate_lbl = label("", "Muted")
        lv.body.addWidget(self.gate_lbl)
        self.level_hint = label("", "Faint", wrap=True)
        lv.body.addWidget(self.level_hint)
        left.addWidget(lv)
        left.addStretch(1)

        # ---------------------------------------------------------- right column
        self.right_widget = QWidget()
        right = QVBoxLayout(self.right_widget)
        right.setContentsMargins(0, 0, 0, 0)
        right.setSpacing(16)
        cols.addWidget(self.right_widget, 1)

        graph = Card("Live pitch")
        legend = QHBoxLayout()
        legend.setSpacing(14)
        self.legend_you = label("● you")
        self.legend_out = label("● output")
        self.legend_tgt = label("╌ target")
        self.legend_tgt.setStyleSheet("color: #fde68a; font-size: 9.5pt; font-weight: 600;")
        for l in (self.legend_you, self.legend_out, self.legend_tgt):
            legend.addWidget(l)
        graph.header.addLayout(legend)
        self.graph = PitchGraph()
        graph.body.addWidget(self.graph)
        right.addWidget(graph, 4)

        prof = Card("Your voice profile", "learned automatically while you talk")
        self.calib_btn = QPushButton("Calibrate")
        self.calib_btn.setObjectName("Link")
        self.calib_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.calib_btn.setToolTip("Guided 3-second vowel calibration ('ah, ee, oo') for fast, unbiased lock")
        self.calib_btn.clicked.connect(self.start_calibration)
        prof.header.addWidget(self.calib_btn)
        self.relearn_btn = QPushButton("Relearn")
        self.relearn_btn.setObjectName("Link")
        self.relearn_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.relearn_btn.setToolTip("Forget the learned voice (e.g. when someone else talks)")
        self.relearn_btn.clicked.connect(self.relearn)
        prof.header.addWidget(self.relearn_btn)
        g = QGridLayout()
        g.setHorizontalSpacing(28)
        g.setVerticalSpacing(4)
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
        right.addWidget(prof)

        tabs_card = Card()
        self.tabs = QTabWidget()
        self.tabs.setDocumentMode(True)
        self.tabs.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.tabs.addTab(self._tab_devices(), "Devices")
        self.tabs.addTab(self._tab_character(), "Character")
        self.tabs.addTab(self._tab_tone(), "Tone")
        self.tabs.addTab(self._tab_dynamics(), "Dynamics")
        self.persona_tab = PersonaTab(self.cfg)
        self.persona_tab.paramChanged.connect(self._on_rvc_param)
        self.persona_tab.enableChanged.connect(self._on_rvc_enable)
        self.persona_tab.loadRequested.connect(self._on_rvc_load)
        self.persona_tab.unloadRequested.connect(lambda: self.engine.send_line("rvc_unload"))
        self.persona_tab.configDirty.connect(self._schedule_save)
        self.persona_tab.toastRequested.connect(lambda msg, col, ms: self.toast.show_message(msg, col, ms))
        self.tabs.addTab(self._scroll(self.persona_tab), "Persona / Neural")
        self.tabs.addTab(self._tab_test(), "Test")
        self.tabs.addTab(self._tab_app(), "App")
        tabs_card.body.addWidget(self.tabs)
        right.addWidget(tabs_card, 5)

        self.toast = Toast(root)

    def _param_row(self, key: str) -> ParamRow:
        title, lo, hi, step, fmt, tip, origin = C.PARAMS[key]
        row = ParamRow(key, title, lo, hi, step, fmt, float(self.cfg[key]), tip, origin)
        row.changed.connect(self._on_param)
        row.reset.connect(self._reset_param)
        self.rows[key] = row
        return row

    def _scroll(self, inner: QWidget) -> QScrollArea:
        sa = QScrollArea()
        sa.setWidgetResizable(True)
        sa.setFrameShape(QScrollArea.Shape.NoFrame)
        sa.viewport().setAutoFillBackground(False)
        sa.setWidget(inner)
        sa.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        return sa

    def _tab_devices(self) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(4, 8, 4, 4)
        lay.setSpacing(6)
        g = QGridLayout()
        g.setHorizontalSpacing(12)
        g.setVerticalSpacing(8)
        g.addWidget(label("Microphone", "Muted"), 0, 0)
        self.in_combo = AutoRefreshComboBox()
        self.in_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.in_combo.setMinimumContentsLength(14)
        self.in_combo.popupOpened.connect(self._on_combo_popup)
        self.in_combo.activated.connect(lambda _i: self._devices_changed())
        g.addWidget(self.in_combo, 0, 1)
        refresh = QPushButton("⟳")
        refresh.setToolTip("Rescan audio devices")
        refresh.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        refresh.clicked.connect(lambda: self._refresh_devices(force=True))
        g.addWidget(refresh, 0, 2)
        g.addWidget(label("Hear myself on", "Muted"), 1, 0)
        self.mon_combo = AutoRefreshComboBox()
        self.mon_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.mon_combo.setMinimumContentsLength(14)
        self.mon_combo.popupOpened.connect(self._on_combo_popup)
        self.mon_combo.activated.connect(lambda _i: self._devices_changed())
        g.addWidget(self.mon_combo, 1, 1, 1, 2)
        g.setColumnStretch(1, 1)
        lay.addLayout(g)
        self.mon_toggle = ToggleRow("Hear myself (M)",
                                    "Use headphones. A short delay is normal for this kind of effect.", False)
        self.mon_toggle.toggle.toggled.connect(self._on_monitor)
        lay.addWidget(self.mon_toggle)
        lay.addWidget(self._param_row("mon_gain"))
        self.lowlat = ToggleRow("Low latency mode", "About 83 ms instead of 98 ms (speech), with slightly less "
                                "robust pitch tracking.", False)
        self.lowlat.toggle.toggled.connect(lambda _v: self._on_audio_option_changed())
        lay.addWidget(self.lowlat)
        echo_tip = ("Removes games, videos and calls from your mic via WebRTC AEC3 (≈+10 ms)."
                    if C.IS_WIN else
                    "Removes games, videos and calls from your mic via PipeWire WebRTC (≈+10 ms).")
        self.echo_toggle = ToggleRow("Echo cancellation (ignore PC audio)", echo_tip, False)
        self.echo_toggle.toggle.toggled.connect(lambda _v: self._on_audio_option_changed())
        lay.addWidget(self.echo_toggle)
        self.defmic = ToggleRow("Make it the system default mic while live",
                                "Apps that use the default microphone pick up the changed voice automatically.",
                                False)
        self.defmic.toggle.toggled.connect(self._on_default_mic)
        if C.IS_WIN:
            self.defmic.setVisible(False)
            win_row = QHBoxLayout()
            snd_btn = QPushButton("Open Windows Sound Settings")
            snd_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
            snd_btn.clicked.connect(lambda: self._open_win_uri("ms-settings:sound"))
            drv_btn = QPushButton("Virtual mic driver help")
            drv_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
            drv_btn.clicked.connect(self._show_win_driver_help)
            win_row.addWidget(snd_btn)
            win_row.addWidget(drv_btn)
            win_row.addStretch(1)
            lay.addLayout(win_row)
        lay.addWidget(self.defmic)
        lay.addStretch(1)
        return self._scroll(w)

    def _tab_character(self) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(4, 12, 4, 4)
        lay.setSpacing(8)
        lay.addWidget(label("Cues beyond pitch and resonance that shape gender perception – melody, "
                            "vocal weight, breath and fricatives. Set by the presets; fine-tune here.",
                            "Muted", wrap=True))
        for k in C.CHARACTER_KEYS:
            lay.addWidget(self._param_row(k))
        self.auto_cep_toggle = ToggleRow(
            "Zero-PSOLA bypass when pitch shift ≈ 0",
            "Automatically uses the phase-exact True-Envelope Cepstral engine whenever your voice needs "
            "almost no pitch change (−50 ms latency, ultra-natural on already-in-range voices).",
            False,
        )
        self.auto_cep_toggle.toggle.toggled.connect(lambda v: self._send_flag("auto_cep", v))
        lay.addWidget(self.auto_cep_toggle)
        row = QHBoxLayout()
        row.addWidget(label("Double-click any slider to reset it to the preset value.", "Faint"))
        row.addStretch(1)
        b = QPushButton("Reset to preset")
        b.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        b.clicked.connect(self.reset_to_preset)
        row.addWidget(b)
        lay.addLayout(row)
        lay.addStretch(1)
        return self._scroll(w)

    def _tab_tone(self) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(4, 12, 4, 4)
        lay.setSpacing(8)
        for k in C.TONE_KEYS:
            lay.addWidget(self._param_row(k))
        row = QHBoxLayout()
        row.addWidget(label("Double-click any slider to reset it to the preset value.", "Faint"))
        row.addStretch(1)
        b = QPushButton("Reset to preset")
        b.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        b.clicked.connect(self.reset_to_preset)
        row.addWidget(b)
        lay.addLayout(row)
        lay.addStretch(1)
        return self._scroll(w)

    def _tab_dynamics(self) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(4, 12, 4, 4)
        lay.setSpacing(8)
        self.autogate = ToggleRow("Automatic noise gate", "Measures the room noise and sets the gate just above it.",
                                  True)
        self.autogate.toggle.toggled.connect(self._on_autogate)
        lay.addWidget(self.autogate)
        lay.addWidget(self._param_row("gate"))
        lay.addWidget(self._param_row("denoise"))
        self.autolevel = ToggleRow("Automatic level", "Keeps quiet and loud speakers at a consistent volume.", True)
        self.autolevel.toggle.toggled.connect(lambda v: self._send_flag("auto_level", v))
        lay.addWidget(self.autolevel)
        for k in ("input_gain", "makeup", "wet", "max_st"):
            lay.addWidget(self._param_row(k))
        lay.addStretch(1)
        return self._scroll(w)

    def _tab_test(self) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(4, 12, 4, 4)
        lay.setSpacing(10)
        lay.addWidget(label("Record a few sentences and compare your Original vs. Changed voice side by side "
                            "(simultaneous time-aligned capture, no monitoring delay to confuse you), "
                            "or test an existing audio file offline.", "Muted", wrap=True))
        row = QHBoxLayout()
        self.rec_btn = QPushButton(f"⏺  Record {C.RECORD_SECONDS} s")
        self.rec_btn.setObjectName("Primary")
        self.rec_btn.clicked.connect(self.record_sample)
        self.play_btn = QPushButton("▶  Play changed")
        self.play_btn.clicked.connect(lambda: self.play_sample(dry=False))
        self.play_dry_btn = QPushButton("▶  Play original")
        self.play_dry_btn.clicked.connect(lambda: self.play_sample(dry=True))
        self.test_file_btn = QPushButton("Test audio file…")
        self.test_file_btn.setToolTip("Process any .wav / .mp3 file offline with your current settings (Pure DSP or Persona)")
        self.test_file_btn.clicked.connect(self.process_audio_file)
        folder = QPushButton("Folder")
        folder.clicked.connect(self.open_folder)
        for b in (self.rec_btn, self.play_btn, self.play_dry_btn, self.test_file_btn, folder):
            b.setFocusPolicy(Qt.FocusPolicy.NoFocus)
            row.addWidget(b)
        row.addStretch(1)
        lay.addLayout(row)
        self.rec_lbl = label(f"Recordings are saved in {C.RECORD_DIR}", "Faint", wrap=True)
        lay.addWidget(self.rec_lbl)
        lay.addStretch(1)
        return self._scroll(w)

    def _tab_app(self) -> QWidget:
        w = QWidget()
        lay = QVBoxLayout(w)
        lay.setContentsMargins(4, 12, 4, 4)
        lay.setSpacing(10)
        self.autostart = ToggleRow("Start live when the app opens", "", False)
        self.autostart.toggle.toggled.connect(lambda _v: self._schedule_save())
        lay.addWidget(self.autostart)
        self.tray_toggle = ToggleRow("Show tray icon", "Quick start/stop and bypass from the system tray.", True)
        self.tray_toggle.toggle.toggled.connect(self._on_tray_toggle)
        lay.addWidget(self.tray_toggle)
        self.close_tray = ToggleRow("Keep running in the tray when the window is closed", "", False)
        self.close_tray.toggle.toggled.connect(lambda _v: self._schedule_save())
        lay.addWidget(self.close_tray)
        hk_desc = ("Ctrl+Alt+B bypass · Ctrl+Alt+M monitor · Ctrl+Alt+Space start/stop (works while in games)"
                   if C.IS_WIN else
                   "Global hotkeys are available natively on Windows; on Linux Wayland use your desktop shortcuts.")
        self.hotkey_toggle = ToggleRow("Global hotkeys (in-game)", hk_desc, False)
        self.hotkey_toggle.toggle.toggled.connect(self._on_hotkey_toggle)
        if not C.IS_WIN:
            self.hotkey_toggle.toggle.setEnabled(False)
        lay.addWidget(self.hotkey_toggle)
        upd_row = QHBoxLayout()
        self.upd_btn = QPushButton("Check for updates")
        self.upd_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.upd_btn.clicked.connect(self._check_updates)
        self.upd_lbl = label(f"Installed: v{C.VERSION}", "Faint", wrap=True)
        self.upd_lbl.setOpenExternalLinks(True)
        upd_row.addWidget(self.upd_btn)
        upd_row.addWidget(self.upd_lbl, 1)
        lay.addLayout(upd_row)
        vmic_note = "WASAPI + VB-Cable / Virtual-Audio-Driver" if C.IS_WIN else "PipeWire virtual microphone"
        lay.addWidget(label(f"{C.APP_NAME} {C.VERSION} · 16-tap interpolated TD-PSOLA · True-Envelope Cepstral · "
                            f"24-band Bark denoiser · optional RVC v2 ONNX Persona · {vmic_note} · "
                            "Shortcuts: Space start/stop · B bypass · 1/2/3 presets · M monitor", "Faint", wrap=True))
        lay.addStretch(1)
        return self._scroll(w)

    def _shortcuts(self) -> None:
        def guard(fn, skip_controls: bool = False):
            def run() -> None:
                combos = (self.in_combo, self.mon_combo, self.custom_combo, self.persona_tab.voice_combo)
                if any(cb.view().isVisible() for cb in combos):
                    return
                fw = self.focusWidget()
                if isinstance(fw, (QLineEdit, QAbstractSpinBox)):
                    return
                if skip_controls and isinstance(fw, (QAbstractButton, QComboBox)):
                    return
                fn()
            return run

        QShortcut(QKeySequence("Space"), self, activated=guard(self.toggle, skip_controls=True))
        for seq, fn in (("B", lambda: self.bypass_btn.toggle()),
                        ("M", lambda: self.mon_toggle.toggle.toggle()),
                        ("1", lambda: self.apply_preset("Light")), ("2", lambda: self.apply_preset("Medium")),
                        ("3", lambda: self.apply_preset("Strong"))):
            QShortcut(QKeySequence(seq), self, activated=guard(fn))
        QShortcut(QKeySequence("Ctrl+Q"), self, activated=self.quit_app)

    def _tray(self) -> None:
        self.tray = None
        if not QSystemTrayIcon.isSystemTrayAvailable():
            return
        self.tray = QSystemTrayIcon(self.app_icon, self)
        menu = QMenu(self)
        self.tray_start = QAction("Start", self, triggered=self.toggle)
        self.tray_bypass = QAction("Bypass", self, checkable=True, triggered=lambda v: self.bypass_btn.setChecked(v))
        menu.addAction(QAction("Show window", self, triggered=self._show_window))
        menu.addAction(self.tray_start)
        menu.addAction(self.tray_bypass)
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
            active = self.state in ("starting", "live")
            self.tray_start.setText("Stop" if active else "Start")
            self.tray_start.setEnabled(True)
        self.tray.setToolTip(f"{C.APP_NAME} – {self.state}")
        if hasattr(self, "bypass_btn"):
            self.tray_bypass.setChecked(self.bypass_btn.isChecked())

    def _show_window(self) -> None:
        self.showNormal()
        self.raise_()
        self.activateWindow()

    # ================================================================== values & config
    def _load_values(self) -> None:
        cfg = self.cfg
        self.voice_mode_seg.set_value(int(cfg.get("voice_mode", C.MODE_FEM)), animate=False)
        self.mode.set_value(int(cfg["pitch_mode"]), animate=False)
        for t, key in ((self.adapt, "auto_formant"), (self.auto_cep_toggle, "auto_cep"),
                       (self.neural_toggle, "neural_polish"),
                       (self.autogate, "auto_gate"), (self.autolevel, "auto_level"),
                       (self.mon_toggle, "mon_enable"), (self.lowlat, "low_latency"),
                       (self.echo_toggle, "echo_cancel"),
                       (self.defmic, "set_default_mic"), (self.autostart, "autostart"), (self.tray_toggle, "tray"),
                       (self.close_tray, "close_to_tray"), (self.hotkey_toggle, "global_hotkeys")):
            t.toggle.blockSignals(True)
            t.toggle.setChecked(bool(cfg[key]))
            t.toggle.sync()
            t.toggle.blockSignals(False)
        self.persona_tab.load_from_cfg()
        self._apply_voice_mode_ui(int(cfg.get("voice_mode", C.MODE_FEM)))
        self._update_mode_ui()
        self._update_presets()
        self._refresh_custom_presets()
        self.rows["gate"].setEnabled(not cfg["auto_gate"])
        self._update_profile({})

    def _cur_presets(self) -> dict[str, dict]:
        return C.presets_for(self.voice_mode_seg.value())

    def _snapshot_mode_profile(self) -> dict:
        return {
            "preset": self.cfg["preset"],
            "pitch_mode": self.mode.value(),
            "auto_formant": self.adapt.toggle.isChecked(),
            **{k: round(self.rows[k].value(), 4) for k in C.PRESET_KEYS},
        }

    def _on_voice_mode(self, mode: int) -> None:
        old_mode = int(self.cfg.get("voice_mode", C.MODE_FEM))
        if mode != old_mode:
            profiles = self.cfg.setdefault("mode_profiles", {})
            profiles[str(old_mode)] = self._snapshot_mode_profile()
        self.cfg["voice_mode"] = int(mode)
        saved = self.cfg.get("mode_profiles", {}).get(str(mode))
        mode_presets = C.presets_for(mode)
        if isinstance(saved, dict) and isinstance(saved.get("preset"), str) and saved["preset"] in mode_presets:
            pm = saved.get("pitch_mode", self.mode.value())
            if isinstance(pm, int) and not isinstance(pm, bool) and pm in (C.PITCH_OFF, C.PITCH_FIXED, C.PITCH_AUTO):
                self.mode.set_value(int(pm), animate=False)
                self.engine.send("pitch_mode", float(pm))
            if isinstance(saved.get("auto_formant"), bool):
                af = saved["auto_formant"]
                self.adapt.toggle.blockSignals(True)
                self.adapt.toggle.setChecked(af)
                self.adapt.toggle.sync()
                self.adapt.toggle.blockSignals(False)
                self.engine.send("auto_formant", 1.0 if af else 0.0)
            self.cfg["preset"] = saved["preset"]
            fallback = mode_presets[saved["preset"]]
            for k in C.PRESET_KEYS:
                fv = C._safe_finite_float(saved.get(k))
                _t, lo, hi, *_r = C.PARAMS[k]
                val = float(min(hi, max(lo, fv if fv is not None else float(fallback[k]))))
                self.rows[k].set_value(val)
                self.engine.send(k, val)
        else:
            self.cfg["preset"] = self.cfg["preset"] if self.cfg["preset"] in mode_presets else "Medium"
            preset = mode_presets[self.cfg["preset"]]
            for k in C.PRESET_KEYS:
                val = float(preset[k])
                self.rows[k].set_value(val)
                self.engine.send(k, val)
        # Send voice_mode after preset values so the engine switches cleanly without a 1-block mismatch.
        self.engine.send("voice_mode", float(mode))
        self._apply_voice_mode_ui(mode)
        self._update_presets()
        self._refresh_custom_presets()
        self._update_mode_ui()
        if self.mode.value() != C.PITCH_AUTO or not self.adapt.toggle.isChecked():
            self._calib_end_t = 0.0
        if self.demo:
            self._reset_demo_history()
        label_name = "Masculine" if mode == C.MODE_MASC else "Feminine"
        self.toast.show_message(f"{label_name} mode · {mode_presets[self.cfg['preset']]['desc']}", T.TEXT, 1800)
        self._schedule_save()

    def _apply_voice_mode_ui(self, mode: int) -> None:
        masc = mode == C.MODE_MASC
        T.set_mode(mode)
        app = QApplication.instance()
        if app is not None:
            app.setStyleSheet(T.stylesheet((C.ASSETS / "chevron.svg").as_posix()))
        self.subtitle_lbl.setText(
            "Real-time voice masculinization that adapts to your voice"
            if masc else "Real-time voice feminization that adapts to your voice")
        self.in_meter.ca, self.in_meter.cb = T.CYAN, T.INPUT_HI
        self.out_meter.ca, self.out_meter.cb = T.VIOLET, T.PINK
        self.legend_you.setStyleSheet(f"color: {T.CYAN}; font-size: 9.5pt; font-weight: 600;")
        self.legend_out.setStyleSheet(f"color: {T.PINK_HI}; font-size: 9.5pt; font-weight: 600;")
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
            self.rows["warp"].set_tooltip(
                "Shifts each resonance by its own male/female ratio (Fant, Peterson & Barney) instead of\n"
                "one ratio for everything."
                if masc else
                "Shifts each resonance by its own female/male ratio (Fant, Peterson & Barney) instead of\n"
                "one ratio for everything – front-vowel F2 moves most, back-vowel F2 least.")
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
            pitch_mode=self.mode.value(), auto_formant=self.adapt.toggle.isChecked(),
            auto_cep=self.auto_cep_toggle.toggle.isChecked(),
            neural_polish=self.neural_toggle.toggle.isChecked(),
            auto_gate=self.autogate.toggle.isChecked(), auto_level=self.autolevel.toggle.isChecked(),
            mon_enable=self.mon_toggle.toggle.isChecked(), low_latency=self.lowlat.toggle.isChecked(),
            echo_cancel=self.echo_toggle.toggle.isChecked(),
            set_default_mic=self.defmic.toggle.isChecked(), autostart=self.autostart.toggle.isChecked(),
            tray=self.tray_toggle.toggle.isChecked(), close_to_tray=self.close_tray.toggle.isChecked(),
            compact_mode=self.compact_btn.isChecked(),
            full_width=self._full_width,
            global_hotkeys=self.hotkey_toggle.toggle.isChecked(),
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

    def engine_params(self) -> dict[str, float]:
        p = {k: row.value() for k, row in self.rows.items()}
        p["voice_mode"] = float(self.voice_mode_seg.value())
        p["pitch_mode"] = float(self.mode.value())
        p["auto_formant"] = float(self.adapt.toggle.isChecked())
        p["auto_cep"] = float(self.auto_cep_toggle.toggle.isChecked())
        p["neural_polish"] = float(self.neural_toggle.toggle.isChecked())
        p["auto_gate"] = float(self.autogate.toggle.isChecked())
        p["auto_level"] = float(self.autolevel.toggle.isChecked())
        p["mon_enable"] = float(self.mon_toggle.toggle.isChecked())
        p["bypass"] = float(self.bypass_btn.isChecked())
        p.update(self.persona_tab.engine_params())
        return p

    # ================================================================== presets & parameters
    def _clear_custom_selection(self) -> None:
        if hasattr(self, "custom_combo") and self.custom_combo.count() > 0:
            self.custom_combo.blockSignals(True)
            self.custom_combo.setCurrentIndex(0)
            self.custom_combo.blockSignals(False)

    def apply_preset(self, name: str, silent: bool = False) -> None:
        preset = self._cur_presets()[name]
        for k in C.PRESET_KEYS:
            self.rows[k].set_value(preset[k])
            self.engine.send(k, float(preset[k]))
        self.cfg["preset"] = name
        self._clear_custom_selection()
        self._update_presets()
        self._update_mode_ui()
        self.graph.target = self.rows["target_hz"].value() if self.mode.value() == C.PITCH_AUTO else None
        self.graph.update()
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
        self.engine.send(key, value)
        if key in C.PRESET_KEYS:
            self._clear_custom_selection()
            self._update_presets()
        if key == "target_hz" and self.mode.value() == C.PITCH_AUTO:
            self.graph.target = value
            self.graph.update()
        self._update_mode_ui()
        self._schedule_save()

    def _update_presets(self) -> None:
        active = self.cfg["preset"]
        presets = self._cur_presets()
        for name, card in self.preset_cards.items():
            card.setChecked(name == active)
            card.modified = name == active and any(
                abs(self.rows[k].value() - presets[name][k]) > 1e-6 for k in C.PRESET_KEYS)
            card.update()

    # ---- Named custom presets + JSON export/import
    def _mode_custom_map(self) -> dict[str, dict[str, float]]:
        mkey = str(self.voice_mode_seg.value())
        return self.cfg.setdefault("custom_presets", {}).setdefault(mkey, {})

    def _refresh_custom_presets(self) -> None:
        cmap = self._mode_custom_map()
        self.custom_combo.blockSignals(True)
        self.custom_combo.clear()
        if not cmap:
            self.custom_combo.addItem("Custom presets…", "")
        else:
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
        for k in C.PRESET_KEYS:
            if k in vals:
                self.rows[k].set_value(float(vals[k]))
                self.engine.send(k, float(vals[k]))
        self._update_presets()
        self._update_mode_ui()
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
        self.toast.show_message(f"Saved preset: {clean}", "#86efac", 2000)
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

    def _export_preset_json(self) -> None:
        path_str, _ = QFileDialog.getSaveFileName(
            self, "Export Voice Preset", str(Path.home() / "n3k0-preset.json"), "JSON Files (*.json)"
        )
        if not path_str:
            return
        if not path_str.lower().endswith(".json"):
            path_str += ".json"
        payload = {
            "app": C.APP_NAME,
            "version": C.VERSION,
            "voice_mode": self.voice_mode_seg.value(),
            "pitch_mode": self.mode.value(),
            "auto_formant": self.adapt.toggle.isChecked(),
            "params": {k: round(self.rows[k].value(), 4) for k in C.PRESET_KEYS},
        }
        try:
            Path(path_str).write_text(json.dumps(payload, indent=2), encoding="utf-8")
            self.toast.show_message(f"Exported preset to {Path(path_str).name}", "#86efac", 2500)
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
            # Apply only after validating so malformed JSON never mutates live mode/engine state
            vm_raw = data.get("voice_mode")
            if isinstance(vm_raw, int) and not isinstance(vm_raw, bool) and vm_raw in (C.MODE_FEM, C.MODE_MASC):
                if vm_raw != self.voice_mode_seg.value():
                    self.voice_mode_seg.set_value(vm_raw, animate=False, emit=True)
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
                self.engine.send(k, fv)
            self._clear_custom_selection()
            self._update_presets()
            self._update_mode_ui()
            self._schedule_save()
            self.toast.show_message(f"Imported {len(valid_params)} settings from {Path(path_str).name}", "#86efac", 2500)
        except Exception as exc:
            self.toast.show_message(f"Import failed: {exc}", T.RED, 4000)

    # ---- Persona / Neural (RVC v2 ONNX) handlers
    def _on_rvc_param(self, key: str, value: float) -> None:
        self.engine.send(key, value)

    def _on_rvc_enable(self, on: bool) -> None:
        if self.state != "live":
            self.persona_tab.update_telemetry({}, False)
        self._refresh_hero_status()
        self.toast.show_message(
            "Persona / Neural Mode enabled (RVC v2 — different voice identity)" if on else "Switched back to Pure DSP mode",
            "#fde68a" if on else T.TEXT,
            2600,
        )

    def _on_rvc_load(self, voice: str, vec: str, fcpe: str, index: str) -> None:
        if any(("|" in p or "\n" in p or "\r" in p) for p in (voice, vec, fcpe, index)):
            self.toast.show_message("Model path cannot contain '|' or newline characters", T.RED, 4500)
            return
        self.engine.send_line(f"rvc_load {voice}|{vec}|{fcpe}|{index}")

    def _rvc_effective_pitch_st(self, f0e: float) -> float:
        if self.persona_tab.auto_pitch.toggle.isChecked():
            if math.isfinite(f0e) and f0e > 55.0:
                return max(-16.0, min(16.0, 12.0 * math.log2(self.rows["target_hz"].value() / f0e)))
            return self.persona_tab.pitch_row.value()
        return self.persona_tab.pitch_row.value()

    def _refresh_hero_status(self) -> None:
        if self.state != "live":
            return
        if self._rvc_active_state == 1 or (self.persona_tab.enable_row.toggle.isChecked() and self._rvc_active_state == 3):
            self.status_title.setText("Live · Persona")
            self.status_title.setStyleSheet("color: #fde68a;")
            self.status_detail.setText("RVC v2 Persona active (different voice identity) · streaming to virtual mic")
        elif self._np_state == 1:
            self.status_title.setText("Live · Hybrid")
            self.status_title.setStyleSheet("color: #86efac;")
            self.status_detail.setText("Pure DSP + FlashSR Neural Polish · select the virtual mic in Discord, OBS…")
        else:
            self.status_title.setText("Live")
            self.status_title.setStyleSheet("color: #86efac;")
            self.status_detail.setText("Select the virtual mic in Discord, OBS, your browser…")

    # ---- Compact Mini-Mode, Global Hotkeys, Update Checker, Windows Driver Helpers
    def _on_compact(self, on: bool, save: bool = True) -> None:
        if on:
            if not self.right_widget.isHidden() and self.width() >= 900:
                self._full_width = max(960, self.width())
            if self.isMaximized():
                self.showNormal()
            self.right_widget.hide()
            self.title_lbl.hide()
            self.subtitle_lbl.hide()
            self.ver_lbl.hide()
            self.bypass_btn.setText("A/B")
            self.voice_mode_seg.set_labels(["♀", "♂"])
            self.voice_mode_seg.setFixedWidth(96)
            self.left_scroll.setMaximumWidth(16777215)
            cw = self.centralWidget()
            if cw and cw.layout():
                cw.layout().activate()
            self.updateGeometry()
            target_w = max(self.minimumSizeHint().width(), min(470, self.width()))
            self.resize(target_w, self.height())
            QTimer.singleShot(0, lambda: self._apply_compact_width() if self.compact_btn.isChecked() else None)
        else:
            self.right_widget.show()
            self.title_lbl.show()
            self.subtitle_lbl.show()
            self.ver_lbl.show()
            self.bypass_btn.setText("A/B  Bypass")
            self.voice_mode_seg.set_labels(["♀ Feminine", "♂ Masculine"])
            self.voice_mode_seg.setFixedWidth(250)
            self.left_scroll.setMaximumWidth(500)
            cw = self.centralWidget()
            if cw and cw.layout():
                cw.layout().activate()
            self.resize(max(self._full_width, 1080), self.height())
        if save:
            self._schedule_save()

    def _apply_compact_width(self) -> None:
        if self.quitting or not self.compact_btn.isChecked():
            return
        w = max(self.minimumSizeHint().width(), 470)
        if self.width() > w + 4:
            self.resize(w, self.height())

    def _on_hotkey_toggle(self, on: bool) -> None:
        if C.IS_WIN:
            ok = self._set_global_hotkeys(on)
            if on and not ok:
                self.toast.show_message("Could not register one or more global hotkeys (already in use)", T.AMBER, 3500)
            elif on:
                self.toast.show_message("Global hotkeys active: Ctrl+Alt+B / M / Space", "#86efac", 2500)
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
            hwnd = self._hotkey_hwnd if (not enable and self._hotkey_hwnd is not None) else int(self.winId())
            for hid in (101, 102, 103):
                u32.UnregisterHotKey(hwnd, hid)
            self._hotkeys_registered = False
            if not enable:
                self._hotkey_hwnd = None
                return True
            self._hotkey_hwnd = hwnd
            MOD_ALT, MOD_CONTROL, MOD_NOREPEAT = 0x0001, 0x0002, 0x4000
            mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT
            ok1 = bool(u32.RegisterHotKey(hwnd, 101, mods, 0x42))  # Ctrl+Alt+B
            ok2 = bool(u32.RegisterHotKey(hwnd, 102, mods, 0x4D))  # Ctrl+Alt+M
            ok3 = bool(u32.RegisterHotKey(hwnd, 103, mods, 0x20))  # Ctrl+Alt+Space
            self._hotkeys_registered = ok1 or ok2 or ok3
            return ok1 and ok2 and ok3
        except Exception:
            return False

    def nativeEvent(self, eventType, message):
        if (C.IS_WIN and self._hotkeys_registered and _WIN_WINTYPES is not None
                and eventType in (b"windows_generic_MSG", b"windows_dispatcher_MSG")):
            try:
                msg = _WIN_WINTYPES.MSG.from_address(int(message))
                if msg.message == 0x0312:  # WM_HOTKEY
                    if msg.wParam == 101:
                        self.bypass_btn.toggle()
                        return True, 0
                    if msg.wParam == 102:
                        self.mon_toggle.toggle.toggle()
                        return True, 0
                    if msg.wParam == 103:
                        self.toggle()
                        return True, 0
            except Exception:
                pass
        return super().nativeEvent(eventType, message)

    def _open_win_uri(self, uri: str) -> None:
        if C.IS_WIN:
            try:
                os.startfile(uri)
            except OSError as exc:
                self.toast.show_message(f"Could not open settings: {exc}", T.RED)

    def _show_win_driver_help(self) -> None:
        found = audio.find_vbcable_sink(force=True)
        status = f"Detected virtual sink: {found}" if found else "No virtual audio driver detected yet."
        QMessageBox.information(
            self,
            f"{C.APP_NAME} – Windows Virtual Microphone",
            f"{status}\n\n"
            "N3K0 Voice Changer supports either of these free virtual audio drivers on Windows:\n"
            "• VB-Cable (https://vb-audio.com/Cable/) — apps select 'CABLE Output'\n"
            "• Virtual-Audio-Driver (open-source, github.com/VirtualDrivers/Virtual-Audio-Driver) — "
            "apps select 'Virtual Microphone'\n\n"
            "After installing either driver, click the ⟳ button in Devices (or restart the app).",
        )

    def _check_updates(self) -> None:
        if self._update_worker and self._update_worker.isRunning():
            return
        self.upd_btn.setEnabled(False)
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
            self.upd_btn.setEnabled(True)
            if err or not isinstance(data, dict):
                self.upd_lbl.setText(f"Installed: v{C.VERSION} (could not check — offline or rate-limited)")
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
                        f'Update available: v{safe_tag} (installed v{C.VERSION}) · '
                        f'<a href="{safe_url}" style="color: {T.PINK_HI};">Open release</a>'
                    )
                else:
                    self.upd_lbl.setText(f"Update available: v{tag} (installed v{C.VERSION})")
                self.toast.show_message(f"New version v{tag} available on GitHub Releases!", "#86efac", 5000)
            else:
                self.upd_lbl.setText(f"Up to date (v{C.VERSION})")
                self.toast.show_message(f"You are on the latest version (v{C.VERSION})", T.TEXT, 2500)

        w.done.connect(on_done)
        w.start()

    def _on_mode(self, mode: int) -> None:
        self.engine.send("pitch_mode", float(mode))
        if mode != C.PITCH_AUTO:
            self._calib_end_t = 0.0
        self._update_mode_ui()
        self._schedule_save()

    def _update_mode_ui(self) -> None:
        mode = self.mode.value()
        self.rows["target_hz"].setVisible(mode == C.PITCH_AUTO)
        self.rows["pitch_st"].setVisible(mode == C.PITCH_FIXED)
        if "intonation" in self.rows:
            self.rows["intonation"].setEnabled(mode == C.PITCH_AUTO)
        if "max_st" in self.rows:
            self.rows["max_st"].setEnabled(mode == C.PITCH_AUTO)
        self.graph.target = self.rows["target_hz"].value() if mode == C.PITCH_AUTO else None
        self.graph.update()
        self.persona_tab.set_target_hz_hint(self.rows["target_hz"].value())
        if mode == C.PITCH_AUTO:
            hint = (f"Your average pitch is moved to ≈{self.rows['target_hz'].value():.0f} Hz "
                    f"(up to ±{self.rows['max_st'].value():.1f} semitones); speech melody is kept natural.")
        elif mode == C.PITCH_FIXED:
            val = self.rows["pitch_st"].value()
            verb = "lowered" if val < 0 else "raised"
            hint = f"Pitch is always {verb} by {abs(val):.1f} semitones."
        else:
            hint = ("Pitch and key stay untouched – only the timbre changes (phase-exact True-Envelope Cepstral engine, "
                    "ideal for singing along to music).")
        self.mode_hint.setText(hint)

    def _on_adapt(self, on: bool) -> None:
        self._send_flag("auto_formant", on)
        if not on:
            self._calib_end_t = 0.0
        self.toast.show_message("Adapting to your voice" if on else "Using fixed preset amounts", T.TEXT, 1600)

    def _on_neural(self, on: bool) -> None:
        self._send_flag("neural_polish", on)
        if on and self._np_unavailable:
            self._np_warn_ts = time.monotonic()
            self.toast.show_message("Neural Polish unavailable – using pure DSP", T.AMBER, 3000)
        else:
            self.toast.show_message(
                "Hybrid DSP + Neural Polish on (+40 ms)" if on else "Pure DSP mode (lowest latency)",
                T.PINK_HI if on else T.TEXT, 1800)

    def _on_autogate(self, on: bool) -> None:
        self.rows["gate"].setEnabled(not on)
        self._send_flag("auto_gate", on)

    def _send_flag(self, key: str, on: bool) -> None:
        self.engine.send(key, 1.0 if on else 0.0)
        self._schedule_save()

    def _on_bypass(self, on: bool) -> None:
        self.engine.send("bypass", 1.0 if on else 0.0)
        if self.tray:
            self.tray_bypass.setChecked(on)
        self.toast.show_message("Bypass on – you hear your real voice" if on else "Bypass off", T.AMBER if on else T.TEXT,
                                1400)

    def _on_monitor(self, on: bool) -> None:
        self.engine.send("mon_enable", 1.0 if on else 0.0)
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
        self.cfg["f0_est"] = 0.0
        self.cfg["timbre_est"] = 0.0
        self.cfg["h12_est"] = None
        self.cfg["profile_conf"] = 0.0
        self._calib_vbins = 0
        self._awaiting_relearn_epoch = self._last_rep + 1
        self._calib_end_t = time.monotonic() + 4.5
        self.manual_relearn_t = time.monotonic()
        self.engine.send("relearn", 1.0)
        self._update_profile({})
        self.toast.show_message("Say clearly: “ah… ee… oo…” (3 s)", T.PINK_HI, 4500)
        self._schedule_save()

    # ================================================================== devices
    def _on_combo_popup(self) -> None:
        if not self.demo and self.state in ("stopped", "error"):
            self._refresh_devices(force=True)

    def _refresh_devices(self, force: bool = False) -> None:
        if self.demo:
            self.sources = [("demo_mic", "USB Studio Microphone")]
            self.sinks = [("demo_out", "Studio Headphones")]
        else:
            self.sources = audio.list_devices("sources", force=force)
            self.sinks = audio.list_devices("sinks", force=(False if C.IS_WIN else force))
            if C.IS_WIN and hasattr(self, "vmic_lbl"):
                self.vmic_lbl.setText(audio.virtual_mic_display_name(force=False))
        self._fill(self.in_combo, self.sources, self.cfg["input_device"],
                   "" if self.demo else audio.default_device("sources"))
        self._fill(self.mon_combo, self.sinks, self.cfg["monitor_device"],
                   "" if self.demo else audio.default_device("sinks"))
        if not self.sources:
            self.toast.show_message("No microphone found – plug one in and press ⟳", T.AMBER, 5000)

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
        self.cfg["input_device"] = self._sel(self.in_combo, self.sources) or self.cfg["input_device"]
        self.cfg["monitor_device"] = self._sel(self.mon_combo, self.sinks) or self.cfg["monitor_device"]
        self._schedule_save()
        if self.state in ("starting", "live"):
            self.restart()

    def _on_audio_option_changed(self) -> None:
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
            virtual_names = {C.VIRTUAL_MIC, C.VIRTUAL_SINK, f"{C.VIRTUAL_SINK}.monitor", C.ECHO_MIC}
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
                    audio.ensure_no_feedback(real_mic)
                    QTimer.singleShot(300, lambda m=real_mic: self._guard_no_feedback(m))
                elif not current:
                    self.toast.show_message("Could not read current default mic – keeping it unchanged", T.AMBER)
                elif current == C.VIRTUAL_MIC:
                    if self.prev_default_source:
                        real_mic = self._sel(self.in_combo, self.sources) or self.prev_default_source
                        audio.ensure_no_feedback(real_mic)
                        QTimer.singleShot(300, lambda m=real_mic: self._guard_no_feedback(m))
                    else:
                        self.toast.show_message(
                            "Virtual mic is already the system default (no previous mic saved)", T.AMBER)
                else:
                    self.toast.show_message(f"Default mic is a virtual device ({current}) – keeping it unchanged", T.AMBER)
            elif not enable and self.prev_default_source:
                if current == C.VIRTUAL_MIC and self.prev_default_source not in virtual_names:
                    audio.set_default_source(self.prev_default_source)
                self.prev_default_source = None
                self.cfg["prev_default_source"] = ""
                self._save_prev_default_source("")
        except Exception as exc:
            self.toast.show_message(f"Could not change the default mic: {exc}", T.AMBER)

    def _guard_no_feedback(self, real_mic: str) -> None:
        if self.demo or C.IS_WIN or self.state not in ("starting", "live"):
            return
        audio.ensure_no_feedback(real_mic)

    def _on_tray_toggle(self, on: bool) -> None:
        if on and not self.tray:
            self._tray()
        if self.tray:
            self.tray.setVisible(on)
        elif on:
            self.toast.show_message("System tray is unavailable on this desktop", T.AMBER)
        self._schedule_save()

    # ================================================================== engine lifecycle (serialized async)
    def toggle(self) -> None:
        if self.state in ("starting", "live"):
            self.stop()
        elif self.state != "stopping":
            self.start()

    def start(self) -> None:
        if self.quitting:
            return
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
            self._close_echo_async()
            if self.prev_default_source:
                self._apply_default_mic(False)
            hint = "Re-extract the release archive." if C.IS_WIN else "Run ./build.sh"
            QMessageBox.critical(self, C.APP_NAME, f"The audio engine is missing:\n{C.ENGINE_BIN}\n\n{hint}")
            self._set_state("error", "Audio engine binary missing")
            return
        mic = self._sel(self.in_combo, self.sources)
        if not mic:
            self._refresh_devices()
            mic = self._sel(self.in_combo, self.sources)
        if not mic:
            self._close_echo_async()
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._set_state("error", "No microphone selected")
            return
        if audio.is_own_virtual_mic(mic):
            self._close_echo_async()
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._set_state("error", "Cannot capture our own virtual microphone (would cause feedback)")
            return

        want_echo = self.echo_toggle.toggle.isChecked()
        self.errors.clear()
        self._lifecycle_busy = True
        self._desired_state = None
        self._set_state("starting")

        def prepare():
            warn_msg = ""
            if C.IS_WIN:
                out_dev = audio.find_vbcable_sink(force=True)
                if not out_dev:
                    return None, "Virtual audio driver not found – install VB-Cable or Virtual-Audio-Driver", ""
                return (mic, out_dev, ["1"] if want_echo else ["0"]), "", ""
            if not want_echo:
                self.echo.close()
            if not self.vmic.ensure():
                self.echo.close()
                return None, "Could not create the virtual microphone – is PipeWire running?", ""
            out_dev = C.VIRTUAL_SINK
            in_dev = mic
            if want_echo:
                if self.echo.ensure(mic):
                    in_dev = C.ECHO_MIC
                else:
                    warn_msg = "Echo cancellation unavailable – using raw microphone"
            return (in_dev, out_dev, []), "", warn_msg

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
            if self._desired_state == "restart":
                self._desired_state = None
                self._set_state("stopped")
                self.start()
                return
            if self.state != "starting":
                return
            if exc is not None or not res:
                self._close_echo_async()
                if self.prev_default_source:
                    self._apply_default_mic(False)
                self._set_state("error", f"Could not prepare audio devices: {exc}")
                return
            devs, err_msg, warn_msg = res
            if warn_msg:
                self.toast.show_message(warn_msg, T.AMBER, 5000)
            if err_msg or not devs:
                self._close_echo_async()
                if self.prev_default_source:
                    self._apply_default_mic(False)
                self._set_state("error", err_msg or "Failed to prepare audio engine")
                return
            in_dev, out_dev, echo_arg = devs
            # Build CLI args fresh on the GUI thread so any edits during "starting" are preserved
            low_lat = self.lowlat.toggle.isChecked()
            mon = self._sel(self.mon_combo, self.sinks)
            params = self.engine_params()
            f0_init = float(self.cfg["f0_est"])
            timbre_init = float(self.cfg["timbre_est"])
            conf_init = float(self.cfg.get("profile_conf", 0.0))
            h12_init = self.cfg.get("h12_est")
            rvc_armed = self.persona_tab.enable_row.toggle.isChecked()
            rvc_paths = self.persona_tab.active_paths_tuple() if rvc_armed else ("", "", "", "")
            args = [
                "--in", in_dev, "--out", out_dev, "--low-latency", "1" if low_lat else "0",
                "--f0-init", f"{f0_init:.2f}", "--timbre-init", f"{timbre_init:.1f}",
                "--conf-init", f"{conf_init:.2f}",
            ]
            if h12_init is not None and not isinstance(h12_init, bool) and math.isfinite(float(h12_init)):
                args += ["--h12-init", f"{float(h12_init):.1f}"]
            if echo_arg:
                args += ["--echo-cancel", echo_arg[0]]
            if mon:
                args += ["--mon", mon]
            v_p, c_p, f_p, i_p = rvc_paths
            if v_p and c_p:
                args += ["--rvc-voice", v_p, "--rvc-vec", c_p]
                if f_p:
                    args += ["--rvc-fcpe", f_p]
                if i_p:
                    args += ["--rvc-index", i_p]
            for k, v in params.items():
                args += ["--set", f"{k}={v:.6f}"]
            try:
                self.engine.start(args)
                if v_p and c_p:
                    self.persona_tab.mark_cli_loaded()
            except OSError as oexc:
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
                self._reset_engine_state()
                self._set_state("stopped")
                self.start()
                return
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._reset_engine_state()
            self._set_state("stopped")

        w.done.connect(on_stopped)
        w.start()

    def stop(self) -> None:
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
        if proc is None and self.state == "stopped" and not self.echo.active:
            if self.prev_default_source:
                self._apply_default_mic(False)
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
        if C.IS_WIN:
            self.echo.set_win_active(info.get("aec") == "1")
            if self.echo_toggle.toggle.isChecked() and not self.echo.active:
                self.toast.show_message("Echo cancellation unavailable – using raw microphone", T.AMBER, 5000)
        lat = info.get("latency_ms")
        try:
            extra = 10.0 if (not C.IS_WIN and self.echo.active) else 0.0
            self.lat_lbl.setText(f"≈ {float(lat) + extra:.0f} ms latency")
        except (TypeError, ValueError):
            self.lat_lbl.setText(f"≈ {lat or '?'} ms latency")
        self._set_state("live")
        if self.defmic.toggle.isChecked():
            self._apply_default_mic(True)

    def _on_error(self, proc, msg: str) -> None:
        if proc is self.engine.proc:
            self.errors.append(msg)

    def _on_exit(self, proc, rc: int) -> None:
        if self.state not in ("starting", "live") or proc is not self.engine.proc:
            return
        self._cancel_recording()
        self.engine.detach()
        self._close_echo_async()
        if self.prev_default_source:
            self._apply_default_mic(False)
        msg = self.errors[-1] if self.errors else f"The audio engine stopped unexpectedly (code {rc})."
        self._set_state("error", msg)

    def _reset_engine_state(self) -> None:
        self.last_sw_count = 0
        self._last_rep = 0
        self._awaiting_relearn_epoch = None
        self._calib_end_t = 0.0
        self._np_state = 0
        self._np_unavailable = False
        self._rvc_active_state = 0

    def _set_state(self, state: str, detail: str = "") -> None:
        self.state = state
        self.power.set_state("starting" if state == "stopping" else state)
        live = state == "live"
        titles = {"stopped": ("Ready", "Press the button to start", T.TEXT),
                  "starting": ("Starting…", "Opening microphone and virtual mic", T.AMBER),
                  "stopping": ("Stopping…", "Closing audio streams cleanly", T.AMBER),
                  "live": ("Live", "Select the virtual mic in Discord, OBS, your browser…", "#86efac"),
                  "error": ("Error", detail, "#fca5a5")}
        t, d, col = titles[state]
        self.status_title.setText(t)
        self.status_title.setStyleSheet(f"color: {col};")
        self.status_detail.setText(detail or d)
        self.graph.set_live(live)
        self._sync_tray_state()
        if self.tray:
            self.tray.setToolTip(f"{C.APP_NAME} – {t}")
        if not live:
            self._reset_engine_state()
            self.in_meter.reset()
            self.out_meter.reset()
            self.in_db.setText("–")
            self.out_db.setText("–")
            self.gate_lbl.setText("")
            self.level_hint.setText("")
            self.power.set_level(0.0)
            self.res_bar.set_values(float(self.cfg.get("timbre_est", 0.0)), 0.0, 0.0)
            self.persona_tab.update_telemetry({}, False)
            if state not in ("starting", "stopping"):
                self.lat_lbl.setText("")
        else:
            self._refresh_hero_status()
        if state == "error":
            self.toast.show_message(detail, T.RED, 6000)
        self._update_profile({})

    # ================================================================== telemetry
    def _on_meter(self, proc, m: dict) -> None:
        if proc is not self.engine.proc and not self.demo:
            return
        if self.state != "live":
            return
        g = m.get
        in_db, out_db, peak = g("in", -90), g("out", -90), g("peak", -90)
        gthr = g("gthr", -90)
        self.in_meter.set(in_db, in_db + 3, gthr if self.autogate.toggle.isChecked() or gthr > -89 else None)
        self.out_meter.set(out_db, peak)
        self.in_db.setText(f"{in_db:.0f} dB" if in_db > -89 else "–")
        self.out_db.setText(f"{out_db:.0f} dB" if out_db > -89 else "–")
        self.power.set_level((out_db + 50) / 40)
        lat = g("lat", 0.0)
        if math.isfinite(lat) and lat > 0:
            if not C.IS_WIN and self.echo.active:
                lat += 10.0
            txt = f"≈ {lat:.0f} ms latency"
            if self.lat_lbl.text() != txt:
                self.lat_lbl.setText(txt)
        np_raw = g("np", 0.0)
        np_st = int(np_raw) if math.isfinite(np_raw) else 0
        if np_st == -1:
            self._np_unavailable = True
            if self._np_state != -1 and self.neural_toggle.toggle.isChecked():
                if time.monotonic() - self._np_warn_ts > 2.0:
                    self.toast.show_message("Neural Polish unavailable – using pure DSP", T.AMBER, 3500)
        elif np_st == 1:
            self._np_unavailable = False
        prev_np = self._np_state
        self._np_state = np_st
        rvc_raw = g("rvc", 0.0)
        rvc_st = int(rvc_raw) if math.isfinite(rvc_raw) else 0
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
        voiced = g("gate", 0) > 0.5
        self.gate_lbl.setText(
            ("●  voice detected" if voiced else "○  silence – gate closed")
            + f"   ·   noise {g('noise', -90):.0f} dB   ·   level {g('lvl', 0):+.1f} dB")
        self.gate_lbl.setStyleSheet(f"color: {'#86efac' if voiced else T.MUTED};")

        pready = g("pready", 0.0)
        sw_raw = g("sw", 0.0)
        vb_raw = g("vbins", 0.0)
        rep_raw = g("rep", 0.0)
        sw_count = int(sw_raw) if math.isfinite(sw_raw) else self.last_sw_count
        vbins = int(vb_raw) if math.isfinite(vb_raw) else 0
        rep = int(rep_raw) if math.isfinite(rep_raw) else self._last_rep
        self._last_rep = rep
        if self._awaiting_relearn_epoch is not None:
            if rep >= self._awaiting_relearn_epoch:
                self._awaiting_relearn_epoch = None
        awaiting_reset = self._awaiting_relearn_epoch is not None
        conf = float(g("conf", 0.0))
        if not math.isfinite(conf):
            conf = 0.0
        if sw_count > self.last_sw_count and time.monotonic() - self.manual_relearn_t > 3:
            self.toast.show_message("New voice detected – adapting…", T.PINK_HI)
        self.last_sw_count = sw_count
        if self._calib_end_t > 0.0 and not awaiting_reset:
            self._calib_vbins = max(self._calib_vbins, vbins)
            if (pready > 0.5 and self._calib_vbins >= 3) or time.monotonic() >= self._calib_end_t:
                self._calib_end_t = 0.0
                if pready > 0.5 and self._calib_vbins >= 1:
                    self.toast.show_message(
                        f"Voice calibrated ({self._calib_vbins}/4 vowel shapes)", "#86efac", 3000)
                else:
                    self.toast.show_message("Calibration timed out – try speaking louder", T.AMBER, 3500)

        now = time.monotonic()
        if now - self.last_info_t > 0.25:
            self.last_info_t = now
            if peak > -1.0:
                self.level_hint.setText("Output is hitting the limiter – lower Mic gain.")
            elif in_db < -52 and voiced:
                self.level_hint.setText("Mic level is very low – raise Mic gain or move closer.")
            else:
                self.level_hint.setText("")
            self._update_profile({} if awaiting_reset else m)
            # Only persist profile values once confidence is genuinely solid (avoids saving transient spikes)
            if not self.demo and not awaiting_reset:
                changed = False
                tprog = float(g("tprog", 0.0))
                if not math.isfinite(tprog):
                    tprog = 0.0
                f0e = float(g("f0est", 0.0))
                tim = float(g("timbre", 0.0))
                h12 = float(g("h12", 0.0))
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
        self.p_val.setText(f"{f0e:.0f} Hz" if f0e > 0 else "–")
        self.t_val.setText(f"{tim:.0f} Hz" if tim > 0 else "–")
        if f0e > 0:
            pw = pitch_word(f0e)
            if live and mode == C.PITCH_FIXED:
                self.p_word.setText(f"{pw} · paused (fixed shift)")
            elif live and mode == C.PITCH_OFF:
                self.p_word.setText(f"{pw} · paused (singing mode)")
            else:
                self.p_word.setText(pw)
        elif not live:
            self.p_word.setText("not learned yet")
        elif mode == C.PITCH_FIXED:
            self.p_word.setText("paused (fixed shift)")
        elif mode == C.PITCH_OFF:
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

    # ================================================================== test recording
    def _is_playing(self) -> bool:
        if C.IS_WIN:
            return self._win_playing
        return self.play_proc is not None and self.play_proc.poll() is None

    def _reset_play_buttons(self) -> None:
        self.win_play_end_timer.stop()
        self._win_playing = False
        self._playing_dry = None
        if hasattr(self, "play_btn"):
            self.play_btn.setText("▶  Play changed")
        if hasattr(self, "play_dry_btn"):
            self.play_dry_btn.setText("▶  Play original")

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
        cancelled_path = self.last_recording if self.rec_win_active else None
        cancelled_dry = self.last_dry_recording if self.rec_win_active else None
        if self.rec_win_active:
            self.engine.send_line("record_stop")
            self.rec_win_active = False
        if was_win_rec and cancelled_path is not None:
            for cp in (cancelled_path, cancelled_dry):
                if cp is not None:
                    if cp not in self._pending_unlinks:
                        self._pending_unlinks.append(cp)
                    QTimer.singleShot(300, lambda p=cp: self._unlink_with_retry(p, 1))
        if cancelled_path is not None and hasattr(self, "_prev_recording"):
            self.last_recording = self._prev_recording
            self._prev_recording = None
        if cancelled_dry is not None and hasattr(self, "_prev_dry_recording"):
            self.last_dry_recording = self._prev_dry_recording
            self._prev_dry_recording = None
        if hasattr(self, "rec_btn"):
            self.rec_btn.setText(f"⏺  Record {C.RECORD_SECONDS} s")
            self.rec_btn.setObjectName("Primary")
            self.rec_btn.setStyle(self.rec_btn.style())
        if hasattr(self, "rec_lbl"):
            self.rec_lbl.setText(f"Recordings are saved in {C.RECORD_DIR}")

    def record_sample(self) -> None:
        self._stop_playback()
        if self.rec_win_active:
            # Clicking active Record button stops & finalizes early
            self.rec_left = 0
            self._rec_tick()
            return
        if self._file_worker and self._file_worker.isRunning():
            self.toast.show_message("Wait for audio file processing to finish", T.AMBER)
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
        # Atomic simultaneous sample-aligned wet + dry in-engine WAV capture (zero 1-block skew)
        self.engine.send_line(f"record_pair {path}|{dry_path}")
        self.rec_win_active = True
        self._prev_recording = self.last_recording
        self._prev_dry_recording = self.last_dry_recording
        self.last_recording = path
        self.last_dry_recording = dry_path
        self.rec_left = C.RECORD_SECONDS
        self.rec_btn.setObjectName("Danger")
        self.rec_btn.setStyle(self.rec_btn.style())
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
        self._prev_recording = None
        self._prev_dry_recording = None
        self.rec_btn.setText(f"⏺  Record {C.RECORD_SECONDS} s")
        self.rec_btn.setObjectName("Primary")
        self.rec_btn.setStyle(self.rec_btn.style())
        self.rec_lbl.setText(f"Finalizing {self.last_recording.name}…")
        self.win_play_timer.start()

    @staticmethod
    def _wav_duration_ms(path: Path) -> int:
        try:
            with wave.open(str(path), "rb") as wf:
                sr = wf.getframerate()
                nf = wf.getnframes()
                if sr > 0 and nf > 0:
                    return max(500, min(600_000, int(1000.0 * nf / sr) + 350))
        except Exception:
            pass
        return 10_000

    def play_sample(self, auto_play: bool = False, dry: bool = False) -> bool:
        if not auto_play and self.rec_win_active:
            self.toast.show_message("Wait for the recording to finish", T.AMBER)
            return False
        if not auto_play and self._is_playing() and self._playing_dry == dry:
            self._stop_playback()
            return False
        self._stop_playback()
        target = self.last_dry_recording if dry else self.last_recording
        if not target or not target.exists():
            if auto_play:
                self.rec_lbl.setText("Recording failed – no audio was saved")
                self.toast.show_message("Recording failed – no audio was saved", T.RED, 3500)
                return False
            pat = "sample-*-original.wav" if dry else "sample-*.wav"
            files = sorted(
                p for p in (C.RECORD_DIR.glob(pat) if C.RECORD_DIR.exists() else [])
                if p not in self._pending_unlinks and (dry or not p.name.endswith("-original.wav"))
            )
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
        if C.IS_WIN:
            try:
                import winsound
                winsound.PlaySound(
                    str(target),
                    winsound.SND_FILENAME | winsound.SND_ASYNC | winsound.SND_NODEFAULT,
                )
                self._win_playing = True
                self._playing_dry = dry
                if dry:
                    self.play_dry_btn.setText("⏹  Stop")
                else:
                    self.play_btn.setText("⏹  Stop")
                self.win_play_end_timer.start(self._wav_duration_ms(target))
                if auto_play and self.last_recording and self.last_recording.exists():
                    self.rec_lbl.setText(f"Saved {self.last_recording.name} (+ original) – playing back changed voice")
                return True
            except Exception as exc:
                if auto_play and self.last_recording and self.last_recording.exists():
                    self.rec_lbl.setText(f"Saved {self.last_recording.name} (+ original)")
                self.toast.show_message(f"Playback failed: {exc}", T.RED)
                return False
        args = ["pw-play"]
        mon = self._sel(self.mon_combo, self.sinks)
        if mon:
            args += ["--target", mon]
        try:
            proc = subprocess.Popen(args + [str(target)], stdout=subprocess.DEVNULL,
                                    stderr=subprocess.DEVNULL, preexec_fn=audio.set_pdeathsig)
            self.play_proc = proc
            self._playing_dry = dry
            if dry:
                self.play_dry_btn.setText("⏹  Stop")
            else:
                self.play_btn.setText("⏹  Stop")
            if auto_play and self.last_recording and self.last_recording.exists():
                self.rec_lbl.setText(f"Saved {self.last_recording.name} (+ original) – playing back changed voice")
            QTimer.singleShot(250, lambda p=proc: self._poll_play_proc(p))
            return True
        except FileNotFoundError:
            if auto_play and self.last_recording and self.last_recording.exists():
                self.rec_lbl.setText(f"Saved {self.last_recording.name} (+ original)")
            self.toast.show_message("pw-play is not installed", T.RED)
            return False
        except OSError as exc:
            if auto_play and self.last_recording and self.last_recording.exists():
                self.rec_lbl.setText(f"Saved {self.last_recording.name} (+ original)")
            self.toast.show_message(f"Could not start playback: {exc}", T.RED)
            return False

    def _poll_play_proc(self, proc: subprocess.Popen) -> None:
        if proc is not self.play_proc or self.quitting:
            return
        if proc.poll() is not None:
            self.play_proc = None
            self._reset_play_buttons()
        else:
            QTimer.singleShot(250, lambda p=proc: self._poll_play_proc(p))

    def process_audio_file(self) -> None:
        """Process any .wav / .mp3 / .flac audio file offline with current settings (Pure DSP or Persona)."""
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
        src_str, _ = QFileDialog.getOpenFileName(
            self, "Select Audio File to Test", str(Path.home()),
            "Audio Files (*.wav *.mp3 *.flac *.ogg *.m4a);;All Files (*)",
        )
        if not src_str:
            return
        src = Path(src_str)
        try:
            C.RECORD_DIR.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            self.toast.show_message(f"Could not create output folder: {exc}", T.RED)
            return
        safe_stem = "".join(ch if ch.isalnum() or ch in "._-" else "_" for ch in src.stem)[:60] or "audio"
        stamp = datetime.now().strftime("%H%M%S-%f")[:-3]
        out_wav = C.RECORD_DIR / f"test-{safe_stem}-{stamp}.wav"
        orig_wav = C.RECORD_DIR / f"test-{safe_stem}-{stamp}-original.wav"
        params = self.engine_params()
        params["bypass"] = 0.0
        rvc_armed = self.persona_tab.enable_row.toggle.isChecked()
        rvc_paths = self.persona_tab.active_paths_tuple() if rvc_armed else ("", "", "", "")
        low_lat = self.lowlat.toggle.isChecked()

        self.test_file_btn.setEnabled(False)
        self.rec_btn.setEnabled(False)
        self.rec_lbl.setText(f"Processing {src.name} offline…")

        def _run_cancellable(cmd: list[str], capture_err: bool = True, is_engine: bool = False) -> tuple[int, str]:
            with self._file_proc_lock:
                if self.quitting:
                    raise InterruptedError("cancelled")
                proc = subprocess.Popen(
                    cmd,
                    stdout=subprocess.DEVNULL,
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
                fi = Path(td) / "in.f32"
                fo = Path(td) / "out.f32"
                tmp_orig = Path(td) / "orig.wav"
                tmp_out = Path(td) / "out.wav"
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
                # Stage time-aligned original WAV inside temp dir so failures never leave orphan files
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

                # Append 0.6 s trailing silence so full latency (including 240 ms RVC chunks) flushes cleanly
                with open(fi, "ab") as fp:
                    fp.write(b"\x00" * (4 * 28800))

                cmd = [str(C.ENGINE_BIN), "--offline", str(fi), str(fo), "--low-latency", "1" if low_lat else "0"]
                v_p, c_p, f_p, i_p = rvc_paths
                if v_p and c_p:
                    cmd += ["--rvc-voice", v_p, "--rvc-vec", c_p]
                    if f_p:
                        cmd += ["--rvc-fcpe", f_p]
                    if i_p:
                        cmd += ["--rvc-index", i_p]
                for k, v in params.items():
                    cmd += ["--set", f"{k}={v:.6f}"]
                rc, err_txt = _run_cancellable(cmd, is_engine=True)
                if rc != 0:
                    raise RuntimeError(err_txt.strip() or f"engine exited with {rc}")
                kv = dict(tok.split("=", 1) for tok in err_txt.split() if "=" in tok)
                lat = int(kv.get("latency_samples", 0))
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
                shutil.copy2(tmp_orig, orig_wav)
                shutil.copy2(tmp_out, out_wav)
            return out_wav, orig_wav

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
            if exc is not None or not res:
                self.rec_lbl.setText(f"File processing failed: {exc}")
                self.toast.show_message(f"File test failed: {exc}", T.RED, 5000)
                return
            if self.rec_win_active:
                return
            path_out, path_orig = res
            self.last_recording = path_out
            self.last_dry_recording = path_orig
            self.rec_lbl.setText(f"Processed {path_out.name} (+ original)")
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

    # ================================================================== demo (screenshots)
    def _start_demo(self) -> None:
        self.state = "stopped"
        self._set_state("live")
        self.lat_lbl.setText("≈ 103 ms latency")
        self.demo_t0 = time.monotonic()
        self.demo_timer = QTimer(self, interval=43)
        self.demo_timer.timeout.connect(self._demo_tick)
        self.demo_timer.start()
        self._reset_demo_history()

    def _reset_demo_history(self) -> None:
        self.graph.points.clear()
        now = time.monotonic()
        masc = self.voice_mode_seg.value() == C.MODE_MASC
        st = -9.0 if masc else 7.6
        for i in range(240):
            t = now - 10 + i * 10 / 240
            f_in = self._demo_f0(t - now + 30, masc)
            self.graph.points.append((t, f_in, f_in * 2 ** (st / 12) if f_in else 0.0))

    @staticmethod
    def _demo_f0(t: float, masc: bool = False) -> float:
        phrase = (t % 2.6)
        if phrase > 1.9 or (0.8 < phrase < 0.92):
            return 0.0
        base = 206.0 if masc else 112.0
        return base * (1 + 0.10 * math.sin(t * 5.1) + 0.05 * math.sin(t * 13.7)) * (1.06 - 0.05 * phrase)

    def _demo_tick(self) -> None:
        t = time.monotonic() - self.demo_t0 + 30
        masc = self.voice_mode_seg.value() == C.MODE_MASC
        f0 = self._demo_f0(t, masc)
        voiced = f0 > 0
        self._on_meter(None, {
            "in": -24 + random.uniform(-3, 3) if voiced else -63, "out": -19 + random.uniform(-3, 2) if voiced else -95,
            "peak": -7 + random.uniform(-2, 1) if voiced else -90, "gate": 1.0 if voiced else 0.0, "f0": f0,
            "f0est": 206.3 if masc else 112.4, "st": -9.0 if masc else 8.0, "pready": 1, "pprog": 1,
            "formant": 0.82 if masc else 1.19, "timbre": 1413 if masc else 1239, "tprog": 1,
            "gthr": -51, "noise": -63, "lvl": 3.2 if masc else 4.5, "ct": -0.3 if masc else 0.4,
            "h1": -1.2 if masc else 1.4, "lat": 48 if self.mode.value() == C.PITCH_OFF else 98,
            "bk": 0 if self.mode.value() == C.PITCH_OFF else 1, "vbins": 4, "sw": 0, "h12": 6.0, "conf": 1.0,
            "np": 0, "f1": 490 if masc else 610, "f2": 1480 if masc else 1840, "dn": 0.0,
            "rvc": 0, "rvc_ms": 0.0, "rvc_ep": 0, "rvc_sr": 0})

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
        self.autostart_timer.stop()
        self.win_play_timer.stop()
        self.win_play_end_timer.stop()
        self.save_timer.stop()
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
                wk.setParent(None)
        self.save_config()
        self._cancel_recording()
        self._stop_playback()
        fallback_mic = self.prev_default_source or self._sel(self.in_combo, self.sources)
        if self.prev_default_source:
            self._apply_default_mic(False)
        elif not C.IS_WIN and not self.demo:
            # Recover gracefully if a previous crash left VIRTUAL_MIC as system default
            try:
                if audio.default_device("sources") == C.VIRTUAL_MIC and fallback_mic:
                    audio.set_default_source(fallback_mic)
            except Exception:
                pass
        self.engine.stop()
        self._flush_pending_unlinks()
        self.echo.close()
        if not C.IS_WIN and not self.demo:
            moved = audio.detach_virtual_clients(fallback_mic or "")
            if moved > 0:
                time.sleep(0.2)  # let PipeWire finish relinking VRChat/Discord/OBS before destroying virtual mic
        self.vmic.close()
        if self.tray:
            self.tray.hide()

    def resizeEvent(self, e) -> None:
        super().resizeEvent(e)
        if self.toast.isVisible():
            self.toast.reposition()
