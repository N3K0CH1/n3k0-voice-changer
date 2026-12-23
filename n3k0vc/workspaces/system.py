"""Workspace 6 — Devices, Appearance, Hotkeys, Integrations & System Diagnostics."""
from __future__ import annotations

from PySide6.QtCore import QEvent, QObject, Qt, Signal
from PySide6.QtGui import QColor, QIcon, QPainter, QPixmap
from PySide6.QtWidgets import (QApplication, QColorDialog, QComboBox, QFrame, QGridLayout, QHBoxLayout, QPushButton,
                               QScrollArea, QSpinBox, QVBoxLayout, QWidget)

from .. import config as C
from .. import theme as T
from ..design_tokens import THEME_CHOICES
from ..widgets import AutoRefreshComboBox, Card, ParamRow, ToggleRow, label


class _NoUnfocusedWheel(QObject):
    """Prevents mouse-wheel scrolling inside a QScrollArea from mutating unfocused combos/spinboxes."""

    def eventFilter(self, obj, ev) -> bool:  # type: ignore[override]
        if ev.type() == QEvent.Type.Wheel and isinstance(obj, QWidget) and not obj.hasFocus():
            ev.ignore()
            return True
        return False


class SystemWorkspace(QWidget):
    """Spacious Devices, Theme Studio, Global Hotkeys, OSC/HTTP Integrations & Diagnostics."""

    themeChanged = Signal(str)
    customAccentChanged = Signal(int, str)  # (voice_mode, hex)
    reducedMotionChanged = Signal(bool)
    wizardRequested = Signal()
    diagnosticsRequested = Signal()
    backupExportRequested = Signal()
    backupImportRequested = Signal()
    oscToggled = Signal(bool, int)
    apiToggled = Signal(bool, int)
    checkUpdateRequested = Signal()
    hudOpacityChanged = Signal(float)
    hudClickthroughChanged = Signal(bool)
    toastRequested = Signal(str, str, int)

    def __init__(self, cfg: dict, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.cfg = cfg
        self._build()

    @staticmethod
    def _swatch_icon(hex_col: str) -> QIcon:
        pm = QPixmap(14, 14)
        pm.fill(Qt.GlobalColor.transparent)
        p = QPainter(pm)
        p.setRenderHint(QPainter.RenderHint.Antialiasing, True)
        p.setBrush(QColor(hex_col))
        p.setPen(QColor(255, 255, 255, 140))
        p.drawRoundedRect(1, 1, 12, 12, 4, 4)
        p.end()
        return QIcon(pm)

    def refresh_accent_swatches(self) -> None:
        self.fem_col_btn.setIcon(self._swatch_icon(str(self.cfg.get("custom_accent_fem", "#8b5cf6"))))
        self.masc_col_btn.setIcon(self._swatch_icon(str(self.cfg.get("custom_accent_masc", "#2563eb"))))

    def _build(self) -> None:
        scroll = QScrollArea(self)
        scroll.setFrameShape(QFrame.Shape.NoFrame)
        scroll.setHorizontalScrollBarPolicy(Qt.ScrollBarPolicy.ScrollBarAlwaysOff)
        scroll.setWidgetResizable(True)
        root_lay = QVBoxLayout(self)
        root_lay.setContentsMargins(0, 0, 0, 0)
        root_lay.addWidget(scroll)

        inner = QWidget()
        scroll.setWidget(inner)
        grid = QGridLayout(inner)
        grid.setContentsMargins(2, 2, 6, 8)
        grid.setHorizontalSpacing(12)
        grid.setVerticalSpacing(12)

        # ---- Card 1: Audio Devices & Latency
        dev_card = Card("Audio Devices & Routing", "hotplug-safe device selection")
        dg = QGridLayout()
        dg.setHorizontalSpacing(10)
        dg.setVerticalSpacing(8)
        dg.addWidget(label("Microphone", "Muted"), 0, 0)
        self.in_combo = AutoRefreshComboBox()
        self.in_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.in_combo.setMinimumContentsLength(14)
        dg.addWidget(self.in_combo, 0, 1)
        self.refresh_btn = QPushButton("↻")
        self.refresh_btn.setObjectName("IconBtn")
        self.refresh_btn.setFixedWidth(34)
        self.refresh_btn.setToolTip("Refresh audio devices")
        dg.addWidget(self.refresh_btn, 0, 2)

        dg.addWidget(label("Hear myself on", "Muted"), 1, 0)
        self.mon_combo = AutoRefreshComboBox()
        self.mon_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.mon_combo.setMinimumContentsLength(14)
        dg.addWidget(self.mon_combo, 1, 1, 1, 2)
        dg.setColumnStretch(1, 1)
        dev_card.body.addLayout(dg)

        self.mon_toggle = ToggleRow("Hear myself (M)", "Use headphones to avoid acoustic feedback.", False)
        dev_card.body.addWidget(self.mon_toggle)

        mt = C.PARAMS["mon_gain"]
        self.mon_gain_row = ParamRow("mon_gain", mt[0], mt[1], mt[2], mt[3], mt[4], float(self.cfg["mon_gain"]), mt[5], mt[6], label_width=130)
        dev_card.body.addWidget(self.mon_gain_row)

        self.lowlat = ToggleRow(
            "Low latency mode",
            "Tighter 70 ms speech / 16 ms singing pipeline (128-sample PipeWire quantum).",
            bool(self.cfg["low_latency"]),
        )
        dev_card.body.addWidget(self.lowlat)

        self.echo_toggle = ToggleRow(
            "Echo cancellation (ignore PC audio)",
            "WebRTC AEC3 removes speaker audio from your mic (+10 ms). "
            "Best for speakers — leave off with closed headphones to avoid ducking loud game audio.",
            bool(self.cfg["echo_cancel"]),
        )
        dev_card.body.addWidget(self.echo_toggle)

        self.defmic = ToggleRow(
            "Make it the system default mic while live",
            "Automatically routes apps using the system default mic through N3K0 (Linux PipeWire).",
            bool(self.cfg["set_default_mic"]),
            parent=self,
        )
        if not C.IS_WIN:
            dev_card.body.addWidget(self.defmic)
        else:
            self.defmic.hide()

        self.connected_lbl = label("Connected apps: waiting for live session…", "Faint", wrap=True)
        dev_card.body.addWidget(self.connected_lbl)
        grid.addWidget(dev_card, 0, 0)

        # ---- Card 2: Appearance & Theme Studio
        app_card = Card("Appearance & Theme Studio", "6 built-in themes + WCAG AAA + Custom Accent")
        trow = QHBoxLayout()
        trow.addWidget(label("Theme", "Muted"))
        self.theme_combo = QComboBox()
        self.theme_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.theme_combo.setMinimumContentsLength(18)
        for tid, tlbl in THEME_CHOICES:
            self.theme_combo.addItem(tlbl, tid)
        tidx = self.theme_combo.findData(self.cfg.get("theme_name", "auto"))
        if tidx >= 0:
            self.theme_combo.setCurrentIndex(tidx)
        self.theme_combo.currentIndexChanged.connect(
            lambda _i: self.themeChanged.emit(str(self.theme_combo.currentData()))
        )
        trow.addWidget(self.theme_combo, 1)
        app_card.body.addLayout(trow)

        crow = QHBoxLayout()
        self.fem_col_btn = QPushButton("Feminine Accent…")
        self.fem_col_btn.clicked.connect(lambda: self._pick_accent(0))
        self.masc_col_btn = QPushButton("Masculine Accent…")
        self.masc_col_btn.clicked.connect(lambda: self._pick_accent(1))
        self.refresh_accent_swatches()
        crow.addWidget(self.fem_col_btn)
        crow.addWidget(self.masc_col_btn)
        app_card.body.addLayout(crow)

        self.reduced_motion = ToggleRow(
            "Reduced motion", "Disables pulse rings and animated transitions.", bool(self.cfg.get("reduced_motion", False))
        )
        self.reduced_motion.toggle.toggled.connect(self.reducedMotionChanged.emit)
        app_card.body.addWidget(self.reduced_motion)

        self.hud_opacity = ParamRow("hud_opacity", "Mini-HUD opacity", 0.45, 1.0, 0.05, "{:.0%}",
                                    float(self.cfg.get("hud_opacity", 0.92)),
                                    "Transparency of the floating Mini-HUD pill.", label_width=130)
        self.hud_opacity.changed.connect(lambda _k, v: self.hudOpacityChanged.emit(v))
        self.hud_opacity.reset.connect(lambda _k: self.hud_opacity.set_value(float(C.DEFAULTS["hud_opacity"]), emit=True))
        app_card.body.addWidget(self.hud_opacity)

        self.hud_clickthrough = ToggleRow(
            "Mini-HUD click-through lock",
            "Mouse clicks pass through the floating Mini-HUD overlay directly into your game.",
            bool(self.cfg.get("hud_clickthrough", False)),
        )
        self.hud_clickthrough.toggle.toggled.connect(self.hudClickthroughChanged.emit)
        app_card.body.addWidget(self.hud_clickthrough)
        app_card.body.addStretch(1)
        grid.addWidget(app_card, 0, 1)

        # ---- Card 3: App Behaviour & Global Hotkeys
        beh_card = Card("App Behaviour & Global Hotkeys", "startup, tray, and system-wide shortcuts")
        self.autostart = ToggleRow("Start live on launch", "Begin processing automatically when opening N3K0.",
                                   bool(self.cfg["autostart"]))
        self.tray_toggle = ToggleRow("Show icon in system tray", "Status-badged tray icon with quick preset menu.",
                                     bool(self.cfg["tray"]))
        self.close_tray = ToggleRow("Minimize to tray on close", "Keep the voice changer live in the background.",
                                    bool(self.cfg["close_to_tray"]))
        self.hotkey_toggle = ToggleRow(
            "Global hotkeys",
            "Ctrl+Alt+Space (Start/Stop) · B (Bypass) · M (Monitor) · U (Mute) · P (Persona) · 1/2/3 · G (Fem/Masc).",
            bool(self.cfg.get("global_hotkeys", False)),
        )
        for w in (self.autostart, self.tray_toggle, self.close_tray, self.hotkey_toggle):
            beh_card.body.addWidget(w)

        hk_hint = label(
            "Wayland tip: bind compositor shortcuts directly to `n3k0vc-ctl bypass toggle`, "
            "`n3k0vc-ctl preset Strong`, or `n3k0vc-ctl mode toggle`!",
            "Faint", wrap=True)
        beh_card.body.addWidget(hk_hint)
        beh_card.body.addStretch(1)
        grid.addWidget(beh_card, 1, 0)

        # ---- Card 4: Ecosystem Integrations, Backup & Diagnostics
        int_card = Card("Integrations, Backup & Diagnostics", "VRChat OSC · OBS Overlay · Stream Deck · Bug Report")
        orow = QHBoxLayout()
        self.osc_toggle = ToggleRow("VRChat OSC listener", "Auto-switch presets on /avatar/change or /n3k0/*",
                                    bool(self.cfg.get("osc_enable", False)))
        self.osc_port = QSpinBox()
        self.osc_port.setRange(1024, 65535)
        self.osc_port.setValue(int(self.cfg.get("osc_port", 9001)))
        self.osc_port.setFixedWidth(96)
        self.osc_port.setToolTip("Local UDP port for VRChat OSC messages")
        self.osc_port.setKeyboardTracking(False)
        self.osc_toggle.toggle.toggled.connect(lambda on: self.oscToggled.emit(on, self.osc_port.value()))
        self.osc_port.valueChanged.connect(lambda p: self.oscToggled.emit(self.osc_toggle.toggle.isChecked(), int(p)))
        orow.addWidget(self.osc_toggle, 1)
        orow.addWidget(label("UDP", "Faint"))
        orow.addWidget(self.osc_port)
        int_card.body.addLayout(orow)

        arow = QHBoxLayout()
        self.api_toggle = ToggleRow("Local HTTP API & OBS Overlay", "127.0.0.1 REST API + transparent /overlay",
                                    bool(self.cfg.get("ws_enable", False)))
        self.api_port = QSpinBox()
        self.api_port.setRange(1024, 65535)
        self.api_port.setValue(int(self.cfg.get("ws_port", 18730)))
        self.api_port.setFixedWidth(96)
        self.api_port.setToolTip("Local HTTP port for OBS overlay and Stream Deck API")
        self.api_port.setKeyboardTracking(False)
        self.api_toggle.toggle.toggled.connect(lambda on: self.apiToggled.emit(on, self.api_port.value()))
        self.api_port.valueChanged.connect(lambda p: self.apiToggled.emit(self.api_toggle.toggle.isChecked(), int(p)))
        arow.addWidget(self.api_toggle, 1)
        arow.addWidget(label("HTTP", "Faint"))
        arow.addWidget(self.api_port)
        int_card.body.addLayout(arow)

        obs_row = QHBoxLayout()
        copy_obs = QPushButton("Copy OBS URL")
        copy_obs.setToolTip("Copy transparent OBS Browser Source overlay URL to clipboard")
        copy_obs.clicked.connect(self._copy_obs_url)
        obs_row.addWidget(copy_obs)
        wiz_btn = QPushButton("Setup Wizard")
        wiz_btn.clicked.connect(self.wizardRequested.emit)
        obs_row.addWidget(wiz_btn)
        diag_btn = QPushButton("Diagnostics")
        diag_btn.clicked.connect(self.diagnosticsRequested.emit)
        obs_row.addWidget(diag_btn)
        int_card.body.addLayout(obs_row)

        bak_row = QHBoxLayout()
        exp_b = QPushButton("Backup…")
        exp_b.setToolTip("Export full .n3k0profile settings & custom presets backup")
        exp_b.clicked.connect(self.backupExportRequested.emit)
        imp_b = QPushButton("Restore…")
        imp_b.setToolTip("Import a saved .n3k0profile backup")
        imp_b.clicked.connect(self.backupImportRequested.emit)
        upd_b = QPushButton("Check Updates")
        upd_b.clicked.connect(self.checkUpdateRequested.emit)
        bak_row.addWidget(exp_b)
        bak_row.addWidget(imp_b)
        bak_row.addWidget(upd_b)
        int_card.body.addLayout(bak_row)

        self.update_lbl = label(f"Running {C.APP_NAME} v{C.VERSION}", "Faint")
        int_card.body.addWidget(self.update_lbl)
        int_card.body.addStretch(1)
        grid.addWidget(int_card, 1, 1)
        grid.setColumnStretch(0, 1)
        grid.setColumnStretch(1, 1)
        self._wheel_guard = _NoUnfocusedWheel(self)
        for ctrl in (self.in_combo, self.mon_combo, self.theme_combo, self.osc_port, self.api_port):
            ctrl.setFocusPolicy(Qt.FocusPolicy.StrongFocus)
            ctrl.installEventFilter(self._wheel_guard)

    def _copy_obs_url(self) -> None:
        url = f"http://127.0.0.1:{self.api_port.value()}/overlay"
        QApplication.clipboard().setText(url)
        self.toastRequested.emit(f"Copied OBS overlay URL: {url}", T.GREEN, 2400)

    def _pick_accent(self, voice_mode: int) -> None:
        key = "custom_accent_masc" if voice_mode == 1 else "custom_accent_fem"
        cur = QColor(str(self.cfg.get(key, "#2563eb" if voice_mode == 1 else "#8b5cf6")))
        col = QColorDialog.getColor(cur, self, "Pick Custom Accent Color")
        if col.isValid():
            self.cfg[key] = col.name()
            self.refresh_accent_swatches()
            idx = self.theme_combo.findData("custom")
            if idx >= 0:
                self.theme_combo.setCurrentIndex(idx)
            self.customAccentChanged.emit(voice_mode, col.name())
