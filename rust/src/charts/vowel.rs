//! 2D F1 x F2 Vowel Formant Space with IPA Clusters (Cached BG + HiDPI).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::Instant;

use slint::Image;
use tiny_skia::{PathBuilder, Pixmap, PixmapMut, Rect, Transform};

use crate::theme::{Rgba, ThemePalette};
use super::primitives::{
    circle_path, clamp_safe, fill_solid, hidpi_dims, line_path, pal_fingerprint,
    render_hidpi_cached, rounded_rect_path, solid_paint, stroke_solid,
};
use super::text::{draw_text_dpr, measure_text, Align, FontKind};

// --------------------------------------------------------------------------- 3. 2D F1 x F2 Vowel Space (Cached BG + HiDPI + IPA)

#[derive(Clone, Copy, PartialEq, Eq)]
struct VowelBgKey {
    pw: u32,
    ph: u32,
    dpr_q: u16,
    pal_fp: u64,
}

pub struct VowelSpaceState {
    pub trail: VecDeque<(Instant, f64, f64)>,
    bg_cache: RefCell<Option<(VowelBgKey, Pixmap)>>,
}

impl Default for VowelSpaceState {
    fn default() -> Self {
        Self {
            trail: VecDeque::with_capacity(64),
            bg_cache: RefCell::new(None),
        }
    }
}

impl VowelSpaceState {
    const F1_LO: f64 = 240.0;
    const F1_HI: f64 = 950.0;
    const F2_LO: f64 = 700.0;
    const F2_HI: f64 = 2700.0;

    pub fn add(&mut self, f1: f64, f2: f64) {
        if f1.is_finite() && f2.is_finite() && (200.0..=1100.0).contains(&f1) && (600.0..=3000.0).contains(&f2) {
            if self.trail.len() >= 60 {
                self.trail.pop_front();
            }
            self.trail.push_back((Instant::now(), f1, f2));
        }
    }

    pub fn clear(&mut self) {
        self.trail.clear();
    }

    fn pt(f1: f64, f2: f64, px: f32, py: f32, pw: f32, ph: f32) -> (f32, f32) {
        let tx = 1.0 - ((f2 - Self::F2_LO) / (Self::F2_HI - Self::F2_LO)).clamp(0.0, 1.0) as f32;
        let ty = ((f1 - Self::F1_LO) / (Self::F1_HI - Self::F1_LO)).clamp(0.0, 1.0) as f32;
        (px + tx * pw, py + ty * ph)
    }

    pub fn render(&self, w_px: u32, h_px: u32, pal: &ThemePalette) -> Image {
        self.render_hidpi(w_px, h_px, 1.0, pal)
    }

    pub fn render_hidpi(&self, w_log: u32, h_log: u32, dpr: f32, pal: &ThemePalette) -> Image {
        let (phys_w, phys_h, w, h, eff_dpr) = hidpi_dims(w_log, h_log, 64, 48, dpr);
        let xf = Transform::from_scale(eff_dpr, eff_dpr);
        let (px, py, pw, ph) = (30.0, 20.0, (w - 44.0).max(20.0), (h - 42.0).max(20.0));

        let key = VowelBgKey {
            pw: phys_w,
            ph: phys_h,
            dpr_q: (eff_dpr * 100.0).round() as u16,
            pal_fp: pal_fingerprint(pal),
        };
        render_hidpi_cached(
            &self.bg_cache,
            key,
            phys_w,
            phys_h,
            |pm| self.build_bg(pm, w, h, eff_dpr, xf, pal),
            |pm| {

        let now = Instant::now();
        let active: Vec<(f64, f64, f64)> = self
            .trail
            .iter()
            .filter_map(|&(t, f1, f2)| {
                let age = now.duration_since(t).as_secs_f64();
                if age < 6.0 { Some((age, f1, f2)) } else { None }
            })
            .collect();
        if !active.is_empty() {
            let pts: Vec<(f32, f32)> = active.iter().map(|&(_, f1, f2)| Self::pt(f1, f2, px, py, pw, ph)).collect();
            for i in 0..pts.len().saturating_sub(1) {
                let f = (1.0 - active[i + 1].0 / 6.0).clamp(0.0, 1.0) as f32;
                if let Some(lp) = line_path(pts[i].0, pts[i].1, pts[i + 1].0, pts[i + 1].1) {
                    stroke_solid(pm, &lp, pal.accent2_hi.with_alpha_f(0.14 + 0.50 * f), 1.2 + 1.8 * f, None, xf);
                }
            }
            for (i, &(age, _, _)) in active.iter().enumerate() {
                let f = (1.0 - age / 6.0).clamp(0.0, 1.0) as f32;
                if let Some(c) = circle_path(pts[i].0, pts[i].1, 2.2 + 2.8 * f) {
                    fill_solid(pm, &c, pal.accent2_hi.with_alpha_f(0.16 + 0.65 * f), xf);
                }
            }
            if let Some(&(lx, ly)) = pts.last() {
                if !pal.high_contrast {
                    if let Some(halo) = circle_path(lx, ly, 10.0) {
                        fill_solid(pm, &halo, pal.accent2.with_alpha_f(0.32), xf);
                    }
                }
                if let Some(head) = circle_path(lx, ly, 4.5) {
                    fill_solid(pm, &head, Rgba::rgb(255, 255, 255), xf);
                    if pal.is_light || pal.high_contrast {
                        stroke_solid(pm, &head, pal.accent2_hi, 1.5, None, xf);
                    }
                }
            }
        } else {
            let max_pill_w = (pw - 12.0).max(48.0);
            let full_msg = "Speak vowels (/i/, /a/, /u/) to map resonance";
            let short_msg = "Speak vowels to map resonance";
            let (msg, fs) = if measure_text(full_msg, 11.2, FontKind::Sans) + 22.0 <= max_pill_w {
                (full_msg, 11.2_f32)
            } else if measure_text(short_msg, 10.2, FontKind::Sans) + 18.0 <= max_pill_w {
                (short_msg, 10.2_f32)
            } else {
                ("Speak vowels (/i/, /a/, /u/)", 9.5_f32)
            };
            let mw = (measure_text(msg, fs, FontKind::Sans) + 20.0).min(max_pill_w);
            let mh = 26.0;
            let mx = px + (pw - mw) * 0.5;
            let my = py + (ph - mh) * 0.5;
            if let Some(pill) = rounded_rect_path(mx, my, mw, mh, 13.0) {
                fill_solid(pm, &pill, pal.popup.with_alpha_f(if pal.high_contrast { 1.0 } else { 0.92 }), xf);
                stroke_solid(pm, &pill, pal.card_border, 1.0, None, xf);
            }
            draw_text_dpr(
                pm,
                msg,
                mx + 4.0,
                my,
                (mw - 8.0).max(16.0),
                mh,
                fs,
                eff_dpr,
                FontKind::Sans,
                Align::Center,
                pal.text.with_alpha_f(0.88),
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
        let (px, py, pw, ph) = (30.0, 20.0, (w - 44.0).max(20.0), (h - 42.0).max(20.0));
        let pb = py + ph;
        let pr = px + pw;

        if let Some(bg) = Rect::from_xywh(0.0, 0.0, w, h) {
            pm.fill_rect(bg, &solid_paint(pal.well), xf, None);
        }

        let male_v = [("/i/", 270.0, 2290.0), ("/æ/", 660.0, 1720.0), ("/a/", 730.0, 1090.0), ("/u/", 300.0, 870.0)];
        let fem_v = [("/i/", 310.0, 2680.0), ("/æ/", 860.0, 2050.0), ("/a/", 850.0, 1220.0), ("/u/", 370.0, 950.0)];
        for (verts, col, dy) in [(male_v, pal.male_band, -12.0f32), (fem_v, pal.female_band, 11.0f32)] {
            let mut pb_poly = PathBuilder::new();
            for (i, &(_, f1, f2)) in verts.iter().enumerate() {
                let (vx, vy) = Self::pt(f1, f2, px, py, pw, ph);
                if i == 0 { pb_poly.move_to(vx, vy); } else { pb_poly.line_to(vx, vy); }
            }
            pb_poly.close();
            if let Some(poly) = pb_poly.finish() {
                fill_solid(pm, &poly, col.with_alpha_f(if pal.high_contrast { 0.06 } else { 0.09 }), xf);
                stroke_solid(pm, &poly, col.with_alpha_f(0.45), 1.1, Some(&[4.0, 3.0]), xf);
            }
            for &(sym, f1, f2) in &verts {
                let (vx, vy) = Self::pt(f1, f2, px, py, pw, ph);
                let lx = clamp_safe(vx, px + 14.0, pr - 14.0);
                let ly = clamp_safe(vy + dy, py + 7.0, pb - 7.0);
                // Use Sans (with IPA fallback) so /æ/ and /a/ render crisp at all sizes!
                draw_text_dpr(pm, sym, lx - 16.0, ly - 7.0, 32.0, 14.0, 10.2, dpr, FontKind::Sans, Align::Center, col);
            }
        }

        // Vector legend dots + labels (100% font-independent across Linux/Windows)
        if let Some(dm) = circle_path(pr - 52.0, 10.0, 3.2) {
            fill_solid(pm, &dm, pal.male_band, xf);
        }
        draw_text_dpr(pm, "M", pr - 46.0, 3.0, 16.0, 14.0, 9.6, dpr, FontKind::SansBold, Align::Left, pal.male_band);
        if let Some(df) = circle_path(pr - 22.0, 10.0, 3.2) {
            fill_solid(pm, &df, pal.female_band, xf);
        }
        draw_text_dpr(pm, "F", pr - 16.0, 3.0, 16.0, 14.0, 9.6, dpr, FontKind::SansBold, Align::Left, pal.female_band);

        // Axis label with crisp vector double-arrow
        let f2_l = "F2 (bright / front";
        let f2_r = "back / dark)";
        let wl = measure_text(f2_l, 9.6, FontKind::Sans);
        let wr = measure_text(f2_r, 9.6, FontKind::Sans);
        let gap = 22.0f32;
        let tot = wl + gap + wr;
        let sx = px + (pw - tot) * 0.5;
        let ay = pb + 4.0;
        let mid_y = ay + 7.2;
        let al = sx + wl + 4.0;
        let ar = sx + wl + gap - 4.0;
        let muted_c = pal.muted.with_alpha_f(0.85);
        draw_text_dpr(pm, f2_l, sx, ay, wl + 2.0, 14.0, 9.6, dpr, FontKind::Sans, Align::Left, muted_c);
        draw_text_dpr(pm, f2_r, sx + wl + gap, ay, wr + 2.0, 14.0, 9.6, dpr, FontKind::Sans, Align::Left, muted_c);
        let mut arr = PathBuilder::new();
        arr.move_to(al, mid_y);
        arr.line_to(ar, mid_y);
        arr.move_to(al + 3.0, mid_y - 2.6);
        arr.line_to(al, mid_y);
        arr.line_to(al + 3.0, mid_y + 2.6);
        arr.move_to(ar - 3.0, mid_y - 2.6);
        arr.line_to(ar, mid_y);
        arr.line_to(ar - 3.0, mid_y + 2.6);
        if let Some(ap) = arr.finish() {
            stroke_solid(pm, &ap, muted_c, 1.15, None, xf);
        }
        draw_text_dpr(pm, "F1", 2.0, 3.0, 26.0, 14.0, 9.6, dpr, FontKind::Mono, Align::Right, muted_c);
    }
}

