//! Regression test verifying zero chart-container layout oscillation across repeated
//! HiDPI renders (1.0x, 1.5x, 2.0x DPR) on Stage, Studio, Coach, and Test Lab, plus
//! verifying Coach & Studio preserve their 13:9 side-by-side ratio without crushing.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::{mpsc, Arc};

use n3k0_studio::app::state::{CliArgs, StudioController};
use n3k0_studio::app::MainWindow;
use n3k0_studio::audio_sys::{EchoCancel, VirtualMic};
use n3k0_studio::config::{AppConfig, AppPaths};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::WindowEvent;
use slint::{ComponentHandle, PhysicalSize};

struct TestPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl slint::platform::Platform for TestPlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

#[test]
fn chart_containers_do_not_jump_across_hidpi_renders() {
    let sw_win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(TestPlatform {
        window: sw_win.clone(),
    }))
    .expect("set test platform");

    let test_dir = std::env::temp_dir().join(format!(
        "n3k0-layout-stability-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&test_dir);
    let paths = AppPaths::with_override_dir(&test_dir);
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
    let win = MainWindow::new().expect("create MainWindow");

    {
        let mut s = ctrl.borrow_mut();
        s.apply_theme(&win);
        s.refresh_devices_sync(&win, false);
        s.seed_demo_data(&win);
    }

    let mut failures = Vec::new();
    for &dpr in &[1.0f32, 1.5, 2.0] {
        let pw = (1180.0 * dpr).round() as u32;
        let ph = (744.0 * dpr).round() as u32;
        sw_win.dispatch_event(WindowEvent::ScaleFactorChanged { scale_factor: dpr });
        sw_win.set_size(PhysicalSize::new(pw, ph));
        let mut buf = vec![slint::Rgb8Pixel::new(0, 0, 0); (pw * ph) as usize];

        for &(ws, name) in &[(0i32, "Stage"), (1, "Studio"), (3, "Coach"), (4, "Lab")] {
            {
                let mut s = ctrl.borrow_mut();
                s.switch_workspace(&win, ws);
            }
            let mut history: Vec<(f32, f32, f32, f32, f32, f32)> = Vec::new();
            for tick in 0..5 {
                {
                    let mut s = ctrl.borrow_mut();
                    s.render_dirty_charts(&win, true);
                }
                slint::platform::update_timers_and_animations();
                sw_win.request_redraw();
                sw_win.draw_if_needed(|renderer| {
                    renderer.render(&mut buf, pw as usize);
                });
                let dims = match ws {
                    0 => (
                        win.get_stage_pitch_w(),
                        win.get_stage_pitch_h(),
                        win.get_stage_res_w(),
                        win.get_stage_res_h(),
                        win.get_stage_chain_w(),
                        win.get_stage_chain_h(),
                    ),
                    1 => (
                        win.get_studio_eq_w(),
                        win.get_studio_eq_h(),
                        win.get_studio_vowel_w(),
                        win.get_studio_vowel_h(),
                        win.get_studio_weight_w(),
                        win.get_studio_weight_h(),
                    ),
                    3 => (
                        win.get_coach_pitch_w(),
                        win.get_coach_pitch_h(),
                        win.get_coach_vowel_w(),
                        win.get_coach_vowel_h(),
                        win.get_coach_weight_w(),
                        win.get_coach_weight_h(),
                    ),
                    _ => (
                        win.get_lab_wave_w(),
                        win.get_lab_wave_h(),
                        0.0,
                        0.0,
                        0.0,
                        0.0,
                    ),
                };
                if tick >= 1 {
                    history.push(dims);
                }
            }
            // After initial layout settle (tick 1), ticks 2..4 must be 100% stable (<= 0.5px drift)!
            let base = history[0];
            for (i, &cur) in history.iter().enumerate().skip(1) {
                let max_diff = (cur.0 - base.0)
                    .abs()
                    .max((cur.1 - base.1).abs())
                    .max((cur.2 - base.2).abs())
                    .max((cur.3 - base.3).abs())
                    .max((cur.4 - base.4).abs())
                    .max((cur.5 - base.5).abs());
                if max_diff > 0.5 {
                    failures.push(format!(
                        "dpr={dpr} {name} tick {}: jumped by {max_diff:.1}px! base={base:?} cur={cur:?}",
                        i + 1
                    ));
                    break;
                }
            }
            // Studio & Coach left/right cards must maintain ~13:9 ratio (left clearly wider than right)
            if (ws == 1 || ws == 3) && base.0 <= base.2 + 80.0 {
                failures.push(format!(
                    "dpr={dpr} {name} crushed left/right ratio: left_w={:.1} right_w={:.1}",
                    base.0, base.2
                ));
            }
        }

        // Verify Persona Workspace (ws=2) stays unclipped and stable across all 3 neural tabs at minimum 1120x680!
        let min_pw = (1120.0 * dpr).round() as u32;
        let min_ph = (680.0 * dpr).round() as u32;
        sw_win.set_size(PhysicalSize::new(min_pw, min_ph));
        let mut min_buf = vec![slint::Rgb8Pixel::new(0, 0, 0); (min_pw * min_ph) as usize];
        {
            let mut s = ctrl.borrow_mut();
            s.switch_workspace(&win, 2);
        }
        for tab in 0..=2 {
            {
                let mut s = ctrl.borrow_mut();
                s.cfg.persona_engine = tab;
                win.global::<n3k0_studio::app::PersonaState>().set_persona_engine(tab);
                s.refresh_rvc_models(&win);
            }
            let mut tab_hist: Vec<(f32, f32)> = Vec::new();
            for tick in 0..4 {
                slint::platform::update_timers_and_animations();
                sw_win.request_redraw();
                sw_win.draw_if_needed(|renderer| {
                    renderer.render(&mut min_buf, min_pw as usize);
                });
                if tick >= 1 {
                    tab_hist.push((win.get_persona_left_w(), win.get_persona_right_w()));
                }
            }
            let b = tab_hist[0];
            if b.0 < 360.0 || b.1 < 360.0 {
                failures.push(format!(
                    "dpr={dpr} Persona tab={tab} collapsed at 1120x680: left_w={:.1} right_w={:.1}",
                    b.0, b.1
                ));
            }
            for (i, &cur) in tab_hist.iter().enumerate().skip(1) {
                let diff = (cur.0 - b.0).abs().max((cur.1 - b.1).abs());
                if diff > 0.5 {
                    failures.push(format!(
                        "dpr={dpr} Persona tab={tab} tick {} jumped by {diff:.1}px: base={b:?} cur={cur:?}",
                        i + 1
                    ));
                    break;
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "Chart containers jumped or crushed across renders:\n{}",
        failures.join("\n")
    );
}
