//! Shell toggles, unified typed `ControlCommand` router (IPC/HTTP/OSC/CLI),
//! `UiEvent` dispatcher, OS integrations (IPC, HTTP, OSC, Tray, Hotkeys), and clean shutdown.

use std::fs;
use std::sync::atomic::Ordering;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use n3k0_ipc::{ControlCommand, ModeArg};
use serde_json::json;
use slint::winit_030::WinitWindowAccessor;
use slint::{ComponentHandle, SharedString};

use crate::audio_sys::{detach_virtual_clients, is_own_virtual_mic};
use crate::config::{
    export_full_profile, IS_WIN, MAX_WINDOW_HEIGHT, MAX_WINDOW_WIDTH, MIN_FULL_WIDTH,
    MIN_WINDOW_HEIGHT, MODE_FEM, MODE_MASC, VERSION,
};
use crate::integrations::{
    GlobalHotkeyManager, HotkeyAction, LocalApiServer, LocalIpcServer, ModelPackKind, OscArg,
    SystemTrayController, TrayAction, TrayState, VrchatOscListener,
};
use crate::vbcable::VbCableOutcomeKind;

use super::core::{
    apply_custom_preset_by_name, lookup_preset_name, ActiveModal, EngineState,
    PresetLookup,
};
use super::state::{DirtyFlags, FocusOp, StudioController, ToastTone, UiEvent};
use super::{LabState, MainWindow, PersonaState, ShellState, StudioState, SystemState};

#[cfg(unix)]
pub static SIG_STOP_REQUESTED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

impl StudioController {
    // ========================================================================
    // Shell Toggles: Bypass / Mute / Monitor / Workspace / Compact / Simple / HUD
    // ========================================================================

    pub fn set_bypass(&mut self, win: &MainWindow, on: bool, external: bool) {
        self.bypass = on;
        self.send_param("bypass", if on { 1.0 } else { 0.0 });
        if external && self.coach.forced_bypass {
            self.coach.forced_bypass = false;
        }
        win.global::<ShellState>().set_bypassed(on);
        if self.demo_mode && self.engine_state.is_live() {
            self.sync_demo_dock_badge(win);
        }
        self.sync_signal_chain_idle();
        self.dirty.set(
            DirtyFlags::STATUS
                | DirtyFlags::COACH
                | DirtyFlags::HUD
                | DirtyFlags::TRAY
                | DirtyFlags::OPTICAL_FORCE_REDRAW
                | DirtyFlags::STATUS_SNAP,
        );
        self.commit(win);
    }

    pub fn set_mute(&mut self, win: &MainWindow, on: bool) {
        self.muted = on;
        self.send_param("mute", if on { 1.0 } else { 0.0 });
        win.global::<ShellState>().set_muted(on);
        if on {
            self.out_meter.reset();
        }
        if self.demo_mode && self.engine_state.is_live() {
            self.sync_demo_dock_badge(win);
        }
        self.sync_signal_chain_idle();
        self.dirty.set(
            DirtyFlags::STATUS
                | DirtyFlags::CHART_DOCK
                | DirtyFlags::HUD
                | DirtyFlags::TRAY
                | DirtyFlags::OPTICAL_FORCE_REDRAW
                | DirtyFlags::STATUS_SNAP,
        );
        self.commit(win);
    }

    pub fn set_monitor(&mut self, win: &MainWindow, on: bool) {
        self.cfg.mon_enable = on;
        self.send_param("mon_enable", if on { 1.0 } else { 0.0 });
        win.global::<ShellState>().set_monitor_on(on);
        self.dirty
            .set(DirtyFlags::HUD | DirtyFlags::TRAY | DirtyFlags::STATUS_SNAP | DirtyFlags::CONFIG_SAVE);
        self.commit(win);
    }

    pub fn clear_chart_hovers(&mut self, win: &MainWindow) {
        self.signal_chain.hover = -1;
        self.pitch_graph.hover = None;
        self.coach_pitch_graph.hover = None;
        self.eq_canvas.hover_idx = -1;
        self.waveform.hover_x = None;
        win.global::<super::StageState>().set_pitch_target_hover(false);
        win.global::<StudioState>().set_eq_hover_idx(-1);
    }

    pub fn switch_workspace(&mut self, win: &MainWindow, idx: i32) {
        self.pending_win.queue_focus(FocusOp::FocusShortcuts);
        if self.optical.focus_mode {
            self.optical.focus_mode = false;
            win.global::<super::OpticalState>().set_focus_mode(false);
            self.motion.set_focus_mode(false);
        }
        let w = idx.clamp(0, 5);
        if (w == 1 || w == 3) && self.cfg.simple_mode {
            self.cfg.simple_mode = false;
            win.global::<ShellState>().set_simple_mode(false);
        }
        if w != 0 && self.cfg.compact_mode {
            self.toggle_compact(win);
        }
        if self.cfg.last_workspace == 3 && w != 3 && self.coach.active {
            self.finish_coach_session(win);
        }
        // Clear any stale chart hover indicators when leaving the active workspace
        self.clear_chart_hovers(win);
        self.cfg.last_workspace = w;
        win.global::<ShellState>().set_active_workspace(w);
        self.send_param("spectrum", if w == 1 { 1.0 } else { 0.0 });
        if w == 2 {
            self.refresh_rvc_models(win);
        } else if w == 4 {
            self.refresh_takes(win);
        } else if w == 5 {
            self.refresh_devices_async(win, false);
        }
        self.dirty.set(DirtyFlags::ALL_CHARTS);
        self.sync_dirty(win);
        self.step_motion_and_gpu(win, false);
        if !self.motion.is_idle_frozen() {
            self.wake_ui();
        }
        self.mark_dirty();
    }

    pub fn toggle_compact(&mut self, win: &MainWindow) {
        self.pending_win.queue_focus(FocusOp::FocusShortcuts);
        if self.optical.focus_mode {
            self.optical.focus_mode = false;
            win.global::<super::OpticalState>().set_focus_mode(false);
            self.motion.set_focus_mode(false);
        }
        self.clear_chart_hovers(win);
        self.cfg.compact_mode = !self.cfg.compact_mode;
        win.global::<ShellState>()
            .set_compact_mode(self.cfg.compact_mode);
        let sf = win.window().scale_factor().max(1.0);
        let sz = win.window().size();
        let cur_w_log = (sz.width as f32 / sf).round();
        let cur_h_log = (sz.height as f32 / sf)
            .round()
            .clamp(MIN_WINDOW_HEIGHT as f32, MAX_WINDOW_HEIGHT as f32);
        if self.cfg.compact_mode {
            if self.coach.active {
                self.finish_coach_session(win);
            }
            if self.cfg.last_workspace != 0 {
                self.cfg.last_workspace = 0;
                win.global::<ShellState>().set_active_workspace(0);
                self.send_param("spectrum", 0.0);
            }
            if cur_w_log > 600.0 {
                self.cfg.full_width =
                    cur_w_log.clamp(MIN_FULL_WIDTH as f32, MAX_WINDOW_WIDTH as f32) as i32;
                self.cfg.window_w = self.cfg.full_width;
            }
            self.cfg.window_maximized = false;
            self.pending_win.queue_resize_logical(440.0, cur_h_log);
        } else {
            let target_w = self.cfg.full_width.clamp(MIN_FULL_WIDTH, MAX_WINDOW_WIDTH) as f32;
            self.pending_win.queue_resize_logical(target_w, cur_h_log);
        }
        self.dirty.set(DirtyFlags::ALL_CHARTS);
        self.sync_dirty(win);
        self.step_motion_and_gpu(win, false);
        if !self.motion.is_idle_frozen() {
            self.wake_ui();
        }
        self.mark_dirty();
    }

    pub fn toggle_simple(&mut self, win: &MainWindow) {
        self.cfg.simple_mode = !self.cfg.simple_mode;
        win.global::<ShellState>()
            .set_simple_mode(self.cfg.simple_mode);
        if self.cfg.simple_mode && (self.cfg.last_workspace == 1 || self.cfg.last_workspace == 3) {
            self.switch_workspace(win, 0);
        }
        self.mark_dirty();
    }

    pub fn apply_hud_clickthrough(&mut self) {
        let Some(ref hud) = self.hud_win else {
            self.hud_clickthrough_dirty = false;
            return;
        };
        let want_ct = self.cfg.hud_clickthrough;
        let applied = hud
            .window()
            .with_winit_window(|w| {
                let _ = w.set_cursor_hittest(!want_ct);
            })
            .is_some();
        self.hud_clickthrough_dirty = !applied;
    }

    pub fn toggle_hud(&mut self, win: &MainWindow) {
        if self.quitting {
            return;
        }
        if self.hud_is_open() {
            self.pending_win.create_hud = false;
            if let Some(hud) = self.hud_win.take() {
                self.pending_win.queue_hide_hud(hud);
            }
            self.hud_clickthrough_dirty = false;
            self.cfg.hud_visible = false;
            win.global::<ShellState>().set_hud_visible(false);
            self.dirty.set(DirtyFlags::TRAY);
            self.sync_dirty(win);
            self.mark_dirty();
            return;
        }
        self.pending_win.queue_create_hud();
        self.hud_clickthrough_dirty = self.cfg.hud_clickthrough;
        self.cfg.hud_visible = true;
        win.global::<ShellState>().set_hud_visible(true);
        self.dirty.set(DirtyFlags::TRAY);
        self.sync_dirty(win);
        self.mark_dirty();
    }

    pub fn capture_window_geometry(&mut self, win: &MainWindow) {
        if self.demo_mode || self.quitting || !self.window_visible {
            return;
        }
        let sf = win.window().scale_factor().max(1.0);
        let sz = win.window().size();
        let lw = (sz.width as f32 / sf).round() as i32;
        let lh = (sz.height as f32 / sf).round() as i32;
        let mut changed = false;
        let mut is_max = false;
        let mut is_min = false;
        let mut pos_opt = None;
        win.window().with_winit_window(|w| {
            is_max = w.is_maximized();
            is_min = w.is_minimized().unwrap_or(false);
            if let Ok(p) = w.outer_position() {
                pos_opt = Some((p.x, p.y));
            }
        });
        if is_min {
            return;
        }
        if self.cfg.window_maximized != is_max {
            self.cfg.window_maximized = is_max;
            changed = true;
        }
        if !is_max && !self.cfg.compact_mode && lw >= MIN_FULL_WIDTH && lh >= MIN_WINDOW_HEIGHT {
            let clamped_w = lw.clamp(MIN_FULL_WIDTH, MAX_WINDOW_WIDTH);
            let clamped_h = lh.clamp(MIN_WINDOW_HEIGHT, MAX_WINDOW_HEIGHT);
            if self.cfg.window_w != clamped_w {
                self.cfg.window_w = clamped_w;
                self.cfg.full_width = clamped_w;
                changed = true;
            }
            if self.cfg.window_h != clamped_h {
                self.cfg.window_h = clamped_h;
                changed = true;
            }
        }
        if !is_max {
            if let Some((px, py)) = pos_opt {
                if self.cfg.window_x != Some(px) || self.cfg.window_y != Some(py) {
                    self.cfg.window_x = Some(px);
                    self.cfg.window_y = Some(py);
                    changed = true;
                }
            }
        }
        if changed {
            self.mark_dirty();
        }
    }

    // ========================================================================
    // Unified Typed Control Command Router (IPC / HTTP / OSC / CLI)
    // ========================================================================

    pub fn handle_control_cmd(&mut self, win: &MainWindow, raw: &str) -> (bool, String) {
        if self.quitting {
            return (false, "shutting down".into());
        }
        let parsed = match raw.parse::<ControlCommand>() {
            Ok(c) => c,
            Err(e) => return (false, e),
        };

        let res = match parsed {
            ControlCommand::Status => (true, String::new()),
            ControlCommand::Focus => {
                self.pending_win.queue_show_main();
                self.window_visible = true;
                self.window_minimized = false;
                self.window_occluded = false;
                self.dirty
                    .set(DirtyFlags::ALL_CHARTS | DirtyFlags::OPTICAL_FORCE_REDRAW);
                (true, String::new())
            }
            ControlCommand::Toggle => {
                if self.is_engine_active_or_reconnecting() {
                    self.stop_engine(win, false);
                } else {
                    self.start_engine(win);
                }
                (true, String::new())
            }
            ControlCommand::Start => {
                self.start_engine(win);
                (true, String::new())
            }
            ControlCommand::Stop => {
                self.stop_engine(win, false);
                (true, String::new())
            }
            ControlCommand::Bypass(arg) => {
                let want = arg.apply(self.bypass);
                self.set_bypass(win, want, true);
                (true, String::new())
            }
            ControlCommand::Monitor(arg) => {
                let want = arg.apply(self.cfg.mon_enable);
                self.set_monitor(win, want);
                (true, String::new())
            }
            ControlCommand::Mute(arg) => {
                let want = arg.apply(self.muted);
                self.set_mute(win, want);
                (true, String::new())
            }
            ControlCommand::FlashSr(arg) => {
                let want = arg.apply(self.cfg.neural_polish);
                self.set_neural_polish(win, want, true);
                self.commit(win);
                (true, String::new())
            }
            ControlCommand::PcNsf(arg) => {
                let want = arg.apply(self.cfg.pcnsf_enable);
                let ok = self.set_pcnsf_enabled(win, want, true);
                if ok || !want {
                    (true, String::new())
                } else {
                    (false, "pc-nsf model not installed".into())
                }
            }
            ControlCommand::Mode(arg) => {
                let target = match arg {
                    ModeArg::Feminine => MODE_FEM,
                    ModeArg::Masculine => MODE_MASC,
                    ModeArg::Toggle => {
                        if self.cfg.voice_mode == MODE_FEM {
                            MODE_MASC
                        } else {
                            MODE_FEM
                        }
                    }
                };
                self.switch_voice_mode(win, target);
                (true, String::new())
            }
            ControlCommand::Preset(pname) => match lookup_preset_name(&self.cfg, &pname) {
                Some(PresetLookup::BuiltIn(name)) => {
                    self.apply_preset(win, name);
                    (true, String::new())
                }
                Some(PresetLookup::Custom(k)) => {
                    self.pending_win.queue_focus(FocusOp::CancelEditsAndRefocus);
                    let _ = apply_custom_preset_by_name(&mut self.cfg, &mut self.undo, &k);
                    self.push_all_params_to_engine();
                    self.sync_custom_presets_ui(win);
                    let pos = self
                        .custom_names_cache
                        .iter()
                        .position(|n| n == &k)
                        .map(|i| i as i32)
                        .unwrap_or(-1);
                    self.set_custom_preset_sel(win, pos);
                    self.dirty.set(
                        DirtyFlags::PARAMS
                            | DirtyFlags::PROFILE
                            | DirtyFlags::ALL_CHARTS
                            | DirtyFlags::HUD
                            | DirtyFlags::TRAY
                            | DirtyFlags::STATUS_SNAP
                            | DirtyFlags::UNDO_BUTTONS
                            | DirtyFlags::OPTICAL_SCENE
                            | DirtyFlags::CONFIG_SAVE,
                    );
                    self.commit(win);
                    (true, String::new())
                }
                None => (false, format!("unknown preset: {pname}")),
            },
            ControlCommand::Persona(arg) => {
                let want = arg.apply(self.cfg.any_persona_enabled());
                let ok = self.set_active_persona_enabled(win, want, true);
                if ok || !want {
                    (true, String::new())
                } else {
                    (false, "persona model not ready".into())
                }
            }
            ControlCommand::Hud(arg) => {
                let open = self.hud_is_open();
                let want = arg.apply(open);
                if want != open {
                    self.toggle_hud(win);
                }
                (true, String::new())
            }
            ControlCommand::Workspace(widx) => {
                if (widx == 1 || widx == 3) && self.cfg.simple_mode {
                    self.cfg.simple_mode = false;
                    win.global::<ShellState>().set_simple_mode(false);
                }
                self.switch_workspace(win, widx as i32);
                (true, String::new())
            }
        };
        self.refresh_status_snapshot();
        res
    }

    pub fn handle_osc_event(&mut self, win: &MainWindow, addr: &str, args: &[OscArg]) {
        if self.quitting {
            return;
        }
        let bool_arg = |fallback: bool| -> &'static str {
            let v = args.first().map(|a| a.as_bool(fallback)).unwrap_or(fallback);
            if v { "on" } else { "off" }
        };
        match addr {
            "/n3k0/preset" => {
                if let Some(OscArg::Str(s)) = args.first() {
                    let _ = self.handle_control_cmd(win, &format!("preset {s}"));
                }
            }
            "/n3k0/bypass" => {
                let _ = self.handle_control_cmd(win, &format!("bypass {}", bool_arg(!self.bypass)));
            }
            "/n3k0/mute" => {
                let _ = self.handle_control_cmd(win, &format!("mute {}", bool_arg(!self.muted)));
            }
            "/n3k0/monitor" => {
                let _ = self.handle_control_cmd(
                    win,
                    &format!("monitor {}", bool_arg(!self.cfg.mon_enable)),
                );
            }
            "/n3k0/persona" => {
                let _ = self.handle_control_cmd(
                    win,
                    &format!("persona {}", bool_arg(!self.cfg.any_persona_enabled())),
                );
            }
            "/n3k0/flashsr" => {
                let _ = self.handle_control_cmd(
                    win,
                    &format!("flashsr {}", bool_arg(!self.cfg.neural_polish)),
                );
            }
            "/n3k0/pcnsf" => {
                let _ = self.handle_control_cmd(
                    win,
                    &format!("pcnsf {}", bool_arg(!self.cfg.pcnsf_enable)),
                );
            }
            "/n3k0/hud" => {
                let _ = self.handle_control_cmd(
                    win,
                    &format!("hud {}", bool_arg(!self.hud_is_open())),
                );
            }
            "/n3k0/workspace" => {
                if let Some(a) = args.first() {
                    let arg_s = match a {
                        OscArg::Float(f) if f.is_finite() => (f.round() as i32).to_string(),
                        OscArg::Bool(b) => if *b { "1" } else { "0" }.to_string(),
                        _ => a.as_str_owned(),
                    };
                    let _ = self.handle_control_cmd(win, &format!("workspace {arg_s}"));
                }
            }
            "/n3k0/toggle" => {
                if args.first().is_none_or(|a| a.as_bool(true)) {
                    let _ = self.handle_control_cmd(win, "toggle");
                }
            }
            "/n3k0/start" => {
                if args.first().is_none_or(|a| a.as_bool(true)) {
                    let _ = self.handle_control_cmd(win, "start");
                }
            }
            "/n3k0/stop" => {
                if args.first().is_none_or(|a| a.as_bool(true)) {
                    let _ = self.handle_control_cmd(win, "stop");
                }
            }
            "/n3k0/focus" => {
                if args.first().is_none_or(|a| a.as_bool(true)) {
                    let _ = self.handle_control_cmd(win, "focus");
                }
            }
            "/n3k0/mode" => {
                let mode_arg = match args.first() {
                    None => Some("toggle".to_string()),
                    Some(OscArg::Float(f)) => {
                        if f.is_finite() {
                            Some(if *f == 0.0 { "fem".to_string() } else { "masc".to_string() })
                        } else {
                            None
                        }
                    }
                    Some(a) => Some(a.as_str_owned()),
                };
                if let Some(m) = mode_arg {
                    let _ = self.handle_control_cmd(win, &format!("mode {m}"));
                }
            }
            "/avatar/change" => {
                if let Some(OscArg::Str(av_id)) = args.first() {
                    if let Some(mapped) = self.cfg.app_profiles.get(av_id).cloned() {
                        let _ = self.handle_control_cmd(win, &format!("preset {mapped}"));
                    }
                }
            }
            _ => {}
        }
    }

    // ========================================================================
    // Drain Typed `UiEvent` Channel (Zero Global `UI_CTRL`!)
    // ========================================================================

    pub fn process_ui_event(&mut self, win: &MainWindow, ev: UiEvent) {
        if self.quitting && !matches!(ev, UiEvent::Worker(_)) {
            return;
        }
        match ev {
            UiEvent::Worker(res) => self.handle_worker_result(win, res),
            UiEvent::ControlCmd { cmd, reply } => {
                let res = self.handle_control_cmd(win, &cmd);
                let _ = reply.send(res);
            }
            UiEvent::Osc { addr, args } => {
                self.hub.osc_inflight.fetch_sub(1, Ordering::AcqRel);
                self.handle_osc_event(win, &addr, &args);
            }
            UiEvent::Tray(action) => match action {
                TrayAction::ToggleShow => {
                    let os_minimized = win
                        .window()
                        .with_winit_window(|ww| ww.is_minimized() == Some(true))
                        .unwrap_or(false);
                    if self.window_visible && !self.window_minimized && !os_minimized {
                        self.capture_window_geometry(win);
                        self.flush_save(true);
                        self.pending_win.queue_hide_main();
                        self.window_visible = false;
                    } else {
                        self.pending_win.queue_show_main();
                        self.window_visible = true;
                        self.window_minimized = false;
                        self.window_occluded = false;
                        self.dirty
                            .set(DirtyFlags::ALL_CHARTS | DirtyFlags::OPTICAL_FORCE_REDRAW);
                    }
                }
                TrayAction::ToggleLive => {
                    let _ = self.handle_control_cmd(win, "toggle");
                }
                TrayAction::ToggleBypass => {
                    let n = !self.bypass;
                    self.set_bypass(win, n, true);
                }
                TrayAction::ToggleMute => {
                    let n = !self.muted;
                    self.set_mute(win, n);
                }
                TrayAction::ToggleMonitor => {
                    let n = !self.cfg.mon_enable;
                    self.set_monitor(win, n);
                }
                TrayAction::Preset(p) => self.apply_preset(win, p),
                TrayAction::ToggleMode => {
                    let nm = if self.cfg.voice_mode == MODE_FEM {
                        MODE_MASC
                    } else {
                        MODE_FEM
                    };
                    self.switch_voice_mode(win, nm);
                }
                TrayAction::ToggleHud => self.toggle_hud(win),
                TrayAction::Quit => {
                    self.shutdown(win);
                    self.pending_win.quit_loop = true;
                }
            },
            UiEvent::Hotkey(act) => match act {
                HotkeyAction::ToggleLive => {
                    let _ = self.handle_control_cmd(win, "toggle");
                }
                HotkeyAction::ToggleBypass => {
                    let n = !self.bypass;
                    self.set_bypass(win, n, true);
                }
                HotkeyAction::ToggleMonitor => {
                    let n = !self.cfg.mon_enable;
                    self.set_monitor(win, n);
                }
                HotkeyAction::PresetLight => self.apply_preset(win, "Light"),
                HotkeyAction::PresetMedium => self.apply_preset(win, "Medium"),
                HotkeyAction::PresetStrong => self.apply_preset(win, "Strong"),
                HotkeyAction::ToggleMode => {
                    let nm = if self.cfg.voice_mode == MODE_FEM {
                        MODE_MASC
                    } else {
                        MODE_FEM
                    };
                    self.switch_voice_mode(win, nm);
                }
                HotkeyAction::ToggleMute => {
                    let n = !self.muted;
                    self.set_mute(win, n);
                }
                HotkeyAction::TogglePersona => {
                    let n = !self.cfg.any_persona_enabled();
                    let _ = self.set_active_persona_enabled(win, n, true);
                }
                HotkeyAction::ToggleFlashSr => {
                    let _ = self.handle_control_cmd(win, "flashsr toggle");
                }
                HotkeyAction::ToggleHud => {
                    self.toggle_hud(win);
                }
            },
            UiEvent::RvcDlProgress { dl_gen, pct, msg } => {
                if self.persona_lib.dl_gen == dl_gen {
                    let per = win.global::<PersonaState>();
                    per.set_dl_progress(pct as f32 / 100.0);
                    per.set_base_text(SharedString::from(msg));
                }
            }
            UiEvent::RvcDlDone { dl_gen, ok, msg } => {
                if self.persona_lib.dl_gen == dl_gen {
                    self.persona_lib.downloader = None;
                    self.persona_lib.dl_pack = None;
                    self.refresh_rvc_models(win);
                    self.push_toast(
                        win,
                        &msg,
                        if ok { ToastTone::Green } else { ToastTone::Amber },
                        3800,
                    );
                }
            }
            UiEvent::ModelPackDlProgress {
                dl_gen,
                pack,
                pct,
                msg,
            } => {
                if self.persona_lib.dl_gen == dl_gen {
                    let frac = pct as f32 / 100.0;
                    match pack {
                        ModelPackKind::RvcBase => {
                            let per = win.global::<PersonaState>();
                            per.set_dl_progress(frac);
                            per.set_base_text(SharedString::from(msg));
                        }
                        ModelPackKind::PcNsf => {
                            let stu = win.global::<StudioState>();
                            stu.set_pcnsf_dl_progress(frac);
                            stu.set_pcnsf_sub(SharedString::from(msg));
                        }
                        ModelPackKind::MeanVc2 => {
                            let per = win.global::<PersonaState>();
                            per.set_dl_progress(frac);
                            per.set_meanvc_pack_text(SharedString::from(msg));
                        }
                        ModelPackKind::SeedVc2 => {
                            let per = win.global::<PersonaState>();
                            per.set_dl_progress(frac);
                            per.set_seedvc_pack_text(SharedString::from(msg));
                        }
                    }
                }
            }
            UiEvent::ModelPackDlDone {
                dl_gen,
                pack,
                ok,
                msg,
            } => {
                if self.persona_lib.dl_gen == dl_gen {
                    self.persona_lib.downloader = None;
                    self.persona_lib.dl_pack = None;
                    if ok && pack == ModelPackKind::PcNsf {
                        self.cfg.pcnsf_model_path = self
                            .paths
                            .rvc_models_dir
                            .join(crate::config::PCNSF_FILENAME)
                            .to_string_lossy()
                            .into_owned();
                        self.mark_dirty();
                    }
                    self.refresh_rvc_models(win);
                    self.push_toast(
                        win,
                        &msg,
                        if ok { ToastTone::Green } else { ToastTone::Amber },
                        4000,
                    );
                }
            }
            UiEvent::AsyncPickMeanVcRef { slot, path } => {
                let ps = path.to_string_lossy().into_owned();
                let ext_ok = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("wav") || e.eq_ignore_ascii_case("f32"));
                if !path.is_file() || !ext_ok || ps.chars().any(|c| c == '\0' || c == '\r' || c == '\n') {
                    self.push_toast(
                        win,
                        "Please select a valid .wav reference audio file",
                        ToastTone::Amber,
                        3000,
                    );
                    return;
                }
                self.persona_lib.load_error = false;
                if slot == 1 {
                    self.cfg.meanvc_ref2_path = ps;
                } else {
                    self.cfg.meanvc_ref_path = ps;
                }
                self.refresh_rvc_models(win);
                if self.cfg.meanvc_enable && self.engine_state.is_live() {
                    self.ensure_meanvc_loaded_or_disarm(win, true);
                }
                self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC | DirtyFlags::CONFIG_SAVE);
            }
            UiEvent::AsyncPickSeedVcRef(path) => {
                let ps = path.to_string_lossy().into_owned();
                let ext_ok = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("wav") || e.eq_ignore_ascii_case("f32"));
                if !path.is_file() || !ext_ok || ps.chars().any(|c| c == '\0' || c == '\r' || c == '\n') {
                    self.push_toast(
                        win,
                        "Please select a valid .wav reference audio file",
                        ToastTone::Amber,
                        3000,
                    );
                    return;
                }
                self.persona_lib.load_error = false;
                self.cfg.seedvc_ref_path = ps;
                self.refresh_rvc_models(win);
                if self.cfg.seedvc_enable && self.engine_state.is_live() {
                    self.ensure_seedvc_loaded_or_disarm(win, true);
                }
                self.dirty.set(DirtyFlags::PARAMS | DirtyFlags::RVC | DirtyFlags::CONFIG_SAVE);
            }
            UiEvent::VbCableSetupProgress {
                setup_gen,
                pct,
                msg,
            } => {
                if self.devices.vbcable_setup_gen == setup_gen {
                    let sys = win.global::<SystemState>();
                    sys.set_vbcable_progress(pct as f32 / 100.0);
                    sys.set_vbcable_status(SharedString::from(msg));
                }
            }
            UiEvent::VbCableSetupDone { setup_gen, outcome } => {
                if self.devices.vbcable_setup_gen == setup_gen {
                    self.devices.vbcable_installer = None;
                    self.devices.vbcable_last_outcome = Some(outcome.kind);
                    let sys = win.global::<SystemState>();
                    sys.set_vbcable_busy(false);
                    sys.set_vbcable_progress(match outcome.kind {
                        VbCableOutcomeKind::InstalledReady
                        | VbCableOutcomeKind::InstalledNeedsReboot => 1.0,
                        _ => 0.0,
                    });
                    sys.set_vbcable_status(SharedString::from(outcome.message.as_str()));
                    match outcome.kind {
                        VbCableOutcomeKind::InstalledReady => {
                            self.devices.vbcable_needs_reboot = false;
                            self.devices.vbcable_missing = false;
                            self.devices.vbcable_output_disabled = false;
                            self.devices.last_error_is_vbcable = false;
                            sys.set_vbcable_missing(false);
                            sys.set_vbcable_output_disabled(false);
                            if self.engine.is_none() && self.engine_state == EngineState::Error {
                                self.engine_state = EngineState::Stopped;
                                self.dirty.set(
                                    DirtyFlags::STATUS
                                        | DirtyFlags::COACH
                                        | DirtyFlags::HUD
                                        | DirtyFlags::TRAY
                                        | DirtyFlags::STATUS_SNAP,
                                );
                            }
                            self.dirty.set(DirtyFlags::OPTICAL_SCENE);
                            self.refresh_wizard_vmic(win);
                            self.refresh_devices_async(win, true);
                            self.push_toast(win, &outcome.message, ToastTone::Green, 6000);
                        }
                        VbCableOutcomeKind::InstalledNeedsReboot => {
                            self.devices.vbcable_needs_reboot = true;
                            self.refresh_wizard_vmic(win);
                            self.refresh_devices_async(win, true);
                            self.push_toast(win, &outcome.message, ToastTone::Amber, 7500);
                        }
                        VbCableOutcomeKind::Cancelled => {
                            self.refresh_wizard_vmic(win);
                            self.push_toast(win, &outcome.message, ToastTone::Muted, 3500);
                        }
                        VbCableOutcomeKind::Failed => {
                            self.log_warn(format!("VB-Cable setup failed: {}", outcome.message));
                            self.refresh_wizard_vmic(win);
                            self.push_toast(win, &outcome.message, ToastTone::Red, 6500);
                        }
                    }
                }
            }
            UiEvent::UpdateCheckDone(res) => {
                self.hub.update_check_in_flight.store(false, Ordering::Release);
                let sys = win.global::<SystemState>();
                match res {
                    Ok(upd) if upd.is_newer => {
                        sys.set_update_text(SharedString::from(format!(
                            "Update available: v{} (installed v{VERSION})",
                            upd.latest_tag
                        )));
                        self.set_update_url(win, upd.html_url);
                        win.global::<ShellState>()
                            .set_version_label(SharedString::from(format!("↑ v{}", upd.latest_tag)));
                        self.push_toast(
                            win,
                            &format!(
                                "New version v{} available on GitHub Releases!",
                                upd.latest_tag
                            ),
                            ToastTone::Green,
                            5000,
                        );
                    }
                    Ok(_) => {
                        sys.set_update_text(SharedString::from(format!("Up to date (v{VERSION})")));
                        self.push_toast(
                            win,
                            &format!("You are on the latest version (v{VERSION})"),
                            ToastTone::Text,
                            2500,
                        );
                    }
                    Err(_) => {
                        sys.set_update_text(SharedString::from(format!(
                            "Installed: v{VERSION} (could not check — offline or rate-limited)"
                        )));
                        self.push_toast(
                            win,
                            "Could not check GitHub for updates",
                            ToastTone::Amber,
                            3000,
                        );
                    }
                }
            }
            UiEvent::OfflineAuditionDone { wet_out, dry_path } => {
                self.lab.busy = false;
                let lab = win.global::<LabState>();
                lab.set_busy_processing(false);
                if self.lab.recording_active {
                    return;
                }
                self.load_take_into_waveform(win, Some(wet_out.clone()), Some(dry_path));
                self.refresh_takes(win);
                if self
                    .lab.takes
                    .first()
                    .is_some_and(|(tw, _)| Some(tw) == self.lab.last_wet.as_ref())
                {
                    self.set_selected_take_idx(win, 0);
                }
                lab.set_status_text(SharedString::from(format!(
                    "Audition ready: {}",
                    wet_out.file_name().and_then(|n| n.to_str()).unwrap_or("")
                )));
                self.play_take_clip(win, &wet_out, 0.0, false);
            }
            UiEvent::OfflineFileDone { wet, dry } => {
                self.lab.busy = false;
                let lab = win.global::<LabState>();
                lab.set_busy_processing(false);
                if self.lab.recording_active {
                    return;
                }
                self.load_take_into_waveform(win, Some(wet.clone()), Some(dry));
                self.refresh_takes(win);
                if self
                    .lab.takes
                    .first()
                    .is_some_and(|(tw, _)| Some(tw) == self.lab.last_wet.as_ref())
                {
                    self.set_selected_take_idx(win, 0);
                }
                lab.set_status_text(SharedString::from(format!(
                    "Offline render complete: {}",
                    wet.file_name().and_then(|n| n.to_str()).unwrap_or("")
                )));
                self.push_toast(
                    win,
                    "Offline file processed — playing Changed clip!",
                    ToastTone::Green,
                    3000,
                );
                self.play_take_clip(win, &wet, 0.0, false);
            }
            UiEvent::OfflineFailed(err) => {
                self.lab.busy = false;
                let lab = win.global::<LabState>();
                lab.set_busy_processing(false);
                if self.lab.recording_active {
                    return;
                }
                if err.eq_ignore_ascii_case("cancelled") || err == "Offline DSP cancelled" {
                    lab.set_status_text("".into());
                } else {
                    lab.set_status_text(SharedString::from(format!(
                        "Processing failed: {err}"
                    )));
                    self.push_toast(
                        win,
                        &format!("Offline processing failed: {err}"),
                        ToastTone::Red,
                        4500,
                    );
                }
            }
            UiEvent::AsyncImportRvc(files) => self.enqueue_rvc_file_import(win, files),
            UiEvent::AsyncPickIndex(p) => {
                let ps = p.to_string_lossy().into_owned();
                let ext_ok = p
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("index") || e.eq_ignore_ascii_case("npy"));
                if !p.is_file() || !ext_ok || ps.chars().any(|c| c == '\0' || c == '\r' || c == '\n') {
                    self.push_toast(
                        win,
                        "Please select a valid .index or .npy feature file",
                        ToastTone::Amber,
                        3000,
                    );
                    return;
                }
                self.persona_lib.load_error = false;
                self.cfg.rvc_index_path = ps;
                self.save_current_persona_profile();
                self.refresh_rvc_models(win);
                if self.cfg.rvc_enable && self.engine_state.is_live() {
                    self.ensure_rvc_loaded_or_disarm(win, true);
                }
                self.mark_dirty();
            }
            UiEvent::AsyncPickOfflineAudio(p) => self.start_offline_file_job(win, p),
            UiEvent::AsyncSaveDiag(dst) => match fs::write(&dst, &self.diag_report) {
                Ok(()) => {
                    self.push_toast(win, "Saved diagnostics report", ToastTone::Green, 2400);
                }
                Err(e) => {
                    self.push_toast(win, &format!("Could not save: {e}"), ToastTone::Red, 3200);
                }
            },
            UiEvent::AsyncExportPresetJson(dst) => {
                let payload = self.build_preset_share_payload();
                match serde_json::to_string_pretty(&payload)
                    .map_err(|e| e.to_string())
                    .and_then(|txt| fs::write(&dst, txt).map_err(|e| e.to_string()))
                {
                    Ok(()) => {
                        if self.active_modal == ActiveModal::Share {
                            self.set_active_modal(win, ActiveModal::None);
                            self.pending_win.queue_focus(FocusOp::FocusShortcuts);
                        }
                        self.push_toast(win, "Exported preset JSON", ToastTone::Green, 2500);
                    }
                    Err(e) => {
                        self.push_toast(
                            win,
                            &format!("Could not export preset: {e}"),
                            ToastTone::Red,
                            3500,
                        );
                    }
                }
            }
            UiEvent::AsyncImportPresetJson(src) => self.import_preset_json_file(win, &src),
            UiEvent::AsyncExportBackup(dst) => match export_full_profile(&dst, &self.cfg) {
                Ok(()) => {
                    self.push_toast(
                        win,
                        "Exported full .n3k0profile backup",
                        ToastTone::Green,
                        2800,
                    );
                }
                Err(e) => {
                    self.push_toast(win, &format!("Backup failed: {e}"), ToastTone::Red, 3500);
                }
            },
            UiEvent::AsyncImportBackup(src) => self.import_backup_file(win, &src),
            UiEvent::FileDropped(path) => self.handle_dropped_file(win, path),
            UiEvent::FileHover(hovered) => {
                win.global::<ShellState>().set_drop_hover(hovered);
                win.global::<super::OpticalState>()
                    .set_drag_portal_active(hovered);
                self.motion.set_dragging(hovered);
                if hovered {
                    self.wake_ui();
                }
            }
            UiEvent::WindowOccluded(occ) => {
                self.window_occluded = occ;
                if !occ {
                    self.dirty.set(DirtyFlags::ALL_CHARTS);
                    self.sync_dirty(win);
                    self.step_motion_and_gpu(win, false);
                }
            }
            UiEvent::WindowMinimized(is_min) => {
                let prev = self.window_minimized;
                self.window_minimized = is_min;
                if prev && !is_min {
                    self.dirty.set(DirtyFlags::ALL_CHARTS);
                    self.sync_dirty(win);
                    self.step_motion_and_gpu(win, false);
                }
            }
            UiEvent::WindowResized => {
                self.capture_window_geometry(win);
                self.dirty.set(DirtyFlags::ALL_CHARTS);
                self.sync_dirty(win);
                self.step_motion_and_gpu(win, false);
                if self.gpu_shared.lock().map(|g| g.active_gpu).unwrap_or(false) {
                    win.window().request_redraw();
                }
            }
            UiEvent::WindowMoved => {
                self.capture_window_geometry(win);
            }
            UiEvent::GraphProbeDone(info) => {
                if self.quitting || !self.engine_state.is_live() {
                    return;
                }
                if info.connected_apps != self.connected_apps {
                    self.connected_apps = info.connected_apps;
                    self.sync_signal_chain_idle();
                    self.dirty.set(DirtyFlags::STATUS | DirtyFlags::COACH | DirtyFlags::STATUS_SNAP);
                }
                if info.duplicate_n3k0 {
                    self.log_warn(
                        "Detected duplicate N3K0 virtual mic nodes in PipeWire graph".into(),
                    );
                }
                if info.aec_bad_mon && !self.aec_bad_mon_warned {
                    self.aec_bad_mon_warned = true;
                    let msg =
                        "AEC monitor reference routed to virtual sink — check System -> Hear myself on";
                    self.log_warn(msg.into());
                    self.push_toast(win, msg, ToastTone::Amber, 4500);
                }
            }
        }
        if !self.quitting {
            self.commit(win);
        }
    }

    // ========================================================================
    // Ecosystem Integrations Startup / Shutdown
    // ========================================================================

    pub fn start_integrations(&mut self, win: &MainWindow) {
        if self.demo_mode {
            return;
        }
        let status_snap = self.hub.status_snap.clone();
        let status_provider: crate::integrations::StatusProvider = Arc::new(move || {
            status_snap
                .lock()
                .map(|g| g.clone())
                .unwrap_or_else(|_| json!({ "version": VERSION, "live": false }))
        });

        let tx_cmd = self.ui_tx.clone();
        let wake_cmd = self.ui_wake.clone();
        let shutting_down = self.shutting_down.clone();
        let cmd_dispatcher: crate::integrations::CommandDispatcher = Arc::new(move |cmd: String| {
            if shutting_down.load(Ordering::Acquire) {
                return (false, "shutting down".into());
            }
            let (reply_tx, reply_rx) = mpsc::sync_channel::<(bool, String)>(1);
            if tx_cmd
                .send(UiEvent::ControlCmd {
                    cmd,
                    reply: reply_tx,
                })
                .is_err()
            {
                return (false, "controller unavailable".into());
            }
            wake_cmd();
            let deadline = Instant::now() + Duration::from_millis(800);
            loop {
                if shutting_down.load(Ordering::Acquire) {
                    return (false, "shutting down".into());
                }
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return (false, "timeout".into());
                }
                match reply_rx.recv_timeout(rem.min(Duration::from_millis(25))) {
                    Ok(res) => return res,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        return (false, "shutting down".into());
                    }
                }
            }
        });

        if let Ok(ipc) = LocalIpcServer::start(status_provider.clone(), cmd_dispatcher.clone()) {
            self.hub.ipc_server = Some(ipc);
        }

        self.hub.api_server = Some(LocalApiServer::new(status_provider, cmd_dispatcher));
        if self.cfg.ws_enable {
            let port = self.cfg.ws_port;
            self.toggle_api(win, true, port);
        }

        let tx_osc = self.ui_tx.clone();
        let wake_osc = self.ui_wake.clone();
        let osc_inflight = self.hub.osc_inflight.clone();
        let osc_cb: crate::integrations::OscCallback = Arc::new(move |addr, args| {
            let prev = osc_inflight.fetch_add(1, Ordering::AcqRel);
            if prev >= 64 {
                osc_inflight.fetch_sub(1, Ordering::AcqRel);
                return;
            }
            if tx_osc.send(UiEvent::Osc { addr, args }).is_err() {
                osc_inflight.fetch_sub(1, Ordering::AcqRel);
                return;
            }
            wake_osc();
        });
        self.hub.osc_listener = Some(VrchatOscListener::new(osc_cb));
        if self.cfg.osc_enable {
            let port = self.cfg.osc_port;
            self.toggle_osc(win, true, port);
        }

        if self.cfg.tray {
            self.start_tray();
        }
        if self.cfg.global_hotkeys {
            self.start_hotkeys();
            if self.hub.hotkeys.is_none() {
                self.cfg.global_hotkeys = false;
                win.global::<SystemState>().set_global_hotkeys(false);
            }
        }
        self.refresh_status_snapshot();
    }

    pub fn toggle_api(&mut self, win: &MainWindow, on: bool, port: u16) {
        self.cfg.ws_enable = on;
        self.cfg.ws_port = port;
        let sys = win.global::<SystemState>();
        if let Some(ref mut api) = self.hub.api_server {
            if on {
                if api.start(port) {
                    let bound = api.port();
                    self.cfg.ws_port = bound;
                    sys.set_api_port(bound as i32);
                    self.refresh_status_snapshot();
                    self.push_toast(
                        win,
                        &format!("Local HTTP API & OBS Overlay active on 127.0.0.1:{bound}"),
                        ToastTone::Green,
                        3000,
                    );
                } else if api.port() > 0 {
                    let keep = api.port();
                    self.cfg.ws_enable = true;
                    self.cfg.ws_port = keep;
                    sys.set_api_port(keep as i32);
                    self.push_toast(
                        win,
                        &format!("Port {port} busy — keeping active port {keep}"),
                        ToastTone::Amber,
                        3500,
                    );
                } else {
                    self.cfg.ws_enable = false;
                    sys.set_api_enable(false);
                    self.push_toast(
                        win,
                        &format!("Could not bind port {port}"),
                        ToastTone::Amber,
                        3500,
                    );
                }
            } else {
                api.stop();
            }
        }
        self.mark_dirty();
    }

    pub fn toggle_osc(&mut self, win: &MainWindow, on: bool, port: u16) {
        self.cfg.osc_enable = on;
        self.cfg.osc_port = port;
        let sys = win.global::<SystemState>();
        if let Some(ref mut osc) = self.hub.osc_listener {
            if on {
                if osc.start(port) {
                    let bound = osc.port();
                    self.cfg.osc_port = bound;
                    sys.set_osc_port(bound as i32);
                    self.push_toast(
                        win,
                        &format!("VRChat OSC listening on UDP 127.0.0.1:{bound}"),
                        ToastTone::Green,
                        3000,
                    );
                } else if osc.port() > 0 {
                    let keep = osc.port();
                    self.cfg.osc_enable = true;
                    self.cfg.osc_port = keep;
                    sys.set_osc_port(keep as i32);
                    self.push_toast(
                        win,
                        &format!("OSC port {port} busy — keeping active port {keep}"),
                        ToastTone::Amber,
                        3500,
                    );
                } else {
                    self.cfg.osc_enable = false;
                    sys.set_osc_enable(false);
                    self.push_toast(
                        win,
                        &format!("Could not bind OSC UDP port {port}"),
                        ToastTone::Amber,
                        3500,
                    );
                }
            } else {
                osc.stop();
            }
        }
        self.mark_dirty();
    }

    pub fn start_tray(&mut self) {
        if self.hub.tray.is_some() || self.demo_mode {
            return;
        }
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        let cb = Arc::new(move |action: TrayAction| {
            let _ = tx.send(UiEvent::Tray(action));
            wake();
        });
        let init = TrayState {
            live: self.engine_state.is_live(),
            bypass: self.bypass,
            muted: self.muted,
            monitor: self.cfg.mon_enable,
            masc: self.cfg.voice_mode == MODE_MASC,
            hud_visible: self.hud_is_open(),
            preset: self.active_preset_display_name(),
            error: self.engine_state == EngineState::Error,
        };
        if let Ok(tr) = SystemTrayController::start(init, cb) {
            self.hub.tray = Some(tr);
        }
    }

    pub fn start_hotkeys(&mut self) {
        if self.hub.hotkeys.is_some() || self.demo_mode {
            return;
        }
        let tx = self.ui_tx.clone();
        let wake = self.ui_wake.clone();
        let cb = Arc::new(move |act: HotkeyAction| {
            let _ = tx.send(UiEvent::Hotkey(act));
            wake();
        });
        self.hub.hotkeys = GlobalHotkeyManager::start_with_bindings(&self.cfg.hotkeys, cb);
    }

    pub fn shutdown(&mut self, win: &MainWindow) {
        if self.quitting {
            return;
        }
        self.capture_window_geometry(win);
        self.quitting = true;
        self.shutting_down.store(true, Ordering::Release);
        self.lab.offline_cancel.store(1, Ordering::Release);
        if let Some(ref dl) = self.persona_lib.downloader {
            dl.cancel();
        }
        if let Some(ref vb) = self.devices.vbcable_installer {
            vb.cancel();
        }
        self.player.stop();
        self.cancel_reconnect(win, false);
        if self.lab.recording_active {
            self.cancel_recording(win);
        }
        if self.persona_lib.ref_rec_active {
            self.cancel_self_ref_capture(win);
        }
        if self.coach.active {
            self.finish_coach_session(win);
        }

        if let Some(host) = self.engine.take() {
            host.stop_shared();
        }
        if let Some(w) = self.worker.take() {
            w.shutdown();
        }
        self.aec.close();
        if !self.demo_mode {
            self.restore_default_source_if_needed();
            if !IS_WIN {
                let fallback = if !self.cfg.prev_default_source.is_empty()
                    && !is_own_virtual_mic(&self.cfg.prev_default_source)
                {
                    self.cfg.prev_default_source.clone()
                } else {
                    self.devices.sources
                        .first()
                        .map(|d| d.name.clone())
                        .unwrap_or_default()
                };
                if detach_virtual_clients(&fallback) > 0 {
                    thread::sleep(Duration::from_millis(200));
                }
            }
            self.vmic.close();
        }

        if let Some(mut h) = self.hub.hotkeys.take() {
            h.stop();
        }
        if let Some(mut tr) = self.hub.tray.take() {
            tr.stop();
        }
        if let Some(mut osc) = self.hub.osc_listener.take() {
            osc.stop();
        }
        if let Some(mut api) = self.hub.api_server.take() {
            api.stop();
        }
        if let Some(mut ipc) = self.hub.ipc_server.take() {
            ipc.stop();
        }
        self.pending_win.create_hud = false;
        if let Some(hud) = self.hud_win.take() {
            self.pending_win.queue_hide_hud(hud);
        }
        self.hud_clickthrough_dirty = false;
        self.flush_save(true);
        if let Some(mut dl) = self.persona_lib.downloader.take() {
            dl.join();
        }
        if let Some(mut vb) = self.devices.vbcable_installer.take() {
            vb.join();
        }
        if let Some(h) = self.lab.offline_handle.take() {
            let _ = h.join();
        }
    }
}
