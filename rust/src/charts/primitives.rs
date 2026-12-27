//! Shared HiDPI canvas allocation, caching, and Skia vector drawing primitives.

use std::cell::RefCell;

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path as SkPath, PathBuilder, Pixmap, PixmapMut, Stroke,
    StrokeDash, Transform,
};

use crate::theme::{Rgba, ThemePalette};

pub(crate) const MAX_CANVAS_DIM: u32 = 4096;

#[inline]
pub(crate) fn clamp_safe(v: f32, lo: f32, hi: f32) -> f32 {
    if !v.is_finite() || lo >= hi {
        lo
    } else {
        v.clamp(lo, hi)
    }
}

#[inline]
pub(crate) fn sanitize_dpr(dpr: f32) -> f32 {
    if dpr.is_finite() {
        dpr.clamp(1.0, 3.0)
    } else {
        1.0
    }
}

#[inline]
pub(crate) fn hidpi_dims(w_log: u32, h_log: u32, min_w: u32, min_h: u32, dpr: f32) -> (u32, u32, f32, f32, f32) {
    let dpr = sanitize_dpr(dpr);
    let lw = w_log.clamp(min_w.min(MAX_CANVAS_DIM), MAX_CANVAS_DIM);
    let lh = h_log.clamp(min_h.min(MAX_CANVAS_DIM), MAX_CANVAS_DIM);
    let eff_dpr = dpr
        .min(MAX_CANVAS_DIM as f32 / lw as f32)
        .min(MAX_CANVAS_DIM as f32 / lh as f32)
        .max(1.0);
    let pw = ((lw as f32 * eff_dpr).round() as u32).clamp(1, MAX_CANVAS_DIM);
    let ph = ((lh as f32 * eff_dpr).round() as u32).clamp(1, MAX_CANVAS_DIM);
    (pw, ph, lw as f32, lh as f32, eff_dpr)
}

#[cfg(test)]
#[allow(dead_code)]
pub(crate) fn make_pixmap(w_px: u32, h_px: u32, min_w: u32, min_h: u32) -> Option<Pixmap> {
    let (pw, ph, ..) = hidpi_dims(w_px, h_px, min_w, min_h, 1.0);
    Pixmap::new(pw, ph)
}

pub(crate) fn render_hidpi_direct(
    w_log: u32,
    h_log: u32,
    min_w: u32,
    min_h: u32,
    dpr: f32,
    draw: impl FnOnce(&mut PixmapMut<'_>, f32, f32, f32),
) -> Image {
    let (pw, ph, lw, lh, eff_dpr) = hidpi_dims(w_log, h_log, min_w, min_h, dpr);
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(pw, ph);
    if let Some(mut pix) = PixmapMut::from_bytes(buf.make_mut_bytes(), pw, ph) {
        draw(&mut pix, lw, lh, eff_dpr);
    } else {
        return Image::default();
    }
    Image::from_rgba8_premultiplied(buf)
}

pub(crate) fn render_hidpi_cached<K: Eq>(
    bg_cache: &RefCell<Option<(K, Pixmap)>>,
    key: K,
    pw: u32,
    ph: u32,
    build_bg: impl FnOnce(&mut PixmapMut<'_>),
    draw_fg: impl FnOnce(&mut PixmapMut<'_>),
) -> Image {
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(pw, ph);
    {
        let mut cache = bg_cache.borrow_mut();
        let hit = cache.as_ref().is_some_and(|(ck, _)| *ck == key);
        if !hit {
            let Some(mut bg_pm) = Pixmap::new(pw, ph) else {
                return Image::default();
            };
            build_bg(&mut bg_pm.as_mut());
            *cache = Some((key, bg_pm));
        }
        if let Some((_, ref cpm)) = *cache {
            let dst = buf.make_mut_bytes();
            let src = cpm.data();
            if dst.len() == src.len() {
                dst.copy_from_slice(src);
            }
        }
    }
    if let Some(mut pix) = PixmapMut::from_bytes(buf.make_mut_bytes(), pw, ph) {
        draw_fg(&mut pix);
    } else {
        return Image::default();
    }
    Image::from_rgba8_premultiplied(buf)
}


// --------------------------------------------------------------------------- Skia Primitives & Zero-Copy Slint Bridge

pub(crate) fn pal_fingerprint(pal: &ThemePalette) -> u64 {
    let mut h: u64 = (if pal.is_light { 1 } else { 0 }) | (if pal.high_contrast { 2 } else { 0 });
    for c in [
        pal.well,
        pal.card_border,
        pal.accent,
        pal.accent2,
        pal.accent2_hi,
        pal.input_col,
        pal.green,
        pal.male_band,
        pal.female_band,
        pal.chart_grid,
        pal.muted,
    ] {
        let v = ((c.r as u64) << 24) | ((c.g as u64) << 16) | ((c.b as u64) << 8) | (c.a as u64);
        h = h.wrapping_mul(0x9E37_79B9_7F4A_7C15).wrapping_add(v);
    }
    h
}

pub(crate) fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<SkPath> {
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

pub(crate) fn circle_path(cx: f32, cy: f32, r: f32) -> Option<SkPath> {
    if r <= 0.1 {
        return None;
    }
    let mut pb = PathBuilder::new();
    pb.push_circle(cx, cy, r);
    pb.finish()
}

pub(crate) fn line_path(x1: f32, y1: f32, x2: f32, y2: f32) -> Option<SkPath> {
    let mut pb = PathBuilder::new();
    pb.move_to(x1, y1);
    pb.line_to(x2, y2);
    pb.finish()
}

pub(crate) fn solid_paint(col: Rgba) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(col.to_skia());
    p.anti_alias = true;
    p
}

pub(crate) fn stroke_solid(pm: &mut PixmapMut<'_>, path: &SkPath, col: Rgba, width: f32, dash: Option<&[f32]>, xf: Transform) {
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
    pm.stroke_path(path, &p, &st, xf, None);
}

pub(crate) fn fill_solid(pm: &mut PixmapMut<'_>, path: &SkPath, col: Rgba, xf: Transform) {
    let p = solid_paint(col);
    pm.fill_path(path, &p, FillRule::Winding, xf, None);
}

pub(crate) fn catmull_rom_path(
    pts: &[(f32, f32)],
    close_to_y: Option<f32>,
    y_bounds: Option<(f32, f32)>,
) -> Option<SkPath> {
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
            let mut c1y = p1.1 + (p2.1 - p0.1) / 6.0;
            let c2x = p2.0 - (p3.0 - p1.0) / 6.0;
            let mut c2y = p2.1 - (p3.1 - p1.1) / 6.0;
            if let Some((y_min, y_max)) = y_bounds {
                c1y = clamp_safe(c1y, y_min, y_max);
                c2y = clamp_safe(c2y, y_min, y_max);
            }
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

