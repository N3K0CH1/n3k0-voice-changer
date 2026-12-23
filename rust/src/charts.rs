//! Interactive 60 fps pro-audio visualizers rendered via `tiny-skia` + `ab_glyph` into `slint::Image`.
//! Works identically across FemtoVG GPU and Software/Headless renderers with crisp anti-aliased splines & text.

use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Instant;

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{
    FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path as SkPath, PathBuilder,
    Pixmap, Point, RadialGradient, Rect, SpreadMode, Stroke, StrokeDash, Transform,
};

use crate::theme::{Rgba, ThemePalette};

const MAX_CANVAS_DIM: u32 = 4096;

#[inline]
fn clamp_safe(v: f32, lo: f32, hi: f32) -> f32 {
    if lo >= hi {
        lo
    } else {
        v.clamp(lo, hi)
    }
}

fn make_pixmap(w_px: u32, h_px: u32, min_w: u32, min_h: u32) -> Option<Pixmap> {
    let w = w_px.clamp(min_w.min(MAX_CANVAS_DIM), MAX_CANVAS_DIM);
    let h = h_px.clamp(min_h.min(MAX_CANVAS_DIM), MAX_CANVAS_DIM);
    Pixmap::new(w, h)
}

// --------------------------------------------------------------------------- Font Loading & Crisp Text Blitter

struct ChartFonts {
    sans: Option<FontVec>,
    sans_bold: Option<FontVec>,
    mono: Option<FontVec>,
}

fn load_first_font(candidates: &[&str]) -> Option<FontVec> {
    for p in candidates {
        if Path::new(p).is_file() {
            if let Ok(bytes) = fs::read(p) {
                if let Ok(fv) = FontVec::try_from_vec(bytes) {
                    return Some(fv);
                }
            }
        }
    }
    None
}

fn chart_fonts() -> &'static ChartFonts {
    static FONTS: OnceLock<ChartFonts> = OnceLock::new();
    FONTS.get_or_init(|| {
        let sans = load_first_font(&[
            "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/inter/Inter-Regular.ttf",
            "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "C:\\Windows\\Fonts\\segoeui.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
        ]);
        let sans_bold = load_first_font(&[
            "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/noto/NotoSans-Bold.ttf",
            "/usr/share/fonts/liberation-sans-fonts/LiberationSans-Bold.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "C:\\Windows\\Fonts\\segoeuib.ttf",
            "C:\\Windows\\Fonts\\arialbd.ttf",
        ]);
        let mono = load_first_font(&[
            "/usr/share/fonts/adwaita-mono-fonts/AdwaitaMono-Regular.ttf",
            "/usr/share/fonts/google-noto/NotoSansMono-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/dejavu-sans-mono-fonts/DejaVuSansMono.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/liberation-mono-fonts/LiberationMono-Regular.ttf",
            "/usr/share/fonts/truetype/liberation/LiberationMono-Regular.ttf",
            "C:\\Windows\\Fonts\\consola.ttf",
            "C:\\Windows\\Fonts\\lucon.ttf",
        ]);
        ChartFonts { sans, sans_bold, mono }
    })
}

#[derive(Clone, Copy)]
enum FontKind {
    Sans,
    SansBold,
    Mono,
}

#[derive(Clone, Copy)]
enum Align {
    Left,
    Center,
    Right,
}

fn pick_font(kind: FontKind) -> Option<&'static FontVec> {
    let f = chart_fonts();
    match kind {
        FontKind::Sans => f.sans.as_ref().or(f.sans_bold.as_ref()).or(f.mono.as_ref()),
        FontKind::SansBold => f.sans_bold.as_ref().or(f.sans.as_ref()).or(f.mono.as_ref()),
        FontKind::Mono => f.mono.as_ref().or(f.sans.as_ref()).or(f.sans_bold.as_ref()),
    }
}

fn measure_text(text: &str, size_px: f32, kind: FontKind) -> f32 {
    let Some(font) = pick_font(kind) else {
        return text.chars().count() as f32 * size_px * 0.56;
    };
    let sf = font.as_scaled(PxScale::from(size_px));
    let mut w = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let gid = font.glyph_id(ch);
        if let Some(p) = prev {
            w += sf.kern(p, gid);
        }
        w += sf.h_advance(gid);
        prev = Some(gid);
    }
    w
}

fn elide_text(text: &str, max_w: f32, size_px: f32, kind: FontKind) -> String {
    if measure_text(text, size_px, kind) <= max_w {
        return text.to_string();
    }
    let ell = "…";
    let ell_w = measure_text(ell, size_px, kind);
    let mut out = String::new();
    for ch in text.chars() {
        let mut cand = out.clone();
        cand.push(ch);
        if measure_text(&cand, size_px, kind) + ell_w > max_w {
            break;
        }
        out.push(ch);
    }
    out.push('…');
    out
}

#[allow(clippy::too_many_arguments)]
fn draw_text(
    pm: &mut Pixmap,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    size_px: f32,
    kind: FontKind,
    align: Align,
    col: Rgba,
) {
    let Some(font) = pick_font(kind) else {
        return;
    };
    let sf = font.as_scaled(PxScale::from(size_px));
    let tw = measure_text(text, size_px, kind);
    let start_x = match align {
        Align::Left => x,
        Align::Center => x + (w - tw) * 0.5,
        Align::Right => x + w - tw,
    };
    let baseline = y + (h + sf.ascent() + sf.descent()) * 0.5;
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let pixels = pm.pixels_mut();
    let sr = col.r as f32;
    let sg = col.g as f32;
    let sb = col.b as f32;
    let sa_base = col.a as f32 / 255.0;

    let mut cur_x = start_x;
    let mut prev = None;
    for ch in text.chars() {
        let gid = font.glyph_id(ch);
        if let Some(p) = prev {
            cur_x += sf.kern(p, gid);
        }
        let glyph = gid.with_scale_and_position(PxScale::from(size_px), ab_glyph::point(cur_x, baseline));
        if let Some(outlined) = font.outline_glyph(glyph) {
            let bb = outlined.px_bounds();
            outlined.draw(|gx, gy, cov| {
                let px = bb.min.x as i32 + gx as i32;
                let py = bb.min.y as i32 + gy as i32;
                if px < 0 || py < 0 || px >= pw || py >= ph {
                    return;
                }
                let boosted = cov.clamp(0.0, 1.0).powf(0.76);
                let a = (boosted * sa_base).clamp(0.0, 1.0);
                if a <= 0.002 {
                    return;
                }
                let idx = (py as usize) * (pw as usize) + (px as usize);
                let dst = pixels[idx];
                // Pixmap uses premultiplied RGBA; clamp RGB <= na so PremultipliedColorU8 never drops pixels.
                let inv = 1.0 - a;
                let na = (255.0 * a + dst.alpha() as f32 * inv).round().clamp(0.0, 255.0) as u8;
                let nr = ((sr * a + dst.red() as f32 * inv).round().clamp(0.0, 255.0) as u8).min(na);
                let ng = ((sg * a + dst.green() as f32 * inv).round().clamp(0.0, 255.0) as u8).min(na);
                let nb = ((sb * a + dst.blue() as f32 * inv).round().clamp(0.0, 255.0) as u8).min(na);
                if let Some(pcol) = tiny_skia::PremultipliedColorU8::from_rgba(nr, ng, nb, na) {
                    pixels[idx] = pcol;
                }
            });
        }
        cur_x += sf.h_advance(gid);
        prev = Some(gid);
    }
}

// --------------------------------------------------------------------------- Skia Primitives & Slint Image Bridge

fn pixmap_to_slint(pm: &Pixmap) -> Image {
    let w = pm.width();
    let h = pm.height();
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    let dst = buf.make_mut_slice();
    for (out_px, src_px) in dst.iter_mut().zip(pm.pixels().iter()) {
        let a = src_px.alpha();
        if a == 0 {
            *out_px = Rgba8Pixel::new(0, 0, 0, 0);
        } else if a == 255 {
            *out_px = Rgba8Pixel::new(src_px.red(), src_px.green(), src_px.blue(), 255);
        } else {
            let af = a as f32 / 255.0;
            *out_px = Rgba8Pixel::new(
                ((src_px.red() as f32 / af).round() as u16).min(255) as u8,
                ((src_px.green() as f32 / af).round() as u16).min(255) as u8,
                ((src_px.blue() as f32 / af).round() as u16).min(255) as u8,
                a,
            );
        }
    }
    Image::from_rgba8(buf)
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<SkPath> {
    if w <= 0.1 || h <= 0.1 {
        return None;
    }
    let rad = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = rad * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + rad, y);
    pb.line_to(x + w - rad, y);
    if rad > 0.0 {
        pb.cubic_to(x + w - rad + k, y, x + w, y + rad - k, x + w, y + rad);
    }
    pb.line_to(x + w, y + h - rad);
    if rad > 0.0 {
        pb.cubic_to(x + w, y + h - rad + k, x + w - rad + k, y + h, x + w - rad, y + h);
    }
    pb.line_to(x + rad, y + h);
    if rad > 0.0 {
        pb.cubic_to(x + rad - k, y + h, x, y + h - rad + k, x, y + h - rad);
    }
    pb.line_to(x, y + rad);
    if rad > 0.0 {
        pb.cubic_to(x, y + rad - k, x + rad - k, y, x + rad, y);
    }
    pb.close();
    pb.finish()
}

fn circle_path(cx: f32, cy: f32, r: f32) -> Option<SkPath> {
    if r <= 0.1 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, r);
    pb.finish()
}

fn line_path(x1: f32, y1: f32, x2: f32, y2: f32) -> Option<SkPath> {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    pb.finish()
}

fn solid_paint(col: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(col.to_skia());
    p.anti_alias = true;
    p
}

fn stroke_solid(pm: &mut Pixmap, path: &SkPath, col: Rgba, width: f32, dash: Option<&[f32]>) {
    let mut st = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    if let Some(d) = dash {
        st.dash = StrokeDash::new(d.to_vec(), 0.0);
    }
    let p = solid_paint(col);
    pm.stroke_path(path, &p, &st, Transform::identity(), None);
}

fn fill_solid(pm: &mut Pixmap, path: &SkPath, col: Rgba) {
    let p = solid_paint(col);
    pm.fill_path(path, &p, FillRule::Winding, Transform::identity(), None);
}

fn catmull_rom_path(pts: &[(f32, f32)], close_to_y: Option<f32>) -> Option<SkPath> {
    let n = pts.len();
    if n == 0 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.move_to(pts[0].0, pts[0].1);
    if n == 2 {
        pb.line_to(pts[1].0, pts[1].1);
    } else if n > 2 {
        for i in 0..(n - 1) {
            let p0 = pts[i.saturating_sub(1)];
            let p1 = pts[i];
            let p2 = pts[i + 1];
            let p3 = pts[(i + 2).min(n - 1)];
            let c1x = p1.0 + (p2.0 - p0.0) / 6.0;
            let c1y = p1.1 + (p2.1 - p0.1) / 6.0;
            let c2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let c2y = p2.1 - (p3.1 - p1.1) / 6.0;
            pb.cubic_to(c1x, c1y, c2x, c2y, p2.0, p2.1);
        }
    }
    if let Some(by) = close_to_y {
        pb.line_to(pts[n - 1].0, by);
        pb.line_to(pts[0].0, by);
        pb.close();
    }
    pb.finish()
}

pub fn hz_to_note(hz: f64) -> String {
    const NAMES: [&str; 12] = ["C", "C#", "D", "D#", "E", "F", "F#", "G", "G#", "A", "A#", "B"];
    if !hz.is_finite() || hz < 30.0 {
        return "—".to_string();
    }
    let midi = (69.0 + 12.0 * (hz / 440.0).log2()).round() as i32;
    let octave = (midi / 12) - 1;
    format!("{}{}", NAMES[(midi.rem_euclid(12)) as usize], octave)
}

// --------------------------------------------------------------------------- 1. Live Pitch Graph v2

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
        }
    }
}

impl PitchGraphState {
    const LO: f64 = 65.0;
    const HI: f64 = 360.0;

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
        (y - Self::y_of(tgt, py, ph)).abs() <= 11.0
    }

    pub fn render(&self, w_px: u32, h_px: u32, pal: &ThemePalette) -> Image {
        let Some(mut pm) = make_pixmap(w_px, h_px, 64, 48) else {
            return Image::default();
        };
        let w = pm.width() as f32;
        let h = pm.height() as f32;
        let (px, py, pw, ph) = Self::plot_rect(w, h);
        let pb = py + ph;
        let pr = px + pw;

        if let Some(bg) = rounded_rect_path(0.5, 0.5, w - 1.0, h - 1.0, 12.0) {
            fill_solid(&mut pm, &bg, pal.well);
            stroke_solid(&mut pm, &bg, pal.card_border, 1.0, None);
        }

        // Gender corridors
        for (lo, hi, col, label) in [
            (85.0, 155.0, pal.male_band, "typical male"),
            (165.0, 255.0, pal.female_band, "typical female"),
        ] {
            let y1 = Self::y_of(hi, py, ph);
            let y2 = Self::y_of(lo, py, ph);
            if let Some(rect) = Rect::from_xywh(px, y1, pw, (y2 - y1).max(1.0)) {
                if let Some(shader) = LinearGradient::new(
                    Point::from_xy(px, 0.0),
                    Point::from_xy(pr, 0.0),
                    vec![
                        GradientStop::new(0.0, col.with_alpha_f(0.03).to_skia()),
                        GradientStop::new(1.0, col.with_alpha_f(if pal.is_light { 0.16 } else { 0.14 }).to_skia()),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    let mut paint = Paint { shader, anti_alias: true, ..Paint::default() };
                    paint.anti_alias = true;
                    pm.fill_rect(rect, &paint, Transform::identity(), None);
                }
            }
            draw_text(&mut pm, label, pr - 138.0, y1 + 2.0, 134.0, 14.0, 10.5, FontKind::SansBold, Align::Right, col.with_alpha_f(0.86));
        }

        // Optional Coach target band
        if let Some((tlo, thi)) = self.target_band {
            let y1 = Self::y_of(thi, py, ph);
            let y2 = Self::y_of(tlo, py, ph);
            if let Some(rect) = Rect::from_xywh(px, y1, pw, (y2 - y1).max(1.0)) {
                pm.fill_rect(rect, &solid_paint(pal.green.with_alpha_f(0.16)), Transform::identity(), None);
            }
            for yy in [y1, y2] {
                if let Some(lp) = line_path(px, yy, pr, yy) {
                    stroke_solid(&mut pm, &lp, pal.green.with_alpha_f(0.68), 1.2, Some(&[5.0, 4.0]));
                }
            }
        }

        // Grid
        let grid_pts: &[(&str, f64)] = if self.singing_grid {
            &[("C3", 130.8), ("E3", 164.8), ("G3", 196.0), ("A3", 220.0), ("C4", 261.6), ("E4", 329.6)]
        } else {
            &[("80", 80.0), ("100", 100.0), ("130", 130.0), ("160", 160.0), ("200", 200.0), ("250", 250.0), ("320", 320.0)]
        };
        for &(lbl, f) in grid_pts {
            let y = Self::y_of(f, py, ph);
            if let Some(lp) = line_path(px, y, pr, y) {
                stroke_solid(&mut pm, &lp, pal.chart_grid, 1.0, None);
            }
            draw_text(&mut pm, lbl, 2.0, y - 7.0, 39.0, 14.0, 10.0, FontKind::Mono, Align::Right, pal.muted.with_alpha_f(0.9));
        }
        draw_text(&mut pm, &format!("−{} s", self.span_s as i32), px, pb + 4.0, 80.0, 14.0, 10.0, FontKind::Mono, Align::Left, pal.muted.with_alpha_f(0.85));
        draw_text(&mut pm, "now", pr - 50.0, pb + 4.0, 50.0, 14.0, 10.0, FontKind::Mono, Align::Right, pal.muted.with_alpha_f(0.85));
        draw_text(&mut pm, if self.singing_grid { "Note" } else { "Hz" }, 2.0, 2.0, 39.0, 13.0, 10.0, FontKind::Mono, Align::Right, pal.muted.with_alpha_f(0.85));

        // Dashed target line
        if let Some(tgt) = self.target_hz {
            let ty = Self::y_of(tgt, py, ph);
            let active = self.dragging_target || self.hover.map(|(hx, hy)| self.hit_target(hx, hy, w, h)).unwrap_or(false);
            if let Some(lp) = line_path(px, ty, pr, ty) {
                stroke_solid(
                    &mut pm,
                    &lp,
                    pal.target_line.with_alpha_f(if active { 0.95 } else { 0.72 }),
                    if active { 2.0 } else { 1.3 },
                    Some(&[6.0, 4.0]),
                );
            }
        }

        // Splines (you + glowing output)
        let now = Instant::now();
        let x_of = |t: Instant| -> f32 {
            let age = now.duration_since(t).as_secs_f64();
            pr - ((age / self.span_s) as f32) * pw
        };

        for (is_out, col, width, glow) in [
            (false, pal.input_col, 2.0f32, false),
            (true, pal.accent2_hi, 2.7f32, true),
        ] {
            let mut segs: Vec<Vec<(f32, f32)>> = Vec::new();
            let mut cur: Vec<(f32, f32)> = Vec::new();
            let mut last_t: Option<Instant> = None;
            for &(t, fi, fo) in &self.points {
                let age = now.duration_since(t).as_secs_f64();
                if age > self.span_s + 0.4 {
                    continue;
                }
                let v = if is_out { fo } else { fi };
                let gap = last_t.map(|lt| t.saturating_duration_since(lt).as_secs_f64() > 0.28).unwrap_or(false);
                if (v <= 0.0 || gap) && !cur.is_empty() {
                    segs.push(std::mem::take(&mut cur));
                }
                if v <= 0.0 {
                    last_t = Some(t);
                    continue;
                }
                let xx = x_of(t).clamp(px, pr);
                cur.push((xx, Self::y_of(v, py, ph)));
                last_t = Some(t);
            }
            if !cur.is_empty() {
                segs.push(cur);
            }
            for seg in &segs {
                if seg.len() >= 2 && glow {
                    if let Some(fill_p) = catmull_rom_path(seg, Some(pb)) {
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
                            pm.fill_path(&fill_p, &paint, FillRule::Winding, Transform::identity(), None);
                        }
                    }
                }
                if let Some(path) = catmull_rom_path(seg, None) {
                    if glow {
                        stroke_solid(&mut pm, &path, col.with_alpha_f(0.24), width + 4.4, None);
                    }
                    stroke_solid(&mut pm, &path, col, width, None);
                }
            }
        }

        // Hover crosshair & Hz/Note tooltip
        if let Some((hx, hy)) = self.hover {
            if !self.dragging_target && hx >= px && hx <= pr && hy >= py && hy <= pb {
                if let Some(vl) = line_path(hx, py, hx, pb) {
                    stroke_solid(&mut pm, &vl, pal.muted.with_alpha_f(0.42), 1.0, Some(&[2.0, 3.0]));
                }
                if let Some(hl) = line_path(px, hy, pr, hy) {
                    stroke_solid(&mut pm, &hl, pal.muted.with_alpha_f(0.42), 1.0, Some(&[2.0, 3.0]));
                }
                let hz = self.y_to_hz(hy, h);
                let tip = format!("{hz:.0} Hz · {}", hz_to_note(hz));
                let tw = (measure_text(&tip, 10.5, FontKind::Mono) + 16.0).max(96.0);
                let tx = if hx + tw + 10.0 < pr { hx + 8.0 } else { hx - tw - 8.0 };
                let ty = clamp_safe(hy - 10.0, py + 4.0, pb - 22.0);
                if let Some(tp) = rounded_rect_path(tx, ty, tw, 20.0, 6.0) {
                    fill_solid(&mut pm, &tp, pal.popup.with_alpha_f(0.94));
                    stroke_solid(&mut pm, &tp, pal.card_border, 1.0, None);
                }
                draw_text(&mut pm, &tip, tx, ty, tw, 20.0, 10.5, FontKind::Mono, Align::Center, pal.text);
            }
        }

        // Backend badge (above splines)
        let mut badge_bottom = py;
        if !self.backend_badge.is_empty() {
            let bw = (measure_text(&self.backend_badge, 10.8, FontKind::SansBold) + 16.0).max(64.0).min(pw - 12.0);
            let bx = px + 6.0;
            let by = py + 4.0;
            if let Some(bp) = rounded_rect_path(bx, by, bw, 19.0, 6.0) {
                fill_solid(&mut pm, &bp, pal.popup.with_alpha_f(0.92));
                stroke_solid(&mut pm, &bp, pal.card_border, 1.0, None);
            }
            draw_text(&mut pm, &self.backend_badge, bx, by, bw, 19.0, 10.8, FontKind::SansBold, Align::Center, pal.accent_hi);
            badge_bottom = by + 23.0;
        }

        // Draggable target pill
        if let Some(tgt) = self.target_hz {
            let ty = Self::y_of(tgt, py, ph);
            let active = self.dragging_target || self.hover.map(|(hx, hy)| self.hit_target(hx, hy, w, h)).unwrap_or(false);
            let pill_y = clamp_safe(ty - 9.0, badge_bottom, pb - 20.0);
            let pill_w = 78.0;
            if let Some(pp) = rounded_rect_path(px + 6.0, pill_y, pill_w, 18.0, 6.0) {
                fill_solid(&mut pm, &pp, pal.popup.with_alpha_f(0.95));
                stroke_solid(&mut pm, &pp, pal.target_line.with_alpha_f(if active { 0.90 } else { 0.55 }), if active { 1.3 } else { 1.0 }, None);
            }
            draw_text(&mut pm, &format!("↕ {tgt:.0} Hz"), px + 6.0, pill_y, pill_w, 18.0, 10.0, FontKind::Mono, Align::Center, pal.target_line);
        }

        if self.points.is_empty() || self.points.iter().all(|&(_, fi, _)| fi <= 0.0) {
            let msg = if self.live {
                "Speak to see your live pitch spline"
            } else {
                "Start the voice changer to see live pitch"
            };
            draw_text(&mut pm, msg, px, py, pw, ph, 12.5, FontKind::Sans, Align::Center, pal.muted.with_alpha_f(0.9));
        }

        pixmap_to_slint(&pm)
    }
}

// --------------------------------------------------------------------------- 2. Parametric EQ + Live 32-Band FFT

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

pub struct EqCanvasState {
    pub gains: [f64; 4],
    pub pre_spec: [f32; 32],
    pub post_spec: [f32; 32],
    pub flashsr_on: bool,
    pub drag_idx: i32,
    pub hover_idx: i32,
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
        let t = ((db - Self::DB_LO) / (Self::DB_HI - Self::DB_LO)).clamp(0.0, 1.0);
        py + ph - (t as f32) * ph
    }

    pub fn y_to_db(&self, y: f32, h: f32) -> f64 {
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
            if db.abs() < 1e-4 {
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
        let Some(mut pm) = make_pixmap(w_px, h_px, 64, 48) else {
            return Image::default();
        };
        let w = pm.width() as f32;
        let h = pm.height() as f32;
        let (px, py, pw, ph) = Self::rect(w, h);
        let pb = py + ph;
        let pr = px + pw;

        if let Some(bg) = rounded_rect_path(0.5, 0.5, w - 1.0, h - 1.0, 12.0) {
            fill_solid(&mut pm, &bg, pal.well);
            stroke_solid(&mut pm, &bg, pal.card_border, 1.0, None);
        }

        if self.flashsr_on {
            let x8 = Self::x_f(8000.0, px, pw);
            if let Some(rect) = Rect::from_xywh(x8, py, (pr - x8).max(1.0), ph) {
                if let Some(shader) = LinearGradient::new(
                    Point::from_xy(x8, 0.0),
                    Point::from_xy(pr, 0.0),
                    vec![
                        GradientStop::new(0.0, pal.accent.with_alpha_f(0.02).to_skia()),
                        GradientStop::new(1.0, pal.accent2.with_alpha_f(0.16).to_skia()),
                    ],
                    SpreadMode::Pad,
                    Transform::identity(),
                ) {
                    let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                    pm.fill_rect(rect, &paint, Transform::identity(), None);
                }
            }
            draw_text(&mut pm, "FlashSR 8–24 kHz", x8 + 4.0, py + 3.0, (pr - x8 - 8.0).max(20.0), 14.0, 10.0, FontKind::Mono, Align::Right, pal.accent2_hi.with_alpha_f(0.88));
        }

        for db in [-9, -6, -3, 0, 3, 6, 9] {
            let y = Self::y_db(db as f64, py, ph);
            if let Some(lp) = line_path(px, y, pr, y) {
                stroke_solid(&mut pm, &lp, pal.muted.with_alpha_f(if db == 0 { 0.30 } else { 0.10 }), if db == 0 { 1.2 } else { 1.0 }, None);
            }
            if matches!(db, -6 | 0 | 6) {
                let s = if db == 0 { "0".to_string() } else { format!("{db:+}") };
                draw_text(&mut pm, &s, 2.0, y - 7.0, 32.0, 14.0, 10.0, FontKind::Mono, Align::Right, pal.muted.with_alpha_f(0.85));
            }
        }
        for (f, lbl) in [(100.0, "100"), (250.0, "250"), (500.0, "500"), (1000.0, "1k"), (2000.0, "2k"), (4000.0, "4k"), (8000.0, "8k"), (16000.0, "16k")] {
            let x = Self::x_f(f, px, pw);
            if let Some(lp) = line_path(x, py, x, pb) {
                stroke_solid(&mut pm, &lp, pal.chart_grid, 1.0, None);
            }
            draw_text(&mut pm, lbl, x - 18.0, pb + 4.0, 36.0, 14.0, 10.0, FontKind::Mono, Align::Center, pal.muted.with_alpha_f(0.85));
        }

        // Live 32-band Pre & Post FFT
        for (spec, col, alpha) in [(&self.pre_spec, pal.input_col, 0.18f32), (&self.post_spec, pal.accent2, 0.28f32)] {
            let max_v = spec.iter().copied().fold(-90.0f32, f32::max);
            if max_v <= -78.0 {
                continue;
            }
            let mut pts = Vec::with_capacity(32);
            for (b, &db) in spec.iter().enumerate() {
                let freq = 80.0 * (18000.0_f64 / 80.0).powf(b as f64 / 31.0);
                let norm = ((db + 76.0) / 68.0).clamp(0.0, 1.0);
                pts.push((Self::x_f(freq, px, pw), pb - norm * ph * 0.92));
            }
            if let Some(fp) = catmull_rom_path(&pts, Some(pb)) {
                fill_solid(&mut pm, &fp, col.with_alpha_f(alpha * 0.55));
            }
            if let Some(sp) = catmull_rom_path(&pts, None) {
                stroke_solid(&mut pm, &sp, col.with_alpha_f(alpha + 0.32), 1.3, None);
            }
        }

        // Composite EQ curve
        let steps = 96usize;
        let mut cpts = Vec::with_capacity(steps + 1);
        for i in 0..=steps {
            let f = Self::F_MIN * (Self::F_MAX / Self::F_MIN).powf(i as f64 / steps as f64);
            cpts.push((Self::x_f(f, px, pw), Self::y_db(self.eval_curve(f), py, ph)));
        }
        let y0 = Self::y_db(0.0, py, ph);
        if let Some(cf) = catmull_rom_path(&cpts, Some(y0)) {
            fill_solid(&mut pm, &cf, pal.accent.with_alpha_f(0.16));
        }
        if let Some(cp) = catmull_rom_path(&cpts, None) {
            if let Some(shader) = LinearGradient::new(
                Point::from_xy(px, 0.0),
                Point::from_xy(pr, 0.0),
                vec![
                    GradientStop::new(0.0, pal.accent.to_skia()),
                    GradientStop::new(1.0, pal.accent2.to_skia()),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                let st = Stroke { width: 2.5, line_cap: LineCap::Round, line_join: LineJoin::Round, ..Stroke::default() };
                pm.stroke_path(&cp, &paint, &st, Transform::identity(), None);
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
            if active {
                if let Some(halo) = circle_path(nx, ny, rad + 5.0) {
                    fill_solid(&mut pm, &halo, pal.accent2.with_alpha_f(0.30));
                }
            }
            if let Some(dot) = circle_path(nx, ny, rad) {
                fill_solid(&mut pm, &dot, if active { pal.accent2_hi } else { pal.accent_hi });
                stroke_solid(&mut pm, &dot, Rgba::rgb(255, 255, 255), 1.6, None);
            }
            let txt = format!("{} {:+.1}", b.label, db);
            let lw = measure_text(&txt, 10.0, FontKind::Mono) + 12.0;
            let lh = 16.0;
            let mut ty = if b.key == "eq_sib" || ny - 25.0 <= py { ny + 11.0 } else { ny - 24.0 };
            let tx = clamp_safe(nx - lw * 0.5, px + 2.0, pr - lw - 2.0);
            for &(ox, oy, ow, oh) in &placed {
                let overlaps = tx < ox + ow && tx + lw > ox && ty < oy + oh && ty + lh > oy;
                if overlaps {
                    ty = clamp_safe(if ty > ny { ny - 24.0 } else { ny + 11.0 }, py + 2.0, pb - lh - 2.0);
                }
            }
            placed.push((tx, ty, lw, lh));
            if let Some(lp) = rounded_rect_path(tx, ty, lw, lh, 5.0) {
                fill_solid(&mut pm, &lp, pal.popup.with_alpha_f(0.92));
                stroke_solid(&mut pm, &lp, if active { pal.accent_hi } else { pal.card_border }, 1.0, None);
            }
            draw_text(&mut pm, &txt, tx, ty, lw, lh, 10.0, FontKind::Mono, Align::Center, if active { pal.text } else { pal.muted });
        }

        pixmap_to_slint(&pm)
    }
}

// --------------------------------------------------------------------------- 3. 2D F1 x F2 Vowel Space

pub struct VowelSpaceState {
    pub trail: VecDeque<(Instant, f64, f64)>,
}

impl Default for VowelSpaceState {
    fn default() -> Self {
        Self { trail: VecDeque::with_capacity(64) }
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
        let Some(mut pm) = make_pixmap(w_px, h_px, 64, 48) else {
            return Image::default();
        };
        let w = pm.width() as f32;
        let h = pm.height() as f32;
        let (px, py, pw, ph) = (30.0, 20.0, (w - 44.0).max(20.0), (h - 42.0).max(20.0));
        let pb = py + ph;
        let pr = px + pw;

        if let Some(bg) = rounded_rect_path(0.5, 0.5, w - 1.0, h - 1.0, 12.0) {
            fill_solid(&mut pm, &bg, pal.well);
            stroke_solid(&mut pm, &bg, pal.card_border, 1.0, None);
        }

        let male_v = [("/i/", 270.0, 2290.0), ("/æ/", 660.0, 1720.0), ("/a/", 730.0, 1090.0), ("/u/", 300.0, 870.0)];
        let fem_v = [("/i/", 310.0, 2680.0), ("/æ/", 860.0, 2050.0), ("/a/", 850.0, 1220.0), ("/u/", 370.0, 950.0)];
        for (verts, col, dy) in [(male_v, pal.male_band, -10.0f32), (fem_v, pal.female_band, 8.0f32)] {
            let mut pb_poly = PathBuilder::new();
            for (i, &(_, f1, f2)) in verts.iter().enumerate() {
                let (vx, vy) = Self::pt(f1, f2, px, py, pw, ph);
                if i == 0 { pb_poly.move_to(vx, vy); } else { pb_poly.line_to(vx, vy); }
            }
            pb_poly.close();
            if let Some(poly) = pb_poly.finish() {
                fill_solid(&mut pm, &poly, col.with_alpha_f(0.09));
                stroke_solid(&mut pm, &poly, col.with_alpha_f(0.45), 1.1, Some(&[4.0, 3.0]));
            }
            for &(sym, f1, f2) in &verts {
                let (vx, vy) = Self::pt(f1, f2, px, py, pw, ph);
                let lx = clamp_safe(vx, px + 14.0, pr - 14.0);
                let ly = clamp_safe(vy + dy, py + 7.0, pb - 7.0);
                draw_text(&mut pm, sym, lx - 15.0, ly - 7.0, 30.0, 14.0, 9.8, FontKind::Mono, Align::Center, col.with_alpha_f(0.90));
            }
        }

        draw_text(&mut pm, "● M", pr - 62.0, 3.0, 28.0, 14.0, 9.6, FontKind::Mono, Align::Right, pal.male_band);
        draw_text(&mut pm, "● F", pr - 30.0, 3.0, 28.0, 14.0, 9.6, FontKind::Mono, Align::Right, pal.female_band);
        draw_text(&mut pm, "F2 (bright / front ←  → back / dark)", px, pb + 4.0, pw, 14.0, 9.6, FontKind::Mono, Align::Center, pal.muted.with_alpha_f(0.85));
        draw_text(&mut pm, "F1", 2.0, 3.0, 26.0, 14.0, 9.6, FontKind::Mono, Align::Right, pal.muted.with_alpha_f(0.85));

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
                    stroke_solid(&mut pm, &lp, pal.accent2_hi.with_alpha_f(0.14 + 0.50 * f), 1.2 + 1.8 * f, None);
                }
            }
            for (i, &(age, _, _)) in active.iter().enumerate() {
                let f = (1.0 - age / 6.0).clamp(0.0, 1.0) as f32;
                if let Some(c) = circle_path(pts[i].0, pts[i].1, 2.2 + 2.8 * f) {
                    fill_solid(&mut pm, &c, pal.accent2_hi.with_alpha_f(0.16 + 0.65 * f));
                }
            }
            if let Some(&(lx, ly)) = pts.last() {
                if let Some(halo) = circle_path(lx, ly, 10.0) {
                    fill_solid(&mut pm, &halo, pal.accent2.with_alpha_f(0.32));
                }
                if let Some(head) = circle_path(lx, ly, 4.5) {
                    fill_solid(&mut pm, &head, Rgba::rgb(255, 255, 255));
                    if pal.is_light {
                        stroke_solid(&mut pm, &head, pal.accent2_hi, 1.5, None);
                    }
                }
            }
        } else {
            draw_text(&mut pm, "Speak vowels (/i/, /a/, /u/) to map resonance", px, py, pw, ph, 11.5, FontKind::Sans, Align::Center, pal.muted.with_alpha_f(0.82));
        }

        pixmap_to_slint(&pm)
    }
}

// --------------------------------------------------------------------------- 4. Vocal Weight Gauge & Resonance Bar

pub fn render_vocal_weight(w_px: u32, h_px: u32, h12: f64, h1_boost: f64, has_data: bool, show_shift: bool, pal: &ThemePalette) -> Image {
    let Some(mut pm) = make_pixmap(w_px, h_px, 100, 42) else {
        return Image::default();
    };
    let w = pm.width() as f32;
    let h = pm.height() as f32;
    let bx = 6.0;
    let by = if h < 46.0 { 17.0 } else { 20.0 };
    let bw = (w - 12.0).max(20.0);
    let bh = if h < 46.0 { 8.0 } else { 10.0 };

    if let Some(clip) = rounded_rect_path(bx, by, bw, bh, 5.0) {
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(bx, 0.0),
            Point::from_xy(bx + bw, 0.0),
            vec![
                GradientStop::new(0.0, pal.male_band.with_alpha_f(0.45).to_skia()),
                GradientStop::new(0.5, pal.accent.with_alpha_f(0.35).to_skia()),
                GradientStop::new(1.0, pal.female_band.with_alpha_f(0.50).to_skia()),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
            pm.fill_path(&clip, &paint, FillRule::Winding, Transform::identity(), None);
        }
        stroke_solid(&mut pm, &clip, pal.card_border, 1.0, None);
    }

    let title = if bw < 260.0 { "Vocal weight" } else { "Vocal weight (H1*−H2*)" };
    draw_text(&mut pm, title, bx, 2.0, bw * 0.50, 15.0, 10.8, FontKind::SansBold, Align::Left, pal.muted);
    let val_txt = if !has_data {
        "waiting…".to_string()
    } else if show_shift && h1_boost.abs() >= 0.05 {
        format!("{h12:+.1} dB · Δ{h1_boost:+.1}")
    } else {
        format!("{h12:+.1} dB")
    };
    draw_text(&mut pm, &val_txt, bx + bw * 0.48, 2.0, bw * 0.52, 15.0, 10.8, FontKind::Mono, Align::Right, pal.accent_hi);

    let eff = (h12 + if show_shift { h1_boost } else { 0.0 }).clamp(-4.0, 18.0);
    let mx = bx + ((eff + 4.0) / 22.0) as f32 * bw;
    let cy = by + bh * 0.5;
    if let Some(halo) = circle_path(mx, cy, 7.5) {
        fill_solid(&mut pm, &halo, pal.accent2.with_alpha_f(0.35));
    }
    if let Some(dot) = circle_path(mx, cy, 4.2) {
        fill_solid(&mut pm, &dot, Rgba::rgb(255, 255, 255));
        if pal.is_light {
            stroke_solid(&mut pm, &dot, pal.accent2_hi, 1.5, None);
        }
    }

    draw_text(&mut pm, "Heavy / full", bx, by + bh + 3.0, 90.0, 14.0, 10.0, FontKind::Sans, Align::Left, pal.muted.with_alpha_f(0.85));
    draw_text(&mut pm, "Balanced", bx + bw * 0.5 - 40.0, by + bh + 3.0, 80.0, 14.0, 10.0, FontKind::Sans, Align::Center, pal.muted.with_alpha_f(0.85));
    draw_text(&mut pm, "Light / airy", bx + bw - 90.0, by + bh + 3.0, 90.0, 14.0, 10.0, FontKind::Sans, Align::Right, pal.muted.with_alpha_f(0.85));

    pixmap_to_slint(&pm)
}

pub fn render_resonance_bar(w_px: u32, h_px: u32, timbre: f64, f1: f64, f2: f64, pal: &ThemePalette) -> Image {
    let Some(mut pm) = make_pixmap(w_px, h_px, 100, 28) else {
        return Image::default();
    };
    let w = pm.width() as f32;
    let bx = 6.0;
    let by = 5.0;
    let bw = (w - 12.0).max(20.0);
    let bh = 10.0;
    let x_of = |hz: f64| bx + ((hz - 1100.0) / 500.0).clamp(0.0, 1.0) as f32 * bw;

    if let Some(bg) = rounded_rect_path(bx, by, bw, bh, 5.0) {
        fill_solid(&mut pm, &bg, pal.well);
    }
    for (lo, hi, col) in [(1100.0, 1295.0, pal.male_band), (1295.0, 1370.0, pal.accent_hi), (1370.0, 1600.0, pal.female_band)] {
        let x1 = x_of(lo);
        let x2 = x_of(hi);
        if let Some(r) = Rect::from_xywh(x1, by, (x2 - x1).max(1.0), bh) {
            pm.fill_rect(r, &solid_paint(col.with_alpha_f(0.36)), Transform::identity(), None);
        }
    }
    if let Some(bd) = rounded_rect_path(bx, by, bw, bh, 5.0) {
        stroke_solid(&mut pm, &bd, pal.card_border, 1.0, None);
    }
    if timbre > 0.0 && timbre.is_finite() {
        let mx = x_of(timbre);
        let cy = by + bh * 0.5;
        if let Some(halo) = circle_path(mx, cy, 7.5) {
            fill_solid(&mut pm, &halo, pal.accent2_hi.with_alpha_f(0.38));
        }
        if let Some(dot) = circle_path(mx, cy, 4.5) {
            fill_solid(&mut pm, &dot, Rgba::rgb(255, 255, 255));
            if pal.is_light {
                stroke_solid(&mut pm, &dot, pal.accent2_hi, 1.5, None);
            }
        }
    }
    draw_text(&mut pm, "male zone", bx, by + bh + 3.0, 88.0, 14.0, 10.2, FontKind::Sans, Align::Left, pal.muted);
    draw_text(&mut pm, "female zone", bx + bw - 92.0, by + bh + 3.0, 92.0, 14.0, 10.2, FontKind::Sans, Align::Right, pal.muted);
    if f1 > 0.0 && f2 > 0.0 && bw >= 240.0 {
        draw_text(&mut pm, &format!("F1 {f1:.0} · F2 {f2:.0} Hz"), bx + 80.0, by + bh + 3.0, bw - 160.0, 14.0, 10.2, FontKind::Mono, Align::Center, pal.accent_hi);
    }
    pixmap_to_slint(&pm)
}

// --------------------------------------------------------------------------- 5. Signal Chain Strip

#[derive(Debug, Clone)]
pub struct ChainStage {
    pub id: &'static str,
    pub label: String,
    pub sub: String,
    pub active: bool,
    pub accent: bool,
}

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
        let gap = 4.0;
        let avail = (w - 4.0 - gap * (n.saturating_sub(1) as f32)).max(240.0);
        let weights: Vec<f32> = self
            .stages
            .iter()
            .map(|st| {
                6.0_f32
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
        let Some(mut pm) = make_pixmap(w_px, h_px, 240, 48) else {
            return Image::default();
        };
        let w = pm.width() as f32;
        let h = pm.height() as f32;
        let rects = self.stage_rects(w, h);
        let gap = 4.0;

        for (i, (st, &(rx, ry, rw, rh))) in self.stages.iter().zip(rects.iter()).enumerate() {
            if i > 0 {
                let cy = ry + rh * 0.5;
                if let Some(lp) = line_path(rx - gap + 1.0, cy, rx - 1.0, cy) {
                    stroke_solid(&mut pm, &lp, if st.active { pal.accent_hi } else { pal.muted }.with_alpha_f(0.55), 1.4, None);
                }
            }
            let hovered = self.hover == i as i32;
            if let Some(box_p) = rounded_rect_path(rx, ry, rw, rh, 9.0) {
                if st.active && st.accent {
                    if let Some(shader) = LinearGradient::new(
                        Point::from_xy(rx, ry),
                        Point::from_xy(rx + rw, ry + rh),
                        vec![
                            GradientStop::new(0.0, pal.accent.with_alpha_f(if hovered { 0.26 } else { 0.18 }).to_skia()),
                            GradientStop::new(1.0, pal.accent2.with_alpha_f(if hovered { 0.22 } else { 0.14 }).to_skia()),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    ) {
                        let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                        pm.fill_path(&box_p, &paint, FillRule::Winding, Transform::identity(), None);
                    }
                    stroke_solid(&mut pm, &box_p, pal.accent_hi.with_alpha_f(if hovered { 0.85 } else { 0.55 }), 1.3, None);
                } else {
                    fill_solid(&mut pm, &box_p, if hovered { pal.surface_hi } else { pal.surface });
                    stroke_solid(&mut pm, &box_p, if hovered { pal.accent_hi } else { pal.card_border }, 1.0, None);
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
            if let Some(dot) = circle_path(rx + 6.5, ry + 14.5, 2.5) {
                fill_solid(&mut pm, &dot, led);
            }

            let lbl_w = (rw - 13.0).max(8.0);
            let lbl_txt = elide_text(&st.label, lbl_w, 10.8, FontKind::SansBold);
            draw_text(&mut pm, &lbl_txt, rx + 11.5, ry + 5.0, lbl_w, 18.0, 10.8, FontKind::SansBold, Align::Left, if st.active { pal.text } else { pal.muted });

            let sub_col = if self.muted && (st.id == "mic" || st.id == "out") {
                pal.red
            } else if self.bypassed && (st.id == "engine" || st.id == "out") {
                pal.amber
            } else if st.active {
                pal.accent_hi
            } else {
                pal.faint
            };
            let sub_w = (rw - 9.0).max(8.0);
            let sub_txt = elide_text(&st.sub, sub_w, 10.2, FontKind::Sans);
            draw_text(&mut pm, &sub_txt, rx + 6.0, ry + 26.0, sub_w, 16.0, 10.2, FontKind::Sans, Align::Left, sub_col);
        }

        pixmap_to_slint(&pm)
    }
}

// --------------------------------------------------------------------------- 6. Waveform Player (Test Lab)

pub struct WaveformState {
    pub wet_peaks: Vec<f32>,
    pub dry_peaks: Vec<f32>,
    pub duration_s: f64,
    pub playhead: f64,
    pub playing_original: bool,
    pub hover_x: Option<f32>,
    pub dragging: bool,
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
        }
    }
}

impl WaveformState {
    pub fn x_to_frac(x: f32, w: f32) -> f64 {
        (((x - 10.0) / (w - 20.0).max(1.0)).clamp(0.0, 1.0)) as f64
    }

    pub fn render(&self, w_px: u32, h_px: u32, pal: &ThemePalette) -> Image {
        let Some(mut pm) = make_pixmap(w_px, h_px, 120, 96) else {
            return Image::default();
        };
        let w = pm.width() as f32;
        let h = pm.height() as f32;
        let (rx, ry, rw, rh) = (10.0, 10.0, (w - 20.0).max(20.0), (h - 32.0).max(20.0));
        let rb = ry + rh;

        if let Some(bg) = rounded_rect_path(0.5, 0.5, w - 1.0, h - 1.0, 12.0) {
            fill_solid(&mut pm, &bg, pal.well);
            stroke_solid(&mut pm, &bg, pal.card_border, 1.0, None);
        }

        if self.wet_peaks.is_empty() && self.dry_peaks.is_empty() {
            draw_text(&mut pm, "Record a test clip to inspect & compare Original vs Changed", rx, ry, rw, rh, 12.0, FontKind::Sans, Align::Center, pal.muted);
            return pixmap_to_slint(&pm);
        }

        let cy = ry + rh * 0.5;
        if let Some(cl) = line_path(rx, cy, rx + rw, cy) {
            stroke_solid(&mut pm, &cl, pal.chart_grid, 1.0, None);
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
            let fill = col.with_alpha_f(if active { 0.88 } else { 0.24 });
            for (i, &amp) in peaks.iter().enumerate() {
                let bh = (amp.clamp(0.0, 1.0) * half_h).max(2.0);
                let x = rx + i as f32 * bw;
                if let Some(bar) = rounded_rect_path(x, cy - bh, (bw - 1.0).max(1.5), bh * 2.0, 1.2) {
                    fill_solid(&mut pm, &bar, fill);
                }
            }
        }

        if let Some(hx) = self.hover_x {
            if self.duration_s > 0.0 && hx >= rx && hx <= rx + rw {
                if let Some(hl) = line_path(hx, ry, hx, rb) {
                    stroke_solid(&mut pm, &hl, pal.muted.with_alpha_f(0.45), 1.0, Some(&[2.0, 3.0]));
                }
                let ht = Self::x_to_frac(hx, w) * self.duration_s;
                let px_pill = clamp_safe(hx - 22.0, rx, rx + rw - 44.0);
                if let Some(pp) = rounded_rect_path(px_pill, ry + 2.0, 44.0, 15.0, 4.0) {
                    fill_solid(&mut pm, &pp, pal.popup.with_alpha_f(0.92));
                }
                draw_text(&mut pm, &format!("{ht:.1}s"), px_pill, ry + 2.0, 44.0, 15.0, 9.5, FontKind::Mono, Align::Center, pal.text);
            }
        }

        let plx = rx + (self.playhead.clamp(0.0, 1.0) as f32) * rw;
        if let Some(pl) = line_path(plx, ry, plx, rb) {
            stroke_solid(&mut pm, &pl, if pal.is_light { pal.text } else { Rgba::rgb(255, 255, 255) }, 2.0, None);
        }

        let cur_s = self.playhead * self.duration_s;
        draw_text(&mut pm, &format!("{cur_s:.1}s / {:.1}s", self.duration_s), rx, rb + 4.0, 160.0, 14.0, 10.2, FontKind::Mono, Align::Left, pal.muted);
        let mode_s = if self.playing_original { "ORIGINAL" } else { "CHANGED" };
        draw_text(&mut pm, mode_s, rx + rw - 110.0, rb + 4.0, 110.0, 14.0, 10.2, FontKind::Mono, Align::Right, if self.playing_original { pal.input_col } else { pal.accent2_hi });

        pixmap_to_slint(&pm)
    }
}

// --------------------------------------------------------------------------- 7. Level Meter (with draggable gate)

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
    let Some(mut pm) = make_pixmap(w_px, h_px, 40, 14) else {
        return Image::default();
    };
    let w = pm.width() as f32;
    let h = pm.height() as f32;
    let (rx, ry, rw, rh) = (0.5, 1.5, w - 1.0, h - 3.0);
    let norm = |db: f64| ((db + 80.0) / 80.0).clamp(0.0, 1.0) as f32;

    if let Some(bg) = rounded_rect_path(rx, ry, rw, rh, rh * 0.5) {
        fill_solid(&mut pm, &bg, if pal.high_contrast { pal.track } else { pal.well });
    }
    let fw = rw * norm(rms_db);
    if fw > 1.5 {
        if let Some(fp) = rounded_rect_path(rx, ry, fw, rh, rh * 0.5) {
            if let Some(shader) = LinearGradient::new(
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
                pm.fill_path(&fp, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
    }
    let tick_col = if pal.is_light { pal.text.with_alpha_f(0.22) } else { Rgba::rgba(255, 255, 255, 42) };
    for db in [-60.0, -48.0, -36.0, -24.0, -12.0, -6.0] {
        let tx = rx + rw * norm(db);
        if let Some(tl) = line_path(tx, ry + 2.5, tx, ry + rh - 2.5) {
            stroke_solid(&mut pm, &tl, tick_col, 1.0, None);
        }
    }
    if let Some(bd) = rounded_rect_path(rx, ry, rw, rh, rh * 0.5) {
        stroke_solid(&mut pm, &bd, pal.card_border, 1.0, None);
    }
    if let Some(mdb) = marker_db {
        let mx = rx + rw * norm(mdb);
        if let Some(ml) = line_path(mx, ry - 0.5, mx, ry + rh + 0.5) {
            stroke_solid(&mut pm, &ml, pal.target_line, 2.2, None);
        }
        if draggable_marker {
            let mut pb = PathBuilder::new();
            pb.move_to(mx - 3.6, ry - 1.0);
            pb.line_to(mx + 3.6, ry - 1.0);
            pb.line_to(mx, ry + 3.2);
            pb.close();
            if let Some(tri) = pb.finish() {
                fill_solid(&mut pm, &tri, pal.target_line);
            }
        }
    }
    if peak_db > -80.0 {
        let px = rx + rw * norm(peak_db);
        let pcol = if peak_db > -1.0 {
            pal.red
        } else if pal.is_light {
            pal.text
        } else {
            Rgba::rgb(255, 255, 255)
        };
        if let Some(pl) = line_path(px, ry + 1.5, px, ry + rh - 1.5) {
            stroke_solid(&mut pm, &pl, pcol, 2.0, None);
        }
    }
    if clipped {
        if let Some(dot) = circle_path(rx + rw - 6.0, ry + rh * 0.5, 4.0) {
            fill_solid(&mut pm, &dot, pal.red);
        }
    }
    pixmap_to_slint(&pm)
}

// --------------------------------------------------------------------------- 8. Power Button & Brand Logo

pub fn render_logo(size: u32, pal: &ThemePalette) -> Image {
    let Some(mut pm) = make_pixmap(size, size, 16, 16) else {
        return Image::default();
    };
    let sf = pm.width() as f32;
    if let Some(bg) = rounded_rect_path(1.0, 1.0, sf - 2.0, sf - 2.0, (sf - 2.0) * 0.28) {
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(0.0, 0.0),
            Point::from_xy(sf, sf),
            vec![
                GradientStop::new(0.0, pal.accent.to_skia()),
                GradientStop::new(1.0, pal.accent2.to_skia()),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
            pm.fill_path(&bg, &paint, FillRule::Winding, Transform::identity(), None);
        }
    }
    let heights = [0.22f32, 0.42, 0.62, 0.38, 0.55, 0.28];
    let n = heights.len();
    let cy = sf * 0.5;
    let bar_col = pal.on_accent.with_alpha_f(0.95);
    let bw = (sf * 0.075).max(1.8);
    for (i, &bh) in heights.iter().enumerate() {
        let x = 1.0 + (sf - 2.0) * (0.20 + 0.60 * (i as f32) / ((n - 1) as f32));
        let half = (sf - 2.0) * bh * 0.5;
        if let Some(lp) = line_path(x, cy - half, x, cy + half) {
            stroke_solid(&mut pm, &lp, bar_col, bw, None);
        }
    }
    pixmap_to_slint(&pm)
}

pub fn render_power_button(
    size: u32,
    state: &str,
    phase: f32,
    level: f32,
    hover: bool,
    reduced_motion: bool,
    pal: &ThemePalette,
) -> Image {
    let Some(mut pm) = make_pixmap(size, size, 64, 64) else {
        return Image::default();
    };
    let sf = pm.width() as f32;
    let cx = sf * 0.5;
    let cy = sf * 0.5;
    let rad = (sf - 22.0) * 0.5;
    let live = state == "live";
    let starting = state == "starting" || state == "reconnecting";

    if live {
        let glow = 0.40 + 0.25 * (phase * 3.0).sin() * 0.5 + 0.65 * level.clamp(0.0, 1.0);
        if let Some(gp) = circle_path(cx, cy, rad + 11.0) {
            if let Some(shader) = RadialGradient::new(
                Point::from_xy(cx, cy),
                Point::from_xy(cx, cy),
                rad + 11.0,
                vec![
                    GradientStop::new(0.62, pal.accent2.with_alpha_f(0.0).to_skia()),
                    GradientStop::new(0.78, pal.accent2.with_alpha_f((0.36 * glow).clamp(0.0, 1.0)).to_skia()),
                    GradientStop::new(1.0, pal.accent.with_alpha_f(0.0).to_skia()),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                pm.fill_path(&gp, &paint, FillRule::Winding, Transform::identity(), None);
            }
        }
        if level > 0.08 && !reduced_motion {
            let cyc = (phase * 0.8).fract();
            let pr = rad + 3.0 + 7.5 * cyc;
            let pa = (0.35 * level * (1.0 - cyc)).clamp(0.0, 1.0);
            if let Some(rp) = circle_path(cx, cy, pr) {
                stroke_solid(&mut pm, &rp, pal.accent2_hi.with_alpha_f(pa), 1.5, None);
            }
        }
    }

    // Sphere body
    if let Some(bp) = circle_path(cx, cy, rad) {
        if let Some(shader) = RadialGradient::new(
            Point::from_xy(cx, cy - rad * 0.35),
            Point::from_xy(cx, cy),
            rad * 1.35,
            vec![
                GradientStop::new(0.0, if hover { pal.surface_hi } else { pal.surface }.to_skia()),
                GradientStop::new(1.0, pal.well.to_skia()),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint { shader, anti_alias: true, ..Paint::default() };
            pm.fill_path(&bp, &paint, FillRule::Winding, Transform::identity(), None);
        }
        stroke_solid(&mut pm, &bp, pal.card_border, 1.0, None);
    }

    // Ring
    let ring_r = rad - 5.0;
    if live {
        if let Some(rp) = circle_path(cx, cy, ring_r) {
            if let Some(shader) = LinearGradient::new(
                Point::from_xy(cx - ring_r, cy - ring_r),
                Point::from_xy(cx + ring_r, cy + ring_r),
                vec![
                    GradientStop::new(0.0, pal.accent.to_skia()),
                    GradientStop::new(1.0, pal.accent2.to_skia()),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                let paint = Paint { shader, anti_alias: true, ..Paint::default() };
                let st = Stroke { width: 4.8, line_cap: LineCap::Round, ..Stroke::default() };
                pm.stroke_path(&rp, &paint, &st, Transform::identity(), None);
            }
        }
    } else if starting {
        let start_a = phase * std::f32::consts::TAU * 1.3;
        let span = 1.9f32;
        let mut pb = PathBuilder::new();
        for k in 0..=28 {
            let a = start_a + span * (k as f32 / 28.0);
            let x = cx + ring_r * a.cos();
            let y = cy + ring_r * a.sin();
            if k == 0 { pb.move_to(x, y); } else { pb.line_to(x, y); }
        }
        if let Some(arc) = pb.finish() {
            stroke_solid(&mut pm, &arc, pal.amber, 4.8, None);
        }
    } else {
        if let Some(rp) = circle_path(cx, cy, ring_r) {
            stroke_solid(&mut pm, &rp, if state == "error" { pal.red } else { pal.track }, 3.8, None);
        }
    }

    // Power icon glyph
    let icon_col = if live && !pal.is_light {
        Rgba::rgb(255, 255, 255)
    } else if live {
        pal.accent
    } else if hover {
        pal.text
    } else {
        pal.muted
    };
    let ir = rad * 0.35;
    let pw = (rad * 0.10).max(2.8);
    // Open circle arc (60 deg gap at top = -90 deg)
    let mut pb = PathBuilder::new();
    let a0 = -std::f32::consts::FRAC_PI_2 + 0.52;
    let a1 = a0 + (std::f32::consts::TAU - 1.04);
    for k in 0..=36 {
        let a = a0 + (a1 - a0) * (k as f32 / 36.0);
        let x = cx + ir * a.cos();
        let y = cy + ir * a.sin();
        if k == 0 { pb.move_to(x, y); } else { pb.line_to(x, y); }
    }
    if let Some(arc) = pb.finish() {
        stroke_solid(&mut pm, &arc, icon_col, pw, None);
    }
    if let Some(stem) = line_path(cx, cy - ir * 1.25, cx, cy - ir * 0.15) {
        stroke_solid(&mut pm, &stem, icon_col, pw, None);
    }

    pixmap_to_slint(&pm)
}
