"""Colours, typography, active ThemePalette bridge, and global Qt stylesheet (v3.0)."""
from __future__ import annotations

import re

from PySide6.QtGui import QColor, QFont, QFontDatabase, QLinearGradient

from .design_tokens import THEMES, ThemePalette, resolve_palette

ACTIVE_MODE = 0
ACTIVE_THEME_NAME = "auto"
CUSTOM_ACCENT_FEM = "#8b5cf6"
CUSTOM_ACCENT_MASC = "#2563eb"
REDUCED_MOTION = False
PALETTE: ThemePalette = THEMES["midnight"]

# Backward-compatible module-level tokens synced from PALETTE
BG_TOP = PALETTE.bg_top
BG_BOTTOM = PALETTE.bg_bottom
RAIL_BG = PALETTE.rail_bg
TOPBAR_BG = PALETTE.topbar_bg
CARD = PALETTE.card_bg
CARD_BORDER = PALETTE.card_border
CARD_SPECULAR = PALETTE.card_specular
SURFACE = PALETTE.surface
SURFACE_HI = PALETTE.surface_hi
WELL = PALETTE.well
TRACK = PALETTE.track
POPUP = PALETTE.popup
PRESSED = PALETTE.pressed
TEXT = PALETTE.text
MUTED = PALETTE.muted
FAINT = PALETTE.faint
VIOLET = PALETTE.accent
VIOLET_HI = PALETTE.accent_hi
PINK = PALETTE.accent2
PINK_HI = PALETTE.accent2_hi
CYAN = PALETTE.input_col
INPUT_HI = PALETTE.input_hi
ACCENT_TEXT = PALETTE.accent_text
GREEN = PALETTE.green
AMBER = PALETTE.amber
RED = PALETTE.red
IS_LIGHT = PALETTE.is_light
HIGH_CONTRAST = PALETTE.high_contrast

FONT_FAMILY = "Noto Sans"
MONO_FAMILY = "DejaVu Sans Mono"


def _sync_globals(p: ThemePalette) -> None:
    global PALETTE, BG_TOP, BG_BOTTOM, RAIL_BG, TOPBAR_BG, CARD, CARD_BORDER, CARD_SPECULAR
    global SURFACE, SURFACE_HI, WELL, TRACK, POPUP, PRESSED, TEXT, MUTED, FAINT
    global VIOLET, VIOLET_HI, PINK, PINK_HI, CYAN, INPUT_HI, ACCENT_TEXT, GREEN, AMBER, RED
    global IS_LIGHT, HIGH_CONTRAST
    PALETTE = p
    BG_TOP, BG_BOTTOM = p.bg_top, p.bg_bottom
    RAIL_BG, TOPBAR_BG = p.rail_bg, p.topbar_bg
    CARD, CARD_BORDER, CARD_SPECULAR = p.card_bg, p.card_border, p.card_specular
    SURFACE, SURFACE_HI, WELL, TRACK = p.surface, p.surface_hi, p.well, p.track
    POPUP, PRESSED = p.popup, p.pressed
    TEXT, MUTED, FAINT = p.text, p.muted, p.faint
    VIOLET, VIOLET_HI = p.accent, p.accent_hi
    PINK, PINK_HI = p.accent2, p.accent2_hi
    CYAN, INPUT_HI = p.input_col, p.input_hi
    ACCENT_TEXT = p.accent_text
    GREEN, AMBER, RED = p.green, p.amber, p.red
    IS_LIGHT, HIGH_CONTRAST = p.is_light, p.high_contrast


def set_theme(theme_name: str | None = None, voice_mode: int | None = None,
              custom_fem: str | None = None, custom_masc: str | None = None) -> ThemePalette:
    global ACTIVE_MODE, ACTIVE_THEME_NAME, CUSTOM_ACCENT_FEM, CUSTOM_ACCENT_MASC
    if voice_mode is not None:
        ACTIVE_MODE = 1 if int(voice_mode) == 1 else 0
    if theme_name is not None:
        ACTIVE_THEME_NAME = theme_name
    if custom_fem is not None:
        CUSTOM_ACCENT_FEM = custom_fem
    if custom_masc is not None:
        CUSTOM_ACCENT_MASC = custom_masc
    p = resolve_palette(ACTIVE_THEME_NAME, ACTIVE_MODE, CUSTOM_ACCENT_FEM, CUSTOM_ACCENT_MASC)
    _sync_globals(p)
    return p


def set_mode(voice_mode: int) -> None:
    set_theme(voice_mode=voice_mode)


_RGBA_RE = re.compile(r"^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)(?:\s*,\s*([0-9.]+))?\s*\)$", re.IGNORECASE)


def qc(hex_or_rgba: str, alpha: float | None = None) -> QColor:
    s = (hex_or_rgba or "").strip()
    m = _RGBA_RE.match(s)
    if m:
        r, g, b = int(m.group(1)), int(m.group(2)), int(m.group(3))
        a = float(m.group(4)) if m.group(4) is not None else 1.0
        c = QColor(max(0, min(255, r)), max(0, min(255, g)), max(0, min(255, b)))
        c.setAlphaF(max(0.0, min(1.0, alpha if alpha is not None else a)))
        return c
    c = QColor(s)
    if alpha is not None:
        c.setAlphaF(max(0.0, min(1.0, alpha)))
    return c


def accent_gradient(x1: float, y1: float, x2: float, y2: float) -> QLinearGradient:
    g = QLinearGradient(x1, y1, x2, y2)
    g.setColorAt(0.0, QColor(VIOLET))
    g.setColorAt(1.0, QColor(PINK))
    return g


def pick_font_family() -> str:
    families = set(QFontDatabase.families())
    for fam in ("Inter", "Inter Variable", "Segoe UI", "Noto Sans", "Cantarell", "DejaVu Sans"):
        if fam in families:
            return fam
    return QFont().defaultFamily()


def pick_mono_family() -> str:
    families = set(QFontDatabase.families())
    for fam in ("JetBrains Mono", "Cascadia Mono", "Fira Code", "Noto Sans Mono", "DejaVu Sans Mono", "Consolas"):
        if fam in families:
            return fam
    return QFontDatabase.systemFont(QFontDatabase.SystemFont.FixedFont).family()


def font(size: float, weight: QFont.Weight = QFont.Weight.Normal) -> QFont:
    f = QFont(FONT_FAMILY)
    f.setPointSizeF(size)
    f.setWeight(weight)
    return f


def mono_font(size: float, weight: QFont.Weight = QFont.Weight.Medium) -> QFont:
    f = QFont(MONO_FAMILY)
    f.setPointSizeF(size)
    f.setWeight(weight)
    f.setStyleHint(QFont.StyleHint.Monospace)
    return f


def stylesheet(chevron: str = "") -> str:
    p = PALETTE
    scroll_hdl = "rgba(15,23,42,0.22)" if p.is_light else "rgba(255,255,255,0.16)"
    chip_chk_bg = "rgba(180,83,9,0.14)" if p.is_light else "rgba(245,158,11,0.22)"
    chip_chk_fg = "#92400e" if p.is_light else "#fde68a"
    chip_chk_bd = "rgba(180,83,9,0.55)" if p.is_light else "rgba(245,158,11,0.75)"
    focus_bd = f"2px solid {p.accent_hi}" if p.high_contrast else f"1px solid {p.accent_hi}"
    card_bd_w = "2px" if p.high_contrast else "1px"
    return f"""
* {{ font-family: "{FONT_FAMILY}"; color: {p.text}; }}
QMainWindow, #Root {{ background: transparent; }}
QDialog, QMessageBox, QInputDialog {{ background: {p.bg_top}; color: {p.text}; }}
QToolTip {{
    background: {p.popup}; color: {p.text}; border: 1px solid {p.card_border};
    padding: 6px 10px; border-radius: 8px; font-size: 9.5pt;
}}
#TopBar {{
    background: {p.topbar_bg};
    border-bottom: 1px solid {p.card_border};
}}
#NavRail {{
    background: {p.rail_bg};
    border-right: 1px solid {p.card_border};
}}
#BottomStrip {{
    background: {p.topbar_bg};
    border-top: 1px solid {p.card_border};
}}
#Card {{
    background: {p.card_bg};
    border: {card_bd_w} solid {p.card_border};
    border-radius: 16px;
}}
#MiniHUD {{
    background: {p.popup};
    border: {card_bd_w} solid {p.card_border};
    border-radius: 16px;
}}
#SubCard {{
    background: {p.surface};
    border: 1px solid {p.card_border};
    border-radius: 11px;
}}
#NoticeBanner {{
    background: {"rgba(180,83,9,0.10)" if p.is_light else "rgba(245,158,11,0.13)"};
    border: 1px solid {"rgba(180,83,9,0.38)" if p.is_light else "rgba(245,158,11,0.42)"};
    border-radius: 12px;
}}
#CardTitle {{ font-size: 11pt; font-weight: 700; }}
#CardSubtitle, #Muted {{ color: {p.muted}; font-size: 9.2pt; }}
#Faint {{ color: {p.faint}; font-size: 8.8pt; }}
#Value {{
    color: {p.accent_hi}; font-weight: 700; font-size: 9.8pt;
    font-family: "{MONO_FAMILY}";
}}
#Value:disabled {{ color: {p.faint}; }}
#Mono {{ font-family: "{MONO_FAMILY}"; }}
#MonoMuted {{ font-family: "{MONO_FAMILY}"; color: {p.muted}; font-size: 9pt; }}
#BigValue {{ font-size: 16.5pt; font-weight: 700; font-family: "{MONO_FAMILY}"; }}
#AppTitle {{ font-size: 13.5pt; font-weight: 800; }}
#AppSubtitle {{ color: {p.muted}; font-size: 9pt; }}
#StatusTitle {{ font-size: 14pt; font-weight: 800; }}
#MicName {{ color: {p.accent2_hi}; font-weight: 700; font-size: 10pt; }}
#Badge {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 9px;
    padding: 2px 8px; font-size: 8.5pt; font-weight: 600; color: {p.muted};
}}
#LiveBadge {{
    background: rgba(34,197,94,0.16); border: 1px solid rgba(34,197,94,0.45);
    border-radius: 9px; padding: 2px 8px; font-size: 8.5pt; font-weight: 700; color: {p.green};
}}
#Toast {{
    background: {p.popup}; border: 1px solid {p.card_border}; border-radius: 14px;
    padding: 10px 14px; font-size: 9.8pt;
}}

QPushButton {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 10px;
    padding: 6px 13px; font-size: 9.6pt;
}}
QPushButton:hover {{ background: {p.surface_hi}; }}
QPushButton:pressed {{ background: {p.pressed}; }}
QPushButton:focus {{ border: {focus_bd}; }}
QPushButton:disabled {{ color: {p.faint}; }}
QPushButton::menu-indicator {{ image: none; width: 0px; }}
QPushButton#Primary {{
    border: none; font-weight: 700; color: {p.on_accent};
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {p.accent}, stop:1 {p.accent2});
}}
QPushButton#Primary:hover {{
    color: {p.on_accent};
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {p.accent_hi}, stop:1 {p.accent2_hi});
}}
QPushButton#Primary:disabled {{
    background: {p.surface}; color: {p.faint}; border: 1px solid {p.card_border};
}}
QPushButton#IconBtn {{
    padding: 0px 4px; border-radius: 8px; font-size: 9.4pt; font-weight: 600;
}}
QPushButton#HudBtn {{
    padding: 0px 4px; border-radius: 9px; font-size: 8.6pt; font-weight: 600;
}}
QPushButton#HudChip {{
    padding: 0px 4px; border-radius: 9px; font-size: 8.6pt; font-weight: 600;
}}
QPushButton#HudChip:checked {{
    background: {chip_chk_bg}; border: 1px solid {chip_chk_bd}; color: {chip_chk_fg};
}}
QPushButton#HudAccent {{
    padding: 0px 4px; border-radius: 9px; font-size: 8.6pt; font-weight: 600;
}}
QPushButton#HudAccent:checked {{
    border: 1px solid {p.accent_hi}; color: {p.on_accent}; font-weight: 700;
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {p.accent}, stop:1 {p.accent2});
}}
QPushButton#Danger {{
    background: rgba(239,68,68,0.16); border: 1px solid rgba(239,68,68,0.45);
    color: {"#b91c1c" if p.is_light else "#fecaca"};
}}
QPushButton#Danger:hover {{ background: rgba(239,68,68,0.26); border: 1px solid rgba(239,68,68,0.70); }}
QPushButton#Chip {{ border-radius: 11px; padding: 5px 10px; font-size: 9.2pt; font-weight: 600; }}
QPushButton#Chip:checked {{
    background: {chip_chk_bg}; border: 1px solid {chip_chk_bd}; color: {chip_chk_fg};
}}
QPushButton#MuteChip {{ border-radius: 11px; padding: 5px 10px; font-size: 9.2pt; font-weight: 600; }}
QPushButton#MuteChip:checked {{
    background: rgba(239,68,68,0.22); border: 1px solid rgba(239,68,68,0.75);
    color: {"#991b1b" if p.is_light else "#fecaca"};
}}
QPushButton#AccentChip {{ border-radius: 11px; padding: 5px 10px; font-size: 9.2pt; font-weight: 600; }}
QPushButton#AccentChip:checked {{
    border: 1px solid {p.accent_hi}; color: {p.on_accent}; font-weight: 700;
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {p.accent}, stop:1 {p.accent2});
}}
QPushButton#NavBtn, QToolButton#NavBtn {{
    background: transparent; border: 1px solid transparent; border-radius: 11px;
    padding: 6px 4px; font-size: 8.6pt; font-weight: 600; color: {p.muted};
    text-align: center;
}}
QPushButton#NavBtn:hover, QToolButton#NavBtn:hover {{ background: {p.surface}; color: {p.text}; }}
QPushButton#NavBtn:checked, QToolButton#NavBtn:checked {{
    background: {p.surface_hi}; border: 1px solid {p.accent_hi}; color: {p.text};
}}
QPushButton#Link {{ background: transparent; border: none; color: {p.accent_hi}; padding: 2px 6px; font-weight: 600; }}
QPushButton#Link:hover {{ color: {p.accent2_hi}; }}

QLineEdit {{
    background: {p.well}; border: 1px solid {p.card_border}; border-radius: 8px;
    padding: 5px 9px; font-size: 9.5pt; color: {p.text};
}}
QLineEdit:focus {{ border: {focus_bd}; }}

QComboBox {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 10px;
    padding: 5px 11px; min-height: 22px; font-size: 9.6pt;
}}
QComboBox:hover {{ background: {p.surface_hi}; }}
QComboBox::drop-down {{ border: none; width: 24px; }}
QComboBox::down-arrow {{ image: url("{chevron}"); width: 14px; height: 14px; margin-right: 8px; }}
QComboBox QAbstractItemView {{
    background: {p.popup}; border: 1px solid {p.card_border}; border-radius: 8px; padding: 4px;
    selection-background-color: {p.accent}; selection-color: {p.on_accent}; outline: none;
}}
QSpinBox {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 9px;
    padding: 4px 8px; font-size: 9.6pt;
}}
QSpinBox::up-button, QSpinBox::down-button {{ background: {p.surface_hi}; border: none; width: 18px; }}
QSpinBox::up-button:hover, QSpinBox::down-button:hover {{ background: {p.pressed}; }}
QProgressBar {{ background: {p.well}; border: none; border-radius: 4px; }}
QProgressBar::chunk {{
    border-radius: 4px;
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {p.accent}, stop:1 {p.accent2});
}}
QPlainTextEdit {{
    background: {p.well}; border: 1px solid {p.card_border}; border-radius: 10px;
    font-family: "{MONO_FAMILY}"; font-size: 9pt; padding: 8px; color: {p.text};
}}
QTabWidget::pane {{ border: none; top: -1px; }}
QTabBar {{ qproperty-drawBase: 0; }}
QTabBar::tab {{
    background: transparent; color: {p.muted}; padding: 6px 11px; margin-right: 2px;
    border-radius: 9px; font-size: 9.4pt; font-weight: 600;
}}
QTabBar::tab:selected {{ background: {p.surface_hi}; color: {p.text}; }}
QTabBar::tab:hover:!selected {{ color: {p.text}; }}
QScrollArea {{ background: transparent; border: none; }}
QScrollArea > QWidget {{ background: transparent; }}
QScrollArea > QWidget > QWidget {{ background: transparent; }}
QScrollBar:vertical {{ background: transparent; width: 8px; margin: 2px; }}
QScrollBar::handle:vertical {{ background: {scroll_hdl}; border-radius: 4px; min-height: 28px; }}
QScrollBar:horizontal {{ background: transparent; height: 8px; margin: 2px; }}
QScrollBar::handle:horizontal {{ background: {scroll_hdl}; border-radius: 4px; min-width: 28px; }}
QScrollBar::add-line, QScrollBar::sub-line {{ height: 0; width: 0; }}
QScrollBar::add-page, QScrollBar::sub-page {{ background: transparent; }}
QMenu {{ background: {p.popup}; border: 1px solid {p.card_border}; padding: 6px; border-radius: 10px; }}
QMenu::item {{ padding: 6px 16px; border-radius: 6px; }}
QMenu::item:selected {{ background: {p.accent}; color: {p.on_accent}; }}
"""
