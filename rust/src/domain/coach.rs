// SPDX-License-Identifier: GPL-3.0-or-later
//! Shared Voice Coach constants, reading passages, target pitch corridors,
//! and Vocal Sky constellation star projection.

use crate::config::CoachSession;
use crate::motion::VocalSkyStar;

pub const PASSAGE_NAMES: &[&str] = &[
    "Rainbow Passage (1/3)",
    "Harvard Sentences (2/3)",
    "Natural Conversation (3/3)",
];

pub const PASSAGES: &[&str] = &[
    "When the sunlight strikes raindrops in the air, they act as a prism and form a rainbow. The rainbow is a division of white light into many beautiful colors. These take the shape of a long round arch, with its path high above, and its two ends apparently beyond the horizon.",
    "The birch canoe slid on the smooth planks. Glue the sheet to the dark blue background. It is easy to tell the depth of a well. These days a chicken leg is a rare dish. Rice is often served in round bowls.",
    "Hey everyone! Thanks for hanging out tonight — let me grab my headphones real quick and see how clear my voice sounds. Notice how bright front vowels like 'see' and 'say' feel lighter and more forward compared to deeper back vowels like 'moon' and 'call'.",
];

pub const COACH_BANDS: [(f64, f64, &str); 3] = [
    (175.0, 235.0, "Feminine"),
    (145.0, 185.0, "Androgynous"),
    (90.0, 135.0, "Masculine"),
];

pub const COACH_PB_MIN_PCT: f64 = 60.0;
pub const COACH_HISTORY_CAP: usize = 60;

/// Projects recent Coach sessions (stored oldest -> newest or newest -> oldest when reversed)
/// into normalized Vocal Sky constellation star coordinates.
pub fn project_vocal_sky_stars(
    history: &[CoachSession],
    max_stars: usize,
    hovered_idx: i32,
    is_dark: bool,
    high_contrast: bool,
) -> Vec<VocalSkyStar> {
    use crate::motion::tokens;
    let take_n = history.len().min(max_stars.max(1));
    let mut stars = Vec::with_capacity(take_n);
    let best_pct = history
        .iter()
        .map(|s| s.in_zone_pct)
        .fold(0.0_f64, f64::max);
    let any_hover = hovered_idx >= 0 && (hovered_idx as usize) < take_n;
    for (chron_i, s) in history.iter().take(take_n).rev().enumerate() {
        let nx = if take_n <= 1 {
            0.5
        } else {
            0.08 + 0.84 * (chron_i as f32 / (take_n - 1) as f32)
        };
        let acc = (s.in_zone_pct as f32 / 100.0).clamp(0.0, 1.0);
        let ny = (0.86 - acc * 0.70).clamp(0.12, 0.88);
        let is_record = s.in_zone_pct >= COACH_PB_MIN_PCT && s.in_zone_pct + 0.01 >= best_pct;
        let goal_low = s.goal.to_ascii_lowercase();
        let cluster = if goal_low.contains("masc") {
            2u32
        } else if goal_low.contains("andro") {
            1u32
        } else {
            0u32
        };
        let rgb = if high_contrast {
            if is_dark {
                if is_record { tokens::HC_DARK_GOLD } else { tokens::HC_DARK_ACCENT_A }
            } else if is_record {
                tokens::HC_LIGHT_GOLD
            } else {
                tokens::HC_LIGHT_ACCENT_A
            }
        } else if is_dark {
            if is_record {
                tokens::GOLD_DARK
            } else if cluster == 2 {
                tokens::MASC_B_DARK
            } else if cluster == 1 {
                tokens::CYAN_DARK
            } else {
                tokens::FEM_B_DARK
            }
        } else if is_record {
            tokens::GOLD_LIGHT
        } else if cluster == 2 {
            tokens::MASC_B_LIGHT
        } else if cluster == 1 {
            tokens::CYAN_LIGHT
        } else {
            tokens::FEM_B_LIGHT
        };
        let size = (0.35 + (s.seconds as f32 / 180.0).clamp(0.0, 0.65)).clamp(0.3, 1.0);
        let highlighted = hovered_idx == chron_i as i32;
        stars.push(VocalSkyStar {
            x: nx,
            y: ny,
            size,
            rgb,
            cluster,
            highlighted,
            dimmed: any_hover && !highlighted,
            is_record,
        });
    }
    stars
}
