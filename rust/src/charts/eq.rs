//! Interactive 4-Band Parametric EQ + Live 32-Band Pre/Post FFT Analyzer.

use std::cell::RefCell;

use slint::Image;
use tiny_skia::{
    FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Pixmap, PixmapMut, Point,
    Rect, SpreadMode, Stroke, Transform,
};

use crate::theme::{Rgba, ThemePalette};
use super::primitives::{
    catmull_rom_path, circle_path, clamp_safe, fill_solid, hidpi_dims, line_path, pal_fingerprint,
    render_hidpi_cached, rounded_rect_path, solid_paint, stroke_solid,
};
use super::text::{draw_text_dpr, measure_text, Align, FontKind};

// --------------------------------------------------------------------------- 2. Parametric EQ + Live 32-Band FFT (Cached BG + HiDPI)

pub struct EqBandSpec {
    pub key: &'static str,
    pub label: &'static str,
    pub freq: f64,
    pub q: f64,
    pub kind: &'static str,
    pub lo: f64,
    pub hi: f64,
}

pub const EQ_BANDS: [EqBandSpec; 4] = [
    EqBandSpec { key: "body", label: "Chest", freq: 180.0, q: 0.70, kind: "lowshelf", lo: -10.0, hi: 6.0 },
    EqBandSpec { key: "eq_pres", label: "Presence", freq: 3000.0, q: 1.00, kind: "bell", lo: -6.0, hi: 6.0 },
    EqBandSpec { key: "eq_sib", label: "De-Ess", freq: 7000.0, q: 1.50, kind: "bell", lo: -8.0, hi: 3.0 },
    EqBandSpec { key: "eq_air", label: "Air", freq: 9500.0, q: 0.70, kind: "highshelf", lo: -6.0, hi: 6.0 },
];

#[derive(Clone, Copy, PartialEq, Eq)]
struct EqBgKey {
    pw: u32,
    ph: u32,
    dpr_q: u16,
    pal_fp: u64,
    flashsr_on: bool,
}

pub struct EqCanvasState {
    pub gains: [f64; 4],
    pub pre_spec: [f32; 32],
    pub post_spec: [f32; 32],
    pub flashsr_on: bool,
    pub drag_idx: i32,
    pub hover_idx: i32,
    bg_cache: RefCell<Option<(EqBgKey, Pixmap)>>,
}

impl Default for EqCanvasState {
    fn default() -> Self {
        Self {
            gains: [-3.0, 1.5, -0.5, 1.5],
            pre_spec: [-80.0; 32],
            post_spec: [-80.0; 32],
            flashsr_on: false,
            drag_idx: -1,
            hover_idx: -1,
            bg_cache: RefCell::new(None),
        }
    }
}

impl EqCanvasState {
    const F_MIN: f64 = 60.0;
    const F_MAX: f64 = 18000.0;
    const DB_LO: f64 = -12.0;
    const DB_HI: f64 = 12.0;

    fn rect(w: f32, h: f32) -> (f32, f32, f32, f32) {
        (38.0, 12.0, (w - 50.0).max(20.0), (h - 36.0).max(20.0))
    }

    fn x_f(f: f64, px: f32, pw: f32) -> f32 {
        let fc = f.clamp(Self::F_MIN, Self::F_MAX);
        let t = (fc.ln() - Self::F_MIN.ln()) / (Self::F_MAX.ln() - Self::F_MIN.ln());
        px + (t as f32) * pw
    }

    fn y_db(db: f64, py: f32, ph: f32) -> f32 {
        let safe_db = if db.is_finite() { db } else { 0.0 };
        let t = ((safe_db - Self::DB_LO) / (Self::DB_HI - Self::DB_LO)).clamp(0.0, 1.0);
        py + ph - (t as f32) * ph
    }

    pub fn y_to_db(&self, y: f32, h: f32) -> f64 {
        if !y.is_finite() || !h.is_finite() {
            return 0.0;
        }
        let (_, py, _, ph) = Self::rect(100.0, h);
        let t = (((py + ph) - y) / ph.max(1.0)).clamp(0.0, 1.0) as f64;
        Self::DB_LO + t * (Self::DB_HI - Self::DB_LO)
    }

    pub fn hit_node(&self, x: f32, y: f32, w: f32, h: f32) -> i32 {
        let (px, py, pw, ph) = Self::rect(w, h);
        for (i, b) in EQ_BANDS.iter().enumerate() {
            let nx = Self::x_f(b.freq, px, pw);
            let ny = Self::y_db(self.gains[i], py, ph);
            if ((x - nx).powi(2) + (y - ny).powi(2)).sqrt() <= 14.0 {
                return i as i32;
            }
        }
        -1
    }

    fn eval_curve(&self, f: f64) -> f64 {
        let mut total = 0.0;
        for (i, b) in EQ_BANDS.iter().enumerate() {
            let db = self.gains[i];
            if !db.is_finite() || db.abs() < 1e-4 {
                continue;
            }
            let oct_d = (f.max(20.0) / b.freq).log2();
            match b.kind {
                "bell" => {
                    let bw = 1.15 / b.q.max(0.3);
                    total += db * (-0.5 * (oct_d / (0.55 * bw)).powi(2)).exp();
                }
                "lowshelf" => total += db / (1.0 + (3.2 * oct_d).exp()),
                "highshelf" => total += db / (1.0 + (-3.2 * oct_d).exp()),
                _ => {}
            }
        }
        total.clamp(Self::DB_LO, Self::DB_HI)
    }

    pub fn render(&self, w_px: u32, h_px: u32, pal: &ThemePalette) -> Image {
        self.render_hidpi(w_px, h_px, 1.0, pal)
    }

    pub fn render_hidpi(&self, w_log: u32, h_log: u32, dpr: f32, pal: &ThemePalette) -> Image {
        let (phys_w, phys_h, w, h, eff_dpr) = hidpi_dims(w_log, h_log, 64, 48, dpr);
        let xf = Transform::from_scale(eff_dpr, eff_dpr);
        let (px, py, pw, ph) = Self::rect(w, h);
        let pb = py + ph;
        let pr = px + pw;

        let key = EqBgKey {
            pw: phys_w,
            ph: phys_h,
            dpr_q: (eff_dpr * 100.0).round() as u16,
            pal_fp: pal_fingerprint(pal),
            flashsr_on: self.flashsr_on,
        };

        render_hidpi_cached(
            &self.bg_cache,
            key,
            phys_w,
            phys_h,
            |pm| self.build_bg(pm, w, h, eff_dpr, xf, pal),
            |pm| {

        // Live 32-band Pre & Post FFT with vertical optical fade gradients (surface-contrast-safe accents!)
        let post_col = pal.accent2_hi;
        for (spec, col, alpha) in [
            (&self.pre_spec, pal.input_col, 0.20f32),
            (&self.post_spec, post_col, 0.32f32),
        ] {
            let max_v = spec
                .iter()
                .copied()
                .map(|db| if db.is_finite() { db } else { -90.0 })
                .fold(-90.0f32, f32::max);
            if max_v <= -78.0 {
                continue;
            }
            let mut pts = Vec::with_capacity(32);
            for (b, &raw_db) in spec.iter().enumerate() {
                let db = if raw_db.is_finite() { raw_db } else { -90.0 };
                let freq = 80.0 * (18000.0_f64 / 80.0).powf(b as f64 / 31.0);
                let norm = ((db + 76.0) / 68.0).clamp(0.0, 1.0);
                pts.push((Self::x_f(freq, px, pw), pb - norm * ph * 0.92));
            }
            if let Some(fp) = catmull_rom_path(&pts, Some(pb), Some((py, pb))) {
                if !pal.high_contrast {
                    if let Some(shader) = LinearGradient::new(
                        Point::from_xy(0.0, py),
                        Point::from_xy(0.0, pb),
                        vec![
                            GradientStop::new(0.0, col.with_alpha_f(alpha * 0.85).to_skia()),
                            GradientStop::new(1.0, col.with_alpha_f(0.0).to_skia()),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    ) {
                        let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                        pm.fill_path(&fp, &paint, FillRule::Winding, xf, None);
                    }
                } else {
                    fill_solid(pm, &fp, col.with_alpha_f(alpha * 0.45), xf);
                }
            }
            if let Some(sp) = catmull_rom_path(&pts, None, Some((py, pb))) {
                stroke_solid(pm, &sp, col.with_alpha_f(alpha + 0.34), 1.35, None, xf);
            }
        }

        // Composite EQ curve with horizontal gradient fill + luminous stroke
        let steps = 96usize;
        let mut cpts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let f = Self::F_MIN * (Self::F_MAX / Self::F_MIN).powf(i as f64 / steps as f64);
            cpts.push((Self::x_f(f, px, pw), Self::y_db(self.eval_curve(f), py, ph)));
        }
        let y0 = Self::y_db(0.0, py, ph);
        if let Some(cf) = catmull_rom_path(&cpts, Some(y0), Some((py, pb))) {
            if !pal.high_contrast {
                if let Some(shader) = LinearGradient::new(
                    Point::from_xy(px, 0.0),
                    Point::from_xy(pr, 0.0),
                    vec![
                        GradientStop::new(0.0, pal.accent_hi.with_alpha_f(if pal.is_light { 0.16 } else { 0.22 }).to_skia()),
                        GradientStop::new(1.0, pal.accent2_hi.with_alpha_f(if pal.is_light { 0.16 } else { 0.22 }).to_skia()),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                    pm.fill_path(&cf, &paint, FillRule::Winding, xf, None);
                }
            } else {
                fill_solid(pm, &cf, pal.accent_hi.with_alpha_f(0.18), xf);
            }
        }
        if let Some(cp) = catmull_rom_path(&cpts, None, Some((py, pb))) {
            if pal.high_contrast {
                stroke_solid(pm, &cp, pal.accent_hi, 2.6, None, xf);
            } else {
                stroke_solid(pm, &cp, pal.accent2_hi.with_alpha_f(0.18), 5.8, None, xf);
                if let Some(shader) = LinearGradient::new(
                    Point::from_xy(px, 0.0),
                    Point::from_xy(pr, 0.0),
                    vec![
                        GradientStop::new(0.0, pal.accent_hi.to_skia()),
                        GradientStop::new(1.0, pal.accent2_hi.to_skia()),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                    let st = Stroke { width: 2.6, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                    pm.stroke_path(&cp, &paint, &st, xf, None);
                }
            }
        }

        // Draggable nodes + anti-collision frosted label pills
        let mut placed: Vec<(f32, f32, f32, f32)> = Vec::new();
        for (i, b) in EQ_BANDS.iter().enumerate() {
            let db = self.gains[i];
            let nx = Self::x_f(b.freq, px, pw);
            let ny = Self::y_db(db, py, ph);
            let active = self.drag_idx == i as i32 || self.hover_idx == i as i32;
            let rad = if active { 7.5 } else { 6.0 };
            if active && !pal.high_contrast {
                if let Some(halo) = circle_path(nx, ny, rad + 5.5) {
                    fill_solid(pm, &halo, pal.accent2.with_alpha_f(0.32), xf);
                }
            }
            // High-contrast outer rim on Porcelain Light so white ring never melts into cream background
            if pal.is_light && !pal.high_contrast {
                if let Some(rim) = circle_path(nx, ny, rad + 1.4) {
                    stroke_solid(pm, &rim, Rgba::rgb(20, 22, 34).with_alpha_f(0.38), 1.3, None, xf);
                }
            }
            if let Some(dot) = circle_path(nx, ny, rad) {
                fill_solid(pm, &dot, if active { pal.accent2_hi } else { pal.accent_hi }, xf);
                let ring = if pal.is_light && pal.high_contrast {
                    pal.text
                } else {
                    Rgba::rgb(255, 255, 255)
                };
                stroke_solid(pm, &dot, ring, 1.7, None, xf);
            }
            let safe_db = if db.is_finite() { db } else { 0.0 };
            let txt = format!("{} {:+.1}", b.label, safe_db);
            let lw = measure_text(&txt, 10.0, FontKind::Mono) + 12.0;
            let lh = 16.0;
            let want_below = (b.key == "eq_sib" || ny - 25.0 <= py) && (ny + 11.0 + lh <= pb - 2.0);
            let mut ty = clamp_safe(
                if want_below { ny + 11.0 } else { ny - 24.0 },
                py + 2.0,
                pb - lh - 2.0,
            );
            let tx = clamp_safe(nx - lw * 0.5, px + 2.0, pr - lw - 2.0);
            for &(ox, oy, ow, oh) in &placed {
                let overlaps = tx < ox + ow && tx + lw > ox && ty < oy + oh && ty + lh > oy;
                if overlaps {
                    ty = clamp_safe(if ty > ny { ny - 24.0 } else { ny + 11.0 }, py + 2.0, pb - lh - 2.0);
                }
            }
            placed.push((tx, ty, lw, lh));
            if let Some(lp) = rounded_rect_path(tx, ty, lw, lh, 5.0) {
                fill_solid(pm, &lp, pal.popup.with_alpha_f(0.92), xf);
                stroke_solid(pm, &lp, if active { pal.accent_hi } else { pal.card_border }, 1.0, None, xf);
            }
            draw_text_dpr(
                pm,
                &txt,
                tx,
                ty,
                lw,
                lh,
                10.0,
                eff_dpr,
                FontKind::Mono,
                Align::Center,
                if active { pal.text } else { pal.muted },
            );
        }
            },
        )
    }

    fn build_bg(
        &self,
        pm: &mut PixmapMut<'_>,
        w: f32,
        h: f32,
        dpr: f32,
        xf: Transform,
        pal: &ThemePalette,
    ) {
        let (px, py, pw, ph) = Self::rect(w, h);
        let pb = py + ph;
        let pr = px + pw;

        if let Some(bg) = Rect::from_xywh(0.0, 0.0, w, h) {
            pm.fill_rect(bg, &solid_paint(pal.well), xf, None);
        }

        if self.flashsr_on {
            let x8 = Self::x_f(8000.0, px, pw);
            if let Some(rect) = Rect::from_xywh(x8, py, (pr - x8).max(1.0), ph) {
                if pal.high_contrast {
                    pm.fill_rect(rect, &solid_paint(pal.accent2_hi.with_alpha_f(0.14)), xf, None);
                } else if let Some(shader) = LinearGradient::new(
                    Point::from_xy(x8, 0.0),
                    Point::from_xy(pr, 0.0),
                    vec![
                        GradientStop::new(0.0, pal.accent.with_alpha_f(0.02).to_skia()),
                        GradientStop::new(
                            1.0,
                            pal.accent2
                                .with_alpha_f(if pal.is_light { 0.10 } else { 0.16 })
                                .to_skia(),
                        ),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                    pm.fill_rect(rect, &paint, xf, None);
                }
            }
            let band_w = (pr - x8 - 8.0).max(20.0);
            let lbl = if super::text::measure_text("FlashSR 8–24 kHz", 10.0, FontKind::Mono) <= band_w {
                "FlashSR 8–24 kHz"
            } else {
                "FlashSR"
            };
            draw_text_dpr(
                pm,
                lbl,
                x8 + 4.0,
                py + 3.0,
                band_w,
                14.0,
                10.0,
                dpr,
                FontKind::Mono,
                Align::Right,
                pal.accent2_hi,
            );
        }

        for db in [-9, -6, -3, 0, 3, 6, 9] {
            let y = Self::y_db(db as f64, py, ph);
            if let Some(lp) = line_path(px, y, pr, y) {
                stroke_solid(
                    pm,
                    &lp,
                    pal.muted.with_alpha_f(if db == 0 { 0.30 } else { 0.10 }),
                    if db == 0 { 1.2 } else { 1.0 },
                    None,
                    xf,
                );
            }
            if matches!(db, -6 | 0 | 6) {
                let s = if db == 0 { "0".to_string() } else { format!("{db:+}") };
                draw_text_dpr(pm, &s, 2.0, y - 7.0, 32.0, 14.0, 10.0, dpr, FontKind::Mono, Align::Right, pal.muted.with_alpha_f(0.85));
            }
        }
        for (f, lbl) in [
            (100.0, "100"),
            (250.0, "250"),
            (500.0, "500"),
            (1000.0, "1k"),
            (2000.0, "2k"),
            (4000.0, "4k"),
            (8000.0, "8k"),
            (16000.0, "16k"),
        ] {
            let x = Self::x_f(f, px, pw);
            if let Some(lp) = line_path(x, py, x, pb) {
                stroke_solid(pm, &lp, pal.chart_grid, 1.0, None, xf);
            }
            draw_text_dpr(pm, lbl, x - 18.0, pb + 4.0, 36.0, 14.0, 10.0, dpr, FontKind::Mono, Align::Center, pal.muted.with_alpha_f(0.85));
        }
    }
}

