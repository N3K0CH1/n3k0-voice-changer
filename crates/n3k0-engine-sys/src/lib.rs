//! Native C11/C++ audio & DSP engine static library crate (`libn3k0_engine_api.a`).
//!
//! Isolating the C11/C++ build here prevents Slint UI (`ui/*.slint`) and design token
//! (`tokens.toml`) edits in the root crate from recompiling the C11/C++ engine.

/// Zero-cost link anchor ensuring Cargo links `libn3k0_engine_api.a` into downstream crates.
#[inline(always)]
pub fn link_anchor() {}
