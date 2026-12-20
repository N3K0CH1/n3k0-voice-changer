"""Custom-painted widgets (antialiased QPainter) for the N3K0 Voice Changer UI."""
from __future__ import annotations

import math
import time
from collections import deque

from PySide6.QtCore import QEasingCurve, QPointF, QRectF, QSize, Qt, QTimer, QVariantAnimation, Signal
from PySide6.QtGui import (QBrush, QColor, QFont, QLinearGradient, QMouseEvent, QPainter, QPainterPath, QPen,
                           QRadialGradient)
from PySide6.QtWidgets import (QAbstractButton, QComboBox, QFrame, QGraphicsOpacityEffect, QHBoxLayout, QLabel,
                               QSizePolicy, QVBoxLayout, QWidget)

from . import theme as T


def _aa(p: QPainter) -> None:
    p.setRenderHint(QPainter.RenderHint.Antialiasing, True)
    p.setRenderHint(QPainter.RenderHint.TextAntialiasing, True)


# --------------------------------------------------------------------------- layout helpers
class Card(QFrame):
    """Rounded translucent card with optional title row."""

    def __init__(self, title: str = "", subtitle: str = "", parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setObjectName("Card")
        self.outer = QVBoxLayout(self)
        self.outer.setContentsMargins(18, 14, 18, 16)
        self.outer.setSpacing(10)
        self.header = QHBoxLayout()
        self.header.setSpacing(8)
        if title:
            t = QLabel(title)
            t.setObjectName("CardTitle")
            self.header.addWidget(t)
        if subtitle:
            s = QLabel(subtitle)
            s.setObjectName("CardSubtitle")
            self.header.addWidget(s)
        self.header.addStretch(1)
        if title or subtitle:
            self.outer.addLayout(self.header)
        self.body = QVBoxLayout()
        self.body.setSpacing(8)
        self.outer.addLayout(self.body)


def label(text: str, name: str = "", wrap: bool = False) -> QLabel:
    l = QLabel(text)
    if name:
        l.setObjectName(name)
    l.setWordWrap(wrap)
    return l


# --------------------------------------------------------------------------- logo
class Logo(QWidget):
    def __init__(self, size: int = 44, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setFixedSize(size, size)

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        r = QRectF(self.rect()).adjusted(1, 1, -1, -1)
        path = QPainterPath()
        path.addRoundedRect(r, r.width() * 0.28, r.width() * 0.28)
        p.fillPath(path, QBrush(T.accent_gradient(r.left(), r.top(), r.right(), r.bottom())))
        # stylised waveform
        pen = QPen(QColor(255, 255, 255, 235), r.width() * 0.075, Qt.PenStyle.SolidLine,
                   Qt.PenCapStyle.RoundCap)
        p.setPen(pen)
        heights = [0.22, 0.42, 0.62, 0.38, 0.55, 0.28]
        n = len(heights)
        for i, h in enumerate(heights):
            x = r.left() + r.width() * (0.2 + 0.6 * i / (n - 1))
            cy = r.center().y()
            p.drawLine(QPointF(x, cy - r.height() * h / 2), QPointF(x, cy + r.height() * h / 2))


# --------------------------------------------------------------------------- power button
class PowerButton(QAbstractButton):
    """Big round start/stop button with animated ring (off / starting / live / error)."""

    def __init__(self, diameter: int = 96, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setFixedSize(diameter + 24, diameter + 24)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.d = diameter
        self.state = "stopped"
        self.phase = 0.0
        self.level = 0.0
        self.hover = False
        self.timer = QTimer(self)
        self.timer.timeout.connect(self._tick)

    def _sync_timer(self) -> None:
        need = self.isVisible() and self.state in ("live", "starting")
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

    def _tick(self) -> None:
        self.phase = (self.phase + 0.033) % 1000.0
        if self.isVisible() and self.state in ("live", "starting"):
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
        c = QPointF(self.width() / 2, self.height() / 2)
        rad = self.d / 2
        live = self.state == "live"
        if live:  # breathing glow reacting to the voice level
            glow = 0.35 + 0.25 * math.sin(self.phase * 3.0) * 0.5 + 0.6 * self.level
            g = QRadialGradient(c, rad + 14)
            g.setColorAt(0.70, T.qc(T.PINK, 0.0))
            g.setColorAt(0.80, T.qc(T.PINK, 0.30 * glow))
            g.setColorAt(1.00, T.qc(T.VIOLET, 0.0))
            p.setBrush(g)
            p.setPen(Qt.PenStyle.NoPen)
            p.drawEllipse(c, rad + 14, rad + 14)
        # body
        body = QRadialGradient(QPointF(c.x(), c.y() - rad * 0.4), rad * 1.4)
        body.setColorAt(0, QColor(T.SURFACE_HI if self.hover else T.SURFACE))
        body.setColorAt(1, QColor(T.WELL))
        p.setBrush(body)
        p.setPen(QPen(T.qc("#ffffff", 0.06), 1))
        p.drawEllipse(c, rad, rad)
        # ring
        ring = QRectF(c.x() - rad + 5, c.y() - rad + 5, 2 * rad - 10, 2 * rad - 10)
        if live:
            pen = QPen(QBrush(T.accent_gradient(ring.left(), ring.top(), ring.right(), ring.bottom())), 5)
            pen.setCapStyle(Qt.PenCapStyle.RoundCap)
            p.setPen(pen)
            p.drawEllipse(ring)
        elif self.state == "starting":
            pen = QPen(QColor(T.AMBER), 5)
            pen.setCapStyle(Qt.PenCapStyle.RoundCap)
            p.setPen(pen)
            p.drawArc(ring, int(-self.phase * 360 * 16 * 1.5) % (360 * 16), 100 * 16)
        else:
            p.setPen(QPen(QColor(T.RED if self.state == "error" else T.TRACK), 4))
            p.drawEllipse(ring)
        # power glyph
        icon_col = QColor("#ffffff") if live else QColor(T.TEXT if self.hover else T.MUTED)
        pen = QPen(icon_col, max(3.0, self.d * 0.05), Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap)
        p.setPen(pen)
        p.setBrush(Qt.BrushStyle.NoBrush)
        ir = rad * 0.36
        p.drawArc(QRectF(c.x() - ir, c.y() - ir, 2 * ir, 2 * ir), 120 * 16, 300 * 16)
        p.drawLine(QPointF(c.x(), c.y() - ir * 1.25), QPointF(c.x(), c.y() - ir * 0.15))


# --------------------------------------------------------------------------- preset card
class PresetCard(QAbstractButton):
    def __init__(self, title: str, desc: str, intensity: int, shortcut: str, parent: QWidget | None = None):
        super().__init__(parent)
        self.setCheckable(True)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.title, self.desc, self.intensity, self.shortcut = title, desc, intensity, shortcut
        self.modified = False
        self.hover = False
        self.setMinimumSize(118, 96)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)

    def sizeHint(self) -> QSize:
        return QSize(140, 100)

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
        r = QRectF(self.rect()).adjusted(1.5, 1.5, -1.5, -1.5)
        path = QPainterPath()
        path.addRoundedRect(r, 14, 14)
        sel = self.isChecked()
        if sel:
            g = QLinearGradient(r.topLeft(), r.bottomRight())
            g.setColorAt(0, T.qc(T.VIOLET, 0.34))
            g.setColorAt(1, T.qc(T.PINK, 0.26))
            p.fillPath(path, g)
            pen = QPen(QBrush(T.accent_gradient(r.left(), r.top(), r.right(), r.bottom())), 2)
            p.setPen(pen)
        else:
            p.fillPath(path, QColor(T.SURFACE_HI if self.hover else T.SURFACE))
            p.setPen(QPen(T.qc("#ffffff", 0.08), 1))
        p.drawPath(path)
        # intensity dots
        for i in range(3):
            col = QColor(T.PINK_HI) if i < self.intensity else T.qc("#ffffff", 0.15)
            if not sel and i < self.intensity:
                col = QColor(T.VIOLET_HI)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(col)
            p.drawEllipse(QPointF(r.left() + 16 + i * 12, r.top() + 18), 4, 4)
        p.setPen(T.qc(T.MUTED, 0.8))
        p.setFont(T.font(8.5))
        p.drawText(QRectF(r.right() - 40, r.top() + 9, 30, 18), Qt.AlignmentFlag.AlignRight, self.shortcut)
        p.setPen(QColor("#ffffff") if sel else QColor(T.TEXT))
        p.setFont(T.font(12.5, QFont.Weight.Bold))
        p.drawText(QRectF(r.left() + 12, r.top() + 30, r.width() - 20, 26), Qt.AlignmentFlag.AlignLeft, self.title)
        p.setPen(QColor(T.ACCENT_TEXT) if sel else QColor(T.MUTED))
        p.setFont(T.font(8.8))
        p.drawText(QRectF(r.left() + 12, r.top() + 56, r.width() - 20, r.height() - 60),
                   Qt.AlignmentFlag.AlignLeft | Qt.TextFlag.TextWordWrap, self.desc)
        if sel and self.modified:
            p.setPen(QColor(T.AMBER))
            p.setFont(T.font(8, QFont.Weight.Bold))
            w = max(0.0, (r.right() - 24) - (r.left() + 48))
            if w > 24:
                p.drawText(QRectF(r.left() + 48, r.top() + 10, w, 18), Qt.AlignmentFlag.AlignLeft, "edited")


# --------------------------------------------------------------------------- segmented control
class Segmented(QWidget):
    changed = Signal(int)

    def __init__(self, options: list[tuple[int, str, str]], parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.options = options
        self.index = 0
        self.hover = -1
        self.pill = 0.0
        self.anim = QVariantAnimation(self, duration=220, easingCurve=QEasingCurve.Type.OutCubic)
        self.anim.valueChanged.connect(self._anim)
        self.setMouseTracking(True)
        self.setFixedHeight(38)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.TabFocus)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)

    def set_labels(self, labels: list[str]) -> None:
        if len(labels) == len(self.options):
            self.options = [(v, lbl, tip) for (v, _old, tip), lbl in zip(self.options, labels)]
            self.update()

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
        if animate:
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
        if e.button() != Qt.MouseButton.LeftButton:
            return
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
        r = QRectF(self.rect()).adjusted(0.5, 0.5, -0.5, -0.5)
        bg = QPainterPath()
        bg.addRoundedRect(r, 12, 12)
        p.fillPath(bg, QColor(T.WELL))
        p.setPen(QPen(T.qc(T.VIOLET_HI, 0.65) if self.hasFocus() else T.qc("#ffffff", 0.07), 1))
        p.drawPath(bg)
        n = len(self.options)
        w = r.width() / n
        pr = QRectF(r.left() + self.pill * w + 3, r.top() + 3, w - 6, r.height() - 6)
        pill = QPainterPath()
        pill.addRoundedRect(pr, 9, 9)
        p.fillPath(pill, QBrush(T.accent_gradient(pr.left(), 0, pr.right(), 0)))
        for i, (_v, text, _t) in enumerate(self.options):
            cell = QRectF(r.left() + i * w, r.top(), w, r.height())
            active = i == self.index
            p.setPen(QColor("#ffffff") if active else QColor(T.TEXT if i == self.hover else T.MUTED))
            p.setFont(T.font(9.8, QFont.Weight.DemiBold if active else QFont.Weight.Medium))
            p.drawText(cell, Qt.AlignmentFlag.AlignCenter, text)


# --------------------------------------------------------------------------- toggle switch
class Toggle(QAbstractButton):
    def __init__(self, checked: bool = False, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.setCheckable(True)
        self.setChecked(checked)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.NoFocus)
        self.setFixedSize(42, 24)
        self._pos = 1.0 if checked else 0.0
        self.anim = QVariantAnimation(self, duration=160, easingCurve=QEasingCurve.Type.OutCubic)
        self.anim.valueChanged.connect(self._on_anim)
        self.toggled.connect(self._animate)

    def _on_anim(self, v) -> None:
        self._pos = float(v)
        self.update()

    def _animate(self, on: bool) -> None:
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
        r = QRectF(self.rect()).adjusted(1, 1, -1, -1)
        track = QPainterPath()
        track.addRoundedRect(r, r.height() / 2, r.height() / 2)
        off = QColor(T.TRACK)
        if self._pos > 0:
            g = T.accent_gradient(r.left(), 0, r.right(), 0)
            p.fillPath(track, off)
            p.setOpacity(self._pos if self.isEnabled() else self._pos * 0.4)
            p.fillPath(track, QBrush(g))
            p.setOpacity(1.0)
        else:
            p.fillPath(track, off)
        d = r.height() - 6
        x = r.left() + 3 + self._pos * (r.width() - d - 6)
        p.setPen(Qt.PenStyle.NoPen)
        p.setBrush(QColor("#ffffff") if self.isEnabled() else QColor("#8a8fa3"))
        p.drawEllipse(QRectF(x, r.top() + 3, d, d))


class ToggleRow(QWidget):
    """Toggle + title + description."""

    def __init__(self, title: str, desc: str, checked: bool, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        lay = QHBoxLayout(self)
        lay.setContentsMargins(0, 2, 0, 2)
        lay.setSpacing(12)
        self.toggle = Toggle(checked)
        lay.addWidget(self.toggle, 0, Qt.AlignmentFlag.AlignTop)
        col = QVBoxLayout()
        col.setSpacing(1)
        self.title = label(title)
        self.title.setStyleSheet("font-weight: 600;")
        col.addWidget(self.title)
        if desc:
            d = label(desc, "Muted", wrap=True)
            col.addWidget(d)
        lay.addLayout(col, 1)
        self.title.mousePressEvent = lambda _e: self.toggle.toggle() if self.toggle.isEnabled() else None  # type: ignore[assignment]


# --------------------------------------------------------------------------- slider
class Slider(QWidget):
    valueChanged = Signal(float)
    resetRequested = Signal()

    def __init__(self, lo: float, hi: float, step: float, value: float, origin: float | None = None,
                 parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.lo, self.hi, self.step = lo, hi, step
        self.origin = origin if origin is not None else lo
        self._v = value
        self.hover = False
        self.drag = False
        self.setFixedHeight(26)
        self.setMinimumWidth(120)
        self.setCursor(Qt.CursorShape.PointingHandCursor)
        self.setFocusPolicy(Qt.FocusPolicy.StrongFocus)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)

    def value(self) -> float:
        return self._v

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
            self.setValue(self._v_of(e.position().x()), emit=True)

    def mouseMoveEvent(self, e: QMouseEvent) -> None:
        if self.drag:
            self.setValue(self._v_of(e.position().x()), emit=True)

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
        cy = self.height() / 2
        x0, x1 = self._x_of(self.lo), self._x_of(self.hi)
        track = QPainterPath()
        track.addRoundedRect(QRectF(x0, cy - 3, x1 - x0, 6), 3, 3)
        p.fillPath(track, QColor(T.TRACK))
        xv = self._x_of(self._v)
        xo = self._x_of(min(max(self.origin, self.lo), self.hi))
        a, b = sorted((xo, xv))
        if b - a > 0.5:
            fill = QPainterPath()
            fill.addRoundedRect(QRectF(a, cy - 3, b - a, 6), 3, 3)
            if self.isEnabled():
                p.fillPath(fill, QBrush(T.accent_gradient(x0, 0, x1, 0)))
            else:
                p.fillPath(fill, QColor("#4a4f66"))
        if self.origin > self.lo:  # tick at the neutral point for bipolar controls
            p.setPen(QPen(T.qc("#ffffff", 0.25), 1))
            p.drawLine(QPointF(xo, cy - 6), QPointF(xo, cy + 6))
        rad = 8.5 if (self.hover or self.drag or self.hasFocus()) else 7.5
        if self.isEnabled() and (self.hover or self.drag or self.hasFocus()):
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(T.qc(T.PINK, 0.24 if self.hasFocus() else 0.22))
            p.drawEllipse(QPointF(xv, cy), rad + 5, rad + 5)
        p.setPen(QPen(T.qc("#000000", 0.25), 1))
        p.setBrush(QColor("#ffffff") if self.isEnabled() else QColor("#7d8297"))
        p.drawEllipse(QPointF(xv, cy), rad, rad)


class ParamRow(QWidget):
    """Label + slider + formatted value; double-click resets."""

    changed = Signal(str, float)
    reset = Signal(str)

    def __init__(self, key: str, title: str, lo: float, hi: float, step: float, fmt: str, value: float,
                 tip: str = "", origin: float | None = None, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.key, self.fmt = key, fmt
        lay = QHBoxLayout(self)
        lay.setContentsMargins(0, 0, 0, 0)
        lay.setSpacing(10)
        self.name = label(title)
        self.name.setMinimumWidth(150)
        self.slider = Slider(lo, hi, step, value, origin)
        self.val = label("", "Value")
        self.val.setMinimumWidth(70)
        self.val.setAlignment(Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter)
        lay.addWidget(self.name)
        lay.addWidget(self.slider, 1)
        lay.addWidget(self.val)
        if tip:
            self.set_tooltip(tip)
        self.slider.valueChanged.connect(self._on)
        self.slider.resetRequested.connect(lambda: self.reset.emit(self.key))
        self.name.mouseDoubleClickEvent = lambda _e: self.reset.emit(self.key)  # type: ignore[assignment]
        self._refresh()

    def set_tooltip(self, tip: str) -> None:
        full = f"{tip}\n\nDouble-click to reset · click then scroll to fine-tune"
        for w in (self.name, self.slider, self.val):
            w.setToolTip(full)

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
        self.val.setStyleSheet("" if on else f"color: {T.FAINT};")


# --------------------------------------------------------------------------- level meter
class LevelMeter(QWidget):
    def __init__(self, color_a: str, color_b: str, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.ca, self.cb = color_a, color_b
        self.level = -90.0
        self.peak = -90.0
        self.peak_t = 0.0
        self.marker: float | None = None
        self.setFixedHeight(14)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)

    def set(self, rms_db: float, peak_db: float, marker_db: float | None = None) -> None:
        if not math.isfinite(rms_db):
            rms_db = -90.0
        if not math.isfinite(peak_db):
            peak_db = -90.0
        if marker_db is not None and not math.isfinite(marker_db):
            marker_db = None
        self.level = rms_db if rms_db > self.level else max(rms_db, self.level - 2.0)
        now = time.monotonic()
        if peak_db >= self.peak or now - self.peak_t > 1.2:
            self.peak, self.peak_t = peak_db, now
        self.marker = marker_db
        self.update()

    def reset(self) -> None:
        self.level = self.peak = -90.0
        self.marker = None
        self.update()

    @staticmethod
    def _norm(db: float) -> float:
        return max(0.0, min(1.0, (db + 66.0) / 66.0))

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        r = QRectF(self.rect()).adjusted(0.5, 0.5, -0.5, -0.5)
        bg = QPainterPath()
        bg.addRoundedRect(r, r.height() / 2, r.height() / 2)
        p.fillPath(bg, QColor(T.WELL))
        w = r.width() * self._norm(self.level)
        if w > 1:
            g = QLinearGradient(r.left(), 0, r.right(), 0)
            g.setColorAt(0.0, QColor(self.ca))
            g.setColorAt(0.78, QColor(self.cb))
            g.setColorAt(0.92, QColor(T.AMBER))
            g.setColorAt(1.0, QColor(T.RED))
            p.save()
            p.setClipPath(bg)
            p.fillRect(QRectF(r.left(), r.top(), w, r.height()), QBrush(g))
            p.restore()
        p.setPen(QPen(T.qc("#000000", 0.35), 1))
        for db in (-48, -36, -24, -12, -6):
            x = r.left() + r.width() * self._norm(db)
            p.drawLine(QPointF(x, r.top() + 3), QPointF(x, r.bottom() - 3))
        if self.marker is not None:
            x = r.left() + r.width() * self._norm(self.marker)
            p.setPen(QPen(QColor("#fde68a"), 2))
            p.drawLine(QPointF(x, r.top() - 1), QPointF(x, r.bottom() + 1))
        px = r.left() + r.width() * self._norm(self.peak)
        if self.peak > -80:
            p.setPen(QPen(QColor(T.RED if self.peak > -1.0 else "#ffffff"), 2))
            p.drawLine(QPointF(px, r.top() + 2), QPointF(px, r.bottom() - 2))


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


# --------------------------------------------------------------------------- pitch graph
class PitchGraph(QWidget):
    """Scrolling chart of input vs output pitch with typical male / female ranges."""

    SPAN = 10.0
    LO, HI = 65.0, 360.0

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.points: deque[tuple[float, float, float]] = deque()
        self.target: float | None = None
        self.live = False
        self.setMinimumHeight(220)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Expanding)
        self.timer = QTimer(self)
        self.timer.timeout.connect(self._tick)

    def _sync_timer(self) -> None:
        need = self.isVisible() and (self.live or bool(self.points))
        if need and not self.timer.isActive():
            self.timer.start(40)
        elif not need and self.timer.isActive():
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
            while self.points and now - self.points[0][0] > self.SPAN + 1:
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
        while self.points and now - self.points[0][0] > self.SPAN + 1:
            self.points.popleft()
        self._sync_timer()

    def clear(self) -> None:
        self.points.clear()
        self._sync_timer()
        self.update()

    def _y(self, f: float, r: QRectF) -> float:
        f = max(self.LO, min(self.HI, f)) if math.isfinite(f) else self.LO
        t = (math.log(f) - math.log(self.LO)) / (math.log(self.HI) - math.log(self.LO))
        return r.bottom() - t * r.height()

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        full = QRectF(self.rect())
        r = full.adjusted(46, 8, -10, -22)
        clip = QPainterPath()
        clip.addRoundedRect(full.adjusted(0.5, 0.5, -0.5, -0.5), 12, 12)
        p.fillPath(clip, QColor(T.WELL))
        # ranges (always semantic colors: blue/teal male, pink female)
        for lo, hi, col, text in ((85, 155, "#38bdf8", "typical male"), (165, 255, "#ec4899", "typical female")):
            y1, y2 = self._y(hi, r), self._y(lo, r)
            band = QLinearGradient(r.left(), 0, r.right(), 0)
            band.setColorAt(0, T.qc(col, 0.02))
            band.setColorAt(1, T.qc(col, 0.13))
            p.fillRect(QRectF(r.left(), y1, r.width(), y2 - y1), band)
            p.setPen(T.qc(col, 0.75))
            p.setFont(T.font(8.3, QFont.Weight.DemiBold))
            p.drawText(QRectF(r.right() - 140, y1 + 2, 134, 16), Qt.AlignmentFlag.AlignRight, text)
        # grid
        p.setFont(T.font(8))
        for f in (80, 100, 130, 160, 200, 250, 320):
            y = self._y(f, r)
            p.setPen(QPen(T.qc("#ffffff", 0.05), 1))
            p.drawLine(QPointF(r.left(), y), QPointF(r.right(), y))
            p.setPen(T.qc(T.MUTED, 0.85))
            p.drawText(QRectF(0, y - 8, 40, 16), Qt.AlignmentFlag.AlignRight | Qt.AlignmentFlag.AlignVCenter,
                       f"{f}")
        p.setPen(T.qc(T.MUTED, 0.7))
        p.drawText(QRectF(r.left(), r.bottom() + 4, 120, 16), Qt.AlignmentFlag.AlignLeft, f"−{int(self.SPAN)} s")
        p.drawText(QRectF(r.right() - 60, r.bottom() + 4, 60, 16), Qt.AlignmentFlag.AlignRight, "now")
        p.drawText(QRectF(4, r.top() - 6, 40, 14), Qt.AlignmentFlag.AlignRight, "Hz")
        if self.target:
            y = self._y(self.target, r)
            pen = QPen(T.qc("#fde68a", 0.55), 1.2, Qt.PenStyle.DashLine)
            p.setPen(pen)
            p.drawLine(QPointF(r.left(), y), QPointF(r.right(), y))
        now = time.monotonic()

        def x_of(t: float) -> float:
            return r.right() - (now - t) / self.SPAN * r.width()

        p.save()
        p.setClipRect(r)
        for idx, col, width in ((1, T.CYAN, 2.0), (2, T.PINK_HI, 2.6)):
            path = QPainterPath()
            started = False
            last_t = None
            for t, *f in self.points:
                v = f[idx - 1]
                if v <= 0 or (last_t is not None and t - last_t > 0.25):
                    started = False
                if v <= 0:
                    last_t = t
                    continue
                pt = QPointF(x_of(t), self._y(v, r))
                if started:
                    path.lineTo(pt)
                else:
                    path.moveTo(pt)
                    started = True
                last_t = t
            if idx == 2:
                glow = QPen(T.qc(T.PINK, 0.22), width + 5, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap,
                            Qt.PenJoinStyle.RoundJoin)
                p.setPen(glow)
                p.drawPath(path)
            p.setPen(QPen(QColor(col), width, Qt.PenStyle.SolidLine, Qt.PenCapStyle.RoundCap,
                          Qt.PenJoinStyle.RoundJoin))
            p.drawPath(path)
        p.restore()
        if not self.points or all(f_in <= 0 for _t, f_in, _o in self.points):
            p.setPen(T.qc(T.MUTED, 0.9))
            p.setFont(T.font(10))
            msg = "Speak to see your pitch here" if self.live else "Start the voice changer to see your pitch"
            p.drawText(r, Qt.AlignmentFlag.AlignCenter, msg)


# --------------------------------------------------------------------------- toast
class Toast(QLabel):
    def __init__(self, parent: QWidget) -> None:
        super().__init__(parent)
        self.setObjectName("Toast")
        self.setAlignment(Qt.AlignmentFlag.AlignCenter)
        self.setAttribute(Qt.WidgetAttribute.WA_TransparentForMouseEvents, True)
        self.effect = QGraphicsOpacityEffect(self)
        self.setGraphicsEffect(self.effect)
        self.effect.setOpacity(0.0)
        self.anim = QVariantAnimation(self, duration=250)
        self.anim.valueChanged.connect(lambda v: self.effect.setOpacity(float(v)))
        self.anim.finished.connect(self._on_anim_finished)
        self.hide_timer = QTimer(self, singleShot=True)
        self.hide_timer.timeout.connect(self._fade_out)
        self.hide()

    def _on_anim_finished(self) -> None:
        if self.effect.opacity() <= 0.01:
            self.hide()

    def reposition(self) -> None:
        par = self.parentWidget()
        if not par:
            return
        max_w = max(200, par.width() - 48)
        self.setMaximumWidth(max_w)
        self.setWordWrap(True)
        self.adjustSize()
        w = min(max_w, self.width())
        h = self.heightForWidth(w) if self.hasHeightForWidth() else self.sizeHint().height()
        self.resize(w, max(self.height(), h))
        self.move(max(12, (par.width() - self.width()) // 2), max(12, par.height() - self.height() - 26))

    def show_message(self, text: str, color: str = T.TEXT, ms: int = 3200) -> None:
        self.setText(text)
        self.setStyleSheet(f"color: {color};")
        self.reposition()
        self.show()
        self.raise_()
        self.anim.stop()
        self.anim.setStartValue(self.effect.opacity())
        self.anim.setEndValue(1.0)
        self.anim.start()
        self.hide_timer.start(ms)

    def _fade_out(self) -> None:
        self.anim.stop()
        self.anim.setStartValue(self.effect.opacity())
        self.anim.setEndValue(0.0)
        self.anim.start()


class ResonanceBar(QWidget):
    """Live vocal-tract resonance zone bar (male / androgynous / female) with live marker."""

    LO, HI = 1100.0, 1600.0

    def __init__(self, parent: QWidget | None = None) -> None:
        super().__init__(parent)
        self.timbre = 0.0
        self.f1 = 0.0
        self.f2 = 0.0
        self.setFixedHeight(34)
        self.setSizePolicy(QSizePolicy.Policy.Expanding, QSizePolicy.Policy.Fixed)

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
        full = QRectF(self.rect())
        bar = QRectF(full.left() + 8, full.top() + 4, max(1.0, full.width() - 16), 10)
        clip = QPainterPath()
        clip.addRoundedRect(bar, 5, 5)
        p.fillPath(clip, QColor(T.WELL))
        p.save()
        p.setClipPath(clip)
        for lo, hi, col in ((1100, 1295, "#38bdf8"), (1295, 1370, "#a78bfa"), (1370, 1600, "#ec4899")):
            x1, x2 = self._x(lo, bar), self._x(hi, bar)
            p.fillRect(QRectF(x1, bar.top(), x2 - x1, bar.height()), T.qc(col, 0.28))
        p.restore()
        p.setPen(QPen(T.qc("#ffffff", 0.08), 1))
        p.drawPath(clip)
        if self.timbre > 0:
            mx = self._x(self.timbre, bar)
            p.setPen(Qt.PenStyle.NoPen)
            p.setBrush(T.qc(T.PINK_HI, 0.35))
            p.drawEllipse(QPointF(mx, bar.center().y()), 7.5, 7.5)
            p.setBrush(QColor("#ffffff"))
            p.drawEllipse(QPointF(mx, bar.center().y()), 4.5, 4.5)
        p.setFont(T.font(8.0))
        p.setPen(T.qc(T.MUTED, 0.85))
        y_txt = bar.bottom() + 2
        p.drawText(QRectF(bar.left(), y_txt, 90, 16), Qt.AlignmentFlag.AlignLeft, "male zone")
        p.drawText(QRectF(bar.right() - 95, y_txt, 95, 16), Qt.AlignmentFlag.AlignRight, "female zone")
        if self.f1 > 0 and self.f2 > 0 and bar.width() >= 270:
            p.setPen(T.qc(T.ACCENT_TEXT, 0.9))
            p.drawText(QRectF(bar.left() + 80, y_txt, bar.width() - 160, 16),
                       Qt.AlignmentFlag.AlignCenter, f"F1 {self.f1:.0f} · F2 {self.f2:.0f} Hz")


class AutoRefreshComboBox(QComboBox):
    """QComboBox that emits popupOpened right before opening so hotplugged audio devices appear."""

    popupOpened = Signal()

    def showPopup(self) -> None:
        self.popupOpened.emit()
        super().showPopup()


class Backdrop(QWidget):
    """Window background: deep gradient with two soft colour glows."""

    def paintEvent(self, _e) -> None:
        p = QPainter(self)
        _aa(p)
        r = QRectF(self.rect())
        g = QLinearGradient(r.topLeft(), r.bottomRight())
        g.setColorAt(0, QColor(T.BG_TOP))
        g.setColorAt(1, QColor(T.BG_BOTTOM))
        p.fillRect(r, g)
        for cx, cy, rad, col, a in ((0.1, 0.0, 0.55, T.VIOLET, 0.16), (0.95, 1.0, 0.6, T.PINK, 0.10)):
            rg = QRadialGradient(QPointF(r.width() * cx, r.height() * cy), r.width() * rad)
            rg.setColorAt(0, T.qc(col, a))
            rg.setColorAt(1, T.qc(col, 0.0))
            p.fillRect(r, rg)
