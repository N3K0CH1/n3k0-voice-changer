//! Linux PipeWire / PulseAudio device enumeration, persistent native `libpulse` graph
//! introspection & routing, `VirtualMic` (`pw-loopback`), and `EchoCancel` (WebRTC AEC).

use std::collections::HashSet;
#[cfg(not(target_os = "windows"))]
use std::fs;
#[cfg(not(target_os = "windows"))]
use std::path::Path;
#[cfg(not(target_os = "windows"))]
use std::process::{Child, Command, Stdio};
#[cfg(not(target_os = "windows"))]
use std::sync::{Mutex, OnceLock};
#[cfg(not(target_os = "windows"))]
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::config::{
    all_virtual_sources, echo_mic, pw_cap_node, pw_mon_node, pw_out_node, virtual_mic,
    virtual_sink,
};
#[cfg(not(target_os = "windows"))]
use crate::config::{
    all_virtual_names, all_virtual_sinks, echo_mic_desc, virtual_mic_desc, virtual_prefix,
    virtual_sink_desc, AppPaths,
};
#[cfg(not(target_os = "windows"))]
use crate::engine_ffi;

#[cfg(not(target_os = "windows"))]
use super::AudioDevice;
use super::VirtualGraphInfo;

/// Snapshot of PipeWire/PulseAudio graph objects (native `libpulse` or `pactl -f json`),
/// decoupled from OS I/O so graph analysis can be unit-tested deterministically on any platform.
#[derive(Debug, Clone, Default)]
pub struct GraphSnapshot {
    pub sources: Vec<Value>,
    pub sinks: Vec<Value>,
    pub source_outputs: Vec<Value>,
    pub sink_inputs: Vec<Value>,
}

/// Typed single-pass view over `GraphSnapshot` so all 4 graph inspection/remediation routines
/// walk clean structs instead of repeating untyped JSON-DOM lookups.
struct GraphNode<'a> {
    index: i64,
    name: &'a str,
}

#[cfg_attr(target_os = "windows", allow(dead_code))]
struct GraphStream<'a> {
    index: Option<i64>,
    target_index: i64,
    app_name: &'a str,
    node_name: &'a str,
    pid: Option<u32>,
    dont_reconnect: bool,
}

struct ParsedGraph<'a> {
    sources: Vec<GraphNode<'a>>,
    sinks: Vec<GraphNode<'a>>,
    source_outputs: Vec<GraphStream<'a>>,
    sink_inputs: Vec<GraphStream<'a>>,
}

impl<'a> ParsedGraph<'a> {
    fn from_snapshot(snap: &'a GraphSnapshot) -> Self {
        let parse_nodes = |vals: &'a [Value]| -> Vec<GraphNode<'a>> {
            vals.iter()
                .filter_map(|v| {
                    let index = v.get("index").and_then(|x| x.as_i64())?;
                    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("");
                    Some(GraphNode { index, name })
                })
                .collect()
        };
        let parse_streams = |vals: &'a [Value], target_key: &str| -> Vec<GraphStream<'a>> {
            vals.iter()
                .map(|v| {
                    let props = v.get("properties").and_then(|x| x.as_object());
                    let app_name = props
                        .and_then(|p| p.get("application.name"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .trim();
                    let node_name = props
                        .and_then(|p| p.get("node.name"))
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .trim();
                    let pid = props.and_then(|p| p.get("application.process.id")).and_then(|x| {
                        x.as_str()
                            .and_then(|s| s.trim().parse::<u32>().ok())
                            .or_else(|| x.as_u64().map(|n| n as u32))
                    });
                    let dont_reconnect = props
                        .and_then(|p| p.get("node.dont-reconnect"))
                        .and_then(|x| x.as_str())
                        .is_some_and(|s| s.eq_ignore_ascii_case("true"));
                    GraphStream {
                        index: v.get("index").and_then(|x| x.as_i64()),
                        target_index: v.get(target_key).and_then(|x| x.as_i64()).unwrap_or(-1),
                        app_name,
                        node_name,
                        pid,
                        dont_reconnect,
                    }
                })
                .collect()
        };
        Self {
            sources: parse_nodes(&snap.sources),
            sinks: parse_nodes(&snap.sinks),
            source_outputs: parse_streams(&snap.source_outputs, "source"),
            sink_inputs: parse_streams(&snap.sink_inputs, "sink"),
        }
    }

    fn source_indices_matching(&self, pred: impl Fn(&str) -> bool) -> HashSet<i64> {
        self.sources
            .iter()
            .filter(|n| pred(n.name))
            .map(|n| n.index)
            .collect()
    }

    fn sink_indices_matching(&self, pred: impl Fn(&str) -> bool) -> HashSet<i64> {
        self.sinks
            .iter()
            .filter(|n| pred(n.name))
            .map(|n| n.index)
            .collect()
    }
}

/// Pure, side-effect-free analyzer for PipeWire/PulseAudio virtual-mic graph health:
/// detects connected apps, self-capture feedback loops, bad AEC monitor links,
/// duplicate N3K0 instances, and stray applications writing into the virtual sink.
pub fn analyze_virtual_graph_snapshot<F>(
    snap: &GraphSnapshot,
    my_pid: Option<u32>,
    in_flatpak: bool,
    pid_is_alive: F,
) -> VirtualGraphInfo
where
    F: Fn(Option<u32>) -> bool,
{
    let mut info = VirtualGraphInfo::default();
    let g = ParsedGraph::from_snapshot(snap);
    let vm = virtual_mic();
    let vs = virtual_sink();
    let em = echo_mic();
    let vmon = format!("{vs}.monitor");

    let vm_idxs = g.source_indices_matching(|n| n == vm.as_str());
    let vmon_idxs = g.source_indices_matching(|n| n == vmon.as_str());
    let all_vsrc = all_virtual_sources();
    let all_vsrc_idxs = g.source_indices_matching(|n| all_vsrc.contains(n));
    let em_idxs = g.source_indices_matching(|n| n == em.as_str() || n == "N3K0_VoiceChanger_AEC");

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

    for so in &g.source_outputs {
        let src = so.target_index;
        let app = so.app_name;
        let node = so.node_name;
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
            if name.is_empty()
                || name == "N3K0 Voice Changer"
                || cap_nodes.contains(node)
                || node == mon_node_aec
            {
                continue;
            }
            let low = name.to_lowercase();
            if seen.insert(low) {
                info.connected_apps.push(name.chars().take(28).collect());
            }
        }
    }

    let vs_idxs = g.sink_indices_matching(|n| n == vs.as_str());
    let n3k0_out_nodes: HashSet<String> = HashSet::from([
        pw_out_node(),
        pw_mon_node(),
        "n3k0_processed_voice".to_string(),
        "n3k0_voice_monitor".to_string(),
    ]);
    let mut n3k0_pids = Vec::new();
    for si in &g.sink_inputs {
        if !vs_idxs.contains(&si.target_index) {
            continue;
        }
        if !pid_is_alive(si.pid) {
            continue;
        }
        let is_n3k0 = si.app_name == "N3K0 Voice Changer" || n3k0_out_nodes.contains(si.node_name);
        if is_n3k0 {
            n3k0_pids.push(si.pid);
        } else {
            info.stray_writers.push(if !si.app_name.is_empty() {
                si.app_name.to_string()
            } else {
                si.node_name.to_string()
            });
        }
    }
    info.duplicate_n3k0 = n3k0_pids.len() > 1
        || (!in_flatpak
            && my_pid.is_some()
            && n3k0_pids.iter().any(|p| p.is_some() && *p != my_pid));
    info
}

#[cfg(not(target_os = "windows"))]
fn is_flatpak() -> bool {
    std::env::var_os("FLATPAK_ID").is_some() || Path::new("/.flatpak-info").exists()
}

#[cfg(not(target_os = "windows"))]
pub fn spawn_daemon(prog: &str, args: &[String]) -> std::io::Result<Child> {
    use std::os::unix::process::CommandExt;
    use std::sync::mpsc::{self, Sender};
    use std::thread;

    type Req = (String, Vec<String>, Sender<std::io::Result<Child>>);
    static SPAWNER: OnceLock<Sender<Req>> = OnceLock::new();

    let tx = SPAWNER.get_or_init(|| {
        let (tx, rx) = mpsc::channel::<Req>();
        let _ = thread::Builder::new()
            .name("n3k0-spawner".into())
            .spawn(move || {
                while let Ok((p, a, resp)) = rx.recv() {
                    let mut cmd = Command::new(&p);
                    cmd.args(&a)
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null());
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

#[cfg(not(target_os = "windows"))]
#[derive(Clone, Default)]
struct LinuxDevSnap {
    ts: Option<Instant>,
    sources: Vec<AudioDevice>,
    sinks: Vec<AudioDevice>,
    default_source: String,
    default_sink: String,
}

#[cfg(not(target_os = "windows"))]
static LINUX_DEV_CACHE: OnceLock<Mutex<LinuxDevSnap>> = OnceLock::new();

#[cfg(not(target_os = "windows"))]
fn parse_linux_devices_snapshot(json_str: &str) -> Option<LinuxDevSnap> {
    let val: Value = serde_json::from_str(json_str).ok()?;
    let parse_arr = |k: &str| -> Vec<AudioDevice> {
        val.get(k)
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let pair = item.as_array()?;
                        let name = pair.first()?.as_str()?.to_string();
                        let desc = pair
                            .get(1)
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&name)
                            .to_string();
                        if name.is_empty() {
                            None
                        } else {
                            Some(AudioDevice { name, desc })
                        }
                    })
                    .collect()
            })
            .unwrap_or_default()
    };
    let sources = parse_arr("sources");
    let sinks = parse_arr("sinks");
    if sources.is_empty() && sinks.is_empty() {
        return None;
    }
    Some(LinuxDevSnap {
        ts: Some(Instant::now()),
        sources,
        sinks,
        default_source: val
            .get("default_source")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        default_sink: val
            .get("default_sink")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
    })
}

#[cfg(not(target_os = "windows"))]
fn linux_native_devices(force: bool) -> Option<LinuxDevSnap> {
    let cache = LINUX_DEV_CACHE.get_or_init(|| Mutex::new(LinuxDevSnap::default()));
    if !force {
        let g = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ts) = g.ts {
            if ts.elapsed() < Duration::from_millis(800)
                && (!g.sources.is_empty() || !g.sinks.is_empty())
            {
                return Some(g.clone());
            }
        }
    }
    let json_str = engine_ffi::list_linux_devices_json()?;
    let snap = parse_linux_devices_snapshot(&json_str)?;
    let mut g = cache.lock().unwrap_or_else(|e| e.into_inner());
    *g = snap.clone();
    Some(snap)
}

pub fn invalidate_linux_dev_cache() {
    #[cfg(not(target_os = "windows"))]
    if let Some(cache) = LINUX_DEV_CACHE.get() {
        cache.lock().unwrap_or_else(|e| e.into_inner()).ts = None;
    }
}

#[cfg(not(target_os = "windows"))]
pub fn linux_list_devices_checked(kind: &str, force: bool) -> Result<Vec<AudioDevice>, String> {
    let vnames = all_virtual_names();
    if let Some(snap) = linux_native_devices(force) {
        let raw = if kind == "sources" {
            snap.sources
        } else {
            snap.sinks
        };
        return Ok(raw
            .into_iter()
            .filter(|d| {
                !d.name.is_empty() && !d.name.ends_with(".monitor") && !vnames.contains(&d.name)
            })
            .collect());
    }
    let mut items: Vec<AudioDevice> = Vec::new();
    let arr = pactl_list_json(kind);
    if !arr.is_empty() {
        for d in arr {
            let name = d
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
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
        return Ok(items);
    }
    let txt = pactl(&["list", kind])
        .map_err(|e| format!("Could not enumerate Linux audio {kind} via libpulse or pactl: {e}"))?;
    for raw_ln in txt.lines() {
        let ln = raw_ln.trim();
        if let Some(rest) = ln.strip_prefix("Name:") {
            let cur_name = rest.trim().to_string();
            items.push(AudioDevice {
                name: cur_name.clone(),
                desc: cur_name,
            });
        } else if let Some(rest) = ln.strip_prefix("Description:") {
            if let Some(last) = items.last_mut() {
                last.desc = rest.trim().to_string();
            }
        }
    }
    Ok(items
        .into_iter()
        .filter(|d| {
            !d.name.is_empty() && !d.name.ends_with(".monitor") && !vnames.contains(&d.name)
        })
        .collect())
}

#[cfg(not(target_os = "windows"))]
pub fn linux_list_devices(kind: &str, force: bool) -> Vec<AudioDevice> {
    linux_list_devices_checked(kind, force).unwrap_or_default()
}

#[cfg(not(target_os = "windows"))]
pub fn linux_default_device(kind: &str, force: bool) -> String {
    if let Some(snap) = linux_native_devices(force) {
        return if kind == "sources" {
            snap.default_source
        } else {
            snap.default_sink
        };
    }
    let arg = if kind == "sources" {
        "get-default-source"
    } else {
        "get-default-sink"
    };
    pactl(&[arg])
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

#[cfg(not(target_os = "windows"))]
pub fn linux_set_default_source(name: &str) -> Result<(), String> {
    if engine_ffi::linux_set_default_source(name) {
        invalidate_linux_dev_cache();
        return Ok(());
    }
    let res = pactl(&["set-default-source", "--", name]).map(|_| ());
    invalidate_linux_dev_cache();
    res
}

#[cfg(not(target_os = "windows"))]
pub fn linux_sink_exists(name: &str) -> bool {
    if let Some(snap) = linux_native_devices(true) {
        return snap.sinks.iter().any(|d| d.name == name);
    }
    pactl(&["list", "short", "sinks"])
        .map(|txt| txt.lines().any(|l| l.split('\t').nth(1) == Some(name)))
        .unwrap_or(false)
}

#[cfg(not(target_os = "windows"))]
pub fn linux_source_exists(name: &str) -> bool {
    if let Some(snap) = linux_native_devices(true) {
        return snap.sources.iter().any(|d| d.name == name);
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
    let Ok(pid_t) = libc::pid_t::try_from(p) else {
        return false;
    };
    if pid_t <= 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid_t, 0) };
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
    let Ok(out_o) = Command::new("pw-link")
        .arg("-o")
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    let Ok(out_i) = Command::new("pw-link")
        .arg("-i")
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
    let Ok(out_l) = Command::new("pw-link")
        .arg("-l")
        .stderr(Stdio::null())
        .output()
    else {
        return false;
    };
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
        out_ports
            .iter()
            .map(|op| (op.as_str(), in_ports[0].as_str()))
            .collect()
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

#[cfg(not(target_os = "windows"))]
fn linux_graph_snapshot_or_pactl() -> GraphSnapshot {
    if let Some(raw) = engine_ffi::linux_graph_snapshot_json() {
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            let take = |k: &str| {
                v.get(k)
                    .and_then(|a| a.as_array())
                    .cloned()
                    .unwrap_or_default()
            };
            return GraphSnapshot {
                sources: take("sources"),
                sinks: take("sinks"),
                source_outputs: take("source_outputs"),
                sink_inputs: take("sink_inputs"),
            };
        }
    }
    GraphSnapshot {
        sources: pactl_list_json("sources"),
        sinks: pactl_list_json("sinks"),
        source_outputs: pactl_list_json("source-outputs"),
        sink_inputs: pactl_list_json("sink-inputs"),
    }
}

#[cfg(not(target_os = "windows"))]
fn move_sink_input_native_or_pactl(idx: i64, sink_name: &str) -> bool {
    let Ok(u) = u32::try_from(idx) else {
        return false;
    };
    if engine_ffi::linux_move_sink_input(u, sink_name) {
        return true;
    }
    pactl(&["move-sink-input", "--", &u.to_string(), sink_name]).is_ok()
}

#[cfg(not(target_os = "windows"))]
fn move_source_output_native_or_pactl(idx: i64, source_name: &str) -> bool {
    let Ok(u) = u32::try_from(idx) else {
        return false;
    };
    if engine_ffi::linux_move_source_output(u, source_name) {
        return true;
    }
    pactl(&["move-source-output", "--", &u.to_string(), source_name]).is_ok()
}

#[cfg(not(target_os = "windows"))]
pub fn linux_inspect_virtual_graph(my_pid: Option<u32>) -> VirtualGraphInfo {
    let snap = linux_graph_snapshot_or_pactl();
    analyze_virtual_graph_snapshot(&snap, my_pid, is_flatpak(), pid_alive)
}

#[cfg(not(target_os = "windows"))]
pub fn linux_evacuate_stray_sink_writers(fallback_sink: &str) -> Vec<String> {
    let mut moved = Vec::new();
    let vs = virtual_sink();
    let snap = linux_graph_snapshot_or_pactl();
    let g = ParsedGraph::from_snapshot(&snap);
    let vs_idxs = g.sink_indices_matching(|n| n == vs.as_str());
    if vs_idxs.is_empty() {
        return moved;
    }
    let bad = all_virtual_sinks();
    let target = if !fallback_sink.is_empty()
        && !bad.contains(fallback_sink)
        && linux_sink_exists(fallback_sink)
    {
        fallback_sink.to_string()
    } else {
        let cur = linux_default_device("sinks", false);
        if !cur.is_empty() && !bad.contains(&cur) {
            cur
        } else {
            linux_list_devices("sinks", true)
                .into_iter()
                .next()
                .map(|d| d.name)
                .unwrap_or_default()
        }
    };
    if target.is_empty() || bad.contains(&target) {
        return moved;
    }
    let n3k0_out: HashSet<String> = HashSet::from([
        pw_out_node(),
        pw_mon_node(),
        "n3k0_processed_voice".into(),
        "n3k0_voice_monitor".into(),
    ]);
    for si in &g.sink_inputs {
        if !vs_idxs.contains(&si.target_index) {
            continue;
        }
        if si.app_name == "N3K0 Voice Changer" || n3k0_out.contains(si.node_name) {
            continue;
        }
        if let Some(idx) = si.index {
            if move_sink_input_native_or_pactl(idx, &target) {
                moved.push(if !si.app_name.is_empty() {
                    si.app_name.to_string()
                } else {
                    si.node_name.to_string()
                });
            }
        }
    }
    moved
}

#[cfg(not(target_os = "windows"))]
pub fn linux_ensure_no_feedback(real_mic: &str, echo_active: bool) -> usize {
    if real_mic.is_empty() || all_virtual_names().contains(real_mic) {
        return 0;
    }
    let em = echo_mic();
    let snap = linux_graph_snapshot_or_pactl();
    let g = ParsedGraph::from_snapshot(&snap);
    let all_vsrc = all_virtual_sources();
    let bad_idxs = g.source_indices_matching(|n| all_vsrc.contains(n));
    let em_idxs = g.source_indices_matching(|n| n == em.as_str() || n == "N3K0_VoiceChanger_AEC");
    let mut bad_pw_all = all_vsrc;
    bad_pw_all.extend(all_virtual_sinks());
    let aec_cap_node = format!("{em}_Cap");
    let cap_nodes: HashSet<String> = HashSet::from([
        pw_cap_node(),
        "n3k0_mic_capture".into(),
        aec_cap_node.clone(),
    ]);
    let use_aec = echo_active && !em_idxs.is_empty();
    let mut moved = 0usize;
    for so in &g.source_outputs {
        if !bad_idxs.contains(&so.target_index) {
            continue;
        }
        if use_aec && em_idxs.contains(&so.target_index) && so.node_name != aec_cap_node {
            continue;
        }
        if so.app_name == "N3K0 Voice Changer" || cap_nodes.contains(so.node_name) {
            let target_src = if use_aec && so.node_name != aec_cap_node {
                em.as_str()
            } else {
                real_mic
            };
            let mut bad_pw = bad_pw_all.clone();
            if use_aec && so.node_name != aec_cap_node {
                bad_pw.remove(&em);
                bad_pw.remove("N3K0_VoiceChanger_AEC");
            }
            let mut done = false;
            if !so.dont_reconnect {
                if let Some(idx) = so.index {
                    done = move_source_output_native_or_pactl(idx, target_src);
                }
            }
            if !done && !so.node_name.is_empty() {
                done = pw_relink_capture(so.node_name, &bad_pw, target_src);
            }
            if done {
                moved += 1;
            }
        }
    }
    moved
}

#[cfg(not(target_os = "windows"))]
pub fn linux_ensure_aec_monitor_target(fallback_sink: &str) -> usize {
    let em = echo_mic();
    let aec_mon_node = format!("{em}_Mon");
    let bad_sinks = all_virtual_sinks();
    let target_sink = if !fallback_sink.is_empty()
        && !bad_sinks.contains(fallback_sink)
        && linux_sink_exists(fallback_sink)
    {
        fallback_sink.to_string()
    } else {
        let cur = linux_default_device("sinks", false);
        if !cur.is_empty() && !bad_sinks.contains(&cur) {
            cur
        } else {
            linux_list_devices("sinks", true)
                .into_iter()
                .next()
                .map(|d| d.name)
                .unwrap_or_default()
        }
    };
    if target_sink.is_empty() || bad_sinks.contains(&target_sink) {
        return 0;
    }
    let target_mon = format!("{target_sink}.monitor");
    let snap = linux_graph_snapshot_or_pactl();
    let g = ParsedGraph::from_snapshot(&snap);
    let mut bad_mon_sources = HashSet::new();
    for s in &bad_sinks {
        bad_mon_sources.insert(format!("{s}.monitor"));
    }
    let bad_idxs = g.source_indices_matching(|n| bad_mon_sources.contains(n));
    let mut moved = 0usize;
    for so in &g.source_outputs {
        if so.node_name != aec_mon_node || !bad_idxs.contains(&so.target_index) {
            continue;
        }
        let mut done = false;
        if !so.dont_reconnect {
            if let Some(idx) = so.index {
                done = move_source_output_native_or_pactl(idx, &target_mon);
            }
        }
        if !done {
            let mut bad_pw = bad_mon_sources.clone();
            bad_pw.extend(bad_sinks.iter().cloned());
            done = pw_relink_capture(so.node_name, &bad_pw, &target_sink);
        }
        if done {
            moved += 1;
        }
    }
    moved
}

#[cfg(not(target_os = "windows"))]
pub fn linux_detach_virtual_clients(fallback_source: &str) -> usize {
    let mut moved = 0usize;
    let vm = virtual_mic();
    let vs = virtual_sink();
    let vnames = all_virtual_names();
    let snap = linux_graph_snapshot_or_pactl();
    let g = ParsedGraph::from_snapshot(&snap);
    let vm_idxs = g.source_indices_matching(|n| n == vm.as_str());
    if !vm_idxs.is_empty() {
        let target = if !fallback_source.is_empty()
            && !vnames.contains(fallback_source)
            && !fallback_source.ends_with(".monitor")
            && linux_source_exists(fallback_source)
        {
            fallback_source.to_string()
        } else {
            let cur = linux_default_device("sources", false);
            if !cur.is_empty() && !vnames.contains(&cur) && !cur.ends_with(".monitor") {
                cur
            } else {
                linux_list_devices("sources", true)
                    .into_iter()
                    .next()
                    .map(|d| d.name)
                    .unwrap_or_default()
            }
        };
        if !target.is_empty() {
            let mut vm_set = HashSet::new();
            vm_set.insert(vm.clone());
            for so in &g.source_outputs {
                if vm_idxs.contains(&so.target_index) {
                    let mut done = false;
                    if let Some(idx) = so.index {
                        done = move_source_output_native_or_pactl(idx, &target);
                    }
                    if !done && !so.node_name.is_empty() {
                        done = pw_relink_capture(so.node_name, &vm_set, &target);
                    }
                    if done {
                        moved += 1;
                    }
                }
            }
        }
    }
    let vs_idxs = g.sink_indices_matching(|n| n == vs.as_str());
    if !vs_idxs.is_empty() {
        let bad = all_virtual_sinks();
        let n3k0_out: HashSet<String> = HashSet::from([
            pw_out_node(),
            pw_mon_node(),
            "n3k0_processed_voice".to_string(),
            "n3k0_voice_monitor".to_string(),
        ]);
        let def_sink = {
            let c = linux_default_device("sinks", false);
            if !c.is_empty() && !bad.contains(&c) {
                c
            } else {
                linux_list_devices("sinks", true)
                    .into_iter()
                    .next()
                    .map(|d| d.name)
                    .unwrap_or_default()
            }
        };
        if !def_sink.is_empty() && !bad.contains(&def_sink) {
            for si in &g.sink_inputs {
                if !vs_idxs.contains(&si.target_index) {
                    continue;
                }
                if si.app_name == "N3K0 Voice Changer" || n3k0_out.contains(si.node_name) {
                    continue;
                }
                if let Some(idx) = si.index {
                    if move_sink_input_native_or_pactl(idx, &def_sink) {
                        moved += 1;
                    }
                }
            }
        }
    }
    moved
}

#[cfg(not(target_os = "windows"))]
pub fn kill_daemon_child(child: Option<Child>) {
    if let Some(mut ch) = child {
        if !matches!(ch.try_wait(), Ok(None)) {
            return;
        }
        unsafe {
            libc::kill(ch.id() as libc::pid_t, libc::SIGTERM);
        }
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

#[cfg(not(target_os = "windows"))]
pub fn linux_ensure_virtual_mic(slot: &Mutex<Option<Child>>) -> Result<(), String> {
    let vs = virtual_sink();
    let vm = virtual_mic();
    let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(ref mut ch) = *g {
        if matches!(ch.try_wait(), Ok(None)) && linux_sink_exists(&vs) && linux_source_exists(&vm) {
            return Ok(());
        }
        kill_daemon_child(g.take());
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end && (linux_sink_exists(&vs) || linux_source_exists(&vm)) {
            std::thread::sleep(Duration::from_millis(30));
        }
        invalidate_linux_dev_cache();
    }
    if linux_sink_exists(&vs) && linux_source_exists(&vm) {
        return Ok(());
    }
    let loop_name = vs
        .strip_suffix("_Sink")
        .unwrap_or("N3K0_VoiceChanger")
        .to_string();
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
    let mut child = spawn_daemon("pw-loopback", &args)
        .map_err(|e| format!("Could not launch `pw-loopback` (install PipeWire): {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if linux_sink_exists(&vs) && linux_source_exists(&vm) {
            *g = Some(child);
            return Ok(());
        }
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!(
                "`pw-loopback` exited early ({st}) — check that PipeWire is running"
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if linux_sink_exists(&vs) && linux_source_exists(&vm) {
        *g = Some(child);
        Ok(())
    } else {
        kill_daemon_child(Some(child));
        invalidate_linux_dev_cache();
        Err("Timed out waiting for PipeWire virtual mic node — check that PipeWire / pipewire-pulse is running".into())
    }
}

#[cfg(not(target_os = "windows"))]
pub fn linux_close_virtual_mic(slot: &Mutex<Option<Child>>) {
    let mut g = slot.lock().unwrap_or_else(|e| e.into_inner());
    let had_child = g.is_some();
    kill_daemon_child(g.take());
    if had_child {
        let vs = virtual_sink();
        let vm = virtual_mic();
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end && (linux_sink_exists(&vs) || linux_source_exists(&vm)) {
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    invalidate_linux_dev_cache();
}

#[cfg(not(target_os = "windows"))]
pub fn linux_ensure_echo_cancel(
    proc_slot: &mut Option<Child>,
    mic_slot: &mut String,
    mon_slot: &mut String,
    paths: &AppPaths,
    mic_name: &str,
    mon_sink: &str,
) -> Result<(), String> {
    if mic_name.is_empty() || all_virtual_names().contains(mic_name) {
        return Err("AEC requires a physical capture microphone".into());
    }
    let em = echo_mic();
    let bad = all_virtual_sinks();
    let target_mon =
        if !mon_sink.is_empty() && !bad.contains(mon_sink) && linux_sink_exists(mon_sink) {
            mon_sink.to_string()
        } else {
            let d = linux_default_device("sinks", false);
            if !d.is_empty() && !bad.contains(&d) {
                d
            } else {
                linux_list_devices("sinks", true)
                    .into_iter()
                    .next()
                    .map(|x| x.name)
                    .unwrap_or_default()
            }
        };
    if target_mon.is_empty() {
        kill_daemon_child(proc_slot.take());
        mic_slot.clear();
        mon_slot.clear();
        return Err("No physical playback sink found for PipeWire AEC monitor reference".into());
    }
    if let Some(ref mut ch) = proc_slot {
        if matches!(ch.try_wait(), Ok(None))
            && mic_slot == mic_name
            && mon_slot == &target_mon
            && linux_source_exists(&em)
        {
            return Ok(());
        }
    }
    let had_old = proc_slot.is_some();
    kill_daemon_child(proc_slot.take());
    mic_slot.clear();
    mon_slot.clear();
    if had_old {
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end && linux_source_exists(&em) {
            std::thread::sleep(Duration::from_millis(30));
        }
        invalidate_linux_dev_cache();
    }
    let _ = fs::create_dir_all(&paths.config_dir);
    let mic_j = serde_json::to_string(mic_name).unwrap_or_else(|_| "\"\"".into());
    let mon_j = serde_json::to_string(&target_mon).unwrap_or_else(|_| "\"\"".into());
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
                target.object       = {mon_j}
                node.passive        = true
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
    fs::write(&paths.echo_conf_path, cfg.as_bytes())
        .map_err(|e| format!("Could not write PipeWire AEC config: {e}"))?;
    let args = vec![
        "-c".into(),
        paths.echo_conf_path.to_string_lossy().into_owned(),
    ];
    let mut child = spawn_daemon("pipewire", &args)
        .map_err(|e| format!("Could not launch `pipewire` for WebRTC AEC3: {e}"))?;
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if linux_source_exists(&em) {
            *proc_slot = Some(child);
            *mic_slot = mic_name.to_string();
            *mon_slot = target_mon;
            return Ok(());
        }
        if let Ok(Some(st)) = child.try_wait() {
            return Err(format!(
                "PipeWire WebRTC AEC3 exited early ({st}); running without echo cancel"
            ));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if linux_source_exists(&em) {
        *proc_slot = Some(child);
        *mic_slot = mic_name.to_string();
        *mon_slot = target_mon;
        Ok(())
    } else {
        kill_daemon_child(Some(child));
        invalidate_linux_dev_cache();
        Err("PipeWire WebRTC AEC3 module unavailable (timed out); running without echo cancel".into())
    }
}

#[cfg(not(target_os = "windows"))]
pub fn linux_close_echo_cancel(proc_slot: &mut Option<Child>) {
    let had_child = proc_slot.is_some();
    kill_daemon_child(proc_slot.take());
    if had_child {
        let em = echo_mic();
        let end = Instant::now() + Duration::from_millis(500);
        while Instant::now() < end && linux_source_exists(&em) {
            std::thread::sleep(Duration::from_millis(30));
        }
    }
    invalidate_linux_dev_cache();
}

#[cfg(all(test, not(target_os = "windows")))]
mod linux_dev_tests {
    use super::*;

    #[test]
    fn parse_linux_devices_snapshot_treats_empty_snapshot_as_miss_for_pactl_fallback() {
        assert!(
            parse_linux_devices_snapshot(r#"{"sources":[],"sinks":[],"default_source":"","default_sink":""}"#)
                .is_none(),
            "empty native snapshot must return None so pactl fallback runs"
        );
        let snap = parse_linux_devices_snapshot(
            r#"{"sources":[["alsa_input.usb","USB Mic"]],"sinks":[],"default_source":"alsa_input.usb","default_sink":""}"#,
        )
        .expect("populated native snapshot should parse");
        assert_eq!(snap.sources.len(), 1);
        assert_eq!(snap.sources[0].name, "alsa_input.usb");
        assert_eq!(snap.default_source, "alsa_input.usb");
    }
}
