//! Bundled Inter/JetBrainsMono typography with lazy system IPA fallback & cached alpha-mask glyph blitter.

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, OnceLock};

use ab_glyph::{Font, FontVec, PxScale, ScaleFont};
use tiny_skia::PixmapMut;

use crate::theme::Rgba;

// --------------------------------------------------------------------------- Font Loading (`fontdb` + IPA) & Cached Glyph Blitter

struct ChartFonts {
    sans: Option<FontVec>,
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

fn query_fontdb(db: &fontdb::Database, families: &[fontdb::Family<'_>], weight: fontdb::Weight) -> Option<FontVec> {
    let id = db.query(&fontdb::Query {
        families,
        weight,
        stretch: fontdb::Stretch::Normal,
        style: fontdb::Style::Normal,
    })?;
    db.with_face_data(id, |data, index| {
        FontVec::try_from_vec_and_index(data.to_vec(), index).ok()
    })
    .flatten()
}

fn font_has_symbols(f: &FontVec) -> bool {
    ['æ', '…', '−', 'Δ', '←', '→', '↕', '●']
        .iter()
        .all(|&ch| f.glyph_id(ch).0 != 0)
}

const BUNDLED_INTER_TTF: &[u8] = include_bytes!("../../../assets/fonts/Inter.ttf");
const BUNDLED_MONO_TTF: &[u8] = include_bytes!("../../../assets/fonts/JetBrainsMono.ttf");

/// Parses bundled Inter and JetBrainsMono TTFs once each with ZERO system font directory scan at startup.
fn chart_fonts() -> &'static ChartFonts {
    static FONTS: OnceLock<ChartFonts> = OnceLock::new();
    FONTS.get_or_init(|| {
        let sans = FontVec::try_from_vec(BUNDLED_INTER_TTF.to_vec()).ok();
        let mono = FontVec::try_from_vec(BUNDLED_MONO_TTF.to_vec()).ok();
        ChartFonts { sans, mono }
    })
}

/// Lazily scans OS fonts ONLY if a chart actually needs an IPA/symbol glyph missing from bundled TTFs.
fn lazy_ipa_font() -> Option<&'static FontVec> {
    static IPA: OnceLock<Option<FontVec>> = OnceLock::new();
    IPA.get_or_init(|| {
        let mut db = fontdb::Database::new();
        db.load_system_fonts();
        query_fontdb(
            &db,
            &[
                fontdb::Family::Name("DejaVu Sans"),
                fontdb::Family::Name("Noto Sans"),
                fontdb::Family::Name("Segoe UI"),
                fontdb::Family::SansSerif,
            ],
            fontdb::Weight::NORMAL,
        )
        .filter(font_has_symbols)
        .or_else(|| {
            load_first_font(&[
                "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
                "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "C:\\Windows\\Fonts\\segoeui.ttf",
            ])
        })
    })
    .as_ref()
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) enum FontKind {
    Sans,
    SansBold,
    Mono,
}

#[derive(Clone, Copy)]
pub(crate) enum Align {
    Left,
    Center,
    Right,
}

fn pick_font(kind: FontKind) -> Option<&'static FontVec> {
    let f = chart_fonts();
    match kind {
        FontKind::Sans | FontKind::SansBold => f.sans.as_ref().or(f.mono.as_ref()),
        FontKind::Mono => f.mono.as_ref().or(f.sans.as_ref()),
    }
}

fn pick_font_for_char(kind: FontKind, ch: char) -> Option<(&'static FontVec, u8)> {
    let f = chart_fonts();
    let primary = pick_font(kind)?;
    let ptag = match kind {
        FontKind::Sans | FontKind::SansBold => 0,
        FontKind::Mono => 2,
    };
    if primary.glyph_id(ch).0 != 0 {
        return Some((primary, ptag));
    }
    if let Some(sans) = f.sans.as_ref() {
        if sans.glyph_id(ch).0 != 0 {
            return Some((sans, 0));
        }
    }
    if let Some(mono) = f.mono.as_ref() {
        if mono.glyph_id(ch).0 != 0 {
            return Some((mono, 2));
        }
    }
    if let Some(ipa) = lazy_ipa_font() {
        if ipa.glyph_id(ch).0 != 0 {
            return Some((ipa, 3));
        }
    }
    Some((primary, ptag))
}

struct CachedGlyph {
    min_x: i32,
    min_y: i32,
    width: u32,
    height: u32,
    alpha: Vec<u8>,
}

type GlyphCacheMap = HashMap<(u8, char, u16), CachedGlyph>;

fn glyph_cache() -> &'static Mutex<GlyphCacheMap> {
    static CACHE: OnceLock<Mutex<GlyphCacheMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::with_capacity(512)))
}

pub(crate) fn measure_text(text: &str, size_px: f32, kind: FontKind) -> f32 {
    if pick_font(kind).is_none() {
        return text.chars().count() as f32 * size_px * 0.56;
    }
    let scale = PxScale::from(size_px);
    let mut w = 0.0f32;
    let mut prev: Option<(u8, ab_glyph::GlyphId)> = None;
    for ch in text.chars() {
        if let Some((font, tag)) = pick_font_for_char(kind, ch) {
            let sf = font.as_scaled(scale);
            let gid = font.glyph_id(ch);
            if let Some((ptag, pgid)) = prev {
                if ptag == tag {
                    w += sf.kern(pgid, gid);
                }
            }
            w += sf.h_advance(gid);
            prev = Some((tag, gid));
        }
    }
    w
}

pub(crate) fn elide_text(text: &str, max_w: f32, size_px: f32, kind: FontKind) -> String {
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
pub(crate) fn draw_text_dpr(
    pm: &mut PixmapMut<'_>,
    text: &str,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    size_px: f32,
    dpr: f32,
    kind: FontKind,
    align: Align,
    col: Rgba,
) {
    let Some(base_font) = pick_font(kind) else {
        return;
    };
    let phys_size = (size_px * dpr).max(4.0);
    let size_q = (phys_size * 4.0).round().clamp(16.0, 2048.0) as u16;
    let sf = base_font.as_scaled(PxScale::from(phys_size));
    let tw = measure_text(text, phys_size, kind);
    let sx = x * dpr;
    let sy = y * dpr;
    let sw = w * dpr;
    let sh = h * dpr;
    let start_x = match align {
        Align::Left => sx,
        Align::Center => sx + (sw - tw) * 0.5,
        Align::Right => sx + sw - tw,
    };
    let baseline = (sy + (sh + sf.ascent() + sf.descent()) * 0.5).round();
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let pixels = pm.pixels_mut();
    let sr = col.r as u32;
    let sg = col.g as u32;
    let sb = col.b as u32;
    let sa_u = col.a as u32;
    if sa_u == 0 {
        return;
    }

    let mut cur_x = start_x;
    let mut prev = None;
    let mut cache = glyph_cache().lock().unwrap_or_else(|e| e.into_inner());
    if cache.len() > 2048 {
        cache.clear();
    }

    for ch in text.chars() {
        let Some((font, ftag)) = pick_font_for_char(kind, ch) else {
            continue;
        };
        let gid = font.glyph_id(ch);
        if ftag == (match kind { FontKind::Sans | FontKind::SansBold => 0, FontKind::Mono => 2 }) {
            if let Some(p) = prev {
                cur_x += sf.kern(p, gid);
            }
            prev = Some(gid);
        } else {
            prev = None;
        }

        let key = (ftag, ch, size_q);
        let entry = cache.entry(key).or_insert_with(|| {
            let glyph = gid.with_scale_and_position(PxScale::from(phys_size), ab_glyph::point(0.0, 0.0));
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bb = outlined.px_bounds();
                let gw = (bb.width().ceil().max(0.0)) as u32;
                let gh = (bb.height().ceil().max(0.0)) as u32;
                let mut alpha = vec![0u8; (gw * gh) as usize];
                outlined.draw(|gx, gy, cov| {
                    if gx < gw && gy < gh {
                        let boosted = cov.clamp(0.0, 1.0).powf(0.76);
                        alpha[(gy * gw + gx) as usize] = (boosted * 255.0).round() as u8;
                    }
                });
                CachedGlyph {
                    min_x: bb.min.x.floor() as i32,
                    min_y: bb.min.y.floor() as i32,
                    width: gw,
                    height: gh,
                    alpha,
                }
            } else {
                CachedGlyph {
                    min_x: 0,
                    min_y: 0,
                    width: 0,
                    height: 0,
                    alpha: Vec::new(),
                }
            }
        });

        let ox = cur_x.round() as i32 + entry.min_x;
        let oy = baseline as i32 + entry.min_y;
        let gw = entry.width as i32;
        let gh = entry.height as i32;
        for gy in 0..gh {
            let py = oy + gy;
            if py < 0 || py >= ph {
                continue;
            }
            let row_off = (py as usize) * (pw as usize);
            let a_row = (gy as usize) * (gw as usize);
            for gx in 0..gw {
                let cov_u = entry.alpha[a_row + gx as usize] as u32;
                if cov_u == 0 {
                    continue;
                }
                let px = ox + gx;
                if px < 0 || px >= pw {
                    continue;
                }
                let a = (cov_u * sa_u + 127) / 255;
                if a == 0 {
                    continue;
                }
                let idx = row_off + px as usize;
                let dst = pixels[idx];
                let inv = 255 - a;
                let na = ((255 * a + dst.alpha() as u32 * inv + 127) / 255).min(255) as u8;
                let nr = (((sr * a + dst.red() as u32 * inv + 127) / 255).min(na as u32)) as u8;
                let ng = (((sg * a + dst.green() as u32 * inv + 127) / 255).min(na as u32)) as u8;
                let nb = (((sb * a + dst.blue() as u32 * inv + 127) / 255).min(na as u32)) as u8;
                if let Some(pcol) = tiny_skia::PremultipliedColorU8::from_rgba(nr, ng, nb, na) {
                    pixels[idx] = pcol;
                }
            }
        }

        cur_x += font.as_scaled(PxScale::from(phys_size)).h_advance(gid);
    }
}

