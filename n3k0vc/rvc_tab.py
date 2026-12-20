"""Dedicated 'Persona / Neural' tab for optional RVC v2 ONNX voice conversion.

Clearly separated from the Pure-DSP voice changer and explicitly communicates that Persona
models replace vocal timbre with a different voice identity (they will NOT sound like the user).
Handles 1-click download of MIT-licensed base models (ContentVec + FCPE), importing user .onnx
voices + optional .npy feature indices, live parameter tuning, and GPU/CPU inference telemetry.
"""
from __future__ import annotations

import shutil
import threading
import urllib.request
from pathlib import Path

from PySide6.QtCore import Qt, QThread, Signal
from PySide6.QtWidgets import (QComboBox, QFileDialog, QFrame, QGridLayout, QHBoxLayout, QMessageBox, QProgressBar,
                               QPushButton, QSpinBox, QVBoxLayout, QWidget)

from . import config as C
from . import theme as T
from .widgets import ParamRow, Segmented, ToggleRow, label

EP_NAMES = {
    0: "CPU",
    1: "DirectML GPU",
    2: "CUDA GPU",
    3: "ROCm GPU",
    4: "MIGraphX GPU",
}

MIN_BASE_SIZES = {
    C.RVC_VEC_FILENAME: 100_000_000,   # ContentVec v2 (~378 MB)
    C.RVC_FCPE_FILENAME: 10_000_000,   # FCPE pitch (~41 MB)
}


def _valid_base_file(path: Path) -> bool:
    min_sz = MIN_BASE_SIZES.get(path.name, 1_000_000)
    try:
        return path.exists() and path.stat().st_size >= min_sz
    except OSError:
        return False


class BaseModelDownloader(QThread):
    """Streams ContentVec + FCPE ONNX base models to C.RVC_MODELS_DIR with atomic rename."""

    progress = Signal(int, str)  # (percent 0..100, status text)
    finished_ok = Signal(bool, str)  # (ok, message)

    def __init__(self, parent=None) -> None:
        super().__init__(parent)
        self._cancel = False
        self._lock = threading.Lock()
        self._resp = None
        self._ok = False
        self._msg = ""
        self.finished.connect(self._deliver)

    def _deliver(self) -> None:
        self.finished_ok.emit(self._ok, self._msg)

    def _finish(self, ok: bool, msg: str) -> None:
        self._ok = ok
        self._msg = msg

    def cancel(self) -> None:
        self._cancel = True
        with self._lock:
            resp = self._resp
        if resp is not None:
            try:
                resp.close()
            except Exception:
                pass

    def run(self) -> None:
        try:
            C.RVC_MODELS_DIR.mkdir(parents=True, exist_ok=True)
            C.RVC_VOICES_DIR.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            self._finish(False, f"Could not create models folder: {exc}")
            return

        total_files = len(C.RVC_BASE_DOWNLOADS)
        for idx, (fname, url, desc) in enumerate(C.RVC_BASE_DOWNLOADS):
            if self._cancel:
                self._finish(False, "Download cancelled")
                return
            dst = C.RVC_MODELS_DIR / fname
            if _valid_base_file(dst):
                self.progress.emit(int(100 * (idx + 1) / total_files), f"Already installed: {fname}")
                continue
            tmp = dst.with_suffix(".onnx.part")
            min_sz = MIN_BASE_SIZES.get(fname, 1_000_000)
            try:
                req = urllib.request.Request(url, headers={"User-Agent": f"N3K0-Voice-Changer/{C.VERSION}"})
                with urllib.request.urlopen(req, timeout=30) as resp:
                    with self._lock:
                        self._resp = resp
                    try:
                        total = int(resp.headers.get("Content-Length") or 0)
                        done = 0
                        with open(tmp, "wb") as fp:
                            while True:
                                if self._cancel:
                                    raise InterruptedError("cancelled")
                                chunk = resp.read(262144)
                                if not chunk:
                                    break
                                fp.write(chunk)
                                done += len(chunk)
                                mb_done = done / (1024 * 1024)
                                if total > 0:
                                    mb_tot = total / (1024 * 1024)
                                    frac = (idx + done / total) / total_files
                                    self.progress.emit(
                                        int(min(99, frac * 100)),
                                        f"Downloading {fname} ({mb_done:.1f} / {mb_tot:.1f} MB) — {desc}",
                                    )
                                else:
                                    self.progress.emit(
                                        int(100 * idx / total_files),
                                        f"Downloading {fname} ({mb_done:.1f} MB)…",
                                    )
                        if self._cancel:
                            raise InterruptedError("cancelled")
                        if total > 0 and done < total:
                            raise OSError(f"incomplete download ({done} / {total} bytes)")
                        if done < min_sz:
                            raise OSError(f"downloaded file unexpectedly small ({done} bytes)")
                    finally:
                        with self._lock:
                            self._resp = None
                tmp.replace(dst)
            except InterruptedError:
                try:
                    tmp.unlink(missing_ok=True)
                except OSError:
                    pass
                self._finish(False, "Download cancelled")
                return
            except Exception as exc:
                try:
                    tmp.unlink(missing_ok=True)
                except OSError:
                    pass
                if self._cancel:
                    self._finish(False, "Download cancelled")
                else:
                    self._finish(False, f"Failed downloading {fname}: {exc}")
                return
        self.progress.emit(100, "Base models ready (ContentVec + FCPE)")
        self._finish(True, "RVC v2 base models downloaded and ready")


class PersonaTab(QWidget):
    """Self-contained Persona / Neural Mode tab (RVC v2 ONNX)."""

    paramChanged = Signal(str, float)
    enableChanged = Signal(bool)
    loadRequested = Signal(str, str, str, str)  # (voice, vec, fcpe, index)
    unloadRequested = Signal()
    configDirty = Signal()
    toastRequested = Signal(str, str, int)  # (msg, color, ms)

    def __init__(self, cfg: dict, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.cfg = cfg
        self.downloader: BaseModelDownloader | None = None
        self._voices: list[Path] = []
        self._last_rvc_state = 0
        self._loaded_key: tuple[str, str, str, str, int] | None = None
        self._load_in_flight = False
        self._build()
        self.load_from_cfg()
        self.refresh_models()

    def _build(self) -> None:
        lay = QVBoxLayout(self)
        lay.setContentsMargins(4, 10, 4, 4)
        lay.setSpacing(10)

        # ---- Unmistakable Identity Notice Banner
        banner = QFrame()
        banner.setObjectName("PersonaBanner")
        banner.setStyleSheet(
            "#PersonaBanner { background: rgba(245, 158, 11, 0.12); "
            "border: 1px solid rgba(245, 158, 11, 0.42); border-radius: 12px; }"
        )
        bl = QVBoxLayout(banner)
        bl.setContentsMargins(12, 10, 12, 10)
        bl.setSpacing(4)
        bt = label("⚠  Persona / Neural Mode (RVC v2 ONNX) — Different Voice Identity", wrap=True)
        bt.setStyleSheet("color: #fde68a; font-weight: 700; font-size: 10pt;")
        bl.addWidget(bt)
        bd = label(
            "Replaces your vocal timbre with a chosen voice model — it will NOT sound like your own voice. "
            "Your real accent, timing, melody, breaths and laughs stay natural. "
            "Works best on a GPU (Windows DirectML supports AMD, NVIDIA & Intel; CUDA/ROCm on Linux); "
            "CPU fallback works with larger chunk latency. Keep this off to use the Pure-DSP voice changer.",
            "Muted",
            wrap=True,
        )
        bl.addWidget(bd)
        lay.addWidget(banner)

        # ---- Master enable toggle + live status
        self.enable_row = ToggleRow(
            "Enable Persona / Neural Mode (RVC v2)",
            "Routes your mic through the selected RVC v2 .onnx Persona model instead of Pure DSP.",
            False,
        )
        self.enable_row.toggle.toggled.connect(self._on_enable_toggled)
        lay.addWidget(self.enable_row)

        st_row = QHBoxLayout()
        st_row.setSpacing(8)
        self.status_lbl = label("Status: inactive (using Pure DSP)", "Faint", wrap=True)
        st_row.addWidget(self.status_lbl, 1)
        self.unload_btn = QPushButton("Unload")
        self.unload_btn.setToolTip("Unload ONNX Persona sessions from RAM/VRAM")
        self.unload_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.unload_btn.clicked.connect(self._on_unload_clicked)
        self.unload_btn.hide()
        st_row.addWidget(self.unload_btn)
        lay.addLayout(st_row)

        # ---- Base models (ContentVec + FCPE)
        base_box = QFrame()
        base_box.setObjectName("SubCard")
        bbl = QVBoxLayout(base_box)
        bbl.setContentsMargins(12, 8, 12, 8)
        bbl.setSpacing(6)
        brow = QHBoxLayout()
        self.base_lbl = label("Base models (ContentVec + FCPE): checking…", "Muted", wrap=True)
        brow.addWidget(self.base_lbl, 1)
        self.dl_btn = QPushButton("Download base models")
        self.dl_btn.setObjectName("Primary")
        self.dl_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.dl_btn.clicked.connect(self._on_download_clicked)
        brow.addWidget(self.dl_btn)
        bbl.addLayout(brow)
        self.dl_bar = QProgressBar()
        self.dl_bar.setRange(0, 100)
        self.dl_bar.setFixedHeight(8)
        self.dl_bar.setTextVisible(False)
        self.dl_bar.hide()
        bbl.addWidget(self.dl_bar)
        lay.addWidget(base_box)

        # ---- Voice Persona .onnx selector + optional .npy index
        g = QGridLayout()
        g.setHorizontalSpacing(10)
        g.setVerticalSpacing(8)
        g.addWidget(label("Persona voice (.onnx)", "Muted"), 0, 0)
        self.voice_combo = QComboBox()
        self.voice_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.voice_combo.setMinimumContentsLength(14)
        self.voice_combo.activated.connect(lambda _i: self._on_voice_selected())
        g.addWidget(self.voice_combo, 0, 1)
        vbtns = QHBoxLayout()
        vbtns.setSpacing(6)
        self.import_btn = QPushButton("Import .onnx…")
        self.import_btn.setToolTip(
            "Import any RVC v2 voice model (.onnx, 768-d, 32/40/48 kHz).\n"
            "Have a .pth RVC v2 checkpoint? Export it to .onnx in one click using Applio or RVC WebUI."
        )
        self.import_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.import_btn.clicked.connect(self._import_voice)
        vbtns.addWidget(self.import_btn)
        self.folder_btn = QPushButton("Folder")
        self.folder_btn.setToolTip("Open the Persona voices folder")
        self.folder_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.folder_btn.clicked.connect(self._open_voices_folder)
        vbtns.addWidget(self.folder_btn)
        self.reload_btn = QPushButton("⟳")
        self.reload_btn.setFixedWidth(34)
        self.reload_btn.setToolTip("Rescan Persona voices folder")
        self.reload_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.reload_btn.clicked.connect(self.refresh_models)
        vbtns.addWidget(self.reload_btn)
        g.addLayout(vbtns, 0, 2)

        g.addWidget(label("Feature index (.npy)", "Muted"), 1, 0)
        self.index_lbl = label("None (optional)", "Faint", wrap=True)
        g.addWidget(self.index_lbl, 1, 1)
        ibtns = QHBoxLayout()
        ibtns.setSpacing(6)
        self.idx_browse = QPushButton("Browse…")
        self.idx_browse.setToolTip("Optional NumPy .npy feature matrix exported from an RVC .index file")
        self.idx_browse.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.idx_browse.clicked.connect(self._browse_index)
        ibtns.addWidget(self.idx_browse)
        self.idx_clear = QPushButton("Clear")
        self.idx_clear.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.idx_clear.clicked.connect(self._clear_index)
        ibtns.addWidget(self.idx_clear)
        g.addLayout(ibtns, 1, 2)
        g.setColumnStretch(1, 1)
        lay.addLayout(g)

        # ---- Pitch & conversion controls
        self.auto_pitch = ToggleRow(
            "Auto-match pitch to target",
            "Uses your learned pitch profile + the main Target pitch slider to pick the semitone shift automatically.",
            False,
        )
        self.auto_pitch.toggle.toggled.connect(self._on_auto_pitch)
        lay.addWidget(self.auto_pitch)
        self._auto_pitch_desc = self.auto_pitch.findChildren(type(self.status_lbl))[-1]

        self.pitch_row = ParamRow(
            "rvc_pitch_st", "Persona pitch shift", -24.0, 24.0, 0.5, "{:+.1f} st", 0.0,
            "Transpose into the Persona voice's natural pitch range (e.g. +6 to +12 st male → female, "
            "−6 to −12 st female → male).", 0.0,
        )
        self.pitch_row.changed.connect(self._on_slider)
        self.pitch_row.reset.connect(lambda _k: self._reset_slider(self.pitch_row, 0.0))
        lay.addWidget(self.pitch_row)

        self.protect_row = ParamRow(
            "rvc_protect", "Consonant protect", 0.0, 0.5, 0.01, "{:.2f}", 0.33,
            "Protects voiceless consonants (s, t, f, breaths) from index artefacts (0.33 default; 0.50 maximum).", None,
        )
        self.protect_row.changed.connect(self._on_slider)
        self.protect_row.reset.connect(lambda _k: self._reset_slider(self.protect_row, 0.33))
        lay.addWidget(self.protect_row)

        self.index_row = ParamRow(
            "rvc_index_rate", "Index strength", 0.0, 1.0, 0.05, "{:.0%}", 0.35,
            "How strongly to blend retrieved target-speaker features when a .npy feature index is loaded.", None,
        )
        self.index_row.changed.connect(self._on_slider)
        self.index_row.reset.connect(lambda _k: self._reset_slider(self.index_row, 0.35))
        lay.addWidget(self.index_row)

        self.rms_row = ParamRow(
            "rvc_rms_mix", "Loudness match", 0.0, 1.0, 0.05, "{:.0%}", 0.25,
            "Follows your original syllable dynamics so whispers stay soft and loud speech stays expressive.", None,
        )
        self.rms_row.changed.connect(self._on_slider)
        self.rms_row.reset.connect(lambda _k: self._reset_slider(self.rms_row, 0.25))
        lay.addWidget(self.rms_row)

        # ---- Chunk size, accelerator, speaker ID
        perf = QGridLayout()
        perf.setHorizontalSpacing(10)
        perf.setVerticalSpacing(8)
        perf.addWidget(label("Chunk latency", "Muted"), 0, 0)
        self.chunk_seg = Segmented([
            (80, "80 ms", "Lowest latency (needs fast GPU; ~220 ms total)"),
            (120, "120 ms", "Balanced GPU latency (~300 ms total)"),
            (160, "160 ms", "Recommended default (~380 ms total, smooth SOLA)"),
            (240, "240 ms", "Highest quality / safest on CPU (~540 ms total)"),
        ])
        self.chunk_seg.changed.connect(self._on_chunk_changed)
        perf.addWidget(self.chunk_seg, 0, 1, 1, 2)

        perf.addWidget(label("Accelerator", "Muted"), 1, 0)
        self.ep_seg = Segmented([
            (0, "Auto", "Use GPU (DirectML / CUDA / ROCm) when available, otherwise CPU"),
            (2, "GPU", "Prefer GPU Execution Provider (DirectML / CUDA / ROCm)"),
            (1, "CPU", "Force CPU execution"),
        ])
        self.ep_seg.changed.connect(self._on_ep_changed)
        perf.addWidget(self.ep_seg, 1, 1)

        sid_row = QHBoxLayout()
        sid_row.addWidget(label("Speaker ID", "Muted"))
        self.sid_spin = QSpinBox()
        self.sid_spin.setRange(0, 63)
        self.sid_spin.setFixedWidth(64)
        self.sid_spin.setToolTip("Speaker ID for multi-speaker RVC models (0 for single-speaker models)")
        self.sid_spin.valueChanged.connect(self._on_sid_changed)
        sid_row.addWidget(self.sid_spin)
        perf.addLayout(sid_row, 1, 2)
        perf.setColumnStretch(1, 1)
        lay.addLayout(perf)

        lay.addWidget(label(
            "Tip: Export any RVC v2 .pth voice checkpoint to .onnx (v2 / 768-d, 32k/40k/48k) in Applio or "
            "RVC WebUI and import it above. Models stay 100% local on your machine.",
            "Faint",
            wrap=True,
        ))
        lay.addStretch(1)

    # ---- Paths & model discovery
    def base_paths(self) -> tuple[Path, Path]:
        return C.RVC_MODELS_DIR / C.RVC_VEC_FILENAME, C.RVC_MODELS_DIR / C.RVC_FCPE_FILENAME

    def set_target_hz_hint(self, target_hz: float) -> None:
        if hasattr(self, "_auto_pitch_desc") and self._auto_pitch_desc is not None:
            self._auto_pitch_desc.setText(
                f"Uses your learned pitch profile + Target pitch ({target_hz:.0f} Hz) to pick the semitone shift automatically."
            )

    def base_models_ready(self) -> bool:
        vec, _fcpe = self.base_paths()
        return _valid_base_file(vec)

    def selected_voice_path(self) -> str:
        idx = self.voice_combo.currentIndex()
        if 0 <= idx < len(self._voices):
            return str(self._voices[idx])
        p = str(self.cfg.get("rvc_voice_path") or "")
        return p if (p and Path(p).exists()) else ""

    def selected_index_path(self) -> str:
        p = str(self.cfg.get("rvc_index_path") or "")
        return p if (p and Path(p).exists()) else ""

    def active_paths_tuple(self) -> tuple[str, str, str, str]:
        voice = self.selected_voice_path()
        vec, fcpe = self.base_paths()
        vec_s = str(vec) if _valid_base_file(vec) else ""
        fcpe_s = str(fcpe) if _valid_base_file(fcpe) else ""
        idx_s = self.selected_index_path()
        return voice, vec_s, fcpe_s, idx_s

    def _current_load_key(self) -> tuple[str, str, str, str, int]:
        v, c, f, i = self.active_paths_tuple()
        return (v, c, f, i, int(self.ep_seg.value()))

    @staticmethod
    def _has_bad_path_chars(*paths: str) -> bool:
        return any(("|" in p or "\n" in p or "\r" in p) for p in paths if p)

    def mark_cli_loaded(self) -> None:
        key = self._current_load_key()
        if key[0] and key[1]:
            self._loaded_key = key
            self._load_in_flight = True

    def _request_load_if_needed(self, force: bool = False) -> None:
        key = self._current_load_key()
        v, c, f, i, _ep = key
        if not v or not c:
            return
        if self._has_bad_path_chars(v, c, f, i):
            self.toastRequested.emit("Model path cannot contain '|' or newline characters", T.RED, 4500)
            return
        if force or key != self._loaded_key:
            self._loaded_key = key
            self._load_in_flight = True
            self.loadRequested.emit(v, c, f, i)

    def refresh_models(self) -> None:
        vec, fcpe = self.base_paths()
        has_vec = _valid_base_file(vec)
        has_fcpe = _valid_base_file(fcpe)
        if has_vec and has_fcpe:
            self.base_lbl.setText("✓ Base models installed (ContentVec v2 + FCPE pitch)")
            self.base_lbl.setStyleSheet("color: #86efac; font-size: 9.5pt;")
            self.dl_btn.setText("Re-verify")
        elif has_vec:
            self.base_lbl.setText("ContentVec ready · FCPE missing (using Viterbi fallback; download recommended)")
            self.base_lbl.setStyleSheet("color: #fde68a; font-size: 9.5pt;")
            self.dl_btn.setText("Download FCPE")
        else:
            self.base_lbl.setText("Base models not downloaded yet (ContentVec + FCPE, ~425 MB, MIT)")
            self.base_lbl.setStyleSheet(f"color: {T.MUTED}; font-size: 9.5pt;")
            self.dl_btn.setText("Download base models")

        self._voices = []
        if C.RVC_VOICES_DIR.exists():
            self._voices = sorted(C.RVC_VOICES_DIR.glob("*.onnx"), key=lambda p: p.name.lower())
        saved = str(self.cfg.get("rvc_voice_path") or "")
        saved_missing = bool(saved and not Path(saved).exists())
        if saved_missing:
            saved = ""
            self.cfg["rvc_voice_path"] = ""
        elif saved and all(str(v) != saved for v in self._voices):
            self._voices.append(Path(saved))

        self.voice_combo.blockSignals(True)
        self.voice_combo.clear()
        if not self._voices:
            self.voice_combo.addItem("No .onnx voice imported yet — click Import .onnx…", "")
            self.cfg["rvc_voice_path"] = ""
        else:
            for p in self._voices:
                self.voice_combo.addItem(p.stem, str(p))
            sel = next((i for i, p in enumerate(self._voices) if str(p) == saved), 0)
            self.voice_combo.setCurrentIndex(sel)
            if not saved_missing and saved != str(self._voices[sel]):
                self.cfg["rvc_voice_path"] = str(self._voices[sel])
        self.voice_combo.blockSignals(False)

        # Never leave Persona armed when ContentVec or the saved voice disappeared
        if self.enable_row.toggle.isChecked() and (not has_vec or not self._voices or saved_missing):
            self.enable_row.toggle.blockSignals(True)
            self.enable_row.toggle.setChecked(False)
            self.enable_row.toggle.sync()
            self.enable_row.toggle.blockSignals(False)
            self.cfg["rvc_enable"] = False
            self._loaded_key = None
            self._load_in_flight = False
            self.enableChanged.emit(False)
            self.paramChanged.emit("rvc_enable", 0.0)
            self.configDirty.emit()

        idx_p = self.selected_index_path()
        self.index_lbl.setText(Path(idx_p).name if idx_p else "None (optional)")
        self.index_lbl.setToolTip(idx_p if idx_p else "")
        self.index_row.setEnabled(bool(idx_p))
        self.idx_clear.setEnabled(bool(idx_p))

    def load_from_cfg(self) -> None:
        c = self.cfg
        want_on = bool(c.get("rvc_enable", False))
        v_p, c_p, _f, _i = self.active_paths_tuple()
        if want_on and (not v_p or not c_p):
            want_on = False
            c["rvc_enable"] = False
        self.enable_row.toggle.blockSignals(True)
        self.enable_row.toggle.setChecked(want_on)
        self.enable_row.toggle.sync()
        self.enable_row.toggle.blockSignals(False)

        self.auto_pitch.toggle.blockSignals(True)
        self.auto_pitch.toggle.setChecked(bool(c.get("rvc_auto_pitch", False)))
        self.auto_pitch.toggle.sync()
        self.auto_pitch.toggle.blockSignals(False)

        self.pitch_row.set_value(float(c.get("rvc_pitch_st", 0.0)))
        self.pitch_row.setEnabled(not bool(c.get("rvc_auto_pitch", False)))
        self.protect_row.set_value(float(c.get("rvc_protect", 0.33)))
        self.index_row.set_value(float(c.get("rvc_index_rate", 0.35)))
        self.rms_row.set_value(float(c.get("rvc_rms_mix", 0.25)))
        self.chunk_seg.set_value(int(c.get("rvc_chunk_ms", 160)), animate=False)
        self.ep_seg.set_value(int(c.get("rvc_ep", 0)), animate=False)
        self.sid_spin.blockSignals(True)
        self.sid_spin.setValue(int(c.get("rvc_sid", 0)))
        self.sid_spin.blockSignals(False)

    def save_into_cfg(self) -> None:
        self.cfg.update(
            rvc_enable=self.enable_row.toggle.isChecked(),
            rvc_voice_path=self.selected_voice_path(),
            rvc_index_path=self.selected_index_path(),
            rvc_pitch_st=round(self.pitch_row.value(), 2),
            rvc_auto_pitch=self.auto_pitch.toggle.isChecked(),
            rvc_protect=round(self.protect_row.value(), 3),
            rvc_index_rate=round(self.index_row.value(), 3),
            rvc_rms_mix=round(self.rms_row.value(), 3),
            rvc_chunk_ms=int(self.chunk_seg.value()),
            rvc_ep=int(self.ep_seg.value()),
            rvc_sid=int(self.sid_spin.value()),
        )

    def engine_params(self) -> dict[str, float]:
        return {
            "rvc_enable": 1.0 if self.enable_row.toggle.isChecked() else 0.0,
            "rvc_pitch_st": self.pitch_row.value(),
            "rvc_auto_pitch": 1.0 if self.auto_pitch.toggle.isChecked() else 0.0,
            "rvc_protect": self.protect_row.value(),
            "rvc_index_rate": self.index_row.value(),
            "rvc_rms_mix": self.rms_row.value(),
            "rvc_chunk_ms": float(self.chunk_seg.value()),
            "rvc_ep": float(self.ep_seg.value()),
            "rvc_sid": float(self.sid_spin.value()),
        }

    # ---- Telemetry update from MainWindow._on_meter
    def update_telemetry(self, m: dict, live: bool) -> None:
        if not live:
            self._last_rvc_state = 0
            self._loaded_key = None
            self._load_in_flight = False
            self.unload_btn.hide()
            if self.enable_row.toggle.isChecked():
                self.status_lbl.setText("Status: armed — press Start to run Persona Mode")
                self.status_lbl.setStyleSheet("color: #fde68a; font-size: 9pt;")
            else:
                self.status_lbl.setText("Status: inactive (using Pure DSP)")
                self.status_lbl.setStyleSheet(f"color: {T.FAINT}; font-size: 9pt;")
            return

        rvc_st = int(m.get("rvc", 0))
        rvc_ms = float(m.get("rvc_ms", 0.0))
        rvc_ep = int(m.get("rvc_ep", 0))
        rvc_sr = int(m.get("rvc_sr", 0))
        ep_name = EP_NAMES.get(rvc_ep, "CPU")
        chunk_ms = int(self.chunk_seg.value())
        self.unload_btn.setVisible(rvc_st == 2)

        if rvc_st == 3:
            self.status_lbl.setText("Status: loading ONNX Persona models…")
            self.status_lbl.setStyleSheet("color: #fde68a; font-size: 9.5pt;")
        elif rvc_st == 1:
            self._load_in_flight = False
            sr_txt = f" · {rvc_sr // 1000} kHz" if rvc_sr > 0 else ""
            if rvc_ms > chunk_ms * 0.95:
                self.status_lbl.setText(
                    f"⚠ Active ({ep_name}{sr_txt}) · {rvc_ms:.0f} ms > {chunk_ms} ms chunk — "
                    "increase Chunk latency or use GPU"
                )
                self.status_lbl.setStyleSheet("color: #fca5a5; font-size: 9.5pt; font-weight: 600;")
            else:
                ms_txt = f"{rvc_ms:.0f} ms / {chunk_ms} ms" if rvc_ms > 0.5 else "silent (0% load)"
                self.status_lbl.setText(f"● Active ({ep_name}{sr_txt}) · inference {ms_txt}")
                self.status_lbl.setStyleSheet("color: #86efac; font-size: 9.5pt; font-weight: 600;")
        elif rvc_st == 2:
            self._load_in_flight = False
            sr_txt = f", {rvc_sr // 1000} kHz" if rvc_sr > 0 else ""
            self.status_lbl.setText(f"Model loaded ({ep_name}{sr_txt}) · toggle ON above to activate")
            self.status_lbl.setStyleSheet(f"color: {T.MUTED}; font-size: 9pt;")
        elif rvc_st == -1:
            self._load_in_flight = False
            self._loaded_key = None
            self.status_lbl.setText("⚠ Failed to load model — check that it is a valid RVC v2 (768-d) .onnx file")
            self.status_lbl.setStyleSheet("color: #fca5a5; font-size: 9.5pt;")
            if self._last_rvc_state != -1:
                self.toastRequested.emit("Failed to load RVC Persona model (verify RVC v2 768-d .onnx)", T.RED, 4500)
        else:
            if self._load_in_flight and self.enable_row.toggle.isChecked():
                self.status_lbl.setText("Status: loading ONNX Persona models…")
                self.status_lbl.setStyleSheet("color: #fde68a; font-size: 9.5pt;")
            else:
                self._loaded_key = None
                if self.enable_row.toggle.isChecked():
                    self.status_lbl.setText("Status: download base models and import a .onnx voice to activate")
                    self.status_lbl.setStyleSheet("color: #fde68a; font-size: 9pt;")
                else:
                    self.status_lbl.setText("Status: inactive (using Pure DSP)")
                    self.status_lbl.setStyleSheet(f"color: {T.FAINT}; font-size: 9pt;")
        self._last_rvc_state = rvc_st

    def _on_unload_clicked(self) -> None:
        self._loaded_key = None
        self._load_in_flight = False
        self.unload_btn.hide()
        self.unloadRequested.emit()
        self.toastRequested.emit("Unloaded Persona ONNX models from memory", T.TEXT, 2200)

    # ---- Handlers
    def _on_enable_toggled(self, on: bool) -> None:
        if on:
            voice, vec, fcpe, idx = self.active_paths_tuple()
            if not vec or not voice or self._has_bad_path_chars(voice, vec, fcpe, idx):
                self.enable_row.toggle.blockSignals(True)
                self.enable_row.toggle.setChecked(False)
                self.enable_row.toggle.sync()
                self.enable_row.toggle.blockSignals(False)
                if not vec:
                    self.toastRequested.emit("Download base models (ContentVec + FCPE) first", T.AMBER, 3500)
                elif not voice:
                    self.toastRequested.emit("Import an RVC v2 .onnx Persona voice model first", T.AMBER, 3500)
                else:
                    self.toastRequested.emit("Model path cannot contain '|' or newline characters", T.RED, 4500)
                return
            self._request_load_if_needed(force=False)
        self.enableChanged.emit(on)
        self.paramChanged.emit("rvc_enable", 1.0 if on else 0.0)
        self.configDirty.emit()

    def _on_voice_selected(self) -> None:
        voice = self.selected_voice_path()
        self.cfg["rvc_voice_path"] = voice
        if voice and self.base_models_ready() and self.enable_row.toggle.isChecked():
            self._request_load_if_needed(force=False)
        self.configDirty.emit()

    def _on_auto_pitch(self, on: bool) -> None:
        self.pitch_row.setEnabled(not on)
        self.paramChanged.emit("rvc_auto_pitch", 1.0 if on else 0.0)
        self.configDirty.emit()

    def _on_slider(self, key: str, value: float) -> None:
        self.paramChanged.emit(key, value)
        self.configDirty.emit()

    def _reset_slider(self, row: ParamRow, val: float) -> None:
        row.set_value(val)
        self._on_slider(row.key, val)

    def _on_chunk_changed(self, ms: int) -> None:
        self.paramChanged.emit("rvc_chunk_ms", float(ms))
        self.configDirty.emit()

    def _on_ep_changed(self, ep: int) -> None:
        self.paramChanged.emit("rvc_ep", float(ep))
        if self.enable_row.toggle.isChecked():
            self._request_load_if_needed(force=True)
        else:
            self._loaded_key = None
        self.configDirty.emit()

    def _on_sid_changed(self, sid: int) -> None:
        self.paramChanged.emit("rvc_sid", float(sid))
        self.configDirty.emit()

    def _on_download_clicked(self) -> None:
        if self.downloader and self.downloader.isRunning():
            self.downloader.cancel()
            self.dl_btn.setEnabled(False)
            self.base_lbl.setText("Cancelling download…")
            return
        self.dl_bar.setValue(0)
        self.dl_bar.show()
        self.dl_btn.setText("Cancel")
        dl = BaseModelDownloader(self)
        self.downloader = dl
        dl.progress.connect(self._on_dl_progress)
        dl.finished_ok.connect(lambda ok, msg, d=dl: self._on_dl_done(d, ok, msg))
        dl.finished.connect(dl.deleteLater)
        dl.start()

    def _on_dl_progress(self, pct: int, msg: str) -> None:
        self.dl_bar.setValue(pct)
        self.base_lbl.setText(msg)

    def _on_dl_done(self, dl: BaseModelDownloader, ok: bool, msg: str) -> None:
        if self.downloader is dl:
            self.downloader = None
        self.dl_bar.hide()
        self.dl_btn.setEnabled(True)
        self.refresh_models()
        if ok and self.enable_row.toggle.isChecked() and self.base_models_ready():
            self._request_load_if_needed(force=False)
        self.toastRequested.emit(msg, "#86efac" if ok else T.AMBER, 4000)

    def _import_voice(self) -> None:
        path_str, _ = QFileDialog.getOpenFileName(
            self, "Import RVC v2 Voice Model (.onnx)", str(Path.home()), "ONNX Models (*.onnx)"
        )
        if not path_str:
            return
        src = Path(path_str)
        if self._has_bad_path_chars(src.name):
            self.toastRequested.emit("Model filename cannot contain '|' or newline characters", T.RED, 4500)
            return
        try:
            C.RVC_VOICES_DIR.mkdir(parents=True, exist_ok=True)
            dst = C.RVC_VOICES_DIR / src.name
            if src.resolve() != dst.resolve():
                if dst.exists():
                    ans = QMessageBox.question(
                        self,
                        "Overwrite Persona Model?",
                        f"A Persona voice named '{dst.name}' already exists.\nOverwrite it with the new file?",
                        QMessageBox.StandardButton.Yes | QMessageBox.StandardButton.No,
                        QMessageBox.StandardButton.No,
                    )
                    if ans != QMessageBox.StandardButton.Yes:
                        return
                shutil.copy2(src, dst)
                self._loaded_key = None
            self.cfg["rvc_voice_path"] = str(dst)
            self.refresh_models()
            self.toastRequested.emit(f"Imported Persona voice: {dst.stem}", "#86efac", 3000)
            if self.enable_row.toggle.isChecked() and self.base_models_ready():
                self._request_load_if_needed(force=True)
            self.configDirty.emit()
        except OSError as exc:
            self.toastRequested.emit(f"Could not import model: {exc}", T.RED, 4500)

    def _browse_index(self) -> None:
        path_str, _ = QFileDialog.getOpenFileName(
            self, "Select RVC Feature Index (.npy)", str(C.RVC_VOICES_DIR), "NumPy Feature Matrix (*.npy)"
        )
        if not path_str:
            return
        if self._has_bad_path_chars(path_str):
            self.toastRequested.emit("Index path cannot contain '|' or newline characters", T.RED, 4500)
            return
        self.cfg["rvc_index_path"] = path_str
        self.refresh_models()
        if self.enable_row.toggle.isChecked() and self.base_models_ready():
            self._request_load_if_needed(force=True)
        self.configDirty.emit()

    def _clear_index(self) -> None:
        if not self.cfg.get("rvc_index_path"):
            return
        self.cfg["rvc_index_path"] = ""
        self.refresh_models()
        if self.enable_row.toggle.isChecked() and self.base_models_ready():
            self._request_load_if_needed(force=True)
        self.configDirty.emit()

    def _open_voices_folder(self) -> None:
        import os
        import subprocess
        try:
            C.RVC_VOICES_DIR.mkdir(parents=True, exist_ok=True)
            if C.IS_WIN:
                os.startfile(str(C.RVC_VOICES_DIR))
            else:
                subprocess.Popen(["xdg-open", str(C.RVC_VOICES_DIR)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except OSError as exc:
            self.toastRequested.emit(f"Could not open voices folder: {exc}", T.RED, 3500)

    def shutdown(self) -> None:
        dl = self.downloader
        if dl and dl.isRunning():
            dl.cancel()
            if not dl.wait(3000):
                dl.setParent(None)
