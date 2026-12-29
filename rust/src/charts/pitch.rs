//! Live Pitch Graph v2 (Cached static grid + HiDPI Catmull-Rom vocal curves).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::time::Instant;

use slint::Image;
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, PixmapMut, Point, Rect,
    SpreadMode, Transform,
};

use crate::theme::{Rgba, ThemePalette};
use super::primitives::{
    catmull_rom_path, circle_path, clamp_safe, fill_solid, hidpi_dims, hz_to_note, line_path,
    pal_fingerprint, render_hidpi_cached, rounded_rect_path, solid_paint, stroke_solid,
};
use super::text::{draw_text_dpr, measure_text, Align, FontKind};

// --------------------------------------------------------------------------- 1. Live Pitch Graph v2 (Cached BG + HiDPI)

#[derive(Clone, Copy, PartialEq, Eq)]
struct PitchBgKey {
    pw: u32,
    ph: u32,
    dpr_q: u16,
    pal_fp: u64,
    span_i: i32,
    singing: bool,
    band_q: Option<(i32, i32)>,
}

pub struct PitchGraphState {
    pub span_s: f64,
    pub points: VecDeque<(Instant, f64, f64)>,
    pub target_hz: Option<f64>,
    pub target_range: (f64, f64),
    pub target_band: Option<(f64, f64)>,
    pub singing_grid: bool,
    pub backend_badge: String,
    pub live: bool,
    pub hover: Option<(f32, f32)>,
    pub dragging_target: bool,
    bg_cache: RefCell<Option<(PitchBgKey, Pixmap)>>,
}

impl Default for PitchGraphState {
    fn default() -> Self {
        Self {
            span_s: 10.0,
            points: VecDeque::with_capacity(600),
            target_hz: Some(185.0),
            target_range: (85.0, 260.0),
            target_band: None,
            singing_grid: false,
            backend_badge: "HNM-PSOLA".to_string(),
            live: false,
            hover: None,
            dragging_target: false,
            bg_cache: RefCell::new(None),
        }
    }
}

impl PitchGraphState {
    const LO: f64 = 65.0;
    const HI: f64 = 380.0;

    pub fn add(&mut self, f_in: f64, f_out: f64) {
        let now = Instant::now();
        let fi = if f_in.is_finite() { f_in } else { 0.0 };
        let fo = if f_out.is_finite() { f_out } else { 0.0 };
        self.points.push_back((now, fi, fo));
        self.prune(now);
    }

    pub fn prune(&mut self, now: Instant) {
        let keep = self.span_s.max(32.0) + 1.0;
        while let Some((t, _, _)) = self.points.front() {
            if now.duration_since(*t).as_secs_f64() > keep {
                self.points.pop_front();
            } else {
                break;
            }
        }
    }

    pub fn clear(&mut self) {
        self.points.clear();
    }

    fn plot_rect(w: f32, h: f32) -> (f32, f32, f32, f32) {
        (46.0, 16.0, (w - 58.0).max(20.0), (h - 38.0).max(20.0))
    }

    fn y_of(f: f64, py: f32, ph: f32) -> f32 {
        let fc = if f.is_finite() { f.clamp(Self::LO, Self::HI) } else { Self::LO };
        let t = (fc.ln() - Self::LO.ln()) / (Self::HI.ln() - Self::LO.ln());
        py + ph - (t as f32) * ph
    }

    pub fn y_to_hz(&self, y: f32, h: f32) -> f64 {
        if !y.is_finite() || !h.is_finite() {
            return Self::LO;
        }
        let (_, py, _, ph) = Self::plot_rect(100.0, h);
        let t = (((py + ph) - y) / ph.max(1.0)).clamp(0.0, 1.0) as f64;
        (Self::LO.ln() + t * (Self::HI.ln() - Self::LO.ln())).exp()
    }

    pub fn hit_target(&self, x: f32, y: f32, w: f32, h: f32) -> bool {
        let Some(tgt) = self.target_hz else { return false };
        let (px, py, pw, ph) = Self::plot_rect(w, h);
        if x < px || x > px + pw {
            return false;
        }
        let ty = Self::y_of(tgt, py, ph);
        if (y - ty).abs() <= 10.0 {
            return true;
        }
        let pill_w = 78.0;
        let (pill_x, pill_y) = self.target_pill_pos(px, py, pw, ph, ty, pill_w);
        x >= pill_x && x <= pill_x + pill_w && y >= pill_y && y <= pill_y + 18.0
    }

    fn backend_badge_width(&self, pw: f32) -> f32 {
        if self.backend_badge.is_empty() {
            return 0.0;
        }
        (measure_text(&self.backend_badge, 10.8, FontKind::SansBold) + 16.0)
            .max(64.0)
            .min(pw - 12.0)
    }

    fn target_pill_pos(&self, px: f32, py: f32, pw: f32, ph: f32, ty: f32, pill_w: f32) -> (f32, f32) {
        let pb = py + ph;
        let bw = self.backend_badge_width(pw);
        let badge_bottom = if bw > 0.0 { py + 27.0 } else { py };
        let desired_y = clamp_safe(ty - 9.0, py + 4.0, pb - 20.0);
        if bw > 0.0 && desired_y < badge_bottom {
            let right_x = px + 6.0 + bw + 6.0;
            if right_x + pill_w <= px + pw - 6.0 {
                return (right_x, desired_y);
            }
            return (px + 6.0, clamp_safe(desired_y, badge_bottom, pb - 20.0));
        }
        (px + 6.0, desired_y)
    }

    pub fn render(&self, w_px: u32, h_px: u32, pal: &ThemePalette) -> Image {
        self.render_hidpi(w_px, h_px, 1.0, pal)
    }

    pub fn render_hidpi(&self, w_log: u32, h_log: u32, dpr: f32, pal: &ThemePalette) -> Image {
        let (phys_w, phys_h, w, h, eff_dpr) = hidpi_dims(w_log, h_log, 64, 48, dpr);
        let xf = Transform::from_scale(eff_dpr, eff_dpr);
        let (px, py, pw, ph) = Self::plot_rect(w, h);
        let pb = py + ph;
        let pr = px + pw;

        let key = PitchBgKey {
            pw: phys_w,
            ph: phys_h,
            dpr_q: (eff_dpr * 100.0).round() as u16,
            pal_fp: pal_fingerprint(pal),
            span_i: self.span_s as i32,
            singing: self.singing_grid,
            band_q: self.target_band.map(|(a, b)| (a.round() as i32, b.round() as i32)),
        };

        render_hidpi_cached(
            &self.bg_cache,
            key,
            phys_w,
            phys_h,
            |pm| self.build_bg(pm, w, h, eff_dpr, xf, pal),
            |pm| {

        // Dashed target line
        if let Some(tgt) = self.target_hz {
            let ty = Self::y_of(tgt, py, ph);
            let active = self.dragging_target
                || self.hover.map(|(hx, hy)| self.hit_target(hx, hy, w, h)).unwrap_or(false);
            if let Some(lp) = line_path(px, ty, pr, ty) {
                stroke_solid(
                    pm,
                    &lp,
                    pal.target_line.with_alpha_f(if active { 0.95 } else { 0.72 }),
                    if active { 2.0 } else { 1.3 },
                    Some(&[6.0, 4.0]),
                    xf,
                );
            }
        }

        // Splines (you + glowing output)
        let now = Instant::now();
        let span_s = self.span_s.max(0.1);
        let x_of = |t: Instant| -> f32 {
            let age = now.duration_since(t).as_secs_f64();
            pr - ((age / span_s) as f32) * pw
        };

        let mut any_visible = false;
        for (is_out, col, width, glow) in [
            (false, pal.input_col, 2.0f32, false),
            (true, pal.accent2_hi, 2.7f32, true),
        ] {
            let mut segs: Vec<Vec<(f32, f32)>> = Vec::new();
            let mut cur: Vec<(f32, f32)> = Vec::new();
            let mut last_t: Option<Instant> = None;
            let mut prev_out_of_win: Option<(f64, f64)> = None;
            for &(t, fi, fo) in &self.points {
                let age = now.duration_since(t).as_secs_f64();
                let v = if is_out { fo } else { fi };
                let valid = v.is_finite() && v > 0.0;
                if age > self.span_s {
                    if valid && age <= self.span_s + 0.4 {
                        prev_out_of_win = Some((age, v));
                    } else {
                        prev_out_of_win = None;
                    }
                    last_t = Some(t);
                    continue;
                }
                let gap = last_t
                    .map(|lt| t.saturating_duration_since(lt).as_secs_f64() > 0.28)
                    .unwrap_or(false);
                if (!valid || gap) && !cur.is_empty() {
                    segs.push(std::mem::take(&mut cur));
                }
                if !valid {
                    prev_out_of_win = None;
                    last_t = Some(t);
                    continue;
                }
                // Interpolate a single clean boundary crossing at x = px instead of clamping expired points!
                if cur.is_empty() {
                    if let Some((prev_age, prev_v)) = prev_out_of_win.take() {
                        let dt = prev_age - age;
                        if dt > 1e-6 && dt <= 0.28 {
                            let frac = ((self.span_s - age) / dt).clamp(0.0, 1.0);
                            let v_edge = prev_v * frac + v * (1.0 - frac);
                            cur.push((px, Self::y_of(v_edge, py, ph)));
                        }
                    }
                }
                let xx = x_of(t).clamp(px, pr);
                cur.push((xx, Self::y_of(v, py, ph)));
                any_visible = true;
                last_t = Some(t);
            }
            if !cur.is_empty() {
                segs.push(cur);
            }
            for seg in &segs {
                if seg.len() >= 2 && glow && !pal.high_contrast {
                    if let Some(fill_p) = catmull_rom_path(seg, Some(pb), Some((py, pb))) {
                        if let Some(shader) = LinearGradient::new(
                            Point::from_xy(0.0, py),
                            Point::from_xy(0.0, pb),
                            vec![
                                GradientStop::new(0.0, col.with_alpha_f(0.20).to_skia()),
                                GradientStop::new(1.0, col.with_alpha_f(0.0).to_skia()),
                            ],
                            SpreadMode::Pad,
                            Transform::identity(),
                        ) {
                            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                            pm.fill_path(&fill_p, &paint, FillRule::Winding, xf, None);
                        }
                    }
                }
                if let Some(path) = catmull_rom_path(seg, None, Some((py, pb))) {
                    if glow && !pal.high_contrast {
                        stroke_solid(pm, &path, col.with_alpha_f(0.24), width + 4.4, None, xf);
                    }
                    stroke_solid(pm, &path, col, width, None, xf);
                }
            }
            // Luminous live comet-head beacon at the freshest active output pitch sample
            if is_out && self.live {
                if let Some(&(t, _, fo)) = self.points.back() {
                    if fo.is_finite() && fo > 0.0 && now.duration_since(t).as_secs_f64() <= 0.35 {
                        let hx = x_of(t).clamp(px, pr);
                        let hy = Self::y_of(fo, py, ph);
                        if !pal.high_contrast {
                            if let Some(halo) = circle_path(hx, hy, 8.5) {
                                fill_solid(pm, &halo, col.with_alpha_f(0.28), xf);
                            }
                        }
                        if let Some(mid) = circle_path(hx, hy, 4.4) {
                            fill_solid(pm, &mid, col, xf);
                        }
                        if let Some(core) = circle_path(hx, hy, 2.2) {
                            fill_solid(pm, &core, Rgba::rgb(255, 255, 255), xf);
                        }
                    }
                }
            }
        }

        // Draw male/female reference scrim pills ABOVE splines so live curves never slice across the text!
        for (hi, col, label) in [
            (155.0, pal.male_band, "typical male"),
            (255.0, pal.female_band, "typical female"),
        ] {
            let y1 = Self::y_of(hi, py, ph);
            let lbl_y = if let Some((_, thi)) = self.target_band {
                let ty1 = Self::y_of(thi, py, ph);
                if (y1 - ty1).abs() < 15.0 {
                    (y1 - 15.0).max(py + 2.0)
                } else {
                    y1 + 2.0
                }
            } else {
                y1 + 2.0
            };
            let lbl_w = measure_text(label, 10.5, FontKind::SansBold) + 10.0;
            let lbl_x = (pr - lbl_w - 4.0).max(px + 4.0);
            if let Some(sp) = rounded_rect_path(lbl_x, lbl_y - 1.0, lbl_w, 15.0, 4.0) {
                fill_solid(
                    pm,
                    &sp,
                    pal.well.with_alpha_f(if pal.high_contrast { 0.96 } else { 0.84 }),
                    xf,
                );
            }
            draw_text_dpr(
                pm,
                label,
                lbl_x,
                lbl_y,
                lbl_w - 4.0,
                14.0,
                10.5,
                eff_dpr,
                FontKind::SansBold,
                Align::Right,
                col,
            );
        }

        // Hover crosshair & Hz/Note tooltip
        if let Some((hx, hy)) = self.hover {
            if !self.dragging_target && hx >= px && hx <= pr && hy >= py && hy <= pb {
                if let Some(vl) = line_path(hx, py, hx, pb) {
                    stroke_solid(pm, &vl, pal.muted.with_alpha_f(0.42), 1.0, Some(&[2.0, 3.0]), xf);
                }
                if let Some(hl) = line_path(px, hy, pr, hy) {
                    stroke_solid(pm, &hl, pal.muted.with_alpha_f(0.42), 1.0, Some(&[2.0, 3.0]), xf);
                }
                let hz = self.y_to_hz(hy, h);
                let tip = format!("{hz:.0} Hz · {}", hz_to_note(hz));
                let tw = (measure_text(&tip, 10.5, FontKind::Mono) + 16.0).max(96.0);
                let tx = if hx + tw + 10.0 < pr { hx + 8.0 } else { hx - tw - 8.0 };
                let ty = clamp_safe(hy - 10.0, py + 4.0, pb - 22.0);
                if let Some(tp) = rounded_rect_path(tx, ty, tw, 20.0, 6.0) {
                    fill_solid(pm, &tp, pal.popup.with_alpha_f(0.94), xf);
                    stroke_solid(pm, &tp, pal.card_border, 1.0, None, xf);
                }
                draw_text_dpr(pm, &tip, tx, ty, tw, 20.0, 10.5, eff_dpr, FontKind::Mono, Align::Center, pal.text);
            }
        }

        // Backend badge
        if !self.backend_badge.is_empty() {
            let bw = self.backend_badge_width(pw);
            let bx = px + 6.0;
            let by = py + 4.0;
            if let Some(bp) = rounded_rect_path(bx, by, bw, 19.0, 6.0) {
                fill_solid(pm, &bp, pal.popup.with_alpha_f(0.92), xf);
                stroke_solid(pm, &bp, pal.card_border, 1.0, None, xf);
            }
            draw_text_dpr(
                pm,
                &self.backend_badge,
                bx,
                by,
                bw,
                19.0,
                10.8,
                eff_dpr,
                FontKind::SansBold,
                Align::Center,
                pal.accent_hi,
            );
        }

        // Draggable target pill (sits beside backend badge when near top instead of colliding/clamping off-line)
        if let Some(tgt) = self.target_hz {
            let ty = Self::y_of(tgt, py, ph);
            let active = self.dragging_target
                || self.hover.map(|(hx, hy)| self.hit_target(hx, hy, w, h)).unwrap_or(false);
            let pill_w = 78.0;
            let (pill_x, pill_y) = self.target_pill_pos(px, py, pw, ph, ty, pill_w);
            if let Some(pp) = rounded_rect_path(pill_x, pill_y, pill_w, 18.0, 6.0) {
                fill_solid(pm, &pp, pal.popup.with_alpha_f(0.95), xf);
                stroke_solid(
                    pm,
                    &pp,
                    pal.target_line.with_alpha_f(if active { 0.90 } else { 0.55 }),
                    if active { 1.3 } else { 1.0 },
                    None,
                    xf,
                );
            }
            // Crisp vector up/down drag chevron on left of target pill (font-independent)
            let cx_ic = pill_x + 8.5;
            let cy_ic = pill_y + 9.0;
            let mut chev = PathBuilder::new();
            chev.move_to(cx_ic - 2.6, cy_ic - 1.4);
            chev.line_to(cx_ic, cy_ic - 4.2);
            chev.line_to(cx_ic + 2.6, cy_ic - 1.4);
            chev.move_to(cx_ic - 2.6, cy_ic + 1.4);
            chev.line_to(cx_ic, cy_ic + 4.2);
            chev.line_to(cx_ic + 2.6, cy_ic + 1.4);
            if let Some(cp) = chev.finish() {
                stroke_solid(pm, &cp, pal.target_line, 1.35, None, xf);
            }
            draw_text_dpr(
                pm,
                &format!("{tgt:.0} Hz"),
                pill_x + 14.0,
                pill_y,
                pill_w - 18.0,
                18.0,
                10.0,
                eff_dpr,
                FontKind::Mono,
                Align::Center,
                pal.target_line,
            );
        }

        if !any_visible {
            let msg = if self.live {
                "Speak to see your live pitch"
            } else {
                "Go Live to see pitch trace"
            };
            let mw = (measure_text(msg, 11.4, FontKind::Sans) + 22.0).min(pw - 16.0);
            let mh = 26.0;
            // Anchor clear of the right-aligned "typical male/female" band labels on narrow viewports
            let mx = if pw < 360.0 {
                (px + (pw - mw) * 0.36).max(px + 6.0)
            } else {
                px + (pw - mw) * 0.5
            };
            let my = py + (ph - mh) * 0.56;
            if let Some(pill) = rounded_rect_path(mx, my, mw, mh, 13.0) {
                fill_solid(pm, &pill, pal.popup.with_alpha_f(if pal.high_contrast { 1.0 } else { 0.92 }), xf);
                stroke_solid(pm, &pill, pal.card_border, 1.0, None, xf);
            }
            draw_text_dpr(pm, msg, mx, my, mw, mh, 11.4, eff_dpr, FontKind::Sans, Align::Center, pal.text.with_alpha_f(0.88));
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
        let (px, py, pw, ph) = Self::plot_rect(w, h);
        let pb = py + ph;
        let pr = px + pw;

        if let Some(bg) = Rect::from_xywh(0.0, 0.0, w, h) {
            pm.fill_rect(bg, &solid_paint(pal.well), xf, None);
        }

        for (lo, hi, col) in [
            (85.0, 155.0, pal.male_band),
            (165.0, 255.0, pal.female_band),
        ] {
            let y1 = Self::y_of(hi, py, ph);
            let y2 = Self::y_of(lo, py, ph);
            if let Some(rect) = Rect::from_xywh(px, y1, pw, (y2 - y1).max(1.0)) {
                if pal.high_contrast {
                    pm.fill_rect(rect, &solid_paint(col.with_alpha_f(0.08)), xf, None);
                } else if let Some(shader) = LinearGradient::new(
                    Point::from_xy(px, 0.0),
                    Point::from_xy(pr, 0.0),
                    vec![
                        GradientStop::new(0.0, col.with_alpha_f(0.02).to_skia()),
                        GradientStop::new(
                            1.0,
                            col.with_alpha_f(if pal.is_light { 0.12 } else { 0.14 }).to_skia(),
                        ),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                    pm.fill_rect(rect, &paint, xf, None);
                }
            }
        }

        if let Some((tlo, thi)) = self.target_band {
            let y1 = Self::y_of(thi, py, ph);
            let y2 = Self::y_of(tlo, py, ph);
            if let Some(rect) = Rect::from_xywh(px, y1, pw, (y2 - y1).max(1.0)) {
                pm.fill_rect(rect, &solid_paint(pal.green.with_alpha_f(0.16)), xf, None);
            }
            for yy in [y1, y2] {
                if let Some(lp) = line_path(px, yy, pr, yy) {
                    stroke_solid(pm, &lp, pal.green.with_alpha_f(0.68), 1.2, Some(&[5.0, 4.0]), xf);
                }
            }
        }

        let grid_pts: &[(&str, f64)] = if self.singing_grid {
            &[("C3", 130.8), ("E3", 164.8), ("G3", 196.0), ("A3", 220.0), ("C4", 261.6), ("E4", 329.6)]
        } else {
            &[("80", 80.0), ("100", 100.0), ("130", 130.0), ("160", 160.0), ("200", 200.0), ("250", 250.0), ("320", 320.0)]
        };
        let mut last_lbl_y: Option<f32> = None;
        for &(lbl, f) in grid_pts {
            let y = Self::y_of(f, py, ph);
            if let Some(lp) = line_path(px, y, pr, y) {
                stroke_solid(pm, &lp, pal.chart_grid, 1.0, None, xf);
            }
            // Cull colliding Y-axis labels on short charts (e.g. 1120x680 min window)
            if last_lbl_y.is_none_or(|ly| (y - ly).abs() >= 15.0) {
                draw_text_dpr(pm, lbl, 2.0, y - 7.0, 39.0, 14.0, 10.0, dpr, FontKind::Mono, Align::Right, pal.muted.with_alpha_f(0.9));
                last_lbl_y = Some(y);
            }
        }
        draw_text_dpr(pm, &format!("−{} s", self.span_s as i32), px, pb + 4.0, 80.0, 14.0, 10.5, dpr, FontKind::Sans, Align::Left, pal.muted.with_alpha_f(0.9));
        draw_text_dpr(pm, "now", pr - 50.0, pb + 4.0, 50.0, 14.0, 10.5, dpr, FontKind::Sans, Align::Right, pal.muted.with_alpha_f(0.9));
        draw_text_dpr(pm, if self.singing_grid { "Note" } else { "Hz" }, 2.0, 2.0, 39.0, 13.0, 10.5, dpr, FontKind::Sans, Align::Right, pal.muted.with_alpha_f(0.9));
    }
}

