// SPDX-License-Identifier: GPL-3.0-or-later
//! Real dGPU OpenGL/FemtoVG screenshot & 60fps H.264 showcase video capture rig for
//! N3K0 Voice Changer ("VOCAL PRISM — Optical Kinetic Studio").
//!
//! Launches the real `MainWindow` + `StudioController` on Slint's `winit` + `femtovg` OpenGL
//! backend, attaches the 3-layer OpenGL pipeline (`BeforeRendering` atmosphere +
//! `BorrowedOpenGLTextureBuilder` FBOs + `AfterRendering` GPU particles), steps a deterministic
//! 60fps `MotionEngine`, captures 18 crisp dGPU PNG screenshots across every workspace/state,
//! and pipes 1080 live 60fps RGBA frames directly into `ffmpeg` to produce a silky MP4 video.
//!
//! Usage:
//!   cargo run --example render_gpu_showcase -- <out_dir>
//!   SKIP_VIDEO=1 cargo run --example render_gpu_showcase -- <out_dir>

use std::cell::RefCell;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use slint::{ComponentHandle, LogicalSize, SharedString};

use n3k0_studio::app::core::EngineState;
use n3k0_studio::app::state::{CliArgs, DirtyFlags, StudioController};
use n3k0_studio::app::{MainWindow, OpticalState, ShellState, Theme};
use n3k0_studio::audio_sys::{EchoCancel, VirtualMic};
use n3k0_studio::config::{AppConfig, AppPaths, MODE_FEM, MODE_MASC};
use n3k0_studio::gpu_renderer::{attach_gpu_renderer, borrowed_gl_image};
use n3k0_studio::motion::{tokens, OverlayFxState};

fn save_rgba_png(w: u32, h: u32, rgba: &[u8], path: &Path) {
    let mut pm = tiny_skia::Pixmap::new(w, h).expect("pixmap");
    let dst = pm.data_mut();
    for chunk_idx in 0..(w as usize * h as usize) {
        let i = chunk_idx * 4;
        let a = rgba[i + 3] as u16;
        dst[i] = ((rgba[i] as u16 * a) / 255) as u8;
        dst[i + 1] = ((rgba[i + 1] as u16 * a) / 255) as u8;
        dst[i + 2] = ((rgba[i + 2] as u16 * a) / 255) as u8;
        dst[i + 3] = 255;
    }
    pm.save_png(path).expect("save png");
}

fn spawn_ffmpeg_writer(w: u32, h: u32, out_mp4: &Path) -> Child {
    Command::new("ffmpeg")
        .args([
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgba",
            "-s",
            &format!("{w}x{h}"),
            "-r",
            "60",
            "-i",
            "-",
            "-vf",
            "crop=trunc(iw/2)*2:trunc(ih/2)*2",
            "-c:v",
            "libx264",
            "-pix_fmt",
            "yuv420p",
            "-crf",
            "17",
            "-preset",
            "medium",
            "-movflags",
            "+faststart",
            out_mp4.to_str().expect("utf8 mp4 path"),
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("Failed to spawn ffmpeg")
}

fn sync_gpu_bindings(ctrl: &mut StudioController, win: &MainWindow) {
    let scale = win.window().scale_factor().max(1.0);
    let sky_vis = win.get_sky_visible();
    let sky_w = win.get_sky_logical_w().max(320.0);
    let sky_h = win.get_sky_logical_h().max(120.0);
    let desired_sky = (
        (sky_w * scale).round().clamp(320.0, 3840.0) as u32,
        (sky_h * scale).round().clamp(120.0, 1024.0) as u32,
    );
    let (epoch, core_t, rib_t, sky_t) = {
        let mut g = ctrl.gpu_shared.lock().unwrap();
        g.scene = ctrl.motion.scene.clone();
        g.render_sky = sky_vis;
        g.sky_desired_size = desired_sky;
        (g.gl_epoch, g.core_tex, g.ribbon_tex, g.sky_tex)
    };
    let op = win.global::<OpticalState>();
    if epoch != ctrl.bound_gl_epoch {
        ctrl.bound_gl_epoch = epoch;
        ctrl.bound_core_tex = 0;
        ctrl.bound_ribbon_tex = 0;
        ctrl.bound_sky_tex = 0;
    }
    if let Some(ct) = core_t {
        if ct.0 != ctrl.bound_core_tex {
            if let Some(img) = borrowed_gl_image(ct) {
                op.set_core_image(img);
                ctrl.bound_core_tex = ct.0;
            }
        }
    }
    if let Some(rt) = rib_t {
        if rt.0 != ctrl.bound_ribbon_tex {
            if let Some(img) = borrowed_gl_image(rt) {
                op.set_pitch_ribbon_image(img);
                ctrl.bound_ribbon_tex = rt.0;
            }
        }
    }
    if let Some(st) = sky_t {
        if st.0 != ctrl.bound_sky_tex {
            if let Some(img) = borrowed_gl_image(st) {
                op.set_vocal_sky_image(img);
                ctrl.bound_sky_tex = st.0;
                if let Ok(mut g) = ctrl.gpu_shared.lock() {
                    g.bound_sky_tex_id = st.0;
                }
            }
        }
    }
    let atmo_on = !ctrl.motion.scene.high_contrast
        && !ctrl.motion.scene.is_oled
        && ctrl.motion.scene.effects_tier >= 1;
    win.global::<Theme>().set_gpu_atmosphere_active(atmo_on);
    op.set_gpu_live_fbo(true);
}

fn reset_base_demo_state(ctrl: &mut StudioController, win: &MainWindow) {
    ctrl.cfg.surface_theme = "obsidian".into();
    ctrl.cfg.energy_spectrum = "auto".into();
    ctrl.cfg.high_contrast = false;
    ctrl.cfg.glow_intensity = "vivid".into();
    ctrl.cfg.reduced_motion = false;
    ctrl.cfg.voice_mode = MODE_FEM;
    ctrl.cfg.preset = "Medium".into();
    ctrl.cfg.formant = 1.19;
    ctrl.cfg.target_hz = 185.0;
    ctrl.cfg.pitch_st = 6.0;
    ctrl.cfg.max_st = 8.0;
    ctrl.cfg.body = -3.0;
    ctrl.cfg.eq_pres = 1.5;
    ctrl.cfg.eq_sib = -0.5;
    ctrl.cfg.eq_air = 1.5;
    ctrl.cfg.compact_mode = false;
    ctrl.cfg.horizon_compact = false;
    ctrl.cfg.coach_sky_visible = true;
    ctrl.cfg.rvc_enable = false;
    ctrl.cfg.neural_polish = true;
    ctrl.cfg.denoise = 0.45;
    ctrl.cfg.echo_cancel = false;
    ctrl.cfg.auto_formant = true;
    ctrl.cfg.last_workspace = 0;

    ctrl.engine_state = EngineState::Live;
    ctrl.bypass = false;
    ctrl.muted = false;
    ctrl.focus_mode = false;
    ctrl.live_in_zone_streak_s = 0.0;
    ctrl.connected_apps = vec!["Discord".into()];

    ctrl.motion.scene.overlay = OverlayFxState::default();
    ctrl.motion.scene.gold_flare = 0.0;
    ctrl.motion.scene.frost_amount = 0.0;
    ctrl.motion.scene.effects_tier = 3;
    ctrl.motion.scene.glow_scale = 1.0;
    ctrl.motion.snap_dark_mode(true);
    ctrl.motion.snap_voice_mode(false);
    ctrl.motion.snap_error_alert(false);
    ctrl.motion.set_focus_mode(false);
    ctrl.motion.set_gold_streak(false);
    ctrl.motion.set_bypass_frost(false);

    win.global::<ShellState>().set_active_workspace(0);
    win.global::<ShellState>().set_compact_mode(false);
    win.global::<ShellState>().set_bypassed(false);
    win.global::<ShellState>().set_muted(false);
    win.global::<OpticalState>().set_focus_mode(false);
    win.global::<OpticalState>().set_command_palette_open(false);
    win.global::<OpticalState>().set_live_streak_gold(false);
    win.global::<OpticalState>().set_live_streak_text("".into());
    win.global::<OpticalState>().set_coach_record_active(false);
    win.global::<Theme>().set_focus_mode(false);
    win.global::<Theme>().set_error_blend(0.0);

    ctrl.apply_theme(win);
    ctrl.seed_demo_data(win);
    ctrl.refresh_optical_scene_data(win);
    ctrl.motion.set_voice_telemetry(true, -19.0, 206.0, true);
    for _ in 0..40 {
        ctrl.motion.step(1.0 / 60.0);
    }
    ctrl.dirty.set(DirtyFlags::ALL);
    ctrl.sync_dirty(win);
    ctrl.render_dirty_charts(win, true);
}

fn main() {
    let out_dir = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("n3k0_v5_showcase"));
    std::fs::create_dir_all(&out_dir).expect("create out_dir");

    slint::BackendSelector::new()
        .backend_name("winit".into())
        .renderer_name("femtovg".into())
        .select()
        .expect("Failed to select winit + femtovg OpenGL backend");

    let paths = AppPaths::resolve();
    let cfg = AppConfig::default();
    let cli = CliArgs {
        demo: true,
        ..Default::default()
    };
    let (ui_tx, _ui_rx) = mpsc::channel();
    let ctrl = Rc::new(RefCell::new(StudioController::new(
        paths,
        cfg,
        &cli,
        None,
        ui_tx,
        None,
        Arc::new(VirtualMic::new()),
        Arc::new(EchoCancel::new()),
    )));

    let win = MainWindow::new().expect("MainWindow::new");
    win.window().set_size(LogicalSize::new(1220.0, 780.0));

    let gpu_shared = Arc::clone(&ctrl.borrow().gpu_shared);
    gpu_shared.lock().unwrap().core_fbo_size = 768;
    attach_gpu_renderer(win.window(), Arc::clone(&gpu_shared))
        .expect("attach_gpu_renderer failed");

    {
        let mut s = ctrl.borrow_mut();
        s.sync_initial_static_labels(&win);
        s.refresh_devices_sync(&win, false);
        reset_base_demo_state(&mut s, &win);
    }

    let ffmpeg_child: Arc<std::sync::Mutex<Option<Child>>> = Arc::new(std::sync::Mutex::new(None));
    let stage = Arc::new(AtomicUsize::new(0));
    let frame_idx = Arc::new(AtomicU32::new(0));
    let waiting_capture = Arc::new(AtomicBool::new(false));
    let gpu_announced = Rc::new(RefCell::new(false));
    let skip_video = std::env::var("SKIP_VIDEO").is_ok_and(|v| v == "1");

    let out_dir_rc = Rc::new(out_dir);
    let weak = win.as_weak();
    let ctrl_rc = Rc::clone(&ctrl);
    let gpu_rc = Arc::clone(&gpu_shared);

    const FULL_STILL_COUNT: usize = 17;
    const VIDEO_STAGE: usize = FULL_STILL_COUNT;
    const COMPACT_STAGE: usize = VIDEO_STAGE + 1;
    const TOTAL_VIDEO_FRAMES: u32 = 1080; // 18.0 seconds @ 60fps

    let timer = slint::Timer::default();
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || {
        let Some(w) = weak.upgrade() else {
            return;
        };
        if waiting_capture.load(Ordering::Acquire) {
            return;
        }

        let (gpu_ready, renderer_name) = {
            let g = gpu_rc.lock().unwrap();
            (g.active_gpu, g.renderer_name.clone())
        };
        if !gpu_ready {
            w.window().request_redraw();
            return;
        }
        if !*gpu_announced.borrow() {
            println!("=== N3K0 dGPU Renderer Active: {renderer_name} ===");
            *gpu_announced.borrow_mut() = true;
            {
                let mut s = ctrl_rc.borrow_mut();
                sync_gpu_bindings(&mut s, &w);
            }
            w.window().request_redraw();
            return;
        }

        let cur_stage = stage.load(Ordering::Acquire);
        let cur_f = frame_idx.load(Ordering::Acquire);

        // ── STAGE 0..16: Capture 17 full-size 1220x780 dGPU PNGs ──
        if cur_stage < FULL_STILL_COUNT {
            let shot = cur_stage;
            if cur_f == 0 {
                let mut s = ctrl_rc.borrow_mut();
                reset_base_demo_state(&mut s, &w);
                match shot {
                    0 => {
                        // 01: Stage Obsidian Dark (Feminine Orchid Vocal Core + Pitch Ribbon)
                    }
                    1 => {
                        // 02: Stage Porcelain Paper Light (Blown-Glass Crystal Core, 0% dark fringe)
                        s.set_surface_theme(&w, "porcelain");
                        s.motion.snap_dark_mode(false);
                    }
                    2 => {
                        // 03: Stage Masculine Cyan Obsidian
                        s.cfg.voice_mode = MODE_MASC;
                        s.cfg.formant = 0.81;
                        s.cfg.target_hz = 110.0;
                        s.apply_theme(&w);
                        s.motion.snap_voice_mode(true);
                        s.seed_demo_data(&w);
                        s.refresh_optical_scene_data(&w);
                        s.motion.set_voice_telemetry(true, -18.5, 112.0, true);
                    }
                    3 => {
                        // 04: Ember Energy Spectrum on Porcelain Paper Light
                        s.cfg.surface_theme = "porcelain".into();
                        s.cfg.energy_spectrum = "ember".into();
                        s.apply_theme(&w);
                        s.motion.snap_dark_mode(false);
                    }
                    4 => {
                        // 05: Dead-Center Molten Champagne Gold 10s Streak / PB Shockwave!
                        s.live_in_zone_streak_s = 12.4;
                        s.motion.set_gold_streak(true);
                        w.global::<OpticalState>().set_live_streak_gold(true);
                        w.global::<OpticalState>()
                            .set_live_streak_text(SharedString::from("⚡ 12s gold streak"));
                        s.motion.trigger_gold_milestone([w.get_orb_center_x(), w.get_orb_center_y()]);
                        for _ in 0..10 {
                            s.motion.step(1.0 / 60.0);
                        }
                    }
                    5 => {
                        // 06: 4-Point Diffraction Star Comet arcing across Studio into Voice Coach rail icon!
                        s.motion.trigger_star_comet(
                            [0.64, 0.24],
                            [w.get_coach_rail_x(), w.get_coach_rail_y()],
                            tokens::GOLD_DARK,
                        );
                        for _ in 0..16 {
                            s.motion.step(1.0 / 60.0);
                        }
                    }
                    6 => {
                        // 07: Crimson Audio Error Wash + Off-Center Hectic Red Orb!
                        s.engine_state = EngineState::Error;
                        s.motion.snap_error_alert(true);
                        s.motion.scene.time_secs = 2.42;
                        s.refresh_optical_scene_data(&w);
                        if let Some(sat) = s.motion.scene.satellites.get_mut(1) {
                            sat.warning = true;
                        }
                        w.global::<Theme>().set_error_blend(1.0);
                        s.dirty.set(DirtyFlags::STATUS);
                        s.sync_dirty(&w);
                    }
                    7 => {
                        // 08: Edge-to-Edge Acoustic Aquarium Focus Mode (F) Obsidian Dark
                        s.focus_mode = true;
                        w.global::<OpticalState>().set_focus_mode(true);
                        w.global::<Theme>().set_focus_mode(true);
                        s.motion.set_focus_mode(true);
                        for _ in 0..45 {
                            s.motion.step(1.0 / 60.0);
                        }
                    }
                    8 => {
                        // 09: Acoustic Aquarium Focus Mode (F) Porcelain Paper Light
                        s.set_surface_theme(&w, "porcelain");
                        s.motion.snap_dark_mode(false);
                        s.focus_mode = true;
                        w.global::<OpticalState>().set_focus_mode(true);
                        w.global::<Theme>().set_focus_mode(true);
                        s.motion.set_focus_mode(true);
                        for _ in 0..45 {
                            s.motion.step(1.0 / 60.0);
                        }
                    }
                    9 => {
                        // 10: Voice Coach 1:1 Native-Pixel Vocal Sky Observatory + 3 Trophy Cards
                        s.cfg.last_workspace = 3;
                        w.global::<ShellState>().set_active_workspace(3);
                        w.global::<OpticalState>().set_coach_record_active(true);
                        s.motion.scene.time_secs = 3.15;
                        s.motion.set_sky_view(true, w.get_sky_logical_w() / w.get_sky_logical_h().max(1.0));
                        s.dirty.set(DirtyFlags::ALL);
                        s.sync_dirty(&w);
                    }
                    10 => {
                        // 11: Voice Studio EQ + 32-Band Spectrum + 2D F1xF2 Vowel Cloud
                        s.cfg.last_workspace = 1;
                        w.global::<ShellState>().set_active_workspace(1);
                        s.dirty.set(DirtyFlags::ALL);
                        s.sync_dirty(&w);
                    }
                    11 => {
                        // 12: Persona Neural Sanctuary
                        s.cfg.last_workspace = 2;
                        w.global::<ShellState>().set_active_workspace(2);
                        s.dirty.set(DirtyFlags::ALL);
                        s.sync_dirty(&w);
                    }
                    12 => {
                        // 13: Test & Audition Lab
                        s.cfg.last_workspace = 4;
                        w.global::<ShellState>().set_active_workspace(4);
                        s.dirty.set(DirtyFlags::ALL);
                        s.sync_dirty(&w);
                    }
                    13 => {
                        // 14: System Visual Appearance Studio
                        s.cfg.last_workspace = 5;
                        w.global::<ShellState>().set_active_workspace(5);
                        w.global::<OpticalState>().set_sys_category("all".into());
                        s.dirty.set(DirtyFlags::ALL);
                        s.sync_dirty(&w);
                    }
                    14 => {
                        // 15: Ctrl+K Spotlight Command Palette over Live Stage
                        s.open_command_palette(&w);
                    }
                    15 => {
                        // 16: Orthogonal WCAG AAA High Contrast Obsidian Dark
                        s.set_high_contrast(&w, true);
                        s.motion.snap_dark_mode(true);
                    }
                    _ => {
                        // 17: Orthogonal WCAG AAA High Contrast Porcelain Light
                        s.cfg.surface_theme = "porcelain".into();
                        s.cfg.high_contrast = true;
                        s.apply_theme(&w);
                        s.motion.snap_dark_mode(false);
                    }
                }
                s.render_dirty_charts(&w, true);
                sync_gpu_bindings(&mut s, &w);
                frame_idx.store(1, Ordering::Release);
                w.window().request_redraw();
                return;
            }

            // Settle Slint layout + spring transitions + 1:1 chart re-renders (~28 frames)
            if cur_f < 28 {
                {
                    let mut s = ctrl_rc.borrow_mut();
                    let ox = w.get_orb_center_x();
                    let oy = w.get_orb_center_y();
                    s.motion.set_orb_center([ox, oy]);
                    if shot == 4 {
                        s.motion.scene.overlay.gold_burst_origin = [ox, oy];
                    }
                    if shot == 5 {
                        s.motion.scene.overlay.comet_from = [0.64, 0.24];
                        s.motion.scene.overlay.comet_to = [w.get_coach_rail_x(), w.get_coach_rail_y()];
                    }
                    if w.get_sky_visible() {
                        s.motion.set_sky_view(true, w.get_sky_logical_w() / w.get_sky_logical_h().max(1.0));
                    }
                    if cur_f == 6 || cur_f == 18 {
                        s.render_dirty_charts(&w, true);
                    }
                    sync_gpu_bindings(&mut s, &w);
                }
                frame_idx.store(cur_f + 1, Ordering::Release);
                w.window().request_redraw();
                return;
            }

            let names = [
                "01-stage-obsidian-fem.png",
                "02-stage-porcelain-light.png",
                "03-stage-masculine-obsidian.png",
                "04-stage-ember-light.png",
                "05-stage-gold-streak.png",
                "06-star-comet-arc.png",
                "07-error-crimson-alert.png",
                "08-focus-aquarium-dark.png",
                "09-focus-aquarium-light.png",
                "10-coach-vocal-sky.png",
                "11-studio-eq-vowel.png",
                "12-persona-sanctuary.png",
                "13-test-lab.png",
                "14-system-appearance.png",
                "15-command-palette.png",
                "16-high-contrast-dark.png",
                "17-high-contrast-light.png",
            ];
            let path = out_dir_rc.join(names[shot]);
            let wait_flag = Arc::clone(&waiting_capture);
            let st_arc = Arc::clone(&stage);
            let f_arc = Arc::clone(&frame_idx);
            wait_flag.store(true, Ordering::Release);
            gpu_rc.lock().unwrap().capture_next_frame = Some(Box::new(move |cw, ch, rgba| {
                save_rgba_png(cw, ch, &rgba, &path);
                println!("Captured dGPU PNG: {} ({cw}x{ch})", path.display());
                st_arc.fetch_add(1, Ordering::AcqRel);
                f_arc.store(0, Ordering::Release);
                wait_flag.store(false, Ordering::Release);
            }));
            w.window().request_redraw();
            return;
        }

        // ── STAGE 17: 60fps H.264 Showcase Video (1080 real dGPU frames = 18.0s) ──
        if cur_stage == VIDEO_STAGE {
            if skip_video {
                stage.store(COMPACT_STAGE, Ordering::Release);
                frame_idx.store(0, Ordering::Release);
                w.window().request_redraw();
                return;
            }
            if cur_f >= TOTAL_VIDEO_FRAMES {
                if let Some(mut child) = ffmpeg_child.lock().unwrap().take() {
                    drop(child.stdin.take());
                    let status = child.wait().expect("wait ffmpeg");
                    println!("=== N3K0 60fps Showcase Video Finished: {status} ===");
                }
                stage.store(COMPACT_STAGE, Ordering::Release);
                frame_idx.store(0, Ordering::Release);
                w.window().request_redraw();
                return;
            }

            {
                let mut s = ctrl_rc.borrow_mut();
                let t = cur_f as f32 / 60.0;

                if cur_f == 0 {
                    reset_base_demo_state(&mut s, &w);
                    // Start in calm Standby Obsidian before portal ignition!
                    s.engine_state = EngineState::Stopped;
                    s.connected_apps.clear();
                    s.motion.set_voice_telemetry(false, -85.0, 0.0, false);
                    s.pitch_graph.clear();
                    s.pitch_graph.live = false;
                    s.refresh_optical_scene_data(&w);
                    s.dirty.set(DirtyFlags::ALL);
                    s.sync_dirty(&w);
                    s.render_dirty_charts(&w, true);
                } else if cur_f == 45 {
                    // 0.75s: Portal ignition ripple & Live Voice Changer activates!
                    let oc = [w.get_orb_center_x(), w.get_orb_center_y()];
                    s.motion.trigger_portal(oc);
                    s.motion.trigger_warp([0.14, 0.25], oc, tokens::FEM_B_DARK);
                    s.engine_state = EngineState::Live;
                    s.connected_apps = vec!["Discord".into()];
                    s.seed_demo_data(&w);
                    s.dirty.set(DirtyFlags::ALL);
                    s.sync_dirty(&w);
                } else if cur_f == 145 {
                    // 2.42s: Smooth liquid morph Feminine Orchid -> Masculine Electric Cyan!
                    s.cfg.voice_mode = MODE_MASC;
                    s.cfg.formant = 0.81;
                    s.cfg.target_hz = 110.0;
                    s.last_tel.cur_st = -9.0;
                    s.last_tel.f0_hz = 206.0;
                    s.last_tel.f0_est_hz = 206.0;
                    s.apply_theme(&w);
                    s.motion.set_voice_mode(true);
                    s.dirty.set(DirtyFlags::ALL);
                    s.sync_dirty(&w);
                } else if cur_f == 225 {
                    // 3.75s: Smooth liquid morph back to Feminine Orchid!
                    s.cfg.voice_mode = MODE_FEM;
                    s.cfg.formant = 1.19;
                    s.cfg.target_hz = 185.0;
                    s.last_tel.cur_st = 8.0;
                    s.last_tel.f0_hz = 112.0;
                    s.last_tel.f0_est_hz = 112.0;
                    s.apply_theme(&w);
                    s.motion.set_voice_mode(false);
                    s.dirty.set(DirtyFlags::ALL);
                    s.sync_dirty(&w);
                } else if cur_f == 260 {
                    // 4.33s: A/B Bypass crystalline frost!
                    s.bypass = true;
                    w.global::<ShellState>().set_bypassed(true);
                    s.motion.set_bypass_frost(true);
                    s.dirty.set(DirtyFlags::STATUS);
                    s.sync_dirty(&w);
                } else if cur_f == 315 {
                    // 5.25s: Un-frost back to live transformation!
                    s.bypass = false;
                    w.global::<ShellState>().set_bypassed(false);
                    s.motion.set_bypass_frost(false);
                    s.dirty.set(DirtyFlags::STATUS);
                    s.sync_dirty(&w);
                } else if cur_f == 340 {
                    // 5.67s: Dead-center Molten Champagne Gold 10s Streak / PB Shockwave!
                    s.live_in_zone_streak_s = 12.0;
                    s.motion.set_gold_streak(true);
                    w.global::<OpticalState>().set_live_streak_gold(true);
                    w.global::<OpticalState>().set_live_streak_text("⚡ 12s gold streak".into());
                    s.motion.trigger_gold_milestone([w.get_orb_center_x(), w.get_orb_center_y()]);
                } else if cur_f == 410 {
                    // 6.83s: 4-Point Diffraction Star Comet flies from Vocal Core to Voice Coach!
                    s.motion.trigger_star_comet(
                        [w.get_orb_center_x(), w.get_orb_center_y()],
                        [w.get_coach_rail_x(), w.get_coach_rail_y()],
                        tokens::GOLD_DARK,
                    );
                } else if cur_f == 460 {
                    // 7.67s: Crimson Audio Error Alert + Hectically Darting Red Orb!
                    s.live_in_zone_streak_s = 0.0;
                    s.motion.set_gold_streak(false);
                    w.global::<OpticalState>().set_live_streak_gold(false);
                    w.global::<OpticalState>().set_live_streak_text("".into());
                    s.engine_state = EngineState::Error;
                    s.motion.set_error_alert(true);
                    s.refresh_optical_scene_data(&w);
                    if let Some(sat) = s.motion.scene.satellites.get_mut(1) {
                        sat.warning = true;
                    }
                    s.dirty.set(DirtyFlags::STATUS);
                    s.sync_dirty(&w);
                } else if cur_f == 545 {
                    // 9.08s: Recovered cleanly -> smooth return to healthy Live Studio!
                    s.engine_state = EngineState::Live;
                    s.motion.set_error_alert(false);
                    if let Some(sat) = s.motion.scene.satellites.get_mut(1) {
                        sat.warning = false;
                    }
                    s.dirty.set(DirtyFlags::STATUS);
                    s.sync_dirty(&w);
                } else if cur_f == 585 {
                    // 9.75s: Enter Edge-to-Edge Acoustic Aquarium Focus Mode (F) Dark!
                    s.focus_mode = true;
                    w.global::<OpticalState>().set_focus_mode(true);
                    w.global::<Theme>().set_focus_mode(true);
                    s.motion.set_focus_mode(true);
                } else if cur_f == 660 {
                    // 11.0s: Smooth crossfade Obsidian Dark -> Porcelain Paper Light inside Focus Mode!
                    s.set_surface_theme(&w, "porcelain");
                } else if cur_f == 730 {
                    // 12.17s: Exit Focus -> Switch to Voice Coach 1:1 Native-Pixel Vocal Sky Observatory (Dark)!
                    s.focus_mode = false;
                    w.global::<OpticalState>().set_focus_mode(false);
                    w.global::<Theme>().set_focus_mode(false);
                    s.motion.set_focus_mode(false);
                    s.set_surface_theme(&w, "obsidian");
                    s.cfg.last_workspace = 3;
                    w.global::<ShellState>().set_active_workspace(3);
                    w.global::<OpticalState>().set_coach_record_active(true);
                    s.seed_demo_data(&w);
                    s.dirty.set(DirtyFlags::ALL);
                    s.sync_dirty(&w);
                    s.render_dirty_charts(&w, true);
                } else if cur_f == 820 {
                    // 13.67s: Coach Personal Best Champagne Gold shockwave erupting from the 91% PB star!
                    s.motion.trigger_gold_milestone([0.87, 0.19]);
                } else if cur_f == 900 {
                    // 15.0s: Back to Stage + Ctrl+K Spotlight Command Palette opens!
                    s.cfg.last_workspace = 0;
                    w.global::<ShellState>().set_active_workspace(0);
                    s.open_command_palette(&w);
                } else if cur_f == 975 {
                    // 16.25s: Close Command Palette -> System Visual Appearance Studio!
                    w.global::<OpticalState>().set_command_palette_open(false);
                    s.cfg.last_workspace = 5;
                    w.global::<ShellState>().set_active_workspace(5);
                    w.global::<OpticalState>().set_sys_category("all".into());
                } else if cur_f == 1020 {
                    // 17.0s: Silky Obsidian Dark -> Porcelain Paper Light finale crossfade!
                    s.set_surface_theme(&w, "porcelain");
                }

                // Step live synthetic vocal telemetry & flowing 60-sample GPU pitch ribbon smoothly!
                if cur_f >= 45 && s.engine_state.is_live() {
                    if cur_f.is_multiple_of(2) {
                        s.step_demo_telemetry(&w);
                        if s.cfg.last_workspace == 3 {
                            let a = (t * 2.4) as f64;
                            s.coach_vowel_space.add(575.0 + 65.0 * a.sin(), 2002.0 + 210.0 * a.cos());
                            s.dirty.set(DirtyFlags::CHART_COACH_VOWEL);
                            s.render_dirty_charts(&w, false);
                        }
                    }
                    let masc_now = s.cfg.voice_mode == MODE_MASC;
                    let base_out = if masc_now { 116.0_f32 } else { 196.0_f32 };
                    let base_in = if masc_now { 206.0_f32 } else { 116.0_f32 };
                    let f_out = base_out + (t * 3.4).sin() * 14.0 + (t * 7.1).cos() * 5.0;
                    let rms = -18.5 + (t * 6.5).sin() * 4.5 + (t * 11.2).cos() * 2.0;
                    s.motion.set_voice_telemetry(true, rms, f_out, true);
                    if cur_f.is_multiple_of(3) {
                        s.refresh_optical_scene_data(&w);
                    }
                    // Override GPU Pitch Ribbon with silky 60fps scrolling vocal melody + subtle raw trace
                    let lo = 70.0_f32.ln();
                    let hi = 360.0_f32.ln();
                    let to_n = |hz: f32| ((hz.clamp(70.0, 360.0).ln() - lo) / (hi - lo)).clamp(0.05, 0.96);
                    let mut out_s = vec![0.0_f32; 60];
                    let mut in_s = vec![0.0_f32; 60];
                    for i in 0..60 {
                        let tau = t - (59 - i) as f32 * 0.065;
                        let hz_o = base_out + (tau * 3.4).sin() * 16.0 + (tau * 7.1).cos() * 6.5;
                        let hz_i = base_in + (tau * 3.4).sin() * 11.0 + (tau * 6.3).cos() * 4.5;
                        out_s[i] = to_n(hz_o);
                        in_s[i] = to_n(hz_i);
                    }
                    s.motion.scene.pitch_out_samples = out_s;
                    s.motion.scene.pitch_in_samples = in_s;
                }

                // Gentle cursor parallax sway + live DPI-exact coordinates every single frame
                s.motion.set_cursor(
                    0.5 + (t * 0.72).sin() * 0.24,
                    0.5 + (t * 0.52).cos() * 0.18,
                );
                if s.cfg.last_workspace != 3 {
                    s.motion.set_orb_center([w.get_orb_center_x(), w.get_orb_center_y()]);
                }
                if w.get_sky_visible() {
                    s.motion.set_sky_view(true, w.get_sky_logical_w() / w.get_sky_logical_h().max(1.0));
                }
                s.motion.step(1.0 / 60.0);
                let th = w.global::<Theme>();
                th.set_mode_blend(s.motion.scene.mode_blend);
                th.set_error_blend(s.motion.scene.error_blend);
                sync_gpu_bindings(&mut s, &w);
            }

            let ff_arc = Arc::clone(&ffmpeg_child);
            let out_mp4 = out_dir_rc.join("n3k0-v5-dgpu-showcase.mp4");
            let wait_flag = Arc::clone(&waiting_capture);
            let f_arc = Arc::clone(&frame_idx);
            wait_flag.store(true, Ordering::Release);
            gpu_rc.lock().unwrap().capture_next_frame = Some(Box::new(move |cw, ch, rgba| {
                let mut ch_opt = ff_arc.lock().unwrap();
                if ch_opt.is_none() {
                    *ch_opt = Some(spawn_ffmpeg_writer(cw, ch, &out_mp4));
                }
                if let Some(child) = ch_opt.as_mut() {
                    if let Some(stdin) = child.stdin.as_mut() {
                        if let Err(e) = stdin.write_all(&rgba) {
                            eprintln!("ffmpeg stdin write failed: {e}");
                            f_arc.store(TOTAL_VIDEO_FRAMES, Ordering::Release);
                            wait_flag.store(false, Ordering::Release);
                            return;
                        }
                    }
                }
                drop(ch_opt);
                f_arc.fetch_add(1, Ordering::AcqRel);
                wait_flag.store(false, Ordering::Release);
            }));
            w.window().request_redraw();
            return;
        }

        // ── STAGE 18: Compact Mode 450x720 Live dGPU Screenshot ──
        if cur_stage == COMPACT_STAGE {
            if cur_f == 0 {
                let mut s = ctrl_rc.borrow_mut();
                reset_base_demo_state(&mut s, &w);
                s.cfg.compact_mode = true;
                w.global::<ShellState>().set_compact_mode(true);
                w.window().set_size(LogicalSize::new(450.0, 720.0));
                s.render_dirty_charts(&w, true);
                sync_gpu_bindings(&mut s, &w);
                frame_idx.store(1, Ordering::Release);
                w.window().request_redraw();
                return;
            }
            if cur_f < 22 {
                {
                    let mut s = ctrl_rc.borrow_mut();
                    s.motion.set_orb_center([w.get_orb_center_x(), w.get_orb_center_y()]);
                    if cur_f == 8 {
                        s.render_dirty_charts(&w, true);
                    }
                    sync_gpu_bindings(&mut s, &w);
                }
                frame_idx.store(cur_f + 1, Ordering::Release);
                w.window().request_redraw();
                return;
            }
            let path = out_dir_rc.join("18-compact-stage.png");
            let wait_flag = Arc::clone(&waiting_capture);
            let st_arc = Arc::clone(&stage);
            wait_flag.store(true, Ordering::Release);
            gpu_rc.lock().unwrap().capture_next_frame = Some(Box::new(move |cw, ch, rgba| {
                save_rgba_png(cw, ch, &rgba, &path);
                println!("Captured dGPU PNG: {} ({cw}x{ch})", path.display());
                st_arc.fetch_add(1, Ordering::AcqRel);
                wait_flag.store(false, Ordering::Release);
            }));
            w.window().request_redraw();
            return;
        }

        let _ = slint::quit_event_loop();
    });

    let _keep_timer = timer;
    win.run().expect("MainWindow::run");
}
