//! Fast in-process interactive Slint UI integration suite using `MinimalSoftwareWindow`.
//! Wires real `callbacks::wire_callbacks` against a demo `StudioController` to verify:
//!   - Keyboard shortcuts (Space, 1/2/3, B, M, U, G, Escape)
//!   - Domain globals (`ShellState`, `StageState`, `StudioState`, `ModalState`, `FocusBus`, etc.)
//!   - Parameter changes, preset defaults, Undo/Redo, custom presets, Compact/Simple modes
//!   - Modal open/edit/apply/Escape lifecycle (Wizard, Diagnostics, Accent Picker, Save Preset)
//!   - Non-blank software rendering across all 6 workspaces, themes, Compact mode, and modals

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::{mpsc, Arc};

use n3k0_studio::app::state::{CliArgs, StudioController};
use n3k0_studio::app::{
    wire_callbacks, FocusBus, MainWindow, ModalState, OpticalState, ShellState, StageState,
    StudioState, SystemState,
};
use n3k0_studio::audio_sys::{EchoCancel, VirtualMic};
use n3k0_studio::config::{AppConfig, AppPaths};
use slint::platform::software_renderer::{MinimalSoftwareWindow, RepaintBufferType};
use slint::platform::{Key, PointerEventButton, WindowEvent};
use slint::{ComponentHandle, LogicalPosition, Model, PhysicalSize, SharedString};

struct InteractiveTestPlatform {
    window: Rc<MinimalSoftwareWindow>,
}

impl slint::platform::Platform for InteractiveTestPlatform {
    fn create_window_adapter(
        &self,
    ) -> Result<Rc<dyn slint::platform::WindowAdapter>, slint::PlatformError> {
        Ok(self.window.clone())
    }
}

fn press_key(sw_win: &MinimalSoftwareWindow, text: SharedString) {
    sw_win.dispatch_event(WindowEvent::KeyPressed { text: text.clone() });
    sw_win.dispatch_event(WindowEvent::KeyReleased { text });
    slint::platform::update_timers_and_animations();
}

fn click_at(sw_win: &MinimalSoftwareWindow, x: f32, y: f32) {
    let pos = LogicalPosition::new(x, y);
    sw_win.dispatch_event(WindowEvent::PointerMoved { position: pos });
    sw_win.dispatch_event(WindowEvent::PointerPressed {
        position: pos,
        button: PointerEventButton::Left,
    });
    sw_win.dispatch_event(WindowEvent::PointerReleased {
        position: pos,
        button: PointerEventButton::Left,
    });
    slint::platform::update_timers_and_animations();
}

fn render_and_assert_nonblank(
    sw_win: &MinimalSoftwareWindow,
    win: &MainWindow,
    ctrl: &Rc<RefCell<StudioController>>,
    w: u32,
    h: u32,
    tag: &str,
) {
    sw_win.set_size(PhysicalSize::new(w, h));
    win.window().set_size(PhysicalSize::new(w, h));
    let mut buf = vec![slint::Rgb8Pixel::new(0, 0, 0); (w * h) as usize];
    for _ in 0..2 {
        ctrl.borrow_mut().render_dirty_charts(win, true);
        slint::platform::update_timers_and_animations();
        sw_win.request_redraw();
        sw_win.draw_if_needed(|renderer| {
            renderer.render(&mut buf, w as usize);
        });
    }
    // Sample pixels and verify non-trivial visual rendering (not a blank or solid fill)
    let mut unique = HashSet::new();
    for px in buf.iter().step_by(17) {
        unique.insert((px.r, px.g, px.b));
        if unique.len() >= 120 {
            break;
        }
    }
    assert!(
        unique.len() >= 64,
        "{tag}: rendered frame appears blank/degenerate (only {} distinct sampled colors)",
        unique.len()
    );
}

#[test]
fn interactive_ui_callbacks_shortcuts_modals_and_all_views() {
    let sw_win = MinimalSoftwareWindow::new(RepaintBufferType::NewBuffer);
    slint::platform::set_platform(Box::new(InteractiveTestPlatform {
        window: sw_win.clone(),
    }))
    .expect("set interactive test platform");

    let test_dir = std::env::temp_dir().join(format!(
        "n3k0-ui-interactive-{}",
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
    wire_callbacks(&win, &ctrl);

    sw_win.set_size(PhysicalSize::new(1180, 744));
    win.window().set_size(PhysicalSize::new(1180, 744));

    {
        let mut s = ctrl.borrow_mut();
        s.sync_initial_static_labels(&win);
        s.apply_theme(&win);
        s.refresh_devices_sync(&win, false);
        s.seed_demo_data(&win);
    }
    sw_win.dispatch_event(WindowEvent::WindowActiveChanged(true));
    win.invoke_focus_shortcuts();
    slint::platform::update_timers_and_animations();

    // ---- 1. Keyboard shortcuts: Space (power), 1/2/3 (presets), G (mode), B/M/U (toggles)
    // Demo mode boots in Live state so charts animate immediately.
    assert_eq!(win.global::<StageState>().get_status_title().as_str(), "Live");
    press_key(&sw_win, SharedString::from(" "));
    assert_eq!(win.global::<StageState>().get_status_title().as_str(), "Ready");
    press_key(&sw_win, SharedString::from(" "));
    assert_eq!(win.global::<StageState>().get_status_title().as_str(), "Live");

    press_key(&sw_win, SharedString::from("1"));
    assert_eq!(win.global::<StageState>().get_preset_name().as_str(), "Light");
    press_key(&sw_win, SharedString::from("3"));
    assert_eq!(win.global::<StageState>().get_preset_name().as_str(), "Strong");
    press_key(&sw_win, SharedString::from("2"));
    assert_eq!(win.global::<StageState>().get_preset_name().as_str(), "Medium");

    assert_eq!(win.global::<ShellState>().get_voice_mode(), 0);
    press_key(&sw_win, SharedString::from("g"));
    assert_eq!(win.global::<ShellState>().get_voice_mode(), 1);
    assert_eq!(
        win.global::<ShellState>().get_app_subtitle().as_str(),
        "Masculine voice studio"
    );
    press_key(&sw_win, SharedString::from("g"));
    assert_eq!(win.global::<ShellState>().get_voice_mode(), 0);
    assert_eq!(
        win.global::<ShellState>().get_app_subtitle().as_str(),
        "Feminine voice studio"
    );

    assert!(!win.global::<ShellState>().get_bypassed());
    press_key(&sw_win, SharedString::from("b"));
    assert!(win.global::<ShellState>().get_bypassed());
    press_key(&sw_win, SharedString::from("b"));
    assert!(!win.global::<ShellState>().get_bypassed());

    assert!(!win.global::<ShellState>().get_monitor_on());
    press_key(&sw_win, SharedString::from("m"));
    assert!(win.global::<ShellState>().get_monitor_on());
    press_key(&sw_win, SharedString::from("m"));
    assert!(!win.global::<ShellState>().get_monitor_on());

    assert!(!win.global::<ShellState>().get_muted());
    press_key(&sw_win, SharedString::from("u"));
    assert!(win.global::<ShellState>().get_muted());
    press_key(&sw_win, SharedString::from("u"));
    assert!(!win.global::<ShellState>().get_muted());

    // ---- 2. Parameter mutation via `SliderParam`, modified pill & Undo/Redo round-trip
    let orig_formant = win.global::<StageState>().get_formant().value;
    win.global::<StageState>().invoke_param_changed("formant".into(), 1.31);
    let updated = win.global::<StageState>().get_formant();
    assert!((updated.value - 1.31).abs() < 0.005);
    assert_eq!(updated.text.as_str(), "1.31×");
    assert!(win.global::<StageState>().get_preset_modified());
    assert!(win.global::<ShellState>().get_can_undo());

    win.global::<ShellState>().invoke_undo_clicked();
    assert!((win.global::<StageState>().get_formant().value - orig_formant).abs() < 0.005);
    assert!(win.global::<ShellState>().get_can_redo());

    win.global::<ShellState>().invoke_redo_clicked();
    assert!((win.global::<StageState>().get_formant().value - 1.31).abs() < 0.005);

    // ---- 3. Custom preset save, selection & deletion + visual render & Escape on modal TextInputs
    win.global::<ShellState>().set_active_modal("save_preset".into());
    slint::platform::update_timers_and_animations();
    assert!(win.global::<FocusBus>().get_modal_open());
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "save_preset_modal");
    press_key(&sw_win, Key::Escape.into());
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "");
    assert!(!win.global::<FocusBus>().get_modal_open());

    win.global::<ShellState>().set_active_modal("share".into());
    slint::platform::update_timers_and_animations();
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "share_preset_modal");
    press_key(&sw_win, Key::Escape.into());
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "");

    win.global::<ShellState>().set_active_modal("save_preset".into());
    win.global::<ModalState>().invoke_save_custom_confirm("Studio Warm".into());
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "");
    assert_eq!(
        win.global::<StageState>().get_custom_preset_names().row_count(),
        1
    );
    assert!(win.global::<StageState>().get_has_custom_selected());
    win.global::<StageState>().invoke_delete_custom_clicked();
    assert_eq!(
        win.global::<StageState>().get_custom_preset_names().row_count(),
        0
    );
    assert!(!win.global::<StageState>().get_has_custom_selected());

    // ---- 4. Workspace navigation, Simple Mode & Compact Mode
    win.global::<ShellState>().invoke_switch_workspace(1);
    assert_eq!(win.global::<ShellState>().get_active_workspace(), 1);
    win.global::<ShellState>().invoke_toggle_simple();
    assert!(win.global::<ShellState>().get_simple_mode());
    // Simple Mode forces away from Studio/Coach back to Stage
    assert_eq!(win.global::<ShellState>().get_active_workspace(), 0);
    // Explicitly switching to Studio auto-exits Simple Mode
    win.global::<ShellState>().invoke_switch_workspace(1);
    assert!(!win.global::<ShellState>().get_simple_mode());
    assert_eq!(win.global::<ShellState>().get_active_workspace(), 1);

    win.global::<ShellState>().invoke_toggle_compact();
    assert!(win.global::<ShellState>().get_compact_mode());
    assert_eq!(win.global::<ShellState>().get_active_workspace(), 0);
    win.global::<ShellState>().invoke_toggle_compact();
    assert!(!win.global::<ShellState>().get_compact_mode());

    // ---- 5. Modal lifecycles (Wizard, Diagnostics, Accent Picker) + Escape dismissal
    win.global::<SystemState>().invoke_open_wizard_clicked();
    slint::platform::update_timers_and_animations();
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "wizard");
    assert!(win.global::<FocusBus>().get_modal_open());
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "wizard_modal");
    press_key(&sw_win, Key::Escape.into());
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "");
    assert!(!win.global::<FocusBus>().get_modal_open());

    win.global::<SystemState>().invoke_open_diagnostics_clicked();
    slint::platform::update_timers_and_animations();
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "diag");
    assert!(!win.global::<ModalState>().get_diag_report().is_empty());
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "diag_modal");
    press_key(&sw_win, Key::Escape.into());
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "");

    win.global::<SystemState>().invoke_pick_accent_clicked(0);
    slint::platform::update_timers_and_animations();
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "accent");
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "accent_picker_modal");
    // Auto-focused hex TextInput must dismiss cleanly via Escape
    press_key(&sw_win, Key::Escape.into());
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "");
    win.global::<SystemState>().invoke_pick_accent_clicked(0);
    slint::platform::update_timers_and_animations();
    win.global::<ModalState>().invoke_accent_hex_edited("#ec4899".into());
    win.global::<ModalState>().invoke_accent_apply();
    slint::platform::update_timers_and_animations();
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "");
    assert_eq!(
        win.global::<SystemState>().get_theme_idx(),
        // "custom" is the last entry in THEME_CHOICES
        (win.global::<SystemState>().get_theme_labels().row_count() as i32) - 1
    );

    // ---- 5b. Real pointer hit-testing on sidebar rail + Tab keyboard navigation
    win.global::<ShellState>().invoke_switch_workspace(0);
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "before_rail_click");
    // Sidebar rail is x=0..82 below 54px top bar: Stage item ~y=64..118, Studio item ~y=124..178
    click_at(&sw_win, 41.0, 150.0);
    assert_eq!(
        win.global::<ShellState>().get_active_workspace(),
        1,
        "pointer click on Studio rail item must switch active_workspace to 1"
    );
    click_at(&sw_win, 41.0, 90.0);
    assert_eq!(
        win.global::<ShellState>().get_active_workspace(),
        0,
        "pointer click on Stage rail item must switch active_workspace back to 0"
    );
    // Exercise Tab focus traversal without trapping or panicking
    for _ in 0..8 {
        press_key(&sw_win, Key::Tab.into());
    }
    win.invoke_focus_shortcuts();

    // ---- 6. Crisp software rendering across all 6 workspaces, themes & Compact + Calib modal
    let views: &[(i32, i32, bool, &str)] = &[
        (0, 0, false, "stage_midnight"),
        (1, 3, false, "studio_daylight"),
        (2, 0, false, "persona_midnight"),
        (3, 1, false, "coach_oled"),
        (4, 2, false, "lab_abyss"),
        (5, 0, false, "system_midnight"),
        (0, 4, true, "compact_high_contrast"),
    ];
    for &(ws, theme_idx, compact, tag) in views {
        win.global::<SystemState>().invoke_theme_selected(theme_idx);
        if win.global::<ShellState>().get_compact_mode() != compact {
            win.global::<ShellState>().invoke_toggle_compact();
        }
        if !compact {
            win.global::<ShellState>().invoke_switch_workspace(ws);
        }
        let (w, h) = if compact { (450, 720) } else { (1180, 744) };
        render_and_assert_nonblank(&sw_win, &win, &ctrl, w, h, tag);
    }

    // Calibration modal in compact layout
    win.global::<StageState>().invoke_calibrate_clicked();
    slint::platform::update_timers_and_animations();
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "calib");
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 450, 720, "calib_modal_compact");
    press_key(&sw_win, Key::Escape.into());
    assert_eq!(win.global::<ShellState>().get_active_modal().as_str(), "");

    // Engine mode switch snapshot + Undo/Redo regression (Hybrid enables PC-NSF when installed, else FlashSR)
    win.global::<ShellState>().invoke_toggle_compact();
    win.global::<ShellState>().invoke_engine_mode_selected(1);
    let hybrid_on = |c: &StudioController| c.cfg.neural_polish || c.cfg.pcnsf_enable;
    assert!(hybrid_on(&ctrl.borrow()), "engine_mode_selected(1) should enable Hybrid (PC-NSF or FlashSR)");
    assert!(win.global::<ShellState>().get_can_undo(), "engine mode switch must record undo snapshot");
    win.global::<ShellState>().invoke_undo_clicked();
    assert!(!hybrid_on(&ctrl.borrow()), "undo should restore Hybrid off");
    win.global::<ShellState>().invoke_redo_clicked();
    assert!(hybrid_on(&ctrl.borrow()), "redo should restore Hybrid on");

    // ---- 7. Optical Kinetic v5.0+ flows: F (Focus Mode), H (Horizon), Ctrl+K, Ctrl+T, Appearance Studio & Vocal Sky
    win.invoke_focus_shortcuts();
    slint::platform::update_timers_and_animations();

    // `F` enters Focus Aquarium Mode; Escape exits back to Stage
    assert!(!win.global::<OpticalState>().get_focus_mode());
    press_key(&sw_win, SharedString::from("f"));
    assert!(win.global::<OpticalState>().get_focus_mode(), "`F` must toggle Focus Aquarium Mode on");
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "focus_aquarium_mode");
    press_key(&sw_win, Key::Escape.into());
    assert!(!win.global::<OpticalState>().get_focus_mode(), "Escape must exit Focus Mode");

    // `H` toggles Horizon compact mode
    let was_hc = win.global::<OpticalState>().get_horizon_compact();
    press_key(&sw_win, SharedString::from("h"));
    assert_eq!(win.global::<OpticalState>().get_horizon_compact(), !was_hc, "`H` must toggle Horizon compact");
    press_key(&sw_win, SharedString::from("h"));
    assert_eq!(win.global::<OpticalState>().get_horizon_compact(), was_hc);

    // Ctrl+T toggles Obsidian Dark <-> Porcelain Light surface
    win.global::<OpticalState>().invoke_set_surface_theme("obsidian".into());
    assert_eq!(win.global::<OpticalState>().get_surface_theme().as_str(), "obsidian");
    sw_win.dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
    press_key(&sw_win, SharedString::from("t"));
    sw_win.dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
    assert_eq!(win.global::<OpticalState>().get_surface_theme().as_str(), "porcelain", "Ctrl+T must switch Obsidian -> Porcelain");
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "porcelain_light_ctrl_t");

    // Ctrl+K Command Palette open, fuzzy search, execute & dismiss
    sw_win.dispatch_event(WindowEvent::KeyPressed { text: Key::Control.into() });
    press_key(&sw_win, SharedString::from("k"));
    sw_win.dispatch_event(WindowEvent::KeyReleased { text: Key::Control.into() });
    assert!(win.global::<OpticalState>().get_command_palette_open(), "Ctrl+K must open Command Palette");
    win.global::<OpticalState>().invoke_command_query_changed("obsidian".into());
    let cmd_model = win.global::<OpticalState>().get_command_items();
    assert!(cmd_model.row_count() >= 1);
    assert!(
        (0..cmd_model.row_count())
            .filter_map(|i| cmd_model.row_data(i))
            .any(|row| row.id.as_str() == "surface.obsidian"),
        "Command Palette query 'obsidian' must include 'surface.obsidian'"
    );
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "command_palette_open");
    win.global::<OpticalState>().invoke_run_command("surface.obsidian".into());
    assert!(!win.global::<OpticalState>().get_command_palette_open(), "run_command should close palette");
    assert_eq!(win.global::<OpticalState>().get_surface_theme().as_str(), "obsidian");

    // Appearance Studio controls & Coach Vocal Sky toggle
    win.global::<OpticalState>().invoke_set_energy_spectrum("aurora".into());
    assert_eq!(win.global::<OpticalState>().get_energy_spectrum().as_str(), "aurora");
    win.global::<OpticalState>().invoke_set_glow_intensity("subtle".into());
    assert_eq!(win.global::<OpticalState>().get_glow_intensity().as_str(), "subtle");
    win.global::<OpticalState>().invoke_set_high_contrast(true);
    assert!(win.global::<OpticalState>().get_high_contrast());
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "appearance_hc_dark");
    win.global::<OpticalState>().invoke_set_high_contrast(false);

    win.global::<ShellState>().invoke_switch_workspace(3);
    let was_sky = win.global::<OpticalState>().get_coach_sky_visible();
    win.global::<OpticalState>().invoke_toggle_coach_sky();
    assert_eq!(win.global::<OpticalState>().get_coach_sky_visible(), !was_sky);
    win.global::<OpticalState>().invoke_toggle_coach_sky();
    assert_eq!(win.global::<OpticalState>().get_coach_sky_visible(), was_sky);
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "coach_vocal_sky");

    // ---- 8. Wave 2E regressions: Global Power toggle from non-Stage workspace, Stage<->Studio
    // Denoiser sync, Persona Living Sanctuary empty state, System single-category & 1120px narrow.
    win.global::<ShellState>().invoke_switch_workspace(1); // Studio
    let before_live = win.global::<StageState>().get_status_title().to_string();
    win.global::<ShellState>().invoke_toggle_power();
    slint::platform::update_timers_and_animations();
    assert_ne!(
        win.global::<StageState>().get_status_title().as_str(),
        before_live.as_str(),
        "Global TitleBar Power Pill must toggle Live from Studio workspace"
    );
    assert_eq!(
        win.global::<ShellState>().get_active_workspace(),
        1,
        "Global Power toggle must keep user on Studio workspace"
    );
    win.global::<ShellState>().invoke_toggle_power();
    slint::platform::update_timers_and_animations();
    assert_eq!(win.global::<StageState>().get_status_title().as_str(), before_live.as_str());

    // Stage Denoiser SegmentedControl <-> Studio denoise-mode sync
    win.global::<StageState>().invoke_stage_denoise_clicked(2); // GTCRN Neural
    assert_eq!(win.global::<StageState>().get_stage_denoise_choice(), 2);
    assert_eq!(win.global::<StudioState>().get_denoise_mode(), 1);
    win.global::<StageState>().invoke_stage_denoise_clicked(1); // Bark DSP
    assert_eq!(win.global::<StageState>().get_stage_denoise_choice(), 1);
    assert_eq!(win.global::<StudioState>().get_denoise_mode(), 0);
    win.global::<StageState>().invoke_stage_denoise_clicked(0); // Off
    assert_eq!(win.global::<StageState>().get_stage_denoise_choice(), 0);

    // Persona Living Sanctuary (ws=2) & System single-category views at standard + 1120px narrow
    win.global::<ShellState>().invoke_switch_workspace(2);
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, "persona_sanctuary_1180");
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1120, 700, "persona_sanctuary_1120");

    win.global::<ShellState>().invoke_switch_workspace(5);
    for cat in ["appearance", "audio", "hotkeys", "integrations", "all"] {
        win.global::<OpticalState>().set_sys_category(cat.into());
        assert_eq!(win.global::<OpticalState>().get_sys_category().as_str(), cat);
        render_and_assert_nonblank(&sw_win, &win, &ctrl, 1180, 744, &format!("system_{cat}_1180"));
    }
    win.global::<ShellState>().invoke_switch_workspace(0);
    render_and_assert_nonblank(&sw_win, &win, &ctrl, 1120, 700, "stage_narrow_1120");
}
