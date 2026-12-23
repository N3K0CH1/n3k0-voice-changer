"""Interactive modals for N3K0 Voice Changer v3.1:
- 4-Step First-Run Setup Wizard
- Guided 2-Phase Voice Calibration Sheet
- Live Diagnostics & 1-Click Sanitized Bug Report Drawer
"""
from __future__ import annotations

import os
import platform
import sys
import webbrowser
from pathlib import Path

from PySide6.QtCore import Qt, QTimer, Signal
from PySide6.QtWidgets import (QApplication, QComboBox, QDialog, QFileDialog, QFrame, QGridLayout, QHBoxLayout, QLabel,
                               QPlainTextEdit, QProgressBar, QPushButton, QStackedWidget, QVBoxLayout, QWidget)

from . import audio
from . import config as C
from . import theme as T
from .widgets import Card, LevelMeter, ThinBar, label

CALIBRATION_SENTENCE = (
    "“When the sunlight strikes raindrops in the air, they act as a prism and form a rainbow. "
    "See how easily blue moon shadows fade into bright autumn afternoon skies.”"
)


class SetupWizardDialog(QDialog):
    """4-step zero-friction onboarding wizard: Mic Check -> Virtual Mic -> Target Apps -> Calibrate."""

    launchCalibrationRequested = Signal()
    deviceSelected = Signal(str)
    recommendDenoise = Signal(int, float)  # (mode, strength)

    def __init__(self, sources: list[tuple[str, str]], current_mic: str, parent: QWidget | None = None,
                 ws_port: int = 18730, current_denoise: tuple[int, float] | None = None) -> None:
        super().__init__(parent)
        self.setWindowTitle(f"{C.APP_NAME} — Quick Setup Wizard")
        self.setMinimumSize(690, 520)
        self._sources = list(sources)
        self._ws_port = int(ws_port)
        self._step = 0
        self._staged_denoise: tuple[int, float] | None = None
        self._init_denoise = current_denoise
        self._app_body_lbls: list[tuple[str, QLabel]] = []
        self._build(current_mic)
        self._refresh_vmic_status()

    def _build(self, current_mic: str) -> None:
        lay = QVBoxLayout(self)
        lay.setContentsMargins(20, 18, 20, 18)
        lay.setSpacing(14)

        hdr = QHBoxLayout()
        self.step_title = label("Step 1 of 4 — Microphone & Room Check", "AppTitle")
        hdr.addWidget(self.step_title, 1)
        self.step_badge = label("1 / 4", "Badge")
        hdr.addWidget(self.step_badge)
        lay.addLayout(hdr)

        self.prog = QProgressBar()
        self.prog.setRange(0, 4)
        self.prog.setValue(1)
        self.prog.setFixedHeight(6)
        self.prog.setTextVisible(False)
        lay.addWidget(self.prog)

        self.stack = QStackedWidget()
        lay.addWidget(self.stack, 1)

        # ---- Step 1: Microphone & Room Check
        p1 = QWidget()
        l1 = QVBoxLayout(p1)
        l1.setSpacing(10)
        l1.addWidget(label(
            "Choose the real microphone you speak into. N3K0 automatically refuses to capture its own "
            "virtual microphone so feedback loops can never happen.", "Muted", wrap=True))
        row1 = QHBoxLayout()
        row1.addWidget(label("Microphone", "Muted"))
        self.mic_combo = QComboBox()
        for name, desc in self._sources:
            self.mic_combo.addItem(desc, name)
        if current_mic:
            idx = self.mic_combo.findData(current_mic)
            if idx >= 0:
                self.mic_combo.setCurrentIndex(idx)
        row1.addWidget(self.mic_combo, 1)
        ref_mic = QPushButton("↻")
        ref_mic.setObjectName("IconBtn")
        ref_mic.setFixedWidth(34)
        ref_mic.setToolTip("Rescan microphones")
        ref_mic.clicked.connect(self._refresh_mics)
        row1.addWidget(ref_mic)
        l1.addLayout(row1)

        tip1 = QFrame()
        tip1.setObjectName("SubCard")
        t1l = QVBoxLayout(tip1)
        t1l.setContentsMargins(12, 10, 12, 10)
        t1l.addWidget(label("Room Noise Profile", "CardTitle"))
        t1l.addWidget(label(
            "If you have a mechanical keyboard or PC fan near your mic, enable the bundled "
            "GTCRN Neural Studio Denoiser (524 KB ONNX, ~2.4% CPU) — it removes keyboard clacks before pitch tracking.",
            "Muted", wrap=True))
        btn_row = QHBoxLayout()
        self.b_quiet = QPushButton("Quiet room (Denoiser off)")
        self.b_quiet.setObjectName("AccentChip")
        self.b_quiet.setCheckable(True)
        self.b_noisy = QPushButton("Noisy / Keyboard (GTCRN Neural Studio)")
        self.b_noisy.setObjectName("AccentChip")
        self.b_noisy.setCheckable(True)
        self.b_quiet.clicked.connect(lambda: self._stage_denoise(0, 0.0))
        self.b_noisy.clicked.connect(lambda: self._stage_denoise(1, 0.85))
        if self._init_denoise is not None:
            d_mode, d_str = self._init_denoise
            self.b_noisy.setChecked(d_str > 0.01 and d_mode == 1)
            self.b_quiet.setChecked(d_str <= 0.01)
        btn_row.addWidget(self.b_quiet)
        btn_row.addWidget(self.b_noisy)
        t1l.addLayout(btn_row)
        l1.addWidget(tip1)
        l1.addStretch(1)
        self.stack.addWidget(p1)

        # ---- Step 2: Virtual Microphone Check
        p2 = QWidget()
        l2 = QVBoxLayout(p2)
        l2.setSpacing(10)
        self.vmic_status = label("Checking virtual microphone…", "CardTitle", wrap=True)
        l2.addWidget(self.vmic_status)
        self.vmic_desc = label("", "Muted", wrap=True)
        l2.addWidget(self.vmic_desc)
        vrow = QHBoxLayout()
        recheck = QPushButton("Re-check virtual mic")
        recheck.clicked.connect(self._refresh_vmic_status)
        vrow.addWidget(recheck)
        if C.IS_WIN:
            dl_vb = QPushButton("Download VB-Cable (Free)")
            dl_vb.setObjectName("Primary")
            dl_vb.clicked.connect(lambda: webbrowser.open("https://vb-audio.com/Cable/"))
            vrow.addWidget(dl_vb)
        vrow.addStretch(1)
        l2.addLayout(vrow)
        l2.addStretch(1)
        self.stack.addWidget(p2)

        # ---- Step 3: Target App Quick-Config Cards
        p3 = QWidget()
        l3 = QVBoxLayout(p3)
        l3.setSpacing(8)
        l3.addWidget(label(
            "Select N3K0's virtual mic inside your chat/streaming app, and disable competing built-in "
            "voice filters so they don't fight N3K0's pitch & resonance shaping:", "Muted", wrap=True))
        grid = QGridLayout()
        grid.setSpacing(8)
        self._app_body_lbls = []
        for i, name in enumerate(("Discord", "VRChat / Games", "OBS Studio", "Zoom / Teams")):
            box = QFrame()
            box.setObjectName("SubCard")
            bl = QVBoxLayout(box)
            bl.setContentsMargins(12, 10, 12, 10)
            bl.setSpacing(5)
            bl.addWidget(label(name, "CardTitle"))
            body_lbl = label("", "Muted", wrap=True)
            body_lbl.setAlignment(Qt.AlignmentFlag.AlignTop | Qt.AlignmentFlag.AlignLeft)
            bl.addWidget(body_lbl, 1)
            self._app_body_lbls.append((name, body_lbl))
            grid.addWidget(box, i // 2, i % 2)
        self._update_app_cards(audio.virtual_mic_display_name(force=False))
        l3.addLayout(grid, 1)
        self.stack.addWidget(p3)

        # ---- Step 4: Guided Calibration Ready
        p4 = QWidget()
        l4 = QVBoxLayout(p4)
        l4.setSpacing(10)
        l4.addWidget(label("All Set — Personalize to Your Voice!", "CardTitle"))
        l4.addWidget(label(
            "N3K0 adapts automatically to any speaker's pitch, vocal-tract length (VTL), and vocal weight. "
            "Reading one 5-second calibration sentence locks all 4 vowel clusters immediately so your voice "
            "sounds natural from the very first word.", "Muted", wrap=True))
        cal_btn = QPushButton("Finish && Launch Guided Voice Calibration")
        cal_btn.setObjectName("Primary")
        cal_btn.clicked.connect(self._finish_and_calibrate)
        l4.addWidget(cal_btn)
        l4.addStretch(1)
        self.stack.addWidget(p4)

        # ---- Navigation Footer
        foot = QHBoxLayout()
        self.back_btn = QPushButton("Back")
        self.back_btn.setEnabled(False)
        self.back_btn.clicked.connect(self._prev)
        self.skip_btn = QPushButton("Skip Setup")
        self.skip_btn.setObjectName("Link")
        self.skip_btn.clicked.connect(self.reject)
        self.next_btn = QPushButton("Next")
        self.next_btn.setObjectName("Primary")
        self.next_btn.clicked.connect(self._next)
        foot.addWidget(self.skip_btn)
        foot.addStretch(1)
        foot.addWidget(self.back_btn)
        foot.addWidget(self.next_btn)
        lay.addLayout(foot)

    def _stage_denoise(self, mode: int, strength: float) -> None:
        self._staged_denoise = (int(mode), float(strength))
        self.b_quiet.setChecked(strength <= 0.01)
        self.b_noisy.setChecked(strength > 0.01)

    def _refresh_mics(self) -> None:
        cur = str(self.mic_combo.currentData() or "")
        sources = audio.list_devices("sources", force=True)
        self._sources = sources
        self.mic_combo.clear()
        for name, desc in sources:
            self.mic_combo.addItem(desc, name)
        if cur:
            idx = self.mic_combo.findData(cur)
            if idx >= 0:
                self.mic_combo.setCurrentIndex(idx)

    def _update_app_cards(self, vm_label: str) -> None:
        texts = {
            "Discord": (
                f"1. Input Device → {vm_label}\n"
                "2. Turn OFF Krisp Noise Suppression\n"
                "3. Turn OFF Echo Cancellation & Auto Gain Control"
            ),
            "VRChat / Games": (
                f"1. Audio → Microphone → {vm_label}\n"
                "2. Enable N3K0 Echo Cancellation if using speakers\n"
                "3. Optional: enable VRChat OSC in System"
            ),
            "OBS Studio": (
                f"1. Audio Input Capture → {vm_label}\n"
                "2. Or load the native N3K0 CLAP plugin\n"
                f"3. Overlay: http://127.0.0.1:{self._ws_port}/overlay"
            ),
            "Zoom / Teams": (
                f"1. Microphone → {vm_label}\n"
                "2. Set Background Noise Suppression to Low/Off\n"
                "3. Disable Automatic Gain Control if voice pumps"
            ),
        }
        for name, lbl in self._app_body_lbls:
            lbl.setText(texts.get(name, ""))

    def _refresh_vmic_status(self) -> None:
        if C.IS_WIN:
            sink = audio.find_vbcable_sink(force=True)
            vm_name = audio.virtual_mic_display_name(force=False)
            self._update_app_cards(vm_name)
            if sink:
                self.vmic_status.setText(f"Virtual audio cable detected: {vm_name}")
                self.vmic_status.setStyleSheet(f"color: {T.GREEN};")
                self.vmic_desc.setText("Windows virtual routing is ready out of the box.")
            else:
                self.vmic_status.setText("Virtual audio cable not found yet")
                self.vmic_status.setStyleSheet(f"color: {T.AMBER};")
                self.vmic_desc.setText(
                    "Install VB-Cable (free) or Virtual-Audio-Driver so Discord, OBS, and VRChat can receive "
                    "your transformed voice. Click Re-check right after installing — no restart needed."
                )
        else:
            self._update_app_cards(C.VIRTUAL_MIC_DESC)
            self.vmic_status.setText(f"PipeWire virtual microphone ready: {C.VIRTUAL_MIC_DESC}")
            self.vmic_status.setStyleSheet(f"color: {T.GREEN};")
            self.vmic_desc.setText(
                "On Linux (PipeWire), N3K0 creates its virtual microphone automatically the moment you go Live "
                "and safely detaches apps like VRChat before closing."
            )

    def _sync_step(self) -> None:
        titles = [
            "Step 1 of 4 — Microphone & Room Check",
            "Step 2 of 4 — Virtual Microphone Verification",
            "Step 3 of 4 — Configure Discord, VRChat & OBS",
            "Step 4 of 4 — Ready to Calibrate",
        ]
        self.stack.setCurrentIndex(self._step)
        self.step_title.setText(titles[self._step])
        self.step_badge.setText(f"{self._step + 1} / 4")
        self.prog.setValue(self._step + 1)
        self.back_btn.setEnabled(self._step > 0)
        self.next_btn.setText("Finish" if self._step == 3 else "Next")
        self.next_btn.setObjectName("" if self._step == 3 else "Primary")
        self.next_btn.style().unpolish(self.next_btn)
        self.next_btn.style().polish(self.next_btn)

    def _prev(self) -> None:
        if self._step > 0:
            self._step -= 1
            self._sync_step()

    def _commit_staged(self) -> None:
        if self.mic_combo.currentData():
            self.deviceSelected.emit(str(self.mic_combo.currentData()))
        if self._staged_denoise is not None:
            self.recommendDenoise.emit(self._staged_denoise[0], self._staged_denoise[1])

    def _next(self) -> None:
        if self._step < 3:
            self._step += 1
            self._sync_step()
        else:
            self._commit_staged()
            self.accept()

    def _finish_and_calibrate(self) -> None:
        self._commit_staged()
        self.accept()
        self.launchCalibrationRequested.emit()


class CalibrationDialog(QDialog):
    """Guided 2-Phase Voice Calibration Sheet with live noise check & 4 vowel-cluster lock indicators."""

    relearnRequested = Signal()

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setWindowTitle("Guided Voice Calibration")
        self.setMinimumSize(550, 410)
        self._phase = 0  # 0=quiet check (2s), 1=reading sentence, 2=done
        self._quiet_ticks = 0
        self._noise_db = -70.0
        self._f0 = 0.0
        self._vtl = 0.0
        self._h12 = 0.0
        self._conf = 0.0
        self._build()
        self._quiet_timer = QTimer(self)
        self._quiet_timer.timeout.connect(self._quiet_tick)
        self._quiet_timer.start(200)

    def _build(self) -> None:
        lay = QVBoxLayout(self)
        lay.setContentsMargins(20, 18, 20, 18)
        lay.setSpacing(11)

        self.phase_lbl = label("Phase 1 of 2 — Room Noise Floor Check (stay quiet for 2 seconds…)", "CardTitle", wrap=True)
        lay.addWidget(self.phase_lbl)

        self.quiet_bar = QProgressBar()
        self.quiet_bar.setRange(0, 10)
        self.quiet_bar.setValue(0)
        self.quiet_bar.setFixedHeight(5)
        self.quiet_bar.setTextVisible(False)
        lay.addWidget(self.quiet_bar)

        self.warn_lbl = label("", "Muted", wrap=True)
        self.warn_lbl.setStyleSheet(f"color: {T.AMBER}; font-weight: 600;")
        self.warn_lbl.hide()
        lay.addWidget(self.warn_lbl)

        self.prompt_box = QFrame()
        self.prompt_box.setObjectName("SubCard")
        pl = QVBoxLayout(self.prompt_box)
        pl.setContentsMargins(14, 12, 14, 12)
        self.prompt_lbl = label(CALIBRATION_SENTENCE, "", wrap=True)
        self.prompt_lbl.setStyleSheet("font-size: 10.8pt; line-height: 1.4;")
        pl.addWidget(self.prompt_lbl)
        lay.addWidget(self.prompt_box)

        # Progress meters
        row_p = QHBoxLayout()
        row_p.addWidget(label("Pitch lock", "Muted"))
        self.p_bar = ThinBar()
        row_p.addWidget(self.p_bar, 1)
        self.p_lbl = label("0%", "MonoMuted")
        row_p.addWidget(self.p_lbl)
        lay.addLayout(row_p)

        # 4 Vowel-Cluster Lock Badges (honest count of distinct vowel regions covered)
        vrow = QHBoxLayout()
        vrow.addWidget(label("Vowel clusters", "Muted"))
        self.v_badges: list[QLabel] = []
        for idx in range(1, 5):
            b = label(f"Cluster {idx}", "Badge")
            b.setToolTip("Counts distinct vowel resonance regions measured across /i/, /æ/, /a/, and /u/")
            vrow.addWidget(b)
            self.v_badges.append(b)
        vrow.addStretch(1)
        lay.addLayout(vrow)

        self.in_meter = LevelMeter(T.CYAN, T.INPUT_HI)
        lay.addWidget(self.in_meter)

        self.summary_lbl = label(
            "Measuring ambient room floor… then read the sentence above in your normal speaking voice.",
            "Muted", wrap=True)
        lay.addWidget(self.summary_lbl)

        foot = QHBoxLayout()
        reset_btn = QPushButton("Restart")
        reset_btn.clicked.connect(self._restart)
        foot.addWidget(reset_btn)
        foot.addStretch(1)
        self.cancel_btn = QPushButton("Cancel")
        self.cancel_btn.clicked.connect(self.reject)
        foot.addWidget(self.cancel_btn)
        self.done_btn = QPushButton("Apply && Close")
        self.done_btn.setObjectName("Primary")
        self.done_btn.clicked.connect(self.accept)
        foot.addWidget(self.done_btn)
        lay.addLayout(foot)

    def refresh_theme(self) -> None:
        self.in_meter.ca = T.CYAN
        self.in_meter.cb = T.INPUT_HI
        self.in_meter.update()
        self.warn_lbl.setStyleSheet(f"color: {T.AMBER}; font-weight: 600;")

    def set_warning(self, text: str) -> None:
        if text:
            self.warn_lbl.setText(text)
            self.warn_lbl.show()
        else:
            self.warn_lbl.hide()

    def learned_profile(self) -> tuple[float, float, float, float]:
        return self._f0, self._vtl, self._h12, self._conf

    def _restart(self) -> None:
        self._phase = 0
        self._quiet_ticks = 0
        self._f0 = 0.0
        self._vtl = 0.0
        self._h12 = 0.0
        self._conf = 0.0
        self.quiet_bar.setValue(0)
        self.quiet_bar.show()
        self.p_bar.set(0.0)
        self.p_lbl.setText("0%")
        for b in self.v_badges:
            b.setObjectName("Badge")
            b.style().unpolish(b)
            b.style().polish(b)
        self.done_btn.setText("Apply && Close")
        self.relearnRequested.emit()
        self.phase_lbl.setText("Phase 1 of 2 — Room Noise Floor Check (stay quiet for 2 seconds…)")
        self._quiet_timer.start(200)

    def done(self, r: int) -> None:
        self._quiet_timer.stop()
        super().done(r)

    def _quiet_tick(self) -> None:
        self._quiet_ticks += 1
        self.quiet_bar.setValue(min(10, self._quiet_ticks))
        if self._quiet_ticks >= 10:
            self._quiet_timer.stop()
            self.quiet_bar.hide()
            self._phase = 1
            self.phase_lbl.setText("Phase 2 of 2 — Read the sentence aloud at your natural volume")
            self.summary_lbl.setText(
                f"Room noise floor: {self._noise_db:.0f} dBFS "
                + ("(noisy room — GTCRN Neural Denoiser recommended)" if self._noise_db > -55.0 else "(clean room!)")
            )

    def feed_telemetry(self, m: dict) -> None:
        in_db = float(m.get("in", -90.0))
        in_pk = float(m.get("inpk", in_db + 3.0))
        self.in_meter.set(in_db, in_pk)
        if "noise" in m:
            self._noise_db = float(m["noise"])
        pprog = float(m.get("pprog", 0.0))
        vbins = int(round(float(m.get("vbins", 0.0))))
        self.p_bar.set(pprog)
        self.p_lbl.setText(f"{int(round(pprog * 100))}%")
        for i, b in enumerate(self.v_badges):
            want = "LiveBadge" if i < vbins else "Badge"
            if b.objectName() != want:
                b.setObjectName(want)
                b.style().unpolish(b)
                b.style().polish(b)
        if float(m.get("f0est", 0.0)) > 0:
            self._f0 = float(m["f0est"])
        if float(m.get("timbre", 0.0)) > 0:
            self._vtl = float(m["timbre"])
        if "h12" in m:
            self._h12 = float(m["h12"])
        if "conf" in m:
            self._conf = float(m["conf"])
        if self._phase == 1 and pprog >= 0.99 and vbins >= 4 and self._f0 > 0 and self._vtl > 0:
            self._phase = 2
            self.phase_lbl.setText("Calibration Locked — Voice Profile Ready!")
            self.done_btn.setText("Apply && Close")
            self.summary_lbl.setText(
                f"Learned baseline: {self._f0:.0f} Hz pitch · {self._vtl:.0f} Hz vocal-tract resonance · "
                f"{self._h12:+.1f} dB weight · room floor {self._noise_db:.0f} dBFS."
            )


class DiagnosticsDialog(QDialog):
    """Diagnostics & 1-click Sanitized Bug Report viewer."""

    def __init__(self, report_text: str, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setWindowTitle(f"{C.APP_NAME} — Live Diagnostics & Bug Report")
        self.setMinimumSize(620, 440)
        lay = QVBoxLayout(self)
        lay.setContentsMargins(18, 16, 18, 16)
        lay.setSpacing(10)
        lay.addWidget(label("Sanitized Diagnostics Snapshot (no usernames or secrets included)", "CardTitle"))
        self.box = QPlainTextEdit()
        self.box.setReadOnly(True)
        self.box.setPlainText(report_text)
        lay.addWidget(self.box, 1)
        foot = QHBoxLayout()
        self.copy_btn = QPushButton("Copy Sanitized Report")
        self.copy_btn.setObjectName("Primary")
        self.copy_btn.clicked.connect(self._copy_report)
        foot.addWidget(self.copy_btn)
        save_btn = QPushButton("Save Report…")
        save_btn.clicked.connect(self._save_report)
        foot.addWidget(save_btn)
        foot.addStretch(1)
        close_btn = QPushButton("Close")
        close_btn.clicked.connect(self.accept)
        foot.addWidget(close_btn)
        lay.addLayout(foot)

    def _copy_report(self) -> None:
        QApplication.clipboard().setText(self.box.toPlainText())
        self.copy_btn.setText("Copied ✓")
        QTimer.singleShot(1800, self, lambda: self.copy_btn.setText("Copy Sanitized Report"))

    def _save_report(self) -> None:
        path, _ = QFileDialog.getSaveFileName(
            self, "Save Sanitized Diagnostics Report",
            str(Path.home() / f"n3k0-diagnostics-v{C.VERSION}.txt"),
            "Text Report (*.txt);;All files (*)",
        )
        if not path:
            return
        try:
            Path(path).write_text(self.box.toPlainText(), encoding="utf-8")
        except OSError:
            pass


def _redact_sensitive(text: str) -> str:
    """Strip local home paths and OS usernames from diagnostic lines before sharing."""
    out = text
    home = str(Path.home())
    if home and len(home) > 1:
        out = out.replace(home, "<HOME>")
        out = out.replace(home.replace("\\", "/"), "<HOME>")
    for env_k in ("USER", "USERNAME", "LOGNAME"):
        u = os.environ.get(env_k, "").strip()
        if u and len(u) >= 3:
            out = out.replace(f"/{u}/", "/<USER>/").replace(f"\\{u}\\", "\\<USER>\\")
    return out


def build_diagnostics_report(cfg: dict, state: str, last_meter: dict, connected_apps: list[str],
                             warnings: list[str]) -> str:
    models_dir = C.ASSETS / "models"
    bundled = {
        name: (models_dir / name).exists()
        for name in ("flashsr.onnx", "gtcrn_simple.onnx", "swiftf0.onnx")
    }
    safe_warns = [_redact_sensitive(str(w)) for w in (warnings[-15:] if warnings else [])]
    lines = [
        f"N3K0 Voice Changer v{C.VERSION}",
        f"OS: {platform.system()} {platform.release()} ({platform.machine()})",
        f"Python: {sys.version.split()[0]} | Frozen: {getattr(sys, 'frozen', False)}",
        f"Engine binary: {C.ENGINE_BIN.name} (exists={C.ENGINE_BIN.exists()})",
        f"Engine state: {state}",
        f"Voice mode: {'Masculine' if cfg.get('voice_mode') == 1 else 'Feminine'} | Preset: {cfg.get('preset')}",
        f"Denoiser: strength={cfg.get('denoise', 0):.0%}, mode={'GTCRN Neural' if cfg.get('denoise_mode') == 1 else 'Bark DSP'}",
        f"FlashSR Neural Polish: {cfg.get('neural_polish')} | RVC Persona enabled: {cfg.get('rvc_enable')}",
        f"Low latency: {cfg.get('low_latency')} | Echo cancel: {cfg.get('echo_cancel')}",
        f"Bundled ONNX models: {bundled}",
        f"Connected apps: {connected_apps or ['none detected']}",
        f"Last telemetry: lat={last_meter.get('lat', 0):.0f} ms | bk={last_meter.get('bk', '-')} | "
        f"noise={last_meter.get('noise', 0):.1f} dB | gr={last_meter.get('gr', 0):.1f} dB | "
        f"rvc={last_meter.get('rvc', 0)} ({last_meter.get('rvc_ms', 0):.1f} ms)",
        "",
        "Recent warnings / events:",
        *(safe_warns if safe_warns else ["  (none)"]),
    ]
    return "\n".join(lines)
