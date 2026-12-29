//! Vocal Weight Gauge (H1*-H2*) and Resonance / VTL Indicator Bar.

use slint::Image;
use tiny_skia::{FillRule, GradientStop, LinearGradient, Paint, Point, SpreadMode, Transform};

use crate::theme::{Rgba, ThemePalette};
use super::primitives::{
    circle_path, fill_solid, line_path, render_hidpi_direct, rounded_rect_path, stroke_solid,
};
use super::text::{draw_text_dpr, Align, FontKind};

// --------------------------------------------------------------------------- 4. Vocal Weight Gauge & Resonance Bar

pub fn render_vocal_weight(w_px: u32, h_px: u32, h12: f64, h1_boost: f64, has_data: bool, show_shift: bool, pal: &ThemePalette) -> Image {
    render_vocal_weight_hidpi(w_px, h_px, 1.0, h12, h1_boost, has_data, show_shift, pal)
}

#[allow(clippy::too_many_arguments)]
pub fn render_vocal_weight_hidpi(
    w_log: u32,
    h_log: u32,
    dpr: f32,
    h12: f64,
    h1_boost: f64,
    has_data: bool,
    show_shift: bool,
    pal: &ThemePalette,
) -> Image {
    render_hidpi_direct(w_log, h_log, 100, 42, dpr, |pm, w, h, eff_dpr| {
    let xf = Transform::from_scale(eff_dpr, eff_dpr);
    let bx = 6.0;
    let by = if h < 46.0 { 17.0 } else { 20.0 };
    let bw = (w - 12.0).max(20.0);
    let bh = if h < 46.0 { 8.0 } else { 10.0 };

    if let Some(clip) = rounded_rect_path(bx, by, bw, bh, 5.0) {
        if pal.high_contrast {
            fill_solid(pm, &clip, pal.track, xf);
        } else if let Some(shader) = LinearGradient::new(
            Point::from_xy(bx, 0.0),
            Point::from_xy(bx + bw, 0.0),
            vec![
                GradientStop::new(0.0, pal.male_band.with_alpha_f(0.45).to_skia()),
                GradientStop::new(0.5, pal.accent_hi.with_alpha_f(0.35).to_skia()),
                GradientStop::new(1.0, pal.female_band.with_alpha_f(0.50).to_skia()),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
            pm.fill_path(&clip, &paint, FillRule::Winding, xf, None);
        }
        stroke_solid(pm, &clip, pal.card_border, 1.0, None, xf);
    }
    if !pal.high_contrast {
        if let Some(sp) = line_path(bx + 4.0, by + 1.0, bx + bw - 4.0, by + 1.0) {
            stroke_solid(pm, &sp, Rgba::rgb(255, 255, 255).with_alpha_f(if pal.is_light { 0.65 } else { 0.24 }), 1.0, None, xf);
        }
    }

    let title = if bw < 260.0 { "Vocal weight" } else { "Vocal weight (H1*−H2*)" };
    draw_text_dpr(pm, title, bx, 2.0, bw * 0.50, 15.0, 10.8, eff_dpr, FontKind::SansBold, Align::Left, pal.muted);
    let val_txt = if !has_data || !h12.is_finite() {
        "waiting…".to_string()
    } else if show_shift && h1_boost.is_finite() && h1_boost.abs() >= 0.05 {
        format!("{h12:+.1} dB · Δ{h1_boost:+.1}")
    } else {
        format!("{h12:+.1} dB")
    };
    draw_text_dpr(pm, &val_txt, bx + bw * 0.48, 2.0, bw * 0.52, 15.0, 10.8, eff_dpr, FontKind::Mono, Align::Right, pal.accent_hi);

    if has_data && h12.is_finite() {
        let boost = if show_shift && h1_boost.is_finite() { h1_boost } else { 0.0 };
        let eff = (h12 + boost).clamp(-4.0, 18.0);
        let mx = bx + ((eff + 4.0) / 22.0) as f32 * bw;
        let cy = by + bh * 0.5;
        if !pal.high_contrast {
            if let Some(halo) = circle_path(mx, cy, 7.5) {
                fill_solid(pm, &halo, pal.accent2.with_alpha_f(0.35), xf);
            }
        }
        if let Some(dot) = circle_path(mx, cy, 4.2) {
            fill_solid(pm, &dot, Rgba::rgb(255, 255, 255), xf);
            if pal.is_light || pal.high_contrast {
                stroke_solid(pm, &dot, pal.accent2_hi, 1.5, None, xf);
            }
        }
    }

    draw_text_dpr(pm, "Heavy / full", bx, by + bh + 3.0, 90.0, 14.0, 10.0, eff_dpr, FontKind::Sans, Align::Left, pal.muted.with_alpha_f(0.85));
    draw_text_dpr(pm, "Balanced", bx + bw * 0.5 - 40.0, by + bh + 3.0, 80.0, 14.0, 10.0, eff_dpr, FontKind::Sans, Align::Center, pal.muted.with_alpha_f(0.85));
    draw_text_dpr(pm, "Light / airy", bx + bw - 90.0, by + bh + 3.0, 90.0, 14.0, 10.0, eff_dpr, FontKind::Sans, Align::Right, pal.muted.with_alpha_f(0.85));
    })
}

pub fn render_resonance_bar(w_px: u32, h_px: u32, timbre: f64, f1: f64, f2: f64, pal: &ThemePalette) -> Image {
    render_resonance_bar_hidpi(w_px, h_px, 1.0, timbre, f1, f2, pal)
}

pub fn render_resonance_bar_hidpi(
    w_log: u32,
    h_log: u32,
    dpr: f32,
    timbre: f64,
    f1: f64,
    f2: f64,
    pal: &ThemePalette,
) -> Image {
    render_hidpi_direct(w_log, h_log, 100, 26, dpr, |pm, w, h, eff_dpr| {
    let xf = Transform::from_scale(eff_dpr, eff_dpr);
    let bx = 6.0;
    let compact = h < 29.0;
    let by = if compact { 2.5 } else { 4.0 };
    let bw = (w - 12.0).max(20.0);
    let bh = if compact { 8.0 } else { 9.0 };
    let lbl_y = by + bh + if compact { 2.0 } else { 3.0 };
    let lbl_h = if compact { 13.0 } else { 14.0 };
    let x_of = |hz: f64| bx + ((hz - 1100.0) / 500.0).clamp(0.0, 1.0) as f32 * bw;

    if let Some(bg) = rounded_rect_path(bx, by, bw, bh, 5.0) {
        fill_solid(pm, &bg, if pal.high_contrast { pal.track } else { pal.well }, xf);
        if !pal.high_contrast {
            let c_m = pal.male_band.with_alpha_f(0.40).to_skia();
            let c_a = pal.accent_hi.with_alpha_f(0.40).to_skia();
            let c_f = pal.female_band.with_alpha_f(0.42).to_skia();
            let p1 = ((1295.0 - 1100.0) / 500.0) as f32;
            let p2 = ((1370.0 - 1100.0) / 500.0) as f32;
            let feather = 0.032_f32;
            if let Some(shader) = LinearGradient::new(
                Point::from_xy(bx, by),
                Point::from_xy(bx + bw, by),
                vec![
                    GradientStop::new(0.0, c_m),
                    GradientStop::new((p1 - feather).max(0.0), c_m),
                    GradientStop::new((p1 + feather).min(1.0), c_a),
                    GradientStop::new((p2 - feather).max(0.0), c_a),
                    GradientStop::new((p2 + feather).min(1.0), c_f),
                    GradientStop::new(1.0, c_f),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                pm.fill_path(&bg, &paint, FillRule::Winding, xf, None);
            }
        }
        stroke_solid(pm, &bg, pal.card_border, 1.0, None, xf);
    }
    if !pal.high_contrast {
        if let Some(sp) = line_path(bx + 4.0, by + 1.0, bx + bw - 4.0, by + 1.0) {
            stroke_solid(pm, &sp, Rgba::rgb(255, 255, 255).with_alpha_f(if pal.is_light { 0.65 } else { 0.24 }), 1.0, None, xf);
        }
    }
    if timbre > 0.0 && timbre.is_finite() {
        let mx = x_of(timbre);
        let cy = by + bh * 0.5;
        if !pal.high_contrast {
            if let Some(halo) = circle_path(mx, cy, 7.5) {
                fill_solid(pm, &halo, pal.accent2_hi.with_alpha_f(0.38), xf);
            }
        }
        if let Some(dot) = circle_path(mx, cy, 4.5) {
            fill_solid(pm, &dot, Rgba::rgb(255, 255, 255), xf);
            if pal.is_light || pal.high_contrast {
                stroke_solid(pm, &dot, pal.accent2_hi, 1.5, None, xf);
            }
        }
    }
    draw_text_dpr(pm, "male zone", bx, lbl_y, 88.0, lbl_h, 10.2, eff_dpr, FontKind::Sans, Align::Left, pal.muted);
    draw_text_dpr(pm, "female zone", bx + bw - 92.0, lbl_y, 92.0, lbl_h, 10.2, eff_dpr, FontKind::Sans, Align::Right, pal.muted);
    if f1.is_finite() && f2.is_finite() && f1 > 0.0 && f2 > 0.0 && bw >= 240.0 {
        draw_text_dpr(pm, &format!("F1 {f1:.0} · F2 {f2:.0} Hz"), bx + 80.0, lbl_y, bw - 160.0, lbl_h, 10.4, eff_dpr, FontKind::SansBold, Align::Center, pal.accent_hi);
    }
    })
}

