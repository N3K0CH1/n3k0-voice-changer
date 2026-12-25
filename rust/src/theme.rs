//! Semantic Design Token System (v4.0) — 6 Built-in Themes + WCAG AA/AAA Contrast Engine.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    #[allow(clippy::self_named_constructors)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
    pub fn with_alpha_f(self, alpha: f32) -> Self {
        let a = (alpha.clamp(0.0, 1.0) * 255.0).round() as u8;
        Self { r: self.r, g: self.g, b: self.b, a }
    }
    pub fn to_slint(self) -> slint::Color {
        slint::Color::from_argb_u8(self.a, self.r, self.g, self.b)
    }
    pub fn to_skia(self) -> tiny_skia::Color {
        tiny_skia::Color::from_rgba8(self.r, self.g, self.b, self.a)
    }
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

pub fn parse_hex(s: &str) -> Option<Rgba> {
    let h = s.trim().strip_prefix('#')?;
    if !h.is_ascii() {
        return None;
    }
    if h.len() == 6 {
        let r = u8::from_str_radix(&h[0..2], 16).ok()?;
        let g = u8::from_str_radix(&h[2..4], 16).ok()?;
        let b = u8::from_str_radix(&h[4..6], 16).ok()?;
        Some(Rgba::rgb(r, g, b))
    } else if h.len() == 8 {
        let r = u8::from_str_radix(&h[0..2], 16).ok()?;
        let g = u8::from_str_radix(&h[2..4], 16).ok()?;
        let b = u8::from_str_radix(&h[4..6], 16).ok()?;
        let a = u8::from_str_radix(&h[6..8], 16).ok()?;
        Some(Rgba::rgba(r, g, b, a))
    } else {
        None
    }
}

fn composite_rgb(fg: Rgba, under: Rgba) -> (f64, f64, f64) {
    let a = fg.a as f64 / 255.0;
    let r = a * (fg.r as f64 / 255.0) + (1.0 - a) * (under.r as f64 / 255.0);
    let g = a * (fg.g as f64 / 255.0) + (1.0 - a) * (under.g as f64 / 255.0);
    let b = a * (fg.b as f64 / 255.0) + (1.0 - a) * (under.b as f64 / 255.0);
    (r, g, b)
}

fn rel_lum(c: Rgba, under: Rgba) -> f64 {
    let (r, g, b) = composite_rgb(c, under);
    let lin = |ch: f64| if ch <= 0.03928 { ch / 12.92 } else { ((ch + 0.055) / 1.055).powf(2.4) };
    0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b)
}

pub fn contrast_ratio(fg: Rgba, bg: Rgba, under: Rgba) -> f64 {
    let l1 = rel_lum(fg, under);
    let l2 = rel_lum(bg, under);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

fn rgb_to_hsl(c: Rgba) -> (f64, f64, f64) {
    let r = c.r as f64 / 255.0;
    let g = c.g as f64 / 255.0;
    let b = c.b as f64 / 255.0;
    let mx = r.max(g).max(b);
    let mn = r.min(g).min(b);
    let l = 0.5 * (mx + mn);
    let d = mx - mn;
    if d < 1e-9 {
        return (0.0, 0.0, l);
    }
    let s = if l > 0.5 { d / (2.0 - mx - mn) } else { d / (mx + mn) };
    let mut h = if (mx - r).abs() < 1e-9 {
        (g - b) / d + if g < b { 6.0 } else { 0.0 }
    } else if (mx - g).abs() < 1e-9 {
        (b - r) / d + 2.0
    } else {
        (r - g) / d + 4.0
    };
    h /= 6.0;
    (h.rem_euclid(1.0), s.clamp(0.0, 1.0), l.clamp(0.0, 1.0))
}

fn hsl_to_rgb(h: f64, s: f64, l: f64) -> Rgba {
    let hue2rgb = |p: f64, q: f64, mut t: f64| {
        if t < 0.0 { t += 1.0; }
        if t > 1.0 { t -= 1.0; }
        if t < 1.0 / 6.0 { p + (q - p) * 6.0 * t }
        else if t < 0.5 { q }
        else if t < 2.0 / 3.0 { p + (q - p) * (2.0 / 3.0 - t) * 6.0 }
        else { p }
    };
    let (r, g, b) = if s < 1e-9 {
        (l, l, l)
    } else {
        let q = if l < 0.5 { l * (1.0 + s) } else { l + s - l * s };
        let p = 2.0 * l - q;
        (hue2rgb(p, q, h + 1.0 / 3.0), hue2rgb(p, q, h), hue2rgb(p, q, h - 1.0 / 3.0))
    };
    Rgba::rgb(
        (r.clamp(0.0, 1.0) * 255.0).round() as u8,
        (g.clamp(0.0, 1.0) * 255.0).round() as u8,
        (b.clamp(0.0, 1.0) * 255.0).round() as u8,
    )
}

fn shift_hsl(c: Rgba, dh: f64, ds: f64, dl: f64) -> Rgba {
    let (h, s, l) = rgb_to_hsl(c);
    hsl_to_rgb((h + dh).rem_euclid(1.0), (s + ds).clamp(0.0, 1.0), (l + dl).clamp(0.08, 0.92))
}

fn ensure_contrast(bg: Rgba, fg: Rgba, min_ratio: f64) -> Rgba {
    let black = Rgba::rgb(0, 0, 0);
    if contrast_ratio(fg, bg, black) >= min_ratio {
        return bg;
    }
    let (h, s, mut cur_l) = rgb_to_hsl(bg);
    let step = if fg == Rgba::rgb(255, 255, 255) { -0.025 } else { 0.025 };
    let mut best = bg;
    for _ in 0..36 {
        cur_l = (cur_l + step).clamp(0.05, 0.95);
        let cand = hsl_to_rgb(h, s, cur_l);
        best = cand;
        if contrast_ratio(fg, cand, black) >= min_ratio {
            return cand;
        }
    }
    best
}

#[derive(Debug, Clone)]
pub struct ThemePalette {
    pub name: &'static str,
    pub label: &'static str,
    pub is_light: bool,
    pub high_contrast: bool,
    pub bg_top: Rgba,
    pub bg_bottom: Rgba,
    pub rail_bg: Rgba,
    pub topbar_bg: Rgba,
    pub card_bg: Rgba,
    pub card_border: Rgba,
    pub card_specular: Rgba,
    pub surface: Rgba,
    pub surface_hi: Rgba,
    pub well: Rgba,
    pub track: Rgba,
    pub popup: Rgba,
    pub pressed: Rgba,
    pub text: Rgba,
    pub muted: Rgba,
    pub faint: Rgba,
    pub accent: Rgba,
    pub accent_hi: Rgba,
    pub accent2: Rgba,
    pub accent2_hi: Rgba,
    pub accent_hover: Rgba,
    pub accent2_hover: Rgba,
    pub accent_text: Rgba,
    pub on_accent: Rgba,
    pub input_col: Rgba,
    pub input_hi: Rgba,
    pub green: Rgba,
    pub amber: Rgba,
    pub red: Rgba,
    pub chart_grid: Rgba,
    pub male_band: Rgba,
    pub female_band: Rgba,
    pub target_line: Rgba,
}

pub const THEME_CHOICES: &[(&str, &str)] = &[
    ("auto", "Auto (Midnight Fem / Abyss Masc)"),
    ("midnight", "Feminine Midnight"),
    ("abyss", "Masculine Abyss"),
    ("daylight", "Studio Daylight (Light)"),
    ("oled", "OLED Pure Black"),
    ("high_contrast", "High-Contrast AAA (Color-Blind Safe)"),
    ("custom", "Custom Accent Builder"),
];

pub fn palette_midnight() -> ThemePalette {
    ThemePalette {
        name: "midnight", label: "Feminine Midnight", is_light: false, high_contrast: false,
        bg_top: Rgba::rgb(0x0b, 0x0d, 0x15), bg_bottom: Rgba::rgb(0x15, 0x0f, 0x24),
        rail_bg: Rgba::rgb(0x0e, 0x10, 0x1b), topbar_bg: Rgba::rgba(16, 18, 30, 232),
        card_bg: Rgba::rgba(255, 255, 255, 13), card_border: Rgba::rgba(255, 255, 255, 25),
        card_specular: Rgba::rgba(255, 255, 255, 24),
        surface: Rgba::rgb(0x1c, 0x20, 0x32), surface_hi: Rgba::rgb(0x26, 0x2b, 0x42),
        well: Rgba::rgb(0x10, 0x13, 0x1f), track: Rgba::rgb(0x2b, 0x30, 0x48),
        popup: Rgba::rgb(0x1e, 0x22, 0x36), pressed: Rgba::rgb(0x31, 0x37, 0x52),
        text: Rgba::rgb(0xf1, 0xf3, 0xfa), muted: Rgba::rgb(0xa4, 0xac, 0xc4), faint: Rgba::rgb(0x84, 0x8d, 0xa8),
        accent: Rgba::rgb(0x7c, 0x3a, 0xed), accent_hi: Rgba::rgb(0xb4, 0x9b, 0xff),
        accent2: Rgba::rgb(0xdb, 0x27, 0x77), accent2_hi: Rgba::rgb(0xf4, 0x72, 0xb6),
        accent_hover: Rgba::rgb(0x6d, 0x28, 0xd9), accent2_hover: Rgba::rgb(0xbe, 0x18, 0x5d),
        accent_text: Rgba::rgb(0xf0, 0xe4, 0xff), on_accent: Rgba::rgb(0xff, 0xff, 0xff),
        input_col: Rgba::rgb(0x38, 0xbd, 0xf8), input_hi: Rgba::rgb(0x60, 0xa5, 0xfa),
        green: Rgba::rgb(0x22, 0xc5, 0x5e), amber: Rgba::rgb(0xf5, 0x9e, 0x0b), red: Rgba::rgb(0xf8, 0x71, 0x71),
        chart_grid: Rgba::rgba(255, 255, 255, 18),
        male_band: Rgba::rgb(0x38, 0xbd, 0xf8), female_band: Rgba::rgb(0xec, 0x48, 0x99),
        target_line: Rgba::rgb(0xfd, 0xe6, 0x8a),
    }
}

pub fn palette_abyss() -> ThemePalette {
    ThemePalette {
        name: "abyss", label: "Masculine Abyss", is_light: false, high_contrast: false,
        bg_top: Rgba::rgb(0x09, 0x10, 0x19), bg_bottom: Rgba::rgb(0x0d, 0x1e, 0x32),
        rail_bg: Rgba::rgb(0x0b, 0x13, 0x1e), topbar_bg: Rgba::rgba(12, 20, 32, 236),
        card_bg: Rgba::rgba(255, 255, 255, 13), card_border: Rgba::rgba(255, 255, 255, 25),
        card_specular: Rgba::rgba(255, 255, 255, 24),
        surface: Rgba::rgb(0x15, 0x22, 0x33), surface_hi: Rgba::rgb(0x1e, 0x30, 0x47),
        well: Rgba::rgb(0x0c, 0x15, 0x22), track: Rgba::rgb(0x23, 0x36, 0x4f),
        popup: Rgba::rgb(0x17, 0x25, 0x38), pressed: Rgba::rgb(0x27, 0x3c, 0x57),
        text: Rgba::rgb(0xee, 0xf4, 0xfc), muted: Rgba::rgb(0x9c, 0xb0, 0xc9), faint: Rgba::rgb(0x7e, 0x94, 0xb0),
        accent: Rgba::rgb(0x25, 0x63, 0xeb), accent_hi: Rgba::rgb(0x60, 0xa5, 0xfa),
        accent2: Rgba::rgb(0x03, 0x69, 0xa1), accent2_hi: Rgba::rgb(0x22, 0xd3, 0xee),
        accent_hover: Rgba::rgb(0x1d, 0x4e, 0xd8), accent2_hover: Rgba::rgb(0x07, 0x59, 0x85),
        accent_text: Rgba::rgb(0xcf, 0xe9, 0xff), on_accent: Rgba::rgb(0xff, 0xff, 0xff),
        input_col: Rgba::rgb(0xf5, 0x9e, 0x0b), input_hi: Rgba::rgb(0xfb, 0x92, 0x3c),
        green: Rgba::rgb(0x22, 0xc5, 0x5e), amber: Rgba::rgb(0xf5, 0x9e, 0x0b), red: Rgba::rgb(0xf8, 0x71, 0x71),
        chart_grid: Rgba::rgba(255, 255, 255, 18),
        male_band: Rgba::rgb(0x38, 0xbd, 0xf8), female_band: Rgba::rgb(0xec, 0x48, 0x99),
        target_line: Rgba::rgb(0xfd, 0xe6, 0x8a),
    }
}

pub fn palette_daylight() -> ThemePalette {
    ThemePalette {
        name: "daylight", label: "Studio Daylight", is_light: true, high_contrast: false,
        bg_top: Rgba::rgb(0xf4, 0xf6, 0xfb), bg_bottom: Rgba::rgb(0xeb, 0xee, 0xf7),
        rail_bg: Rgba::rgb(0xe8, 0xec, 0xf5), topbar_bg: Rgba::rgba(255, 255, 255, 242),
        card_bg: Rgba::rgb(0xff, 0xff, 0xff), card_border: Rgba::rgba(15, 23, 42, 31),
        card_specular: Rgba::rgba(255, 255, 255, 242),
        surface: Rgba::rgb(0xee, 0xf1, 0xf8), surface_hi: Rgba::rgb(0xe2, 0xe7, 0xf3),
        well: Rgba::rgb(0xe6, 0xeb, 0xf5), track: Rgba::rgb(0xcb, 0xd3, 0xe6),
        popup: Rgba::rgb(0xff, 0xff, 0xff), pressed: Rgba::rgb(0xd6, 0xdd, 0xeb),
        text: Rgba::rgb(0x11, 0x18, 0x27), muted: Rgba::rgb(0x4b, 0x55, 0x63), faint: Rgba::rgb(0x5c, 0x66, 0x78),
        accent: Rgba::rgb(0x7c, 0x3a, 0xed), accent_hi: Rgba::rgb(0x6d, 0x28, 0xd9),
        accent2: Rgba::rgb(0xdb, 0x27, 0x77), accent2_hi: Rgba::rgb(0x9d, 0x17, 0x4d),
        accent_hover: Rgba::rgb(0x6d, 0x28, 0xd9), accent2_hover: Rgba::rgb(0xbe, 0x18, 0x5d),
        accent_text: Rgba::rgb(0xff, 0xff, 0xff), on_accent: Rgba::rgb(0xff, 0xff, 0xff),
        input_col: Rgba::rgb(0x02, 0x84, 0xc7), input_hi: Rgba::rgb(0x03, 0x69, 0xa1),
        green: Rgba::rgb(0x16, 0x65, 0x34), amber: Rgba::rgb(0x92, 0x40, 0x0e), red: Rgba::rgb(0xb9, 0x1c, 0x1c),
        chart_grid: Rgba::rgba(15, 23, 42, 20),
        male_band: Rgba::rgb(0x02, 0x84, 0xc7), female_band: Rgba::rgb(0xdb, 0x27, 0x77),
        target_line: Rgba::rgb(0x92, 0x40, 0x0e),
    }
}

pub fn palette_oled() -> ThemePalette {
    ThemePalette {
        name: "oled", label: "OLED Pure Black", is_light: false, high_contrast: false,
        bg_top: Rgba::rgb(0x00, 0x00, 0x00), bg_bottom: Rgba::rgb(0x03, 0x03, 0x08),
        rail_bg: Rgba::rgb(0x05, 0x05, 0x09), topbar_bg: Rgba::rgba(6, 6, 10, 245),
        card_bg: Rgba::rgb(0x0b, 0x0c, 0x13), card_border: Rgba::rgba(255, 255, 255, 33),
        card_specular: Rgba::rgba(255, 255, 255, 23),
        surface: Rgba::rgb(0x12, 0x14, 0x1f), surface_hi: Rgba::rgb(0x1b, 0x1e, 0x2e),
        well: Rgba::rgb(0x06, 0x07, 0x0c), track: Rgba::rgb(0x24, 0x28, 0x3c),
        popup: Rgba::rgb(0x13, 0x15, 0x22), pressed: Rgba::rgb(0x25, 0x29, 0x3e),
        text: Rgba::rgb(0xf5, 0xf7, 0xff), muted: Rgba::rgb(0xa8, 0xb0, 0xc8), faint: Rgba::rgb(0x88, 0x92, 0xad),
        accent: Rgba::rgb(0x7c, 0x3a, 0xed), accent_hi: Rgba::rgb(0xb4, 0x9b, 0xff),
        accent2: Rgba::rgb(0xdb, 0x27, 0x77), accent2_hi: Rgba::rgb(0xf4, 0x72, 0xb6),
        accent_hover: Rgba::rgb(0x6d, 0x28, 0xd9), accent2_hover: Rgba::rgb(0xbe, 0x18, 0x5d),
        accent_text: Rgba::rgb(0xf2, 0xe7, 0xff), on_accent: Rgba::rgb(0xff, 0xff, 0xff),
        input_col: Rgba::rgb(0x38, 0xbd, 0xf8), input_hi: Rgba::rgb(0x60, 0xa5, 0xfa),
        green: Rgba::rgb(0x22, 0xc5, 0x5e), amber: Rgba::rgb(0xf5, 0x9e, 0x0b), red: Rgba::rgb(0xf8, 0x71, 0x71),
        chart_grid: Rgba::rgba(255, 255, 255, 20),
        male_band: Rgba::rgb(0x38, 0xbd, 0xf8), female_band: Rgba::rgb(0xec, 0x48, 0x99),
        target_line: Rgba::rgb(0xfd, 0xe6, 0x8a),
    }
}

pub fn palette_high_contrast() -> ThemePalette {
    ThemePalette {
        name: "high_contrast", label: "High-Contrast AAA", is_light: false, high_contrast: true,
        bg_top: Rgba::rgb(0, 0, 0), bg_bottom: Rgba::rgb(0, 0, 0),
        rail_bg: Rgba::rgb(0, 0, 0), topbar_bg: Rgba::rgb(8, 8, 8),
        card_bg: Rgba::rgb(12, 12, 12), card_border: Rgba::rgb(255, 255, 255),
        card_specular: Rgba::rgb(255, 255, 255),
        surface: Rgba::rgb(22, 22, 22), surface_hi: Rgba::rgb(36, 36, 36),
        well: Rgba::rgb(0, 0, 0), track: Rgba::rgb(64, 64, 64),
        popup: Rgba::rgb(18, 18, 18), pressed: Rgba::rgb(51, 51, 51),
        text: Rgba::rgb(255, 255, 255), muted: Rgba::rgb(0xe2, 0xe8, 0xf0), faint: Rgba::rgb(0xcb, 0xd5, 0xe1),
        accent: Rgba::rgb(0xd6, 0x82, 0xb2), accent_hi: Rgba::rgb(0xf0, 0xa6, 0xd0),
        accent2: Rgba::rgb(0xe6, 0x9f, 0x00), accent2_hi: Rgba::rgb(0xff, 0xbe, 0x3b),
        accent_hover: Rgba::rgb(0xe8, 0xa4, 0xcb), accent2_hover: Rgba::rgb(0xff, 0xbe, 0x3b),
        accent_text: Rgba::rgb(255, 255, 255), on_accent: Rgba::rgb(0, 0, 0),
        input_col: Rgba::rgb(0x56, 0xb4, 0xe9), input_hi: Rgba::rgb(0x8c, 0xd0, 0xf7),
        green: Rgba::rgb(0x00, 0xd2, 0x6a), amber: Rgba::rgb(0xff, 0xbe, 0x3b), red: Rgba::rgb(0xff, 0x7a, 0x7a),
        chart_grid: Rgba::rgba(255, 255, 255, 56),
        male_band: Rgba::rgb(0x56, 0xb4, 0xe9), female_band: Rgba::rgb(0xd6, 0x82, 0xb2),
        target_line: Rgba::rgb(0xf0, 0xe4, 0x42),
    }
}

pub fn build_custom_palette(voice_mode: i32, fem_hex: &str, masc_hex: &str) -> ThemePalette {
    let mut p = if voice_mode == 1 { palette_abyss() } else { palette_midnight() };
    let primary_raw = parse_hex(if voice_mode == 1 { masc_hex } else { fem_hex }).unwrap_or(p.accent);
    let black = Rgba::rgb(0, 0, 0);
    let white = Rgba::rgb(255, 255, 255);
    let on_acc = if contrast_ratio(black, primary_raw, black) > contrast_ratio(white, primary_raw, black) {
        black
    } else {
        white
    };
    let primary = ensure_contrast(primary_raw, on_acc, 4.6);
    // Composite `accent_lo` (0.24 alpha primary over surface) so selected-card text also meets 4.6:1 AA!
    let (cr, cg, cb) = composite_rgb(primary.with_alpha_f(0.24), p.surface);
    let accent_lo_bg = Rgba::rgb(
        (cr * 255.0).round() as u8,
        (cg * 255.0).round() as u8,
        (cb * 255.0).round() as u8,
    );
    let mut accent_hi = ensure_contrast(shift_hsl(primary, 0.0, 0.0, 0.18), p.surface_hi, 4.6);
    accent_hi = ensure_contrast(accent_hi, accent_lo_bg, 4.6);
    let accent2 = ensure_contrast(shift_hsl(primary, 0.10, 0.05, 0.0), on_acc, 4.6);
    let mut accent2_hi = ensure_contrast(shift_hsl(accent2, 0.0, 0.0, 0.16), p.surface_hi, 4.6);
    accent2_hi = ensure_contrast(accent2_hi, accent_lo_bg, 4.6);
    let hover_dl = if on_acc == white { -0.07 } else { 0.08 };
    let accent_hover = ensure_contrast(shift_hsl(primary, 0.0, 0.0, hover_dl), on_acc, 4.6);
    let accent2_hover = ensure_contrast(shift_hsl(accent2, 0.0, 0.0, hover_dl), on_acc, 4.6);
    p.name = "custom";
    p.label = "Custom Accent";
    p.accent = primary;
    p.accent_hi = accent_hi;
    p.accent2 = accent2;
    p.accent2_hi = accent2_hi;
    p.accent_hover = accent_hover;
    p.accent2_hover = accent2_hover;
    p.accent_text = white;
    p.on_accent = on_acc;
    p
}

pub fn resolve_palette(theme_name: &str, voice_mode: i32, custom_fem: &str, custom_masc: &str) -> ThemePalette {
    let masc = voice_mode == 1;
    match theme_name {
        "auto" => if masc { palette_abyss() } else { palette_midnight() },
        "midnight" => {
            let mut p = palette_midnight();
            if masc {
                p.accent = Rgba::rgb(0x25, 0x63, 0xeb);
                p.accent_hi = Rgba::rgb(0x60, 0xa5, 0xfa);
                p.accent2 = Rgba::rgb(0x03, 0x69, 0xa1);
                p.accent2_hi = Rgba::rgb(0x22, 0xd3, 0xee);
                p.accent_hover = Rgba::rgb(0x1d, 0x4e, 0xd8);
                p.accent2_hover = Rgba::rgb(0x07, 0x59, 0x85);
                p.accent_text = Rgba::rgb(0xcf, 0xe9, 0xff);
                p.input_col = Rgba::rgb(0xf5, 0x9e, 0x0b);
                p.input_hi = Rgba::rgb(0xfb, 0x92, 0x3c);
            }
            p
        }
        "abyss" => {
            let mut p = palette_abyss();
            if !masc {
                p.accent = Rgba::rgb(0x7c, 0x3a, 0xed);
                p.accent_hi = Rgba::rgb(0xc4, 0xb5, 0xfd);
                p.accent2 = Rgba::rgb(0xdb, 0x27, 0x77);
                p.accent2_hi = Rgba::rgb(0xf4, 0x72, 0xb6);
                p.accent_hover = Rgba::rgb(0x6d, 0x28, 0xd9);
                p.accent2_hover = Rgba::rgb(0xbe, 0x18, 0x5d);
                p.accent_text = Rgba::rgb(0xf0, 0xe4, 0xff);
                p.input_col = Rgba::rgb(0x38, 0xbd, 0xf8);
                p.input_hi = Rgba::rgb(0x60, 0xa5, 0xfa);
            }
            p
        }
        "daylight" => {
            let mut p = palette_daylight();
            if masc {
                p.accent = Rgba::rgb(0x1d, 0x4e, 0xd8);
                p.accent_hi = Rgba::rgb(0x1e, 0x40, 0xaf);
                p.accent2 = Rgba::rgb(0x03, 0x69, 0xa1);
                p.accent2_hi = Rgba::rgb(0x0c, 0x5e, 0x75);
                p.accent_hover = Rgba::rgb(0x1e, 0x40, 0xaf);
                p.accent2_hover = Rgba::rgb(0x07, 0x59, 0x85);
                p.input_col = Rgba::rgb(0xb4, 0x53, 0x09);
                p.input_hi = Rgba::rgb(0x92, 0x40, 0x0e);
            }
            p
        }
        "oled" => {
            let mut p = palette_oled();
            if masc {
                p.accent = Rgba::rgb(0x25, 0x63, 0xeb);
                p.accent_hi = Rgba::rgb(0x60, 0xa5, 0xfa);
                p.accent2 = Rgba::rgb(0x03, 0x69, 0xa1);
                p.accent2_hi = Rgba::rgb(0x22, 0xd3, 0xee);
                p.accent_hover = Rgba::rgb(0x1d, 0x4e, 0xd8);
                p.accent2_hover = Rgba::rgb(0x07, 0x59, 0x85);
                p.accent_text = Rgba::rgb(0xcf, 0xe9, 0xff);
                p.input_col = Rgba::rgb(0xf5, 0x9e, 0x0b);
                p.input_hi = Rgba::rgb(0xfb, 0x92, 0x3c);
            }
            p
        }
        "high_contrast" => {
            let mut p = palette_high_contrast();
            if masc {
                p.accent = Rgba::rgb(0x56, 0xb4, 0xe9);
                p.accent_hi = Rgba::rgb(0x8c, 0xd0, 0xf7);
                p.accent2 = Rgba::rgb(0xe6, 0x9f, 0x00);
                p.accent2_hi = Rgba::rgb(0xff, 0xbe, 0x3b);
                p.accent_hover = Rgba::rgb(0x8c, 0xd0, 0xf7);
                p.accent2_hover = Rgba::rgb(0xff, 0xbe, 0x3b);
                p.on_accent = Rgba::rgb(0, 0, 0);
                p.input_col = Rgba::rgb(0xf0, 0xe4, 0x42);
                p.input_hi = Rgba::rgb(0xff, 0xf3, 0x80);
            }
            p
        }
        "custom" => build_custom_palette(voice_mode, custom_fem, custom_masc),
        _ => if masc { palette_abyss() } else { palette_midnight() },
    }
}
