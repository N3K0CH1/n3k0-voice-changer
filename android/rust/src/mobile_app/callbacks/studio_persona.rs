// SPDX-License-Identifier: GPL-3.0-or-later
//! Slint callbacks for `MobileStudio` and `MobilePersona`.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;

use slint::ComponentHandle;

use crate::charts::EQ_BANDS;
use crate::config::DENOISE_GTCRN;
use crate::domain::rvc::find_sibling_index;
use crate::engine_ffi::ParamId;
use crate::jni_bridge;
use crate::{MobilePersona, MobileShell, MobileStage, MobileStudio, MobileWindow};

use super::super::state::MobileCtrl;

pub(crate) fn wire(win: &MobileWindow, ctrl: &Rc<RefCell<MobileCtrl>>) {
    // ── MobileStudio ─────────────────────────────────────────────────────
    {
        let su = win.global::<MobileStudio>();

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        su.on_set_param(move |key, val| {
            let mut s = c.borrow_mut();
            let pkey = if key.as_str() == "gate_db" {
                "gate"
            } else {
                key.as_str()
            };
            s.cfg.set_param(pkey, val as f64);
            let clamped = s.cfg.get_param(pkey);
            s.eq_chart.gains = [s.cfg.body, s.cfg.eq_pres, s.cfg.eq_sib, s.cfg.eq_air];
            s.mark_charts_dirty();
            if let Some(id) = ParamId::from_key(pkey) {
                s.send_param(id, clamped);
            }
            if let Some(win) = w.upgrade() {
                let sg = win.global::<MobileStudio>();
                match pkey {
                    "body" => sg.set_body(s.cfg.body as f32),
                    "eq_pres" => sg.set_eq_pres(s.cfg.eq_pres as f32),
                    "eq_sib" => sg.set_eq_sib(s.cfg.eq_sib as f32),
                    "eq_air" => sg.set_eq_air(s.cfg.eq_air as f32),
                    "breath" => sg.set_breath(s.cfg.breath as f32),
                    "light" => sg.set_light(s.cfg.light as f32),
                    "fric" => sg.set_fric(s.cfg.fric as f32),
                    "denoise" => {
                        sg.set_denoise(s.cfg.denoise as f32);
                        let dmode = if s.cfg.denoise <= 0.01 {
                            0
                        } else if s.cfg.denoise_mode == DENOISE_GTCRN {
                            2
                        } else {
                            1
                        };
                        win.global::<MobileStage>().set_denoise_mode(dmode);
                    }
                    "gate" => sg.set_gate_db(s.cfg.gate as f32),
                    "comp" => sg.set_comp(s.cfg.comp as f32),
                    _ => {}
                }
            }
            s.mark_cfg_dirty();
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        su.on_set_bool_param(move |key, b| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                match key.as_str() {
                    "auto_gate" => {
                        s.cfg.auto_gate = b;
                        s.send_param(ParamId::AutoGate, if b { 1.0 } else { 0.0 });
                    }
                    "auto_level" => {
                        s.cfg.auto_level = b;
                        s.send_param(ParamId::AutoLevel, if b { 1.0 } else { 0.0 });
                    }
                    "neural_polish" => {
                        s.cfg.neural_polish = b;
                        if b && s.cfg.rvc_enable {
                            // Enforce FlashSR <-> Persona mutual exclusion and free RVC ONNX RAM!
                            s.cfg.rvc_enable = false;
                            if let Some(ref tr) = s.transport {
                                tr.rvc_unload();
                            }
                            s.send_param(ParamId::RvcEnable, 0.0);
                            s.send_param(ParamId::TargetHz, s.cfg.effective_engine_target_hz());
                        }
                        let eff = b && !s.bt_sco_active && !s.thermal_stepped_down;
                        s.send_param(ParamId::NeuralPolish, if eff { 1.0 } else { 0.0 });
                        s.sync_pitch_chart_target();
                        s.sync_foreground_notification();
                    }
                    "low_latency" => {
                        let changed = s.cfg.low_latency != b;
                        s.cfg.low_latency = b;
                        if changed && s.live {
                            // Restart live transport so low-latency buffer frame size takes effect immediately!
                            s.restart_live_preserving_coach(&win);
                        }
                    }
                    _ => {}
                }
                s.mark_cfg_dirty();
                s.sync_shell(&win);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        su.on_eq_pointer_down(move |nx, ny| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let ew = win.get_studio_eq_w().max(260.0);
                let eh = win.get_studio_eq_h().max(120.0);
                let hit = s.eq_chart.hit_node(nx * ew, ny * eh, ew, eh);
                s.eq_chart.drag_idx = hit;
                win.global::<MobileShell>().set_slider_dragging(hit >= 0);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        su.on_eq_pointer_move(move |_nx, ny| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let band = s.eq_chart.drag_idx;
                if (0..4).contains(&band) {
                    let eh = win.get_studio_eq_h().max(120.0);
                    let spec = &EQ_BANDS[band as usize];
                    let g = (s.eq_chart.y_to_db(ny * eh, eh) * 2.0).round() / 2.0;
                    let g = g.clamp(spec.lo, spec.hi);
                    s.eq_chart.gains[band as usize] = g;
                    let sg = win.global::<MobileStudio>();
                    let (id, lbl) = match band {
                        0 => {
                            s.cfg.body = g;
                            sg.set_body(g as f32);
                            (ParamId::Body, format!("Warmth {:+.1} dB", g))
                        }
                        1 => {
                            s.cfg.eq_pres = g;
                            sg.set_eq_pres(g as f32);
                            (ParamId::EqPres, format!("Presence {:+.1} dB", g))
                        }
                        2 => {
                            s.cfg.eq_sib = g;
                            sg.set_eq_sib(g as f32);
                            (ParamId::EqSib, format!("De-Ess {:+.1} dB", g))
                        }
                        _ => {
                            s.cfg.eq_air = g;
                            sg.set_eq_air(g as f32);
                            (ParamId::EqAir, format!("Air {:+.1} dB", g))
                        }
                    };
                    s.send_param(id, g);
                    sg.set_active_eq_hint(lbl.into());
                    s.mark_cfg_dirty();
                }
            }
        });

        let c = Rc::clone(ctrl);
        su.on_eq_pointer_up(move || {
            let mut s = c.borrow_mut();
            s.eq_chart.drag_idx = -1;
            s.mark_charts_dirty();
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        su.on_reset_eq(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.body = 0.0;
                s.cfg.eq_pres = 0.0;
                s.cfg.eq_sib = 0.0;
                s.cfg.eq_air = 0.0;
                s.eq_chart.gains = [0.0; 4];
                s.mark_charts_dirty();
                s.push_all_params_to_engine();
                s.mark_cfg_dirty();
                s.sync_shell(&win);
            }
        });
    }

    // ── MobilePersona ────────────────────────────────────────────────────
    {
        let pe = win.global::<MobilePersona>();
        pe.on_import_onnx(|| jni_bridge::pick_file("onnx"));
        pe.on_import_index(|| jni_bridge::pick_file("index"));
        pe.on_download_contentvec(jni_bridge::download_contentvec);
        pe.on_cancel_contentvec_download(jni_bridge::cancel_contentvec_download);

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        pe.on_select_voice(move |path| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let pstr = path.to_string();
                let sibling_idx = find_sibling_index(Path::new(&pstr));
                s.cfg.rvc_voice_path = pstr;
                s.cfg.rvc_index_path = sibling_idx
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if s.resolve_contentvec_path().is_none() {
                    s.cfg.rvc_enable = false;
                    s.sync_pitch_chart_target();
                    s.mark_cfg_dirty();
                    s.sync_shell(&win);
                    s.show_toast(
                        &win,
                        "warn",
                        "Voice selected — tap Download ContentVec v2 above to activate Persona Mode",
                    );
                    return;
                }
                // Enforce FlashSR <-> Persona mutual exclusion & clear desktop-only neural flags
                s.cfg.neural_polish = false;
                s.cfg.pcnsf_enable = false;
                s.cfg.meanvc_enable = false;
                s.cfg.seedvc_enable = false;
                s.cfg.rvc_enable = true;
                s.sync_pitch_chart_target();
                if let Some(ref tr) = s.transport {
                    tr.set_param_id(ParamId::NeuralPolish, 0.0);
                    tr.set_param_id(
                        ParamId::RvcEnable,
                        if !s.thermal_stepped_down { 1.0 } else { 0.0 },
                    );
                    tr.set_param_id(ParamId::TargetHz, s.cfg.effective_engine_target_hz());
                }
                if !s.thermal_stepped_down {
                    s.load_rvc_into_transport();
                } else {
                    s.show_toast(
                        &win,
                        "warn",
                        "Voice selected — paused while thermal protection is active",
                    );
                }
                s.mark_cfg_dirty();
                s.sync_shell(&win);
                s.sync_foreground_notification();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        pe.on_delete_voice(move |path| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let pstr = path.to_string();
                let was_active = s.cfg.rvc_voice_path == pstr;
                if was_active {
                    s.cfg.rvc_enable = false;
                    s.cfg.rvc_voice_path.clear();
                    s.cfg.rvc_index_path.clear();
                    s.sync_pitch_chart_target();
                    if let Some(ref tr) = s.transport {
                        tr.set_param_id(ParamId::RvcEnable, 0.0);
                        tr.set_param_id(ParamId::TargetHz, s.cfg.effective_engine_target_hz());
                        tr.rvc_unload();
                    }
                }
                let deleted = jni_bridge::delete_rvc_voice(&pstr)
                    || std::fs::remove_file(&pstr).is_ok();
                s.mark_cfg_dirty();
                s.sync_shell(&win);
                s.sync_foreground_notification();
                if deleted {
                    s.show_toast(&win, "info", "Removed Persona voice model");
                } else {
                    s.show_toast(&win, "warn", "Could not delete voice model file");
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        pe.on_unload_voice(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.rvc_enable = false;
                s.cfg.rvc_voice_path.clear();
                s.cfg.rvc_index_path.clear();
                s.sync_pitch_chart_target();
                if let Some(ref tr) = s.transport {
                    tr.set_param_id(ParamId::RvcEnable, 0.0);
                    tr.set_param_id(ParamId::TargetHz, s.cfg.effective_engine_target_hz());
                    tr.rvc_unload();
                }
                s.mark_cfg_dirty();
                s.sync_shell(&win);
                s.sync_foreground_notification();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        pe.on_set_ep_pref(move |ep| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.rvc_ep = ep.clamp(0, 2);
                s.send_param(ParamId::RvcEp, s.cfg.rvc_ep as f64);
                // Reload active RVC session so the new ONNX Execution Provider takes effect live!
                if s.live
                    && s.cfg.rvc_enable
                    && !s.thermal_stepped_down
                    && !s.cfg.rvc_voice_path.is_empty()
                {
                    s.load_rvc_into_transport();
                }
                s.mark_cfg_dirty();
                s.sync_shell(&win);
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        pe.on_set_rvc_param(move |key, val| {
            let mut s = c.borrow_mut();
            let v = val as f64;
            match key.as_str() {
                "rvc_pitch_st" => s.cfg.rvc_pitch_st = v.clamp(-24.0, 24.0),
                "rvc_target_hz" => {
                    s.cfg.rvc_target_hz = v.clamp(80.0, 320.0);
                    s.sync_pitch_chart_target();
                    s.send_param(ParamId::TargetHz, s.cfg.effective_engine_target_hz());
                }
                "rvc_index_rate" => s.cfg.rvc_index_rate = v.clamp(0.0, 1.0),
                "rvc_protect" => s.cfg.rvc_protect = v.clamp(0.0, 0.5),
                "rvc_rms_mix" => s.cfg.rvc_rms_mix = v.clamp(0.0, 1.0),
                _ => {}
            }
            if let Some(id) = ParamId::from_key(key.as_str()) {
                let eff = match key.as_str() {
                    "rvc_pitch_st" => s.cfg.rvc_pitch_st,
                    "rvc_index_rate" => s.cfg.rvc_index_rate,
                    "rvc_protect" => s.cfg.rvc_protect,
                    "rvc_rms_mix" => s.cfg.rvc_rms_mix,
                    _ => v,
                };
                s.send_param(id, eff);
            }
            if let Some(win) = w.upgrade() {
                let pg = win.global::<MobilePersona>();
                match key.as_str() {
                    "rvc_pitch_st" => pg.set_rvc_pitch_st(s.cfg.rvc_pitch_st as f32),
                    "rvc_target_hz" => pg.set_rvc_target_hz(s.cfg.rvc_target_hz as f32),
                    "rvc_index_rate" => pg.set_rvc_index_rate(s.cfg.rvc_index_rate as f32),
                    "rvc_protect" => pg.set_rvc_protect(s.cfg.rvc_protect as f32),
                    "rvc_rms_mix" => pg.set_rvc_rms_mix(s.cfg.rvc_rms_mix as f32),
                    _ => {}
                }
            }
            s.mark_cfg_dirty();
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        pe.on_set_rvc_auto_pitch(move |b| {
            let mut s = c.borrow_mut();
            s.cfg.rvc_auto_pitch = b;
            s.sync_pitch_chart_target();
            s.send_param(ParamId::RvcAutoPitch, if b { 1.0 } else { 0.0 });
            s.send_param(ParamId::TargetHz, s.cfg.effective_engine_target_hz());
            if let Some(win) = w.upgrade() {
                win.global::<MobilePersona>().set_rvc_auto_pitch(b);
            }
            s.mark_cfg_dirty();
        });
    }
}
