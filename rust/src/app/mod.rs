//! N3K0 Voice Changer v4.1 — Modular Native Rust + Slint Studio Controller.
//! Zero global `UI_CTRL`: all async background threads deliver typed `UiEvent`s over an `mpsc` channel.

slint::include_modules!();

mod callbacks;
pub mod core;
mod demo;
mod engine_coord;
mod engine_worker;
mod headless;
mod integration_hub;
mod modals;
pub mod optical;
mod persona;
pub mod state;
mod test_lab;
mod ui_sync;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use slint::winit_030::{winit, EventResult, WinitWindowAccessor};
use slint::{ComponentHandle, LogicalSize, PhysicalPosition};

use crate::audio_sys::{
    any_default_capture_is_virtual, is_own_virtual_mic, list_devices_for,
    restore_default_capture_target, DeviceFlow, EchoCancel, VirtualMic,
};
use crate::config::{
    load_config, save_config, AppConfig, AppPaths, IS_WIN, MAX_WINDOW_HEIGHT,
    MAX_WINDOW_WIDTH, MIN_FULL_WIDTH, MIN_WINDOW_HEIGHT,
};
use crate::integrations::{send_ipc_command, InstanceLock};

pub use callbacks::wire_callbacks;
pub use headless::render_headless_screenshot;
pub use state::{parse_cli_args, CliArgs};

#[cfg(unix)]
use integration_hub::SIG_STOP_REQUESTED;
use engine_worker::EngineLifecycleWorker;
use state::{DirtyFlags, FocusOp, StudioController, UiEvent, WindowOps};

thread_local! {
    /// UI-thread-only coalesced event-drain hook (installed for the lifetime of `run_app` and cleared on exit).
    static UI_DRAIN_HOOK: RefCell<Option<Box<dyn Fn()>>> = RefCell::new(None);
}

#[cfg(unix)]
static SIG_WAKE_WR: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);

#[cfg(unix)]
extern "C" fn handle_unix_signal(_sig: libc::c_int) {
    SIG_STOP_REQUESTED.store(true, Ordering::SeqCst);
    let fd = SIG_WAKE_WR.load(Ordering::Relaxed);
    if fd >= 0 {
        let b: u8 = 1;
        unsafe {
            let _ = libc::write(fd, &b as *const u8 as *const libc::c_void, 1);
        }
    }
}

#[cfg(unix)]
fn install_unix_signal_handlers() {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handle_unix_signal as *const () as usize;
        libc::sigemptyset(&mut sa.sa_mask);
        sa.sa_flags = libc::SA_RESTART;
        let _ = libc::sigaction(libc::SIGINT, &sa, std::ptr::null_mut());
        let _ = libc::sigaction(libc::SIGTERM, &sa, std::ptr::null_mut());
    }
}

#[cfg(unix)]
struct SigPipeGuard {
    swr: libc::c_int,
    th: Option<std::thread::JoinHandle<()>>,
}

#[cfg(unix)]
impl Drop for SigPipeGuard {
    fn drop(&mut self) {
        SIG_WAKE_WR.store(-1, Ordering::SeqCst);
        if self.swr >= 0 {
            unsafe {
                libc::close(self.swr);
            }
            self.swr = -1;
        }
        if let Some(t) = self.th.take() {
            let _ = t.join();
        }
    }
}

#[cfg(not(unix))]
fn install_unix_signal_handlers() {}

/// Clamps a saved window/HUD position against available monitors so it can never open off-screen!
/// `win_w_log` and `win_h_log` are logical dimensions and are converted to physical pixels.
pub(crate) fn clamp_pos_to_monitors(
    win: &MainWindow,
    pos: (i32, i32),
    win_w_log: i32,
    win_h_log: i32,
) -> (i32, i32) {
    let sf = win.window().scale_factor().max(1.0);
    let win_w = ((win_w_log as f32) * sf).round() as i32;
    let win_h = ((win_h_log as f32) * sf).round() as i32;
    let mut bounds: Vec<(i32, i32, i32, i32)> = Vec::new();
    win.window().with_winit_window(|w| {
        for m in w.available_monitors() {
            let p = m.position();
            let s = m.size();
            bounds.push((p.x, p.y, p.x + s.width as i32, p.y + s.height as i32));
        }
        if bounds.is_empty() {
            if let Some(m) = w.current_monitor() {
                let p = m.position();
                let s = m.size();
                bounds.push((p.x, p.y, p.x + s.width as i32, p.y + s.height as i32));
            }
        }
    });
    if bounds.is_empty() {
        return (pos.0.clamp(0, 3200), pos.1.clamp(0, 1800));
    }
    // Keep position only if both window center AND top titlebar lie within a visible monitor
    let cx = pos.0 + win_w / 2;
    let cy = pos.1 + win_h / 2;
    let title_pad = (40.0 * sf).round() as i32;
    if bounds.iter().any(|&(x0, y0, x1, y1)| {
        cx >= x0 && cx <= x1 && cy >= y0 && cy <= y1 && pos.1 >= y0 && pos.1 <= y1 - title_pad
    }) {
        return pos;
    }
    let (x0, y0, x1, y1) = bounds[0];
    let margin = (16.0 * sf).round() as i32;
    (
        pos.0.clamp(x0 + margin, (x1 - win_w.min(x1 - x0)).max(x0 + margin)),
        pos.1.clamp(y0 + margin, (y1 - win_h.min(y1 - y0)).max(y0 + margin)),
    )
}

/// Executes OS-level window & focus ops OUTSIDE `RefCell<StudioController>` borrows.
pub(crate) fn flush_window_ops(
    ops: WindowOps,
    win: &MainWindow,
    ctrl: &Rc<RefCell<StudioController>>,
) {
    for hud in ops.hide_huds {
        let _ = hud.hide();
    }
    if let Some((hx, hy)) = ops.reposition_hud {
        let hud_opt = ctrl.borrow().hud_win.as_ref().map(|h| h.as_weak());
        if let Some(hw) = hud_opt {
            if let Some(hud) = hw.upgrade() {
                hud.window().set_position(PhysicalPosition::new(hx, hy));
            }
        }
    }
    if let Some((w, h)) = ops.resize_logical {
        if w <= 500.0 {
            win.window().with_winit_window(|ww| {
                if ww.is_maximized() {
                    ww.set_maximized(false);
                }
            });
        }
        win.window().set_size(LogicalSize::new(w, h));
    }
    if let Some(decorated) = ops.set_decorations {
        win.window().with_winit_window(|ww| ww.set_decorations(decorated));
    }
    if let Some(fop) = ops.focus {
        match fop {
            FocusOp::FocusShortcuts => win.invoke_focus_shortcuts(),
            FocusOp::CancelEditsAndRefocus => win.invoke_cancel_edits_and_refocus(),
            FocusOp::CommitAndRefocus => win.invoke_commit_and_refocus(),
        }
    }
    if ops.hide_main {
        let _ = win.hide();
    }
    if ops.show_main {
        let _ = win.show();
        win.window().with_winit_window(|w| {
            w.set_minimized(false);
            w.focus_window();
        });
    }
    if ops.create_hud {
        let should_create = {
            let s = ctrl.borrow();
            !s.quitting && s.cfg.hud_visible && s.hud_win.is_none()
        };
        if should_create {
            if let Ok(hud) = MiniHudWindow::new() {
                let (saved_pos, pal_snap, cfg_snap, mode_b, err_b) = {
                    let s = ctrl.borrow();
                    (
                        s.hud_pos,
                        s.pal.clone(),
                        s.cfg.clone(),
                        s.motion.scene.mode_blend,
                        s.motion.scene.error_blend,
                    )
                };
                ui_sync::apply_theme_to_global(hud.global::<Theme>(), &pal_snap, cfg_snap.reduced_motion);
                optical::sync_optical_theme_to_global(hud.global::<Theme>(), &cfg_snap, mode_b, err_b);
                let clamped = clamp_pos_to_monitors(win, saved_pos, 472, 78);
                ctrl.borrow_mut().hud_pos = clamped;
                hud.window()
                    .set_position(PhysicalPosition::new(clamped.0, clamped.1));

                // Sync HUD button/config/tray if user closes Mini-HUD via OS window close (Alt+F4 / taskbar)
                {
                    let c_cl = ctrl.clone();
                    let mw_cl = win.as_weak();
                    hud.window().on_close_requested(move || {
                        if let Ok(mut s) = c_cl.try_borrow_mut() {
                            s.hud_win = None;
                            s.cfg.hud_visible = false;
                            if let Some(w) = mw_cl.upgrade() {
                                w.global::<ShellState>().set_hud_visible(false);
                            }
                            s.sync_tray();
                            s.mark_dirty();
                        }
                        slint::CloseRequestResponse::HideWindow
                    });
                }

                // Save HUD position whenever compositor moves it
                let c_mv = ctrl.clone();
                hud.window().on_winit_window_event(move |_w, ev| {
                    if let winit::event::WindowEvent::Moved(p) = ev {
                        if let Ok(mut s) = c_mv.try_borrow_mut() {
                            s.hud_pos = (p.x, p.y);
                            s.cfg.hud_pos = vec![p.x, p.y];
                            s.mark_dirty();
                        }
                    }
                    EventResult::Propagate
                });

                {
                    let c = ctrl.clone();
                    let mw = win.as_weak();
                    hud.on_toggle_mute(move || {
                        if let Some(w) = mw.upgrade() {
                            callbacks::run_ctrl(&w, &c, callbacks::EditPolicy::Keep, |s| {
                                let next = !s.muted;
                                s.set_mute(&w, next);
                            });
                        }
                    });
                }
                {
                    let c = ctrl.clone();
                    let mw = win.as_weak();
                    hud.on_toggle_bypass(move || {
                        if let Some(w) = mw.upgrade() {
                            callbacks::run_ctrl(&w, &c, callbacks::EditPolicy::Keep, |s| {
                                let next = !s.bypass;
                                s.set_bypass(&w, next, true);
                            });
                        }
                    });
                }
                {
                    let c = ctrl.clone();
                    let mw = win.as_weak();
                    hud.on_toggle_monitor(move || {
                        if let Some(w) = mw.upgrade() {
                            callbacks::run_ctrl(&w, &c, callbacks::EditPolicy::Keep, |s| {
                                let next = !s.cfg.mon_enable;
                                s.set_monitor(&w, next);
                            });
                        }
                    });
                }
                {
                    let c = ctrl.clone();
                    let mw = win.as_weak();
                    hud.on_preset_clicked(move |p| {
                        if let Some(w) = mw.upgrade() {
                            callbacks::run_ctrl(&w, &c, callbacks::EditPolicy::CancelAlways, |s| {
                                s.apply_preset(&w, p.as_str());
                            });
                        }
                    });
                }
                {
                    let c = ctrl.clone();
                    let mw = win.as_weak();
                    hud.on_show_main(move || {
                        if let Some(w) = mw.upgrade() {
                            callbacks::run_ctrl(&w, &c, callbacks::EditPolicy::Keep, |s| {
                                s.window_visible = true;
                                s.window_minimized = false;
                                s.window_occluded = false;
                                s.dirty.set(
                                    DirtyFlags::ALL_CHARTS | DirtyFlags::OPTICAL_FORCE_REDRAW,
                                );
                                s.pending_win.queue_show_main();
                                s.wake_ui();
                            });
                        }
                    });
                }
                {
                    let c = ctrl.clone();
                    let mw = win.as_weak();
                    hud.on_close_hud(move || {
                        if let Some(w) = mw.upgrade() {
                            callbacks::run_ctrl(&w, &c, callbacks::EditPolicy::Keep, |s| {
                                s.toggle_hud(&w);
                            });
                        }
                    });
                }
                {
                    // Native Wayland / X11 / Windows drag via winit::Window::drag_window()!
                    let hw = hud.as_weak();
                    hud.on_start_drag(move || {
                        if let Some(h) = hw.upgrade() {
                            h.window().with_winit_window(|w| {
                                let _ = w.drag_window();
                            });
                        }
                    });
                }

                let _ = hud.show();
                let mut s = ctrl.borrow_mut();
                if s.quitting || !s.cfg.hud_visible {
                    drop(s);
                    let _ = hud.hide();
                } else {
                    s.hud_win = Some(hud);
                    s.apply_hud_clickthrough();
                    if s.hud_clickthrough_dirty {
                        s.wake_ui();
                    }
                    s.sync_hud();
                    s.sync_tray();
                }
            }
        }
    }
    if ops.quit_loop {
        let _ = slint::quit_event_loop();
    }
}

pub fn run_app(cli: CliArgs) -> Result<(), String> {
    if cli.show_version {
        println!("n3k0-voice-changer {}", crate::config::VERSION);
        return Ok(());
    }
    if cli.show_help {
        println!(
            "N3K0 Voice Changer {}\n\
             Usage: n3k0-voice-changer [OPTIONS]\n\n\
             Options:\n  \
               -h, --help                 Show this help and exit\n  \
               -V, --version              Show version and exit\n  \
               --ctl <CMD...>             Send IPC control command to running instance\n  \
               --demo                     Launch with synthetic demo telemetry (no audio I/O)\n  \
               --screenshot <PATH>        Render headless PNG screenshot and exit\n  \
               --tab, --workspace <0..5>  Select initial workspace (0=Stage..5=System)\n  \
               --mode <fem|masc>          Select initial voice mode\n  \
               --theme <obsidian|porcelain|light|oled|hc_dark|hc_light>\n  \
               --compact                  Start in Compact Stage layout\n  \
               --modal <NAME>             Open modal (calib|wizard|share|accent|diag|cmd)\n  \
               --size <WxH>               Initial logical window size (e.g. 1280x800)\n  \
               --delay <MS>               Headless render settle time in milliseconds",
            crate::config::VERSION
        );
        return Ok(());
    }
    // Direct CLI forwarding (`--ctl status`, etc.)
    if let Some(ref cmd) = cli.ctl_cmd {
        cmd.parse::<n3k0_ipc::ControlCommand>()?;
        match n3k0_ipc::run_ctl_command(cmd, 1200) {
            Ok(resp) => {
                println!("{resp}");
                return Ok(());
            }
            Err(err) => {
                if let Some((json_line, reason)) = err.split_once('\n') {
                    println!("{json_line}");
                    return Err(reason.to_string());
                }
                return Err(err);
            }
        }
    }

    // Headless zero-display offscreen screenshot mode
    if cli.screenshot.is_some() {
        return render_headless_screenshot(&cli);
    }

    install_unix_signal_handlers();

    let paths = AppPaths::resolve();

    let instance_lock = if cli.demo {
        None
    } else {
        match InstanceLock::try_acquire(&paths) {
            Ok(Some(lock)) => Some(lock),
            Ok(None) => {
                let _ = send_ipc_command("focus", 800);
                return Ok(());
            }
            Err(_) => None,
        }
    };

    let cfg = if cli.demo {
        AppConfig::default()
    } else {
        let mut loaded = load_config(&paths);
        // On Linux, N3K0 owns its PipeWire virtual mic so always recover if stuck.
        // On Windows, VB-Cable is a shared system driver — only recover if N3K0 had
        // `set_default_mic` enabled or saved a `prev_default_source` before crashing.
        let win_should_recover = !IS_WIN
            || loaded.set_default_mic
            || !loaded.prev_default_source.is_empty();
        if win_should_recover && any_default_capture_is_virtual() {
            let saved = (!loaded.prev_default_source.is_empty()
                && !is_own_virtual_mic(&loaded.prev_default_source))
            .then_some(loaded.prev_default_source.as_str());
            let ok = saved.is_some_and(|s| restore_default_capture_target(s).is_ok());
            if !ok {
                if let Some(fb) = list_devices_for(DeviceFlow::Capture, true)
                    .into_iter()
                    .find(|d| {
                        saved != Some(d.name.as_str())
                            && !is_own_virtual_mic(&d.name)
                            && !d.name.ends_with(".monitor")
                    })
                    .map(|d| d.name)
                {
                    let _ = restore_default_capture_target(&fb);
                }
            }
            if IS_WIN && !loaded.prev_default_source.is_empty() {
                loaded.prev_default_source.clear();
                let _ = save_config(&paths, &loaded);
            }
        }
        loaded
    };

    let (ui_tx, ui_rx) = mpsc::channel::<UiEvent>();
    let drain_pending = Arc::new(AtomicBool::new(false));
    let dp_wake = drain_pending.clone();
    let ui_wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
        if dp_wake
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
        {
            let dp_run = dp_wake.clone();
            if slint::invoke_from_event_loop(move || {
                dp_run.store(false, Ordering::Release);
                UI_DRAIN_HOOK.with(|hook| {
                    if let Some(ref f) = *hook.borrow() {
                        f();
                    }
                });
            })
            .is_err()
            {
                dp_wake.store(false, Ordering::Release);
            }
        }
    });
    // Zero-wakeup Unix SIGINT/SIGTERM pipe watcher so idle 0 Hz timer still quits instantly on signal!
    #[cfg(unix)]
    let _sig_pipe_guard = {
        let mut fds = [-1i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } == 0 {
            unsafe {
                for fd in fds {
                    let fl = libc::fcntl(fd, libc::F_GETFL);
                    if fl >= 0 {
                        let _ = libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
                    }
                    let cl = libc::fcntl(fd, libc::F_GETFD);
                    if cl >= 0 {
                        let _ = libc::fcntl(fd, libc::F_SETFD, cl | libc::FD_CLOEXEC);
                    }
                }
            }
            let (srd, swr) = (fds[0], fds[1]);
            SIG_WAKE_WR.store(swr, Ordering::SeqCst);
            let wake_sig = ui_wake.clone();
            match std::thread::Builder::new()
                .name("n3k0-sig".into())
                .spawn(move || {
                    let mut pfd = libc::pollfd {
                        fd: srd,
                        events: libc::POLLIN,
                        revents: 0,
                    };
                    loop {
                        let pr = unsafe { libc::poll(&mut pfd, 1, -1) };
                        if pr < 0 {
                            if std::io::Error::last_os_error().kind()
                                == std::io::ErrorKind::Interrupted
                            {
                                continue;
                            }
                            break;
                        }
                        if (pfd.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) != 0 {
                            let mut b = [0u8; 8];
                            let n = unsafe {
                                libc::read(srd, b.as_mut_ptr().cast(), b.len())
                            };
                            if SIG_STOP_REQUESTED.load(Ordering::SeqCst) {
                                wake_sig();
                            }
                            if n <= 0 || (pfd.revents & libc::POLLHUP) != 0 {
                                break;
                            }
                        }
                    }
                    unsafe {
                        libc::close(srd);
                    }
                }) {
                Ok(th) => Some(SigPipeGuard { swr, th: Some(th) }),
                Err(_) => {
                    SIG_WAKE_WR.store(-1, Ordering::SeqCst);
                    unsafe {
                        libc::close(srd);
                        libc::close(swr);
                    }
                    None
                }
            }
        } else {
            None
        }
    };
    let vmic = Arc::new(VirtualMic::new());
    let aec = Arc::new(EchoCancel::new());
    let worker = if cli.demo {
        None
    } else {
        Some(EngineLifecycleWorker::spawn(
            vmic.clone(),
            aec.clone(),
            ui_tx.clone(),
            ui_wake.clone(),
        ))
    };

    let ctrl = Rc::new(RefCell::new(StudioController::new(
        paths,
        cfg,
        &cli,
        instance_lock,
        ui_tx.clone(),
        worker,
        vmic,
        aec,
    )));
    ctrl.borrow_mut().ui_wake = ui_wake.clone();

    let win = MainWindow::new().map_err(|e| format!("create MainWindow: {e}"))?;

    // Attach 3-layer OpenGL Optical Kinetic GPU pipeline (gracefully falls back to software canvases!)
    {
        let gpu_shared = ctrl.borrow().gpu_shared.clone();
        let _ = crate::gpu_renderer::attach_gpu_renderer_with_wake(
            win.window(),
            gpu_shared,
            Some(ui_wake.clone()),
        );
    }

    // Set Wayland / X11 XDG App ID right after context creation and BEFORE `win.show()`
    // so KDE/GNOME/Hyprland match `n3k0-voice-changer.desktop` (or Flatpak ID) and show the crisp app icon!
    #[cfg(not(target_os = "windows"))]
    {
        let app_id = std::env::var("FLATPAK_ID")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "n3k0-voice-changer".to_string());
        let _ = slint::set_xdg_app_id(app_id);
    }

    // Restore saved window size (or CLI override / Compact Mode)
    let (init_w, init_h, want_pos, want_max) = {
        let s = ctrl.borrow();
        if let Some((w, h)) = cli.size {
            (w as f32, h as f32, None, false)
        } else if s.cfg.compact_mode {
            let h = if s.cfg.window_h >= MIN_WINDOW_HEIGHT {
                s.cfg.window_h.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT) as f32
            } else {
                720.0
            };
            (440.0, h, s.cfg.window_x.zip(s.cfg.window_y), false)
        } else {
            let w = if s.cfg.window_w >= MIN_FULL_WIDTH {
                s.cfg.window_w.clamp(MIN_FULL_WIDTH, MAX_WINDOW_WIDTH) as f32
            } else {
                s.cfg.full_width.clamp(MIN_FULL_WIDTH, MAX_WINDOW_WIDTH) as f32
            };
            let h = if s.cfg.window_h >= MIN_WINDOW_HEIGHT {
                s.cfg.window_h.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT) as f32
            } else {
                744.0
            };
            (w, h, s.cfg.window_x.zip(s.cfg.window_y), s.cfg.window_maximized)
        }
    };
    win.window().set_size(LogicalSize::new(init_w, init_h));

    // Hook winit window events: native OS Drag-and-Drop, Cursor Parallax, Occlusion (idle GPU stop), Resize/Move & Focus Recovery!
    {
        let tx_ev = ui_tx.clone();
        let wake_ev = ui_wake.clone();
        let w_ev = win.as_weak();
        let c_ev = ctrl.clone();
        win.window().on_winit_window_event(move |w, ev| {
            match ev {
                winit::event::WindowEvent::CursorMoved { position, .. } => {
                    let sz = w.size();
                    if sz.width > 0 && sz.height > 0 {
                        let nx = (position.x as f32 / sz.width as f32).clamp(0.0, 1.0);
                        let ny = (position.y as f32 / sz.height as f32).clamp(0.0, 1.0);
                        let mut should_wake = false;
                        if let Ok(mut s) = c_ev.try_borrow_mut() {
                            s.motion.set_cursor(nx, ny);
                            should_wake = s.cfg.glow_intensity != "none"
                                && !s.cfg.reduced_motion
                                && !s.cfg.high_contrast
                                && s.motion.has_unsettled_springs();
                        }
                        if should_wake {
                            wake_ev();
                        }
                    }
                }
                winit::event::WindowEvent::DroppedFile(path) => {
                    let _ = tx_ev.send(UiEvent::FileDropped(path.clone()));
                    wake_ev();
                }
                winit::event::WindowEvent::HoveredFile(_) => {
                    let _ = tx_ev.send(UiEvent::FileHover(true));
                    wake_ev();
                }
                winit::event::WindowEvent::HoveredFileCancelled => {
                    let _ = tx_ev.send(UiEvent::FileHover(false));
                    wake_ev();
                }
                winit::event::WindowEvent::Occluded(occ) => {
                    let _ = tx_ev.send(UiEvent::WindowOccluded(*occ));
                    wake_ev();
                }
                winit::event::WindowEvent::Resized(sz) => {
                    let mut is_min = sz.width == 0 || sz.height == 0;
                    if let Some(win) = w_ev.upgrade() {
                        w.with_winit_window(|ww| {
                            win.global::<Theme>().set_is_maximized(ww.is_maximized());
                            if ww.is_minimized().unwrap_or(false) {
                                is_min = true;
                            }
                        });
                    }
                    let _ = tx_ev.send(UiEvent::WindowMinimized(is_min));
                    if !is_min {
                        let _ = tx_ev.send(UiEvent::WindowResized);
                    }
                    wake_ev();
                }
                winit::event::WindowEvent::ScaleFactorChanged { .. } => {
                    if let Some(win) = w_ev.upgrade() {
                        w.with_winit_window(|ww| {
                            win.global::<Theme>().set_is_maximized(ww.is_maximized());
                        });
                    }
                    let _ = tx_ev.send(UiEvent::WindowResized);
                    wake_ev();
                }
                winit::event::WindowEvent::Moved(_) => {
                    let _ = tx_ev.send(UiEvent::WindowMoved);
                    wake_ev();
                }
                winit::event::WindowEvent::CursorLeft { .. } => {
                    if let Some(win) = w_ev.upgrade() {
                        win.global::<TooltipState>().invoke_hide();
                    }
                }
                winit::event::WindowEvent::Focused(false) => {
                    if let Some(win) = w_ev.upgrade() {
                        win.global::<TooltipState>().invoke_hide();
                        win.global::<FocusBus>().set_param_blurred(false);
                        win.global::<ShellState>().set_drop_hover(false);
                        win.global::<OpticalState>().set_drag_portal_active(false);
                    }
                    if w.with_winit_window(|ww| ww.is_minimized() == Some(true)) == Some(true) {
                        let _ = tx_ev.send(UiEvent::WindowMinimized(true));
                        wake_ev();
                    }
                    if let Ok(mut s) = c_ev.try_borrow_mut() {
                        s.motion.set_dragging(false);
                    } else {
                        let _ = tx_ev.send(UiEvent::FileHover(false));
                        wake_ev();
                    }
                }
                winit::event::WindowEvent::Focused(true) => {
                    let _ = tx_ev.send(UiEvent::WindowMinimized(false));
                    wake_ev();
                    let mw = w_ev.clone();
                    let _ = slint::invoke_from_event_loop(move || {
                        if let Some(win) = mw.upgrade() {
                            let fb = win.global::<FocusBus>();
                            if fb.get_param_blurred() && fb.get_text_input_count() == 0 {
                                win.invoke_focus_shortcuts();
                            }
                        }
                    });
                }
                _ => {}
            }
            EventResult::Propagate
        });
    }

    callbacks::wire_callbacks(&win, &ctrl);

    let startup_ops = {
        let mut s = ctrl.borrow_mut();
        s.sync_initial_static_labels(&win);
        s.apply_theme(&win);
        s.refresh_devices_async(&win, false);
        if s.demo_mode {
            s.seed_demo_data(&win);
        } else {
            s.refresh_rvc_models(&win);
            s.refresh_takes(&win);
            s.dirty.set(DirtyFlags::ALL_UI);
            s.commit(&win);
            s.start_integrations(&win);
            if s.cfg.hud_visible {
                s.toggle_hud(&win);
            }
            if !s.cfg.first_run_done {
                s.open_setup_wizard(&win);
            } else if s.cfg.autostart {
                s.start_engine(&win);
            }
        }
        if let Some(ref m) = cli.modal {
            s.open_cli_modal(&win, m, false);
        }
        s.take_window_ops()
    };

    // Event-driven coalesced `ui_rx` drain + idle-pausing 60 Hz UI timer + single-shot
    // housekeeping timer (0 Hz during idle config saves, toast expiries, and reconnect backoff!).
    let ui_rx = Rc::new(RefCell::new(ui_rx));
    let timer = Rc::new(slint::Timer::default());
    let hk_timer = Rc::new(slint::Timer::default());

    let schedule_timers: Rc<dyn Fn(bool)> = {
        let c = ctrl.clone();
        let w = win.as_weak();
        let t_60 = timer.clone();
        let t_hk = hk_timer.clone();
        let wake_hk = ui_wake.clone();
        Rc::new(move |quitting: bool| {
            if quitting {
                t_60.stop();
                t_hk.stop();
                return;
            }
            let Ok(mut s) = c.try_borrow_mut() else {
                if !t_60.running() {
                    t_60.restart();
                }
                t_hk.stop();
                return;
            };
            if s.needs_60hz_tick() {
                t_hk.stop();
                if !t_60.running() {
                    t_60.restart();
                }
            } else {
                t_60.stop();
                if let Some(wait) = s.next_housekeeping_deadline(std::time::Instant::now()) {
                    let c_cb = c.clone();
                    let w_cb = w.clone();
                    let wake_cb = wake_hk.clone();
                    t_hk.start(slint::TimerMode::SingleShot, wait, move || {
                        if let Some(win) = w_cb.upgrade() {
                            let ops = {
                                let Ok(mut st) = c_cb.try_borrow_mut() else {
                                    wake_cb();
                                    return;
                                };
                                st.run_housekeeping(&win);
                                st.commit(&win);
                                st.take_window_ops()
                            };
                            let q = ops.quit_loop;
                            flush_window_ops(ops, &win, &c_cb);
                            if !q {
                                wake_cb();
                            }
                        }
                    });
                } else {
                    t_hk.stop();
                }
            }
        })
    };

    {
        let c = ctrl.clone();
        let w = win.as_weak();
        let rx_t = ui_rx.clone();
        let sched_t = schedule_timers.clone();
        let wake_t = ui_wake.clone();
        timer.start(
            slint::TimerMode::Repeated,
            Duration::from_millis(16),
            move || {
                if let Some(win) = w.upgrade() {
                    let (ops, hit_cap) = {
                        let Ok(mut s) = c.try_borrow_mut() else { return; };
                        let mut drained = Vec::new();
                        if let Ok(rx) = rx_t.try_borrow() {
                            for _ in 0..64 {
                                match rx.try_recv() {
                                    Ok(ev) => drained.push(ev),
                                    Err(_) => break,
                                }
                            }
                        }
                        let hit_cap = drained.len() == 64;
                        for ev in drained {
                            s.process_ui_event(&win, ev);
                        }
                        s.tick(&win);
                        (s.take_window_ops(), hit_cap)
                    };
                    let quitting = ops.quit_loop;
                    flush_window_ops(ops, &win, &c);
                    if hit_cap && !quitting {
                        wake_t();
                    } else {
                        sched_t(quitting);
                    }
                }
            },
        );
    }

    // Install coalesced event-loop drain hook so IPC/HTTP/OSC/Hotkeys/Tray/Workers execute in <1 ms
    {
        let c = ctrl.clone();
        let w = win.as_weak();
        let rx_d = ui_rx.clone();
        let sched_d = schedule_timers.clone();
        let wake_d = ui_wake.clone();
        UI_DRAIN_HOOK.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move || {
                let Some(win) = w.upgrade() else { return; };
                let (ops, hit_cap) = {
                    let Ok(mut s) = c.try_borrow_mut() else {
                        sched_d(false);
                        return;
                    };
                    #[cfg(unix)]
                    if SIG_STOP_REQUESTED.swap(false, Ordering::SeqCst) {
                        s.shutdown(&win);
                        s.pending_win.quit_loop = true;
                        (s.take_window_ops(), false)
                    } else {
                        let mut drained = Vec::new();
                        if let Ok(rx) = rx_d.try_borrow() {
                            for _ in 0..128 {
                                match rx.try_recv() {
                                    Ok(ev) => drained.push(ev),
                                    Err(_) => break,
                                }
                            }
                        }
                        let hit_cap = drained.len() == 128;
                        for ev in drained {
                            s.process_ui_event(&win, ev);
                        }
                        (s.take_window_ops(), hit_cap)
                    }
                    #[cfg(not(unix))]
                    {
                        let mut drained = Vec::new();
                        if let Ok(rx) = rx_d.try_borrow() {
                            for _ in 0..128 {
                                match rx.try_recv() {
                                    Ok(ev) => drained.push(ev),
                                    Err(_) => break,
                                }
                            }
                        }
                        let hit_cap = drained.len() == 128;
                        for ev in drained {
                            s.process_ui_event(&win, ev);
                        }
                        (s.take_window_ops(), hit_cap)
                    }
                };
                let quitting = ops.quit_loop;
                flush_window_ops(ops, &win, &c);
                sched_d(quitting);
                if hit_cap && !quitting {
                    wake_d();
                }
            }));
        });
    }

    win.show().map_err(|e| format!("slint show: {e}"))?;
    if let Some((px, py)) = want_pos {
        let clamped = clamp_pos_to_monitors(&win, (px, py), init_w as i32, init_h as i32);
        win.window().set_position(PhysicalPosition::new(clamped.0, clamped.1));
    }
    if want_max {
        win.window().with_winit_window(|w| w.set_maximized(true));
    }
    flush_window_ops(startup_ops, &win, &ctrl);

    let run_res = slint::run_event_loop_until_quit().map_err(|e| format!("slint run: {e}"));
    UI_DRAIN_HOOK.with(|hook| {
        *hook.borrow_mut() = None;
    });
    #[cfg(unix)]
    drop(_sig_pipe_guard);

    let shutdown_ops = {
        let mut s = ctrl.borrow_mut();
        s.shutdown(&win);
        s.take_window_ops()
    };
    flush_window_ops(shutdown_ops, &win, &ctrl);
    run_res
}
