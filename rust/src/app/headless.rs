//! Headless Offscreen Software Screenshot Renderer (zero X11/Wayland required!).
//! Renders at exact Slint container sizes for razor-sharp CI & documentation screenshots.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::rc::Rc;
use std::sync::{mpsc, Arc};

use slint::{ComponentHandle, PhysicalSize};

use crate::audio_sys::{EchoCancel, VirtualMic};
use crate::config::{AppConfig, AppPaths};
use crate::integrations::build_diagnostics_report;

use super::core::ActiveModal;
use super::state::{CliArgs, StudioController};
use super::{MainWindow, ModalState};

struct HeadlessPlatform {
    window: Rc<slint::platform::software_renderer::MinimalSoftwareWindow>,
}

impl slint::platform::Platform for HeadlessPlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

fn save_rgb_png(path: &Path, w: u32, h: u32, pixels: &[slint::Rgb8Pixel]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    let file = fs::File::create(path).map_err(|e| format!("create png: {e}"))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(file), w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut writer = enc.write_header().map_err(|e| format!("png header: {e}"))?;
    let mut bytes = Vec::with_capacity((w * h * 3) as usize);
    for px in pixels {
        bytes.push(px.r);
        bytes.push(px.g);
        bytes.push(px.b);
    }
    writer
        .write_image_data(&bytes)
        .map_err(|e| format!("png data: {e}"))?;
    Ok(())
}

pub fn render_headless_screenshot(cli: &CliArgs) -> Result<(), String> {
    use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};

    let (w, h) = cli.size.unwrap_or(if cli.compact { (450, 720) } else { (1180, 744) });
    let sw_win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(HeadlessPlatform {
        window: sw_win.clone(),
    }))
    .map_err(|e| format!("set headless platform: {e}"))?;

    let paths = AppPaths::resolve();
    let cfg = AppConfig::default();
    let mut demo_cli = cli.clone();
    demo_cli.demo = true;
    let (ui_tx, _ui_rx) = mpsc::channel();
    let ctrl = Rc::new(RefCell::new(StudioController::new(
        paths,
        cfg,
        &demo_cli,
        None,
        ui_tx,
        None,
        Arc::new(VirtualMic::new()),
        Arc::new(EchoCancel::new()),
    )));
    let win = MainWindow::new().map_err(|e| format!("create MainWindow: {e}"))?;
    sw_win.set_size(PhysicalSize::new(w, h));
    win.window().set_size(PhysicalSize::new(w, h));

    {
        let mut s = ctrl.borrow_mut();
        s.sync_initial_static_labels(&win);
        s.apply_theme(&win);
        s.refresh_devices_sync(&win, false);
        s.seed_demo_data(&win);
        if let Some(ref m) = cli.modal {
            match m.as_str() {
                "wizard" => s.open_setup_wizard(&win),
                "calib" => {
                    s.open_calibration(&win);
                    s.calib.phase = 1;
                    let ms = win.global::<ModalState>();
                    ms.set_cal_show_quiet(false);
                    ms.set_cal_phase_title(
                        "Phase 2 of 2 — Read the sentence aloud at your natural volume".into(),
                    );
                    ms.set_cal_pitch_prog(0.76);
                    ms.set_cal_pitch_pct("76%".into());
                    ms.set_cal_vbins(3);
                }
                "diag" => {
                    let rep = build_diagnostics_report(
                        &s.paths,
                        &s.cfg,
                        s.engine_state.as_str(),
                        &s.last_tel,
                        &s.connected_apps,
                        &s.warnings_log,
                    );
                    s.set_diag_report(&win, rep);
                    s.set_active_modal(&win, ActiveModal::Diag);
                }
                other => s.set_active_modal(&win, ActiveModal::from_str_id(other)),
            }
        }
        s.render_dirty_charts(&win, true);
        s.step_motion_and_gpu(&win, true);
    }

    slint::platform::update_timers_and_animations();
    let mut buf = vec![slint::Rgb8Pixel::new(0, 0, 0); (w * h) as usize];
    sw_win.draw_if_needed(|renderer| {
        renderer.render(&mut buf, w as usize);
    });
    // Pass 2: now that Slint layout resolved exact widget dimensions, re-render all charts 1:1!
    {
        let mut s = ctrl.borrow_mut();
        s.render_dirty_charts(&win, true);
        s.step_motion_and_gpu(&win, true);
    }
    sw_win.request_redraw();
    sw_win.draw_if_needed(|renderer| {
        renderer.render(&mut buf, w as usize);
    });

    let out_path = cli
        .screenshot
        .as_deref()
        .unwrap_or_else(|| Path::new("screenshot.png"));
    save_rgb_png(out_path, w, h, &buf)
}
