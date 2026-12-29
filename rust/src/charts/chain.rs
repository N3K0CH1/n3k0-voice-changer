//! Live DSP Signal Chain Pipeline Strip.

use slint::Image;
use tiny_skia::{
    FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Point, SpreadMode, Transform,
};

use crate::theme::{Rgba, ThemePalette};
use super::primitives::{
    circle_path, fill_solid, render_hidpi_direct, rounded_rect_path, stroke_solid,
};
use super::text::{draw_text_dpr, elide_text, Align, FontKind};

// --------------------------------------------------------------------------- 5. Signal Chain Strip

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainStage {
    pub id: &'static str,
    pub label: String,
    pub sub: String,
    pub active: bool,
    pub accent: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SignalChainState {
    pub stages: Vec<ChainStage>,
    pub hover: i32,
    pub bypassed: bool,
    pub muted: bool,
}

impl Default for SignalChainState {
    fn default() -> Self {
        Self {
            stages: vec![
                ChainStage { id: "mic", label: "Mic".into(), sub: "48kHz".into(), active: false, accent: false },
                ChainStage { id: "aec", label: "AEC".into(), sub: "off".into(), active: false, accent: false },
                ChainStage { id: "denoise", label: "Denoise".into(), sub: "off".into(), active: false, accent: false },
                ChainStage { id: "engine", label: "HNM-PSOLA".into(), sub: "85 ms".into(), active: false, accent: true },
                ChainStage { id: "studio", label: "Resonance".into(), sub: "EQ + SF".into(), active: false, accent: false },
                ChainStage { id: "gate", label: "Dynamics".into(), sub: "ready".into(), active: false, accent: false },
                ChainStage { id: "polish", label: "FlashSR".into(), sub: "off".into(), active: false, accent: false },
                ChainStage { id: "out", label: "Virtual Mic".into(), sub: "ready".into(), active: false, accent: true },
            ],
            hover: -1,
            bypassed: false,
            muted: false,
        }
    }
}

impl SignalChainState {
    fn stage_rects(&self, w: f32, h: f32) -> Vec<(f32, f32, f32, f32)> {
        let n = self.stages.len();
        let gap = 8.0;
        let avail = (w - 4.0 - gap * (n.saturating_sub(1) as f32)).max(8.0);
        let weights: Vec<f32> = self
            .stages
            .iter()
            .map(|st| {
                7.4_f32
                    .max(st.label.chars().count() as f32 * 1.28 + 2.0)
                    .max(st.sub.chars().count() as f32 * 1.15 + 1.4)
            })
            .collect();
        let wsum: f32 = weights.iter().sum::<f32>().max(1.0);
        let bh = (h - 8.0).max(20.0);
        let mut rects = Vec::with_capacity(n);
        let mut cur_x = 2.0;
        for wt in weights {
            let sw = avail * (wt / wsum);
            rects.push((cur_x, 4.0, sw, bh));
            cur_x += sw + gap;
        }
        rects
    }

    pub fn hit_stage(&self, x: f32, y: f32, w: f32, h: f32) -> Option<&'static str> {
        for (i, &(rx, ry, rw, rh)) in self.stage_rects(w, h).iter().enumerate() {
            if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                return Some(self.stages[i].id);
            }
        }
        None
    }

    pub fn hover_index(&self, x: f32, y: f32, w: f32, h: f32) -> i32 {
        for (i, &(rx, ry, rw, rh)) in self.stage_rects(w, h).iter().enumerate() {
            if x >= rx && x <= rx + rw && y >= ry && y <= ry + rh {
                return i as i32;
            }
        }
        -1
    }

    pub fn render(&self, w_px: u32, h_px: u32, pal: &ThemePalette) -> Image {
        self.render_hidpi(w_px, h_px, 1.0, pal)
    }

    pub fn render_hidpi(&self, w_log: u32, h_log: u32, dpr: f32, pal: &ThemePalette) -> Image {
        render_hidpi_direct(w_log, h_log, 240, 48, dpr, |pm, w, h, eff_dpr| {
        let xf = Transform::from_scale(eff_dpr, eff_dpr);
        let rects = self.stage_rects(w, h);
        let gap = 8.0;

        for (i, (st, &(rx, ry, rw, rh))) in self.stages.iter().zip(rects.iter()).enumerate() {
            if i > 0 {
                let cy = ry + rh * 0.5;
                let cx = rx - gap * 0.5;
                let mut chev = PathBuilder::new();
                chev.move_to(cx - 1.5, cy - 3.0);
                chev.line_to(cx + 1.5, cy);
                chev.line_to(cx - 1.5, cy + 3.0);
                if let Some(cp) = chev.finish() {
                    stroke_solid(
                        pm,
                        &cp,
                        if st.active { pal.accent_hi } else { pal.muted }.with_alpha_f(0.65),
                        1.4,
                        None,
                        xf,
                    );
                }
            }
            let hovered = self.hover == i as i32;
            if let Some(box_p) = rounded_rect_path(rx, ry, rw, rh, 9.0) {
                if st.active && st.accent {
                    if pal.high_contrast {
                        fill_solid(pm, &box_p, if hovered { pal.surface_hi } else { pal.surface }, xf);
                        stroke_solid(pm, &box_p, pal.accent_hi, if hovered { 2.0 } else { 1.6 }, None, xf);
                    } else {
                        if let Some(shader) = LinearGradient::new(
                            Point::from_xy(rx, ry),
                            Point::from_xy(rx + rw, ry + rh),
                            vec![
                                GradientStop::new(0.0, pal.accent.with_alpha_f(if hovered { 0.28 } else { 0.20 }).to_skia()),
                                GradientStop::new(1.0, pal.accent2.with_alpha_f(if hovered { 0.24 } else { 0.15 }).to_skia()),
                            ],
                            SpreadMode::Pad,
                            Transform::identity(),
                        ) {
                            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                            pm.fill_path(&box_p, &paint, FillRule::Winding, xf, None);
                        }
                        stroke_solid(pm, &box_p, pal.accent_hi.with_alpha_f(if hovered { 0.88 } else { 0.58 }), 1.3, None, xf);
                    }
                } else if pal.high_contrast {
                    fill_solid(pm, &box_p, if hovered { pal.surface_hi } else { pal.surface }, xf);
                    stroke_solid(pm, &box_p, if hovered { pal.accent_hi } else { pal.card_border }, 1.2, None, xf);
                } else {
                    let top_c = if hovered { pal.surface_hi } else if pal.is_light { Rgba::rgb(255, 255, 255) } else { pal.surface_hi.with_alpha_f(0.92) };
                    let bot_c = pal.surface;
                    if let Some(shader) = LinearGradient::new(
                        Point::from_xy(rx, ry),
                        Point::from_xy(rx, ry + rh),
                        vec![
                            GradientStop::new(0.0, top_c.to_skia()),
                            GradientStop::new(1.0, bot_c.to_skia()),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    ) {
                        let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                        pm.fill_path(&box_p, &paint, FillRule::Winding, xf, None);
                    }
                    stroke_solid(pm, &box_p, if hovered { pal.accent_hi } else { pal.card_border }, 1.0, None, xf);
                }
            }

            // Crisp 1px overhead specular rim catch on top-lit stage card
            if !pal.high_contrast && rw > 18.0 {
                let mut sp = PathBuilder::new();
                sp.move_to(rx + 6.0, ry + 1.0);
                sp.line_to(rx + rw - 6.0, ry + 1.0);
                if let Some(line) = sp.finish() {
                    let sheen = if pal.is_light {
                        Rgba::rgb(255, 255, 255).with_alpha_f(0.85)
                    } else {
                        Rgba::rgb(255, 255, 255).with_alpha_f(if st.active { 0.22 } else { 0.12 })
                    };
                    stroke_solid(pm, &line, sheen, 1.0, None, xf);
                }
            }

            let led = if self.muted && (st.id == "mic" || st.id == "out") {
                pal.red
            } else if self.bypassed && (st.id == "engine" || st.id == "out") {
                pal.amber
            } else if st.active {
                pal.green
            } else {
                pal.muted.with_alpha_f(0.40)
            };
            let led_lit = st.active || self.muted || self.bypassed;
            if led_lit && !pal.high_contrast {
                if let Some(halo) = circle_path(rx + 6.5, ry + 14.5, 5.2) {
                    fill_solid(pm, &halo, led.with_alpha_f(0.32), xf);
                }
            }
            if let Some(dot) = circle_path(rx + 6.5, ry + 14.5, 2.5) {
                fill_solid(pm, &dot, led, xf);
            }

            let lbl_w = (rw - 13.0).max(8.0);
            let lbl_txt = elide_text(&st.label, lbl_w, 10.8, FontKind::SansBold);
            draw_text_dpr(pm, &lbl_txt, rx + 11.5, ry + 5.0, lbl_w, 18.0, 10.8, eff_dpr, FontKind::SansBold, Align::Left, if st.active { pal.text } else { pal.muted });

            let sub_col = if self.muted && (st.id == "mic" || st.id == "out") {
                pal.red
            } else if self.bypassed && (st.id == "engine" || st.id == "out") {
                pal.amber
            } else if st.active {
                pal.accent_hi
            } else {
                pal.muted
            };
            let sub_w = (rw - 9.0).max(8.0);
            let sub_txt = elide_text(&st.sub, sub_w, 10.2, FontKind::Sans);
            draw_text_dpr(pm, &sub_txt, rx + 6.0, ry + 26.0, sub_w, 16.0, 10.2, eff_dpr, FontKind::Sans, Align::Left, sub_col);
        }
        })
    }
}

