// SPDX-License-Identifier: GPL-3.0-or-later
//! Slint callbacks for `MobileRouting` and `MobileAppearance`.

use std::cell::RefCell;
use std::rc::Rc;

use slint::ComponentHandle;

use crate::config::{
    decode_share_code, encode_share_code, export_full_profile, MODE_MASC, VERSION,
};
use crate::domain::share::{apply_preset_share_value, build_preset_share_payload};
use crate::engine_ffi::ParamId;
use crate::jni_bridge;
use crate::theme::parse_hex;
use crate::{MobileAppearance, MobileRouting, MobileWindow};

use super::super::state::MobileCtrl;

pub(crate) fn wire(win: &MobileWindow, ctrl: &Rc<RefCell<MobileCtrl>>) {
    // ── MobileRouting ────────────────────────────────────────────────────
    {
        let rt = win.global::<MobileRouting>();
        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        rt.on_start_wireless_wizard(move || {
            jni_bridge::start_wireless_wizard();
            if let Some(win) = w.upgrade() {
                c.borrow_mut().set_active_modal(&win, "routing_wizard");
            }
        });
        rt.on_open_wireless_settings(jni_bridge::open_wireless_settings);
        rt.on_submit_pairing_code(|code| jni_bridge::submit_pairing_code(code.as_str()));
        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        rt.on_reset_pairing(move || {
            jni_bridge::reset_wireless_pairing();
            if let Some(win) = w.upgrade() {
                c.borrow_mut().set_active_modal(&win, "routing_wizard");
            }
        });
        rt.on_attach_shizuku(jni_bridge::attach_shizuku);
        rt.on_reconnect_bridge(jni_bridge::reconnect_bridge);
        rt.on_disconnect_bridge(jni_bridge::disconnect_bridge);
        rt.on_set_boot_auto_start(jni_bridge::set_boot_auto_start);
        rt.on_set_all_apps_mode(jni_bridge::set_all_apps_mode);
        rt.on_toggle_target_app(|pkg| jni_bridge::toggle_target_app(pkg.as_str()));
        let w = win.as_weak();
        rt.on_run_self_test(move || {
            if let Some(win) = w.upgrade() {
                win.global::<MobileRouting>().set_self_test_running(true);
            }
            jni_bridge::run_self_test();
        });
        rt.on_toggle_floating_orb(jni_bridge::toggle_floating_orb);
        rt.on_open_battery_settings(jni_bridge::open_battery_settings);
        rt.on_probe_call_hal(jni_bridge::probe_call_hal);
        rt.on_set_call_mode_enabled(jni_bridge::set_call_mode_enabled);

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        rt.on_set_monitor_volume(move |v| {
            let mut s = c.borrow_mut();
            s.cfg.mon_gain = (v as f64).clamp(-30.0, 6.0);
            s.send_param(ParamId::MonGain, s.cfg.mon_gain);
            if let Some(win) = w.upgrade() {
                win.global::<MobileRouting>()
                    .set_monitor_volume(s.cfg.mon_gain as f32);
            }
            s.mark_cfg_dirty();
        });
    }

    // ── MobileAppearance ─────────────────────────────────────────────────
    {
        let ap = win.global::<MobileAppearance>();

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_set_surface(move |sf| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.surface_theme = sf.to_string();
                if !s.cfg.high_contrast {
                    s.cfg.theme_name = match sf.as_str() {
                        "porcelain" => "daylight".into(),
                        "oled" => "oled".into(),
                        _ => "midnight".into(),
                    };
                }
                s.apply_theme(&win);
                s.mark_cfg_dirty();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_set_spectrum(move |sp| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.energy_spectrum = sp.to_string();
                if sp.as_str() == "custom" {
                    s.cfg.high_contrast = false;
                    s.cfg.theme_name = "custom".into();
                }
                s.apply_theme(&win);
                s.mark_cfg_dirty();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_set_custom_accent(move |hex| {
            if let Some(win) = w.upgrade() {
                if parse_hex(hex.as_str()).is_none() {
                    return;
                }
                let mut s = c.borrow_mut();
                if s.cfg.voice_mode == MODE_MASC {
                    s.cfg.custom_accent_masc = hex.to_string();
                } else {
                    s.cfg.custom_accent_fem = hex.to_string();
                }
                s.cfg.energy_spectrum = "custom".into();
                s.cfg.high_contrast = false;
                s.cfg.theme_name = "custom".into();
                s.apply_theme(&win);
                s.mark_cfg_dirty();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_set_high_contrast(move |hc| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.high_contrast = hc;
                s.cfg.theme_name = if hc {
                    "high_contrast".into()
                } else if s.cfg.surface_theme == "porcelain" {
                    "daylight".into()
                } else if s.cfg.surface_theme == "oled" {
                    "oled".into()
                } else {
                    "midnight".into()
                };
                s.apply_theme(&win);
                s.mark_cfg_dirty();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_set_glow(move |gw| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                s.cfg.glow_intensity = gw.to_string();
                s.cfg.reduced_motion = gw.as_str() == "none";
                s.apply_theme(&win);
                s.mark_cfg_dirty();
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_export_profile(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let out = s.paths.config_dir.join("n3k0_backup.n3k0profile");
                if export_full_profile(&out, &s.cfg).is_ok() {
                    jni_bridge::share_file(&out.to_string_lossy(), "application/json");
                    s.show_toast(&win, "ok", "Exported .n3k0profile ready to share");
                }
            }
        });

        ap.on_import_profile(|| jni_bridge::pick_file("profile_import"));

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_copy_share_code(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let payload = build_preset_share_payload(&s.cfg, &s.cfg.preset);
                if let Ok(code) = encode_share_code(&payload) {
                    jni_bridge::copy_to_clipboard(&code);
                    s.show_toast(&win, "ok", "Copied n3k0:// preset share code!");
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_import_share_code(move |code| {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let Some(val) = decode_share_code(code.as_str()).filter(|v| v.is_object()) else {
                    s.show_toast(&win, "err", "Invalid n3k0:// share code");
                    return;
                };
                match apply_preset_share_value(&mut s.cfg, &val) {
                    Ok(label) => {
                        s.eq_chart.gains = [
                            s.cfg.body,
                            s.cfg.eq_pres,
                            s.cfg.eq_sib,
                            s.cfg.eq_air,
                        ];
                        s.sync_pitch_chart_target();
                        s.sync_coach_goal_for_voice_mode();
                        s.apply_theme(&win);
                        s.push_all_params_to_engine();
                        s.mark_cfg_dirty();
                        s.sync_shell(&win);
                        s.sync_foreground_notification();
                        win.global::<MobileAppearance>()
                            .set_share_code_input("".into());
                        s.show_toast(&win, "ok", &format!("Applied preset: {label}"));
                    }
                    Err(msg) => {
                        s.show_toast(&win, "err", msg);
                    }
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(ctrl);
        ap.on_share_diagnostics(move || {
            if let Some(win) = w.upgrade() {
                let mut s = c.borrow_mut();
                let diag = format!(
                    "N3K0 Voice Changer Android v{VERSION}\n\
                     Routing tier: {} (connected={}, shizuku={}, paired={}, write_secure={})\n\
                     Call HAL: probed={}, supported={}, enabled={}\n\
                     Live: {}, BT SCO 16kHz: {}, Thermal stepped down: {}\n\
                     Surface: {}, Spectrum: {}, HC: {}\n",
                    s.routing.detected_tier,
                    s.routing.bridge_connected,
                    s.routing.shizuku_running,
                    s.routing.wireless_paired,
                    s.routing.write_secure_granted,
                    s.routing.call_hal_probed,
                    s.routing.call_hal_supported,
                    s.routing.call_mode_enabled,
                    s.live,
                    s.bt_sco_active,
                    s.thermal_stepped_down,
                    s.cfg.surface_theme,
                    s.cfg.energy_spectrum,
                    s.cfg.high_contrast
                );
                let out = s.paths.config_dir.join("n3k0_android_diagnostics.txt");
                if std::fs::write(&out, diag).is_ok() {
                    jni_bridge::share_file(&out.to_string_lossy(), "text/plain");
                    s.show_toast(&win, "ok", "Sanitized diagnostics ready to share");
                }
            }
        });
    }
}
