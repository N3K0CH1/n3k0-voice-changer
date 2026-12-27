//! Interactive HiDPI pro-audio visualizers rendered via `tiny-skia` + `ab_glyph`
//! into zero-copy premultiplied `slint::Image` buffers.

mod chain;
mod eq;
mod gauges;
mod hsv;
mod meter;
mod pitch;
mod primitives;
mod text;
mod vowel;
mod waveform;

pub use chain::{ChainStage, SignalChainState};
pub use eq::{EqBandSpec, EqCanvasState, EQ_BANDS};
pub use gauges::{
    render_resonance_bar, render_resonance_bar_hidpi, render_vocal_weight,
    render_vocal_weight_hidpi,
};
pub use hsv::{
    hex_to_hsv, hsv_to_hex, hsv_to_rgb, render_hsv_hue_bar, render_hsv_hue_bar_hidpi,
    render_hsv_sv_box, render_hsv_sv_box_hidpi,
};
pub use meter::{meter_x_to_gate_db, render_level_meter, render_level_meter_hidpi, MeterSmoother};
pub use pitch::PitchGraphState;
#[cfg(test)]
#[allow(unused_imports)]
pub(crate) use primitives::make_pixmap;
pub use primitives::hz_to_note;
pub use vowel::VowelSpaceState;
pub use waveform::WaveformState;
