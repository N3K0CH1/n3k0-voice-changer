//! Audio Level Meter + RMS/Peak-Hold Smoother & Draggable Gate Threshold.

use std::time::Instant;

use slint::Image;
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Point, SpreadMode, Transform,
};

use crate::theme::{Rgba, ThemePalette};
use super::primitives::{
    circle_path, fill_solid, line_path, render_hidpi_direct, rounded_rect_path, stroke_solid,
};

// --------------------------------------------------------------------------- 7. Level Meter + RMS/Peak-Hold Smoother & Draggable Gate

/// Smooth ballistic level meter tracker: instant attack, -2 dB/frame RMS decay,
/// 1.4 s peak hold with smooth fallback, and click-to-clear latched clip LED.
#[derive(Debug, Clone)]
pub struct MeterSmoother {
    pub rms_db: f64,
    pub peak_hold_db: f64,
    pub peak_hold_at: Instant,
    pub clipped: bool,
}

impl Default for MeterSmoother {
    fn default() -> Self {
        Self {
            rms_db: -90.0,
            peak_hold_db: -90.0,
            peak_hold_at: Instant::now(),
            clipped: false,
        }
    }
}

impl MeterSmoother {
    pub fn update(&mut self, raw_rms: f64, raw_peak: f64) {
        let rms = if raw_rms.is_finite() { raw_rms.clamp(-90.0, 0.0) } else { -90.0 };
        let pk = if raw_peak.is_finite() { raw_peak.clamp(-90.0, 0.0) } else { -90.0 };
        if rms >= self.rms_db {
            self.rms_db = rms;
        } else {
            self.rms_db = (self.rms_db - 2.0).max(rms);
        }
        let now = Instant::now();
        if pk >= self.peak_hold_db {
            self.peak_hold_db = pk;
            self.peak_hold_at = now;
        } else if now.duration_since(self.peak_hold_at).as_secs_f64() > 1.4 {
            self.peak_hold_db = (self.peak_hold_db - 1.5).max(pk);
        }
        if pk > -0.3 {
            self.clipped = true;
        }
    }

    pub fn decay_idle(&mut self) -> bool {
        let prev_rms = self.rms_db;
        let prev_pk = self.peak_hold_db;
        self.update(-90.0, -90.0);
        (self.rms_db - prev_rms).abs() > 0.05 || (self.peak_hold_db - prev_pk).abs() > 0.05
    }

    pub fn clear_clip(&mut self) {
        self.clipped = false;
    }

    pub fn reset(&mut self) {
        self.rms_db = -90.0;
        self.peak_hold_db = -90.0;
        self.clipped = false;
    }
}

/// Convert logical x coordinate on the dock Mic meter to a noise-gate threshold in `[-80, -25] dB`.
pub fn meter_x_to_gate_db(x: f32, w: f32) -> f64 {
    if !x.is_finite() || !w.is_finite() {
        return -80.0;
    }
    let frac = ((x - 0.5) / (w - 1.0).max(1.0)).clamp(0.0, 1.0) as f64;
    (-80.0 + frac * 80.0).clamp(-80.0, -25.0).round()
}

#[allow(clippy::too_many_arguments)]
pub fn render_level_meter(
    w_px: u32,
    h_px: u32,
    rms_db: f64,
    peak_db: f64,
    clipped: bool,
    marker_db: Option<f64>,
    draggable_marker: bool,
    col_a: Rgba,
    col_b: Rgba,
    pal: &ThemePalette,
) -> Image {
    render_level_meter_hidpi(w_px, h_px, 1.0, rms_db, peak_db, clipped, marker_db, draggable_marker, col_a, col_b, pal)
}

#[allow(clippy::too_many_arguments)]
pub fn render_level_meter_hidpi(
    w_log: u32,
    h_log: u32,
    dpr: f32,
    rms_db: f64,
    peak_db: f64,
    clipped: bool,
    marker_db: Option<f64>,
    draggable_marker: bool,
    col_a: Rgba,
    col_b: Rgba,
    pal: &ThemePalette,
) -> Image {
    render_hidpi_direct(w_log, h_log, 40, 14, dpr, |pm, w, h, eff_dpr| {
    let xf = Transform::from_scale(eff_dpr, eff_dpr);
    let (rx, ry, rw, rh) = (0.5, 2.0, w - 1.0, (h - 4.0).max(8.0));
    let norm = |db: f64| ((db + 80.0) / 80.0).clamp(0.0, 1.0) as f32;

    if let Some(bg) = rounded_rect_path(rx, ry, rw, rh, rh * 0.5) {
        fill_solid(pm, &bg, pal.well, xf);
    }
    let fw = rw * norm(rms_db);
    if fw > 1.5 {
        if let Some(fp) = rounded_rect_path(rx, ry, fw, rh, rh * 0.5) {
            if pal.high_contrast {
                fill_solid(pm, &fp, if clipped { pal.red } else { col_a }, xf);
            } else if let Some(shader) = LinearGradient::new(
                Point::from_xy(rx, 0.0),
                Point::from_xy(rx + rw, 0.0),
                vec![
                    GradientStop::new(0.0, col_a.to_skia()),
                    GradientStop::new(0.76, col_b.to_skia()),
                    GradientStop::new(0.91, pal.amber.to_skia()),
                    GradientStop::new(1.0, pal.red.to_skia()),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                pm.fill_path(&fp, &paint, FillRule::Winding, xf, None);
            }
        }
    }
    let tick_col = if pal.is_light { pal.text.with_alpha_f(0.22) } else { Rgba::rgba(255, 255, 255, 42) };
    for db in [-60.0, -48.0, -36.0, -24.0, -12.0, -6.0] {
        let tx = rx + rw * norm(db);
        if let Some(tl) = line_path(tx, ry + 2.5, tx, ry + rh - 2.5) {
            stroke_solid(pm, &tl, tick_col, 1.0, None, xf);
        }
    }
    if let Some(bd) = rounded_rect_path(rx, ry, rw, rh, rh * 0.5) {
        stroke_solid(pm, &bd, pal.card_border, 1.0, None, xf);
    }
    if let Some(mdb) = marker_db.filter(|v| v.is_finite()) {
        let mx = rx + rw * norm(mdb);
        if let Some(ml) = line_path(mx, ry - 0.5, mx, ry + rh + 0.5) {
            stroke_solid(pm, &ml, pal.target_line, 2.2, None, xf);
        }
        if draggable_marker {
            let mut pb = PathBuilder::new();
            pb.move_to(mx - 4.0, ry - 1.5);
            pb.line_to(mx + 4.0, ry - 1.5);
            pb.line_to(mx, ry + 3.4);
            pb.close();
            if let Some(tri) = pb.finish() {
                fill_solid(pm, &tri, pal.target_line, xf);
            }
        }
    }
    if peak_db.is_finite() && peak_db > -80.0 {
        let px = rx + rw * norm(peak_db);
        let pcol = if peak_db > -1.0 {
            pal.red
        } else if pal.is_light {
            pal.text
        } else {
            Rgba::rgb(255, 255, 255)
        };
        if let Some(pl) = line_path(px, ry + 1.5, px, ry + rh - 1.5) {
            stroke_solid(pm, &pl, pcol, 2.0, None, xf);
        }
    }
    if clipped {
        if let Some(dot) = circle_path(rx + rw - 6.0, ry + rh * 0.5, 4.0) {
            fill_solid(pm, &dot, pal.red, xf);
        }
    }
    })
}

