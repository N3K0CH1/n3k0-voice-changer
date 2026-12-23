"""Custom-painted widgets (v3.0): precision controls, meters, toasts, and Mini-HUD."""
from __future__ import annotations

import math
import time
from collections import deque

from PySide6.QtCore import QEasingCurve, QPoint, QPointF, QRectF, QSize, Qt, QTimer, QVariantAnimation, Signal
from PySide6.QtGui import (QBrush, QColor, QFont, QLinearGradient, QMouseEvent, QPainter, QPainterPath, QPen,
                           QRadialGradient)
from PySide6.QtWidgets import (QAbstractButton, QComboBox, QFrame, QGraphicsOpacityEffect, QHBoxLayout, QLabel,
                               QLineEdit, QPushButton, QSizePolicy, QVBoxLayout, QWidget)

from . import theme as T
from .charts import PitchGraph, ResonanceBar  # re-exported for backward compatibility

__all__ = [
    "Card", "label", "Logo", "PowerButton", "PresetCard", "Segmented", "Toggle", "ToggleRow",
    "Slider", "ParamRow", "LevelMeter", "ThinBar", "PitchGraph", "Toast", "ToastStack",
    "ResonanceBar", "AutoRefreshComboBox", "Backdrop", "MiniHUDWindow",
]


def _aa(p: QPainter) -> None:
    p.setRenderHint(QPainter.RenderHint.Antialiasing, True)
    p.setRenderHint(QPainter.RenderHint.TextAntialiasing, True)


# --------------------------------------------------------------------------- layout helpers
class Card(QFrame):
    """Rounded translucent card with stacked title/subtitle header and specular top-edge hairline."""

    def __init__(self, title: str = "", subtitle: str = "", parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setObjectName("Card")
        self.outer = QVBoxLayout(self)
        self.outer.setContentsMargins(15, 12, 15, 14)
        self.outer.setSpacing(9)
        self.header = QHBoxLayout()
        self.header.setSpacing(8)
        self.title_lbl: QLabel | None = None
        self.subtitle_lbl: QLabel | None = None
        if title or subtitle:
            tbox = QVBoxLayout()
            tbox.setContentsMargins(0, 0, 0, 0)
            tbox.setSpacing(1)
            if title:
                self.title_lbl = QLabel(title)
                self.title_lbl.setObjectName("CardTitle")
                tbox.addWidget(self.title_lbl)
            if subtitle:
                self.subtitle_lbl = QLabel(subtitle)
                self.subtitle_lbl.setObjectName("CardSubtitle")
                self.subtitle_lbl.setWordWrap(True)
                tbox.addWidget(self.subtitle_lbl)
            self.header.addLayout(tbox, 1)
            self.outer.addLayout(self.header)
        else:
            self.header.addStretch(1)
        self.body = QVBoxLayout()
        self.body.setSpacing(8)
        self.outer.addLayout(self.body)

    def paintEvent(self, e) -> None:
        super().paintEvent(e)
        pal = T.PALETTE
        if pal.high_contrast or self.width() < 40:
            return
        p = QPainter(self)
        _aa(p)
        g = QLinearGradient(14.0, 0.0, float(self.width() - 14), 0.0)
        g.setColorAt(0.0, T.qc(pal.card_specular, 0.0))
        g.setColorAt(0.25, T.qc(pal.card_specular))
        g.setColorAt(0.75, T.qc(pal.card_specular))
        g.setColorAt(1.0, T.qc(pal.card_specular, 0.0))
        p.setPen(QPen(QBrush(g), 1.0))
        p.drawLine(QPointF(14.0, 1.0), QPointF(float(self.width() - 14), 1.0))


def label(text: str, name: str = "", wrap: bool = False) -> QLabel:
    l = QLabel(text)
    if name:
        l.setObjectName(name)
    l.setWordWrap(wrap)
    return l


# --------------------------------------------------------------------------- logo
class Logo(QWidget):
    def __init__(self, size: int = 36, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setFixedSize(size, size)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        r = QRectF(self.rect()).adjusted(1, 1, -1, -1)
        path = QPainterPath()
        path.addRoundedRect(r, r.width() * 0.28, r.width() * 0.28)
        p.fillPath(path, QBrush(T.accent_gradient(r.left(), r.top(), r.right(), r.bottom())))
        bar_col = QColor(T.PALETTE.on_accent)
        bar_col.setAlpha(242)
        pen = QPen(bar_col, r.width() * 0.075, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap)
        p.setPen(pen)
        heights = [0.22, 0.42, 0.62, 0.38, 0.55, 0.28]
        n = len(heights)
        for i, h in enumerate(heights):
            x = r.left() + r.width() * (0.2 + 0.6 * i / (n - 1))
            cy = r.center().y()
            p.drawLine(QPointF(x, cy - r.height() * h / 2), QPointF(x, cy + r.height() * h / 2))


# --------------------------------------------------------------------------- power button
class PowerButton(QAbstractButton):
    """Big round start/stop button with audio-reactive concentric pulse rings."""

    def __init__(self, diameter: int = 86, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setFixedSize(diameter + 24, diameter + 24)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.TabFocus)
        self.setAccessibleName("Start or stop voice changer")
        self.d = diameter
        self.state = "stopped"
        self.phase = 0.0
        self.level = 0.0
        self.hover = False
        self.timer = QTimer(self)
        self.timer.timeout.connect(self._tick)

    def _sync_timer(self) -> None:
        need = self.isVisible() and self.state in ("live", "starting", "reconnecting") and not T.REDUCED_MOTION
        if need and not self.timer.isActive():
            self.timer.start(33)
        elif not need and self.timer.isActive():
            self.timer.stop()

    def showEvent(self, e) -> None:
        super().showEvent(e)
        self._sync_timer()

    def hideEvent(self, e) -> None:
        super().hideEvent(e)
        self._sync_timer()

    def set_state(self, state: str) -> None:
        self.state = state
        self._sync_timer()
        self.update()

    def set_level(self, lin: float) -> None:
        self.level = max(0.0, min(1.0, lin)) if math.isfinite(lin) else 0.0
        self._sync_timer()
        if T.REDUCED_MOTION:
            self.update()

    def _tick(self) -> None:
        self.phase = (self.phase + 0.033) % 1000.0
        if self.isVisible() and self.state in ("live", "starting", "reconnecting"):
            self.update()
        else:
            self.timer.stop()

    def enterEvent(self, e) -> None:
        self.hover = True
        self.update()
        super().enterEvent(e)

    def leaveEvent(self, e) -> None:
        self.hover = False
        self.update()
        super().leaveEvent(e)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        c = QPointF(self.width() / 2, self.height() / 2)
        rad = self.d / 2
        live = self.state == "live"
        if live:
            glow = 0.40 + 0.25 * math.sin(self.phase * 3.0) * 0.5 + 0.65 * self.level
            g = QRadialGradient(c, rad + 13)
            g.setColorAt(0.66, T.qc(pal.accent2, 0.0))
            g.setColorAt(0.78, T.qc(pal.accent2, 0.34 * glow))
            g.setColorAt(1.00, T.qc(pal.accent, 0.0))
            p.setBrush(g)
            p.setPen(Qt.PenStyle.NoPen)
            p.drawEllipse(c, rad + 13, rad + 13)
            if self.level > 0.08 and not T.REDUCED_MOTION:
                pr = rad + 3.0 + 8.0 * ((self.phase * 0.8) % 1.0)
                pa = max(0.0, 0.35 * self.level * (1.0 - ((self.phase * 0.8) % 1.0)))
                p.setBrush(Qt.BrushStyle.NoBrush)
                p.setPen(QPen(T.qc(pal.accent2_hi, pa), 1.5))
                p.drawEllipse(c, pr, pr)

        body = QRadialGradient(QPointF(c.x(), c.y() - rad * 0.4), rad * 1.4)
        body.setColorAt(0, QColor(pal.surface_hi if self.hover else pal.surface))
        body.setColorAt(1, QColor(pal.well))
        p.setBrush(body)
        p.setPen(QPen(T.qc(pal.accent_hi if self.hasFocus() else pal.card_border), 1.6 if self.hasFocus() else 1.0))
        p.drawEllipse(c, rad, rad)

        ring = QRectF(c.x() - rad + 5, c.y() - rad + 5, 2 * rad - 10, 2 * rad - 10)
        if live:
            pen = QPen(QBrush(T.accent_gradient(ring.left(), ring.top(), ring.right(), ring.bottom())), 4.8)
            pen.setCapStyle(Qt.PenCapStyle.RoundCap)
            p.setPen(pen)
            p.drawEllipse(ring)
        elif self.state in ("starting", "reconnecting"):
            pen = QPen(QColor(pal.amber), 4.8)
            pen.setCapStyle(Qt.PenCapStyle.RoundCap)
            p.setPen(pen)
            p.drawArc(ring, int(-self.phase * 360 * 16 * 1.5) % (360 * 16), 110 * 16)
        else:
            p.setPen(QPen(QColor(pal.red if self.state == "error" else pal.track), 3.8))
            p.drawEllipse(ring)

        icon_col = QColor("#ffffff" if (live and not pal.is_light) else (pal.accent if live else (pal.text if self.hover else pal.muted)))
        pen = QPen(icon_col, max(2.8, self.d * 0.05), Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap)
        p.setPen(pen)
        p.setBrush(Qt.BrushStyle.NoBrush)
        ir = rad * 0.35
        p.drawArc(QRectF(c.x() - ir, c.y() - ir, 2 * ir, 2 * ir), 120 * 16, 300 * 16)
        p.drawLine(QPointF(c.x(), c.y() - ir * 1.25), QPointF(c.x(), c.y() - ir * 0.15))


# --------------------------------------------------------------------------- Layout-driven PresetCard (DPI-safe!)
class PresetCard(QAbstractButton):
    """DPI-safe preset card with intensity dots, edited badge, and smooth hover/selected chrome."""

    def __init__(self, title: str, desc: str, intensity: int, shortcut: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.setCheckable(True)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.TabFocus)
        self.title, self.desc, self.intensity, self.shortcut = title, desc, intensity, shortcut
        self.modified = False
        self.hover = False
        self.setMinimumSize(108, 92)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        self.setAccessibleName(f"{title} preset")

    def sizeHint(self) -> QSize:
        return QSize(132, 96)

    def enterEvent(self, e) -> None:
        self.hover = True
        self.update()
        super().enterEvent(e)

    def leaveEvent(self, e) -> None:
        self.hover = False
        self.update()
        super().leaveEvent(e)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        r = QRectF(self.rect()).adjusted(1.5, 1.5, -1.5, -1.5)
        path = QPainterPath()
        path.addRoundedRect(r, 13, 13)
        sel = self.isChecked()
        if sel:
            g = QLinearGradient(r.topLeft(), r.bottomRight())
            g.setColorAt(0, T.qc(pal.accent, 0.24 if pal.is_light else 0.34))
            g.setColorAt(1, T.qc(pal.accent2, 0.18 if pal.is_light else 0.26))
            p.fillPath(path, g)
            p.setPen(QPen(QBrush(T.accent_gradient(r.left(), r.top(), r.right(), r.bottom())), 2.0))
        else:
            p.fillPath(path, QColor(pal.surface_hi if self.hover else pal.surface))
            p.setPen(QPen(T.qc(pal.accent_hi if self.hasFocus() else pal.card_border),
                          1.6 if self.hasFocus() else 1.0))
        p.drawPath(path)

        # Top bar: dots + edited pill + shortcut
        for i in range(3):
            col = QColor(pal.accent2_hi if sel else pal.accent_hi) if i < self.intensity else T.qc(pal.muted, 0.25)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(col)
            p.drawEllipse(QPointF(r.left() + 14 + i * 11, r.top() + 16), 3.6, 3.6)

        p.setPen(QColor(pal.muted))
        p.setFont(T.mono_font(8.0))
        p.drawText(QRectF(r.right() - 28, r.top() + 8, 18, 16), Qt.AlignmentFlag.AlignRight, self.shortcut)

        if sel and self.modified:
            p.setPen(QColor(pal.amber))
            p.setFont(T.font(7.8, QFont.Weight.Bold))
            w_ed = max(0.0, (r.right() - 26) - (r.left() + 46))
            if w_ed > 22:
                p.drawText(QRectF(r.left() + 46, r.top() + 8, w_ed, 16), Qt.AlignmentFlag.AlignLeft, "edited")

        # Title & description using font metrics so scaling never overlaps
        title_f = T.font(11.2, QFont.Weight.Bold)
        p.setFont(title_f)
        p.setPen(QColor(pal.text if (pal.is_light or not sel) else "#ffffff"))
        y_title = r.top() + 28
        p.drawText(QRectF(r.left() + 11, y_title, r.width() - 22, 22), Qt.AlignmentFlag.AlignLeft, self.title)

        p.setFont(T.font(8.4))
        p.setPen(QColor(pal.text if (sel and pal.is_light) else (pal.accent_text if sel else pal.muted)))
        p.drawText(QRectF(r.left() + 11, y_title + 22, r.width() - 22, max(18.0, r.bottom() - (y_title + 24))),
                   Qt.AlignmentFlag.AlignLeft | Qt.TextFlag.TextWordWrap, self.desc)


# --------------------------------------------------------------------------- segmented control
class Segmented(QWidget):
    changed = Signal(int)

    def __init__(self, options: list[tuple[int, str, str]], parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.options = options
        self.index = 0
        self.hover = -1
        self.pill = 0.0
        self.anim = QVariantAnimation(self, duration=200, easingCurve=QEasingCurve.Type.OutCubic)
        self.anim.valueChanged.connect(self._anim)
        self.setMouseTracking(True)
        self.setFixedHeight(34)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.TabFocus)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)

    def set_labels(self, labels: list[str]) -> None:
        if len(labels) == len(self.options):
            self.options = [(v, lbl, tip) for (v, _old, tip), lbl in zip(self.options, labels)]
            self.updateGeometry()
            self.update()

    def sizeHint(self) -> QSize:
        fm = self.fontMetrics()
        max_w = max((fm.horizontalAdvance(lbl) for _v, lbl, _t in self.options), default=48)
        return QSize(max(120, (max_w + 22) * len(self.options) + 8), 34)

    def minimumSizeHint(self) -> QSize:
        fm = self.fontMetrics()
        max_w = max((fm.horizontalAdvance(lbl) for _v, lbl, _t in self.options), default=32)
        return QSize(max(84, (max_w + 14) * len(self.options) + 6), 34)

    def _anim(self, v) -> None:
        self.pill = float(v)
        self.update()

    def value(self) -> int:
        return self.options[self.index][0]

    def set_value(self, value: int, animate: bool = True, emit: bool = False) -> None:
        for i, (v, _l, _t) in enumerate(self.options):
            if v == value:
                self._select(i, animate, emit=emit)

    def _select(self, i: int, animate: bool, emit: bool) -> None:
        if animate and not T.REDUCED_MOTION:
            self.anim.stop()
            self.anim.setStartValue(self.pill)
            self.anim.setEndValue(float(i))
            self.anim.start()
        else:
            self.anim.stop()
            self.pill = float(i)
        changed = i != self.index
        self.index = i
        self.setToolTip(self.options[i][2])
        self.update()
        if emit and changed:
            self.changed.emit(self.options[i][0])

    def _seg_at(self, x: float) -> int:
        seg_w = max(1e-6, self.width() / len(self.options))
        return max(0, min(len(self.options) - 1, int(x / seg_w)))

    def mousePressEvent(self, e: QMouseEvent) -> None:
        if e.button() == Qt.MouseButton.LeftButton:
            self._select(self._seg_at(e.position().x()), True, True)

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        h = self._seg_at(e.position().x())
        if h != self.hover:
            self.hover = h
            self.setToolTip(self.options[h][2])
            self.update()

    def leaveEvent(self, e) -> None:
        self.hover = -1
        self.update()
        super().leaveEvent(e)

    def keyPressEvent(self, e) -> None:
        if e.key() in (Qt.Key.Key_Left, Qt.Key.Key_Up) and self.index > 0:
            self._select(self.index - 1, True, True)
        elif e.key() in (Qt.Key.Key_Right, Qt.Key.Key_Down) and self.index + 1 < len(self.options):
            self._select(self.index + 1, True, True)
        else:
            super().keyPressEvent(e)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        r = QRectF(self.rect()).adjusted(0.5, 0.5, -0.5, -0.5)
        bg = QPainterPath()
        bg.addRoundedRect(r, 11, 11)
        p.fillPath(bg, QColor(pal.well))
        p.setPen(QPen(T.qc(pal.accent_hi if self.hasFocus() else pal.card_border), 1.4 if self.hasFocus() else 1.0))
        p.drawPath(bg)
        n = len(self.options)
        w = r.width() / n
        pr = QRectF(r.left() + self.pill * w + 3, r.top() + 3, w - 6, r.height() - 6)
        pill = QPainterPath()
        pill.addRoundedRect(pr, 8, 8)
        p.fillPath(pill, QBrush(T.accent_gradient(pr.left(), 0, pr.right(), 0)))
        for i, (_v, text, _t) in enumerate(self.options):
            cell = QRectF(r.left() + i * w, r.top(), w, r.height())
            active = i == self.index
            p.setPen(QColor(pal.on_accent) if active else QColor(pal.text if i == self.hover else pal.muted))
            p.setFont(T.font(9.2, QFont.Weight.DemiBold if active else QFont.Weight.Medium))
            p.drawText(cell, Qt.AlignmentFlag.AlignCenter, text)


# --------------------------------------------------------------------------- toggle switch
class Toggle(QAbstractButton):
    def __init__(self, checked: bool = False, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setCheckable(True)
        self.setChecked(checked)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.TabFocus)
        self.setFixedSize(40, 22)
        self._pos = 1.0 if checked else 0.0
        self.anim = QVariantAnimation(self, duration=150, easingCurve=QEasingCurve.Type.OutCubic)
        self.anim.valueChanged.connect(self._on_anim)
        self.toggled.connect(self._animate)

    def _on_anim(self, v) -> None:
        self._pos = float(v)
        self.update()

    def _animate(self, on: bool) -> None:
        if T.REDUCED_MOTION:
            self.sync()
            return
        self.anim.stop()
        self.anim.setStartValue(self._pos)
        self.anim.setEndValue(1.0 if on else 0.0)
        self.anim.start()

    def sync(self) -> None:
        self.anim.stop()
        self._pos = 1.0 if self.isChecked() else 0.0
        self.update()

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        r = QRectF(self.rect()).adjusted(1, 1, -1, -1)
        track = QPainterPath()
        track.addRoundedRect(r, r.height() / 2, r.height() / 2)
        p.fillPath(track, QColor(pal.track))
        if self._pos > 0:
            p.setOpacity(self._pos if self.isEnabled() else self._pos * 0.4)
            p.fillPath(track, QBrush(T.accent_gradient(r.left(), 0, r.right(), 0)))
            p.setOpacity(1.0)
        if self.hasFocus():
            p.setPen(QPen(QColor(pal.accent_hi), 1.4))
            p.drawPath(track)
        d = r.height() - 6
        x = r.left() + 3 + self._pos * (r.width() - d - 6)
        p.setPen(QPen(T.qc(pal.text, 0.28), 1.0) if pal.is_light else Qt.PenStyle.NoPen)
        p.setBrush(QColor("#ffffff") if self.isEnabled() else QColor(pal.faint))
        p.drawEllipse(QRectF(x, r.top() + 3, d, d))


class ToggleRow(QWidget):
    """Toggle + title + description (keyboard accessible)."""

    def __init__(self, title: str, desc: str, checked: bool, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        lay = QHBoxLayout(self)
        lay.setContentsMargins(0, 2, 0, 2)
        lay.setSpacing(11)
        self.toggle = Toggle(checked)
        self.toggle.setAccessibleName(title)
        lay.addWidget(self.toggle, 0, Qt.AlignmentFlag.AlignTop if desc else Qt.AlignmentFlag.AlignVCenter)
        col = QVBoxLayout()
        col.setSpacing(1)
        self.title = label(title)
        self.title.setStyleSheet("font-weight: 600;")
        col.addWidget(self.title)
        self.desc_lbl: QLabel | None = None
        if desc:
            self.desc_lbl = label(desc, "Muted", wrap=True)
            col.addWidget(self.desc_lbl)
        lay.addLayout(col, 1)
        self.title.mousePressEvent = lambda _e: self.toggle.toggle() if self.toggle.isEnabled() else None  # type: ignore[assignment]


# --------------------------------------------------------------------------- Precision Slider & ParamRow v2
class Slider(QWidget):
    valueChanged = Signal(float)
    resetRequested = Signal()

    def __init__(self, lo: float, hi: float, step: float, value: float, origin: float | None = None,
                 parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.lo, self.hi, self.step = lo, hi, step
        self.origin = origin if origin is not None else lo
        self.default_val: float | None = None  # preset ghost tick mark
        self._v = value
        self.hover = False
        self.drag = False
        self._drag_anchor_x = 0.0
        self._drag_anchor_v = value
        self.setFixedHeight(26)
        self.setMinimumWidth(110)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.StrongFocus)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)

    def value(self) -> float:
        return self._v

    def set_default_marker(self, v: float | None) -> None:
        self.default_val = v
        self.update()

    def setValue(self, v: float, emit: bool = False) -> None:
        if not math.isfinite(v):
            return
        v = max(self.lo, min(self.hi, round(v / self.step) * self.step))
        v = round(v, 6)
        if abs(v - self._v) < 1e-9:
            return
        self._v = v
        self.update()
        if emit:
            self.valueChanged.emit(v)

    def _x_of(self, v: float) -> float:
        m = 10
        return m + (self.width() - 2 * m) * (v - self.lo) / (self.hi - self.lo)

    def _v_of(self, x: float) -> float:
        m = 10
        return self.lo + (x - m) / max(1, self.width() - 2 * m) * (self.hi - self.lo)

    def mousePressEvent(self, e: QMouseEvent) -> None:
        if e.button() == Qt.MouseButton.LeftButton:
            self.drag = True
            self._drag_anchor_x = e.position().x()
            if e.modifiers() & Qt.KeyboardModifier.ShiftModifier:
                self._drag_anchor_v = self._v
            else:
                v = self._v_of(e.position().x())
                self._drag_anchor_v = v
                self.setValue(v, emit=True)

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        if self.drag:
            if e.modifiers() & Qt.KeyboardModifier.ShiftModifier:
                # 10x fine precision drag while holding Shift
                dx = e.position().x() - self._drag_anchor_x
                dv = (dx / max(1.0, self.width() - 20.0)) * (self.hi - self.lo) * 0.15
                self.setValue(self._drag_anchor_v + dv, emit=True)
            else:
                v = self._v_of(e.position().x())
                self._drag_anchor_x = e.position().x()
                self._drag_anchor_v = v
                self.setValue(v, emit=True)

    def mouseReleaseEvent(self, _e) -> None:
        self.drag = False
        self.update()

    def mouseDoubleClickEvent(self, _e) -> None:
        self.resetRequested.emit()

    def wheelEvent(self, e) -> None:
        if not self.hasFocus():
            e.ignore()
            return
        dy = e.angleDelta().y()
        if dy == 0:
            e.ignore()
            return
        d = 1 if dy > 0 else -1
        self.setValue(self._v + d * self.step, emit=True)
        e.accept()

    def keyPressEvent(self, e) -> None:
        k = e.key()
        if k in (Qt.Key.Key_Left, Qt.Key.Key_Down):
            self.setValue(self._v - self.step, emit=True)
        elif k in (Qt.Key.Key_Right, Qt.Key.Key_Up):
            self.setValue(self._v + self.step, emit=True)
        elif k == Qt.Key.Key_PageDown:
            self.setValue(self._v - 10 * self.step, emit=True)
        elif k == Qt.Key.Key_PageUp:
            self.setValue(self._v + 10 * self.step, emit=True)
        elif k == Qt.Key.Key_Home:
            self.setValue(self.lo, emit=True)
        elif k == Qt.Key.Key_End:
            self.setValue(self.hi, emit=True)
        elif k in (Qt.Key.Key_Backspace, Qt.Key.Key_Delete):
            self.resetRequested.emit()
        else:
            super().keyPressEvent(e)

    def enterEvent(self, e) -> None:
        self.hover = True
        self.update()
        super().enterEvent(e)

    def leaveEvent(self, e) -> None:
        self.hover = False
        self.update()
        super().leaveEvent(e)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        cy = self.height() / 2
        x0, x1 = self._x_of(self.lo), self._x_of(self.hi)
        track = QPainterPath()
        track.addRoundedRect(QRectF(x0, cy - 3, x1 - x0, 6), 3, 3)
        p.fillPath(track, QColor(pal.track))

        # Preset-default ghost tick
        if self.default_val is not None and self.lo <= self.default_val <= self.hi:
            xd = self._x_of(self.default_val)
            p.setPen(QPen(T.qc(pal.accent_hi, 0.55), 1.5))
            p.drawLine(QPointF(xd, cy - 7), QPointF(xd, cy + 7))

        xv = self._x_of(self._v)
        xo = self._x_of(min(max(self.origin, self.lo), self.hi))
        a, b = sorted((xo, xv))
        if b - a > 0.5:
            fill = QPainterPath()
            fill.addRoundedRect(QRectF(a, cy - 3, b - a, 6), 3, 3)
            if self.isEnabled():
                p.fillPath(fill, QBrush(T.accent_gradient(x0, 0, x1, 0)))
            else:
                p.fillPath(fill, QColor(pal.faint))
        if self.origin > self.lo:
            p.setPen(QPen(T.qc(pal.muted, 0.45), 1))
            p.drawLine(QPointF(xo, cy - 6), QPointF(xo, cy + 6))

        rad = 8.0 if (self.hover or self.drag or self.hasFocus()) else 7.0
        if self.isEnabled() and (self.hover or self.drag or self.hasFocus()):
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(T.qc(pal.accent2, 0.26))
            p.drawEllipse(QPointF(xv, cy), rad + 5, rad + 5)
        p.setPen(QPen(T.qc("#000000", 0.28), 1))
        p.setBrush(QColor("#ffffff") if self.isEnabled() else QColor(pal.faint))
        p.drawEllipse(QPointF(xv, cy), rad, rad)


class ParamRow(QWidget):
    """Label + Slider v2 + clickable inline-editable numeric value; double-click resets."""

    changed = Signal(str, float)
    reset = Signal(str)

    def __init__(self, key: str, title: str, lo: float, hi: float, step: float, fmt: str, value: float,
                 tip: str = "", origin: float | None = None, parent: QWidget | None = None,
                 label_width: int = 142) -> None:
        super().__init__(parent)
        self.key, self.fmt = key, fmt
        lay = QHBoxLayout(self)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(10)
        self.name = label(title)
        self.name.setMinimumWidth(label_width)
        self.slider = Slider(lo, hi, step, value, origin)
        self.slider.setAccessibleName(title)
        self.val = label("", "Value")
        self.val.setMinimumWidth(68)
        self.val.setAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
        self.val.setCursor(Qt.CursorShape.IBeamCursor)
        self._edit = QLineEdit()
        self._edit.setFixedWidth(68)
        self._edit.setAlignment(Qt.AlignmentFlag.AlignRight)
        self._edit.hide()
        self._edit.editingFinished.connect(self._commit_inline)
        orig_kp = self._edit.keyPressEvent

        def _edit_kp(ev) -> None:
            if ev.key() == Qt.Key.Key_Escape:
                self._cancel_inline()
                ev.accept()
                return
            orig_kp(ev)

        self._edit.keyPressEvent = _edit_kp  # type: ignore[method-assign]
        lay.addWidget(self.name)
        lay.addWidget(self.slider, 1)
        lay.addWidget(self.val)
        lay.addWidget(self._edit)
        if tip:
            self.set_tooltip(tip)
        self.slider.valueChanged.connect(self._on)
        self.slider.resetRequested.connect(lambda: self.reset.emit(self.key))
        self.name.mouseDoubleClickEvent = lambda _e: self.reset.emit(self.key)  # type: ignore[assignment]
        self.val.mousePressEvent = lambda _e: self._begin_inline()  # type: ignore[assignment]
        self._refresh()

    def _begin_inline(self) -> None:
        if not self.isEnabled():
            return
        self.val.hide()
        raw = self.slider.value() * 100.0 if "%" in self.fmt else self.slider.value()
        self._edit.setText(f"{raw:.2f}".rstrip("0").rstrip("."))
        self._edit.show()
        self._edit.setFocus()
        self._edit.selectAll()

    def _cancel_inline(self) -> None:
        if not self._edit.isVisible():
            return
        self._edit.hide()
        self.val.show()

    def _commit_inline(self) -> None:
        if not self._edit.isVisible():
            return
        txt = self._edit.text().strip().replace("%", "").replace("×", "").replace("x", "").replace("dB", "").replace("Hz", "").replace("st", "").strip()
        self._edit.hide()
        self.val.show()
        try:
            v = float(txt)
            if "%" in self.fmt and self.slider.hi <= 2.0:
                v /= 100.0
            self.slider.setValue(v, emit=True)
            self._refresh()
        except ValueError:
            pass

    def set_tooltip(self, tip: str) -> None:
        full = f"{tip}\n\nClick readout to type exact value · Shift+drag for fine tuning · Double-click to reset"
        for w in (self.name, self.slider, self.val):
            w.setToolTip(full)

    def set_default_marker(self, v: float | None) -> None:
        self.slider.set_default_marker(v)

    def _on(self, v: float) -> None:
        self._refresh()
        self.changed.emit(self.key, v)

    def _refresh(self) -> None:
        self.val.setText(self.fmt.format(self.slider.value()))

    def value(self) -> float:
        return self.slider.value()

    def set_value(self, v: float, emit: bool = False) -> None:
        self.slider.setValue(v, emit=emit)
        self._refresh()

    def setEnabled(self, on: bool) -> None:  # type: ignore[override]
        super().setEnabled(on)
        self.val.setEnabled(on)


# --------------------------------------------------------------------------- Pro LevelMeter v2
class LevelMeter(QWidget):
    """True-peak stereo/mono bar with labeled dB ticks, clip hold, and optional draggable gate marker."""

    gateDragged = Signal(float)  # dB

    def __init__(self, color_a: str, color_b: str, draggable_marker: bool = False,
                 parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ca, self.cb = color_a, color_b
        self.draggable_marker = draggable_marker
        self.level = -90.0
        self.peak = -90.0
        self.peak_t = 0.0
        self.clipped = False
        self.marker: float | None = None
        self._drag_marker = False
        self.setFixedHeight(16)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)
        if draggable_marker:
            self.setMouseTracking(True)

    def set(self, rms_db: float, peak_db: float, marker_db: float | None = None) -> None:
        if not math.isfinite(rms_db):
            rms_db = -90.0
        if not math.isfinite(peak_db):
            peak_db = -90.0
        if marker_db is not None and not math.isfinite(marker_db):
            marker_db = None
        self.level = rms_db if rms_db > self.level else max(rms_db, self.level - 2.0)
        now = time.monotonic()
        if peak_db >= self.peak or now - self.peak_t > 1.4:
            self.peak, self.peak_t = peak_db, now
        if peak_db > -0.6:
            self.clipped = True
        self.marker = marker_db
        self.update()

    def clear_clip(self) -> None:
        self.clipped = False
        self.update()

    def reset(self) -> None:
        self.level = self.peak = -90.0
        self.clipped = False
        self.marker = None
        self.update()

    @staticmethod
    def _norm(db: float) -> float:
        return max(0.0, min(1.0, (db + 80.0) / 80.0))

    @staticmethod
    def _db_of_norm(t: float) -> float:
        return -80.0 + max(0.0, min(1.0, t)) * 80.0

    def mousePressEvent(self, e: QMouseEvent) -> None:
        if e.button() == Qt.MouseButton.LeftButton:
            if self.clipped and e.position().x() > self.width() - 18:
                self.clear_clip()
                return
            if self.draggable_marker and self.marker is not None:
                mx = self.width() * self._norm(self.marker)
                if abs(e.position().x() - mx) <= 10.0:
                    self._drag_marker = True
                    self.setCursor(Qt.CursorShape.SizeHorCursor)
                    return
        super().mousePressEvent(e)

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        if self._drag_marker:
            db = round(max(-80.0, min(-25.0, self._db_of_norm(e.position().x() / max(1.0, self.width())))))
            self.marker = float(db)
            self.gateDragged.emit(float(db))
            self.update()
            return
        if self.draggable_marker and self.marker is not None:
            mx = self.width() * self._norm(self.marker)
            self.setCursor(Qt.CursorShape.SizeHorCursor if abs(e.position().x() - mx) <= 9.0 else Qt.CursorShape.ArrowCursor)

    def mouseReleaseEvent(self, e: QMouseEvent) -> None:
        if self._drag_marker:
            self._drag_marker = False
            self.setCursor(Qt.CursorShape.ArrowCursor)
            return
        super().mouseReleaseEvent(e)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        r = QRectF(self.rect()).adjusted(0.5, 1.5, -0.5, -1.5)
        bg = QPainterPath()
        bg.addRoundedRect(r, r.height() / 2, r.height() / 2)
        p.fillPath(bg, QColor(pal.track if pal.high_contrast else pal.well))
        w = r.width() * self._norm(self.level)
        if w > 1:
            g = QLinearGradient(r.left(), 0, r.right(), 0)
            g.setColorAt(0.0, QColor(self.ca))
            g.setColorAt(0.76, QColor(self.cb))
            g.setColorAt(0.91, QColor(pal.amber))
            g.setColorAt(1.0, QColor(pal.red))
            p.save()
            p.setClipPath(bg)
            p.fillRect(QRectF(r.left(), r.top(), w, r.height()), QBrush(g))
            p.restore()
        p.setPen(QPen(T.qc(pal.text, 0.22) if pal.is_light else T.qc("#ffffff", 0.16), 1.0))
        for db in (-60, -48, -36, -24, -12, -6):
            x = r.left() + r.width() * self._norm(db)
            p.drawLine(QPointF(x, r.top() + 3), QPointF(x, r.bottom() - 3))
        p.setBrush(Qt.BrushStyle.NoBrush)
        p.setPen(QPen(T.qc(pal.card_border), 1.0))
        p.drawPath(bg)
        if self.marker is not None:
            x = r.left() + r.width() * self._norm(self.marker)
            p.setPen(QPen(QColor(pal.target_line), 2.2))
            p.drawLine(QPointF(x, r.top() - 1), QPointF(x, r.bottom() + 1))
            if self.draggable_marker:
                tri = QPainterPath()
                tri.moveTo(x - 3.6, r.top() - 1.5)
                tri.lineTo(x + 3.6, r.top() - 1.5)
                tri.lineTo(x, r.top() + 3.0)
                tri.closeSubpath()
                p.setPen(Qt.PenStyle.NoPen)
                p.setBrush(QColor(pal.target_line))
                p.drawPath(tri)
        if self.peak > -80:
            px = r.left() + r.width() * self._norm(self.peak)
            p.setPen(QPen(QColor(pal.red if self.peak > -1.0 else ("#ffffff" if not pal.is_light else pal.text)), 2))
            p.drawLine(QPointF(px, r.top() + 2), QPointF(px, r.bottom() - 2))
        if self.clipped:
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(QColor(pal.red))
            p.drawEllipse(QPointF(r.right() - 6, r.center().y()), 4.0, 4.0)


class ThinBar(QWidget):
    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.v = 0.0
        self.setFixedHeight(6)

    def set(self, v: float) -> None:
        self.v = max(0.0, min(1.0, v)) if math.isfinite(v) else 0.0
        self.update()

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        r = QRectF(self.rect())
        bg = QPainterPath()
        bg.addRoundedRect(r, 3, 3)
        p.fillPath(bg, QColor(T.TRACK))
        if self.v > 0:
            f = QPainterPath()
            f.addRoundedRect(QRectF(r.left(), r.top(), max(6.0, r.width() * self.v), r.height()), 3, 3)
            p.fillPath(f, QBrush(T.accent_gradient(r.left(), 0, r.right(), 0)) if self.v < 1 else QColor(T.GREEN))


# --------------------------------------------------------------------------- Multi-stack Interactive Toast
class _ToastItem(QFrame):
    closed = Signal(object)

    def __init__(self, text: str, color: str, ms: int, action_text: str = "", action_cb=None,
                 parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setObjectName("Toast")
        self._role = (
            "neutral" if (not color or color == T.TEXT)
            else ("muted" if color == T.MUTED
                  else ("green" if color == T.GREEN
                        else ("amber" if color == T.AMBER
                              else ("red" if color == T.RED
                                    else ("accent" if color in (T.PINK_HI, T.VIOLET_HI, T.PINK, T.VIOLET) else "custom")))))
        )
        self._custom_color = color
        lay = QHBoxLayout(self)
        lay.setContentsMargins(10, 8, 10, 8)
        lay.setSpacing(10)
        self._stripe = QFrame()
        self._stripe.setFixedWidth(3)
        lay.addWidget(self._stripe)
        self._lbl = QLabel(text)
        self._lbl.setWordWrap(True)
        lay.addWidget(self._lbl, 1)
        if action_text and action_cb is not None:
            ab = QPushButton(action_text)
            ab.setObjectName("AccentChip")
            ab.setCheckable(True)
            ab.setChecked(True)
            ab.setFocusPolicy(Qt.FocusPolicy.NoFocus)
            ab.clicked.connect(lambda: (action_cb(), self.dismiss()))
            lay.addWidget(ab)
        xb = QPushButton("×")
        xb.setFixedSize(22, 22)
        xb.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        xb.setStyleSheet("background: transparent; border: none; font-weight: 700; padding: 0;")
        xb.clicked.connect(self.dismiss)
        lay.addWidget(xb)
        self.apply_theme()
        self.timer = QTimer(self, singleShot=True)
        self.timer.timeout.connect(self.dismiss)
        self.timer.start(max(1200, ms))

    def apply_theme(self) -> None:
        pal = T.PALETTE
        col_map = {
            "neutral": pal.accent_hi,
            "muted": pal.muted,
            "green": pal.green,
            "amber": pal.amber,
            "red": pal.red,
            "accent": pal.accent2_hi,
        }
        stripe_col = col_map.get(self._role, self._custom_color or pal.accent_hi)
        text_col = pal.text if self._role == "neutral" else stripe_col
        self._stripe.setStyleSheet(f"background: {stripe_col}; border-radius: 2px; border: none;")
        self._lbl.setStyleSheet(f"color: {text_col}; background: transparent; border: none;")

    def dismiss(self) -> None:
        self.timer.stop()
        self.closed.emit(self)


class ToastStack(QWidget):
    """Non-clobbering stacked toast container; keeps `show_message(text, color, ms)` 100% compatible."""

    def __init__(self, parent: QWidget) -> None:
        super().__init__(parent)
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        self._lay = QVBoxLayout(self)
        self._lay.setContentsMargins(0, 0, 0, 0)
        self._lay.setSpacing(6)
        self._items: list[_ToastItem] = []
        self.hide()

    def refresh_theme(self) -> None:
        for item in self._items:
            item.apply_theme()

    def show_message(self, text: str, color: str | None = None, ms: int = 3400,
                     action_text: str = "", action_cb=None) -> None:
        col = color or T.TEXT
        while len(self._items) >= 3:
            self._remove_item(self._items[0])
        item = _ToastItem(text, col, ms, action_text, action_cb, self)
        item.closed.connect(self._remove_item)
        self._items.append(item)
        self._lay.addWidget(item)
        self.reposition()
        self.show()
        self.raise_()

    def _remove_item(self, item: _ToastItem) -> None:
        if item in self._items:
            self._items.remove(item)
            self._lay.removeWidget(item)
            item.hide()
            item.deleteLater()
        if not self._items:
            self.hide()
        else:
            self.reposition()

    def reposition(self) -> None:
        par = self.parentWidget()
        if not par or not self._items:
            return
        max_w = min(520, max(240, par.width() - 48))
        self.setFixedWidth(max_w)
        self.adjustSize()
        self.move(max(12, (par.width() - self.width()) // 2), max(12, par.height() - self.height() - 56))


Toast = ToastStack


# --------------------------------------------------------------------------- Floating Mini-HUD Overlay
class MiniHUDWindow(QWidget):
    """Always-on-top frameless translucent pill overlay for gaming & streaming."""

    presetRequested = Signal(str)
    bypassToggled = Signal(bool)
    monitorToggled = Signal(bool)
    muteToggled = Signal(bool)
    modeToggled = Signal()
    personaToggled = Signal()
    openMainRequested = Signal()
    positionChanged = Signal(int, int)
    closed = Signal()

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent, Qt.WindowType.Tool | Qt.WindowType.FramelessWindowHint | Qt.WindowType.WindowStaysOnTopHint)
        self.setAttribute(Qt.WidgetAttribute.WA_TranslucentBackground, True)
        self.setFixedSize(430, 74)
        self._drag_off: QPoint | None = None
        self._live = False
        self._rms_norm = 0.0
        self._build()

    def _build(self) -> None:
        self._outer = QFrame(self)
        self._outer.setObjectName("MiniHUD")
        self._outer.setGeometry(0, 0, 430, 74)
        vbox = QVBoxLayout(self._outer)
        vbox.setContentsMargins(10, 8, 8, 6)
        vbox.setSpacing(5)
        lay = QHBoxLayout()
        lay.setSpacing(5)

        self.dot = QLabel("●")
        self.dot.setFixedWidth(13)
        lay.addWidget(self.dot)

        info = QVBoxLayout()
        info.setSpacing(0)
        self.status_lbl = label("N3K0 Idle", "")
        self.status_lbl.setStyleSheet("font-weight: 700; font-size: 9pt;")
        self.pitch_lbl = label("— Hz", "MonoMuted")
        info.addWidget(self.status_lbl)
        info.addWidget(self.pitch_lbl)
        lay.addLayout(info, 1)

        self.p_btns: dict[str, QPushButton] = {}
        for idx, pname in enumerate(("Light", "Medium", "Strong"), 1):
            b = QPushButton(str(idx))
            b.setFixedSize(25, 28)
            b.setObjectName("HudAccent")
            b.setCheckable(True)
            b.setFocusPolicy(Qt.FocusPolicy.NoFocus)
            b.setToolTip(f"Preset {pname}")
            b.clicked.connect(lambda _c, n=pname: self.presetRequested.emit(n))
            lay.addWidget(b)
            self.p_btns[pname] = b

        self.mute_btn = QPushButton("Mute")
        self.mute_btn.setFixedSize(40, 28)
        self.mute_btn.setObjectName("HudMute")
        self.mute_btn.setCheckable(True)
        self.mute_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.mute_btn.setToolTip("Toggle Mic Mute")
        self.mute_btn.clicked.connect(self.muteToggled.emit)
        lay.addWidget(self.mute_btn)

        self.byp_btn = QPushButton("A/B")
        self.byp_btn.setFixedSize(36, 28)
        self.byp_btn.setObjectName("HudChip")
        self.byp_btn.setCheckable(True)
        self.byp_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.byp_btn.setToolTip("Toggle A/B Bypass")
        self.byp_btn.clicked.connect(self.bypassToggled.emit)
        lay.addWidget(self.byp_btn)

        self.mon_btn = QPushButton("Mon")
        self.mon_btn.setFixedSize(38, 28)
        self.mon_btn.setObjectName("HudAccent")
        self.mon_btn.setCheckable(True)
        self.mon_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.mon_btn.setToolTip("Toggle Hear Myself")
        self.mon_btn.clicked.connect(self.monitorToggled.emit)
        lay.addWidget(self.mon_btn)

        self.exp_btn = QPushButton("⤢")
        self.exp_btn.setFixedSize(26, 28)
        self.exp_btn.setObjectName("HudBtn")
        self.exp_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.exp_btn.setToolTip("Show full N3K0 Studio window")
        self.exp_btn.clicked.connect(self.openMainRequested.emit)
        lay.addWidget(self.exp_btn)

        self.close_btn = QPushButton("×")
        self.close_btn.setFixedSize(24, 28)
        self.close_btn.setObjectName("HudBtn")
        self.close_btn.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.close_btn.setToolTip("Hide Mini-HUD")
        self.close_btn.clicked.connect(self.close)
        lay.addWidget(self.close_btn)

        vbox.addLayout(lay)
        self.level_bar = ThinBar()
        self.level_bar.setFixedHeight(4)
        vbox.addWidget(self.level_bar)

    def sync_state(self, live: bool, mode_str: str, preset: str, bypass: bool, mon: bool,
                   f0_out: float, lat_ms: float, muted: bool = False, out_db: float = -90.0) -> None:
        self._live = live
        col = T.RED if muted else (T.AMBER if bypass else (T.GREEN if live else T.MUTED))
        self.dot.setStyleSheet(f"color: {col}; font-size: 11.5pt;")
        if not live:
            self.status_lbl.setText("Stopped")
        elif muted:
            self.status_lbl.setText("Muted")
        elif bypass:
            self.status_lbl.setText(f"Bypassed · {lat_ms:.0f} ms")
        else:
            self.status_lbl.setText(f"{mode_str} · {lat_ms:.0f} ms")
        self.pitch_lbl.setText(f"{f0_out:.0f} Hz" if (live and f0_out > 0) else "— Hz")
        norm = max(0.0, min(1.0, (out_db + 66.0) / 66.0)) if (live and not muted and math.isfinite(out_db)) else 0.0
        self.level_bar.set(norm)
        for n, b in self.p_btns.items():
            b.blockSignals(True)
            b.setChecked(n == preset)
            b.blockSignals(False)
        self.mute_btn.blockSignals(True)
        self.mute_btn.setChecked(muted)
        self.mute_btn.blockSignals(False)
        self.byp_btn.blockSignals(True)
        self.byp_btn.setChecked(bypass)
        self.byp_btn.blockSignals(False)
        self.mon_btn.blockSignals(True)
        self.mon_btn.setChecked(mon)
        self.mon_btn.blockSignals(False)

    def set_clickthrough(self, on: bool) -> None:
        was_vis = self.isVisible()
        self.setWindowFlag(Qt.WindowType.WindowTransparentForInput, bool(on))
        if was_vis:
            self.show()

    def mousePressEvent(self, e: QMouseEvent) -> None:
        if e.button() == Qt.MouseButton.LeftButton:
            wh = self.windowHandle()
            if wh is not None and wh.startSystemMove():
                return
            self._drag_off = e.globalPosition().toPoint() - self.frameGeometry().topLeft()

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        if self._drag_off is not None:
            self.move(e.globalPosition().toPoint() - self._drag_off)

    def mouseReleaseEvent(self, _e) -> None:
        if self._drag_off is not None:
            self._drag_off = None
            pt = self.pos()
            self.positionChanged.emit(pt.x(), pt.y())

    def moveEvent(self, e) -> None:
        super().moveEvent(e)
        if self.isVisible() and self._drag_off is None:
            pt = self.pos()
            self.positionChanged.emit(pt.x(), pt.y())

    def closeEvent(self, e) -> None:
        self.closed.emit()
        super().closeEvent(e)


class AutoRefreshComboBox(QComboBox):
    """QComboBox that emits popupOpened right before opening so hotplugged audio devices appear."""

    popupOpened = Signal()

    def showPopup(self) -> None:
        self.popupOpened.emit()
        super().showPopup()


class Backdrop(QWidget):
    """Window background: deep gradient with two soft ambient theme glows."""

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        pal = T.PALETTE
        r = QRectF(self.rect())
        g = QLinearGradient(r.topLeft(), r.bottomRight())
        g.setColorAt(0, QColor(pal.bg_top))
        g.setColorAt(1, QColor(pal.bg_bottom))
        p.fillRect(r, g)
        if not pal.high_contrast:
            a1 = 0.08 if pal.is_light else 0.14
            a2 = 0.06 if pal.is_light else 0.09
            for cx, cy, rad, col, a in ((0.12, 0.0, 0.50, pal.accent, a1), (0.94, 1.0, 0.55, pal.accent2, a2)):
                rg = QRadialGradient(QPointF(r.width() * cx, r.height() * cy), r.width() * rad)
                rg.setColorAt(0, T.qc(col, a))
                rg.setColorAt(1, T.qc(col, 0.0))
                p.fillRect(r, rg)
