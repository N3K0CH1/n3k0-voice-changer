//! Windows Global Hotkeys (`RegisterHotKey` message thread) with configurable bindings.

use std::collections::BTreeMap;
use std::sync::Arc;
#[cfg(windows)]
use std::thread::{self, JoinHandle};
#[cfg(windows)]
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HotkeyAction {
    ToggleLive,
    ToggleBypass,
    ToggleMonitor,
    PresetLight,
    PresetMedium,
    PresetStrong,
    ToggleMode,
    ToggleMute,
    TogglePersona,
    ToggleFlashSr,
    ToggleHud,
}

/// Platform-independent Win32 modifier/VK parser for strings like `"Ctrl+Alt+Space"`,
/// `"Ctrl+Shift+F5"`, `"Alt+1"`. Returns `(mod_flags, vk_code)` where `mod_flags` uses
/// standard Win32 `MOD_ALT` (1), `MOD_CONTROL` (2), `MOD_SHIFT` (4), `MOD_WIN` (8).
pub fn parse_hotkey_binding(spec: &str) -> Option<(u32, u32)> {
    let mut mods: u32 = 0;
    let mut vk: Option<u32> = None;
    for raw in spec.split('+') {
        let tok = raw.trim();
        if tok.is_empty() {
            continue;
        }
        match tok.to_ascii_lowercase().as_str() {
            "alt" => mods |= 0x0001,
            "ctrl" | "control" => mods |= 0x0002,
            "shift" => mods |= 0x0004,
            "win" | "super" | "meta" => mods |= 0x0008,
            "space" => vk = Some(0x20),
            "tab" => vk = Some(0x09),
            "enter" | "return" => vk = Some(0x0D),
            "esc" | "escape" => vk = Some(0x1B),
            "backspace" => vk = Some(0x08),
            "delete" | "del" => vk = Some(0x2E),
            "insert" | "ins" => vk = Some(0x2D),
            "home" => vk = Some(0x24),
            "end" => vk = Some(0x23),
            "pageup" | "pgup" => vk = Some(0x21),
            "pagedown" | "pgdn" => vk = Some(0x22),
            "up" => vk = Some(0x26),
            "down" => vk = Some(0x28),
            "left" => vk = Some(0x25),
            "right" => vk = Some(0x27),
            other => {
                if other.len() == 1 {
                    let b = other.as_bytes()[0].to_ascii_uppercase();
                    if b.is_ascii_alphanumeric() {
                        vk = Some(b as u32);
                    } else {
                        return None;
                    }
                } else {
                    let rest = other.strip_prefix('f')?;
                    let n = rest.parse::<u32>().ok()?;
                    if (1..=24).contains(&n) {
                        vk = Some(0x6F + n); // VK_F1 = 0x70
                    } else {
                        return None;
                    }
                }
            }
        }
    }
    if mods == 0 {
        return None;
    }
    vk.map(|code| (mods, code))
}

pub struct GlobalHotkeyManager {
    #[cfg(windows)]
    thread_id: u32,
    #[cfg(windows)]
    thread: Option<JoinHandle<()>>,
}

impl GlobalHotkeyManager {
    pub fn start(on_hotkey: Arc<dyn Fn(HotkeyAction) + Send + Sync>) -> Option<Self> {
        Self::start_with_bindings(&BTreeMap::new(), on_hotkey)
    }

    pub fn start_with_bindings(
        custom: &BTreeMap<String, String>,
        on_hotkey: Arc<dyn Fn(HotkeyAction) + Send + Sync>,
    ) -> Option<Self> {
        #[cfg(not(windows))]
        {
            let _ = (custom, on_hotkey);
            None
        }
        #[cfg(windows)]
        {
            use std::sync::mpsc;
            use windows_sys::Win32::System::Threading::GetCurrentThreadId;
            use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
                RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT,
            };
            use windows_sys::Win32::UI::WindowsAndMessaging::{
                GetMessageW, PeekMessageW, MSG, PM_NOREMOVE, WM_HOTKEY,
            };

            let default_mods = MOD_CONTROL | MOD_ALT;
            let spec_list: [(&str, i32, u32, u32, HotkeyAction); 9] = [
                ("toggle_live", 101, default_mods, 0x20, HotkeyAction::ToggleLive),
                ("bypass", 102, default_mods, 0x42, HotkeyAction::ToggleBypass),
                ("monitor", 103, default_mods, 0x4D, HotkeyAction::ToggleMonitor),
                ("preset_1", 104, default_mods, 0x31, HotkeyAction::PresetLight),
                ("preset_2", 105, default_mods, 0x32, HotkeyAction::PresetMedium),
                ("preset_3", 106, default_mods, 0x33, HotkeyAction::PresetStrong),
                ("mode", 107, default_mods, 0x47, HotkeyAction::ToggleMode),
                ("mute", 108, default_mods, 0x55, HotkeyAction::ToggleMute),
                ("persona", 109, default_mods, 0x50, HotkeyAction::TogglePersona),
            ];
            let mut bindings: Vec<(i32, u32, u32, HotkeyAction)> = spec_list
                .iter()
                .map(|&(key, id, def_m, def_vk, act)| {
                    let (m, vk) = custom
                        .get(key)
                        .and_then(|s| parse_hotkey_binding(s))
                        .unwrap_or((def_m, def_vk));
                    (id, m | MOD_NOREPEAT, vk, act)
                })
                .collect();
            for &(key, id, act) in &[
                ("flashsr", 110, HotkeyAction::ToggleFlashSr),
                ("hud", 111, HotkeyAction::ToggleHud),
            ] {
                if let Some((m, vk)) = custom.get(key).and_then(|s| parse_hotkey_binding(s)) {
                    bindings.push((id, m | MOD_NOREPEAT, vk, act));
                }
            }

            let (tx, rx) = mpsc::sync_channel::<(u32, bool)>(0);
            let th = thread::Builder::new()
                .name("n3k0-hotkeys".into())
                .spawn(move || {
                    let tid = unsafe { GetCurrentThreadId() };
                    let mut msg: MSG = unsafe { std::mem::zeroed() };
                    unsafe {
                        PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                    }
                    let mut any_ok = false;
                    for &(id, mods, vk, _) in &bindings {
                        let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), id, mods, vk) };
                        if ok != 0 {
                            any_ok = true;
                        }
                    }
                    if tx.send((tid, any_ok)).is_err() || !any_ok {
                        for &(id, _, _, _) in &bindings {
                            unsafe {
                                UnregisterHotKey(std::ptr::null_mut(), id);
                            }
                        }
                        return;
                    }
                    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                        if msg.message == WM_HOTKEY {
                            let id = msg.wParam as i32;
                            if let Some(&(_, _, _, act)) =
                                bindings.iter().find(|&&(bid, _, _, _)| bid == id)
                            {
                                on_hotkey(act);
                            }
                        }
                    }
                    for &(id, _, _, _) in &bindings {
                        unsafe {
                            UnregisterHotKey(std::ptr::null_mut(), id);
                        }
                    }
                })
                .ok()?;

            let (tid, ok) = rx.recv_timeout(Duration::from_secs(2)).ok()?;
            if !ok {
                let _ = th.join();
                return None;
            }
            Some(Self {
                thread_id: tid,
                thread: Some(th),
            })
        }
    }

    pub fn stop(&mut self) {
        #[cfg(windows)]
        {
            use windows_sys::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_QUIT};
            if self.thread_id != 0 {
                unsafe {
                    PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0);
                }
            }
            if let Some(th) = self.thread.take() {
                let _ = th.join();
            }
            self.thread_id = 0;
        }
    }
}

impl Drop for GlobalHotkeyManager {
    fn drop(&mut self) {
        self.stop();
    }
}
