"""Workspace 4 — Voice Coach: natural voice training with live pitch corridor,
2D F1×F2 vowel space, H1*−H2* vocal weight gauge, reading passages, and session history."""
from __future__ import annotations

import time
from datetime import datetime

from PySide6.QtCore import Qt, QTimer, Signal
from PySide6.QtWidgets import QComboBox, QFrame, QHBoxLayout, QPushButton, QVBoxLayout, QWidget

from .. import config as C
from .. import theme as T
from ..charts import PitchGraph, VocalWeightMeter, VowelSpaceWidget
from ..widgets import Card, ToggleRow, label

PASSAGES: list[tuple[str, str]] = [
    ("Rainbow Passage (Classic)",
     "When the sunlight strikes raindrops in the air, they act as a prism and form a rainbow. "
     "The rainbow is a division of white light into many beautiful colors. These take the shape "
     "of a long round arch, with its path high above, and its two ends apparently beyond the horizon."),
    ("Harvard Sentences (Balanced Vowels)",
     "The birch canoe slid on the smooth planks. Glue the sheet to the dark blue background. "
     "It is easy to tell the depth of a well. These days a chicken leg is a rare dish. "
     "Rice is often served in round bowls. The juice of lemons makes fine punch."),
    ("Everyday Conversational",
     "Hey everyone! Thanks for hanging out tonight — let me grab my headphones real quick and "
     "see how clear my voice sounds. Notice how bright front vowels like 'see' and 'say' feel "
     "lighter and more forward compared to deeper back vowels like 'moon' and 'call'."),
]


class CoachWorkspace(QWidget):
    """Interactive Voice Coach Mode (auto-enables A/B bypass so you practice your real voice)."""

    bypassRequested = Signal(bool)
    startEngineRequested = Signal()
    historyUpdated = Signal()
    toastRequested = Signal(str, str, int)

    def __init__(self, cfg: dict, parent: QWidget | None = None, bypass_getter=None) -> None:
        super().__init__(parent)
        self.cfg = cfg
        self._bypass_getter = bypass_getter
        self._active = False
        self._engine_live = False
        self._ctx_auto_formant = bool(cfg.get("auto_formant", True))
        self._ctx_persona = bool(cfg.get("rvc_enable", False))
        self._ctx_apps: list[str] = []
        self._coach_forced_bypass = False
        self._pre_session_bypass = False
        self._t0 = 0.0
        self._voiced_ticks = 0
        self._in_zone_ticks = 0
        self._f0_sum = 0.0
        self._vtl_sum = 0.0
        self._vtl_n = 0
        self._band = (90.0, 135.0) if int(cfg.get("voice_mode", 0)) == C.MODE_MASC else (175.0, 235.0)
        self._build()
        self._timer = QTimer(self, interval=500)
        self._timer.timeout.connect(self._tick)

    def _build(self) -> None:
        lay = QVBoxLayout(self)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(8)

        # Compact contextual notice bar (shown if engine stopped, Persona active, or Adapt off)
        self.notice_bar = QFrame()
        self.notice_bar.setObjectName("NoticeBanner")
        nlay = QHBoxLayout(self.notice_bar)
        nlay.setContentsMargins(12, 6, 10, 6)
        nlay.setSpacing(10)
        self.notice_lbl = label("", "Muted", wrap=True)
        nlay.addWidget(self.notice_lbl, 1)
        self.notice_start_btn = QPushButton("Start Engine")
        self.notice_start_btn.setObjectName("Primary")
        self.notice_start_btn.clicked.connect(self.startEngineRequested.emit)
        nlay.addWidget(self.notice_start_btn)
        self.notice_bar.hide()
        lay.addWidget(self.notice_bar)

        # Header controls
        top = Card("Voice Coach Studio", "practice your natural pitch, resonance, and vocal weight")
        row = QHBoxLayout()
        row.setSpacing(10)
        self.goal_combo = QComboBox()
        self.goal_combo.addItem("Feminine target (175–235 Hz · bright F2)", (175.0, 235.0))
        self.goal_combo.addItem("Androgynous target (145–185 Hz · balanced)", (145.0, 185.0))
        self.goal_combo.addItem("Masculine target (90–135 Hz · warm resonance)", (90.0, 135.0))
        if int(self.cfg.get("voice_mode", 0)) == C.MODE_MASC:
            self.goal_combo.setCurrentIndex(2)
        self.goal_combo.currentIndexChanged.connect(self._on_goal_changed)
        row.addWidget(label("Goal", "Muted"))
        row.addWidget(self.goal_combo, 1)

        self.auto_byp = ToggleRow("Auto A/B bypass", "", True)
        self.auto_byp.setToolTip("Automatically bypasses voice effects during practice so you hear your real voice")
        self.auto_byp.toggle.toggled.connect(self._on_auto_byp_toggled)
        row.addWidget(self.auto_byp)

        self.start_btn = QPushButton("Start Practice")
        self.start_btn.setObjectName("Primary")
        self.start_btn.clicked.connect(self._toggle_session)
        row.addWidget(self.start_btn)
        top.body.addLayout(row)

        # Live KPI pill strip
        srow = QHBoxLayout()
        srow.setSpacing(8)
        self.score_lbl = label("In target zone: —", "Value")
        self.avg_f0_lbl = label("Avg pitch: —", "MonoMuted")
        self.avg_vtl_lbl = label("Resonance: —", "MonoMuted")
        self.dur_lbl = label("00:00", "MonoMuted")
        for w in (self.score_lbl, self.avg_f0_lbl, self.avg_vtl_lbl, self.dur_lbl):
            chip = QFrame()
            chip.setObjectName("SubCard")
            cl = QHBoxLayout(chip)
            cl.setContentsMargins(10, 4, 10, 4)
            cl.addWidget(w)
            srow.addWidget(chip)
        srow.addStretch(1)
        top.body.addLayout(srow)
        lay.addWidget(top)

        # Visualizers row
        vis = QHBoxLayout()
        vis.setSpacing(10)

        pcard = Card("Target Pitch Corridor", "stay inside the green band")
        self.pitch_graph = PitchGraph()
        self.pitch_graph.setMinimumHeight(180)
        self.pitch_graph.target_band = self._band
        self.pitch_graph.set_backend_badge("COACH")
        pcard.body.addWidget(self.pitch_graph, 1)
        vis.addWidget(pcard, 13)

        rcard = Card("Resonance & Weight", "live 2D F1×F2 vowel space")
        self.vowel_space = VowelSpaceWidget()
        self.vowel_space.setMinimumHeight(180)
        self.weight_meter = VocalWeightMeter(show_shift=False)
        rcard.body.addWidget(self.vowel_space, 1)
        rcard.body.addWidget(self.weight_meter)
        vis.addWidget(rcard, 9)
        lay.addLayout(vis, 1)

        # Reading prompt + history row
        bot = QHBoxLayout()
        bot.setSpacing(10)

        pbox = Card("Guided Reading Passage", "read naturally while watching the green band")
        self.passage_combo = QComboBox()
        for title, _txt in PASSAGES:
            self.passage_combo.addItem(title)
        self.passage_combo.currentIndexChanged.connect(self._on_passage)
        pbox.header.addWidget(self.passage_combo)
        self.passage_lbl = label(PASSAGES[0][1], "", wrap=True)
        self.passage_lbl.setStyleSheet("font-size: 9.6pt; line-height: 1.4;")
        pbox.body.addWidget(self.passage_lbl)
        bot.addWidget(pbox, 14)

        hcard = Card("Recent Sessions", "saved locally")
        self.clear_hist_btn = QPushButton("Clear")
        self.clear_hist_btn.setObjectName("Link")
        self.clear_hist_btn.clicked.connect(self._clear_history)
        hcard.header.addWidget(self.clear_hist_btn)
        self.hist_lbl = label("No completed sessions yet.", "Muted", wrap=True)
        hcard.body.addWidget(self.hist_lbl)
        hcard.body.addStretch(1)
        bot.addWidget(hcard, 8)
        lay.addLayout(bot)
        self._refresh_history()
        self.update_context(live=False, auto_formant=bool(self.cfg.get("auto_formant", True)),
                            persona_active=bool(self.cfg.get("rvc_enable", False)))

    def sync_voice_mode(self, voice_mode: int) -> None:
        if self._active:
            return
        want = 2 if int(voice_mode) == C.MODE_MASC else 0
        if self.goal_combo.currentIndex() != want:
            self.goal_combo.setCurrentIndex(want)

    def update_context(self, live: bool, auto_formant: bool, persona_active: bool,
                       connected_apps: list[str] | None = None) -> None:
        self._engine_live = bool(live)
        self._ctx_auto_formant = bool(auto_formant)
        self._ctx_persona = bool(persona_active)
        self._ctx_apps = list(connected_apps or [])
        self._refresh_notice()

    def _refresh_notice(self) -> None:
        msgs: list[str] = []
        show_start = False
        if not self._engine_live:
            msgs.append("Engine is stopped — start it to see live pitch & resonance coaching.")
            show_start = True
        else:
            if self._ctx_persona:
                msgs.append("Persona mode is active — enable Auto A/B bypass to hear your natural voice.")
            if not self._ctx_auto_formant:
                msgs.append("Tip: enable 'Adapt to my voice' on Live Stage to populate the 2D vowel-space plot.")
            if self._ctx_apps and self._active and self._coach_forced_bypass:
                msgs.append(f"Auto A/B bypass is active while {', '.join(self._ctx_apps[:2])} is listening to the virtual mic.")
        if msgs:
            self.notice_lbl.setText(" ".join(msgs))
            self.notice_start_btn.setVisible(show_start)
            self.notice_bar.show()
        else:
            self.notice_bar.hide()

    def on_external_bypass_changed(self, _on: bool) -> None:
        if self._coach_forced_bypass:
            self._coach_forced_bypass = False
        self._refresh_notice()

    def _on_auto_byp_toggled(self, on: bool) -> None:
        if not self._active:
            return
        if on:
            if not self._coach_forced_bypass:
                cur_byp = bool(self._bypass_getter()) if self._bypass_getter else False
                self._pre_session_bypass = cur_byp
                if not cur_byp:
                    self._coach_forced_bypass = True
                    self.bypassRequested.emit(True)
        elif self._coach_forced_bypass:
            self._coach_forced_bypass = False
            self.bypassRequested.emit(False)
        self._refresh_notice()

    def stop_if_active(self) -> None:
        if self._active:
            self._finish_session()

    def _clear_history(self) -> None:
        if not self.cfg.get("coach_history"):
            return
        self.cfg["coach_history"] = []
        self._refresh_history()
        self.historyUpdated.emit()
        self.toastRequested.emit("Cleared Voice Coach session history", T.MUTED, 2200)

    def _on_goal_changed(self) -> None:
        self._band = self.goal_combo.currentData() or (175.0, 235.0)
        self.pitch_graph.target_band = self._band
        self.pitch_graph.update()

    def _on_passage(self, idx: int) -> None:
        if 0 <= idx < len(PASSAGES):
            self.passage_lbl.setText(PASSAGES[idx][1])

    def _toggle_session(self) -> None:
        if self._active:
            self._finish_session()
        else:
            if not self._engine_live:
                self.toastRequested.emit("Press Start first to begin a Voice Coach session", T.AMBER, 2800)
                return
            self._active = True
            self.goal_combo.setEnabled(False)
            self._t0 = time.monotonic()
            self._voiced_ticks = 0
            self._in_zone_ticks = 0
            self._f0_sum = 0.0
            self._vtl_sum = 0.0
            self._vtl_n = 0
            self.score_lbl.setText("In target zone: —")
            self.avg_f0_lbl.setText("Avg pitch: —")
            self.avg_vtl_lbl.setText("Resonance: —")
            self.dur_lbl.setText("00:00")
            self.pitch_graph.clear()
            self.vowel_space.clear()
            self.pitch_graph.set_live(True)
            self.start_btn.setText("Stop && Save")
            self.start_btn.setObjectName("Danger")
            self.start_btn.style().unpolish(self.start_btn)
            self.start_btn.style().polish(self.start_btn)
            cur_byp = bool(self._bypass_getter()) if self._bypass_getter else False
            self._pre_session_bypass = cur_byp
            self._coach_forced_bypass = bool(self.auto_byp.toggle.isChecked() and not cur_byp)
            if self._coach_forced_bypass:
                self.bypassRequested.emit(True)
            self._refresh_notice()
            self._timer.start()

    def _finish_session(self) -> None:
        self._active = False
        self.goal_combo.setEnabled(True)
        self._timer.stop()
        self.pitch_graph.set_live(False)
        self.start_btn.setText("Start Practice")
        self.start_btn.setObjectName("Primary")
        self.start_btn.style().unpolish(self.start_btn)
        self.start_btn.style().polish(self.start_btn)
        if self._coach_forced_bypass:
            self._coach_forced_bypass = False
            self.bypassRequested.emit(False)
        self._refresh_notice()
        if self._voiced_ticks >= 5:
            pct = 100.0 * self._in_zone_ticks / max(1, self._voiced_ticks)
            avg_f0 = self._f0_sum / max(1, self._voiced_ticks)
            avg_vtl = (self._vtl_sum / self._vtl_n) if self._vtl_n else 0.0
            entry = {
                "date": datetime.now().strftime("%Y-%m-%d %H:%M"),
                "goal": self.goal_combo.currentText().split("(")[0].strip(),
                "in_zone_pct": round(pct, 1),
                "avg_f0": round(avg_f0, 1),
                "avg_vtl": round(avg_vtl, 0),
                "seconds": int(time.monotonic() - self._t0),
            }
            hist = self.cfg.setdefault("coach_history", [])
            hist.append(entry)
            del hist[:-25]
            self._refresh_history()
            self.historyUpdated.emit()

    def _tick(self) -> None:
        sec = int(time.monotonic() - self._t0)
        self.dur_lbl.setText(f"{sec // 60:02d}:{sec % 60:02d}")

    def _refresh_history(self) -> None:
        hist = self.cfg.get("coach_history") or []
        if not hist:
            self.hist_lbl.setText("Complete a practice session to track your pitch & resonance progress.")
            return
        lines = []
        for h in reversed(hist[-5:]):
            if not isinstance(h, dict):
                continue
            pct = C._safe_finite_float(h.get("in_zone_pct")) or 0.0
            f0 = C._safe_finite_float(h.get("avg_f0")) or 0.0
            lines.append(f"• {h.get('date', '')}  {h.get('goal', '')}: {pct:.0f}% in zone · {f0:.0f} Hz")
        self.hist_lbl.setText("\n".join(lines) if lines else "Complete a practice session to track your pitch & resonance progress.")

    def feed_telemetry(self, m: dict, live: bool) -> None:
        self._engine_live = bool(live)
        if not live:
            self.pitch_graph.set_live(False)
            if self._active:
                self._finish_session()
            return
        f0 = float(m.get("f0", 0.0))
        f1 = float(m.get("f1", 0.0))
        f2 = float(m.get("f2", 0.0))
        h12 = float(m.get("h12", 8.0))
        tim = float(m.get("timbre", 0.0))
        self.pitch_graph.set_live(True)
        self.pitch_graph.add(f0, f0)
        if f1 > 0 and f2 > 0:
            self.vowel_space.add(f1, f2)
        # Coach evaluates natural voice weight (not bypassed DSP h1 boost)
        self.weight_meter.set_values(h12, 0.0)
        if self._active and f0 > 45.0:
            self._voiced_ticks += 1
            self._f0_sum += f0
            if self._band[0] <= f0 <= self._band[1]:
                self._in_zone_ticks += 1
            if tim > 0:
                self._vtl_sum += tim
                self._vtl_n += 1
            pct = 100.0 * self._in_zone_ticks / self._voiced_ticks
            self.score_lbl.setText(f"In target zone: {pct:.0f}%")
            self.avg_f0_lbl.setText(f"Avg pitch: {self._f0_sum / self._voiced_ticks:.0f} Hz")
            if self._vtl_n:
                self.avg_vtl_lbl.setText(f"Resonance: {self._vtl_sum / self._vtl_n:.0f} Hz")
