// SPDX-License-Identifier: GPL-3.0-or-later
//! N3K0 Voice Changer for Android — Native Slint 1.19 + Shared Desktop Core (`cdylib`).
//! Reuses 100% of `tokens.toml`, C11 DSP (`crates/n3k0-engine-sys`), all 6 OpenGL ES 3.0
//! Vocal Prism shaders (`gpu_renderer`), HiDPI `charts`, `motion`, `theme`, `config`,
//! `engine_ffi`, `engine_transport`, and `symphonia` WAV/audio codecs with zero duplication.

#[path = "../../../rust/src/config.rs"]
pub mod config;
#[path = "../../../rust/src/domain/mod.rs"]
pub mod domain;
#[path = "../../../rust/src/engine_ffi.rs"]
pub mod engine_ffi;
#[path = "../../../rust/src/engine_transport.rs"]
pub mod engine_transport;
#[path = "../../../rust/src/gpu_renderer/mod.rs"]
pub mod gpu_renderer;
#[path = "../../../rust/src/motion.rs"]
pub mod motion;
#[path = "../../../rust/src/software_canvas.rs"]
pub mod software_canvas;
#[path = "../../../rust/src/theme.rs"]
pub mod theme;
#[path = "../../../rust/src/charts/mod.rs"]
pub mod charts;
#[path = "../../../rust/src/audio_sys/codecs.rs"]
pub mod codecs;

pub mod jni_bridge;
pub mod mobile_app;

slint::include_modules!();

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(app: i_slint_backend_android_activity::AndroidApp) {
    android_logger::init_once(
        android_logger::Config::default()
            .with_max_level(log::LevelFilter::Info)
            .with_tag("N3K0Slint"),
    );
    log::info!("Starting N3K0 Voice Changer Android (Slint 1.19 · GameActivity · Vocal Prism)");
    jni_bridge::init_from_android_app(&app);
    if let Err(e) = slint::platform::set_platform(Box::new(
        i_slint_backend_android_activity::AndroidPlatform::new(app),
    )) {
        log::error!("slint::platform::set_platform failed: {e}");
        return;
    }
    mobile_app::run_mobile_app();
}
