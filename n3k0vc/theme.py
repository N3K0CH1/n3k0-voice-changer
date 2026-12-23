"""Colours, typography, active ThemePalette bridge, and global Qt stylesheet (v3.1)."""
from __future__ import annotations

import hashlib
import os
import re
import tempfile
from pathlib import Path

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
    for fam in ("Inter", "Inter Variable", "Segoe UI", "Noto Sans", "Cantarell", "Ubuntu", "Liberation Sans", "DejaVu Sans"):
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


_SVG_ICON_DIR: Path | None = None


def _qss_svg_icons(color_hex: str) -> tuple[str, str, str]:
    """Generate theme-tinted SVG chevrons for QComboBox and QSpinBox arrows (crisp on every theme)."""
    global _SVG_ICON_DIR
    safe_col = re.sub(r"[^0-9a-fA-F]", "", color_hex.lstrip("#"))[:6] or "e2e8f0"
    if _SVG_ICON_DIR is None:
        if hasattr(os, "getuid"):
            tag = str(os.getuid())
        else:
            user = os.environ.get("USERNAME") or os.environ.get("USER") or "user"
            tag = hashlib.sha256(user.encode("utf-8", errors="ignore")).hexdigest()[:12]
        _SVG_ICON_DIR = Path(tempfile.gettempdir()) / f"n3k0vc-ui-icons-{tag}"
    try:
        _SVG_ICON_DIR.mkdir(parents=True, exist_ok=True)
        specs = {
            "chev_down": f'<svg xmlns="http://www.w3.org/2000/svg" width="12" height="12" viewBox="0 0 12 12">'
                         f'<path d="M2.5 4.25L6 7.75L9.5 4.25" fill="none" stroke="#{safe_col}" '
                         f'stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"/></svg>',
            "spin_up":   f'<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10">'
                         f'<path d="M2.2 6.6L5 3.4L7.8 6.6" fill="none" stroke="#{safe_col}" '
                         f'stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>',
            "spin_down": f'<svg xmlns="http://www.w3.org/2000/svg" width="10" height="10" viewBox="0 0 10 10">'
                         f'<path d="M2.2 3.4L5 6.6L7.8 3.4" fill="none" stroke="#{safe_col}" '
                         f'stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"/></svg>',
        }
        paths: list[str] = []
        for name, svg in specs.items():
            fp = _SVG_ICON_DIR / f"{name}_{safe_col}.svg"
            if not fp.exists():
                fp.write_text(svg, encoding="utf-8")
            paths.append(fp.as_posix())
        return paths[0], paths[1], paths[2]
    except OSError:
        return "", "", ""


def stylesheet(chevron: str = "") -> str:
    p = PALETTE
    scroll_hdl = "rgba(15,23,42,0.22)" if p.is_light else "rgba(255,255,255,0.16)"
    scroll_hdl_hi = "rgba(15,23,42,0.38)" if p.is_light else "rgba(255,255,255,0.32)"
    chip_chk_bg = "rgba(146,64,14,0.12)" if p.is_light else "rgba(245,158,11,0.22)"
    chip_chk_fg = "#92400e" if p.is_light else "#fde68a"
    chip_chk_bd = "rgba(146,64,14,0.55)" if p.is_light else "rgba(245,158,11,0.75)"
    focus_bd = f"2px solid {p.accent_hi}" if p.high_contrast else f"1px solid {p.accent_hi}"
    card_bd_w = "2px" if p.high_contrast else "1px"
    acc_hov = p.accent_hover or p.accent
    acc2_hov = p.accent2_hover or p.accent2
    icon_col = p.text if p.high_contrast else (p.muted if not p.is_light else "#334155")
    chev_svg, spin_up_svg, spin_dn_svg = _qss_svg_icons(icon_col)
    chev_url = chev_svg or chevron
    spin_up_rule = f'QSpinBox::up-arrow {{ image: url("{spin_up_svg}"); width: 10px; height: 10px; }}' if spin_up_svg else ""
    spin_dn_rule = f'QSpinBox::down-arrow {{ image: url("{spin_dn_svg}"); width: 10px; height: 10px; }}' if spin_dn_svg else ""
    return f"""
* {{ font-family: "{FONT_FAMILY}", "Segoe UI", "Inter", "Noto Sans", "Ubuntu", "Liberation Sans", sans-serif; color: {p.text}; }}
QMainWindow, #Root {{ background: transparent; }}
QDialog, QMessageBox, QInputDialog {{ background: {p.bg_top}; color: {p.text}; }}
QLabel:disabled {{ color: {p.faint}; }}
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
#Divider {{
    background: {p.card_border};
    border: none;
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
#DropZone {{
    background: {p.well};
    border: 1.5px dashed {p.card_border};
    border-radius: 12px;
}}
#NoticeBanner {{
    background: {"rgba(146,64,14,0.09)" if p.is_light else "rgba(245,158,11,0.13)"};
    border: 1px solid {"rgba(146,64,14,0.38)" if p.is_light else "rgba(245,158,11,0.42)"};
    border-radius: 12px;
}}
#CardTitle {{ font-size: 10.8pt; font-weight: 700; }}
#CardSubtitle, #Muted {{ color: {p.muted}; font-size: 8.9pt; }}
#Faint {{ color: {p.faint}; font-size: 8.6pt; }}
#Value {{
    color: {p.accent_hi}; font-weight: 700; font-size: 9.6pt;
    font-family: "{MONO_FAMILY}";
    padding: 1px 5px; border-radius: 5px;
}}
#Value:hover {{ background: {p.surface_hi}; }}
#Value:disabled {{ color: {p.faint}; background: transparent; }}
#Mono {{ font-family: "{MONO_FAMILY}"; }}
#MonoMuted {{ font-family: "{MONO_FAMILY}"; color: {p.muted}; font-size: 8.8pt; }}
#BigValue {{ font-size: 16pt; font-weight: 700; font-family: "{MONO_FAMILY}"; }}
#AppTitle {{ font-size: 13pt; font-weight: 800; }}
#AppSubtitle {{ color: {p.muted}; font-size: 8.8pt; }}
#StatusTitle {{ font-size: 14pt; font-weight: 800; }}
#MicName {{ color: {p.accent2_hi}; font-weight: 700; font-size: 9.8pt; }}
#Badge {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 9px;
    padding: 2px 8px; font-size: 8.4pt; font-weight: 600; color: {p.muted};
}}
#LiveBadge {{
    background: rgba(34,197,94,0.15); border: 1px solid rgba(34,197,94,0.45);
    border-radius: 9px; padding: 2px 8px; font-size: 8.4pt; font-weight: 700; color: {p.green};
}}
#StatusPill {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 8px;
    padding: 2px 8px; font-size: 8.4pt; font-weight: 700; color: {p.muted};
}}
#Toast {{
    background: {p.popup}; border: 1px solid {p.card_border}; border-radius: 13px;
    padding: 9px 13px; font-size: 9.5pt;
}}

QPushButton {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 10px;
    padding: 6px 12px; font-size: 9.4pt;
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
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {acc_hov}, stop:1 {acc2_hov});
}}
QPushButton#Primary:disabled {{
    background: {p.surface}; color: {p.faint}; border: 1px solid {p.card_border};
}}
QPushButton#IconBtn {{
    padding: 0px 4px; border-radius: 8px; font-size: 9.4pt; font-weight: 600;
}}
QPushButton#HudBtn {{
    padding: 0px 4px; border-radius: 9px; font-size: 8.5pt; font-weight: 600;
}}
QPushButton#HudChip {{
    padding: 0px 4px; border-radius: 9px; font-size: 8.5pt; font-weight: 600;
}}
QPushButton#HudChip:checked {{
    background: {chip_chk_bg}; border: 1px solid {chip_chk_bd}; color: {chip_chk_fg};
}}
QPushButton#HudAccent {{
    padding: 0px 4px; border-radius: 9px; font-size: 8.5pt; font-weight: 600;
}}
QPushButton#HudAccent:checked {{
    border: 1px solid {p.accent_hi}; color: {p.on_accent}; font-weight: 700;
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {p.accent}, stop:1 {p.accent2});
}}
QPushButton#HudMute {{
    padding: 0px 4px; border-radius: 9px; font-size: 8.5pt; font-weight: 600;
}}
QPushButton#HudMute:checked {{
    background: rgba(239,68,68,0.22); border: 1px solid rgba(239,68,68,0.75);
    color: {"#991b1b" if p.is_light else "#fecaca"};
}}
QPushButton#Danger {{
    background: rgba(239,68,68,0.16); border: 1px solid rgba(239,68,68,0.45);
    color: {"#b91c1c" if p.is_light else "#fecaca"};
}}
QPushButton#Danger:hover {{ background: rgba(239,68,68,0.26); border: 1px solid rgba(239,68,68,0.70); }}
QPushButton#Chip {{ border-radius: 10px; padding: 5px 9px; font-size: 9pt; font-weight: 600; }}
QPushButton#Chip:checked {{
    background: {chip_chk_bg}; border: 1px solid {chip_chk_bd}; color: {chip_chk_fg};
}}
QPushButton#MuteChip {{ border-radius: 10px; padding: 5px 9px; font-size: 9pt; font-weight: 600; }}
QPushButton#MuteChip:checked {{
    background: rgba(239,68,68,0.22); border: 1px solid rgba(239,68,68,0.75);
    color: {"#991b1b" if p.is_light else "#fecaca"};
}}
QPushButton#AccentChip {{ border-radius: 10px; padding: 5px 9px; font-size: 9pt; font-weight: 600; }}
QPushButton#AccentChip:checked {{
    border: 1px solid {p.accent_hi}; color: {p.on_accent}; font-weight: 700;
    background: qlineargradient(x1:0, y1:0, x2:1, y2:0, stop:0 {p.accent}, stop:1 {p.accent2});
}}
QPushButton#NavBtn, QToolButton#NavBtn {{
    background: transparent; border: 1px solid transparent; border-radius: 11px;
    padding: 6px 4px; font-size: 8.5pt; font-weight: 600; color: {p.muted};
    text-align: center;
}}
QPushButton#NavBtn:hover, QToolButton#NavBtn:hover {{ background: {p.surface}; color: {p.text}; }}
QPushButton#NavBtn:checked, QToolButton#NavBtn:checked {{
    background: {p.surface_hi}; border: 1px solid {p.accent_hi};
    border-left: 3px solid {p.accent2_hi}; color: {p.text};
}}
QPushButton#Link {{ background: transparent; border: none; color: {p.accent_hi}; padding: 2px 6px; font-weight: 600; }}
QPushButton#Link:hover {{ color: {p.accent2_hi}; }}
#TopBar QPushButton#Chip, #TopBar QPushButton#MuteChip, #TopBar QPushButton#AccentChip {{
    padding: 4px 8px;
}}
#TopBar QPushButton#IconBtn {{ padding: 0; }}
#TopBar QPushButton#Link {{ padding: 2px 4px; }}

QLineEdit {{
    background: {p.well}; border: 1px solid {p.card_border}; border-radius: 8px;
    padding: 5px 9px; font-size: 9.4pt; color: {p.text};
}}
QLineEdit:focus {{ border: {focus_bd}; }}

QComboBox {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 10px;
    padding: 5px 10px; min-height: 22px; font-size: 9.4pt;
}}
QComboBox:hover {{ background: {p.surface_hi}; }}
QComboBox:focus {{ border: {focus_bd}; }}
QComboBox::drop-down {{ border: none; width: 24px; }}
QComboBox::down-arrow {{ image: url("{chev_url}"); width: 12px; height: 12px; margin-right: 8px; }}
QComboBox QAbstractItemView {{
    background: {p.popup}; border: 1px solid {p.card_border}; border-radius: 8px; padding: 4px;
    selection-background-color: {p.accent}; selection-color: {p.on_accent}; outline: none;
}}

QSpinBox {{
    background: {p.surface}; border: 1px solid {p.card_border}; border-radius: 9px;
    padding: 4px 22px 4px 9px; font-size: 9.4pt; font-family: "{MONO_FAMILY}";
}}
QSpinBox:focus {{ border: {focus_bd}; }}
QSpinBox::up-button {{
    subcontrol-origin: border; subcontrol-position: top right;
    width: 20px; background: {p.surface_hi}; border: none;
    border-top-right-radius: 8px; border-left: 1px solid {p.card_border};
}}
QSpinBox::down-button {{
    subcontrol-origin: border; subcontrol-position: bottom right;
    width: 20px; background: {p.surface_hi}; border: none;
    border-bottom-right-radius: 8px; border-left: 1px solid {p.card_border};
}}
QSpinBox::up-button:hover, QSpinBox::down-button:hover {{ background: {p.pressed}; }}
{spin_up_rule}
{spin_dn_rule}

QListWidget {{
    background: {p.well}; border: 1px solid {p.card_border}; border-radius: 10px;
    padding: 4px; outline: none; font-size: 9.1pt;
}}
QListWidget::item {{
    padding: 6px 9px; border-radius: 7px; margin: 1px 0px;
}}
QListWidget::item:hover {{ background: {p.surface}; }}
QListWidget::item:selected {{
    background: {p.accent}; color: {p.on_accent}; font-weight: 600;
}}

QProgressBar {{ background: {p.well}; border: 1px solid {p.card_border}; border-radius: 5px; }}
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
    border-radius: 9px; font-size: 9.2pt; font-weight: 600;
}}
QTabBar::tab:selected {{ background: {p.surface_hi}; color: {p.text}; }}
QTabBar::tab:hover:!selected {{ color: {p.text}; }}
QScrollArea {{ background: transparent; border: none; }}
QScrollArea > QWidget {{ background: transparent; }}
QScrollArea > QWidget > QWidget {{ background: transparent; }}
QScrollBar:vertical {{ background: transparent; width: 8px; margin: 2px; }}
QScrollBar::handle:vertical {{ background: {scroll_hdl}; border-radius: 4px; min-height: 28px; }}
QScrollBar::handle:vertical:hover {{ background: {scroll_hdl_hi}; }}
QScrollBar:horizontal {{ background: transparent; height: 8px; margin: 2px; }}
QScrollBar::handle:horizontal {{ background: {scroll_hdl}; border-radius: 4px; min-width: 28px; }}
QScrollBar::handle:horizontal:hover {{ background: {scroll_hdl_hi}; }}
QScrollBar::add-line, QScrollBar::sub-line {{ height: 0; width: 0; }}
QScrollBar::add-page, QScrollBar::sub-page {{ background: transparent; }}
QMenu {{ background: {p.popup}; border: 1px solid {p.card_border}; padding: 6px; border-radius: 10px; }}
QMenu::item {{ padding: 6px 16px; border-radius: 6px; }}
QMenu::item:selected {{ background: {p.accent}; color: {p.on_accent}; }}
"""
