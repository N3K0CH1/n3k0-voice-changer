// SPDX-License-Identifier: GPL-3.0-or-later
//! Modular Android Slint 1.19 Mobile Studio Controller.
//! Drives all 5 Vocal Prism workspaces, OpenGL ES 3.0 3-layer shader pipeline (with automatic
//! tiny-skia fallback & 0 FPS background pause), `LocalEngineTransport` (Tier 0) +
//! `BridgeEngineTransport` (Tier 1 Built-in Wireless ADB & Tier 2 Shizuku), Voice Coach,
//! Guided Calibration, Test Lab + async offline transform + Voice-Note Share, Bluetooth SCO
//! smart FlashSR pause, and Thermal throttling protection.

mod callbacks;
mod engine;
mod optical_charts;
mod platform_events;
mod state;
mod telemetry;
mod ui_sync;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use slint::ComponentHandle;

use crate::engine_ffi::sample_stop;
use crate::gpu_renderer::attach_gpu_renderer_with_wake;
use crate::jni_bridge::{self, PlatformEvent};
use crate::{MobileShell, MobileWindow};

pub(crate) use state::{BackMirror, MobileCtrl, TimerRate, OFFLINE_DONE_FLAG};

pub fn run_mobile_app() {
    let win = match MobileWindow::new() {
        Ok(w) => w,
        Err(e) => {
            log::error!("MobileWindow::new failed: {e}");
            return;
        }
    };

    let (ev_tx, ev_rx) = mpsc::channel::<PlatformEvent>();
    jni_bridge::set_event_sender(ev_tx);

    let back_mirror = Arc::new(BackMirror::new());
    let ctrl = Rc::new(RefCell::new(MobileCtrl::new(Arc::clone(&back_mirror))));
    let gpu_shared = Arc::clone(&ctrl.borrow().gpu_shared);

    // Rebind fresh BorrowedOpenGLTexture handles immediately inside GPU wake callback!
    let weak_for_gpu = win.as_weak();
    let _ = attach_gpu_renderer_with_wake(
        win.window(),
        gpu_shared,
        Some(Arc::new(move || {
            let _ = weak_for_gpu.upgrade_in_event_loop(|w| {
                w.global::<MobileShell>().invoke_internal_wake();
                w.window().request_redraw();
            });
        })),
    );

    {
        let mut c = ctrl.borrow_mut();
        c.apply_theme(&win);
        c.restore_recreated_ui_state(&win);
        c.sync_shell(&win);
    }

    // Lock-free instant hardware Back handling (ZERO blocking on Android Main thread!)
    let weak_back = win.as_weak();
    let bm_check = Arc::clone(&back_mirror);
    jni_bridge::set_back_handler(move || {
        if !bm_check.will_consume_back() {
            return false;
        }
        let _ = weak_back.upgrade_in_event_loop(move |w| {
            let sh = w.global::<MobileShell>();
            sh.set_slider_dragging(false);
            if !sh.get_active_modal().is_empty() {
                sh.invoke_close_modal();
            } else if sh.get_focus_mode() {
                sh.invoke_set_focus_mode(false);
            } else if sh.get_active_tab() != 0 {
                sh.invoke_select_tab(0);
            }
        });
        true
    });

    callbacks::wire_all(&win, &ctrl);

    // Dynamic adaptive timer (16 ms active, 50 ms background live, STOPPED when paused+stopped!)
    let timer = Rc::new(slint::Timer::default());
    let ev_rx_rc = Rc::new(RefCell::new(ev_rx));

    let drain_and_tick = {
        let weak_tick = win.as_weak();
        let ctrl_tick = Rc::clone(&ctrl);
        let rx_tick = Rc::clone(&ev_rx_rc);
        let timer_tick = Rc::clone(&timer);
        Rc::new(move || {
            let Some(w) = weak_tick.upgrade() else {
                return;
            };
            {
                let mut c = ctrl_tick.borrow_mut();
                if let Some(flag) = OFFLINE_DONE_FLAG.get() {
                    if c.offline_busy && flag.load(Ordering::Acquire) {
                        c.offline_busy = false;
                        c.toast_until = Some(Instant::now() + Duration::from_secs(4));
                    }
                }
                while let Ok(ev) = rx_tick.borrow().try_recv() {
                    c.handle_platform_event(&w, &ctrl_tick, ev);
                }
                c.tick(&w);
                let target_rate = c.desired_timer_rate();
                if target_rate != c.timer_rate {
                    c.timer_rate = target_rate;
                    match target_rate {
                        TimerRate::Stopped => timer_tick.stop(),
                        TimerRate::BgLive => timer_tick.set_interval(Duration::from_millis(50)),
                        TimerRate::Active => timer_tick.set_interval(Duration::from_millis(16)),
                    }
                }
            }
        })
    };

    // Wake callback invoked by Kotlin JNI events so a stopped idle timer wakes immediately!
    let weak_wake = win.as_weak();
    let wake_queued = Arc::new(AtomicBool::new(false));
    let wake_flag = Arc::clone(&wake_queued);
    jni_bridge::set_event_wake(move || {
        if wake_flag.swap(true, Ordering::AcqRel) {
            return;
        }
        let wf = Arc::clone(&wake_flag);
        let _ = weak_wake.upgrade_in_event_loop(move |w| {
            wf.store(false, Ordering::Release);
            w.global::<MobileShell>().invoke_internal_wake();
        });
    });

    let tick_fn = Rc::clone(&drain_and_tick);
    ctrl.borrow_mut().timer_rate = TimerRate::Active;
    timer.start(slint::TimerMode::Repeated, Duration::from_millis(16), move || {
        tick_fn();
    });

    // Dedicated internal wakeup: rebinds fresh GL textures, drains events, arms toast expiry,
    // and restarts a stopped idle timer cleanly!
    {
        let sh = win.global::<MobileShell>();
        let w = win.as_weak();
        let c = Rc::clone(&ctrl);
        let t = Rc::clone(&timer);
        let tick_rearm = Rc::clone(&drain_and_tick);
        sh.on_internal_wake(move || {
            if let Some(win) = w.upgrade() {
                {
                    let mut s = c.borrow_mut();
                    s.rebind_gpu_textures_if_needed(&win);
                    if win.global::<MobileShell>().get_toast_visible() && s.toast_until.is_none() {
                        s.toast_until = Some(Instant::now() + Duration::from_secs(4));
                    }
                }
                tick_rearm();
                let desired = c.borrow().desired_timer_rate();
                if desired != TimerRate::Stopped && !t.running() {
                    let dur = if desired == TimerRate::Active {
                        Duration::from_millis(16)
                    } else {
                        Duration::from_millis(50)
                    };
                    let tf = Rc::clone(&tick_rearm);
                    t.start(slint::TimerMode::Repeated, dur, move || tf());
                    c.borrow_mut().timer_rate = desired;
                }
            }
        });

        let w = win.as_weak();
        let c = Rc::clone(&ctrl);
        sh.on_dismiss_toast(move || {
            if let Some(win) = w.upgrade() {
                win.global::<MobileShell>().set_toast_visible(false);
                c.borrow_mut().toast_until = None;
            }
        });
    }

    // Replay cached SafeInsets + probe Shizuku/Wireless Bridge now that EVENT_TX is live!
    jni_bridge::on_rust_ready();
    jni_bridge::probe_routing();

    let _ = win.run();

    // Clean up audio/bridge sessions, global handlers, join async saver & persist config synchronously on destroy.
    // When Android destroys the Activity on rotation or OS background reclamation while a UID 2000
    // Virtual Mic Bridge call is live, detach cleanly WITHOUT stopping the remote audio bridge or FGS!
    timer.stop();
    sample_stop();
    let preserve_bridge = jni_bridge::should_preserve_bridge_on_exit();
    let recreating = preserve_bridge || jni_bridge::is_activity_recreating_on_exit();
    {
        let mut c = ctrl.borrow_mut();
        if recreating {
            c.save_recreated_ui_state(&win);
        } else {
            state::clear_recreated_state();
        }
        if preserve_bridge {
            c.detach_bridge_for_recreate(&win);
        } else {
            c.stop_live(&win);
        }
    }
    jni_bridge::clear_back_handler();
    jni_bridge::clear_event_sender();
    ctrl.borrow_mut().flush_cfg_if_due(true);
    ctrl.borrow_mut().shutdown_cfg_saver();
    jni_bridge::mark_native_destroyed();
}
