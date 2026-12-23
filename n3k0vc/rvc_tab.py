"""Dedicated 'Persona / Neural' Workspace (v3.0 — RVC v2 ONNX + Bundled SwiftF0 + Native FAISS .index + Dual-Voice Morph).

Clearly separated from Pure DSP and explicitly communicates that Persona models replace vocal
timbre with a different voice identity (they will NOT sound like your own voice).
"""
from __future__ import annotations

import hashlib
import shutil
import stat
import threading
import urllib.request
from pathlib import Path

from PySide6.QtCore import QObject, Qt, Signal
from PySide6.QtWidgets import (QComboBox, QFileDialog, QFrame, QGridLayout, QHBoxLayout, QMessageBox, QProgressBar,
                               QPushButton, QScrollArea, QSpinBox, QVBoxLayout, QWidget)

from . import audio
from . import config as C
from . import theme as T
from .widgets import Card, ParamRow, Segmented, ToggleRow, label

EP_NAMES = {
    0: "CPU",
    1: "DirectML GPU",
    2: "CUDA GPU",
    3: "ROCm GPU",
    4: "MIGraphX GPU",
    5: "WebGPU",
    6: "CoreML",
    7: "OpenVINO",
}

MIN_BASE_SIZES = {
    C.RVC_VEC_FILENAME: 100_000_000,   # ContentVec v2 (~378 MB)
    C.RVC_FCPE_FILENAME: 10_000_000,   # Optional FCPE pitch (~41 MB)
}


def _valid_base_file(path: Path) -> bool:
    min_sz = MIN_BASE_SIZES.get(path.name, 1_000_000)
    try:
        return path.exists() and path.stat().st_size >= min_sz
    except OSError:
        return False


class BaseModelDownloader(QObject):
    """Streams ContentVec (+ optional FCPE) ONNX base models to C.RVC_MODELS_DIR with atomic rename.

    Uses a daemon Python thread instead of QThread so a stalled DNS/TCP connect during app exit
    cannot trigger `~QThread()` SIGABRT.
    """

    progress = Signal(int, str)
    finished_ok = Signal(bool, str)
    finished = Signal()
    _thread_done = Signal()

    def __init__(self, parent=None, verify_existing: bool = False) -> None:
        super().__init__(parent)
        self._verify_existing = bool(verify_existing)
        self._cancel = False
        self._lock = threading.Lock()
        self._resp = None
        self._ok = False
        self._msg = ""
        self._thread: threading.Thread | None = None
        self._thread_done.connect(self._deliver, Qt.ConnectionType.QueuedConnection)

    def start(self) -> None:
        if self._thread is not None:
            return
        self._thread = threading.Thread(target=self._run_wrapper, daemon=True, name="n3k0-dl")
        self._thread.start()

    def isRunning(self) -> bool:
        t = self._thread
        return t is not None and t.is_alive()

    def wait(self, msecs: int = 2000) -> bool:
        t = self._thread
        if t is None:
            return True
        if msecs < 0:
            t.join()
        else:
            t.join(msecs / 1000.0)
        return not t.is_alive()

    def _run_wrapper(self) -> None:
        try:
            self.run()
        finally:
            try:
                self._thread_done.emit()
            except RuntimeError:
                pass

    def _deliver(self) -> None:
        self.finished_ok.emit(self._ok, self._msg)
        self.finished.emit()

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

    def _emit_progress(self, pct: int, msg: str) -> None:
        try:
            self.progress.emit(pct, msg)
        except RuntimeError:
            pass

    def run(self) -> None:
        try:
            C.RVC_MODELS_DIR.mkdir(parents=True, exist_ok=True)
            C.RVC_VOICES_DIR.mkdir(parents=True, exist_ok=True)
        except OSError as exc:
            self._finish(False, f"Could not create models folder: {exc}")
            return

        total_files = len(C.RVC_BASE_DOWNLOADS)
        for idx, (fname, url, desc, expected_sha256) in enumerate(C.RVC_BASE_DOWNLOADS):
            if self._cancel:
                self._finish(False, "Download cancelled")
                return
            dst = C.RVC_MODELS_DIR / fname
            if _valid_base_file(dst):
                if self._verify_existing and expected_sha256:
                    self._emit_progress(int(100 * idx / total_files), f"Verifying SHA-256 of {fname}…")
                    h = hashlib.sha256()
                    try:
                        with open(dst, "rb") as fh:
                            while not self._cancel:
                                blk = fh.read(524288)
                                if not blk:
                                    break
                                h.update(blk)
                    except OSError:
                        h = None
                    if self._cancel:
                        self._finish(False, "Verification cancelled")
                        return
                    if h is not None and h.hexdigest().lower() == expected_sha256.lower():
                        self._emit_progress(int(100 * (idx + 1) / total_files), f"Verified OK: {fname}")
                        continue
                    # Corrupt existing file — re-download fresh copy cleanly
                else:
                    self._emit_progress(int(100 * (idx + 1) / total_files), f"Already installed: {fname}")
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
                        hasher = hashlib.sha256()
                        with open(tmp, "wb") as fp:
                            while True:
                                if self._cancel:
                                    raise InterruptedError("cancelled")
                                chunk = resp.read(262144)
                                if not chunk:
                                    break
                                fp.write(chunk)
                                hasher.update(chunk)
                                done += len(chunk)
                                mb_done = done / (1024 * 1024)
                                if total > 0:
                                    mb_tot = total / (1024 * 1024)
                                    frac = (idx + done / total) / total_files
                                    self._emit_progress(
                                        int(min(99, frac * 100)),
                                        f"Downloading {fname} ({mb_done:.1f} / {mb_tot:.1f} MB) — {desc}",
                                    )
                                else:
                                    self._emit_progress(
                                        int(100 * idx / total_files),
                                        f"Downloading {fname} ({mb_done:.1f} MB)…",
                                    )
                        if self._cancel:
                            raise InterruptedError("cancelled")
                        if total > 0 and done < total:
                            raise OSError(f"incomplete download ({done} / {total} bytes)")
                        if done < min_sz:
                            raise OSError(f"downloaded file unexpectedly small ({done} bytes)")
                        if expected_sha256:
                            got_sha = hasher.hexdigest().lower()
                            if got_sha != expected_sha256.lower():
                                raise OSError(
                                    f"SHA-256 checksum mismatch for {fname} "
                                    f"(expected {expected_sha256[:12]}…, got {got_sha[:12]}…)"
                                )
                    finally:
                        with self._lock:
                            self._resp = None
                tmp.replace(dst)
            except InterruptedError:
                tmp.unlink(missing_ok=True)
                self._finish(False, "Download cancelled")
                return
            except Exception as exc:
                tmp.unlink(missing_ok=True)
                self._finish(False, "Download cancelled" if self._cancel else f"Failed downloading {fname}: {exc}")
                return
        self._emit_progress(100, "Base models ready (ContentVec + SwiftF0/FCPE)")
        self._finish(True, "RVC v2 base models downloaded and ready")


class PersonaTab(QWidget):
    """Spacious Persona / Neural Mode Workspace (RVC v2 ONNX + Native FAISS .index + Dual-Voice Morph)."""

    paramChanged = Signal(str, float)
    enableChanged = Signal(bool)
    loadRequested = Signal(str, str, str, str)  # (voice, vec, fcpe, index)
    loadMorphRequested = Signal(str, str, str, str, str)  # (voice, vec, fcpe, index, voice2)
    unloadRequested = Signal()
    configDirty = Signal()
    toastRequested = Signal(str, str, int)

    def __init__(self, cfg: dict, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.cfg = cfg
        self.downloader: BaseModelDownloader | None = None
        self._import_worker: audio.AsyncWorker | None = None
        self._quitting = False
        self._voices: list[Path] = []
        self._last_rvc_state = 0
        self._loaded_key: tuple[str, str, str, str, str, int] | None = None
        self._load_in_flight = False
        self._engine_live = False
        self._current_voice_name = ""
        self.setAcceptDrops(True)
        self._build()
        self.load_from_cfg()
        self.refresh_models()

    def _build(self) -> None:
        outer = QVBoxLayout(self)
        outer.setContentsMargins(0, 0, 0, 0)
        outer.setSpacing(10)

        # ---- Compact, Unmistakable Identity Notice Banner
        banner = QFrame()
        banner.setObjectName("NoticeBanner")
        bl = QVBoxLayout(banner)
        bl.setContentsMargins(13, 8, 13, 8)
        bl.setSpacing(2)
        self.banner_title = label("Persona / Neural Mode (RVC v2 ONNX) — Different Voice Identity", wrap=True)
        self.banner_title.setStyleSheet(f"color: {T.AMBER}; font-weight: 700; font-size: 9.8pt;")
        bl.addWidget(self.banner_title)
        bl.addWidget(label(
            "Replaces your vocal timbre with a neural voice model (will NOT sound like your own voice). "
            "Bundled SwiftF0 pitch + native FAISS .index retrieval included; keep off for Pure DSP.",
            "Muted", wrap=True))
        outer.addWidget(banner)

        cols = QHBoxLayout()
        cols.setSpacing(12)
        outer.addLayout(cols, 1)

        # ---- Left Column: Voice Library, Base Models, Morph Voice B
        left_card = Card("Persona Voice Library", "drag & drop .onnx, .index, or .npy files")
        self.import_btn = QPushButton("Import .onnx…")
        self.import_btn.clicked.connect(self._import_voice)
        self.folder_btn = QPushButton("Folder")
        self.folder_btn.clicked.connect(self._open_voices_folder)
        self.reload_btn = QPushButton("↻")
        self.reload_btn.setObjectName("IconBtn")
        self.reload_btn.setFixedWidth(32)
        self.reload_btn.setToolTip("Rescan Persona voices folder")
        self.reload_btn.clicked.connect(self.refresh_models)
        left_card.header.addWidget(self.import_btn)
        left_card.header.addWidget(self.folder_btn)
        left_card.header.addWidget(self.reload_btn)
        cols.addWidget(left_card, 11)

        self.enable_row = ToggleRow(
            "Enable Persona / Neural Mode (RVC v2)",
            "Routes your mic through the selected RVC v2 .onnx Persona model instead of Pure DSP.",
            False,
        )
        self.enable_row.toggle.toggled.connect(self._on_enable_toggled)
        left_card.body.addWidget(self.enable_row)

        st_row = QHBoxLayout()
        st_row.setSpacing(8)
        self.status_lbl = label("Status: inactive (using Pure DSP)", "Faint", wrap=True)
        st_row.addWidget(self.status_lbl, 1)
        self.unload_btn = QPushButton("Unload")
        self.unload_btn.setToolTip("Unload ONNX Persona sessions from RAM/VRAM")
        self.unload_btn.clicked.connect(self._on_unload_clicked)
        self.unload_btn.hide()
        st_row.addWidget(self.unload_btn)
        left_card.body.addLayout(st_row)

        # Base models box (shows bundled SwiftF0 ready!)
        base_box = QFrame()
        base_box.setObjectName("SubCard")
        bbl = QVBoxLayout(base_box)
        bbl.setContentsMargins(11, 8, 11, 8)
        bbl.setSpacing(6)
        brow = QHBoxLayout()
        self.base_lbl = label("Base models (ContentVec + bundled SwiftF0): checking…", "Muted", wrap=True)
        brow.addWidget(self.base_lbl, 1)
        self.dl_btn = QPushButton("Download ContentVec")
        self.dl_btn.setObjectName("Primary")
        self.dl_btn.clicked.connect(self._on_download_clicked)
        brow.addWidget(self.dl_btn)
        bbl.addLayout(brow)
        self.dl_bar = QProgressBar()
        self.dl_bar.setRange(0, 100)
        self.dl_bar.setFixedHeight(7)
        self.dl_bar.setTextVisible(False)
        self.dl_bar.hide()
        bbl.addWidget(self.dl_bar)
        left_card.body.addWidget(base_box)

        # Primary Voice + Feature Index (.index / .npy) + Morph Voice B (full width combos — zero clipping!)
        g = QGridLayout()
        g.setHorizontalSpacing(10)
        g.setVerticalSpacing(7)
        g.addWidget(label("Primary Persona", "Muted"), 0, 0)
        self.voice_combo = QComboBox()
        self.voice_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.voice_combo.setMinimumContentsLength(16)
        self.voice_combo.activated.connect(lambda _i: self._on_voice_selected())
        g.addWidget(self.voice_combo, 0, 1, 1, 2)

        g.addWidget(label("Feature index", "Muted"), 1, 0)
        self.index_lbl = label("None (optional)", "Faint", wrap=True)
        g.addWidget(self.index_lbl, 1, 1)
        ibtns = QHBoxLayout()
        ibtns.setSpacing(5)
        self.idx_browse = QPushButton("Browse…")
        self.idx_browse.setToolTip("Native FAISS .index (Flat/IVFFlat) or NumPy .npy feature matrix")
        self.idx_browse.clicked.connect(self._browse_index)
        ibtns.addWidget(self.idx_browse)
        self.idx_clear = QPushButton("×")
        self.idx_clear.setObjectName("IconBtn")
        self.idx_clear.setFixedWidth(30)
        self.idx_clear.setToolTip("Clear feature index")
        self.idx_clear.clicked.connect(self._clear_index)
        ibtns.addWidget(self.idx_clear)
        g.addLayout(ibtns, 1, 2)

        g.addWidget(label("Morph Voice B", "Muted"), 2, 0)
        self.voice2_combo = QComboBox()
        self.voice2_combo.setSizeAdjustPolicy(QComboBox.SizeAdjustPolicy.AdjustToMinimumContentsLengthWithIcon)
        self.voice2_combo.setMinimumContentsLength(12)
        self.voice2_combo.activated.connect(lambda _i: self._on_voice2_selected())
        g.addWidget(self.voice2_combo, 2, 1)
        self.v2_clear = QPushButton("×")
        self.v2_clear.setObjectName("IconBtn")
        self.v2_clear.setFixedWidth(30)
        self.v2_clear.setToolTip("Clear Morph Voice B")
        self.v2_clear.clicked.connect(self._clear_voice2)
        g.addWidget(self.v2_clear, 2, 2)
        g.setColumnStretch(1, 1)
        left_card.body.addLayout(g)

        # Quick Persona Cards strip (scrollable)
        self.cards_wrap = QScrollArea()
        self.cards_wrap.setFrameShape(QFrame.Shape.NoFrame)
        self.cards_wrap.setWidgetResizable(True)
        self.cards_wrap.setMinimumHeight(96)
        self._cards_inner = QWidget()
        self._cards_grid = QGridLayout(self._cards_inner)
        self._cards_grid.setContentsMargins(0, 2, 0, 2)
        self._cards_grid.setSpacing(8)
        self.cards_wrap.setWidget(self._cards_inner)
        left_card.body.addWidget(self.cards_wrap, 1)

        # ---- Right Column: Persona Tuning & Hardware
        right_card = Card("Persona Tuning & Acceleration", "saved automatically per voice")
        cols.addWidget(right_card, 10)

        self.auto_pitch = ToggleRow(
            "Auto-match pitch to target",
            "Automatically shifts your learned voice pitch to the Target Pitch below.",
            False,
        )
        self.auto_pitch.toggle.toggled.connect(self._on_auto_pitch)
        right_card.body.addWidget(self.auto_pitch)

        self.rvc_rows: dict[str, ParamRow] = {}
        rvc_specs = [
            ("rvc_pitch_st", "Pitch shift", -24.0, 24.0, 1.0, "{:+.0f} st", 0.0,
             "Manual pitch shift in semitones (+12 for male → female, −12 for female → male).", 0.0),
            ("rvc_target_hz", "Target pitch (Auto)", 80.0, 320.0, 1.0, "{:.0f} Hz", 185.0,
             "Target speaking pitch used when Auto-match pitch is enabled.", None),
            ("rvc_protect", "Consonant protect", 0.0, 0.5, 0.01, "{:.2f}", 0.33,
             "Protects breaths and unvoiced s/t/f consonants from metallic artifacts.", None),
            ("rvc_index_rate", "Index blend", 0.0, 1.0, 0.05, "{:.0%}", 0.35,
             "Blends in timbre vectors from the attached FAISS .index or .npy feature file.", None),
            ("rvc_rms_mix", "Loudness envelope", 0.0, 1.0, 0.05, "{:.0%}", 0.25,
             "Matches natural speaking dynamics (0% = model loudness, 100% = strict mic envelope).", None),
            ("rvc_morph", "Voice A ↔ B morph", 0.0, 1.0, 0.05, "{:.0%}", 0.0,
             "Blend smoothly between Primary Persona (0%) and Morph Voice B (100%) in real time.", None),
        ]
        for key, title, lo, hi, step, fmt, val, tip, orig in rvc_specs:
            row = ParamRow(key, title, lo, hi, step, fmt, val, tip, orig, label_width=134)
            row.changed.connect(self._on_param)
            row.reset.connect(self._on_param_reset)
            self.rvc_rows[key] = row
            right_card.body.addWidget(row)
        self.pitch_row = self.rvc_rows["rvc_pitch_st"]

        # Compute device + Chunk latency + Speaker ID
        hw = QGridLayout()
        hw.setHorizontalSpacing(10)
        hw.setVerticalSpacing(7)
        hw.addWidget(label("Compute", "Muted"), 0, 0)
        self.ep_seg = Segmented([
            (0, "Auto", "Prefer DirectML / CUDA / ROCm / WebGPU / CoreML, fall back to CPU"),
            (1, "CPU", "Force CPU execution"),
            (2, "GPU Only", "Require GPU accelerator"),
        ])
        self.ep_seg.changed.connect(self._on_ep_changed)
        hw.addWidget(self.ep_seg, 0, 1)

        hw.addWidget(label("Chunk size", "Muted"), 1, 0)
        self.chunk_seg = Segmented([
            (80, "80 ms", "Lowest latency — fast GPU recommended (~220 ms E2E)"),
            (120, "120 ms", "Low latency — GPU (~300 ms E2E)"),
            (160, "160 ms", "Balanced GPU / fast CPU (~380 ms E2E)"),
            (240, "240 ms", "CPU-friendly (~540 ms E2E)"),
        ])
        self.chunk_seg.changed.connect(self._on_chunk_changed)
        hw.addWidget(self.chunk_seg, 1, 1)

        hw.addWidget(label("Speaker ID", "Muted"), 2, 0)
        sid_row = QHBoxLayout()
        sid_row.setSpacing(10)
        self.sid_spin = QSpinBox()
        self.sid_spin.setRange(0, 63)
        self.sid_spin.setFixedWidth(84)
        self.sid_spin.valueChanged.connect(self._on_sid_changed)
        sid_row.addWidget(self.sid_spin)
        sid_row.addWidget(label("0 for single-speaker models", "Faint"))
        sid_row.addStretch(1)
        hw.addLayout(sid_row, 2, 1)
        hw.setColumnStretch(1, 1)
        right_card.body.addLayout(hw)
        right_card.body.addStretch(1)

    def _set_status_obj(self, text: str, obj_name: str) -> None:
        self.status_lbl.setStyleSheet("")
        self.status_lbl.setText(text)
        self.status_lbl.setObjectName(obj_name)
        self.status_lbl.style().unpolish(self.status_lbl)
        self.status_lbl.style().polish(self.status_lbl)

    def refresh_theme(self) -> None:
        self.banner_title.setStyleSheet(f"color: {T.AMBER}; font-weight: 700; font-size: 9.8pt;")
        vec, _fcpe = self.base_paths()
        if not (self.downloader and self.downloader.isRunning()):
            self.base_lbl.setStyleSheet(f"color: {T.GREEN}; font-weight: 600;" if _valid_base_file(vec) else f"color: {T.AMBER};")
        if not self._engine_live:
            self.reset_engine_state()
        else:
            st = self._last_rvc_state
            if st == 3:
                self.status_lbl.setStyleSheet(f"color: {T.AMBER}; font-weight: 600;")
            elif st == 1:
                col = T.GREEN if "real-time" in self.status_lbl.text() else T.AMBER
                self.status_lbl.setStyleSheet(f"color: {col}; font-weight: 600;")
            elif st == 2:
                self.status_lbl.setStyleSheet(f"color: {T.MUTED};")
            elif st == -1:
                self.status_lbl.setStyleSheet(f"color: {T.RED}; font-weight: 600;")
            else:
                self.status_lbl.setStyleSheet(f"color: {T.FAINT};")

    # ---- Drag & drop .onnx / .index / .npy
    def dragEnterEvent(self, e) -> None:
        if e.mimeData().hasUrls():
            for u in e.mimeData().urls():
                if u.isLocalFile() and Path(u.toLocalFile()).suffix.lower() in (".onnx", ".index", ".npy"):
                    e.acceptProposedAction()
                    return

    def dropEvent(self, e) -> None:
        files: list[Path] = []
        for u in e.mimeData().urls():
            if not u.isLocalFile():
                continue
            src = Path(u.toLocalFile())
            if not src.is_file():
                continue
            if src.suffix.lower() not in (".onnx", ".index", ".npy"):
                continue
            if any(ch in src.name for ch in ("|", "\n", "\r")):
                self.toastRequested.emit(f"Skipped '{src.name}': filename cannot contain '|' or newlines", T.AMBER, 3500)
                continue
            files.append(src)
        if files:
            self._start_import_files(files, single_voice=False)

    def _start_import_files(self, files: list[Path], single_voice: bool = False) -> None:
        if self._import_worker and self._import_worker.isRunning():
            self.toastRequested.emit("Already importing a Persona file…", T.AMBER, 3000)
            return
        self.import_btn.setEnabled(False)
        self.import_btn.setText("Importing…")
        total_mb = 0.0
        for f in files:
            try:
                total_mb += f.stat().st_size / (1024 * 1024)
            except OSError:
                pass
        if total_mb >= 10.0:
            self.toastRequested.emit(f"Importing {len(files)} file(s) ({total_mb:.0f} MB) in background…", T.TEXT, 3000)

        def _copy_job():
            C.RVC_VOICES_DIR.mkdir(parents=True, exist_ok=True)
            imported = 0
            imported_voice = ""
            imported_index = ""
            last_err = ""
            for src in files:
                suf = src.suffix.lower()
                dst = C.RVC_VOICES_DIR / src.name
                tmp = dst.with_name(dst.name + ".part")
                try:
                    if src.resolve() != dst.resolve():
                        shutil.copy2(src, tmp)
                        tmp.replace(dst)
                    if suf == ".onnx":
                        imported_voice = str(dst)
                        imported += 1
                    elif suf in (".index", ".npy"):
                        imported_index = str(dst)
                        imported += 1
                except OSError as exc:
                    tmp.unlink(missing_ok=True)
                    last_err = str(exc)
            return imported, imported_voice, imported_index, last_err

        w = audio.AsyncWorker(_copy_job, self)
        self._import_worker = w

        def _on_done(res, err):
            if self._import_worker is w:
                self._import_worker = None
            w.deleteLater()
            if self._quitting:
                return
            self.import_btn.setEnabled(True)
            self.import_btn.setText("Import .onnx…")
            if err is not None or not res:
                self.toastRequested.emit(f"Could not import voice: {err}", T.RED, 4500)
                return
            imported, imported_voice, imported_index, last_err = res
            if imported <= 0:
                if last_err:
                    self.toastRequested.emit(f"Could not import voice: {last_err}", T.RED, 4500)
                return
            if imported_voice:
                self.cfg["rvc_voice_path"] = imported_voice
            if single_voice and imported_voice:
                self.refresh_models()
                self._restore_persona_profile(imported_voice)
                self.configDirty.emit()
                self.toastRequested.emit(f"Imported Persona voice '{Path(imported_voice).stem}'", T.GREEN, 3500)
            else:
                if imported_voice:
                    self._restore_persona_profile(imported_voice)
                if imported_index:
                    self.cfg["rvc_index_path"] = imported_index
                    self._update_index_label()
                    self._save_current_persona_profile()
                self.refresh_models()
                self.configDirty.emit()
                self.toastRequested.emit(f"Imported {imported} Persona file(s)", T.GREEN, 3000)
            if self.enable_row.toggle.isChecked() and self._engine_live:
                self.request_load_if_ready(force=True)

        w.done.connect(_on_done)
        w.start()

    # ---- Per-Persona saved params (fixes Phase 0 B5!)
    def _save_current_persona_profile(self) -> None:
        vpath = str(self.cfg.get("rvc_voice_path") or "")
        if not vpath:
            return
        name = Path(vpath).name
        profs = self.cfg.setdefault("persona_profiles", {})
        profs[name] = {
            "rvc_pitch_st": float(self.cfg.get("rvc_pitch_st", 0.0)),
            "rvc_auto_pitch": bool(self.cfg.get("rvc_auto_pitch", False)),
            "rvc_target_hz": float(self.cfg.get("rvc_target_hz", 185.0)),
            "rvc_protect": float(self.cfg.get("rvc_protect", 0.33)),
            "rvc_index_rate": float(self.cfg.get("rvc_index_rate", 0.35)),
            "rvc_rms_mix": float(self.cfg.get("rvc_rms_mix", 0.25)),
            "rvc_index_path": str(self.cfg.get("rvc_index_path") or ""),
            "rvc_sid": int(self.cfg.get("rvc_sid", 0)),
        }

    def _restore_persona_profile(self, voice_path: str) -> None:
        if not voice_path:
            return
        vp = Path(voice_path)
        name = vp.name
        profs = self.cfg.get("persona_profiles") or {}
        entry = profs.get(name) if isinstance(profs, dict) else None
        if isinstance(entry, dict):
            for fk, lo, hi in (("rvc_pitch_st", -24.0, 24.0), ("rvc_protect", 0.0, 0.5),
                               ("rvc_index_rate", 0.0, 1.0), ("rvc_rms_mix", 0.0, 1.0),
                               ("rvc_target_hz", 80.0, 320.0)):
                if fk in entry:
                    fv = C._safe_finite_float(entry[fk])
                    if fv is not None:
                        self.cfg[fk] = float(min(hi, max(lo, fv)))
            if isinstance(entry.get("rvc_auto_pitch"), bool):
                self.cfg["rvc_auto_pitch"] = entry["rvc_auto_pitch"]
            if isinstance(entry.get("rvc_index_path"), str):
                self.cfg["rvc_index_path"] = entry["rvc_index_path"]
            if isinstance(entry.get("rvc_sid"), int) and not isinstance(entry.get("rvc_sid"), bool):
                self.cfg["rvc_sid"] = max(0, min(63, entry["rvc_sid"]))
        else:
            # Auto-pair sibling .index or .npy matching voice stem (fixes Phase 0 B5!)
            paired = ""
            for ext in (".index", ".npy"):
                cand = vp.with_suffix(ext)
                if cand.exists():
                    paired = str(cand)
                    break
            self.cfg["rvc_index_path"] = paired
        self.load_from_cfg()
        for k in ("rvc_pitch_st", "rvc_protect", "rvc_index_rate", "rvc_rms_mix", "rvc_sid"):
            self.paramChanged.emit(k, float(self.cfg[k]))
        self.paramChanged.emit("rvc_auto_pitch", 1.0 if self.cfg["rvc_auto_pitch"] else 0.0)
        self.paramChanged.emit("rvc_target_hz", float(self.cfg["rvc_target_hz"]))

    def load_from_cfg(self) -> None:
        self.enable_row.toggle.blockSignals(True)
        self.enable_row.toggle.setChecked(bool(self.cfg.get("rvc_enable", False)))
        self.enable_row.toggle.sync()
        self.enable_row.toggle.blockSignals(False)

        ap = bool(self.cfg.get("rvc_auto_pitch", False))
        self.auto_pitch.toggle.blockSignals(True)
        self.auto_pitch.toggle.setChecked(ap)
        self.auto_pitch.toggle.sync()
        self.auto_pitch.toggle.blockSignals(False)
        self.rvc_rows["rvc_pitch_st"].setEnabled(not ap)
        self.rvc_rows["rvc_pitch_st"].setVisible(not ap)
        self.rvc_rows["rvc_target_hz"].setEnabled(ap)
        self.rvc_rows["rvc_target_hz"].setVisible(ap)

        for k, row in self.rvc_rows.items():
            row.set_value(float(self.cfg.get(k, row.value())), emit=False)
        self._refresh_auto_pitch_desc()

        self.ep_seg.set_value(int(self.cfg.get("rvc_ep", 0)), animate=False, emit=False)
        self.chunk_seg.set_value(int(self.cfg.get("rvc_chunk_ms", 160)), animate=False, emit=False)
        self.sid_spin.blockSignals(True)
        self.sid_spin.setValue(int(self.cfg.get("rvc_sid", 0)))
        self.sid_spin.blockSignals(False)
        self._update_index_label()

    def base_paths(self) -> tuple[Path, Path]:
        return C.RVC_MODELS_DIR / C.RVC_VEC_FILENAME, C.RVC_MODELS_DIR / C.RVC_FCPE_FILENAME

    def base_models_ready(self) -> bool:
        vec, _fcpe = self.base_paths()
        return _valid_base_file(vec)

    def current_voice_path(self) -> str:
        d = self.voice_combo.currentData()
        return str(d) if d else ""

    def current_voice2_path(self) -> str:
        d = self.voice2_combo.currentData()
        return str(d) if d else ""

    def current_index_path(self) -> str:
        p = str(self.cfg.get("rvc_index_path") or "")
        return p if p and Path(p).exists() else ""

    def _rebuild_cards(self) -> None:
        while self._cards_grid.count():
            item = self._cards_grid.takeAt(0)
            if item.widget():
                item.widget().deleteLater()
        if not self._voices:
            dz = QFrame()
            dz.setObjectName("DropZone")
            dzl = QVBoxLayout(dz)
            dzl.setContentsMargins(16, 14, 16, 14)
            dzl.setSpacing(4)
            t = label("Drop any RVC v2 .onnx voice (or .index / .npy) here", "CardTitle", wrap=True)
            t.setAlignment(Qt.AlignmentFlag.AlignCenter)
            s = label("Or click Import .onnx… in the top-right corner to add a Persona voice.", "Muted", wrap=True)
            s.setAlignment(Qt.AlignmentFlag.AlignCenter)
            dzl.addWidget(t)
            dzl.addWidget(s)
            self._cards_grid.addWidget(dz, 0, 0)
            return
        cur = self.current_voice_path()
        for i, vp in enumerate(self._voices):
            btn = QPushButton()
            btn.setCheckable(True)
            btn.setChecked(str(vp) == cur)
            btn.setObjectName("AccentChip")
            try:
                mb = vp.stat().st_size / (1024 * 1024)
            except OSError:
                mb = 0.0
            has_idx = vp.with_suffix(".index").exists() or vp.with_suffix(".npy").exists()
            btn.setText(f"{vp.stem}\n{mb:.0f} MB" + (" · +index" if has_idx else ""))
            btn.setMinimumHeight(48)
            btn.clicked.connect(lambda _c, p=str(vp): self._pick_card(p))
            self._cards_grid.addWidget(btn, i // 2, i % 2)

    def _pick_card(self, path: str) -> None:
        idx = self.voice_combo.findData(path)
        if idx >= 0:
            self.voice_combo.setCurrentIndex(idx)
            self._on_voice_selected()

    def refresh_models(self) -> None:
        vec, fcpe = self.base_paths()
        has_vec = _valid_base_file(vec)
        has_fcpe = _valid_base_file(fcpe)
        has_swift = (C.ASSETS / "models" / "swiftf0.onnx").exists()
        if has_vec:
            pitch_lbl = "FCPE + SwiftF0" if has_fcpe else ("bundled SwiftF0 (2.4 ms)" if has_swift else "Viterbi")
            self.base_lbl.setText(f"Base models ready: ContentVec v2 + {pitch_lbl}")
            self.base_lbl.setStyleSheet(f"color: {T.GREEN}; font-weight: 600;")
            self.dl_btn.setText("Re-check" if has_fcpe else "Add optional FCPE")
            self.dl_btn.setObjectName("")
        else:
            self.base_lbl.setText(
                "ContentVec v2 (~378 MB) required once · SwiftF0 neural pitch is already bundled!"
            )
            self.base_lbl.setStyleSheet(f"color: {T.AMBER};")
            self.dl_btn.setText("Download ContentVec")
            self.dl_btn.setObjectName("Primary")
        self.dl_btn.style().unpolish(self.dl_btn)
        self.dl_btn.style().polish(self.dl_btn)

        candidates: list[Path] = []
        if C.RVC_VOICES_DIR.exists():
            try:
                candidates = sorted(C.RVC_VOICES_DIR.glob("*.onnx"))
            except OSError:
                candidates = []
        saved = str(self.cfg.get("rvc_voice_path") or "")
        saved_p = Path(saved) if saved else None
        if saved_p and saved_p not in candidates:
            candidates.insert(0, saved_p)

        self.voice_combo.blockSignals(True)
        self.voice_combo.clear()
        voices: list[Path] = []
        for p in candidates:
            try:
                st = p.stat()
                if not stat.S_ISREG(st.st_mode):
                    continue
                mb = st.st_size / (1024 * 1024)
            except OSError:
                continue
            voices.append(p)
            self.voice_combo.addItem(f"{p.stem}  ({mb:.0f} MB)", str(p))
        self._voices = voices
        if not voices:
            self.voice_combo.addItem("No .onnx Persona voice imported yet", "")
        elif saved:
            idx = self.voice_combo.findData(saved)
            if idx >= 0:
                self.voice_combo.setCurrentIndex(idx)
        self.voice_combo.blockSignals(False)

        # Populate Morph Voice B combo (excluding the currently active primary voice)
        cur_primary = self.current_voice_path()
        saved2 = str(self.cfg.get("rvc_voice2_path") or "")
        if saved2 and saved2 == cur_primary:
            saved2 = ""
            self.cfg["rvc_voice2_path"] = ""
            self.cfg["rvc_morph"] = 0.0
        self.voice2_combo.blockSignals(True)
        self.voice2_combo.clear()
        self.voice2_combo.addItem("None (single Persona)", "")
        for p in voices:
            if str(p) != cur_primary:
                self.voice2_combo.addItem(p.stem, str(p))
        if saved2:
            i2 = self.voice2_combo.findData(saved2)
            if i2 >= 0:
                self.voice2_combo.setCurrentIndex(i2)
        self.voice2_combo.blockSignals(False)
        has_v2 = bool(self.current_voice2_path())
        self.rvc_rows["rvc_morph"].setEnabled(has_v2)

        cur_vp = self.current_voice_path()
        was_enabled = self.enable_row.toggle.isChecked() or bool(self.cfg.get("rvc_enable"))
        missing_saved = bool(saved and (not saved_p or not saved_p.is_file()))
        if missing_saved:
            if voices:
                self.cfg["rvc_voice_path"] = str(voices[0])
                cur_vp = str(voices[0])
                self._restore_persona_profile(cur_vp)
            else:
                self.cfg["rvc_voice_path"] = ""
        elif not self.cfg.get("rvc_voice_path") and voices:
            self.cfg["rvc_voice_path"] = str(voices[0])
            cur_vp = str(voices[0])
        prereqs_ok = has_vec and bool(cur_vp) and Path(cur_vp).is_file()
        if (missing_saved or not prereqs_ok) and was_enabled:
            self.enable_row.toggle.blockSignals(True)
            self.enable_row.toggle.setChecked(False)
            self.enable_row.toggle.sync()
            self.enable_row.toggle.blockSignals(False)
            self.cfg["rvc_enable"] = False
            self._loaded_key = None
            self._load_in_flight = False
            self.paramChanged.emit("rvc_enable", 0.0)
            self.enableChanged.emit(False)
            self.unloadRequested.emit()
            self.configDirty.emit()
            if missing_saved:
                self.toastRequested.emit("Saved Persona model file was not found — switched back to Pure DSP", T.AMBER, 4500)
        self._update_index_label()
        self._rebuild_cards()

    def _update_index_label(self) -> None:
        idx = self.current_index_path()
        if idx:
            p = Path(idx)
            kind = "FAISS" if p.suffix.lower() == ".index" else "NumPy"
            self.index_lbl.setText(f"{p.name} ({kind})")
            self.index_lbl.setObjectName("Value")
        else:
            self.index_lbl.setText("None (optional)")
            self.index_lbl.setObjectName("Faint")
        self.index_lbl.style().unpolish(self.index_lbl)
        self.index_lbl.style().polish(self.index_lbl)

    def _on_download_clicked(self) -> None:
        if self.downloader and self.downloader.isRunning():
            self.downloader.cancel()
            self.dl_btn.setEnabled(False)
            self.dl_btn.setText("Cancelling…")
            return
        verify = self.dl_btn.text().lower().startswith("re-check")
        self.dl_bar.setValue(0)
        self.dl_bar.show()
        self.dl_btn.setText("Cancel")
        dl = BaseModelDownloader(self, verify_existing=verify)
        self.downloader = dl
        dl.progress.connect(self._on_dl_progress)
        dl.finished_ok.connect(self._on_dl_done)
        dl.finished.connect(lambda d=dl: self._cleanup_dl(d))
        dl.start()

    def _cleanup_dl(self, dl: BaseModelDownloader) -> None:
        if self.downloader is dl:
            self.downloader = None
        dl.deleteLater()

    def _on_dl_progress(self, pct: int, msg: str) -> None:
        self.dl_bar.setValue(pct)
        self.base_lbl.setText(msg)
        self.base_lbl.setStyleSheet(f"color: {T.VIOLET_HI};")

    def _on_dl_done(self, ok: bool, msg: str) -> None:
        self.dl_btn.setEnabled(True)
        self.dl_bar.hide()
        self.refresh_models()
        self.toastRequested.emit(msg, T.GREEN if ok else T.AMBER, 4200)

    def _import_voice(self) -> None:
        path, _ = QFileDialog.getOpenFileName(
            self, "Import RVC v2 Persona Voice (.onnx)", str(Path.home()), "ONNX Voice Models (*.onnx);;All files (*)"
        )
        if not path:
            return
        src = Path(path)
        if any(ch in src.name for ch in ("|", "\n", "\r")):
            self.toastRequested.emit("Voice filename cannot contain '|' or newlines", T.AMBER, 3500)
            return
        self._start_import_files([src], single_voice=True)

    def _open_voices_folder(self) -> None:
        import os
        import subprocess
        try:
            C.RVC_VOICES_DIR.mkdir(parents=True, exist_ok=True)
            if C.IS_WIN:
                os.startfile(str(C.RVC_VOICES_DIR))  # type: ignore[attr-defined]
            else:
                subprocess.Popen(["xdg-open", str(C.RVC_VOICES_DIR)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        except OSError as exc:
            self.toastRequested.emit(f"Could not open folder: {exc}", T.AMBER, 3500)

    def _browse_index(self) -> None:
        path, _ = QFileDialog.getOpenFileName(
            self, "Select Optional Feature Index (.index or .npy)",
            str(C.RVC_VOICES_DIR if C.RVC_VOICES_DIR.exists() else Path.home()),
            "RVC Feature Index (*.index *.npy);;FAISS Index (*.index);;NumPy Feature Matrix (*.npy)",
        )
        if not path:
            return
        if any(ch in path for ch in ("|", "\n", "\r")):
            self.toastRequested.emit("Index file path cannot contain '|' or newlines", T.AMBER, 3500)
            return
        self.cfg["rvc_index_path"] = path
        self._update_index_label()
        self._save_current_persona_profile()
        self.configDirty.emit()
        if self.enable_row.toggle.isChecked() and self._engine_live:
            self.request_load_if_ready()

    def _clear_index(self) -> None:
        self.cfg["rvc_index_path"] = ""
        self._update_index_label()
        self._save_current_persona_profile()
        self.configDirty.emit()
        if self.enable_row.toggle.isChecked() and self._engine_live:
            self.request_load_if_ready()

    def _on_voice_selected(self) -> None:
        self._save_current_persona_profile()
        vp = self.current_voice_path()
        self.cfg["rvc_voice_path"] = vp
        self._restore_persona_profile(vp)
        # Keep Voice B distinct from Primary Voice A
        cur_v2 = self.current_voice2_path()
        self.voice2_combo.blockSignals(True)
        self.voice2_combo.clear()
        self.voice2_combo.addItem("None (single Persona)", "")
        for p in self._voices:
            if str(p) != vp:
                self.voice2_combo.addItem(p.stem, str(p))
        if cur_v2 and cur_v2 != vp:
            i2 = self.voice2_combo.findData(cur_v2)
            if i2 >= 0:
                self.voice2_combo.setCurrentIndex(i2)
        else:
            self.cfg["rvc_voice2_path"] = ""
            if self.cfg.get("rvc_morph", 0.0) > 0.0:
                self.cfg["rvc_morph"] = 0.0
                self.rvc_rows["rvc_morph"].set_value(0.0, emit=True)
        self.voice2_combo.blockSignals(False)
        self.rvc_rows["rvc_morph"].setEnabled(bool(self.current_voice2_path()))
        self._rebuild_cards()
        self.configDirty.emit()
        if self.enable_row.toggle.isChecked() and self._engine_live:
            self.request_load_if_ready()

    def _on_voice2_selected(self) -> None:
        v2 = self.current_voice2_path()
        if any(ch in v2 for ch in ("|", "\n", "\r")):
            self.toastRequested.emit("Morph voice path cannot contain '|' or newline characters", T.AMBER, 3500)
            self.voice2_combo.blockSignals(True)
            self.voice2_combo.setCurrentIndex(0)
            self.voice2_combo.blockSignals(False)
            v2 = ""
        self.cfg["rvc_voice2_path"] = v2
        if not v2:
            self.cfg["rvc_morph"] = 0.0
            self.rvc_rows["rvc_morph"].set_value(0.0, emit=True)
        self.rvc_rows["rvc_morph"].setEnabled(bool(v2))
        self.configDirty.emit()
        if self.enable_row.toggle.isChecked() and self._engine_live:
            self.request_load_if_ready()

    def _clear_voice2(self) -> None:
        self.voice2_combo.setCurrentIndex(0)
        self.cfg["rvc_voice2_path"] = ""
        self.cfg["rvc_morph"] = 0.0
        self.rvc_rows["rvc_morph"].set_value(0.0, emit=True)
        self.rvc_rows["rvc_morph"].setEnabled(False)
        self.configDirty.emit()
        if self.enable_row.toggle.isChecked() and self._engine_live:
            self.request_load_if_ready()

    def _on_enable_toggled(self, on: bool) -> None:
        if on:
            vec, fcpe = self.base_paths()
            if not _valid_base_file(vec):
                self.enable_row.toggle.blockSignals(True)
                self.enable_row.toggle.setChecked(False)
                self.enable_row.toggle.sync()
                self.enable_row.toggle.blockSignals(False)
                self.toastRequested.emit("Download ContentVec base model first (click 'Download ContentVec')", T.AMBER, 4200)
                return
            vp = self.current_voice_path()
            if not vp or not Path(vp).exists():
                self.enable_row.toggle.blockSignals(True)
                self.enable_row.toggle.setChecked(False)
                self.enable_row.toggle.sync()
                self.enable_row.toggle.blockSignals(False)
                self.toastRequested.emit("Import an RVC v2 .onnx voice model first", T.AMBER, 4000)
                return
            for pstr in (vp, str(vec), str(fcpe) if _valid_base_file(fcpe) else "",
                         self.current_index_path(), self.current_voice2_path()):
                if any(ch in pstr for ch in ("|", "\n", "\r")):
                    self.enable_row.toggle.blockSignals(True)
                    self.enable_row.toggle.setChecked(False)
                    self.enable_row.toggle.sync()
                    self.enable_row.toggle.blockSignals(False)
                    self.toastRequested.emit("Model path cannot contain '|' or newline characters", T.AMBER, 4000)
                    return
        self.cfg["rvc_enable"] = bool(on)
        self.paramChanged.emit("rvc_enable", 1.0 if on else 0.0)
        self.enableChanged.emit(bool(on))
        self.configDirty.emit()
        if on:
            if self._engine_live:
                self.request_load_if_ready()
            else:
                self._set_status_obj("Status: armed (will load when Live)", "Value")
        else:
            self._set_status_obj("Status: inactive (using Pure DSP)", "Faint")

    def _on_unload_clicked(self) -> None:
        if self.enable_row.toggle.isChecked():
            self.enable_row.toggle.setChecked(False)
        self._loaded_key = None
        self._load_in_flight = False
        self.unload_btn.hide()
        self.unloadRequested.emit()
        self.toastRequested.emit("Unloaded Persona ONNX sessions from memory", T.MUTED, 2500)

    def _on_auto_pitch(self, on: bool) -> None:
        self.cfg["rvc_auto_pitch"] = bool(on)
        self.rvc_rows["rvc_pitch_st"].setEnabled(not on)
        self.rvc_rows["rvc_pitch_st"].setVisible(not on)
        self.rvc_rows["rvc_target_hz"].setEnabled(on)
        self.rvc_rows["rvc_target_hz"].setVisible(on)
        self._refresh_auto_pitch_desc()
        self.paramChanged.emit("rvc_auto_pitch", 1.0 if on else 0.0)
        self.paramChanged.emit("rvc_target_hz", float(self.cfg.get("rvc_target_hz", 185.0)))
        self._save_current_persona_profile()
        self.configDirty.emit()

    def _on_param(self, key: str, val: float) -> None:
        self.cfg[key] = float(val)
        if key == "rvc_target_hz":
            self._refresh_auto_pitch_desc()
        self.paramChanged.emit(key, float(val))
        self._save_current_persona_profile()
        self.configDirty.emit()

    def _refresh_auto_pitch_desc(self) -> None:
        if not self.auto_pitch.desc_lbl:
            return
        if self.cfg.get("rvc_auto_pitch"):
            self.auto_pitch.desc_lbl.setText(
                f"Automatically shifts your learned pitch to ≈{self.rvc_rows['rvc_target_hz'].value():.0f} Hz."
            )
        else:
            self.auto_pitch.desc_lbl.setText(
                "Automatically shifts your learned voice pitch to the Target Pitch below."
            )

    def _on_param_reset(self, key: str) -> None:
        v = float(C.DEFAULTS[key])
        self.rvc_rows[key].set_value(v, emit=True)

    def _on_ep_changed(self, ep: int) -> None:
        self.cfg["rvc_ep"] = int(ep)
        self.paramChanged.emit("rvc_ep", float(ep))
        self.configDirty.emit()
        if self.enable_row.toggle.isChecked() and self._engine_live:
            self.request_load_if_ready(force=True)

    def _on_chunk_changed(self, ms: int) -> None:
        self.cfg["rvc_chunk_ms"] = int(ms)
        self.paramChanged.emit("rvc_chunk_ms", float(ms))
        self.configDirty.emit()

    def _on_sid_changed(self, sid: int) -> None:
        self.cfg["rvc_sid"] = int(sid)
        self.paramChanged.emit("rvc_sid", float(sid))
        self._save_current_persona_profile()
        self.configDirty.emit()

    def request_load_if_ready(self, force: bool = False) -> bool:
        vec, fcpe = self.base_paths()
        vp = self.current_voice_path()
        if not _valid_base_file(vec) or not vp or not Path(vp).exists():
            return False
        fcpe_str = str(fcpe) if _valid_base_file(fcpe) else ""
        idx_str = self.current_index_path()
        v2_str = self.current_voice2_path()
        ep = int(self.cfg.get("rvc_ep", 0))
        key = (vp, str(vec), fcpe_str, idx_str, v2_str, ep)
        if not force and self._loaded_key == key and (self._last_rvc_state in (1, 2, 3) or self._load_in_flight):
            return True
        self._loaded_key = key
        self._load_in_flight = True
        self._set_status_obj("Status: loading Persona ONNX sessions…", "Value")
        if v2_str:
            self.loadMorphRequested.emit(vp, str(vec), fcpe_str, idx_str, v2_str)
        else:
            self.loadRequested.emit(vp, str(vec), fcpe_str, idx_str)
        return True

    def active_paths_tuple(self) -> tuple[str, str, str, str]:
        vec, fcpe = self.base_paths()
        vp = self.current_voice_path()
        if not _valid_base_file(vec) or not vp or not Path(vp).exists():
            return "", "", "", ""
        fcpe_str = str(fcpe) if _valid_base_file(fcpe) else ""
        return vp, str(vec), fcpe_str, self.current_index_path()

    def active_paths_tuple5(self) -> tuple[str, str, str, str, str]:
        vp, vc, fp, ip = self.active_paths_tuple()
        return vp, vc, fp, ip, self.current_voice2_path()

    def mark_cli_loaded(self) -> None:
        vp, vc, fp, ip, v2 = self.active_paths_tuple5()
        if vp and vc:
            self._loaded_key = (vp, vc, fp, ip, v2, int(self.cfg.get("rvc_ep", 0)))
            self._load_in_flight = True

    def reset_load_failed(self, msg: str = "Status: Persona load rejected — using Pure DSP") -> None:
        self._loaded_key = None
        self._load_in_flight = False
        self._set_status_obj(msg, "Faint")

    def reset_engine_state(self) -> None:
        self._engine_live = False
        self._loaded_key = None
        self._load_in_flight = False
        self._last_rvc_state = 0
        self.unload_btn.hide()
        if self.enable_row.toggle.isChecked():
            self._set_status_obj("Status: armed (will load when Live)", "Value")
        else:
            self._set_status_obj("Status: inactive (using Pure DSP)", "Faint")

    def update_telemetry(self, m_or_state, live_or_ms=False, ep_code: int = 0, sr: int = 0) -> None:
        if isinstance(m_or_state, dict):
            if not live_or_ms:
                self.reset_engine_state()
                return
            self._engine_live = True
            rvc_state = int(m_or_state.get("rvc", 0))
            rvc_ms = float(m_or_state.get("rvc_ms", 0.0))
            ep_code = int(m_or_state.get("rvc_ep", 0))
            sr = int(m_or_state.get("rvc_sr", 0))
        else:
            self._engine_live = True
            rvc_state = int(m_or_state)
            rvc_ms = float(live_or_ms)
        self._last_rvc_state = rvc_state
        if rvc_state in (1, 2, -1):
            self._load_in_flight = False
        ep = EP_NAMES.get(ep_code, "CPU")
        sr_k = f"{sr // 1000} kHz" if sr >= 16000 else ""
        if rvc_state == 3:
            self.status_lbl.setText("Status: loading ONNX Persona models in background…")
            self.status_lbl.setStyleSheet(f"color: {T.AMBER}; font-weight: 600;")
            self.unload_btn.hide()
        elif rvc_state == 1:
            chunk = int(self.cfg.get("rvc_chunk_ms", 160))
            perf = "real-time" if (rvc_ms <= 0.1 or rvc_ms < chunk * 0.85) else "heavy — raise chunk size"
            ms_s = f"{rvc_ms:.1f} ms/chunk" if rvc_ms > 0.1 else "idle"
            self.status_lbl.setText(f"Status: LIVE Persona · {ep} · {sr_k} · {ms_s} ({perf})")
            col = T.GREEN if perf == "real-time" else T.AMBER
            self.status_lbl.setStyleSheet(f"color: {col}; font-weight: 600;")
            self.unload_btn.show()
        elif rvc_state == 2:
            self.status_lbl.setText(f"Status: model loaded in standby ({ep} · {sr_k}) — Pure DSP active")
            self.status_lbl.setStyleSheet(f"color: {T.MUTED};")
            self.unload_btn.show()
        elif rvc_state == -1:
            was_armed = self.enable_row.toggle.isChecked() or bool(self.cfg.get("rvc_enable"))
            self._loaded_key = None
            self.status_lbl.setText("Status: Persona load failed (check .onnx compatibility) — using Pure DSP")
            self.status_lbl.setStyleSheet(f"color: {T.RED}; font-weight: 600;")
            self.unload_btn.hide()
            if was_armed:
                self.enable_row.toggle.blockSignals(True)
                self.enable_row.toggle.setChecked(False)
                self.enable_row.toggle.sync()
                self.enable_row.toggle.blockSignals(False)
                self.cfg["rvc_enable"] = False
                self.paramChanged.emit("rvc_enable", 0.0)
                self.enableChanged.emit(False)
                self.configDirty.emit()
                self.toastRequested.emit(
                    "Persona model failed to load (check ONNX compatibility) — switched back to Pure DSP",
                    T.RED, 5000,
                )
        else:
            self.status_lbl.setText("Status: inactive (using Pure DSP)")
            self.status_lbl.setStyleSheet(f"color: {T.FAINT};")
            self.unload_btn.hide()

    def set_target_hz_hint(self, hz: float) -> None:
        if not self.cfg.get("rvc_auto_pitch"):
            return
        self.auto_pitch.desc_lbl.setText(
            f"Automatically shifts your learned pitch to ≈{self.rvc_rows['rvc_target_hz'].value():.0f} Hz."
        ) if self.auto_pitch.desc_lbl else None

    def save_into_cfg(self) -> None:
        self.cfg["rvc_enable"] = self.enable_row.toggle.isChecked()
        self.cfg["rvc_auto_pitch"] = self.auto_pitch.toggle.isChecked()
        for k, row in self.rvc_rows.items():
            self.cfg[k] = round(row.value(), 4)
        self.cfg["rvc_ep"] = int(self.ep_seg.value())
        self.cfg["rvc_chunk_ms"] = int(self.chunk_seg.value())
        self.cfg["rvc_sid"] = int(self.sid_spin.value())
        if self.current_voice_path():
            self.cfg["rvc_voice_path"] = self.current_voice_path()
        self.cfg["rvc_voice2_path"] = self.current_voice2_path()
        self._save_current_persona_profile()

    def engine_params(self) -> dict[str, float]:
        return {
            "rvc_enable": 1.0 if self.enable_row.toggle.isChecked() else 0.0,
            "rvc_pitch_st": float(self.rvc_rows["rvc_pitch_st"].value()),
            "rvc_auto_pitch": 1.0 if self.auto_pitch.toggle.isChecked() else 0.0,
            "rvc_protect": float(self.rvc_rows["rvc_protect"].value()),
            "rvc_index_rate": float(self.rvc_rows["rvc_index_rate"].value()),
            "rvc_rms_mix": float(self.rvc_rows["rvc_rms_mix"].value()),
            "rvc_morph": float(self.rvc_rows["rvc_morph"].value()),
            "rvc_chunk_ms": float(self.chunk_seg.value()),
            "rvc_ep": float(self.ep_seg.value()),
            "rvc_sid": float(self.sid_spin.value()),
        }

    def shutdown(self) -> None:
        self._quitting = True
        if self._import_worker and self._import_worker.isRunning():
            iw = self._import_worker
            if not iw.wait(2000):
                for sig in (iw.done, iw.finished):
                    try:
                        sig.disconnect()
                    except (RuntimeError, TypeError):
                        pass
                iw.setParent(None)
            self._import_worker = None
        if self.downloader and self.downloader.isRunning():
            dl = self.downloader
            dl.cancel()
            if not dl.wait(2000):
                for sig in (dl.progress, dl.finished_ok, dl.finished):
                    try:
                        sig.disconnect()
                    except (RuntimeError, TypeError):
                        pass
                dl.setParent(None)
            self.downloader = None
