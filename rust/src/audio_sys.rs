//! System audio routing, PipeWire/WASAPI device management, VirtualMic, EchoCancel,
//! feedback/double-voice guards, pure-Rust WAV decode/encode, waveform peaks & playback.

#[cfg(not(target_os = "windows"))]
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde_json::Value;

#[cfg(not(target_os = "windows"))]
use crate::config::{
    all_virtual_sinks, all_virtual_sources, echo_mic, echo_mic_desc, pw_cap_node, pw_mon_node,
    pw_out_node, virtual_mic, virtual_prefix, virtual_sink_desc,
};
use crate::config::{
    all_virtual_names, virtual_mic_desc, virtual_sink, AppPaths, IS_WIN, WIN_VIRTUAL_SINKS,
};
use crate::engine_ffi;

#[derive(Debug, Clone)]
pub struct AudioDevice {
    pub name: String,
    pub desc: String,
}

#[derive(Debug, Clone, Default)]
pub struct VirtualGraphInfo {
    pub connected_apps: Vec<String>,
    pub duplicate_n3k0: bool,
    pub stray_writers: Vec<String>,
    pub self_capture: bool,
    pub aec_bad_mon: bool,
}

#[cfg(not(target_os = "windows"))]
fn is_flatpak() -> bool {
    std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists()
}

// Persistent process-lifetime spawner thread on Linux so PR_SET_PDEATHSIG binds to a thread
// that never exits while the GUI lives!
#[cfg(not(target_os = "windows"))]
mod daemon_spawn {
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc::{self, Sender};
    use std::sync::OnceLock;
    use std::thread;

    type Req = (String, Vec<String>, Sender<std::io::Result<Child>>);
    static SPAWNER: OnceLock<Sender<Req>> = OnceLock::new();

    pub fn spawn_daemon(prog: &str, args: &[String]) -> std::io::Result<Child> {
        let tx = SPAWNER.get_or_init(|| {
            let (tx, rx) = mpsc::channel::<Req>();
            let _ = thread::Builder::new().name("n3k0-spawner".into()).spawn(move || {
                while let Ok((p, a, resp)) = rx.recv() {
                    let mut cmd = Command::new(&p);
                    cmd.args(&a).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
                    unsafe {
                        cmd.pre_exec(|| {
                            #[cfg(target_os = "linux")]
                            {
                                libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM);
                            }
                            Ok(())
                        });
                    }
                    let _ = resp.send(cmd.spawn());
                }
            });
            tx
        });
        let (rtx, rrx) = mpsc::channel();
        tx.send((prog.to_string(), args.to_vec(), rtx))
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "spawner exited"))?;
        rrx.recv()
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::BrokenPipe, "spawner dropped"))?
    }
}

#[cfg(not(target_os = "windows"))]
pub fn pactl(args: &[&str]) -> Result<String, String> {
    let out = Command::new("pactl")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("pactl failed: {e}"))?;
    if !out.status.success() {
        return Err(format!("pactl exited with {:?}", out.status.code()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(target_os = "windows")]
pub fn pactl(_args: &[&str]) -> Result<String, String> {
    Err("pactl not used on Windows".into())
}

#[cfg(not(target_os = "windows"))]
fn pactl_list_json(kind: &str) -> Vec<Value> {
    match pactl(&["-f", "json", "list", kind]) {
        Ok(s) => serde_json::from_str::<Vec<Value>>(&s).unwrap_or_default(),
        Err(_) => Vec::new(),
    }
}

type WinDevCache = (Option<Instant>, Vec<AudioDevice>, Vec<AudioDevice>);
static WIN_DEV_CACHE: OnceLock<Mutex<WinDevCache>> = OnceLock::new();

fn win_raw_devices(force: bool) -> (Vec<AudioDevice>, Vec<AudioDevice>) {
    let cache = WIN_DEV_CACHE.get_or_init(|| Mutex::new((None, Vec::new(), Vec::new())));
    if !force {
        if let Ok(g) = cache.lock() {
            if let Some(ts) = g.0 {
                if ts.elapsed() < Duration::from_millis(1500) && (!g.1.is_empty() || !g.2.is_empty()) {
                    return (g.1.clone(), g.2.clone());
                }
            }
        }
    }
    let Some(json_str) = engine_ffi::list_win_devices_json() else {
        return (Vec::new(), Vec::new());
    };
    let Ok(val) = serde_json::from_str::<Value>(&json_str) else {
        return (Vec::new(), Vec::new());
    };
    let parse_arr = |k: &str| -> Vec<AudioDevice> {
        val.get(k)
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let pair = item.as_array()?;
                        let name = pair.first()?.as_str()?.to_string();
                        let desc = pair.get(1).and_then(|v| v.as_str()).unwrap_or(&name).to_string();
                        if name.is_empty() { None } else { Some(AudioDevice { name, desc }) }
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let sources = parse_arr("sources");
    let sinks = parse_arr("sinks");
    if let Ok(mut g) = cache.lock() {
        *g = (Some(Instant::now()), sources.clone(), sinks.clone());
    }
    (sources, sinks)
}

pub fn find_vbcable_sink(force: bool) -> String {
    if !IS_WIN {
        return virtual_sink();
    }
    let (_sources, sinks) = win_raw_devices(force);
    for &(play_hint, _cap, _lbl) in WIN_VIRTUAL_SINKS {
        if let Some(d) = sinks.iter().find(|d| d.name.to_lowercase().contains(play_hint)) {
            return d.name.clone();
        }
    }
    String::new()
}

pub fn virtual_mic_display_name(force: bool) -> String {
    if !IS_WIN {
        return virtual_mic_desc();
    }
    let (_sources, sinks) = win_raw_devices(force);
    for &(play_hint, _cap, lbl) in WIN_VIRTUAL_SINKS {
        if sinks.iter().any(|d| d.name.to_lowercase().contains(play_hint)) {
            return lbl.to_string();
        }
    }
    virtual_mic_desc()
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
        return WIN_VIRTUAL_SINKS.iter().any(|&(_, cap, _)| low.contains(cap));
    }
    false
}

pub fn list_devices(kind: &str, force: bool) -> Vec<AudioDevice> {
    if IS_WIN {
        let (sources, sinks) = win_raw_devices(force);
        let raw = if kind == "sources" { sources } else { sinks };
        return raw
            .into_iter()
            .filter(|d| {
                let low = d.name.to_lowercase();
                !WIN_VIRTUAL_SINKS.iter().any(|&(play, cap, _)| {
                    low.contains(if kind == "sources" { cap } else { play })
                })
            })
            .collect();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let vnames = all_virtual_names();
        let mut items: Vec<AudioDevice> = Vec::new();
        let arr = pactl_list_json(kind);
        if !arr.is_empty() {
            for d in arr {
                let name = d.get("name").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let desc = d
                    .get("description")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&name)
                    .to_string();
                if !name.is_empty() && !name.ends_with(".monitor") && !vnames.contains(&name) {
                    items.push(AudioDevice { name, desc });
                }
            }
            return items;
        }
        // Fallback plain-text parsing
        if let Ok(txt) = pactl(&["list", kind]) {
            for raw_ln in txt.lines() {
                let ln = raw_ln.trim();
                if let Some(rest) = ln.strip_prefix("Name:") {
                    let cur_name = rest.trim().to_string();
                    items.push(AudioDevice { name: cur_name.clone(), desc: cur_name });
                } else if let Some(rest) = ln.strip_prefix("Description:") {
                    if let Some(last) = items.last_mut() {
                        last.desc = rest.trim().to_string();
                    }
                }
            }
        }
        items
            .into_iter()
            .filter(|d| !d.name.is_empty() && !d.name.ends_with(".monitor") && !vnames.contains(&d.name))
            .collect()
    }
    #[cfg(target_os = "windows")]
    unreachable!()
}

pub fn default_device(kind: &str) -> String {
    if IS_WIN {
        return String::new();
    }
    let arg = if kind == "sources" { "get-default-source" } else { "get-default-sink" };
    pactl(&[arg]).map(|s| s.trim().to_string()).unwrap_or_default()
}

pub fn set_default_source(name: &str) -> Result<(), String> {
    if IS_WIN || name.is_empty() {
        return Ok(());
    }
    pactl(&["set-default-source", name]).map(|_| ())
}

pub fn sink_exists(name: &str) -> bool {
    if IS_WIN {
        return false;
    }
    pactl(&["list", "short", "sinks"])
        .map(|txt| txt.lines().any(|l| l.split('\t').nth(1) == Some(name)))
        .unwrap_or(false)
}

pub fn source_exists(name: &str) -> bool {
    if IS_WIN {
        return false;
    }
    pactl(&["list", "short", "sources"])
        .map(|txt| txt.lines().any(|l| l.split('\t').nth(1) == Some(name)))
        .unwrap_or(false)
}

#[cfg(not(target_os = "windows"))]
fn pid_alive(pid: Option<u32>) -> bool {
    let Some(p) = pid else { return true };
    if p == 0 || is_flatpak() {
        return true;
    }
    let rc = unsafe { libc::kill(p as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    let err = std::io::Error::last_os_error().raw_os_error().unwrap_or(0);
    err != libc::ESRCH
}

#[cfg(not(target_os = "windows"))]
fn pw_relink_capture(capture_node: &str, bad_sources: &HashSet<String>, real_mic: &str) -> bool {
    if capture_node.is_empty() || real_mic.is_empty() {
        return false;
    }
    let Ok(out_o) = Command::new("pw-link").arg("-o").stderr(Stdio::null()).output() else { return false };
    let Ok(out_i) = Command::new("pw-link").arg("-i").stderr(Stdio::null()).output() else { return false };
    let Ok(out_l) = Command::new("pw-link").arg("-l").stderr(Stdio::null()).output() else { return false };
    if !out_o.status.success() || !out_i.status.success() || !out_l.status.success() {
        return false;
    }
    let out_ports: Vec<String> = String::from_utf8_lossy(&out_o.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| l.starts_with(&format!("{real_mic}:")))
        .collect();
    let in_ports: Vec<String> = String::from_utf8_lossy(&out_i.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| l.starts_with(&format!("{capture_node}:")))
        .collect();

    let mut cur_port = String::new();
    let mut unlinked = 0usize;
    for raw in String::from_utf8_lossy(&out_l.stdout).lines() {
        if !raw.starts_with(' ') {
            cur_port = raw.trim().to_string();
        } else if cur_port.starts_with(&format!("{capture_node}:")) {
            if let Some((_, rhs)) = raw.split_once("|<-") {
                let src_port = rhs.trim();
                let src_node = src_port.rsplit_once(':').map(|(a, _)| a).unwrap_or(src_port);
                if bad_sources.contains(src_node) {
                    if let Ok(st) = Command::new("pw-link")
                        .args(["-d", "--", src_port, &cur_port])
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status()
                    {
                        if st.success() {
                            unlinked += 1;
                        }
                    }
                }
            }
        }
    }
    if out_ports.is_empty() || in_ports.is_empty() {
        return unlinked > 0;
    }
    let mut linked = 0usize;
    let pairs: Vec<(&str, &str)> = if in_ports.len() == 1 && out_ports.len() > 1 {
        out_ports.iter().map(|op| (op.as_str(), in_ports[0].as_str())).collect()
    } else {
        in_ports
            .iter()
            .enumerate()
            .map(|(i, ip)| (out_ports[i.min(out_ports.len() - 1)].as_str(), ip.as_str()))
            .collect()
    };
    for (op, ip) in pairs {
        if let Ok(st) = Command::new("pw-link")
            .args(["--", op, ip])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
        {
            if st.success() {
                linked += 1;
            }
        }
    }
    unlinked > 0 || linked > 0
}

pub fn inspect_virtual_graph(my_pid: Option<u32>) -> VirtualGraphInfo {
    #[cfg(target_os = "windows")]
    {
        let _ = my_pid;
        VirtualGraphInfo::default()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut info = VirtualGraphInfo::default();
        if IS_WIN {
            return info;
        }
        let sources = pactl_list_json("sources");
        let sinks = pactl_list_json("sinks");
        let source_outputs = pactl_list_json("source-outputs");
        let sink_inputs = pactl_list_json("sink-inputs");

        let vm = virtual_mic();
        let vs = virtual_sink();
        let em = echo_mic();
        let vmon = format!("{vs}.monitor");

        let vm_idxs: HashSet<i64> = sources
            .iter()
            .filter(|s| s.get("name").and_then(|v| v.as_str()) == Some(vm.as_str()))
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        let vmon_idxs: HashSet<i64> = sources
            .iter()
            .filter(|s| s.get("name").and_then(|v| v.as_str()) == Some(vmon.as_str()))
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        let all_vsrc = all_virtual_sources();
        let all_vsrc_idxs: HashSet<i64> = sources
            .iter()
            .filter(|s| s.get("name").and_then(|v| v.as_str()).map(|n| all_vsrc.contains(n)).unwrap_or(false))
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        let em_idxs: HashSet<i64> = sources
            .iter()
            .filter(|s| {
                s.get("name")
                    .and_then(|v| v.as_str())
                    .map(|n| n == em.as_str() || n == "N3K0_VoiceChanger_AEC")
                    .unwrap_or(false)
            })
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        let mut bad_cap_idxs = all_vsrc_idxs;
        bad_cap_idxs.extend(&vm_idxs);
        bad_cap_idxs.extend(&vmon_idxs);

        let aec_cap_node = format!("{em}_Cap");
        let cap_nodes: HashSet<String> = HashSet::from([
            pw_cap_node(),
            "n3k0_mic_capture".to_string(),
            aec_cap_node.clone(),
        ]);
        let mon_node_aec = format!("{em}_Mon");
        let mut seen = HashSet::new();

        for so in &source_outputs {
            let src = so.get("source").and_then(|v| v.as_i64()).unwrap_or(-1);
            let props = so.get("properties").and_then(|v| v.as_object());
            let app = props.and_then(|p| p.get("application.name")).and_then(|v| v.as_str()).unwrap_or("").trim();
            let node = props.and_then(|p| p.get("node.name")).and_then(|v| v.as_str()).unwrap_or("").trim();
            if bad_cap_idxs.contains(&src) {
                let is_aec_ok = em_idxs.contains(&src) && node != aec_cap_node;
                if !is_aec_ok && (app == "N3K0 Voice Changer" || cap_nodes.contains(node)) {
                    info.self_capture = true;
                } else if node == mon_node_aec && vmon_idxs.contains(&src) {
                    info.aec_bad_mon = true;
                }
            }
            if vm_idxs.contains(&src) {
                let name = if !app.is_empty() { app } else { node };
                if name.is_empty() || name == "N3K0 Voice Changer" || cap_nodes.contains(node) || node == mon_node_aec {
                    continue;
                }
                let low = name.to_lowercase();
                if seen.insert(low) {
                    info.connected_apps.push(name.chars().take(28).collect());
                }
            }
        }

        let vs_idxs: HashSet<i64> = sinks
            .iter()
            .filter(|s| s.get("name").and_then(|v| v.as_str()) == Some(vs.as_str()))
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        let n3k0_out_nodes: HashSet<String> = HashSet::from([
            pw_out_node(),
            pw_mon_node(),
            "n3k0_processed_voice".to_string(),
            "n3k0_voice_monitor".to_string(),
        ]);
        let mut n3k0_pids = Vec::new();
        for si in &sink_inputs {
            let sink = si.get("sink").and_then(|v| v.as_i64()).unwrap_or(-1);
            if !vs_idxs.contains(&sink) {
                continue;
            }
            let props = si.get("properties").and_then(|v| v.as_object());
            let app = props.and_then(|p| p.get("application.name")).and_then(|v| v.as_str()).unwrap_or("").trim();
            let node = props.and_then(|p| p.get("node.name")).and_then(|v| v.as_str()).unwrap_or("").trim();
            let pid = props
                .and_then(|p| p.get("application.process.id"))
                .and_then(|v| v.as_str().and_then(|s| s.trim().parse::<u32>().ok()).or_else(|| v.as_u64().map(|x| x as u32)));
            if !pid_alive(pid) {
                continue;
            }
            let is_n3k0 = app == "N3K0 Voice Changer" || n3k0_out_nodes.contains(node);
            if is_n3k0 {
                n3k0_pids.push(pid);
            } else {
                info.stray_writers.push(if !app.is_empty() { app.to_string() } else { node.to_string() });
            }
        }
        info.duplicate_n3k0 = n3k0_pids.len() > 1
            || (!is_flatpak() && my_pid.is_some() && n3k0_pids.iter().any(|p| p.is_some() && *p != my_pid));
        info
    }
}

pub fn evacuate_stray_sink_writers(fallback_sink: &str) -> Vec<String> {
    #[cfg(target_os = "windows")]
    {
        let _ = fallback_sink;
        Vec::new()
    }
    #[cfg(not(target_os = "windows"))]
    {
        let mut moved = Vec::new();
        if IS_WIN {
            return moved;
        }
        let vs = virtual_sink();
        let sinks = pactl_list_json("sinks");
        let vs_idxs: HashSet<i64> = sinks
            .iter()
            .filter(|s| s.get("name").and_then(|v| v.as_str()) == Some(vs.as_str()))
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        if vs_idxs.is_empty() {
            return moved;
        }
        let bad = all_virtual_sinks();
        let target = if !fallback_sink.is_empty() && !bad.contains(fallback_sink) && sink_exists(fallback_sink) {
            fallback_sink.to_string()
        } else {
            let cur = default_device("sinks");
            if !cur.is_empty() && !bad.contains(&cur) {
                cur
            } else {
                list_devices("sinks", true).into_iter().next().map(|d| d.name).unwrap_or_default()
            }
        };
        if target.is_empty() || bad.contains(&target) {
            return moved;
        }
        let n3k0_out: HashSet<String> = HashSet::from([
            pw_out_node(), pw_mon_node(),
            "n3k0_processed_voice".into(), "n3k0_voice_monitor".into(),
        ]);
        for si in pactl_list_json("sink-inputs") {
            let sink = si.get("sink").and_then(|v| v.as_i64()).unwrap_or(-1);
            if !vs_idxs.contains(&sink) {
                continue;
            }
            let props = si.get("properties").and_then(|v| v.as_object());
            let app = props.and_then(|p| p.get("application.name")).and_then(|v| v.as_str()).unwrap_or("").trim();
            let node = props.and_then(|p| p.get("node.name")).and_then(|v| v.as_str()).unwrap_or("").trim();
            if app == "N3K0 Voice Changer" || n3k0_out.contains(node) {
                continue;
            }
            if let Some(idx) = si.get("index").and_then(|v| v.as_i64()) {
                if pactl(&["move-sink-input", &idx.to_string(), &target]).is_ok() {
                    moved.push(if !app.is_empty() { app.to_string() } else { node.to_string() });
                }
            }
        }
        moved
    }
}

pub fn ensure_no_feedback(real_mic: &str, echo_active: bool) -> usize {
    #[cfg(target_os = "windows")]
    {
        let _ = (real_mic, echo_active);
        0
    }
    #[cfg(not(target_os = "windows"))]
    {
        if IS_WIN || real_mic.is_empty() || all_virtual_names().contains(real_mic) {
            return 0;
        }
        let em = echo_mic();
        let sources = pactl_list_json("sources");
        let all_vsrc = all_virtual_sources();
        let bad_idxs: HashSet<i64> = sources
            .iter()
            .filter(|s| s.get("name").and_then(|v| v.as_str()).map(|n| all_vsrc.contains(n)).unwrap_or(false))
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        let em_idxs: HashSet<i64> = sources
            .iter()
            .filter(|s| {
                s.get("name")
                    .and_then(|v| v.as_str())
                    .map(|n| n == em.as_str() || n == "N3K0_VoiceChanger_AEC")
                    .unwrap_or(false)
            })
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        let mut bad_pw_all = all_vsrc;
        bad_pw_all.extend(all_virtual_sinks());
        let aec_cap_node = format!("{em}_Cap");
        let cap_nodes: HashSet<String> = HashSet::from([
            pw_cap_node(),
            "n3k0_mic_capture".into(),
            aec_cap_node.clone(),
        ]);
        let use_aec = echo_active && source_exists(&em);
        let mut moved = 0usize;
        for so in pactl_list_json("source-outputs") {
            let src = so.get("source").and_then(|v| v.as_i64()).unwrap_or(-1);
            if !bad_idxs.contains(&src) {
                continue;
            }
            let props = so.get("properties").and_then(|v| v.as_object());
            let app = props.and_then(|p| p.get("application.name")).and_then(|v| v.as_str()).unwrap_or("");
            let node = props.and_then(|p| p.get("node.name")).and_then(|v| v.as_str()).unwrap_or("");
            // Skip legitimate AEC capture when echo_active is true and this isn't {em}_Cap itself
            if use_aec && em_idxs.contains(&src) && node != aec_cap_node {
                continue;
            }
            if app == "N3K0 Voice Changer" || cap_nodes.contains(node) {
                let target_src = if use_aec && node != aec_cap_node {
                    em.as_str()
                } else {
                    real_mic
                };
                let mut bad_pw = bad_pw_all.clone();
                if use_aec && node != aec_cap_node {
                    bad_pw.remove(&em);
                    bad_pw.remove("N3K0_VoiceChanger_AEC");
                }
                let dont_rec = props
                    .and_then(|p| p.get("node.dont-reconnect"))
                    .and_then(|v| v.as_str())
                    .map(|s| s.eq_ignore_ascii_case("true"))
                    .unwrap_or(false);
                let mut done = false;
                if !dont_rec {
                    if let Some(idx) = so.get("index").and_then(|v| v.as_i64()) {
                        done = pactl(&["move-source-output", &idx.to_string(), target_src]).is_ok();
                    }
                }
                if !done && !node.is_empty() {
                    done = pw_relink_capture(node, &bad_pw, target_src);
                }
                if done {
                    moved += 1;
                }
            }
        }
        moved
    }
}

pub fn detach_virtual_clients(fallback_source: &str) -> usize {
    #[cfg(target_os = "windows")]
    {
        let _ = fallback_source;
        0
    }
    #[cfg(not(target_os = "windows"))]
    {
        if IS_WIN {
            return 0;
        }
        let mut moved = 0usize;
        let vm = virtual_mic();
        let vs = virtual_sink();
        let vnames = all_virtual_names();
        let sources = pactl_list_json("sources");
        let vm_idxs: HashSet<i64> = sources
            .iter()
            .filter(|s| s.get("name").and_then(|v| v.as_str()) == Some(vm.as_str()))
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        if !vm_idxs.is_empty() {
            let target = if !fallback_source.is_empty() && !vnames.contains(fallback_source) && source_exists(fallback_source) {
                fallback_source.to_string()
            } else {
                let cur = default_device("sources");
                if !cur.is_empty() && !vnames.contains(&cur) {
                    cur
                } else {
                    list_devices("sources", true).into_iter().next().map(|d| d.name).unwrap_or_default()
                }
            };
            if !target.is_empty() {
                let mut vm_set = HashSet::new();
                vm_set.insert(vm.clone());
                for so in pactl_list_json("source-outputs") {
                    let src = so.get("source").and_then(|v| v.as_i64()).unwrap_or(-1);
                    if vm_idxs.contains(&src) {
                        let mut done = false;
                        if let Some(idx) = so.get("index").and_then(|v| v.as_i64()) {
                            done = pactl(&["move-source-output", &idx.to_string(), &target]).is_ok();
                        }
                        if !done {
                            let node = so
                                .get("properties")
                                .and_then(|p| p.get("node.name"))
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            if !node.is_empty() {
                                done = pw_relink_capture(node, &vm_set, &target);
                            }
                        }
                        if done {
                            moved += 1;
                        }
                    }
                }
            }
        }
        // Evacuate stray playback streams targeting our internal sink
        let sinks = pactl_list_json("sinks");
        let vs_idxs: HashSet<i64> = sinks
            .iter()
            .filter(|s| s.get("name").and_then(|v| v.as_str()) == Some(vs.as_str()))
            .filter_map(|s| s.get("index").and_then(|v| v.as_i64()))
            .collect();
        if !vs_idxs.is_empty() {
            let bad = all_virtual_sinks();
            let n3k0_out: HashSet<String> = HashSet::from([pw_out_node(), "n3k0_virtual_out".to_string()]);
            let def_sink = {
                let c = default_device("sinks");
                if !c.is_empty() && !bad.contains(&c) {
                    c
                } else {
                    list_devices("sinks", true).into_iter().next().map(|d| d.name).unwrap_or_default()
                }
            };
            if !def_sink.is_empty() && !bad.contains(&def_sink) {
                for si in pactl_list_json("sink-inputs") {
                    let sink = si.get("sink").and_then(|v| v.as_i64()).unwrap_or(-1);
                    if !vs_idxs.contains(&sink) {
                        continue;
                    }
                    let props = si.get("properties").and_then(|v| v.as_object());
                    let app = props.and_then(|p| p.get("application.name")).and_then(|v| v.as_str()).unwrap_or("");
                    let node = props.and_then(|p| p.get("node.name")).and_then(|v| v.as_str()).unwrap_or("");
                    if app == "N3K0 Voice Changer" || n3k0_out.contains(node) {
                        continue;
                    }
                    if let Some(idx) = si.get("index").and_then(|v| v.as_i64()) {
                        if pactl(&["move-sink-input", &idx.to_string(), &def_sink]).is_ok() {
                            moved += 1;
                        }
                    }
                }
            }
        }
        moved
    }
}

pub struct VirtualMic {
    proc: Mutex<Option<Child>>,
}

impl Default for VirtualMic {
    fn default() -> Self {
        Self::new()
    }
}

impl VirtualMic {
    pub fn new() -> Self {
        Self { proc: Mutex::new(None) }
    }

    pub fn owned(&self) -> bool {
        if IS_WIN {
            return false;
        }
        if let Ok(mut g) = self.proc.lock() {
            if let Some(ref mut ch) = *g {
                return matches!(ch.try_wait(), Ok(None));
            }
        }
        false
    }

    pub fn ensure(&self) -> bool {
        if IS_WIN {
            return !find_vbcable_sink(true).is_empty();
        }
        #[cfg(not(target_os = "windows"))]
        {
            let vs = virtual_sink();
            let vm = virtual_mic();
            let mut g = self.proc.lock().unwrap();
            if let Some(ref mut ch) = *g {
                if matches!(ch.try_wait(), Ok(None)) && sink_exists(&vs) && source_exists(&vm) {
                    return true;
                }
                Self::kill_child(g.take());
            }
            if sink_exists(&vs) && source_exists(&vm) {
                return true;
            }
            let loop_name = vs.strip_suffix("_Sink").unwrap_or("N3K0_VoiceChanger").to_string();
            let src_extra = if virtual_prefix().is_empty() {
                ""
            } else {
                " priority.session=0 priority.driver=0"
            };
            let args = vec![
                "-n".to_string(),
                loop_name,
                "--capture-props".to_string(),
                format!(
                    "media.class=Audio/Sink node.name={vs} node.description=\"{}\" audio.position=[FL FR] priority.session=0 priority.driver=0",
                    virtual_sink_desc()
                ),
                "--playback-props".to_string(),
                format!(
                    "media.class=Audio/Source node.name={vm} node.description=\"{}\" audio.position=[FL FR]{src_extra}",
                    virtual_mic_desc()
                ),
            ];
            let Ok(mut child) = daemon_spawn::spawn_daemon("pw-loopback", &args) else {
                return false;
            };
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if sink_exists(&vs) && source_exists(&vm) {
                    *g = Some(child);
                    return true;
                }
                if !matches!(child.try_wait(), Ok(None)) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if sink_exists(&vs) && source_exists(&vm) {
                *g = Some(child);
                true
            } else {
                Self::kill_child(Some(child));
                false
            }
        }
        #[cfg(target_os = "windows")]
        unreachable!()
    }

    pub fn close(&self) {
        if let Ok(mut g) = self.proc.lock() {
            Self::kill_child(g.take());
        }
    }

    fn kill_child(child: Option<Child>) {
        if let Some(mut ch) = child {
            // Never signal an already-reaped PID (avoids PID-reuse hazard)
            if !matches!(ch.try_wait(), Ok(None)) {
                return;
            }
            #[cfg(not(target_os = "windows"))]
            unsafe {
                libc::kill(ch.id() as libc::pid_t, libc::SIGTERM);
            }
            #[cfg(target_os = "windows")]
            let _ = ch.kill();
            let deadline = Instant::now() + Duration::from_secs(2);
            while Instant::now() < deadline {
                if !matches!(ch.try_wait(), Ok(None)) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let _ = ch.kill();
            let _ = ch.wait();
        }
    }
}

impl Drop for VirtualMic {
    fn drop(&mut self) {
        self.close();
    }
}

pub struct EchoCancel {
    inner: Mutex<EchoInner>,
}

struct EchoInner {
    proc: Option<Child>,
    mic: String,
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
                proc: None,
                mic: String::new(),
                mon_sink: String::new(),
                win_active: false,
            }),
        }
    }

    pub fn active(&self) -> bool {
        if let Ok(mut g) = self.inner.lock() {
            if IS_WIN {
                return g.win_active;
            }
            if let Some(ref mut ch) = g.proc {
                return matches!(ch.try_wait(), Ok(None));
            }
        }
        false
    }

    pub fn set_win_active(&self, on: bool) {
        if let Ok(mut g) = self.inner.lock() {
            g.win_active = on;
        }
    }

    pub fn ensure(&self, paths: &AppPaths, mic_name: &str, mon_sink: &str) -> bool {
        #[cfg(target_os = "windows")]
        {
            let _ = (paths, mic_name, mon_sink);
            true
        }
        #[cfg(not(target_os = "windows"))]
        {
            if IS_WIN {
                return true;
            }
            if mic_name.is_empty() || all_virtual_names().contains(mic_name) {
                return false;
            }
            let em = echo_mic();
            let bad = all_virtual_sinks();
            let mut g = self.inner.lock().unwrap();
            let target_mon = if !mon_sink.is_empty() && !bad.contains(mon_sink) && sink_exists(mon_sink) {
                mon_sink.to_string()
            } else {
                let d = default_device("sinks");
                if !d.is_empty() && !bad.contains(&d) {
                    d
                } else {
                    list_devices("sinks", true).into_iter().next().map(|x| x.name).unwrap_or_default()
                }
            };
            if let Some(ref mut ch) = g.proc {
                if matches!(ch.try_wait(), Ok(None))
                    && g.mic == mic_name
                    && g.mon_sink == target_mon
                    && source_exists(&em)
                {
                    return true;
                }
            }
            let had_old = g.proc.is_some();
            VirtualMic::kill_child(g.proc.take());
            g.mic.clear();
            g.mon_sink.clear();
            if had_old {
                let end = Instant::now() + Duration::from_millis(500);
                while Instant::now() < end && source_exists(&em) {
                    std::thread::sleep(Duration::from_millis(30));
                }
            }
            let _ = fs::create_dir_all(&paths.config_dir);
            let mic_j = serde_json::to_string(mic_name).unwrap_or_else(|_| "\"\"".into());
            let mon_line = if target_mon.is_empty() {
                String::new()
            } else {
                let mon_j = serde_json::to_string(&target_mon).unwrap_or_else(|_| "\"\"".into());
                format!("                target.object       = {mon_j}\n")
            };
            let cfg = format!(
                r#"context.properties = {{
    log.level = 0
}}
context.spa-libs = {{
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}}
context.modules = [
    {{ name = libpipewire-module-rt }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-echo-cancel
        args = {{
            library.name = aec/libspa-aec-webrtc
            monitor.mode = true
            node.latency = 480/48000
            audio.channels = 1
            audio.position = [ MONO ]
            aec.args = {{
                webrtc.gain_control      = false
                webrtc.noise_suppression = false
                webrtc.high_pass_filter  = false
            }}
            capture.props = {{
                node.name           = "{em}_Cap"
                target.object       = {mic_j}
                node.passive        = true
                node.dont-reconnect = true
                node.dont-fallback  = true
            }}
            source.props = {{
                node.name        = "{em}"
                node.description = "{}"
                node.virtual     = true
                priority.session = 0
                priority.driver  = 0
            }}
            sink.props = {{
                node.name           = "{em}_Mon"
{mon_line}                node.passive        = true
                node.dont-reconnect = true
                node.dont-fallback  = true
                stream.capture.sink = true
            }}
        }}
    }}
]
"#,
                echo_mic_desc()
            );
            if fs::write(&paths.echo_conf_path, cfg.as_bytes()).is_err() {
                return false;
            }
            let args = vec!["-c".into(), paths.echo_conf_path.to_string_lossy().into_owned()];
            let Ok(mut child) = daemon_spawn::spawn_daemon("pipewire", &args) else {
                return false;
            };
            let deadline = Instant::now() + Duration::from_secs(3);
            while Instant::now() < deadline {
                if source_exists(&em) {
                    g.proc = Some(child);
                    g.mic = mic_name.to_string();
                    g.mon_sink = target_mon;
                    return true;
                }
                if !matches!(child.try_wait(), Ok(None)) {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            if source_exists(&em) {
                g.proc = Some(child);
                g.mic = mic_name.to_string();
                g.mon_sink = target_mon;
                true
            } else {
                VirtualMic::kill_child(Some(child));
                false
            }
        }
    }

    pub fn close(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.win_active = false;
            g.mic.clear();
            g.mon_sink.clear();
            VirtualMic::kill_child(g.proc.take());
        }
    }
}

impl Drop for EchoCancel {
    fn drop(&mut self) {
        self.close();
    }
}

// --------------------------------------------------------------------------- Pure-Rust WAV & Waveform Peaks

const MAX_DECODE_FILE_BYTES: u64 = 128 * 1024 * 1024; // 128 MiB
const MAX_DECODE_SAMPLES: usize = 48_000 * 60 * 15;   // 15 min @ 48 kHz (43.2M samples / ~173 MB f32)

/// Decode 16-bit, 24-bit, or 32-bit float WAV (mono or stereo) into mono 48 kHz float32.
/// Falls back to `ffmpeg` (with `-protocol_whitelist file` and duration/byte caps) for MP3/FLAC/OGG/M4A.
pub fn decode_audio_to_48k_mono(path: &Path) -> Result<Vec<f32>, String> {
    let meta = fs::metadata(path).map_err(|e| format!("Cannot read audio file: {e}"))?;
    if !meta.is_file() {
        return Err("Selected path is not a regular file".into());
    }
    if meta.len() > MAX_DECODE_FILE_BYTES {
        return Err("Audio file exceeds 128 MiB limit".into());
    }
    if path.extension().and_then(|s| s.to_str()).map(|s| s.eq_ignore_ascii_case("wav")).unwrap_or(false) {
        if let Ok(samples) = decode_wav_native(path) {
            return Ok(samples);
        }
    }
    #[allow(unused_mut)]
    let mut canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    #[cfg(windows)]
    {
        if let Some(s) = canon.to_str() {
            if let Some(stripped) = s.strip_prefix(r"\\?\") {
                if stripped.len() < 260 && !stripped.starts_with("UNC\\") {
                    canon = PathBuf::from(stripped);
                }
            }
        }
    }
    let max_pcm_bytes = (MAX_DECODE_SAMPLES * 4) as u64;
    let mut cmd = Command::new("ffmpeg");
    cmd.args(["-nostdin", "-v", "error", "-protocol_whitelist", "file", "-i"])
        .arg(&canon)
        .args(["-t", "600", "-ac", "1", "-ar", "48000", "-f", "f32le", "pipe:1"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("Could not decode file (install ffmpeg for MP3/FLAC/OGG): {e}"))?;

    // Drain stderr concurrently on a helper thread to prevent classic stdout/stderr pipe deadlock
    let err_thread = child.stderr.take().map(|mut stderr| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let mut tmp = [0u8; 2048];
            loop {
                match stderr.read(&mut tmp) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if buf.len() < 4096 {
                            let take = (4096 - buf.len()).min(n);
                            buf.extend_from_slice(&tmp[..take]);
                        }
                    }
                }
            }
            String::from_utf8_lossy(&buf).into_owned()
        })
    });

    let mut bytes = Vec::new();
    if let Some(stdout) = child.stdout.take() {
        let _ = stdout.take(max_pcm_bytes).read_to_end(&mut bytes);
    }
    let capped = (bytes.len() as u64) >= max_pcm_bytes;
    if capped {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| format!("ffmpeg wait failed: {e}"))?;
    let err_buf = err_thread
        .and_then(|t| t.join().ok())
        .unwrap_or_default();
    if !status.success() && !capped {
        return Err(format!("ffmpeg decode failed: {}", err_buf.trim()));
    }
    let n = bytes.len() / 4;
    let mut samples = Vec::with_capacity(n);
    for &ch in bytes.as_chunks::<4>().0 {
        let fv = f32::from_le_bytes(ch);
        samples.push(if fv.is_finite() { fv } else { 0.0 });
    }
    if samples.is_empty() {
        return Err("Decoded audio is empty".into());
    }
    Ok(samples)
}

pub fn decode_wav_native(path: &Path) -> Result<Vec<f32>, String> {
    let meta = fs::metadata(path).map_err(|e| e.to_string())?;
    if !meta.is_file() || meta.len() > MAX_DECODE_FILE_BYTES {
        return Err("WAV file missing or exceeds 128 MiB limit".into());
    }
    let data = fs::read(path).map_err(|e| e.to_string())?;
    if data.len() < 44 || &data[0..4] != b"RIFF" || &data[8..12] != b"WAVE" {
        return Err("Not a RIFF/WAVE file".into());
    }
    let mut pos = 12usize;
    let mut fmt_tag = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut pcm_slice: Option<&[u8]> = None;

    while pos.checked_add(8).is_some_and(|e| e <= data.len()) {
        let cid = &data[pos..pos + 4];
        let csz = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]) as usize;
        pos += 8;
        let Some(end) = pos.checked_add(csz) else { break; };
        if end > data.len() {
            break;
        }
        if cid == b"fmt " && csz >= 16 {
            fmt_tag = u16::from_le_bytes([data[pos], data[pos + 1]]);
            channels = u16::from_le_bytes([data[pos + 2], data[pos + 3]]);
            sample_rate = u32::from_le_bytes([data[pos + 4], data[pos + 5], data[pos + 6], data[pos + 7]]);
            bits_per_sample = u16::from_le_bytes([data[pos + 14], data[pos + 15]]);
            if fmt_tag == 0xFFFE && csz >= 40 {
                // WAVE_FORMAT_EXTENSIBLE subformat GUID first 2 bytes
                fmt_tag = u16::from_le_bytes([data[pos + 24], data[pos + 25]]);
            }
        } else if cid == b"data" {
            pcm_slice = Some(&data[pos..end]);
        }
        let Some(next_pos) = end.checked_add(csz & 1) else { break; };
        pos = next_pos;
    }

    let raw = pcm_slice.ok_or("Missing data chunk")?;
    if !(1..=16).contains(&channels) || !(8000..=384000).contains(&sample_rate) {
        return Err("Invalid WAV fmt header (unsupported channels or sample rate)".into());
    }
    let ch = channels as usize;
    let mut mono = Vec::new();
    match (fmt_tag, bits_per_sample) {
        (1, 16) => {
            let frames = (raw.len() / (2 * ch)).min(MAX_DECODE_SAMPLES);
            mono.reserve(frames);
            for f in 0..frames {
                let mut acc = 0.0f32;
                for c in 0..ch {
                    let o = (f * ch + c) * 2;
                    acc += i16::from_le_bytes([raw[o], raw[o + 1]]) as f32 / 32768.0;
                }
                mono.push(acc / ch as f32);
            }
        }
        (1, 24) => {
            let frames = (raw.len() / (3 * ch)).min(MAX_DECODE_SAMPLES);
            mono.reserve(frames);
            for f in 0..frames {
                let mut acc = 0.0f32;
                for c in 0..ch {
                    let o = (f * ch + c) * 3;
                    let mut v = (raw[o] as i32) | ((raw[o + 1] as i32) << 8) | ((raw[o + 2] as i32) << 16);
                    if (v & 0x800000) != 0 {
                        v |= !0xFFFFFF;
                    }
                    acc += v as f32 / 8388608.0;
                }
                mono.push(acc / ch as f32);
            }
        }
        (3, 32) => {
            let frames = (raw.len() / (4 * ch)).min(MAX_DECODE_SAMPLES);
            mono.reserve(frames);
            for f in 0..frames {
                let mut acc = 0.0f32;
                for c in 0..ch {
                    let o = (f * ch + c) * 4;
                    let fv = f32::from_le_bytes([raw[o], raw[o + 1], raw[o + 2], raw[o + 3]]);
                    acc += if fv.is_finite() { fv } else { 0.0 };
                }
                mono.push(acc / ch as f32);
            }
        }
        _ => return Err(format!("Unsupported WAV format tag={fmt_tag} bits={bits_per_sample}")),
    }

    if mono.is_empty() {
        return Err("WAV data chunk contains zero audio frames".into());
    }
    if sample_rate == 48000 {
        return Ok(mono);
    }
    // Linear resample to 48 kHz (capped to prevent OOM amplification)
    let out_len_f = ((mono.len() as f64) * 48000.0 / (sample_rate as f64)).round();
    if !out_len_f.is_finite() || out_len_f < 1.0 || out_len_f > MAX_DECODE_SAMPLES as f64 {
        return Err("Resampled WAV exceeds maximum allowed length".into());
    }
    let out_len = out_len_f as usize;
    let mut resampled = Vec::with_capacity(out_len);
    let step = sample_rate as f64 / 48000.0;
    let last_idx = mono.len() - 1;
    for i in 0..out_len {
        let p = i as f64 * step;
        let idx = (p as usize).min(last_idx);
        let next = (idx + 1).min(last_idx);
        let frac = (p - idx as f64) as f32;
        resampled.push(mono[idx] * (1.0 - frac) + mono[next] * frac);
    }
    Ok(resampled)
}

pub fn write_wav_16bit_48k_mono(path: &Path, samples: &[f32]) -> std::io::Result<()> {
    if let Some(par) = path.parent() {
        fs::create_dir_all(par)?;
    }
    let data_bytes = (samples.len() * 2) as u32;
    let mut f = File::create(path)?;
    f.write_all(b"RIFF")?;
    f.write_all(&(36u32.saturating_add(data_bytes)).to_le_bytes())?;
    f.write_all(b"WAVEfmt ")?;
    f.write_all(&16u32.to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?; // PCM
    f.write_all(&1u16.to_le_bytes())?; // mono
    f.write_all(&48000u32.to_le_bytes())?;
    f.write_all(&(48000u32 * 2).to_le_bytes())?;
    f.write_all(&2u16.to_le_bytes())?;
    f.write_all(&16u16.to_le_bytes())?;
    f.write_all(b"data")?;
    f.write_all(&data_bytes.to_le_bytes())?;
    let mut buf = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let clamped = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
        let q = (clamped * 32767.0).round() as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    f.write_all(&buf)?;
    Ok(())
}

/// O(1)-RAM chunked full-duration waveform peak extractor for 16-bit PCM WAV files.
pub fn extract_wav_peaks(path: &Path, bars: usize) -> (Vec<f32>, f64) {
    let Ok(mut f) = File::open(path) else { return (Vec::new(), 0.0) };
    let mut riff = [0u8; 12];
    if f.read_exact(&mut riff).is_err() || &riff[0..4] != b"RIFF" || &riff[8..12] != b"WAVE" {
        return (Vec::new(), 0.0);
    }
    let file_len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut pos = 12u64;
    let mut fmt_tag = 0u16;
    let mut ch = 0usize;
    let mut sr = 0u32;
    let mut bits = 0u16;
    let mut data_off = 0u64;
    let mut data_len = 0u64;

    while pos.checked_add(8).is_some_and(|e| e <= file_len) {
        if f.seek(SeekFrom::Start(pos)).is_err() {
            break;
        }
        let mut chdr = [0u8; 8];
        if f.read_exact(&mut chdr).is_err() {
            break;
        }
        let sz = u32::from_le_bytes([chdr[4], chdr[5], chdr[6], chdr[7]]) as u64;
        let body_off = pos + 8;
        if &chdr[0..4] == b"fmt " && sz >= 16 && body_off + 16 <= file_len {
            let mut fbuf = [0u8; 16];
            if f.read_exact(&mut fbuf).is_ok() {
                fmt_tag = u16::from_le_bytes([fbuf[0], fbuf[1]]);
                ch = u16::from_le_bytes([fbuf[2], fbuf[3]]) as usize;
                sr = u32::from_le_bytes([fbuf[4], fbuf[5], fbuf[6], fbuf[7]]);
                bits = u16::from_le_bytes([fbuf[14], fbuf[15]]);
            }
        } else if &chdr[0..4] == b"data" {
            data_off = body_off;
            data_len = sz.min(file_len.saturating_sub(data_off));
        }
        if fmt_tag != 0 && data_off != 0 {
            break;
        }
        let Some(next) = body_off.checked_add(sz).and_then(|v| v.checked_add(sz & 1)) else {
            break;
        };
        pos = next;
    }
    if fmt_tag != 1 || bits != 16 || sr == 0 || !(1..=16).contains(&ch) || data_off == 0 {
        return (Vec::new(), 0.0);
    }
    let frame_bytes = (ch * 2) as u64;
    let n_frames = (data_len / frame_bytes) as usize;
    if n_frames == 0 || bars == 0 {
        return (Vec::new(), 0.0);
    }
    let dur = n_frames as f64 / sr as f64;
    let mut peaks = Vec::with_capacity(bars);
    let sample_cap = 2048usize;
    let mut raw = vec![0u8; sample_cap * ch * 2];
    for b in 0..bars {
        let start = (b * n_frames) / bars;
        let end = ((b + 1) * n_frames) / bars;
        if start >= n_frames {
            break;
        }
        let take = end.saturating_sub(start).max(1).min(sample_cap);
        let want_bytes = take * ch * 2;
        if f.seek(SeekFrom::Start(data_off + (start as u64) * frame_bytes)).is_err() {
            peaks.push(0.0);
            continue;
        }
        let nread = f.read(&mut raw[..want_bytes]).unwrap_or(0);
        let mono_n = nread / (ch * 2);
        let stride = (mono_n / 64).max(1);
        let mut mx = 0i32;
        for j in (0..mono_n).step_by(stride) {
            let o = j * ch * 2;
            let v = (i16::from_le_bytes([raw[o], raw[o + 1]]) as i32).abs();
            if v > mx {
                mx = v;
            }
        }
        peaks.push((mx as f32 / 32768.0).min(1.0));
    }
    (peaks, dur)
}

pub fn find_paired_dry(wet_path: &Path) -> Option<PathBuf> {
    let stem = wet_path.file_stem()?.to_str()?;
    let direct = wet_path.with_file_name(format!("{stem}-original.wav"));
    if direct.exists() {
        return Some(direct);
    }
    if let Some(rest) = stem.strip_prefix("audition-") {
        let parts: Vec<&str> = rest.rsplitn(3, '-').collect();
        if parts.len() == 3
            && parts[0].len() == 3
            && parts[0].chars().all(|c| c.is_ascii_digit())
            && parts[1].len() == 6
            && parts[1].chars().all(|c| c.is_ascii_digit())
        {
            let base = parts[2];
            for cand_name in [format!("{base}-original.wav"), format!("test-{base}-original.wav")] {
                let cand = wet_path.with_file_name(cand_name);
                if cand.exists() {
                    return Some(cand);
                }
            }
        }
    }
    None
}

fn private_tmp_dir() -> PathBuf {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
        let uid = unsafe { libc::geteuid() };
        let ensure_owned_0700 = |dir: &Path| -> bool {
            let _ = fs::DirBuilder::new().mode(0o700).create(dir);
            if let Ok(m) = fs::symlink_metadata(dir) {
                if !m.file_type().is_symlink() && m.is_dir() && m.uid() == uid {
                    if (m.mode() & 0o077) != 0 {
                        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
                    }
                    return fs::symlink_metadata(dir)
                        .map(|m2| !m2.file_type().is_symlink() && m2.is_dir() && m2.uid() == uid && (m2.mode() & 0o077) == 0)
                        .unwrap_or(false);
                }
            }
            false
        };
        if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
            let trimmed = xdg.trim();
            if !trimmed.is_empty() {
                let p = PathBuf::from(trimmed);
                if let Ok(m) = fs::symlink_metadata(&p) {
                    if !m.file_type().is_symlink() && m.is_dir() && m.uid() == uid && (m.mode() & 0o077) == 0 {
                        let sub = p.join("n3k0-seek");
                        if ensure_owned_0700(&sub) {
                            return sub;
                        }
                    }
                }
            }
        }
        let sub = std::env::temp_dir().join(format!("n3k0-seek-{uid}"));
        if ensure_owned_0700(&sub) {
            return sub;
        }
        // Fallback to PID-scoped private dir if /tmp/n3k0-seek-{uid} is pre-created/unowned
        let pid_sub = std::env::temp_dir().join(format!("n3k0-seek-{uid}-{}", std::process::id()));
        let _ = ensure_owned_0700(&pid_sub);
        pid_sub
    }
    #[cfg(not(unix))]
    {
        std::env::temp_dir()
    }
}

/// Slice a WAV file from `frac` (0..1) into a private temporary file (mode 0600, `create_new`) for seeked playback.
pub fn slice_wav_from_fraction(src: &Path, frac: f64, tmp_dir: &Path) -> Result<(PathBuf, f64), String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let samples = decode_wav_native(src)?;
    let total_s = samples.len() as f64 / 48000.0;
    let start = ((frac.clamp(0.0, 0.99) * samples.len() as f64) as usize).min(samples.len().saturating_sub(1));
    let tail = &samples[start..];
    let _ = fs::create_dir_all(tmp_dir);
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let out = tmp_dir.join(format!("n3k0_seek_{}_{}_{}.wav", std::process::id(), stamp, seq));

    // Create exclusively with 0600 permissions on Unix (never follows symlinks or exposes recordings)
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts.open(&out).map_err(|e| e.to_string())?;
    let data_bytes = (tail.len() * 2) as u32;
    f.write_all(b"RIFF").map_err(|e| e.to_string())?;
    f.write_all(&(36u32.saturating_add(data_bytes)).to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(b"WAVEfmt ").map_err(|e| e.to_string())?;
    f.write_all(&16u32.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&1u16.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&1u16.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&48000u32.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&(48000u32 * 2).to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&2u16.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(&16u16.to_le_bytes()).map_err(|e| e.to_string())?;
    f.write_all(b"data").map_err(|e| e.to_string())?;
    f.write_all(&data_bytes.to_le_bytes()).map_err(|e| e.to_string())?;
    let mut buf = Vec::with_capacity(tail.len() * 2);
    for &s in tail {
        let clamped = if s.is_finite() { s.clamp(-1.0, 1.0) } else { 0.0 };
        let q = (clamped * 32767.0).round() as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    f.write_all(&buf).map_err(|e| e.to_string())?;
    Ok((out, total_s * (1.0 - frac.clamp(0.0, 0.99))))
}

/// Cross-platform sample playback helper (pw-play / paplay on Linux, PlaySoundW on Windows).
pub struct SamplePlayer {
    #[cfg(not(target_os = "windows"))]
    proc: Option<Child>,
    temp_file: Option<PathBuf>,
    started_at: Option<Instant>,
    start_frac: f64,
    total_dur: f64,
    playing_dry: bool,
}

impl Default for SamplePlayer {
    fn default() -> Self {
        Self::new()
    }
}

impl SamplePlayer {
    pub fn new() -> Self {
        Self {
            #[cfg(not(target_os = "windows"))]
            proc: None,
            temp_file: None,
            started_at: None,
            start_frac: 0.0,
            total_dur: 0.0,
            playing_dry: false,
        }
    }

    pub fn is_playing(&mut self) -> bool {
        #[cfg(not(target_os = "windows"))]
        {
            if let Some(ref mut ch) = self.proc {
                if matches!(ch.try_wait(), Ok(None)) {
                    return true;
                }
                self.proc = None;
                self.cleanup_tmp();
                self.started_at = None;
            }
            false
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(t0) = self.started_at {
                let rem = self.total_dur * (1.0 - self.start_frac);
                if t0.elapsed().as_secs_f64() < rem + 0.05 {
                    return true;
                }
                self.stop();
            }
            false
        }
    }

    pub fn playing_dry(&self) -> bool {
        self.playing_dry
    }

    pub fn progress_frac(&mut self) -> Option<f64> {
        if !self.is_playing() {
            return None;
        }
        let t0 = self.started_at?;
        if self.total_dur <= 0.01 {
            return Some(0.0);
        }
        Some((self.start_frac + t0.elapsed().as_secs_f64() / self.total_dur).clamp(0.0, 1.0))
    }

    pub fn play(&mut self, path: &Path, total_dur: f64, start_frac: f64, dry: bool) -> Result<(), String> {
        self.stop();
        let play_path = if start_frac > 0.01 {
            let (tmp, _rem) = slice_wav_from_fraction(path, start_frac, &private_tmp_dir())?;
            self.temp_file = Some(tmp.clone());
            tmp
        } else {
            path.to_path_buf()
        };

        #[cfg(not(target_os = "windows"))]
        {
            let child = Command::new("pw-play")
                .arg("--")
                .arg(&play_path)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .or_else(|_| {
                    Command::new("paplay")
                        .arg("--")
                        .arg(&play_path)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .spawn()
                });
            let child = match child {
                Ok(c) => c,
                Err(e) => {
                    self.cleanup_tmp();
                    return Err(format!("Could not start audio playback (pw-play/paplay): {e}"));
                }
            };
            self.proc = Some(child);
        }

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::ffi::OsStrExt;
            use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FILENAME, SND_NODEFAULT};
            let wide: Vec<u16> = play_path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
            let ok = unsafe { PlaySoundW(wide.as_ptr(), std::ptr::null_mut(), SND_FILENAME | SND_ASYNC | SND_NODEFAULT) };
            if ok == 0 {
                self.cleanup_tmp();
                return Err("Windows PlaySoundW failed".into());
            }
        }

        self.started_at = Some(Instant::now());
        self.start_frac = start_frac.clamp(0.0, 0.99);
        self.total_dur = total_dur.max(0.1);
        self.playing_dry = dry;
        Ok(())
    }

    pub fn stop(&mut self) {
        #[cfg(not(target_os = "windows"))]
        {
            if let Some(mut ch) = self.proc.take() {
                let _ = ch.kill();
                let _ = ch.wait();
            }
        }
        #[cfg(target_os = "windows")]
        {
            use windows_sys::Win32::Media::Audio::PlaySoundW;
            unsafe {
                PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
            }
        }
        self.started_at = None;
        self.cleanup_tmp();
    }

    fn cleanup_tmp(&mut self) {
        if let Some(p) = self.temp_file.take() {
            if fs::remove_file(&p).is_err() && p.exists() {
                // On Windows winmm may release the async handle a few milliseconds after PlaySoundW(NULL)
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(120));
                    let _ = fs::remove_file(&p);
                });
            }
        }
    }
}

impl Drop for SamplePlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub fn open_folder_in_os(dir: &Path) -> Result<(), String> {
    let _ = fs::create_dir_all(dir);
    #[cfg(target_os = "windows")]
    let res = Command::new("explorer").arg(dir).spawn();
    #[cfg(not(target_os = "windows"))]
    let res = Command::new("xdg-open").arg(dir).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn();
    match res {
        Ok(mut child) => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            Ok(())
        }
        Err(e) => Err(format!("Could not open folder: {e}")),
    }
}
