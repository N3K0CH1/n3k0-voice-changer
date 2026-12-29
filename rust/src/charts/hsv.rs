//! Interactive HSV Color Picker Canvases (SV Box + Hue Bar).

use std::sync::{Mutex, OnceLock};

use slint::{Image, Rgba8Pixel, SharedPixelBuffer};
use tiny_skia::{Pixmap, PixmapMut, Transform};

use crate::theme::{parse_hex, Rgba};
use super::primitives::{
    circle_path, clamp_safe, hidpi_dims, render_hidpi_direct, rounded_rect_path, stroke_solid,
};

// --------------------------------------------------------------------------- 8. Interactive HSV Color Picker (Accent Dialog)

pub fn hsv_to_rgb(h_deg: f32, s: f32, v: f32) -> (u8, u8, u8) {
    let h = h_deg.rem_euclid(360.0);
    let s = s.clamp(0.0, 1.0);
    let v = v.clamp(0.0, 1.0);
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0) % 2.0 - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match (h as i32) / 60 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    (
        ((r1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((g1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
        ((b1 + m) * 255.0).round().clamp(0.0, 255.0) as u8,
    )
}

pub fn hsv_to_hex(h_deg: f32, s: f32, v: f32) -> String {
    let (r, g, b) = hsv_to_rgb(h_deg, s, v);
    format!("#{r:02x}{g:02x}{b:02x}")
}

pub fn hex_to_hsv(hex: &str) -> (f32, f32, f32) {
    let Some(c) = parse_hex(hex) else {
        return (260.0, 0.63, 0.96);
    };
    let r = c.r as f32 / 255.0;
    let g = c.g as f32 / 255.0;
    let b = c.b as f32 / 255.0;
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

pub fn render_hsv_sv_box(w_log: u32, h_log: u32, hue_deg: f32, sat: f32, val: f32) -> Image {
    render_hsv_sv_box_hidpi(w_log, h_log, 1.0, hue_deg, sat, val)
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct HsvSvBgKey {
    pw: u32,
    ph: u32,
    hue_q: u16,
}

fn hsv_sv_cache() -> &'static Mutex<Option<(HsvSvBgKey, Pixmap)>> {
    static CACHE: OnceLock<Mutex<Option<(HsvSvBgKey, Pixmap)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

pub fn render_hsv_sv_box_hidpi(
    w_log: u32,
    h_log: u32,
    dpr: f32,
    hue_deg: f32,
    sat: f32,
    val: f32,
) -> Image {
    let (w, h, lw, lh, eff_dpr) = hidpi_dims(w_log, h_log, 64, 48, dpr);
    let hue_norm = hue_deg.rem_euclid(360.0);
    let key = HsvSvBgKey {
        pw: w,
        ph: h,
        hue_q: (hue_norm * 4.0).round() as u16,
    };
    let mut buf = SharedPixelBuffer::<Rgba8Pixel>::new(w, h);
    {
        let mut cache = hsv_sv_cache().lock().unwrap_or_else(|e| e.into_inner());
        let hit = cache.as_ref().is_some_and(|(ck, _)| *ck == key);
        if !hit {
            let Some(mut bg_pm) = Pixmap::new(w, h) else {
                return Image::default();
            };
            let pixels = bg_pm.pixels_mut();
            for y in 0..h {
                let v = 1.0 - (y as f32 / (h.saturating_sub(1).max(1)) as f32);
                for x in 0..w {
                    let s = x as f32 / (w.saturating_sub(1).max(1)) as f32;
                    let (r, g, b) = hsv_to_rgb(hue_norm, s, v);
                    if let Some(p) = tiny_skia::PremultipliedColorU8::from_rgba(r, g, b, 255) {
                        pixels[(y * w + x) as usize] = p;
                    }
                }
            }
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
    if let Some(mut pix) = PixmapMut::from_bytes(buf.make_mut_bytes(), w, h) {
        let xf = Transform::from_scale(eff_dpr, eff_dpr);
        let pad = 7.5_f32;
        let cx = (sat.clamp(0.0, 1.0) * (lw - 1.0)).clamp(pad, (lw - 1.0 - pad).max(pad));
        let cy = ((1.0 - val.clamp(0.0, 1.0)) * (lh - 1.0)).clamp(pad, (lh - 1.0 - pad).max(pad));
        if let Some(c) = circle_path(cx, cy, 5.5) {
            stroke_solid(&mut pix, &c, Rgba::rgb(0, 0, 0), 3.0, None, xf);
            stroke_solid(&mut pix, &c, Rgba::rgb(255, 255, 255), 1.8, None, xf);
        }
    } else {
        return Image::default();
    }
    Image::from_rgba8_premultiplied(buf)
}

pub fn render_hsv_hue_bar(w_log: u32, h_log: u32, hue_deg: f32) -> Image {
    render_hsv_hue_bar_hidpi(w_log, h_log, 1.0, hue_deg)
}

pub fn render_hsv_hue_bar_hidpi(w_log: u32, h_log: u32, dpr: f32, hue_deg: f32) -> Image {
    render_hidpi_direct(w_log, h_log, 64, 14, dpr, |pm, lw, lh, eff_dpr| {
    let w = pm.width();
    let h = pm.height();
    let pixels = pm.pixels_mut();
    for x in 0..w {
        let hue = (x as f32 / (w.saturating_sub(1).max(1)) as f32) * 360.0;
        let (r, g, b) = hsv_to_rgb(hue, 1.0, 1.0);
        if let Some(p) = tiny_skia::PremultipliedColorU8::from_rgba(r, g, b, 255) {
            for y in 0..h {
                pixels[(y * w + x) as usize] = p;
            }
        }
    }
    let xf = Transform::from_scale(eff_dpr, eff_dpr);
    let hx = (hue_deg.clamp(0.0, 360.0) / 360.0) * (lw - 1.0);
    if let Some(r) = rounded_rect_path(
        clamp_safe(hx - 3.0, 1.0, lw - 7.0),
        1.0,
        6.0,
        lh - 2.0,
        3.0,
    ) {
        stroke_solid(pm, &r, Rgba::rgb(0, 0, 0), 2.6, None, xf);
        stroke_solid(pm, &r, Rgba::rgb(255, 255, 255), 1.4, None, xf);
    }
    })
}
