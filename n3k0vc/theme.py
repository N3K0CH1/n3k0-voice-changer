"""Colours, fonts and the global Qt style sheet."""
from __future__ import annotations

from PySide6.QtGui import QColor, QFont, QFontDatabase, QLinearGradient

BG_TOP = "#0c0e16"
BG_BOTTOM = "#150f24"
CARD = "rgba(255,255,255,0.045)"
CARD_BORDER = "rgba(255,255,255,0.08)"
SURFACE = "#1d2030"
SURFACE_HI = "#262a3d"
WELL = "#121420"
TRACK = "#2a2e43"
POPUP = "#1f2233"
PRESSED = "#30354c"
TEXT = "#eef0f7"
MUTED = "#8c93a8"
FAINT = "#5a6078"
VIOLET = "#8b5cf6"
VIOLET_HI = "#a78bfa"
PINK = "#ec4899"
PINK_HI = "#f472b6"
CYAN = "#38bdf8"
INPUT_HI = "#60a5fa"
ACCENT_TEXT = "#e9d5ff"
GREEN = "#22c55e"
AMBER = "#f59e0b"
RED = "#ef4444"
ACTIVE_MODE = 0

PALETTES = {
    0: {  # Feminine: violet -> pink, cyan input
        "BG_TOP": "#0c0e16", "BG_BOTTOM": "#150f24",
        "SURFACE": "#1d2030", "SURFACE_HI": "#262a3d",
        "WELL": "#121420", "TRACK": "#2a2e43", "POPUP": "#1f2233", "PRESSED": "#30354c",
        "VIOLET": "#8b5cf6", "VIOLET_HI": "#a78bfa",
        "PINK": "#ec4899", "PINK_HI": "#f472b6",
        "CYAN": "#38bdf8", "INPUT_HI": "#60a5fa",
        "ACCENT_TEXT": "#e9d5ff",
    },
    1: {  # Masculine: royal steel blue -> cyan/teal, warm amber input
        "BG_TOP": "#0a1017", "BG_BOTTOM": "#0c1d2e",
        "SURFACE": "#16202e", "SURFACE_HI": "#1e2d40",
        "WELL": "#0d1520", "TRACK": "#223144", "POPUP": "#182433", "PRESSED": "#26384f",
        "VIOLET": "#2563eb", "VIOLET_HI": "#60a5fa",
        "PINK": "#06b6d4", "PINK_HI": "#22d3ee",
        "CYAN": "#f59e0b", "INPUT_HI": "#fb923c",
        "ACCENT_TEXT": "#bae6fd",
    },
}


def set_mode(voice_mode: int) -> None:
    global ACTIVE_MODE
    mode = 1 if int(voice_mode) == 1 else 0
    ACTIVE_MODE = mode
    g = globals()
    for k, v in PALETTES[mode].items():
        g[k] = v


def qc(hex_or_rgba: str, alpha: float | None = None) -> QColor:
    c = QColor(hex_or_rgba)
    if alpha is not None:
        c.setAlphaF(alpha)
    return c


def accent_gradient(x1: float, y1: float, x2: float, y2: float) -> QLinearGradient:
    g = QLinearGradient(x1, y1, x2, y2)
    g.setColorAt(0.0, QColor(VIOLET))
    g.setColorAt(1.0, QColor(PINK))
    return g


def pick_font_family() -> str:
    families = set(QFontDatabase.families())
    for fam in ("Inter", "Inter Variable", "Noto Sans", "Cantarell", "DejaVu Sans"):
        if fam in families:
            return fam
    return QFont().defaultFamily()


def font(size: float, weight: QFont.Weight = QFont.Weight.Normal) -> QFont:
    f = QFont(FONT_FAMILY)
    f.setPointSizeF(size)
    f.setWeight(weight)
    return f


FONT_FAMILY = "Noto Sans"


def stylesheet(chevron: str = "") -> str:
    return f"""
* {{ font-family: "{FONT_FAMILY}"; color: {TEXT}; }}
QMainWindow, #Root {{ background: transparent; }}
QToolTip {{
    background: {POPUP}; color: {TEXT}; border: 1px solid {CARD_BORDER};
    padding: 6px 9px; border-radius: 8px; font-size: 9.5pt;
}}
#Card {{
    background: {CARD}; border: 1px solid {CARD_BORDER}; border-radius: 18px;
}}
#SubCard {{
    background: {SURFACE}; border: 1px solid {CARD_BORDER}; border-radius: 10px;
}}
#CardTitle {{ font-size: 11.5pt; font-weight: 700; }}
#CardSubtitle, #Muted {{ color: {MUTED}; font-size: 9.5pt; }}
#Faint {{ color: {FAINT}; font-size: 9pt; }}
#Value {{ color: {VIOLET_HI}; font-weight: 700; font-size: 10pt; }}
#BigValue {{ font-size: 17pt; font-weight: 700; }}
#AppTitle {{ font-size: 17pt; font-weight: 800; }}
#AppSubtitle {{ color: {MUTED}; font-size: 9.5pt; }}
#StatusTitle {{ font-size: 15pt; font-weight: 800; }}
#MicName {{ color: {PINK_HI}; font-weight: 700; font-size: 10.5pt; }}
#Toast {{
    background: {POPUP}; border: 1px solid {CARD_BORDER}; border-radius: 14px;
    padding: 10px 16px; font-size: 10pt;
}}

QPushButton {{
    background: {SURFACE}; border: 1px solid {CARD_BORDER}; border-radius: 11px;
    padding: 7px 14px; font-size: 10pt;
}}
QPushButton:hover {{ background: {SURFACE_HI}; }}
QPushButton:pressed {{ background: {PRESSED}; }}
QPushButton:disabled {{ color: {FAINT}; }}
QPushButton::menu-indicator {{ image: none; width: 0px; }}
QPushButton#Primary {{
    border: none; font-weight: 700;
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {VIOLET}, stop:1 {PINK});
}}
QPushButton#Primary:hover {{
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {VIOLET_HI}, stop:1 {PINK_HI});
}}
QPushButton#Primary:disabled {{
    background: {SURFACE}; color: {FAINT}; border: 1px solid {CARD_BORDER};
}}
QPushButton#Danger {{ background: rgba(239,68,68,0.18); border: 1px solid rgba(239,68,68,0.45); }}
QPushButton#Danger:hover {{ background: rgba(239,68,68,0.28); border: 1px solid rgba(239,68,68,0.65); }}
QPushButton#Chip {{ border-radius: 13px; padding: 5px 12px; font-size: 9.5pt; }}
QPushButton#Chip:checked {{
    background: rgba(245,158,11,0.22); border: 1px solid rgba(245,158,11,0.7); color: #fde68a;
}}
QPushButton#AccentChip {{ border-radius: 13px; padding: 5px 12px; font-size: 9.5pt; }}
QPushButton#AccentChip:checked {{
    border: 1px solid {VIOLET_HI}; color: #ffffff; font-weight: 600;
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {VIOLET}, stop:1 {PINK});
}}
QPushButton#Link {{ background: transparent; border: none; color: {VIOLET_HI}; padding: 2px 4px; }}
QPushButton#Link:hover {{ color: {PINK_HI}; }}

QComboBox {{
    background: {SURFACE}; border: 1px solid {CARD_BORDER}; border-radius: 10px;
    padding: 6px 12px; min-height: 22px; font-size: 10pt;
}}
QComboBox:hover {{ background: {SURFACE_HI}; }}
QComboBox::drop-down {{ border: none; width: 26px; }}
QComboBox::down-arrow {{ image: url("{chevron}"); width: 14px; height: 14px; margin-right: 10px; }}
QComboBox QAbstractItemView {{
    background: {POPUP}; border: 1px solid {CARD_BORDER}; border-radius: 8px; padding: 4px;
    selection-background-color: {VIOLET}; outline: none;
}}
QSpinBox {{
    background: {SURFACE}; border: 1px solid {CARD_BORDER}; border-radius: 9px;
    padding: 4px 8px; font-size: 10pt;
}}
QSpinBox::up-button, QSpinBox::down-button {{
    background: {SURFACE_HI}; border: none; width: 18px;
}}
QSpinBox::up-button:hover, QSpinBox::down-button:hover {{ background: {PRESSED}; }}
QProgressBar {{
    background: {WELL}; border: none; border-radius: 4px;
}}
QProgressBar::chunk {{
    border-radius: 4px;
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {VIOLET}, stop:1 {PINK});
}}

QTabWidget::pane {{ border: none; top: -1px; }}
QTabBar {{ qproperty-drawBase: 0; }}
QTabBar::tab {{
    background: transparent; color: {MUTED}; padding: 7px 11px; margin-right: 2px;
    border-radius: 10px; font-size: 9.5pt; font-weight: 600;
}}
QTabBar::tab:selected {{ background: {SURFACE_HI}; color: {TEXT}; }}
QTabBar::tab:hover:!selected {{ color: {TEXT}; }}
QTabBar QToolButton {{
    background: {SURFACE}; border: 1px solid {CARD_BORDER}; border-radius: 6px; color: {MUTED};
}}
QTabBar QToolButton:hover {{ background: {SURFACE_HI}; color: {TEXT}; }}

QScrollArea {{ background: transparent; border: none; }}
QScrollArea > QWidget {{ background: transparent; }}
QScrollArea > QWidget > QWidget {{ background: transparent; }}
QScrollBar:vertical {{ background: transparent; width: 8px; margin: 2px; }}
QScrollBar::handle:vertical {{ background: rgba(255,255,255,0.14); border-radius: 4px; min-height: 30px; }}
QScrollBar::add-line, QScrollBar::sub-line {{ height: 0; }}
QScrollBar::add-page, QScrollBar::sub-page {{ background: transparent; }}
QMenu {{ background: {SURFACE_HI}; border: 1px solid {CARD_BORDER}; padding: 6px; border-radius: 10px; }}
QMenu::item {{ padding: 6px 18px; border-radius: 6px; }}
QMenu::item:selected {{ background: {VIOLET}; }}
"""
