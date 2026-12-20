"""Main window of the N3K0 Voice Changer."""
from __future__ import annotations

import math
import os
import random
import signal
import subprocess
import time
from datetime import datetime

from PySide6.QtCore import QByteArray, QPoint, QSize, Qt, QTimer
from PySide6.QtGui import QAction, QCloseEvent, QIcon, QKeySequence, QShortcut
from PySide6.QtWidgets import (QAbstractButton, QApplication, QComboBox, QGridLayout, QHBoxLayout, QMainWindow, QMenu,
                               QMessageBox, QPushButton, QScrollArea, QSizePolicy, QSystemTrayIcon, QTabWidget,
                               QVBoxLayout, QWidget)

from . import audio
from . import config as C
from . import theme as T
from .widgets import (Backdrop, Card, LevelMeter, Logo, ParamRow, PitchGraph, PowerButton, PresetCard, Segmented,
                      ThinBar, Toast, ToggleRow, label)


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
        self.rec_proc: subprocess.Popen | None = None
        self.rec_win_active = False
        self._pending_unlinks: list = []
        self.play_proc: subprocess.Popen | None = None
        self.last_recording = None
        self.rec_left = 0
        self.last_sw_count = 0
        self._last_rep = 0
        self._awaiting_relearn_epoch: int | None = None
        self._calib_end_t = 0.0
        self._calib_vbins = 0
        self._np_state = 0
        self._np_unavailable = False
        self._np_warn_ts = 0.0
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
            self.resize(1320, 960)

        if demo:
            self._start_demo()
        else:
            if not C.IS_WIN and self.prev_default_source and audio.default_device("sources") == C.VIRTUAL_MIC:
                try:
                    audio.set_default_source(self.prev_default_source)
                except Exception:
                    pass
                self.prev_default_source = None
                self.cfg["prev_default_source"] = ""
                self._save_prev_default_source("")
            if not self.vmic.ensure():
                msg = ("VB-Cable not found. Install it from vb-audio.com/Cable and restart the app."
                       if C.IS_WIN else "Could not create the virtual microphone (pw-loopback).")
                self.toast.show_message(msg, T.RED, 7000)
            if self.cfg["autostart"]:
                self.autostart_timer.start()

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
        tcol.addWidget(label(C.APP_NAME, "AppTitle"))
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
        ver = label(f"v{C.VERSION}", "Faint")
        top.addWidget(ver)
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
        left_scroll = self._scroll(left_w)
        left_scroll.setFixedWidth(486)
        cols.addWidget(left_scroll)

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
        mic_row.addWidget(label(f"🎤 {C.VIRTUAL_MIC_DESC}", "MicName", wrap=True), 1)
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
        right = QVBoxLayout()
        right.setSpacing(16)
        cols.addLayout(right, 1)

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
        right.addWidget(prof)

        tabs_card = Card()
        self.tabs = QTabWidget()
        self.tabs.setDocumentMode(True)
        self.tabs.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.tabs.addTab(self._tab_devices(), "Devices")
        self.tabs.addTab(self._tab_character(), "Character")
        self.tabs.addTab(self._tab_tone(), "Tone")
        self.tabs.addTab(self._tab_dynamics(), "Dynamics")
        self.tabs.addTab(self._tab_test(), "Test recording")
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
        self.in_combo = QComboBox()
        self.in_combo.activated.connect(lambda _i: self._devices_changed())
        g.addWidget(self.in_combo, 0, 1)
        refresh = QPushButton("⟳")
        refresh.setToolTip("Rescan audio devices")
        refresh.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        refresh.clicked.connect(lambda: self._refresh_devices(force=True))
        g.addWidget(refresh, 0, 2)
        g.addWidget(label("Hear myself on", "Muted"), 1, 0)
        self.mon_combo = QComboBox()
        self.mon_combo.activated.connect(lambda _i: self._devices_changed())
        g.addWidget(self.mon_combo, 1, 1, 1, 2)
        g.setColumnStretch(1, 1)
        lay.addLayout(g)
        self.mon_toggle = ToggleRow("Hear myself (M)",
                                    "Use headphones. A short delay is normal for this kind of effect.", False)
        self.mon_toggle.toggle.toggled.connect(self._on_monitor)
        lay.addWidget(self.mon_toggle)
        lay.addWidget(self._param_row("mon_gain"))
        self.lowlat = ToggleRow("Low latency mode", "About 88 ms instead of 103 ms (speech), with slightly less "
                                "robust pitch tracking.", False)
        self.lowlat.toggle.toggled.connect(lambda _v: self._devices_changed())
        lay.addWidget(self.lowlat)
        echo_tip = ("Removes games, videos and calls from your mic via WebRTC AEC3 (≈+10 ms)."
                    if C.IS_WIN else
                    "Removes games, videos and calls from your mic via PipeWire WebRTC (≈+10 ms).")
        self.echo_toggle = ToggleRow("Echo cancellation (ignore PC audio)", echo_tip, False)
        self.echo_toggle.toggle.toggled.connect(lambda _v: self._devices_changed())
        lay.addWidget(self.echo_toggle)
        self.defmic = ToggleRow("Make it the system default mic while live",
                                "Apps that use the default microphone pick up the changed voice automatically.",
                                False)
        self.defmic.toggle.toggled.connect(self._on_default_mic)
        if C.IS_WIN:
            self.defmic.setVisible(False)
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
        lay.addWidget(label("Record a few sentences through the virtual mic and listen back – the most honest way "
                            "to judge how you sound (no monitoring delay to confuse you).", "Muted", wrap=True))
        row = QHBoxLayout()
        self.rec_btn = QPushButton(f"⏺  Record {C.RECORD_SECONDS} s")
        self.rec_btn.setObjectName("Primary")
        self.rec_btn.clicked.connect(self.record_sample)
        self.play_btn = QPushButton("▶  Play back")
        self.play_btn.clicked.connect(self.play_sample)
        folder = QPushButton("Open folder")
        folder.clicked.connect(self.open_folder)
        for b in (self.rec_btn, self.play_btn, folder):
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
        vmic_note = "WASAPI + VB-Cable virtual microphone" if C.IS_WIN else "PipeWire virtual microphone"
        lay.addWidget(label(f"{C.APP_NAME} {C.VERSION} · pitch-synchronous PSOLA speech engine · True-Envelope Cepstral for singing · "
                            f"{vmic_note} · "
                            "Shortcuts: Space start/stop · B bypass · 1/2/3 presets · M monitor", "Faint", wrap=True))
        lay.addStretch(1)
        return self._scroll(w)

    def _shortcuts(self) -> None:
        def guard(fn, skip_controls: bool = False):
            def run() -> None:
                if any(cb.view().isVisible() for cb in (self.in_combo, self.mon_combo)):
                    return
                if skip_controls and isinstance(self.focusWidget(), (QAbstractButton, QComboBox)):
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
        menu = QMenu()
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
        active = self.state in ("starting", "live")
        self.tray_start.setText("Stop" if active else "Start")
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
        for t, key in ((self.adapt, "auto_formant"), (self.neural_toggle, "neural_polish"),
                       (self.autogate, "auto_gate"), (self.autolevel, "auto_level"),
                       (self.mon_toggle, "mon_enable"), (self.lowlat, "low_latency"),
                       (self.echo_toggle, "echo_cancel"),
                       (self.defmic, "set_default_mic"), (self.autostart, "autostart"), (self.tray_toggle, "tray"),
                       (self.close_tray, "close_to_tray")):
            t.toggle.blockSignals(True)
            t.toggle.setChecked(bool(cfg[key]))
            t.toggle.sync()
            t.toggle.blockSignals(False)
        self._apply_voice_mode_ui(int(cfg.get("voice_mode", C.MODE_FEM)))
        self._update_mode_ui()
        self._update_presets()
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
                raw_v = saved.get(k, fallback[k])
                if not isinstance(raw_v, (int, float)) or isinstance(raw_v, bool) or not math.isfinite(float(raw_v)):
                    raw_v = fallback[k]
                _t, lo, hi, *_r = C.PARAMS[k]
                val = float(min(hi, max(lo, float(raw_v))))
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
            neural_polish=self.neural_toggle.toggle.isChecked(),
            auto_gate=self.autogate.toggle.isChecked(), auto_level=self.autolevel.toggle.isChecked(),
            mon_enable=self.mon_toggle.toggle.isChecked(), low_latency=self.lowlat.toggle.isChecked(),
            echo_cancel=self.echo_toggle.toggle.isChecked(),
            set_default_mic=self.defmic.toggle.isChecked(), autostart=self.autostart.toggle.isChecked(),
            tray=self.tray_toggle.toggle.isChecked(), close_to_tray=self.close_tray.toggle.isChecked(),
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
        if not self._no_persist:
            C.save(c)

    def engine_params(self) -> dict[str, float]:
        p = {k: row.value() for k, row in self.rows.items()}
        p["voice_mode"] = float(self.voice_mode_seg.value())
        p["pitch_mode"] = float(self.mode.value())
        p["auto_formant"] = float(self.adapt.toggle.isChecked())
        p["neural_polish"] = float(self.neural_toggle.toggle.isChecked())
        p["auto_gate"] = float(self.autogate.toggle.isChecked())
        p["auto_level"] = float(self.autolevel.toggle.isChecked())
        p["mon_enable"] = float(self.mon_toggle.toggle.isChecked())
        p["bypass"] = float(self.bypass_btn.isChecked())
        return p

    # ================================================================== presets & parameters
    def apply_preset(self, name: str, silent: bool = False) -> None:
        preset = self._cur_presets()[name]
        for k in C.PRESET_KEYS:
            self.rows[k].set_value(preset[k])
            self.engine.send(k, float(preset[k]))
        self.cfg["preset"] = name
        self._update_presets()
        self._update_mode_ui()
        self.graph.target = self.rows["target_hz"].value() if self.mode.value() == C.PITCH_AUTO else None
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
            self._update_presets()
        if key == "target_hz" and self.mode.value() == C.PITCH_AUTO:
            self.graph.target = value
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
        if mode == C.PITCH_AUTO:
            sign = "−" if self.voice_mode_seg.value() == C.MODE_MASC else "+"
            hint = (f"Your average pitch is moved to ≈{self.rows['target_hz'].value():.0f} Hz "
                    f"(at most {sign}{self.rows['max_st'].value():.1f} semitones); speech melody is kept natural.")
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
    def _refresh_devices(self, force: bool = False) -> None:
        if self.demo:
            self.sources = [("demo_mic", "USB Studio Microphone")]
            self.sinks = [("demo_out", "Studio Headphones")]
        else:
            self.sources = audio.list_devices("sources", force=force)
            self.sinks = audio.list_devices("sinks", force=force)
        self._fill(self.in_combo, self.sources, self.cfg["input_device"],
                   "" if self.demo else audio.default_device("sources"))
        self._fill(self.mon_combo, self.sinks, self.cfg["monitor_device"],
                   "" if self.demo else audio.default_device("sinks"))
        if not self.sources:
            self.toast.show_message("No microphone found – plug one in and press ⟳", T.AMBER, 5000)

    @staticmethod
    def _fill(combo: QComboBox, items: list[tuple[str, str]], wanted: str, fallback: str = "") -> None:
        combo.blockSignals(True)
        combo.clear()
        for name, desc in items:
            combo.addItem(desc, name)
        idx = next((i for i, (n, _d) in enumerate(items) if wanted and n == wanted), -1)
        if idx < 0 and fallback:
            idx = next((i for i, (n, _d) in enumerate(items) if n == fallback), -1)
        if idx < 0:
            idx = 0
        if items:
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

    # ================================================================== engine lifecycle
    def toggle(self) -> None:
        if self.state in ("starting", "live"):
            self.stop()
        else:
            self.start()

    def start(self) -> None:
        if self.demo or self.state in ("starting", "live"):
            return
        if not C.ENGINE_BIN.exists():
            self.echo.close()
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
            self.echo.close()
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._set_state("error", "No microphone selected")
            return
        if mic in (C.VIRTUAL_MIC, C.VIRTUAL_SINK, f"{C.VIRTUAL_SINK}.monitor", C.ECHO_MIC) or (
            C.IS_WIN and "cable output" in mic.lower()
        ):
            self.echo.close()
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._set_state("error", "Cannot capture our own virtual microphone (would cause feedback)")
            return
        if C.IS_WIN:
            out_dev = audio.find_vbcable_sink()
            if not out_dev:
                self.echo.close()
                self._set_state("error", "VB-Cable not found – install it from vb-audio.com/Cable")
                return
            in_dev = mic
            echo_arg = ["1"] if self.echo_toggle.toggle.isChecked() else ["0"]
        else:
            if not self.echo_toggle.toggle.isChecked():
                self.echo.close()
            if not self.vmic.ensure():
                self.echo.close()
                if self.prev_default_source:
                    self._apply_default_mic(False)
                self._set_state("error", "Could not create the virtual microphone – is PipeWire running?")
                return
            out_dev = C.VIRTUAL_SINK
            in_dev = mic
            echo_arg = []
            if self.echo_toggle.toggle.isChecked():
                if self.echo.ensure(mic):
                    in_dev = C.ECHO_MIC
                else:
                    self.toast.show_message("Echo cancellation unavailable – using raw microphone", T.AMBER, 5000)
        args = ["--in", in_dev, "--out", out_dev, "--low-latency", "1" if self.lowlat.toggle.isChecked() else "0",
                "--f0-init", f"{float(self.cfg['f0_est']):.2f}", "--timbre-init", f"{float(self.cfg['timbre_est']):.1f}",
                "--conf-init", f"{float(self.cfg.get('profile_conf', 0.0)):.2f}"]
        h12_init = self.cfg.get("h12_est")
        if h12_init is not None and not isinstance(h12_init, bool) and math.isfinite(float(h12_init)):
            args += ["--h12-init", f"{float(h12_init):.1f}"]
        if echo_arg:
            args += ["--echo-cancel", echo_arg[0]]
        mon = self._sel(self.mon_combo, self.sinks)
        if mon:
            args += ["--mon", mon]
        for k, v in self.engine_params().items():
            args += ["--set", f"{k}={v:.6f}"]
        self.errors.clear()
        self._set_state("starting")
        try:
            self.engine.start(args)
        except OSError as exc:
            self.echo.close()
            if self.prev_default_source:
                self._apply_default_mic(False)
            self._set_state("error", f"Could not start the audio engine: {exc}")

    def stop(self) -> None:
        self._cancel_recording()
        self._stop_playback()
        self.engine.stop()
        self._flush_pending_unlinks()
        self.echo.close()
        if self.prev_default_source:
            self._apply_default_mic(False)
        self._set_state("stopped")

    def restart(self) -> None:
        if self.demo:
            return
        self._cancel_recording()
        self._stop_playback()
        self.engine.stop()
        self._flush_pending_unlinks()
        self._reset_engine_state()
        self._set_state("stopped")
        self.start()

    def _on_ready(self, proc, info: dict) -> None:
        if proc is not self.engine.proc:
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
        if proc is not self.engine.proc:
            return
        self._cancel_recording()
        self.engine.proc = None
        self.echo.close()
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

    def _set_state(self, state: str, detail: str = "") -> None:
        self.state = state
        self.power.set_state(state)
        live = state == "live"
        titles = {"stopped": ("Ready", "Press the button to start", T.TEXT),
                  "starting": ("Starting…", "Opening microphone and virtual mic", T.AMBER),
                  "live": ("Live", "Select the virtual mic in Discord, OBS, your browser…", "#86efac"),
                  "error": ("Error", detail, "#fca5a5")}
        t, d, col = titles[state]
        self.status_title.setText(t)
        self.status_title.setStyleSheet(f"color: {col};")
        self.status_detail.setText(detail or d)
        self.graph.live = live
        if self.tray:
            self.tray_start.setText("Stop" if state in ("starting", "live") else "Start")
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
            if state != "starting":
                self.lat_lbl.setText("")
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
        self._np_state = np_st
        f0, st = g("f0", 0.0), g("st", 0.0)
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
    def _stop_playback(self) -> None:
        self.win_play_timer.stop()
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
        if C.IS_WIN:
            try:
                import winsound
                winsound.PlaySound(None, 0)
            except Exception:
                pass

    def _unlink_with_retry(self, path, retries: int = 1) -> None:
        if not path:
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
        if not self.rec_proc and not self.rec_win_active and not self.rec_timer.isActive():
            return
        self.rec_timer.stop()
        was_win_rec = self.rec_win_active
        cancelled_path = self.last_recording if (self.rec_proc or self.rec_win_active) else None
        if self.rec_win_active:
            self.engine.send_line("record_stop")
            self.rec_win_active = False
        if self.rec_proc:
            if self.rec_proc.poll() is None:
                self.rec_proc.terminate()
                try:
                    self.rec_proc.wait(timeout=1)
                except subprocess.TimeoutExpired:
                    self.rec_proc.kill()
                    try:
                        self.rec_proc.wait(timeout=1)
                    except subprocess.TimeoutExpired:
                        pass
            self.rec_proc = None
            if cancelled_path and cancelled_path.exists():
                try:
                    cancelled_path.unlink()
                except OSError:
                    pass
        elif was_win_rec and cancelled_path is not None:
            if cancelled_path not in self._pending_unlinks:
                self._pending_unlinks.append(cancelled_path)
            QTimer.singleShot(300, lambda p=cancelled_path: self._unlink_with_retry(p, 1))
        if cancelled_path is not None and hasattr(self, "_prev_recording"):
            self.last_recording = self._prev_recording
            self._prev_recording = None
        if hasattr(self, "rec_btn"):
            self.rec_btn.setText(f"⏺  Record {C.RECORD_SECONDS} s")
            self.rec_btn.setObjectName("Primary")
            self.rec_btn.setStyle(self.rec_btn.style())
        if hasattr(self, "rec_lbl"):
            self.rec_lbl.setText(f"Recordings are saved in {C.RECORD_DIR}")

    def record_sample(self) -> None:
        self._stop_playback()
        if self.rec_proc or self.rec_win_active:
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
        path = C.RECORD_DIR / f"sample-{datetime.now():%Y%m%d-%H%M%S}.wav"
        if C.IS_WIN:
            self.engine.send_line(f"record {path}")
            self.rec_win_active = True
        else:
            try:
                self.rec_proc = subprocess.Popen(
                    ["pw-record", "--target", C.VIRTUAL_MIC, "--rate", "48000", "--channels", "1", str(path)],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, preexec_fn=audio.set_pdeathsig)
            except OSError as exc:
                self.toast.show_message(f"Could not start pw-record: {exc}", T.RED)
                return
        self._prev_recording = self.last_recording
        self.last_recording = path
        self.rec_left = C.RECORD_SECONDS
        self.rec_btn.setObjectName("Danger")
        self.rec_btn.setStyle(self.rec_btn.style())
        self._rec_tick()
        self.rec_timer.start()

    def _rec_tick(self) -> None:
        if not self.rec_proc and not self.rec_win_active:
            self.rec_timer.stop()
            return
        if self.rec_proc and self.rec_proc.poll() is not None:
            self._cancel_recording()
            self.toast.show_message("Recording stopped unexpectedly", T.RED)
            return
        if self.rec_left > 0:
            self.rec_btn.setText(f"⏺  Recording… {self.rec_left}")
            self.rec_lbl.setText("Talk now!")
            self.rec_left -= 1
            return
        self.rec_timer.stop()
        if self.rec_win_active:
            self.engine.send_line("record_stop")
            self.rec_win_active = False
        elif self.rec_proc:
            self.rec_proc.send_signal(signal.SIGINT)
            try:
                self.rec_proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                self.rec_proc.kill()
                try:
                    self.rec_proc.wait(timeout=1)
                except (subprocess.TimeoutExpired, OSError):
                    pass
            self.rec_proc = None
        self._prev_recording = None
        self.rec_btn.setText(f"⏺  Record {C.RECORD_SECONDS} s")
        self.rec_btn.setObjectName("Primary")
        self.rec_btn.setStyle(self.rec_btn.style())
        if C.IS_WIN:
            self.rec_lbl.setText(f"Saved {self.last_recording.name} – playing back")
            self.win_play_timer.start()
        else:
            ok = self.play_sample(auto_play=True)
            if self.last_recording and self.last_recording.exists():
                self.rec_lbl.setText(f"Saved {self.last_recording.name}" + (" – playing back" if ok else ""))
            else:
                self.rec_lbl.setText("Recording failed – no audio was saved")

    def play_sample(self, auto_play: bool = False) -> bool:
        if not auto_play and (self.rec_proc or self.rec_win_active):
            self.toast.show_message("Wait for the recording to finish", T.AMBER)
            return False
        if not self.last_recording or not self.last_recording.exists():
            if auto_play:
                self.toast.show_message("Recording failed – no audio was saved", T.RED, 3500)
                return False
            files = sorted(C.RECORD_DIR.glob("sample-*.wav")) if C.RECORD_DIR.exists() else []
            if not files:
                self.toast.show_message("Nothing recorded yet", T.AMBER)
                return False
            self.last_recording = files[-1]
        if C.IS_WIN:
            try:
                import winsound
                winsound.PlaySound(str(self.last_recording), winsound.SND_FILENAME | winsound.SND_ASYNC)
                return True
            except Exception as exc:
                self.toast.show_message(f"Playback failed: {exc}", T.RED)
                return False
        self._stop_playback()
        args = ["pw-play"]
        mon = self._sel(self.mon_combo, self.sinks)
        if mon:
            args += ["--target", mon]
        try:
            self.play_proc = subprocess.Popen(args + [str(self.last_recording)], stdout=subprocess.DEVNULL,
                                              stderr=subprocess.DEVNULL, preexec_fn=audio.set_pdeathsig)
            return True
        except FileNotFoundError:
            self.toast.show_message("pw-play is not installed", T.RED)
            return False
        except OSError as exc:
            self.toast.show_message(f"Could not start playback: {exc}", T.RED)
            return False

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
            "h1": -1.2 if masc else 1.4, "lat": 53 if self.mode.value() == C.PITCH_OFF else 103,
            "bk": 0 if self.mode.value() == C.PITCH_OFF else 1, "vbins": 4, "sw": 0, "h12": 6.0, "conf": 1.0,
            "np": 0})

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
        self.autostart_timer.stop()
        self.win_play_timer.stop()
        self.save_timer.stop()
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
