//! System Tray Controller:
//! - Linux: `ksni` StatusNotifierItem over D-Bus
//! - Windows: Pure native Win32 `Shell_NotifyIconW` + `CreatePopupMenu` (zero `tray-icon`/`muda`/`gtk`/`glib`!),
//!   supporting live `MF_CHECKED` checkmarks, `TaskbarCreated` Explorer-restart recovery,
//!   event-driven `PostMessageW` updates (zero 50 ms polling!), and deterministic GDI `HICON` cleanup.

use std::sync::{Arc, Mutex};

#[cfg(target_os = "linux")]
use crate::config::APP_NAME;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    ToggleShow,
    ToggleLive,
    ToggleBypass,
    ToggleMute,
    ToggleMonitor,
    Preset(&'static str),
    ToggleMode,
    ToggleHud,
    Quit,
}

#[derive(Debug, Clone, Default)]
pub struct TrayState {
    pub live: bool,
    pub bypass: bool,
    pub muted: bool,
    pub monitor: bool,
    pub masc: bool,
    pub hud_visible: bool,
    pub preset: String,
    pub error: bool,
}

/// Generates a 32×32 RGBA tray icon with a live status indicator dot.
pub fn build_tray_rgba(state: &TrayState) -> (Vec<u8>, u32, u32) {
    let w: u32 = 32;
    let h: u32 = 32;
    let mut pix = vec![0u8; (w * h * 4) as usize];

    let (c0, c1) = if state.masc {
        ([0x3b_u8, 0x82, 0xf6], [0x06_u8, 0xb6, 0xd4])
    } else {
        ([0xa8_u8, 0x55, 0xf7], [0xec_u8, 0x48, 0x99])
    };

    for y in 0..h {
        for x in 0..w {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let dx = (fx - 16.0).abs() - 9.0;
            let dy = (fy - 16.0).abs() - 9.0;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - 6.0;
            if dist <= 0.6 {
                let alpha = (0.6 - dist).clamp(0.0, 1.0);
                let t = ((fx + fy) / 64.0).clamp(0.0, 1.0);
                let r = (c0[0] as f32 * (1.0 - t) + c1[0] as f32 * t) as u8;
                let g = (c0[1] as f32 * (1.0 - t) + c1[1] as f32 * t) as u8;
                let b = (c0[2] as f32 * (1.0 - t) + c1[2] as f32 * t) as u8;
                let idx = ((y * w + x) * 4) as usize;
                pix[idx] = r;
                pix[idx + 1] = g;
                pix[idx + 2] = b;
                pix[idx + 3] = (alpha * 255.0) as u8;
            }
        }
    }

    let bars: [(u32, u32); 5] = [(8, 8), (12, 16), (16, 20), (20, 14), (24, 8)];
    for (bx, bh) in bars {
        let y0 = 16u32.saturating_sub(bh / 2);
        let y1 = (16 + bh / 2).min(h - 2);
        for y in y0..=y1 {
            for x in bx.saturating_sub(1)..=(bx + 1).min(w - 1) {
                let idx = ((y * w + x) * 4) as usize;
                pix[idx] = 255;
                pix[idx + 1] = 255;
                pix[idx + 2] = 255;
                pix[idx + 3] = 255;
            }
        }
    }

    let dot_col = if state.muted || state.error {
        [0xf8_u8, 0x71, 0x71]
    } else if state.bypass {
        [0xf5_u8, 0x9e, 0x0b]
    } else if state.live {
        [0x22_u8, 0xc5, 0x5e]
    } else {
        [0x64_u8, 0x74, 0x8b]
    };
    let cx = 25.5_f32;
    let cy = 25.5_f32;
    for y in 19..32 {
        for x in 19..32 {
            let d = (x as f32 + 0.5 - cx).hypot(y as f32 + 0.5 - cy);
            let idx = ((y * w + x) * 4) as usize;
            if d <= 4.3 {
                pix[idx] = dot_col[0];
                pix[idx + 1] = dot_col[1];
                pix[idx + 2] = dot_col[2];
                pix[idx + 3] = 255;
            } else if d <= 5.6 {
                pix[idx] = 15;
                pix[idx + 1] = 17;
                pix[idx + 2] = 28;
                pix[idx + 3] = 255;
            }
        }
    }

    (pix, w, h)
}

#[cfg(target_os = "linux")]
struct LinuxKsniTray {
    state: Arc<Mutex<TrayState>>,
    on_action: Arc<dyn Fn(TrayAction) + Send + Sync>,
}

#[cfg(target_os = "linux")]
impl ksni::Tray for LinuxKsniTray {
    fn id(&self) -> String {
        "n3k0-voice-changer".into()
    }

    fn title(&self) -> String {
        let st = self.state.lock().map(|g| g.clone()).unwrap_or_default();
        let status = if st.muted {
            "Muted"
        } else if st.bypass {
            "Bypassed"
        } else if st.live {
            "Live"
        } else {
            "Stopped"
        };
        format!("{APP_NAME} — {status}")
    }

    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        let st = self.state.lock().map(|g| g.clone()).unwrap_or_default();
        let (rgba, w, h) = build_tray_rgba(&st);
        let mut argb = Vec::with_capacity(rgba.len());
        for &px in rgba.as_chunks::<4>().0 {
            argb.push(px[3]);
            argb.push(px[0]);
            argb.push(px[1]);
            argb.push(px[2]);
        }
        vec![ksni::Icon {
            width: w as i32,
            height: h as i32,
            data: argb,
        }]
    }

    fn activate(&mut self, _x: i32, _y: i32) {
        (self.on_action)(TrayAction::ToggleShow);
    }

    fn menu(&self) -> Vec<ksni::MenuItem<Self>> {
        use ksni::menu::*;
        let st = self.state.lock().map(|g| g.clone()).unwrap_or_default();
        vec![
            StandardItem {
                label: "Show / Hide Window".into(),
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::ToggleShow)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: if st.live {
                    "Stop Voice Changer"
                } else {
                    "Start Voice Changer"
                }
                .into(),
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::ToggleLive)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "A/B Bypass (Original Voice)".into(),
                checked: st.bypass,
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::ToggleBypass)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Mute Virtual Mic".into(),
                checked: st.muted,
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::ToggleMute)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Hear Myself (Monitor)".into(),
                checked: st.monitor,
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::ToggleMonitor)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            CheckmarkItem {
                label: "Preset: Light".into(),
                checked: st.preset == "Light",
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::Preset("Light"))),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Preset: Medium".into(),
                checked: st.preset == "Medium",
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::Preset("Medium"))),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Preset: Strong".into(),
                checked: st.preset == "Strong",
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::Preset("Strong"))),
                ..Default::default()
            }
            .into(),
            StandardItem {
                label: if st.masc {
                    "Switch to Feminine Mode"
                } else {
                    "Switch to Masculine Mode"
                }
                .into(),
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::ToggleMode)),
                ..Default::default()
            }
            .into(),
            CheckmarkItem {
                label: "Floating Mini-HUD".into(),
                checked: st.hud_visible,
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::ToggleHud)),
                ..Default::default()
            }
            .into(),
            MenuItem::Separator,
            StandardItem {
                label: "Quit".into(),
                activate: Box::new(|t: &mut Self| (t.on_action)(TrayAction::Quit)),
                ..Default::default()
            }
            .into(),
        ]
    }
}

#[cfg(target_os = "windows")]
mod win_tray {
    use super::{build_tray_rgba, TrayAction, TrayState};
    use crate::config::APP_NAME;
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{mpsc, Arc, Mutex};
    use std::thread::{self, JoinHandle};
    use std::time::Duration;
    use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows_sys::Win32::Graphics::Gdi::{
        CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        DIB_RGB_COLORS,
    };
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::Shell::{
        Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
        DestroyIcon, DestroyMenu, DestroyWindow, DispatchMessageW, GetCursorPos, GetMessageW,
        GetWindowLongPtrW, PostMessageW, PostQuitMessage, RegisterClassExW,
        RegisterWindowMessageW, SetForegroundWindow, SetWindowLongPtrW, TrackPopupMenu,
        TranslateMessage, UnregisterClassW, CREATESTRUCTW, GWLP_USERDATA, HICON, ICONINFO,
        MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
        TPM_NONOTIFY, TPM_RETURNCMD, WM_APP, WM_CANCELMODE, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
        WM_LBUTTONDBLCLK, WM_NCCREATE, WM_NULL, WM_RBUTTONUP, WNDCLASSEXW,
    };

    const WM_TRAY_CALLBACK: u32 = WM_APP + 1;
    const WM_TRAY_UPDATE: u32 = WM_APP + 2;
    const TRAY_ICON_ID: u32 = 1;

    const CMD_SHOW: usize = 1001;
    const CMD_LIVE: usize = 1002;
    const CMD_BYPASS: usize = 1003;
    const CMD_MUTE: usize = 1004;
    const CMD_MONITOR: usize = 1005;
    const CMD_LIGHT: usize = 1006;
    const CMD_MEDIUM: usize = 1007;
    const CMD_STRONG: usize = 1008;
    const CMD_MODE: usize = 1009;
    const CMD_HUD: usize = 1010;
    const CMD_QUIT: usize = 1011;

    fn wide_str(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_hicon_from_rgba(rgba: &[u8], w: u32, h: u32) -> HICON {
        if rgba.len() < (w * h * 4) as usize {
            return ptr::null_mut();
        }
        let mut bi: BITMAPINFO = unsafe { std::mem::zeroed() };
        bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bi.bmiHeader.biWidth = w as i32;
        // Negative height -> top-down DIB
        bi.bmiHeader.biHeight = -(h as i32);
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = BI_RGB;

        let mut bits: *mut c_void = ptr::null_mut();
        let hcolor = unsafe {
            CreateDIBSection(ptr::null_mut(), &bi, DIB_RGB_COLORS, &mut bits, ptr::null_mut(), 0)
        };
        if hcolor.is_null() || bits.is_null() {
            if !hcolor.is_null() {
                unsafe { DeleteObject(hcolor) };
            }
            return ptr::null_mut();
        }

        // Convert RGBA -> BGRA into the DIB pixels
        let dst = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, (w * h * 4) as usize) };
        for i in 0..(w * h) as usize {
            dst[i * 4] = rgba[i * 4 + 2];
            dst[i * 4 + 1] = rgba[i * 4 + 1];
            dst[i * 4 + 2] = rgba[i * 4];
            dst[i * 4 + 3] = rgba[i * 4 + 3];
        }

        let mask_bytes = vec![0u8; (w.div_ceil(8) * h) as usize];
        let hmask = unsafe { CreateBitmap(w as i32, h as i32, 1, 1, mask_bytes.as_ptr().cast()) };
        let ii = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hmask,
            hbmColor: hcolor,
        };
        let hicon = unsafe { CreateIconIndirect(&ii) };
        unsafe {
            if !hmask.is_null() {
                DeleteObject(hmask);
            }
            DeleteObject(hcolor);
        }
        hicon
    }

    fn fill_tip(buf: &mut [u16; 128], state: &TrayState) {
        let status = if state.muted {
            "Muted"
        } else if state.bypass {
            "Bypassed"
        } else if state.live {
            "Live"
        } else {
            "Stopped"
        };
        let tip = format!("{APP_NAME} — {status}");
        buf.fill(0);
        for (dst, u) in buf.iter_mut().take(127).zip(tip.encode_utf16()) {
            *dst = u;
        }
    }

    struct WinTrayCtx {
        state: Arc<Mutex<TrayState>>,
        on_action: Arc<dyn Fn(TrayAction) + Send + Sync>,
        hicon: HICON,
        taskbar_msg: u32,
        added: bool,
        destroyed: bool,
    }

    impl WinTrayCtx {
        unsafe fn apply_icon(ctx_ptr: *mut Self, hwnd: HWND, force_add: bool) {
            if ctx_ptr.is_null() {
                return;
            }
            let st = (*ctx_ptr).state.lock().map(|g| g.clone()).unwrap_or_default();
            let (rgba, w, h) = build_tray_rgba(&st);
            let new_icon = create_hicon_from_rgba(&rgba, w, h);
            let old_icon = (*ctx_ptr).hicon;
            if !new_icon.is_null() {
                (*ctx_ptr).hicon = new_icon;
            }
            let cur_icon = (*ctx_ptr).hicon;
            let was_added = (*ctx_ptr).added;

            let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
            nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
            nid.hWnd = hwnd;
            nid.uID = TRAY_ICON_ID;
            nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
            nid.uCallbackMessage = WM_TRAY_CALLBACK;
            nid.hIcon = cur_icon;
            fill_tip(&mut nid.szTip, &st);

            let cmd = if force_add || !was_added {
                NIM_ADD
            } else {
                NIM_MODIFY
            };
            if Shell_NotifyIconW(cmd, &nid) != 0
                || (cmd == NIM_MODIFY && Shell_NotifyIconW(NIM_ADD, &nid) != 0)
            {
                (*ctx_ptr).added = true;
            }
            if !old_icon.is_null() && old_icon != cur_icon {
                DestroyIcon(old_icon);
            }
        }

        unsafe fn remove_icon(ctx_ptr: *mut Self, hwnd: HWND) {
            if ctx_ptr.is_null() {
                return;
            }
            if (*ctx_ptr).added {
                (*ctx_ptr).added = false;
                let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
                nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
                nid.hWnd = hwnd;
                nid.uID = TRAY_ICON_ID;
                Shell_NotifyIconW(NIM_DELETE, &nid);
            }
            let old = (*ctx_ptr).hicon;
            if !old.is_null() {
                (*ctx_ptr).hicon = ptr::null_mut();
                DestroyIcon(old);
            }
        }

        unsafe fn show_context_menu(ctx_ptr: *mut Self, hwnd: HWND) {
            if ctx_ptr.is_null() {
                return;
            }
            let state_arc = (*ctx_ptr).state.clone();
            let on_action = (*ctx_ptr).on_action.clone();
            let hmenu = CreatePopupMenu();
            if hmenu.is_null() {
                return;
            }
            let st = state_arc.lock().map(|g| g.clone()).unwrap_or_default();
            let add_item = |id: usize, label: &str, checked: Option<bool>| {
                let w = wide_str(label);
                let flags = MF_STRING
                    | match checked {
                        Some(true) => MF_CHECKED,
                        Some(false) | None => MF_UNCHECKED,
                    };
                AppendMenuW(hmenu, flags, id, w.as_ptr());
            };
            let add_sep = || {
                AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
            };

            add_item(CMD_SHOW, "Show / Hide Window", None);
            add_sep();
            add_item(
                CMD_LIVE,
                if st.live {
                    "Stop Voice Changer"
                } else {
                    "Start Voice Changer"
                },
                Some(st.live),
            );
            add_item(CMD_BYPASS, "A/B Bypass (Original Voice)", Some(st.bypass));
            add_item(CMD_MUTE, "Mute Virtual Mic", Some(st.muted));
            add_item(CMD_MONITOR, "Hear Myself (Monitor)", Some(st.monitor));
            add_sep();
            add_item(CMD_LIGHT, "Preset: Light", Some(st.preset == "Light"));
            add_item(CMD_MEDIUM, "Preset: Medium", Some(st.preset == "Medium"));
            add_item(CMD_STRONG, "Preset: Strong", Some(st.preset == "Strong"));
            add_item(
                CMD_MODE,
                if st.masc {
                    "Switch to Feminine Mode"
                } else {
                    "Switch to Masculine Mode"
                },
                None,
            );
            add_item(CMD_HUD, "Floating Mini-HUD", Some(st.hud_visible));
            add_sep();
            add_item(CMD_QUIT, "Quit", None);

            let mut pt: POINT = std::mem::zeroed();
            GetCursorPos(&mut pt);
            SetForegroundWindow(hwnd);
            let chosen = TrackPopupMenu(
                hmenu,
                TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
                pt.x,
                pt.y,
                0,
                hwnd,
                ptr::null(),
            ) as usize;
            // Required by Microsoft Win32 notification-icon guidance so clicking outside dismisses cleanly.
            if !(*ctx_ptr).destroyed {
                PostMessageW(hwnd, WM_NULL, 0, 0);
            }
            DestroyMenu(hmenu);

            let act = match chosen {
                CMD_SHOW => Some(TrayAction::ToggleShow),
                CMD_LIVE => Some(TrayAction::ToggleLive),
                CMD_BYPASS => Some(TrayAction::ToggleBypass),
                CMD_MUTE => Some(TrayAction::ToggleMute),
                CMD_MONITOR => Some(TrayAction::ToggleMonitor),
                CMD_LIGHT => Some(TrayAction::Preset("Light")),
                CMD_MEDIUM => Some(TrayAction::Preset("Medium")),
                CMD_STRONG => Some(TrayAction::Preset("Strong")),
                CMD_MODE => Some(TrayAction::ToggleMode),
                CMD_HUD => Some(TrayAction::ToggleHud),
                CMD_QUIT => Some(TrayAction::Quit),
                _ => None,
            };
            if let Some(a) = act {
                (on_action)(a);
            }
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        if msg == WM_NCCREATE {
            let cs = lparam as *const CREATESTRUCTW;
            if !cs.is_null() {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, (*cs).lpCreateParams as isize);
            }
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }
        let ctx_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut WinTrayCtx;
        if ctx_ptr.is_null() {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        }

        if msg == WM_TRAY_CALLBACK {
            let ev = (lparam as u32) & 0xFFFF;
            if ev == WM_LBUTTONDBLCLK {
                let on_action = (*ctx_ptr).on_action.clone();
                (on_action)(TrayAction::ToggleShow);
            } else if ev == WM_RBUTTONUP || ev == WM_CONTEXTMENU {
                WinTrayCtx::show_context_menu(ctx_ptr, hwnd);
            }
            return 0;
        }
        if msg == WM_TRAY_UPDATE {
            WinTrayCtx::apply_icon(ctx_ptr, hwnd, false);
            return 0;
        }
        let taskbar_msg = (*ctx_ptr).taskbar_msg;
        if taskbar_msg != 0 && msg == taskbar_msg {
            // Explorer restarted — re-register tray icon automatically!
            (*ctx_ptr).added = false;
            WinTrayCtx::apply_icon(ctx_ptr, hwnd, true);
            return 0;
        }
        if msg == WM_CLOSE {
            WinTrayCtx::remove_icon(ctx_ptr, hwnd);
            DestroyWindow(hwnd);
            return 0;
        }
        if msg == WM_DESTROY {
            WinTrayCtx::remove_icon(ctx_ptr, hwnd);
            (*ctx_ptr).destroyed = true;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            return 0;
        }
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    pub struct WinTrayHandle {
        hwnd: usize,
        thread: Option<JoinHandle<()>>,
    }

    impl WinTrayHandle {
        pub fn start(
            state: Arc<Mutex<TrayState>>,
            on_action: Arc<dyn Fn(TrayAction) + Send + Sync>,
        ) -> Result<Self, String> {
            let (tx, rx) = mpsc::sync_channel::<Result<usize, String>>(1);
            let th = thread::Builder::new()
                .name("n3k0-tray-win".into())
                .spawn(move || unsafe {
                    static CLASS_SEQ: AtomicU64 = AtomicU64::new(0);
                    let seq = CLASS_SEQ.fetch_add(1, Ordering::Relaxed);
                    let hinst = GetModuleHandleW(ptr::null());
                    let cls_name = wide_str(&format!(
                        "N3K0VoiceChangerTrayWnd_{}_{}",
                        std::process::id(),
                        seq
                    ));
                    let mut wc: WNDCLASSEXW = std::mem::zeroed();
                    wc.cbSize = std::mem::size_of::<WNDCLASSEXW>() as u32;
                    wc.lpfnWndProc = Some(wnd_proc);
                    wc.hInstance = hinst;
                    wc.lpszClassName = cls_name.as_ptr();
                    if RegisterClassExW(&wc) == 0 {
                        let _ = tx.send(Err("RegisterClassExW failed".into()));
                        return;
                    }

                    let taskbar_str = wide_str("TaskbarCreated");
                    let taskbar_msg = RegisterWindowMessageW(taskbar_str.as_ptr());

                    let ctx_raw = Box::into_raw(Box::new(WinTrayCtx {
                        state,
                        on_action,
                        hicon: ptr::null_mut(),
                        taskbar_msg,
                        added: false,
                        destroyed: false,
                    }));

                    // Top-level hidden window (NOT HWND_MESSAGE) so TaskbarCreated broadcasts arrive!
                    let hwnd = CreateWindowExW(
                        0,
                        cls_name.as_ptr(),
                        cls_name.as_ptr(),
                        0,
                        0,
                        0,
                        0,
                        0,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        hinst,
                        ctx_raw.cast(),
                    );
                    if hwnd.is_null() {
                        drop(Box::from_raw(ctx_raw));
                        UnregisterClassW(cls_name.as_ptr(), hinst);
                        let _ = tx.send(Err("CreateWindowExW failed for tray".into()));
                        return;
                    }

                    // Hand back HWND before synchronous Shell_NotifyIconW so slow Explorer startup cannot orphan us!
                    if tx.send(Ok(hwnd as usize)).is_err() {
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        DestroyWindow(hwnd);
                        drop(Box::from_raw(ctx_raw));
                        UnregisterClassW(cls_name.as_ptr(), hinst);
                        return;
                    }
                    PostMessageW(hwnd, WM_TRAY_UPDATE, 0, 0);

                    let mut msg: MSG = std::mem::zeroed();
                    while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                        TranslateMessage(&msg);
                        DispatchMessageW(&msg);
                    }
                    if !(*ctx_raw).destroyed {
                        WinTrayCtx::remove_icon(ctx_raw, hwnd);
                        SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                        DestroyWindow(hwnd);
                    } else if !(*ctx_raw).hicon.is_null() {
                        let old = (*ctx_raw).hicon;
                        (*ctx_raw).hicon = ptr::null_mut();
                        DestroyIcon(old);
                    }
                    drop(Box::from_raw(ctx_raw));
                    UnregisterClassW(cls_name.as_ptr(), hinst);
                })
                .map_err(|e| format!("spawn win tray thread: {e}"))?;

            let hwnd = rx
                .recv_timeout(Duration::from_secs(3))
                .map_err(|_| "Windows tray init timed out".to_string())??;
            Ok(Self {
                hwnd,
                thread: Some(th),
            })
        }

        pub fn notify_update(&self) {
            if self.hwnd != 0 {
                unsafe {
                    PostMessageW(self.hwnd as HWND, WM_TRAY_UPDATE, 0, 0);
                }
            }
        }

        pub fn stop(&mut self) {
            if self.hwnd != 0 {
                unsafe {
                    PostMessageW(self.hwnd as HWND, WM_CANCELMODE, 0, 0);
                    PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
                }
                self.hwnd = 0;
            }
            if let Some(th) = self.thread.take() {
                let _ = th.join();
            }
        }
    }
}

pub struct SystemTrayController {
    state: Arc<Mutex<TrayState>>,
    #[cfg(target_os = "linux")]
    handle: Option<ksni::blocking::Handle<LinuxKsniTray>>,
    #[cfg(target_os = "windows")]
    win: Option<win_tray::WinTrayHandle>,
}

impl SystemTrayController {
    pub fn start(
        initial: TrayState,
        on_action: Arc<dyn Fn(TrayAction) + Send + Sync>,
    ) -> Result<Self, String> {
        let state = Arc::new(Mutex::new(initial));

        #[cfg(target_os = "linux")]
        {
            use ksni::blocking::TrayMethods;
            let tray = LinuxKsniTray {
                state: state.clone(),
                on_action,
            };
            let handle = tray
                .spawn()
                .map_err(|e| format!("ksni tray spawn failed: {e}"))?;
            Ok(Self {
                state,
                handle: Some(handle),
            })
        }

        #[cfg(target_os = "windows")]
        {
            let win = win_tray::WinTrayHandle::start(state.clone(), on_action)?;
            Ok(Self {
                state,
                win: Some(win),
            })
        }

        #[cfg(not(any(target_os = "linux", target_os = "windows")))]
        {
            let _ = on_action;
            Ok(Self { state })
        }
    }

    pub fn update(&mut self, next: TrayState) {
        if let Ok(mut g) = self.state.lock() {
            *g = next;
        }
        #[cfg(target_os = "linux")]
        if let Some(ref h) = self.handle {
            h.update(|_| {});
        }
        #[cfg(target_os = "windows")]
        if let Some(ref w) = self.win {
            w.notify_update();
        }
    }

    pub fn stop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
        #[cfg(target_os = "windows")]
        if let Some(mut w) = self.win.take() {
            w.stop();
        }
    }
}

impl Drop for SystemTrayController {
    fn drop(&mut self) {
        self.stop();
    }
}
