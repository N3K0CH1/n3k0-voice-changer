//! Ecosystem integrations for N3K0 Voice Changer v4.1:
//! - Local IPC server & client (`n3k0-ipc` crate, wire-compatible with v3.x/v4.0)
//! - Single-instance lock (`flock` on Linux, `CreateMutexW` on Windows)
//! - Localhost HTTP API + OBS Browser Source `/overlay` (DNS-rebinding & CSRF hardened)
//! - Localhost VRChat UDP OSC listener (`rosc` recursive `#bundle`)
//! - System Tray (`ksni` StatusNotifierItem on Linux, native `Shell_NotifyIconW` on Windows)
//! - Windows Global Hotkeys (`RegisterHotKey` with custom `cfg.hotkeys` bindings)
//! - HTTPS-only GitHub release checker & SHA-256 + byte-capped streaming RVC base downloader
//! - Sanitized Diagnostics report builder

pub mod diagnostics;
pub mod hotkeys;
pub mod http_api;
pub mod lock;
pub mod osc;
pub mod task_util;
pub mod tray;
pub mod updater;

pub use diagnostics::{build_diagnostics_report, redact_sensitive, redact_sensitive_with_env};
pub use hotkeys::{parse_hotkey_binding, GlobalHotkeyManager, HotkeyAction};
pub use http_api::{LocalApiServer, OBS_OVERLAY_HTML};
pub use lock::InstanceLock;
pub use n3k0_ipc::{
    default_ipc_base, ipc_server_name, send_ipc_command, send_ipc_command_to, CommandDispatcher,
    LocalIpcServer, StatusProvider,
};
pub use osc::{parse_osc_packets, OscArg, OscCallback, VrchatOscListener};
pub use task_util::{open_folder_in_os, CancellableTask};
#[cfg(unix)]
pub use task_util::{unix_wake_pipe, UnixWakeRead, UnixWakeWrite};
pub use tray::{build_tray_rgba, SystemTrayController, TrayAction, TrayState};
pub use updater::{
    build_http_agent, check_github_updates, max_base_file_size, min_base_file_size,
    valid_base_file, valid_meanvc2_dir, valid_pcnsf_model, valid_seedvc2_dir, BaseModelDownloader,
    ModelPackKind, UpdateCheckResult,
};
