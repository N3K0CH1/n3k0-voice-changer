"""Workspace 5 — Test & Audition Lab:
- Interactive Original vs Changed Waveform Scrubber
- Instant A/B Playback + Take History Bank
- Audition Loop (record 1 dry take, re-process & audition live tweaks instantly!)
- Drag-and-drop Offline Audio File Processor
"""
from __future__ import annotations

import struct
import wave
from pathlib import Path

from PySide6.QtCore import Qt, Signal
from PySide6.QtWidgets import (QComboBox, QHBoxLayout, QListWidget, QListWidgetItem, QPushButton, QSpinBox,
                               QVBoxLayout, QWidget)

from .. import config as C
from ..charts import WaveformPlayer
from ..widgets import Card, label


def extract_wav_peaks(path: Path | None, bars: int = 120) -> tuple[list[float], float]:
    """Read a mono/stereo 16-bit WAV and compute normalized amplitude peaks for WaveformPlayer."""
    if not path or not path.exists():
        return [], 0.0
    try:
        with wave.open(str(path), "rb") as wf:
            ch = wf.getnchannels()
            sw = wf.getsampwidth()
            sr = wf.getframerate()
            nf = wf.getnframes()
            if sw != 2 or sr <= 0 or nf <= 0:
                return [], 0.0
            raw = wf.readframes(min(nf, sr * 60))
        total = len(raw) // 2
        if total == 0:
            return [], 0.0
        samps = struct.unpack(f"<{total}h", raw[:total * 2])
        mono_n = total // max(1, ch)
        step = max(1, mono_n // bars)
        peaks: list[float] = []
        for i in range(0, mono_n, step):
            end = min(mono_n, i + step)
            mx = 0
            for j in range(i, end, max(1, (end - i) // 32)):
                v = abs(samps[j * ch])
                if v > mx:
                    mx = v
            peaks.append(min(1.0, mx / 32768.0))
            if len(peaks) >= bars:
                break
        return peaks, nf / float(sr)
    except Exception:
        return [], 0.0


class TestLabWorkspace(QWidget):
    """Spacious Test Recording, Audition Loop, Take History Bank & Offline File Lab."""

    recordRequested = Signal()
    playChangedRequested = Signal()
    playOriginalRequested = Signal()
    auditionReprocessRequested = Signal()
    processFileRequested = Signal()
    openFolderRequested = Signal()
    takeSelected = Signal(str, str)  # (wet_path, dry_path)
    recordDurationChanged = Signal(int)
    fileDropped = Signal(str)

    def __init__(self, cfg: dict, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.cfg = cfg
        self.setAcceptDrops(True)
        self._build()

    def _build(self) -> None:
        lay = QVBoxLayout(self)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(10)

        # ---- Top: Waveform & Transport Card
        card = Card("Test Recording & Audition Lab", "simultaneous sample-aligned Original + Changed capture")
        self.waveform = WaveformPlayer()
        card.body.addWidget(self.waveform)

        ctrl = QHBoxLayout()
        ctrl.setSpacing(8)
        self.rec_btn = QPushButton(f"Record {self.cfg.get('record_seconds', 8)} s")
        self.rec_btn.setObjectName("Primary")
        self.rec_btn.clicked.connect(self.recordRequested.emit)
        ctrl.addWidget(self.rec_btn)

        ctrl.addWidget(label("Length", "Muted"))
        self.dur_spin = QSpinBox()
        self.dur_spin.setRange(3, 30)
        self.dur_spin.setSuffix(" s")
        self.dur_spin.setFixedWidth(68)
        self.dur_spin.setValue(int(self.cfg.get("record_seconds", 8)))
        self.dur_spin.valueChanged.connect(self._on_dur_changed)
        ctrl.addWidget(self.dur_spin)

        self.play_btn = QPushButton("▶  Play changed")
        self.play_btn.clicked.connect(self.playChangedRequested.emit)
        ctrl.addWidget(self.play_btn)

        self.play_dry_btn = QPushButton("▶  Play original")
        self.play_dry_btn.clicked.connect(self.playOriginalRequested.emit)
        ctrl.addWidget(self.play_dry_btn)

        self.audition_btn = QPushButton("Re-Audition Dry Take")
        self.audition_btn.setObjectName("AccentChip")
        self.audition_btn.setToolTip(
            "Re-processes your latest recorded ORIGINAL voice through your current sliders, EQ, "
            "GTCRN denoiser, FlashSR, or RVC Persona and plays it immediately — zero mic delay distraction!"
        )
        self.audition_btn.clicked.connect(self.auditionReprocessRequested.emit)
        ctrl.addWidget(self.audition_btn)

        ctrl.addStretch(1)
        self.folder_btn = QPushButton("Open Folder")
        self.folder_btn.clicked.connect(self.openFolderRequested.emit)
        ctrl.addWidget(self.folder_btn)
        card.body.addLayout(ctrl)

        self.rec_lbl = label(f"Recordings are saved in {C.RECORD_DIR}", "Muted", wrap=True)
        card.body.addWidget(self.rec_lbl)
        lay.addWidget(card)

        # ---- Bottom: Take Bank + Offline File Processor
        row2 = QHBoxLayout()
        row2.setSpacing(12)

        bank = Card("Take History Bank", "click any saved take to inspect & compare A/B")
        self.take_list = QListWidget()
        self.take_list.setStyleSheet("QListWidget { background: transparent; border: none; }")
        self.take_list.itemClicked.connect(self._on_take_clicked)
        bank.body.addWidget(self.take_list, 1)
        brow = QHBoxLayout()
        ref_btn = QPushButton("Refresh Takes")
        ref_btn.clicked.connect(self.refresh_takes)
        brow.addWidget(ref_btn)
        brow.addStretch(1)
        bank.body.addLayout(brow)
        row2.addWidget(bank, 12)

        fcard = Card("Offline Audio File Processor", "test any .wav, .mp3, .flac, .ogg, or .m4a clip")
        fcard.body.addWidget(label(
            "Run any external audio clip through your exact current Pure-DSP, Hybrid FlashSR, "
            "or Persona RVC settings offline — then A/B compare the Original and Changed waveforms above.",
            "Muted", wrap=True))
        self.test_file_btn = QPushButton("Choose Audio File & Process…")
        self.test_file_btn.setObjectName("Primary")
        self.test_file_btn.clicked.connect(self.processFileRequested.emit)
        fcard.body.addWidget(self.test_file_btn)
        fcard.body.addStretch(1)
        row2.addWidget(fcard, 9)
        lay.addLayout(row2, 1)
        self.refresh_takes()

    def _on_dur_changed(self, secs: int) -> None:
        self.cfg["record_seconds"] = int(secs)
        self.rec_btn.setText(f"Record {secs} s")
        self.recordDurationChanged.emit(int(secs))

    def load_waveforms(self, wet_path: Path | None, dry_path: Path | None) -> None:
        wp, wd = extract_wav_peaks(wet_path)
        dp, dd = extract_wav_peaks(dry_path)
        self.waveform.set_waveforms(wp, dp, max(wd, dd))

    def refresh_takes(self) -> None:
        self.take_list.clear()
        if not C.RECORD_DIR.exists():
            return
        dated: list[tuple[float, Path]] = []
        for p in C.RECORD_DIR.glob("*.wav"):
            if p.name.endswith("-original.wav"):
                continue
            try:
                dated.append((p.stat().st_mtime, p))
            except OSError:
                continue
        dated.sort(key=lambda item: item[0], reverse=True)
        files = [p for _mt, p in dated[:20]]
        for p in files:
            dry = p.with_name(p.stem + "-original.wav")
            if not dry.exists() and p.stem.startswith("audition-"):
                parts = p.stem[len("audition-"):].rsplit("-", 2)
                if len(parts) == 3 and len(parts[1]) == 6 and parts[1].isdigit() and len(parts[2]) == 3 and parts[2].isdigit():
                    base = parts[0]
                    for cand_name in (f"{base}-original.wav", f"test-{base}-original.wav"):
                        cand = p.with_name(cand_name)
                        if cand.exists():
                            dry = cand
                            break
            tag = " [A/B ready]" if dry.exists() else ""
            item = QListWidgetItem(f"{p.name}{tag}")
            item.setData(Qt.ItemDataRole.UserRole, (str(p), str(dry) if dry.exists() else ""))
            self.take_list.addItem(item)

    def _on_take_clicked(self, item: QListWidgetItem) -> None:
        data = item.data(Qt.ItemDataRole.UserRole)
        if isinstance(data, tuple) and len(data) == 2:
            wet_s, dry_s = data
            self.load_waveforms(Path(wet_s) if wet_s else None, Path(dry_s) if dry_s else None)
            self.takeSelected.emit(wet_s, dry_s)

    def dragEnterEvent(self, e) -> None:
        if e.mimeData().hasUrls():
            for u in e.mimeData().urls():
                if u.isLocalFile() and Path(u.toLocalFile()).suffix.lower() in (".wav", ".mp3", ".flac", ".ogg", ".m4a"):
                    e.acceptProposedAction()
                    return

    def dropEvent(self, e) -> None:
        for u in e.mimeData().urls():
            if not u.isLocalFile():
                continue
            p = Path(u.toLocalFile())
            if p.suffix.lower() in (".wav", ".mp3", ".flac", ".ogg", ".m4a") and p.is_file():
                self.fileDropped.emit(str(p))
                e.acceptProposedAction()
                return
