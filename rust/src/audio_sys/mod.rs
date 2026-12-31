//! Cross-platform audio system boundary (`PlatformAudio`):
//! - `linux`: Native persistent `libpulse` control + PipeWire `VirtualMic` & `EchoCancel`
//! - `windows`: Single-pass Core Audio `IMMDeviceEnumerator` + `IPolicyConfig`
//! - `codecs`: Single streaming Symphonia WAV/MP3/FLAC/OGG/M4A decoder + Catmull-Rom 48 kHz resampler
//! - `player`: In-memory monitor-targeted sample playback

pub mod codecs;
pub mod linux;
pub mod player;
pub mod windows;

#[cfg(not(target_os = "windows"))]
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;

use crate::config::{
    all_virtual_names, virtual_mic_desc, virtual_sink, AppPaths, IS_WIN, WIN_VIRTUAL_SINKS,
};

pub use crate::integrations::open_folder_in_os;
pub use codecs::{
    decode_audio_symphonia, decode_audio_to_48k_mono, extract_wav_peaks, find_paired_dry,
    write_wav_16bit_48k_mono,
};
pub use linux::{analyze_virtual_graph_snapshot, pactl, GraphSnapshot};
pub use player::SamplePlayer;
pub use windows::{is_virtual_audio_name, match_endpoint_by_name, WinDefaultSnapshot};

/// Typed audio endpoint flow direction (replaces stringly-typed `"sources"` / `"sinks"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceFlow {
    Capture,
    Render,
}

impl DeviceFlow {
    pub const fn as_kind_str(self) -> &'static str {
        match self {
            Self::Capture => "sources",
            Self::Render => "sinks",
        }
    }

    pub fn from_kind_str(kind: &str) -> Self {
        if kind == "sources" {
            Self::Capture
        } else {
            Self::Render
        }
    }
}

#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub name: String,
    pub desc: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VirtualGraphInfo {
    pub connected_apps: Vec<String>,
    pub duplicate_n3k0: bool,
    pub stray_writers: Vec<String>,
    pub self_capture: bool,
    pub aec_bad_mon: bool,
}

/// Centralized RAII-style helper for saving and restoring the OS default microphone when
/// "Make it the system default mic while live" is enabled.
#[derive(Debug, Clone, Default)]
pub struct DefaultMicGuard {
    pub saved_real_source: Option<String>,
}

impl DefaultMicGuard {
    pub fn record_original(&mut self, current_default: &str) {
        if !current_default.is_empty() && !is_own_virtual_mic(current_default) {
            self.saved_real_source = Some(current_default.to_string());
        }
    }

    pub fn restore_target<'a>(&'a self, fallback_mic: &'a str) -> Option<&'a str> {
        if let Some(ref s) = self.saved_real_source {
            if !s.is_empty() && !is_own_virtual_mic(s) {
                return Some(s.as_str());
            }
        }
        if !fallback_mic.is_empty() && !is_own_virtual_mic(fallback_mic) {
            return Some(fallback_mic);
        }
        None
    }

    pub fn clear(&mut self) {
        self.saved_real_source = None;
    }
}

pub fn find_vbcable_sink(force: bool) -> String {
    if !IS_WIN {
        return virtual_sink();
    }
    windows::pick_win_virtual_pair(force)
        .map(|(sink, _, _)| sink)
        .unwrap_or_default()
}

pub fn find_vbcable_source(force: bool) -> String {
    if !IS_WIN {
        return crate::config::virtual_mic();
    }
    windows::pick_win_virtual_pair(force)
        .map(|(_, src, _)| src)
        .unwrap_or_default()
}

/// True when a Windows virtual cable driver is installed (including when `CABLE Input` exists
/// but `CABLE Output` is currently disabled in Windows Sound settings). Use `find_vbcable_sink`
/// for strict engine readiness.
pub fn is_vbcable_installed(force: bool) -> bool {
    if !IS_WIN {
        return true;
    }
    windows::win_vbcable_installed(force)
}

/// True when VB-Cable `CABLE Input` is present on Windows but its paired recording device
/// `CABLE Output` is disabled/missing.
pub fn is_vbcable_output_disabled(force: bool) -> bool {
    if !IS_WIN {
        return false;
    }
    windows::win_vbcable_missing_output(force)
}

pub fn active_virtual_mic_target() -> String {
    if IS_WIN {
        find_vbcable_source(true)
    } else {
        crate::config::virtual_mic()
    }
}

pub fn any_default_capture_is_virtual() -> bool {
    if IS_WIN {
        windows::win_any_default_capture_is_virtual()
    } else {
        is_own_virtual_mic(&default_device_fresh("sources"))
    }
}

pub fn restore_default_capture_target(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Err("empty target".into());
    }
    if IS_WIN {
        windows::win_restore_virtual_capture_roles(name)
    } else {
        set_default_source(name)
    }
}

pub fn virtual_mic_display_name(force: bool) -> String {
    if !IS_WIN {
        return virtual_mic_desc();
    }
    windows::pick_win_virtual_pair(force)
        .map(|(_, _, lbl)| lbl.to_string())
        .unwrap_or_else(virtual_mic_desc)
}

pub fn is_own_virtual_mic(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    if all_virtual_names().contains(name) {
        return true;
    }
    if IS_WIN {
        let low = name.to_lowercase();
        return WIN_VIRTUAL_SINKS
            .iter()
            .any(|&(_, cap, _)| low.contains(cap));
    }
    false
}

pub fn list_devices_checked(flow: DeviceFlow, force: bool) -> Result<Vec<AudioDevice>, String> {
    if IS_WIN {
        let (sources, sinks) = windows::win_raw_devices(force);
        let raw = match flow {
            DeviceFlow::Capture => sources,
            DeviceFlow::Render => sinks,
        };
        return Ok(raw
            .into_iter()
            .filter(|d| {
                let low = d.name.to_lowercase();
                !WIN_VIRTUAL_SINKS.iter().any(|&(play, cap, _)| {
                    low.contains(match flow {
                        DeviceFlow::Capture => cap,
                        DeviceFlow::Render => play,
                    })
                })
            })
            .collect());
    }
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_list_devices_checked(flow.as_kind_str(), force)
    }
    #[cfg(target_os = "windows")]
    unreachable!()
}

pub fn list_devices_for(flow: DeviceFlow, force: bool) -> Vec<AudioDevice> {
    list_devices_checked(flow, force).unwrap_or_default()
}

pub fn list_devices(kind: &str, force: bool) -> Vec<AudioDevice> {
    list_devices_for(DeviceFlow::from_kind_str(kind), force)
}

pub fn default_device_for(flow: DeviceFlow) -> String {
    let kind = flow.as_kind_str();
    if IS_WIN {
        return windows::win_default_endpoint_name(kind, false);
    }
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_default_device(kind, false)
    }
    #[cfg(target_os = "windows")]
    unreachable!()
}

pub fn default_device(kind: &str) -> String {
    default_device_for(DeviceFlow::from_kind_str(kind))
}

pub fn default_device_fresh_for(flow: DeviceFlow) -> String {
    let kind = flow.as_kind_str();
    if IS_WIN {
        return windows::win_default_endpoint_name(kind, true);
    }
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_default_device(kind, true)
    }
    #[cfg(target_os = "windows")]
    unreachable!()
}

pub fn default_device_fresh(kind: &str) -> String {
    default_device_fresh_for(DeviceFlow::from_kind_str(kind))
}

pub fn set_default_source(name: &str) -> Result<(), String> {
    if name.is_empty() {
        return Ok(());
    }
    if IS_WIN {
        return windows::win_set_default_endpoint_by_name("sources", name);
    }
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_set_default_source(name)
    }
    #[cfg(target_os = "windows")]
    unreachable!()
}

pub fn sink_exists(name: &str) -> bool {
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_sink_exists(name)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = name;
        false
    }
}

pub fn source_exists(name: &str) -> bool {
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_source_exists(name)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = name;
        false
    }
}

pub fn linux_graph_event_seq() -> u64 {
    #[cfg(not(target_os = "windows"))]
    {
        crate::engine_ffi::linux_graph_event_seq()
    }
    #[cfg(target_os = "windows")]
    {
        0
    }
}

pub fn inspect_virtual_graph(my_pid: Option<u32>) -> VirtualGraphInfo {
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_inspect_virtual_graph(my_pid)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = my_pid;
        VirtualGraphInfo::default()
    }
}

pub fn evacuate_stray_sink_writers(fallback_sink: &str) -> Vec<String> {
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_evacuate_stray_sink_writers(fallback_sink)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = fallback_sink;
        Vec::new()
    }
}

pub fn ensure_no_feedback(real_mic: &str, echo_active: bool) -> usize {
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_ensure_no_feedback(real_mic, echo_active)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = (real_mic, echo_active);
        0
    }
}

pub fn ensure_aec_monitor_target(fallback_sink: &str) -> usize {
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_ensure_aec_monitor_target(fallback_sink)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = fallback_sink;
        0
    }
}

pub fn detach_virtual_clients(fallback_source: &str) -> usize {
    #[cfg(not(target_os = "windows"))]
    {
        linux::linux_detach_virtual_clients(fallback_source)
    }
    #[cfg(target_os = "windows")]
    {
        let _ = fallback_source;
        0
    }
}

pub struct VirtualMic {
    #[cfg(not(target_os = "windows"))]
    proc: Mutex<Option<Child>>,
}

impl Default for VirtualMic {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualMic {
    pub fn new() -> Self {
        Self {
            #[cfg(not(target_os = "windows"))]
            proc: Mutex::new(None),
        }
    }

    pub fn ensure(&self) -> Result<(), String> {
        if IS_WIN {
            if !find_vbcable_sink(true).is_empty() {
                return Ok(());
            }
            if windows::win_vbcable_missing_output(true) {
                return Err("VB-Cable Output recording device is disabled — enable 'CABLE Output' in Windows Sound settings".into());
            }
            return Err("VB-Cable / virtual audio driver not found — click 'Install VB-Cable (1-Click)' in Setup Wizard".into());
        }
        #[cfg(not(target_os = "windows"))]
        {
            linux::linux_ensure_virtual_mic(&self.proc)
        }
        #[cfg(target_os = "windows")]
        unreachable!()
    }

    pub fn close(&self) {
        #[cfg(not(target_os = "windows"))]
        linux::linux_close_virtual_mic(&self.proc);
    }
}

impl Drop for VirtualMic {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct EchoCancel {
    inner: Mutex<EchoInner>,
    active_flag: AtomicBool,
}

struct EchoInner {
    #[cfg(not(target_os = "windows"))]
    proc: Option<Child>,
    #[cfg(not(target_os = "windows"))]
    mic: String,
    #[cfg(not(target_os = "windows"))]
    mon_sink: String,
    win_active: bool,
}

impl Default for EchoCancel {
    fn default() -> Self {
        Self::new()
    }
}

impl EchoCancel {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(EchoInner {
                #[cfg(not(target_os = "windows"))]
                proc: None,
                #[cfg(not(target_os = "windows"))]
                mic: String::new(),
                #[cfg(not(target_os = "windows"))]
                mon_sink: String::new(),
                win_active: false,
            }),
            active_flag: AtomicBool::new(false),
        }
    }

    pub fn active(&self) -> bool {
        self.active_flag.load(Ordering::Acquire)
    }

    pub fn set_win_active(&self, on: bool) {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.win_active = on;
        self.active_flag.store(on, Ordering::Release);
    }

    pub fn ensure(&self, paths: &AppPaths, mic_name: &str, mon_sink: &str) -> Result<(), String> {
        #[cfg(target_os = "windows")]
        {
            let _ = (paths, mic_name, mon_sink);
            Ok(())
        }
        #[cfg(not(target_os = "windows"))]
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let EchoInner {
                ref mut proc,
                ref mut mic,
                mon_sink: ref mut mon_slot,
                ..
            } = *g;
            let res = linux::linux_ensure_echo_cancel(proc, mic, mon_slot, paths, mic_name, mon_sink);
            self.active_flag.store(res.is_ok(), Ordering::Release);
            res
        }
    }

    pub fn close(&self) {
        self.active_flag.store(false, Ordering::Release);
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.win_active = false;
        #[cfg(not(target_os = "windows"))]
        {
            g.mic.clear();
            g.mon_sink.clear();
            linux::linux_close_echo_cancel(&mut g.proc);
        }
    }
}

impl Drop for EchoCancel {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn analyze_pipewire_graph_detects_apps_feedback_duplicates_and_strays() {
        let snap = GraphSnapshot {
            sources: vec![
                json!({"index": 10, "name": "N3K0_VoiceChanger_Mic"}),
                json!({"index": 11, "name": "N3K0_VoiceChanger_Sink.monitor"}),
                json!({"index": 12, "name": "N3K0_VoiceChanger_AEC"}),
                json!({"index": 13, "name": "alsa_input.usb_mic"}),
            ],
            sinks: vec![
                json!({"index": 20, "name": "N3K0_VoiceChanger_Sink"}),
                json!({"index": 21, "name": "alsa_output.headphones"}),
            ],
            source_outputs: vec![
                // Legitimate Discord client listening to our virtual mic
                json!({"index": 100, "source": 10, "properties": {"application.name": "Discord", "node.name": "WEBRTC VoiceEngine"}}),
                // Self-capture feedback loop: our mic capture accidentally hooked onto our virtual mic!
                json!({"index": 101, "source": 10, "properties": {"application.name": "N3K0 Voice Changer", "node.name": "n3k0_mic_capture"}}),
                // Bad AEC monitor capturing our virtual sink's monitor
                json!({"index": 102, "source": 11, "properties": {"application.name": "PipeWire", "node.name": "N3K0_VoiceChanger_AEC_Mon"}}),
            ],
            sink_inputs: vec![
                // Our own process writing to virtual sink
                json!({"index": 200, "sink": 20, "properties": {"application.name": "N3K0 Voice Changer", "node.name": "n3k0_processed_voice", "application.process.id": "1000"}}),
                // Duplicate N3K0 instance writing to virtual sink
                json!({"index": 201, "sink": 20, "properties": {"application.name": "N3K0 Voice Changer", "node.name": "n3k0_processed_voice", "application.process.id": "2000"}}),
                // Stray browser tab accidentally outputting into virtual sink
                json!({"index": 202, "sink": 20, "properties": {"application.name": "Firefox", "node.name": "AudioStream", "application.process.id": "3000"}}),
            ],
        };

        let info = analyze_virtual_graph_snapshot(&snap, Some(1000), false, |_| true);
        assert_eq!(info.connected_apps, vec!["Discord".to_string()]);
        assert!(info.self_capture, "must detect N3K0 self-capture feedback");
        assert!(info.aec_bad_mon, "must detect AEC monitor on virtual sink");
        assert!(info.duplicate_n3k0, "must detect second N3K0 PID writing to virtual sink");
        assert_eq!(info.stray_writers, vec!["Firefox".to_string()]);
    }

    #[test]
    fn default_mic_guard_never_records_virtual_mic() {
        let mut g = DefaultMicGuard::default();
        g.record_original("N3K0_VoiceChanger_Mic");
        assert!(g.saved_real_source.is_none());
        g.record_original("alsa_input.usb_mic");
        assert_eq!(g.restore_target("fallback"), Some("alsa_input.usb_mic"));
        g.clear();
        assert_eq!(g.restore_target("fallback_mic"), Some("fallback_mic"));
        assert_eq!(g.restore_target("N3K0_VoiceChanger_Mic"), None);
    }

    #[test]
    fn win_vbcable_requires_recording_output_and_keeps_third_party_fallback() {
        let dev = |name: &str| AudioDevice {
            name: name.to_string(),
            desc: name.to_string(),
        };
        let sinks_vb = vec![dev("CABLE Input (VB-Audio Virtual Cable)")];
        let sources_empty: Vec<AudioDevice> = vec![];
        assert!(
            windows::pick_win_virtual_pair_from(&sources_empty, &sinks_vb).is_none(),
            "sink-only VB-Cable without CABLE Output must not be treated as ready"
        );
        assert!(windows::win_vbcable_missing_output_from(&sources_empty, &sinks_vb));
        assert!(
            windows::win_vbcable_installed_from(&sources_empty, &sinks_vb),
            "sink-only VB-Cable must still report as installed for installer/UI detection"
        );
        assert!(!windows::win_vbcable_installed_from(&sources_empty, &[]));

        let sources_vb = vec![dev("CABLE Output (VB-Audio Virtual Cable)")];
        let pair = windows::pick_win_virtual_pair_from(&sources_vb, &sinks_vb)
            .expect("paired VB-Cable must succeed");
        assert_eq!(pair.0, "CABLE Input (VB-Audio Virtual Cable)");
        assert_eq!(pair.1, "CABLE Output (VB-Audio Virtual Cable)");
        assert!(!windows::win_vbcable_missing_output_from(&sources_vb, &sinks_vb));

        let sinks_vm = vec![dev("Virtual Speaker (Virtual Audio Driver)")];
        let vm = windows::pick_win_virtual_pair_from(&sources_empty, &sinks_vm)
            .expect("third-party sink-only fallback must remain available");
        assert_eq!(vm.0, "Virtual Speaker (Virtual Audio Driver)");
        assert!(vm.1.is_empty());
    }
}
