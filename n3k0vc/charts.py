"""Interactive 60 fps pro-audio visualizers for N3K0 Voice Changer v3.0."""
from __future__ import annotations

import math
import time
from collections import deque

from PySide6.QtCore import QPointF, QRectF, Qt, QTimer, Signal
from PySide6.QtGui import QBrush, QColor, QFont, QLinearGradient, QMouseEvent, QPainter, QPainterPath, QPen
from PySide6.QtWidgets import QSizePolicy, QWidget

from . import theme as T


def _aa(p: QPainter) -> None:
    p.setRenderHint(QPainter.RenderHint.Antialiasing, True)
    p.setRenderHint(QPainter.RenderHint.TextAntialiasing, True)


_NOTE_NAMES = ("C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B")


def hz_to_note(hz: float) -> str:
    if not math.isfinite(hz) or hz < 30.0:
        return "—"
    midi = int(round(69.0 + 12.0 * math.log2(hz / 440.0)))
    octave = (midi // 12) - 1
    return f"{_NOTE_NAMES[midi % 12]}{octave}"


def _catmull_path(pts: list[QPointF]) -> QPainterPath:
    """Build a smooth Catmull-Rom spline path through a list of QPointF."""
    path = QPainterPath()
    n = len(pts)
    if n == 0:
        return path
    path.moveTo(pts[0])
    if n == 1:
        return path
    if n == 2:
        path.lineTo(pts[1])
        return path
    for i in range(n - 1):
        p0 = pts[max(0, i - 1)]
        p1 = pts[i]
        p2 = pts[i + 1]
        p3 = pts[min(n - 1, i + 2)]
        c1 = QPointF(p1.x() + (p2.x() - p0.x()) / 6.0, p1.y() + (p2.y() - p0.y()) / 6.0)
        c2 = QPointF(p2.x() - (p3.x() - p1.x()) / 6.0, p2.y() - (p3.y() - p1.y()) / 6.0)
        path.cubicTo(c1, c2, p2)
    return path


# --------------------------------------------------------------------------- Pitch Graph v2
class PitchGraph(QWidget):
    """Interactive pitch visualizer with Catmull-Rom splines, draggable target line,
    hover crosshair (Hz / Note / shift st), 5s/10s/30s window, and live backend badge."""

    targetDragged = Signal(float)  # emitted when user drags the target-pitch dashed line

    LO, HI = 65.0, 360.0

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.SPAN = 10.0
        self.points: deque[tuple[float, float, float]] = deque()
        self.target: float | None = None
        self.target_range: tuple[float, float] = (85.0, 260.0)
        self.target_band: tuple[float, float] | None = None  # optional Coach target corridor
        self.singing_grid = False
        self.backend_badge = "PSOLA"
        self.live = False
        self._dragging_target = False
        self._hover_pos: QPointF | None = None
        self._hover_target = False
        self.setMouseTracking(True)
        self.setMinimumHeight(145)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)
        self.setAccessibleName("Live pitch visualizer")
        self.timer = QTimer(self)
        self.timer.timeout.connect(self._tick)

    def set_span(self, seconds: float) -> None:
        self.SPAN = max(5.0, min(30.0, float(seconds)))
        self.update()

    def set_backend_badge(self, badge: str) -> None:
        if badge != self.backend_badge:
            self.backend_badge = badge
            self.update()

    def _sync_timer(self) -> None:
        need = self.isVisible() and (self.live or bool(self.points))
        want_ms = 100 if T.REDUCED_MOTION else 33
        if need:
            if not self.timer.isActive() or self.timer.interval() != want_ms:
                self.timer.start(want_ms)
        elif self.timer.isActive():
            self.timer.stop()

    def set_live(self, live: bool) -> None:
        self.live = bool(live)
        self._sync_timer()
        self.update()

    def showEvent(self, e) -> None:
        super().showEvent(e)
        self._sync_timer()

    def hideEvent(self, e) -> None:
        super().hideEvent(e)
        self._sync_timer()

    def _tick(self) -> None:
        if self.points:
            now = time.monotonic()
            while self.points and now - self.points[0][0] > max(31.0, self.SPAN + 2.0):
                self.points.popleft()
        if self.isVisible() and (self.live or self.points):
            self.update()
        else:
            self.timer.stop()

    def add(self, f_in: float, f_out: float) -> None:
        if not math.isfinite(f_in):
            f_in = 0.0
        if not math.isfinite(f_out):
            f_out = 0.0
        now = time.monotonic()
        self.points.append((now, f_in, f_out))
        while self.points and now - self.points[0][0] > 32.0:
            self.points.popleft()
        self._sync_timer()

    def clear(self) -> None:
        self.points.clear()
        self._sync_timer()
        self.update()

    def _plot_rect(self) -> QRectF:
        return QRectF(self.rect()).adjusted(48, 18, -12, -24)

    def _y(self, f: float, r: QRectF) -> float:
        f = max(self.LO, min(self.HI, f)) if math.isfinite(f) else self.LO
        t = (math.log(f) - math.log(self.LO)) / (math.log(self.HI) - math.log(self.LO))
        return r.bottom() - t * r.height()

    def _f_of_y(self, y: float, r: QRectF) -> float:
        t = max(0.0, min(1.0, (r.bottom() - y) / max(1.0, r.height())))
        return math.exp(math.log(self.LO) + t * (math.log(self.HI) - math.log(self.LO)))

    def mousePressEvent(self, e: QMouseEvent) -> None:
        if e.button() == Qt.MouseButton.LeftButton and self.target:
            r = self._plot_rect()
            ty = self._y(self.target, r)
            if abs(e.position().y() - ty) <= 10.0 and r.left() <= e.position().x() <= r.right():
                self._dragging_target = True
                self.setCursor(Qt.CursorShape.SizeVerCursor)
                e.accept()
                return
        super().mousePressEvent(e)

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        r = self._plot_rect()
        self._hover_pos = e.position()
        if self._dragging_target:
            lo, hi = self.target_range
            hz = round(max(lo, min(hi, self._f_of_y(e.position().y(), r))))
            self.target = float(hz)
            self.targetDragged.emit(float(hz))
            self.update()
            return
        if self.target and r.left() <= e.position().x() <= r.right():
            near = abs(e.position().y() - self._y(self.target, r)) <= 9.0
            if near != self._hover_target:
                self._hover_target = near
                self.setCursor(Qt.CursorShape.SizeVerCursor if near else Qt.CursorShape.ArrowCursor)
        self.update()

    def mouseReleaseEvent(self, e: QMouseEvent) -> None:
        if self._dragging_target:
            self._dragging_target = False
            self.setCursor(Qt.CursorShape.ArrowCursor)
            self.update()
            return
        super().mouseReleaseEvent(e)

    def leaveEvent(self, e) -> None:
        self._hover_pos = None
        self._hover_target = False
        self.setCursor(Qt.CursorShape.ArrowCursor)
        self.update()
        super().leaveEvent(e)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        full = QRectF(self.rect())
        r = self._plot_rect()
        clip = QPainterPath()
        clip.addRoundedRect(full.adjusted(0.5, 0.5, -0.5, -0.5), 12, 12)
        p.fillPath(clip, QColor(pal.well))
        p.setPen(QPen(T.qc(pal.card_border), 1))
        p.drawPath(clip)

        # Semantic gender corridors
        for lo, hi, col, text in (
            (85, 155, pal.male_band, "typical male"),
            (165, 255, pal.female_band, "typical female"),
        ):
            y1, y2 = self._y(hi, r), self._y(lo, r)
            band = QLinearGradient(r.left(), 0, r.right(), 0)
            band.setColorAt(0.0, T.qc(col, 0.03))
            band.setColorAt(1.0, T.qc(col, 0.14 if not pal.is_light else 0.16))
            p.fillRect(QRectF(r.left(), y1, r.width(), y2 - y1), band)
            p.setPen(T.qc(col, 0.85))
            p.setFont(T.font(8.2, QFont.Weight.DemiBold))
            p.drawText(QRectF(r.right() - 140, y1 + 2, 134, 16), Qt.AlignmentFlag.AlignRight, text)

        if self.target_band:
            tlo, thi = self.target_band
            y1, y2 = self._y(thi, r), self._y(tlo, r)
            p.fillRect(QRectF(r.left(), y1, r.width(), y2 - y1), T.qc(pal.green, 0.16))
            p.setPen(QPen(T.qc(pal.green, 0.65), 1.2, Qt.PenStyle.DashLine))
            p.drawLine(QPointF(r.left(), y1), QPointF(r.right(), y1))
            p.drawLine(QPointF(r.left(), y2), QPointF(r.right(), y2))

        # Horizontal grid (musical notes in Singing mode, Hz in Speech mode)
        grid_pts = (
            [(130.8, "C3"), (164.8, "E3"), (196.0, "G3"), (220.0, "A3"), (261.6, "C4"), (329.6, "E4")]
            if self.singing_grid
            else [(80, "80"), (100, "100"), (130, "130"), (160, "160"), (200, "200"), (250, "250"), (320, "320")]
        )
        p.setFont(T.mono_font(7.8))
        for f, lbl in grid_pts:
            y = self._y(f, r)
            p.setPen(QPen(T.qc(pal.chart_grid), 1))
            p.drawLine(QPointF(r.left(), y), QPointF(r.right(), y))
            p.setPen(T.qc(pal.muted, 0.90))
            p.drawText(QRectF(2, y - 8, 42, 16), Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter, lbl)

        p.setPen(T.qc(pal.muted, 0.85))
        p.drawText(QRectF(r.left(), r.bottom() + 4, 100, 16), Qt.AlignmentFlag.AlignLeft, f"−{int(self.SPAN)} s")
        p.drawText(QRectF(r.right() - 60, r.bottom() + 4, 60, 16), Qt.AlignmentFlag.AlignRight, "now")
        p.drawText(QRectF(4, 2, 40, 14), Qt.AlignmentFlag.AlignRight, "Note" if self.singing_grid else "Hz")

        # Dashed target line under splines (grip pill painted AFTER splines so it is never obscured)
        if self.target:
            y = self._y(self.target, r)
            active_drag = self._dragging_target or self._hover_target
            pen = QPen(T.qc(pal.target_line, 0.95 if active_drag else 0.72),
                       2.0 if active_drag else 1.3, Qt.PenStyle.DashLine)
            p.setPen(pen)
            p.drawLine(QPointF(r.left(), y), QPointF(r.right(), y))

        now = time.monotonic()

        def x_of(t: float) -> float:
            return r.right() - (now - t) / self.SPAN * r.width()

        # Spline curves + translucent area fills
        p.save()
        p.setClipRect(r)
        for idx, col, width, draw_glow in (
            (1, pal.input_col, 2.0, False),
            (2, pal.accent2_hi, 2.7, True),
        ):
            segs: list[list[QPointF]] = []
            cur_seg: list[QPointF] = []
            last_t = None
            for t, f_in, f_out in self.points:
                if now - t > self.SPAN + 0.5:
                    continue
                v = f_in if idx == 1 else f_out
                if v <= 0 or (last_t is not None and t - last_t > 0.25):
                    if cur_seg:
                        segs.append(cur_seg)
                        cur_seg = []
                if v <= 0:
                    last_t = t
                    continue
                cur_seg.append(QPointF(x_of(t), self._y(v, r)))
                last_t = t
            if cur_seg:
                segs.append(cur_seg)

            for seg in segs:
                path = _catmull_path(seg)
                if draw_glow and len(seg) >= 2:
                    fill = QPainterPath(path)
                    fill.lineTo(seg[-1].x(), r.bottom())
                    fill.lineTo(seg[0].x(), r.bottom())
                    fill.closeSubpath()
                    ag = QLinearGradient(0, r.top(), 0, r.bottom())
                    ag.setColorAt(0.0, T.qc(col, 0.20))
                    ag.setColorAt(1.0, T.qc(col, 0.0))
                    p.fillPath(fill, ag)
                    p.setPen(QPen(T.qc(col, 0.24), width + 4.5, Qt.PenStyle.SolidLine,
                                  Qt.PenCapStyle.RoundCap, Qt.PenJoinStyle.RoundJoin))
                    p.drawPath(path)
                p.setPen(QPen(QColor(col), width, Qt.PenStyle.SolidLine,
                              Qt.PenCapStyle.RoundCap, Qt.PenJoinStyle.RoundJoin))
                p.drawPath(path)

        # Hover crosshair & readout
        if self._hover_pos and r.contains(self._hover_pos) and not self._dragging_target:
            hx, hy = self._hover_pos.x(), self._hover_pos.y()
            hz = self._f_of_y(hy, r)
            p.setPen(QPen(T.qc(pal.muted, 0.45), 1, Qt.PenStyle.DotLine))
            p.drawLine(QPointF(hx, r.top()), QPointF(hx, r.bottom()))
            p.drawLine(QPointF(r.left(), hy), QPointF(r.right(), hy))
            tip_txt = f"{hz:.0f} Hz · {hz_to_note(hz)}"
            tw = 112.0
            tx = hx + 8 if hx + tw + 12 < r.right() else hx - tw - 8
            ty = max(r.top() + 4, min(r.bottom() - 22, hy - 10))
            tr = QRectF(tx, ty, tw, 20)
            tp = QPainterPath()
            tp.addRoundedRect(tr, 6, 6)
            p.fillPath(tp, T.qc(pal.popup, 0.94))
            p.setPen(QPen(T.qc(pal.card_border), 1))
            p.drawPath(tp)
            p.setPen(QColor(pal.text))
            p.setFont(T.mono_font(7.8, QFont.Weight.DemiBold))
            p.drawText(tr, Qt.AlignmentFlag.AlignCenter, tip_txt)
        p.restore()

        # Paint dynamic backend badge & draggable target grip pill ABOVE splines so they stay crisp & readable
        badge_bottom = r.top()
        if self.backend_badge:
            p.setFont(T.mono_font(7.6, QFont.Weight.Bold))
            bw = max(64.0, float(p.fontMetrics().horizontalAdvance(self.backend_badge)) + 16.0)
            br = QRectF(r.left() + 6, r.top() + 4, min(bw, r.width() - 12), 18)
            bp = QPainterPath()
            bp.addRoundedRect(br, 6, 6)
            p.fillPath(bp, T.qc(pal.popup, 0.92))
            p.setPen(QPen(T.qc(pal.card_border), 1))
            p.drawPath(bp)
            p.setPen(QColor(pal.accent_hi))
            p.drawText(br, Qt.AlignmentFlag.AlignCenter, self.backend_badge)
            badge_bottom = br.bottom() + 4.0

        if self.target:
            y = self._y(self.target, r)
            active_drag = self._dragging_target or self._hover_target
            pill_y = max(badge_bottom, min(r.bottom() - 20.0, y - 9.0))
            pill = QRectF(r.left() + 6, pill_y, 78, 18)
            pp = QPainterPath()
            pp.addRoundedRect(pill, 6, 6)
            p.fillPath(pp, T.qc(pal.popup, 0.95))
            p.setPen(QPen(T.qc(pal.target_line, 0.90 if active_drag else 0.55), 1.2 if active_drag else 1.0))
            p.drawPath(pp)
            p.setFont(T.mono_font(7.6, QFont.Weight.Bold))
            p.setPen(QColor(pal.target_line))
            p.drawText(pill, Qt.AlignmentFlag.AlignCenter, f"↕ {self.target:.0f} Hz")

        if not self.points or all(f_in <= 0 for _t, f_in, _o in self.points):
            p.setPen(T.qc(pal.muted, 0.90))
            p.setFont(T.font(9.8))
            msg = "Speak to see your live pitch spline" if self.live else "Start the voice changer to see live pitch"
            p.drawText(r, Qt.AlignmentFlag.AlignCenter, msg)


# --------------------------------------------------------------------------- Interactive Parametric EQ + 32-Band FFT
class ParametricEQCanvas(QWidget):
    """Real-time 32-band Pre/Post Bark spectrum behind a draggable 4-band EQ curve."""

    bandChanged = Signal(str, float)  # (param_key, db)

    # (key, label, freq_hz, q, kind, lo_db, hi_db)
    BANDS = [
        ("body", "Chest", 180.0, 0.70, "lowshelf", -10.0, 6.0),
        ("eq_pres", "Presence", 3000.0, 1.00, "bell", -6.0, 6.0),
        ("eq_sib", "De-Ess", 7000.0, 1.50, "bell", -8.0, 3.0),
        ("eq_air", "Air", 9500.0, 0.70, "highshelf", -6.0, 6.0),
    ]
    F_MIN, F_MAX = 60.0, 18000.0
    DB_LO, DB_HI = -12.0, 12.0

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.gains: dict[str, float] = {b[0]: 0.0 for b in self.BANDS}
        self.pre_spec: list[float] = [-80.0] * 32
        self.post_spec: list[float] = [-80.0] * 32
        self.flashsr_on = False
        self._drag_idx = -1
        self._hover_idx = -1
        self.setMouseTracking(True)
        self.setMinimumHeight(195)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)
        self.setAccessibleName("Interactive parametric EQ and live spectrum")

    def set_gains(self, gains: dict[str, float]) -> None:
        for k in self.gains:
            if k in gains:
                self.gains[k] = float(gains[k])
        self.update()

    def set_spectrum(self, pre_db: list[float], post_db: list[float]) -> None:
        if len(pre_db) == 32:
            self.pre_spec = pre_db
        if len(post_db) == 32:
            self.post_spec = post_db
        self.update()

    def set_flashsr(self, on: bool) -> None:
        self.flashsr_on = bool(on)
        self.update()

    def _rect(self) -> QRectF:
        return QRectF(self.rect()).adjusted(40, 12, -12, -24)

    def _x_f(self, f: float, r: QRectF) -> float:
        f = max(self.F_MIN, min(self.F_MAX, f))
        t = (math.log(f) - math.log(self.F_MIN)) / (math.log(self.F_MAX) - math.log(self.F_MIN))
        return r.left() + t * r.width()

    def _y_db(self, db: float, r: QRectF) -> float:
        t = max(0.0, min(1.0, (db - self.DB_LO) / (self.DB_HI - self.DB_LO)))
        return r.bottom() - t * r.height()

    def _db_of_y(self, y: float, r: QRectF) -> float:
        t = max(0.0, min(1.0, (r.bottom() - y) / max(1.0, r.height())))
        return self.DB_LO + t * (self.DB_HI - self.DB_LO)

    def _eval_curve(self, f: float) -> float:
        total = 0.0
        for key, _lbl, fc, q, kind, _lo, _hi in self.BANDS:
            db = self.gains.get(key, 0.0)
            if abs(db) < 1e-4:
                continue
            oct_d = math.log2(max(20.0, f) / fc)
            if kind == "bell":
                bw = 1.15 / max(0.3, q)
                total += db * math.exp(-0.5 * (oct_d / (0.55 * bw)) ** 2)
            elif kind == "lowshelf":
                total += db / (1.0 + math.exp(3.2 * oct_d))
            elif kind == "highshelf":
                total += db / (1.0 + math.exp(-3.2 * oct_d))
        return max(self.DB_LO, min(self.DB_HI, total))

    def _hit_node(self, pos: QPointF) -> int:
        r = self._rect()
        for i, (key, _lbl, fc, *_rest) in enumerate(self.BANDS):
            nx = self._x_f(fc, r)
            ny = self._y_db(self.gains.get(key, 0.0), r)
            if math.hypot(pos.x() - nx, pos.y() - ny) <= 13.0:
                return i
        return -1

    def mousePressEvent(self, e: QMouseEvent) -> None:
        if e.button() == Qt.MouseButton.LeftButton:
            idx = self._hit_node(e.position())
            if idx >= 0:
                self._drag_idx = idx
                self.setCursor(Qt.CursorShape.SizeVerCursor)
                e.accept()
                return
        super().mousePressEvent(e)

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        r = self._rect()
        if self._drag_idx >= 0:
            key, _lbl, _fc, _q, _kind, lo, hi = self.BANDS[self._drag_idx]
            db = round(max(lo, min(hi, self._db_of_y(e.position().y(), r))) * 2.0) / 2.0
            if abs(db - self.gains[key]) >= 0.25:
                self.gains[key] = db
                self.bandChanged.emit(key, db)
                self.update()
            return
        hi = self._hit_node(e.position())
        if hi != self._hover_idx:
            self._hover_idx = hi
            self.setCursor(Qt.CursorShape.OpenHandCursor if hi >= 0 else Qt.CursorShape.ArrowCursor)
            self.update()

    def mouseReleaseEvent(self, e: QMouseEvent) -> None:
        if self._drag_idx >= 0:
            self._drag_idx = -1
            self.setCursor(Qt.CursorShape.ArrowCursor)
            self.update()
            return
        super().mouseReleaseEvent(e)

    def mouseDoubleClickEvent(self, e: QMouseEvent) -> None:
        idx = self._hit_node(e.position())
        if idx >= 0:
            key = self.BANDS[idx][0]
            self.gains[key] = 0.0
            self.bandChanged.emit(key, 0.0)
            self.update()

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        full = QRectF(self.rect())
        r = self._rect()
        clip = QPainterPath()
        clip.addRoundedRect(full.adjusted(0.5, 0.5, -0.5, -0.5), 12, 12)
        p.fillPath(clip, QColor(pal.well))
        p.setPen(QPen(T.qc(pal.card_border), 1))
        p.drawPath(clip)

        # FlashSR 8-18 kHz air highlight
        if self.flashsr_on:
            x8 = self._x_f(8000.0, r)
            fg = QLinearGradient(x8, 0, r.right(), 0)
            fg.setColorAt(0.0, T.qc(pal.accent, 0.02))
            fg.setColorAt(1.0, T.qc(pal.accent2, 0.16))
            p.fillRect(QRectF(x8, r.top(), r.right() - x8, r.height()), fg)
            p.setPen(T.qc(pal.accent2_hi, 0.85))
            p.setFont(T.mono_font(7.5, QFont.Weight.Bold))
            p.drawText(QRectF(x8 + 4, r.top() + 3, r.right() - x8 - 8, 14),
                       Qt.AlignmentFlag.AlignRight, "FlashSR 8–24 kHz")

        # Grid
        p.setFont(T.mono_font(7.6))
        for db in (-9, -6, -3, 0, 3, 6, 9):
            y = self._y_db(db, r)
            p.setPen(QPen(T.qc(pal.muted, 0.30 if db == 0 else 0.10), 1.2 if db == 0 else 1.0))
            p.drawLine(QPointF(r.left(), y), QPointF(r.right(), y))
            if db in (-6, 0, 6):
                p.setPen(T.qc(pal.muted, 0.85))
                p.drawText(QRectF(2, y - 8, 34, 16), Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter,
                           "0" if db == 0 else f"{db:+d}")
        for f, lbl in ((100, "100"), (250, "250"), (500, "500"), (1000, "1k"),
                       (2000, "2k"), (4000, "4k"), (8000, "8k"), (16000, "16k")):
            x = self._x_f(f, r)
            p.setPen(QPen(T.qc(pal.chart_grid), 1))
            p.drawLine(QPointF(x, r.top()), QPointF(x, r.bottom()))
            p.setPen(T.qc(pal.muted, 0.85))
            p.drawText(QRectF(x - 18, r.bottom() + 4, 36, 16), Qt.AlignmentFlag.AlignCenter, lbl)

        # Live 32-band Bark Pre (ghost) & Post (glow) spectrum
        p.save()
        p.setClipRect(r)
        band_freqs = [80 * (18000.0 / 80.0) ** (b / 31.0) for b in range(32)]
        for spec, col, alpha in ((self.pre_spec, pal.input_col, 0.18), (self.post_spec, pal.accent2, 0.28)):
            if max(spec) <= -78.0:
                continue
            pts = []
            for b, db in enumerate(spec):
                norm = max(0.0, min(1.0, (db + 76.0) / 68.0))
                pts.append(QPointF(self._x_f(band_freqs[b], r), r.bottom() - norm * r.height() * 0.92))
            sp = _catmull_path(pts)
            fill = QPainterPath(sp)
            fill.lineTo(r.right(), r.bottom())
            fill.lineTo(r.left(), r.bottom())
            fill.closeSubpath()
            p.fillPath(fill, T.qc(col, alpha * 0.55))
            p.setPen(QPen(T.qc(col, alpha + 0.32), 1.3))
            p.drawPath(sp)

        # Composite EQ curve
        steps = 96
        cpts = []
        for i in range(steps + 1):
            f = self.F_MIN * (self.F_MAX / self.F_MIN) ** (i / steps)
            cpts.append(QPointF(self._x_f(f, r), self._y_db(self._eval_curve(f), r)))
        cpath = _catmull_path(cpts)
        y0 = self._y_db(0.0, r)
        cfill = QPainterPath(cpath)
        cfill.lineTo(r.right(), y0)
        cfill.lineTo(r.left(), y0)
        cfill.closeSubpath()
        p.fillPath(cfill, T.qc(pal.accent, 0.16))
        p.setPen(QPen(QBrush(T.accent_gradient(r.left(), 0, r.right(), 0)), 2.5))
        p.drawPath(cpath)
        p.restore()

        # Draggable EQ control nodes with translucent label pills (anti-collision for De-Ess/Air)
        placed_rects: list[QRectF] = []
        for i, (key, lbl, fc, *_rest) in enumerate(self.BANDS):
            db = self.gains.get(key, 0.0)
            nx, ny = self._x_f(fc, r), self._y_db(db, r)
            active = i in (self._drag_idx, self._hover_idx)
            rad = 7.5 if active else 6.0
            if active:
                p.setPen(Qt.PenStyle.NoPen)
                p.setBrush(T.qc(pal.accent2, 0.30))
                p.drawEllipse(QPointF(nx, ny), rad + 5, rad + 5)
            p.setBrush(QColor(pal.accent2_hi if active else pal.accent_hi))
            p.setPen(QPen(QColor("#ffffff"), 1.6))
            p.drawEllipse(QPointF(nx, ny), rad, rad)
            txt = f"{lbl} {db:+.1f}"
            p.setFont(T.mono_font(7.6, QFont.Weight.Bold if active else QFont.Weight.Medium))
            lw = float(p.fontMetrics().horizontalAdvance(txt)) + 12.0
            ty = (ny + 11.0) if (key == "eq_sib" or ny - 25.0 <= r.top()) else (ny - 24.0)
            tx = max(r.left() + 2.0, min(r.right() - lw - 2.0, nx - lw * 0.5))
            lrect = QRectF(tx, ty, lw, 16.0)
            for prev in placed_rects:
                if lrect.intersects(prev):
                    alt_y = (ny - 24.0) if ty > ny else (ny + 11.0)
                    alt_y = max(r.top() + 2.0, min(r.bottom() - 18.0, alt_y))
                    lrect = QRectF(tx, alt_y, lw, 16.0)
            placed_rects.append(lrect)
            lp = QPainterPath()
            lp.addRoundedRect(lrect, 5, 5)
            p.fillPath(lp, T.qc(pal.popup, 0.90))
            p.setBrush(Qt.BrushStyle.NoBrush)
            p.setPen(QPen(T.qc(pal.accent_hi if active else pal.card_border), 1.0))
            p.drawPath(lp)
            p.setPen(QColor(pal.text if active else pal.muted))
            p.drawText(lrect, Qt.AlignmentFlag.AlignCenter, txt)


# --------------------------------------------------------------------------- 2D F1 x F2 Vowel Space
class VowelSpaceWidget(QWidget):
    """Real-time 2D F1 × F2 vowel-space plot with male/female acoustic clouds & glowing trail."""

    F1_LO, F1_HI = 240.0, 950.0
    F2_LO, F2_HI = 700.0, 2700.0

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.trail: deque[tuple[float, float, float]] = deque(maxlen=60)
        self.setMinimumHeight(195)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)
        self.setAccessibleName("2D F1 by F2 vowel space")

    def add(self, f1: float, f2: float) -> None:
        if math.isfinite(f1) and math.isfinite(f2) and 200 <= f1 <= 1100 and 600 <= f2 <= 3000:
            self.trail.append((time.monotonic(), f1, f2))
            self.update()

    def clear(self) -> None:
        self.trail.clear()
        self.update()

    def _pt(self, f1: float, f2: float, r: QRectF) -> QPointF:
        # Standard phonetics axes: high F2 on left, low F1 at top
        tx = 1.0 - max(0.0, min(1.0, (f2 - self.F2_LO) / (self.F2_HI - self.F2_LO)))
        ty = max(0.0, min(1.0, (f1 - self.F1_LO) / (self.F1_HI - self.F1_LO)))
        return QPointF(r.left() + tx * r.width(), r.top() + ty * r.height())

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        full = QRectF(self.rect())
        r = full.adjusted(34, 22, -14, -22)
        clip = QPainterPath()
        clip.addRoundedRect(full.adjusted(0.5, 0.5, -0.5, -0.5), 12, 12)
        p.fillPath(clip, QColor(pal.well))
        p.setPen(QPen(T.qc(pal.card_border), 1))
        p.drawPath(clip)

        # Reference vowel polygons (Peterson & Barney male vs female centroids)
        male_v = [("/i/", 270, 2290), ("/æ/", 660, 1720), ("/a/", 730, 1090), ("/u/", 300, 870)]
        fem_v = [("/i/", 310, 2680), ("/æ/", 860, 2050), ("/a/", 850, 1220), ("/u/", 370, 950)]
        for verts, col, dy in ((male_v, pal.male_band, -10.0), (fem_v, pal.female_band, 8.0)):
            poly = QPainterPath()
            for idx, (_v, f1, f2) in enumerate(verts):
                pt = self._pt(f1, f2, r)
                if idx == 0:
                    poly.moveTo(pt)
                else:
                    poly.lineTo(pt)
            poly.closeSubpath()
            p.fillPath(poly, T.qc(col, 0.09))
            p.setPen(QPen(T.qc(col, 0.45), 1.1, Qt.PenStyle.DashLine))
            p.drawPath(poly)
            p.setFont(T.mono_font(7.4, QFont.Weight.DemiBold))
            p.setPen(T.qc(col, 0.90))
            for sym, f1, f2 in verts:
                pt = self._pt(f1, f2, r)
                lx = max(r.left() + 14.0, min(r.right() - 14.0, pt.x()))
                ly = max(r.top() + 7.0, min(r.bottom() - 7.0, pt.y() + dy))
                p.drawText(QRectF(lx - 15, ly - 7, 30, 14), Qt.AlignmentFlag.AlignCenter, sym)

        # Compact M / F legend (top-right inside plot)
        p.setFont(T.mono_font(7.3, QFont.Weight.Bold))
        p.setPen(QColor(pal.male_band))
        p.drawText(QRectF(r.right() - 62, 4, 28, 14), Qt.AlignmentFlag.AlignRight, "● M")
        p.setPen(QColor(pal.female_band))
        p.drawText(QRectF(r.right() - 30, 4, 28, 14), Qt.AlignmentFlag.AlignRight, "● F")

        p.setFont(T.mono_font(7.4))
        p.setPen(T.qc(pal.muted, 0.85))
        p.drawText(QRectF(r.left(), r.bottom() + 4, r.width(), 16), Qt.AlignmentFlag.AlignCenter,
                   "F2 (bright / front ←  → back / dark)")
        p.drawText(QRectF(2, 4, 28, 14), Qt.AlignmentFlag.AlignRight, "F1")

        # Tapered glowing speech comet trail
        now = time.monotonic()
        active = [(t, f1, f2) for (t, f1, f2) in self.trail if now - t < 6.0]
        if active:
            pts_c = [self._pt(f1, f2, r) for (_t, f1, f2) in active]
            if len(pts_c) >= 2:
                for idx in range(len(pts_c) - 1):
                    age = max(0.0, 1.0 - (now - active[idx + 1][0]) / 6.0)
                    p.setPen(QPen(T.qc(pal.accent2_hi, 0.14 + 0.50 * age), 1.2 + 1.8 * age,
                                  Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap))
                    p.drawLine(pts_c[idx], pts_c[idx + 1])
            for idx, (t, f1, f2) in enumerate(active):
                age = max(0.0, 1.0 - (now - t) / 6.0)
                pt = pts_c[idx]
                rad = 2.2 + 2.8 * age
                p.setPen(Qt.PenStyle.NoPen)
                p.setBrush(T.qc(pal.accent2_hi, 0.16 + 0.65 * age))
                p.drawEllipse(pt, rad, rad)
            last_pt = pts_c[-1]
            p.setBrush(T.qc(pal.accent2, 0.32))
            p.drawEllipse(last_pt, 10, 10)
            p.setPen(QPen(QColor(pal.accent2_hi), 1.5) if pal.is_light else Qt.PenStyle.NoPen)
            p.setBrush(QColor("#ffffff"))
            p.drawEllipse(last_pt, 4.5, 4.5)
        else:
            p.setFont(T.font(8.8))
            p.setPen(T.qc(pal.muted, 0.8))
            p.drawText(r, Qt.AlignmentFlag.AlignCenter, "Speak vowels (/i/, /a/, /u/) to map resonance")


# --------------------------------------------------------------------------- Vocal Weight H1*-H2* Meter
class VocalWeightMeter(QWidget):
    """Bidirectional H1*-H2* vocal weight gauge (Heavy/Pressed ↔ Balanced ↔ Light/Breathy)."""

    def __init__(self, parent: QWidget | None = None, show_shift: bool = True) -> None:
        super().__init__(parent)
        self.h12 = 8.0
        self.h1_boost = 0.0
        self.has_data = False
        self.show_shift = show_shift
        self.setFixedHeight(50)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        self.setAccessibleName("Vocal weight H1 minus H2 gauge")

    def set_values(self, h12: float, h1_boost: float) -> None:
        if math.isfinite(h12):
            self.h12 = h12
            self.has_data = True
        if math.isfinite(h1_boost):
            self.h1_boost = h1_boost
        self.update()

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        r = QRectF(self.rect())
        bar = QRectF(r.left() + 6, r.top() + 20, max(1.0, r.width() - 12), 10)
        clip = QPainterPath()
        clip.addRoundedRect(bar, 5, 5)
        g = QLinearGradient(bar.left(), 0, bar.right(), 0)
        g.setColorAt(0.0, T.qc(pal.male_band, 0.45))
        g.setColorAt(0.5, T.qc(pal.accent, 0.35))
        g.setColorAt(1.0, T.qc(pal.female_band, 0.50))
        p.fillPath(clip, g)
        p.setPen(QPen(T.qc(pal.card_border), 1))
        p.drawPath(clip)

        # Header text (compact non-overlapping split)
        p.setFont(T.font(8.2, QFont.Weight.DemiBold))
        p.setPen(QColor(pal.muted))
        title_txt = "Vocal weight" if bar.width() < 280 else "Vocal weight (H1*−H2*)"
        p.drawText(QRectF(bar.left(), 2, bar.width() * 0.48, 15), Qt.AlignmentFlag.AlignLeft, title_txt)
        p.setFont(T.mono_font(8.1, QFont.Weight.Bold))
        p.setPen(QColor(pal.accent_hi))
        if not self.has_data:
            txt = "waiting…"
        elif self.show_shift and abs(self.h1_boost) >= 0.05:
            txt = f"{self.h12:+.1f} dB · Δ{self.h1_boost:+.1f}"
        else:
            txt = f"{self.h12:+.1f} dB"
        p.drawText(QRectF(bar.left() + bar.width() * 0.48, 2, bar.width() * 0.52, 15),
                   Qt.AlignmentFlag.AlignRight, txt)

        # Marker (-4 dB heavy -> +18 dB light)
        eff = max(-4.0, min(18.0, self.h12 + (self.h1_boost if self.show_shift else 0.0)))
        t = (eff + 4.0) / 22.0
        mx = bar.left() + t * bar.width()
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(T.qc(pal.accent2, 0.35))
        p.drawEllipse(QPointF(mx, bar.center().y()), 7.5, 7.5)
        p.setPen(QPen(QColor(pal.accent2_hi), 1.5) if pal.is_light else Qt.PenStyle.NoPen)
        p.setBrush(QColor("#ffffff"))
        p.drawEllipse(QPointF(mx, bar.center().y()), 4.2, 4.2)

        p.setFont(T.font(7.8))
        p.setPen(T.qc(pal.muted, 0.85))
        p.drawText(QRectF(bar.left(), bar.bottom() + 3, 95, 14), Qt.AlignmentFlag.AlignLeft, "Heavy / full")
        p.drawText(QRectF(bar.center().x() - 40, bar.bottom() + 3, 80, 14), Qt.AlignmentFlag.AlignCenter, "Balanced")
        p.drawText(QRectF(bar.right() - 95, bar.bottom() + 3, 95, 14), Qt.AlignmentFlag.AlignRight, "Light / airy")


# --------------------------------------------------------------------------- Interactive Signal Chain Strip
class SignalChainStrip(QWidget):
    """Modular audio pipeline strip showing live stage status, per-stage ms, and click-to-jump."""

    stageClicked = Signal(str)

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.stages: list[dict] = [
            {"id": "mic", "label": "Mic", "sub": "48kHz", "active": True, "accent": False, "tip": "Open Audio Devices (System)"},
            {"id": "aec", "label": "AEC", "sub": "off", "active": False, "accent": False, "tip": "Configure Echo Cancellation (System)"},
            {"id": "denoise", "label": "Denoise", "sub": "off", "active": False, "accent": False, "tip": "Adjust Pre-Denoiser (Studio)"},
            {"id": "engine", "label": "HNM-PSOLA", "sub": "85 ms", "active": True, "accent": True, "tip": "Pitch & Voice Engine (Live Stage / Persona)"},
            {"id": "studio", "label": "Resonance", "sub": "EQ + SF", "active": True, "accent": False, "tip": "Open Parametric EQ & Resonance (Studio)"},
            {"id": "gate", "label": "Dynamics", "sub": "Gate · Lim", "active": True, "accent": False, "tip": "Open Gate & Dynamics (Studio)"},
            {"id": "polish", "label": "FlashSR", "sub": "off", "active": False, "accent": False, "tip": "Toggle Neural Polish (Studio)"},
            {"id": "out", "label": "Virtual Mic", "sub": "ready", "active": True, "accent": True, "tip": "Check Virtual Mic & Routing (System)"},
        ]
        self._rects: list[QRectF] = []
        self._hover = -1
        self._bypassed = False
        self._muted = False
        self.setMouseTracking(True)
        self.setFixedHeight(58)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        self.setAccessibleName("Interactive audio signal chain")

    def update_state(self, live: bool, aec: bool, denoise_lbl: str, denoise_on: bool,
                     engine_lbl: str, engine_ms: str, studio_active: bool,
                     gate_open: bool, polish_on: bool, out_lbl: str,
                     bypassed: bool = False, muted: bool = False) -> None:
        self._bypassed = bool(bypassed)
        self._muted = bool(muted)
        self.stages[0]["active"] = live and not muted
        self.stages[0]["sub"] = "MUTED" if muted else "48kHz"
        self.stages[1]["active"] = aec and live
        self.stages[1]["sub"] = "+10 ms" if aec else "off"
        self.stages[2]["active"] = denoise_on and live and not bypassed
        self.stages[2]["sub"] = denoise_lbl if denoise_on else "off"
        self.stages[3]["label"] = engine_lbl
        self.stages[3]["sub"] = "bypassed" if (live and bypassed) else engine_ms
        self.stages[3]["active"] = live and not bypassed
        self.stages[4]["active"] = live and studio_active and not bypassed
        self.stages[4]["sub"] = "EQ + SF" if (studio_active and not bypassed) else "bypassed"
        self.stages[5]["active"] = live and gate_open and not bypassed
        self.stages[5]["sub"] = "bypassed" if (live and bypassed) else ("open" if (live and gate_open) else ("closed" if live else "ready"))
        self.stages[6]["active"] = polish_on and live and not bypassed
        self.stages[6]["sub"] = "+40 ms" if polish_on else "off"
        self.stages[7]["active"] = live and not muted
        self.stages[7]["sub"] = "MUTED" if muted else ("DRY" if (live and bypassed) else out_lbl)
        self.update()

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        h = -1
        for i, rc in enumerate(self._rects):
            if rc.contains(e.position()):
                h = i
                break
        if h != self._hover:
            self._hover = h
            self.setToolTip(self.stages[h]["tip"] if 0 <= h < len(self.stages) else "")
            self.update()

    def leaveEvent(self, e) -> None:
        self._hover = -1
        self.update()
        super().leaveEvent(e)

    def mousePressEvent(self, e: QMouseEvent) -> None:
        if e.button() == Qt.MouseButton.LeftButton:
            for i, rc in enumerate(self._rects):
                if rc.contains(e.position()):
                    self.stageClicked.emit(self.stages[i]["id"])
                    return
        super().mousePressEvent(e)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        n = len(self.stages)
        gap = 4.0
        avail = max(240.0, self.width() - 4.0 - gap * (n - 1))
        weights = [max(6.0, len(st["label"]) * 1.28 + 2.0, len(st["sub"]) * 1.15 + 1.4) for st in self.stages]
        w_sum = sum(weights) or 1.0
        h = self.height() - 8.0
        self._rects = []
        cur_x = 2.0
        for i, st in enumerate(self.stages):
            w = avail * (weights[i] / w_sum)
            x = cur_x
            cur_x += w + gap
            rc = QRectF(x, 4.0, w, h)
            self._rects.append(rc)
            if i > 0:
                ax1 = x - gap + 1.0
                ax2 = x - 1.0
                cy = rc.center().y()
                p.setPen(QPen(T.qc(pal.accent_hi if st["active"] else pal.muted, 0.55), 1.4))
                p.drawLine(QPointF(ax1, cy), QPointF(ax2, cy))
            path = QPainterPath()
            path.addRoundedRect(rc, 9, 9)
            hovered = i == self._hover
            p.setBrush(Qt.BrushStyle.NoBrush)
            if st["active"] and st["accent"]:
                bg = QLinearGradient(rc.topLeft(), rc.bottomRight())
                bg.setColorAt(0.0, T.qc(pal.accent, 0.24 if hovered else 0.17))
                bg.setColorAt(1.0, T.qc(pal.accent2, 0.20 if hovered else 0.13))
                p.fillPath(path, bg)
                p.setPen(QPen(T.qc(pal.accent_hi, 0.85 if hovered else 0.55), 1.3))
            else:
                p.fillPath(path, QColor(pal.surface_hi if hovered else pal.surface))
                p.setPen(QPen(T.qc(pal.accent_hi if hovered else pal.card_border), 1.0))
            p.drawPath(path)

            # Status LED
            if self._muted and st["id"] in ("mic", "out"):
                led_col = QColor(pal.red)
            elif self._bypassed and st["id"] in ("engine", "out"):
                led_col = QColor(pal.amber)
            else:
                led_col = QColor(pal.green) if st["active"] else T.qc(pal.muted, 0.40)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(led_col)
            p.drawEllipse(QPointF(rc.left() + 6.5, rc.top() + 14.5), 2.5, 2.5)

            p.setBrush(Qt.BrushStyle.NoBrush)
            p.setPen(QColor(pal.text if st["active"] else pal.muted))
            p.setFont(T.font(7.4, QFont.Weight.Bold))
            lbl_rect = QRectF(rc.left() + 11.5, rc.top() + 5, max(8.0, rc.width() - 13.0), 19)
            lbl_txt = p.fontMetrics().elidedText(st["label"], Qt.TextElideMode.ElideRight, int(lbl_rect.width()) + 1)
            p.drawText(lbl_rect, Qt.AlignmentFlag.AlignLeft | Qt.AlignmentFlag.AlignVCenter, lbl_txt)
            sub_col = (
                pal.red if (self._muted and st["id"] in ("mic", "out"))
                else (pal.amber if (self._bypassed and st["id"] in ("engine", "out"))
                      else (pal.accent_hi if st["active"] else pal.faint))
            )
            p.setPen(QColor(sub_col))
            p.setFont(T.mono_font(7.1))
            sub_rect = QRectF(rc.left() + 6.0, rc.top() + 26, max(8.0, rc.width() - 8.5), 17)
            sub_txt = p.fontMetrics().elidedText(st["sub"], Qt.TextElideMode.ElideRight, int(sub_rect.width()) + 1)
            p.drawText(sub_rect, Qt.AlignmentFlag.AlignLeft | Qt.AlignmentFlag.AlignVCenter, sub_txt)


# --------------------------------------------------------------------------- Waveform Scrubber (Test Lab)
class WaveformPlayer(QWidget):
    """Dual Original/Changed waveform display with interactive click & drag playhead scrubbing."""

    seekRequested = Signal(float)  # normalized 0..1

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.wet_peaks: list[float] = []
        self.dry_peaks: list[float] = []
        self.playhead = 0.0
        self.playing_original = False
        self.duration_s = 0.0
        self._interactive = True
        self._dragging = False
        self._hover_x: float | None = None
        self.setMouseTracking(True)
        self.setMinimumHeight(114)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        self.setAccessibleName("Test recording waveform")

    def set_interactive(self, enabled: bool) -> None:
        self._interactive = bool(enabled)
        if not self._interactive:
            self._dragging = False
        self.setCursor(Qt.CursorShape.PointingHandCursor if self._interactive else Qt.CursorShape.ArrowCursor)

    def set_waveforms(self, wet_peaks: list[float], dry_peaks: list[float], duration_s: float) -> None:
        self.wet_peaks = wet_peaks
        self.dry_peaks = dry_peaks
        self.duration_s = max(0.0, duration_s)
        self.playhead = 0.0
        self.update()

    def set_playhead(self, frac: float, playing_original: bool = False) -> None:
        if self._dragging:
            return
        self.playhead = max(0.0, min(1.0, frac))
        self.playing_original = playing_original
        self.update()

    def _frac_of(self, x: float) -> float:
        return max(0.0, min(1.0, (x - 10.0) / max(1.0, self.width() - 20.0)))

    def mousePressEvent(self, e: QMouseEvent) -> None:
        if e.button() == Qt.MouseButton.LeftButton and self._interactive and self.duration_s > 0:
            self._dragging = True
            frac = self._frac_of(e.position().x())
            self.playhead = frac
            self.update()

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        self._hover_x = e.position().x()
        if self._dragging and self._interactive and self.duration_s > 0:
            self.playhead = self._frac_of(e.position().x())
        self.update()

    def mouseReleaseEvent(self, e: QMouseEvent) -> None:
        if self._dragging:
            self._dragging = False
            if self._interactive and self.duration_s > 0:
                frac = self._frac_of(e.position().x())
                self.playhead = frac
                self.seekRequested.emit(frac)
            self.update()

    def leaveEvent(self, e) -> None:
        self._hover_x = None
        self.update()
        super().leaveEvent(e)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        full = QRectF(self.rect())
        r = full.adjusted(10, 10, -10, -22)
        clip = QPainterPath()
        clip.addRoundedRect(full.adjusted(0.5, 0.5, -0.5, -0.5), 12, 12)
        p.fillPath(clip, QColor(pal.well))
        p.setPen(QPen(T.qc(pal.card_border), 1))
        p.drawPath(clip)

        if not self.wet_peaks and not self.dry_peaks:
            p.setPen(QColor(pal.muted))
            p.setFont(T.font(9.2))
            p.drawText(r, Qt.AlignmentFlag.AlignCenter, "Record a test clip to inspect & compare Original vs Changed")
            return

        cy = r.center().y()
        p.setPen(QPen(T.qc(pal.chart_grid), 1.0))
        p.drawLine(QPointF(r.left(), cy), QPointF(r.right(), cy))
        half_h = r.height() * 0.44
        # Draw inactive waveform first, active waveform crisp on top
        layers = [
            (self.dry_peaks, pal.input_col, self.playing_original),
            (self.wet_peaks, pal.accent2_hi, not self.playing_original),
        ]
        layers.sort(key=lambda item: item[2])
        for peaks, col, active in layers:
            if not peaks:
                continue
            n = len(peaks)
            bw = r.width() / max(1, n)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(T.qc(col, 0.88 if active else 0.24))
            for i, amp in enumerate(peaks):
                h = max(2.0, min(1.0, amp) * half_h)
                x = r.left() + i * bw
                p.drawRoundedRect(QRectF(x, cy - h, max(1.5, bw - 1.0), 2 * h), 1.2, 1.2)

        # Hover scrub hairline + timestamp
        if self._hover_x is not None and self._interactive and self.duration_s > 0 and r.left() <= self._hover_x <= r.right():
            p.setPen(QPen(T.qc(pal.muted, 0.45), 1.0, Qt.PenStyle.DotLine))
            p.drawLine(QPointF(self._hover_x, r.top()), QPointF(self._hover_x, r.bottom()))
            ht = self._frac_of(self._hover_x) * self.duration_s
            pill_x = max(r.left(), min(r.right() - 44.0, self._hover_x - 22.0))
            pr = QRectF(pill_x, r.top() + 2, 44.0, 15.0)
            pp = QPainterPath()
            pp.addRoundedRect(pr, 4, 4)
            p.fillPath(pp, T.qc(pal.popup, 0.92))
            p.setPen(QColor(pal.text))
            p.setFont(T.mono_font(7.2, QFont.Weight.DemiBold))
            p.drawText(pr, Qt.AlignmentFlag.AlignCenter, f"{ht:.1f}s")

        # Playhead line
        px = r.left() + self.playhead * r.width()
        p.setPen(QPen(QColor("#ffffff" if not pal.is_light else pal.text), 2.0))
        p.drawLine(QPointF(px, r.top()), QPointF(px, r.bottom()))

        p.setFont(T.mono_font(7.8))
        p.setPen(QColor(pal.muted))
        cur_s = self.playhead * self.duration_s
        mode_str = "ORIGINAL" if self.playing_original else "CHANGED"
        p.drawText(QRectF(r.left(), r.bottom() + 3, 180, 16), Qt.AlignmentFlag.AlignLeft,
                   f"{cur_s:.1f}s / {self.duration_s:.1f}s")
        p.setPen(QColor(pal.input_col if self.playing_original else pal.accent2_hi))
        p.drawText(QRectF(r.right() - 120, r.bottom() + 3, 120, 16), Qt.AlignmentFlag.AlignRight, mode_str)


# --------------------------------------------------------------------------- Resonance Bar (upgraded)
class ResonanceBar(QWidget):
    """Live vocal-tract resonance zone bar (male / androgynous / female) with F1/F2 readout."""

    LO, HI = 1100.0, 1600.0

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.timbre = 0.0
        self.f1 = 0.0
        self.f2 = 0.0
        self.setFixedHeight(36)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        self.setAccessibleName("Vocal tract resonance zone bar")

    def set_values(self, timbre: float, f1: float = 0.0, f2: float = 0.0) -> None:
        self.timbre = timbre if math.isfinite(timbre) and timbre > 0 else 0.0
        self.f1 = f1 if math.isfinite(f1) and f1 > 0 else 0.0
        self.f2 = f2 if math.isfinite(f2) and f2 > 0 else 0.0
        self.update()

    def _x(self, hz: float, r: QRectF) -> float:
        t = max(0.0, min(1.0, (hz - self.LO) / (self.HI - self.LO)))
        return r.left() + t * r.width()

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        full = QRectF(self.rect())
        bar = QRectF(full.left() + 6, full.top() + 4, max(1.0, full.width() - 12), 10)
        clip = QPainterPath()
        clip.addRoundedRect(bar, 5, 5)
        p.fillPath(clip, QColor(pal.well))
        p.save()
        p.setClipPath(clip)
        for lo, hi, col in ((1100, 1295, pal.male_band), (1295, 1370, pal.accent_hi), (1370, 1600, pal.female_band)):
            x1, x2 = self._x(lo, bar), self._x(hi, bar)
            p.fillRect(QRectF(x1, bar.top(), x2 - x1, bar.height()), T.qc(col, 0.34))
        p.restore()
        p.setPen(QPen(T.qc(pal.card_border), 1))
        p.drawPath(clip)
        if self.timbre > 0:
            mx = self._x(self.timbre, bar)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(T.qc(pal.accent2_hi, 0.38))
            p.drawEllipse(QPointF(mx, bar.center().y()), 7.5, 7.5)
            p.setPen(QPen(QColor(pal.accent2_hi), 1.5) if pal.is_light else Qt.PenStyle.NoPen)
            p.setBrush(QColor("#ffffff"))
            p.drawEllipse(QPointF(mx, bar.center().y()), 4.5, 4.5)
        p.setFont(T.font(8.0))
        p.setPen(QColor(pal.muted))
        y_txt = bar.bottom() + 2
        p.drawText(QRectF(bar.left(), y_txt, 90, 16), Qt.AlignmentFlag.AlignLeft, "male zone")
        p.drawText(QRectF(bar.right() - 95, y_txt, 95, 16), Qt.AlignmentFlag.AlignRight, "female zone")
        if self.f1 > 0 and self.f2 > 0 and bar.width() >= 260:
            p.setFont(T.mono_font(7.8, QFont.Weight.DemiBold))
            p.setPen(QColor(pal.accent_hi))
            p.drawText(QRectF(bar.left() + 80, y_txt, bar.width() - 160, 16),
                       Qt.AlignmentFlag.AlignCenter, f"F1 {self.f1:.0f} · F2 {self.f2:.0f} Hz")
