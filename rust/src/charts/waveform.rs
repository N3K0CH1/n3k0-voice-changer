//! Test Lab Interactive Waveform Player (Cached Bars + Playhead).

use std::cell::RefCell;

use slint::Image;
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Paint, Pixmap, Point, Rect, SpreadMode, Transform,
};

use crate::theme::{Rgba, ThemePalette};
use super::primitives::{
    circle_path, clamp_safe, fill_solid, hidpi_dims, line_path, pal_fingerprint,
    render_hidpi_cached, rounded_rect_path, solid_paint, stroke_solid,
};
use super::text::{draw_text_dpr, Align, FontKind};

// --------------------------------------------------------------------------- 6. Waveform Player (Test Lab, Cached Bars + HiDPI)

#[derive(Clone, Copy, PartialEq, Eq)]
struct WaveBgKey {
    pw: u32,
    ph: u32,
    dpr_q: u16,
    pal_fp: u64,
    playing_original: bool,
    wet_fp: u64,
    dry_fp: u64,
}

fn peaks_fingerprint(peaks: &[f32]) -> u64 {
    let mut h: u64 = peaks.len() as u64;
    for &p in peaks {
        h = h
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            .wrapping_add(p.to_bits() as u64);
    }
    h
}

pub struct WaveformState {
    pub wet_peaks: Vec<f32>,
    pub dry_peaks: Vec<f32>,
    pub duration_s: f64,
    pub playhead: f64,
    pub playing_original: bool,
    pub hover_x: Option<f32>,
    pub dragging: bool,
    bg_cache: RefCell<Option<(WaveBgKey, Pixmap)>>,
}

impl Default for WaveformState {
    fn default() -> Self {
        Self {
            wet_peaks: Vec::new(),
            dry_peaks: Vec::new(),
            duration_s: 0.0,
            playhead: 0.0,
            playing_original: false,
            hover_x: None,
            dragging: false,
            bg_cache: RefCell::new(None),
        }
    }
}

impl WaveformState {
    pub fn x_to_frac(x: f32, w: f32) -> f64 {
        if !x.is_finite() || !w.is_finite() {
            return 0.0;
        }
        (((x - 10.0) / (w - 20.0).max(1.0)).clamp(0.0, 1.0)) as f64
    }

    pub fn render(&self, w_px: u32, h_px: u32, pal: &ThemePalette) -> Image {
        self.render_hidpi(w_px, h_px, 1.0, pal)
    }

    pub fn render_hidpi(&self, w_log: u32, h_log: u32, dpr: f32, pal: &ThemePalette) -> Image {
        let (phys_w, phys_h, w, h, eff_dpr) = hidpi_dims(w_log, h_log, 120, 96, dpr);
        let xf = Transform::from_scale(eff_dpr, eff_dpr);
        let (rx, ry, rw, rh) = (10.0, 10.0, (w - 20.0).max(20.0), (h - 32.0).max(20.0));
        let rb = ry + rh;

        let empty = self.wet_peaks.is_empty() && self.dry_peaks.is_empty();
        let key = WaveBgKey {
            pw: phys_w,
            ph: phys_h,
            dpr_q: (eff_dpr * 100.0).round() as u16,
            pal_fp: pal_fingerprint(pal),
            playing_original: self.playing_original,
            wet_fp: peaks_fingerprint(&self.wet_peaks),
            dry_fp: peaks_fingerprint(&self.dry_peaks),
        };

        render_hidpi_cached(
            &self.bg_cache,
            key,
            phys_w,
            phys_h,
            |pm| {
                if let Some(bg) = Rect::from_xywh(0.0, 0.0, w, h) {
                    pm.fill_rect(bg, &solid_paint(pal.well), xf, None);
                }
                if empty {
                    #[cfg(target_os = "android")]
                    let hint = "Record a test phrase or pick an audio file";
                    #[cfg(not(target_os = "android"))]
                    let hint = "Record a test clip or drop an audio file to compare Original vs Changed";
                    draw_text_dpr(
                        pm,
                        hint,
                        rx,
                        ry,
                        rw,
                        rh,
                        12.0,
                        eff_dpr,
                        FontKind::Sans,
                        Align::Center,
                        pal.muted,
                    );
                    return;
                }
                let cy = ry + rh * 0.5;
                if let Some(cl) = line_path(rx, cy, rx + rw, cy) {
                    stroke_solid(pm, &cl, pal.chart_grid, 1.0, None, xf);
                }
                let half_h = rh * 0.44;
                let layers: [(&[f32], Rgba, bool); 2] = if self.playing_original {
                    [(&self.wet_peaks, pal.accent2_hi, false), (&self.dry_peaks, pal.input_col, true)]
                } else {
                    [(&self.dry_peaks, pal.input_col, false), (&self.wet_peaks, pal.accent2_hi, true)]
                };
                for (peaks, col, active) in layers {
                    if peaks.is_empty() {
                        continue;
                    }
                    let bw = rw / peaks.len() as f32;
                    let active_grad = if active && !pal.high_contrast {
                        let edge_col = if self.playing_original { pal.accent_hi } else { pal.accent2_hi };
                        let mid_col = if self.playing_original { pal.input_col } else { pal.accent_hi };
                        LinearGradient::new(
                            Point::from_xy(0.0, cy - half_h),
                            Point::from_xy(0.0, cy + half_h),
                            vec![
                                GradientStop::new(0.0, edge_col.with_alpha_f(0.95).to_skia()),
                                GradientStop::new(0.5, mid_col.with_alpha_f(0.84).to_skia()),
                                GradientStop::new(1.0, edge_col.with_alpha_f(0.95).to_skia()),
                            ],
                            SpreadMode::Pad,
                            Transform::identity(),
                        )
                        .map(|shader| Paint { shader, anti_alias: true, ..Paint::default() })
                    } else {
                        None
                    };
                    let fill = col.with_alpha_f(if active { 0.88 } else { 0.24 });
                    for (i, &amp) in peaks.iter().enumerate() {
                        let bh = (amp.clamp(0.0, 1.0) * half_h).max(2.0);
                        let x = rx + i as f32 * bw;
                        if let Some(bar) = rounded_rect_path(x, cy - bh, (bw - 1.0).max(1.5), bh * 2.0, 1.4) {
                            if let Some(ref paint) = active_grad {
                                pm.fill_path(&bar, paint, FillRule::Winding, xf, None);
                            } else {
                                fill_solid(pm, &bar, fill, xf);
                            }
                        }
                    }
                }
            },
            |pm| {
                if empty {
                    return;
                }
                if !self.dragging {
                    if let Some(hx) = self.hover_x {
                        if self.duration_s > 0.0 && hx >= rx && hx <= rx + rw {
                            if let Some(hl) = line_path(hx, ry, hx, rb) {
                                stroke_solid(pm, &hl, pal.muted.with_alpha_f(0.45), 1.0, Some(&[2.0, 3.0]), xf);
                            }
                            let ht = Self::x_to_frac(hx, w) * self.duration_s;
                            let px_pill = clamp_safe(hx - 22.0, rx, rx + rw - 44.0);
                            if let Some(pp) = rounded_rect_path(px_pill, ry + 2.0, 44.0, 15.0, 4.0) {
                                fill_solid(pm, &pp, pal.popup.with_alpha_f(0.92), xf);
                            }
                            draw_text_dpr(pm, &format!("{ht:.1}s"), px_pill, ry + 2.0, 44.0, 15.0, 9.5, eff_dpr, FontKind::Mono, Align::Center, pal.text);
                        }
                    }
                }

                let ph_clamped = if self.playhead.is_finite() { self.playhead.clamp(0.0, 1.0) } else { 0.0 };
                let dur_safe = if self.duration_s.is_finite() { self.duration_s.max(0.0) } else { 0.0 };
                let plx = rx + (ph_clamped as f32) * rw;
                let head_col = if pal.is_light { pal.text } else { Rgba::rgb(255, 255, 255) };
                if let Some(pl) = line_path(plx, ry, plx, rb) {
                    if !pal.high_contrast {
                        let halo_col = if self.playing_original { pal.input_col } else { pal.accent2_hi };
                        stroke_solid(pm, &pl, halo_col.with_alpha_f(0.28), 6.0, None, xf);
                    }
                    stroke_solid(pm, &pl, head_col, 2.0, None, xf);
                }
                if let Some(cap) = circle_path(plx, ry + 2.0, 3.4) {
                    fill_solid(pm, &cap, head_col, xf);
                }

                let cur_s = ph_clamped * dur_safe;
                draw_text_dpr(pm, &format!("{cur_s:.1}s / {dur_safe:.1}s"), rx, rb + 4.0, 160.0, 14.0, 10.2, eff_dpr, FontKind::Mono, Align::Left, pal.muted);
                let mode_s = if self.playing_original { "ORIGINAL" } else { "CHANGED" };
                draw_text_dpr(pm, mode_s, rx + rw - 110.0, rb + 4.0, 110.0, 14.0, 10.2, eff_dpr, FontKind::Mono, Align::Right, if self.playing_original { pal.input_col } else { pal.accent2_hi });
            },
        )
    }
}

