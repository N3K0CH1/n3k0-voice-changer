"""Semantic Design Token System (v3.0) — 6 Built-in Themes + WCAG AA+ Contrast Engine."""
from __future__ import annotations

import re
from dataclasses import dataclass

from PySide6.QtGui import QColor

_RGBA_RE = re.compile(r"^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)(?:\s*,\s*([0-9.]+))?\s*\)$", re.IGNORECASE)


def _parse_rgb(col: str, under: str = "#000000") -> tuple[float, float, float]:
    s = (col or "").strip()
    m = _RGBA_RE.match(s)
    if m:
        r, g, b = int(m.group(1)) / 255.0, int(m.group(2)) / 255.0, int(m.group(3)) / 255.0
        a = max(0.0, min(1.0, float(m.group(4)) if m.group(4) is not None else 1.0))
        if a < 1.0:
            ur, ug, ub = _parse_rgb(under, "#000000")
            return (a * r + (1.0 - a) * ur, a * g + (1.0 - a) * ug, a * b + (1.0 - a) * ub)
        return (r, g, b)
    c = QColor(s)
    return (c.redF(), c.greenF(), c.blueF())


@dataclass(frozen=True)
class ThemePalette:
    name: str
    label: str
    is_light: bool
    high_contrast: bool
    # Canvas & structural surfaces
    bg_top: str
    bg_bottom: str
    rail_bg: str
    topbar_bg: str
    card_bg: str
    card_border: str
    card_specular: str
    surface: str
    surface_hi: str
    well: str
    track: str
    popup: str
    pressed: str
    # Typography (WCAG AA+ >= 4.5:1 on card/surface!)
    text: str
    muted: str
    faint: str
    # Semantic accents
    accent: str        # primary gradient start (formerly VIOLET)
    accent_hi: str     # hover / value readout (formerly VIOLET_HI)
    accent2: str       # primary gradient end (formerly PINK)
    accent2_hi: str    # bright secondary (formerly PINK_HI)
    accent_text: str   # high-contrast tint over accent
    on_accent: str     # foreground text drawn directly atop accent gradients (#ffffff or #000000)
    input_col: str     # input waveform / mic color (formerly CYAN)
    input_hi: str      # input peak / highlight
    # Status tokens
    green: str
    amber: str
    red: str
    # Chart / band tokens
    chart_grid: str
    male_band: str
    female_band: str
    target_line: str
    # WCAG-verified Primary button hover gradient stops (always >= 4.5:1 / >= 7.0:1 AAA with on_accent)
    accent_hover: str = ""
    accent2_hover: str = ""


def _rel_lum(col: str, under: str = "#000000") -> float:
    r, g, b = _parse_rgb(col, under)
    vals = []
    for ch in (r, g, b):
        vals.append(ch / 12.92 if ch <= 0.03928 else ((ch + 0.055) / 1.055) ** 2.4)
    return 0.2126 * vals[0] + 0.7152 * vals[1] + 0.0722 * vals[2]


def contrast_ratio(fg_col: str, bg_col: str, under: str = "#000000") -> float:
    """Compute WCAG 2.1 contrast ratio between two colors (compositing translucent rgba over `under`)."""
    l1 = _rel_lum(fg_col, under)
    l2 = _rel_lum(bg_col, under)
    hi, lo = (l1, l2) if l1 >= l2 else (l2, l1)
    return (hi + 0.05) / (lo + 0.05)


def _shift_hsl(hex_col: str, dh: float = 0.0, ds: float = 0.0, dl: float = 0.0) -> str:
    c = QColor(hex_col)
    if not c.isValid():
        c = QColor("#8b5cf6")
    h, s, l, _a = c.getHslF()
    if h < 0:
        h = 0.0
    nh = (h + dh) % 1.0
    ns = max(0.0, min(1.0, s + ds))
    nl = max(0.08, min(0.92, l + dl))
    out = QColor.fromHslF(nh, ns, nl)
    return out.name()


def _ensure_contrast(bg_hex: str, fg_hex: str, min_ratio: float = 4.6) -> str:
    """Nudge `bg_hex` lightness away from `fg_hex` until contrast_ratio(fg, bg) >= min_ratio."""
    if contrast_ratio(fg_hex, bg_hex) >= min_ratio:
        return bg_hex
    c = QColor(bg_hex)
    if not c.isValid():
        c = QColor("#7c3aed")
    h, s, l, _a = c.getHslF()
    if h < 0:
        h = 0.0
    step = -0.025 if fg_hex.lower() == "#ffffff" else 0.025
    cur_l = l
    best = bg_hex
    for _ in range(36):
        cur_l = max(0.05, min(0.95, cur_l + step))
        cand = QColor.fromHslF(h, s, cur_l).name()
        best = cand
        if contrast_ratio(fg_hex, cand) >= min_ratio:
            return cand
    return best


# --------------------------------------------------------------------------- 6 Built-in Themes
THEMES: dict[str, ThemePalette] = {
    "midnight": ThemePalette(
        name="midnight", label="Feminine Midnight", is_light=False, high_contrast=False,
        bg_top="#0b0d15", bg_bottom="#150f24",
        rail_bg="#0e101b", topbar_bg="rgba(16, 18, 30, 0.90)",
        card_bg="rgba(255,255,255,0.050)", card_border="rgba(255,255,255,0.098)",
        card_specular="rgba(255,255,255,0.095)",
        surface="#1c2032", surface_hi="#262b42", well="#10131f", track="#2b3048",
        popup="#1e2236", pressed="#313752",
        text="#f1f3fa", muted="#a4acc4", faint="#848da8",
        accent="#7c3aed", accent_hi="#b49bff", accent2="#db2777", accent2_hi="#f472b6",
        accent_hover="#6d28d9", accent2_hover="#be185d",
        accent_text="#f0e4ff", on_accent="#ffffff", input_col="#38bdf8", input_hi="#60a5fa",
        green="#22c55e", amber="#f59e0b", red="#f87171",
        chart_grid="rgba(255,255,255,0.07)", male_band="#38bdf8", female_band="#ec4899", target_line="#fde68a",
    ),
    "abyss": ThemePalette(
        name="abyss", label="Masculine Abyss", is_light=False, high_contrast=False,
        bg_top="#091019", bg_bottom="#0d1e32",
        rail_bg="#0b131e", topbar_bg="rgba(12, 20, 32, 0.92)",
        card_bg="rgba(255,255,255,0.050)", card_border="rgba(255,255,255,0.098)",
        card_specular="rgba(255,255,255,0.095)",
        surface="#152233", surface_hi="#1e3047", well="#0c1522", track="#23364f",
        popup="#172538", pressed="#273c57",
        text="#eef4fc", muted="#9cb0c9", faint="#7e94b0",
        accent="#2563eb", accent_hi="#60a5fa", accent2="#0369a1", accent2_hi="#22d3ee",
        accent_hover="#1d4ed8", accent2_hover="#075985",
        accent_text="#cfe9ff", on_accent="#ffffff", input_col="#f59e0b", input_hi="#fb923c",
        green="#22c55e", amber="#f59e0b", red="#f87171",
        chart_grid="rgba(255,255,255,0.07)", male_band="#38bdf8", female_band="#ec4899", target_line="#fde68a",
    ),
    "daylight": ThemePalette(
        name="daylight", label="Studio Daylight", is_light=True, high_contrast=False,
        bg_top="#f4f6fb", bg_bottom="#ebeef7",
        rail_bg="#e8ecf5", topbar_bg="rgba(255, 255, 255, 0.94)",
        card_bg="#ffffff", card_border="rgba(15, 23, 42, 0.12)",
        card_specular="rgba(255,255,255,0.95)",
        surface="#eef1f8", surface_hi="#e2e7f3", well="#e6ebf5", track="#cbd3e6",
        popup="#ffffff", pressed="#d6ddeb",
        text="#111827", muted="#4b5563", faint="#5c6678",
        accent="#7c3aed", accent_hi="#6d28d9", accent2="#db2777", accent2_hi="#be185d",
        accent_hover="#6d28d9", accent2_hover="#be185d",
        accent_text="#ffffff", on_accent="#ffffff", input_col="#0284c7", input_hi="#0369a1",
        green="#166534", amber="#92400e", red="#dc2626",
        chart_grid="rgba(15,23,42,0.08)", male_band="#0284c7", female_band="#db2777", target_line="#92400e",
    ),
    "oled": ThemePalette(
        name="oled", label="OLED Pure Black", is_light=False, high_contrast=False,
        bg_top="#000000", bg_bottom="#030308",
        rail_bg="#050509", topbar_bg="rgba(6, 6, 10, 0.96)",
        card_bg="#0b0c13", card_border="rgba(255,255,255,0.13)",
        card_specular="rgba(255,255,255,0.09)",
        surface="#12141f", surface_hi="#1b1e2e", well="#06070c", track="#24283c",
        popup="#131522", pressed="#25293e",
        text="#f5f7ff", muted="#a8b0c8", faint="#8892ad",
        accent="#7c3aed", accent_hi="#b49bff", accent2="#db2777", accent2_hi="#f472b6",
        accent_hover="#6d28d9", accent2_hover="#be185d",
        accent_text="#f2e7ff", on_accent="#ffffff", input_col="#38bdf8", input_hi="#60a5fa",
        green="#22c55e", amber="#f59e0b", red="#f87171",
        chart_grid="rgba(255,255,255,0.08)", male_band="#38bdf8", female_band="#ec4899", target_line="#fde68a",
    ),
    "high_contrast": ThemePalette(
        name="high_contrast", label="High-Contrast AAA", is_light=False, high_contrast=True,
        bg_top="#000000", bg_bottom="#000000",
        rail_bg="#000000", topbar_bg="#080808",
        card_bg="#0c0c0c", card_border="#ffffff",
        card_specular="#ffffff",
        surface="#161616", surface_hi="#242424", well="#000000", track="#404040",
        popup="#121212", pressed="#333333",
        text="#ffffff", muted="#e2e8f0", faint="#cbd5e1",
        # Okabe-Ito color-blind-safe AAA (>= 7.0:1 vs #000000 & #0c0c0c!)
        accent="#d682b2", accent_hi="#f0a6d0", accent2="#e69f00", accent2_hi="#ffbe3b",
        accent_hover="#e8a4cb", accent2_hover="#ffbe3b",
        accent_text="#ffffff", on_accent="#000000", input_col="#56b4e9", input_hi="#8cd0f7",
        green="#00d26a", amber="#ffbe3b", red="#ff7a7a",
        chart_grid="rgba(255,255,255,0.22)", male_band="#56b4e9", female_band="#d682b2", target_line="#f0e442",
    ),
}


def build_custom_palette(voice_mode: int, fem_hex: str, masc_hex: str) -> ThemePalette:
    base = THEMES["abyss"] if int(voice_mode) == 1 else THEMES["midnight"]
    primary = masc_hex if int(voice_mode) == 1 else fem_hex
    if not QColor(primary).isValid():
        primary = base.accent
    on_acc = "#000000" if contrast_ratio("#000000", primary) > contrast_ratio("#ffffff", primary) else "#ffffff"
    primary = _ensure_contrast(primary, on_acc, 4.6)
    accent_hi = _ensure_contrast(_shift_hsl(primary, dl=0.18), base.surface_hi, 4.6)
    accent2 = _ensure_contrast(_shift_hsl(primary, dh=0.10, ds=0.05), on_acc, 4.6)
    accent2_hi = _ensure_contrast(_shift_hsl(accent2, dl=0.16), base.surface_hi, 4.6)
    hover_dl = -0.07 if on_acc == "#ffffff" else 0.08
    accent_hover = _ensure_contrast(_shift_hsl(primary, dl=hover_dl), on_acc, 4.6)
    accent2_hover = _ensure_contrast(_shift_hsl(accent2, dl=hover_dl), on_acc, 4.6)
    return ThemePalette(
        name="custom", label="Custom Accent", is_light=False, high_contrast=False,
        bg_top=base.bg_top, bg_bottom=base.bg_bottom, rail_bg=base.rail_bg, topbar_bg=base.topbar_bg,
        card_bg=base.card_bg, card_border=base.card_border, card_specular=base.card_specular,
        surface=base.surface, surface_hi=base.surface_hi, well=base.well, track=base.track,
        popup=base.popup, pressed=base.pressed,
        text=base.text, muted=base.muted, faint=base.faint,
        accent=primary, accent_hi=accent_hi, accent2=accent2, accent2_hi=accent2_hi,
        accent_hover=accent_hover, accent2_hover=accent2_hover,
        accent_text="#ffffff", on_accent=on_acc, input_col=base.input_col, input_hi=base.input_hi,
        green=base.green, amber=base.amber, red=base.red,
        chart_grid=base.chart_grid, male_band=base.male_band, female_band=base.female_band,
        target_line=base.target_line,
    )


def resolve_palette(theme_name: str, voice_mode: int,
                    custom_fem: str = "#8b5cf6", custom_masc: str = "#2563eb") -> ThemePalette:
    mode = 1 if int(voice_mode) == 1 else 0
    if theme_name == "auto":
        return THEMES["abyss"] if mode == 1 else THEMES["midnight"]
    if theme_name == "midnight":
        p = THEMES["midnight"]
        if mode == 1:
            return ThemePalette(
                **{**p.__dict__, "accent": "#2563eb", "accent_hi": "#60a5fa",
                   "accent2": "#0369a1", "accent2_hi": "#22d3ee",
                   "accent_hover": "#1d4ed8", "accent2_hover": "#075985",
                   "accent_text": "#cfe9ff", "input_col": "#f59e0b", "input_hi": "#fb923c"}
            )
        return p
    if theme_name == "abyss":
        p = THEMES["abyss"]
        if mode == 0:
            return ThemePalette(
                **{**p.__dict__, "accent": "#7c3aed", "accent_hi": "#c4b5fd",
                   "accent2": "#db2777", "accent2_hi": "#f472b6",
                   "accent_hover": "#6d28d9", "accent2_hover": "#be185d",
                   "accent_text": "#f0e4ff", "input_col": "#38bdf8", "input_hi": "#60a5fa"}
            )
        return p
    if theme_name == "daylight":
        p = THEMES["daylight"]
        if mode == 1:
            return ThemePalette(
                **{**p.__dict__, "accent": "#1d4ed8", "accent_hi": "#1e40af",
                   "accent2": "#0369a1", "accent2_hi": "#0e7490",
                   "accent_hover": "#1e40af", "accent2_hover": "#075985",
                   "on_accent": "#ffffff", "input_col": "#b45309", "input_hi": "#92400e"}
            )
        return p
    if theme_name == "oled":
        p = THEMES["oled"]
        if mode == 1:
            return ThemePalette(
                **{**p.__dict__, "accent": "#2563eb", "accent_hi": "#60a5fa",
                   "accent2": "#0369a1", "accent2_hi": "#22d3ee",
                   "accent_hover": "#1d4ed8", "accent2_hover": "#075985",
                   "on_accent": "#ffffff", "accent_text": "#cfe9ff",
                   "input_col": "#f59e0b", "input_hi": "#fb923c"}
            )
        return p
    if theme_name == "high_contrast":
        p = THEMES["high_contrast"]
        if mode == 1:
            return ThemePalette(
                **{**p.__dict__, "accent": "#56b4e9", "accent_hi": "#8cd0f7",
                   "accent2": "#e69f00", "accent2_hi": "#ffbe3b",
                   "accent_hover": "#8cd0f7", "accent2_hover": "#ffbe3b",
                   "on_accent": "#000000", "input_col": "#f0e442", "input_hi": "#fff380"}
            )
        return p
    if theme_name == "custom":
        return build_custom_palette(mode, custom_fem, custom_masc)
    return THEMES.get(theme_name, THEMES["abyss"] if mode == 1 else THEMES["midnight"])


THEME_CHOICES: list[tuple[str, str]] = [
    ("auto", "Auto (Midnight Fem / Abyss Masc)"),
    ("midnight", "Feminine Midnight"),
    ("abyss", "Masculine Abyss"),
    ("daylight", "Studio Daylight (Light)"),
    ("oled", "OLED Pure Black"),
    ("high_contrast", "High-Contrast AAA (Color-Blind Safe)"),
    ("custom", "Custom Accent Builder"),
]
