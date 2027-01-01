//! Hardened local IPC server & client shared between `n3k0-voice-changer` and `n3k0vc-ctl`.
//!
//! Security properties:
//! - Linux/Unix: private 0700 per-user directory, symlink-safe socket check, 0600 socket mode,
//!   `SO_PEERCRED` effective UID check on accept, bounded 1.2 s read deadline, 4 KiB line cap.
//! - Windows: owner-only protected SDDL DACL (`D:P(A;;GA;;;OW)`), `PIPE_REJECT_REMOTE_CLIENTS`,
//!   `FILE_FLAG_FIRST_PIPE_INSTANCE`, `FILE_FLAG_OVERLAPPED` with stop event and `CancelIoEx`.

#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::io::{BufRead, BufReader, Read, Write};
#[cfg(unix)]
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[cfg(unix)]
fn is_private_owned_dir(p: &Path, uid: u32) -> bool {
    use std::os::unix::fs::MetadataExt;
    match fs::symlink_metadata(p) {
        Ok(meta) => {
            !meta.file_type().is_symlink()
                && meta.is_dir()
                && meta.uid() == uid
                && (meta.mode() & 0o077) == 0
        }
        Err(_) => false,
    }
}

#[cfg(unix)]
fn try_private_dir(dir: &Path, base_name: &str, uid: u32) -> Option<PathBuf> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
    let _ = fs::DirBuilder::new().mode(0o700).create(dir);
    if let Ok(meta) = fs::symlink_metadata(dir) {
        if !meta.file_type().is_symlink() && meta.is_dir() && meta.uid() == uid {
            if (meta.mode() & 0o077) != 0 {
                let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
            }
            if is_private_owned_dir(dir, uid) && dir.join(base_name).to_string_lossy().len() < 96 {
                return Some(dir.to_path_buf());
            }
        }
    }
    None
}

#[cfg(unix)]
fn posix_ipc_dir(base_name: &str) -> PathBuf {
    let uid = unsafe { libc::geteuid() };
    if let Ok(xdg) = std::env::var("XDG_RUNTIME_DIR") {
        let trimmed = xdg.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            let cand = p.join(base_name);
            if is_private_owned_dir(&p, uid) && cand.to_string_lossy().len() < 96 {
                return p;
            }
        }
    }
    let tmp_sub = std::env::temp_dir().join(format!("n3k0-ipc-{uid}"));
    if let Some(ok) = try_private_dir(&tmp_sub, base_name, uid) {
        return ok;
    }
    // Never fall back to world-writable `/tmp`: use private user-owned cache/config dirs instead.
    if let Ok(cfg_home) = std::env::var("XDG_CONFIG_HOME") {
        let t = cfg_home.trim();
        if !t.is_empty() {
            let p = PathBuf::from(t).join("n3k0-ipc");
            if let Some(ok) = try_private_dir(&p, base_name, uid) {
                return ok;
            }
        }
    }
    if let Ok(home) = std::env::var("HOME") {
        let t = home.trim();
        if !t.is_empty() {
            let cache_root = PathBuf::from(t).join(".cache");
            let _ = fs::create_dir_all(&cache_root);
            let p = cache_root.join("n3k0-ipc");
            if let Some(ok) = try_private_dir(&p, base_name, uid) {
                return ok;
            }
            let short_p = PathBuf::from(t).join(".n3k0-ipc");
            if let Some(ok) = try_private_dir(&short_p, base_name, uid) {
                return ok;
            }
        }
    }
    tmp_sub
}

/// Returns the per-user base IPC name (used for both IPC endpoints and Windows single-instance mutex).
pub fn default_ipc_base() -> String {
    #[cfg(unix)]
    {
        let uid = unsafe { libc::geteuid() };
        format!("n3k0-voice-changer-v3-ipc-{uid}")
    }
    #[cfg(windows)]
    {
        use sha2::{Digest, Sha256};
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".to_string());
        let mut h = Sha256::new();
        h.update(user.as_bytes());
        let dig = hex_lower(&h.finalize());
        format!("n3k0-voice-changer-v3-ipc-{}", &dig[..12])
    }
}

/// Encodes raw bytes as lowercase hexadecimal (shared across IPC, updater, and VB-Cable SHA-256).
pub fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

/// Typed toggle argument (`on`, `off`, or `toggle`), preserving 100% v3/v4 wire syntax.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToggleArg {
    On,
    Off,
    Toggle,
}

impl ToggleArg {
    pub fn parse_opt(arg: Option<&str>) -> Result<Self, String> {
        let Some(raw) = arg else {
            return Ok(Self::Toggle);
        };
        let low = raw.trim().to_ascii_lowercase();
        match low.as_str() {
            "" | "toggle" => Ok(Self::Toggle),
            "1" | "on" | "true" | "yes" | "show" => Ok(Self::On),
            "0" | "off" | "false" | "no" | "hide" => Ok(Self::Off),
            _ => Err(format!(
                "invalid toggle value '{raw}' (expected on|off|toggle|1|0)"
            )),
        }
    }

    pub fn apply(self, current: bool) -> bool {
        match self {
            Self::On => true,
            Self::Off => false,
            Self::Toggle => !current,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::On => "on",
            Self::Off => "off",
            Self::Toggle => "toggle",
        }
    }
}

/// Typed voice mode target (`feminine`, `masculine`, or `toggle`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModeArg {
    Feminine,
    Masculine,
    Toggle,
}

impl ModeArg {
    pub fn parse_opt(arg: Option<&str>) -> Result<Self, String> {
        let Some(raw) = arg else {
            return Ok(Self::Toggle);
        };
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "toggle" => Ok(Self::Toggle),
            "fem" | "feminine" | "0" | "0.0" | "false" => Ok(Self::Feminine),
            "masc" | "masculine" | "1" | "1.0" | "true" => Ok(Self::Masculine),
            _ => Err(format!(
                "invalid mode value '{raw}' (expected fem|masc|toggle)"
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Feminine => "fem",
            Self::Masculine => "masc",
            Self::Toggle => "toggle",
        }
    }
}

/// Typed local IPC / HTTP / CLI control command with 100% v3/v4 text wire compatibility.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCommand {
    Status,
    Focus,
    Toggle,
    Start,
    Stop,
    Bypass(ToggleArg),
    Monitor(ToggleArg),
    Mute(ToggleArg),
    FlashSr(ToggleArg),
    PcNsf(ToggleArg),
    Mode(ModeArg),
    Preset(String),
    Persona(ToggleArg),
    Hud(ToggleArg),
    Workspace(u8),
}

impl std::str::FromStr for ControlCommand {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.contains(['\r', '\n', '\0']) {
            return Err("invalid control character in command".into());
        }
        let trimmed = s.trim();
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        if parts.is_empty() {
            return Err("empty command".into());
        }
        let cmd = parts[0].to_ascii_lowercase();
        let arg = parts.get(1).copied();
        let reject_extra = |max_args: usize| -> Result<(), String> {
            if parts.len() > max_args + 1 {
                Err(format!(
                    "unexpected extra argument(s) for '{cmd}': {}",
                    parts[max_args + 1..].join(" ")
                ))
            } else {
                Ok(())
            }
        };
        match cmd.as_str() {
            "status" => {
                reject_extra(0)?;
                Ok(Self::Status)
            }
            "focus" => {
                reject_extra(0)?;
                Ok(Self::Focus)
            }
            "toggle" => {
                reject_extra(0)?;
                Ok(Self::Toggle)
            }
            "start" => {
                reject_extra(0)?;
                Ok(Self::Start)
            }
            "stop" => {
                reject_extra(0)?;
                Ok(Self::Stop)
            }
            "bypass" => {
                reject_extra(1)?;
                Ok(Self::Bypass(ToggleArg::parse_opt(arg)?))
            }
            "monitor" => {
                reject_extra(1)?;
                Ok(Self::Monitor(ToggleArg::parse_opt(arg)?))
            }
            "mute" => {
                reject_extra(1)?;
                Ok(Self::Mute(ToggleArg::parse_opt(arg)?))
            }
            "flashsr" => {
                reject_extra(1)?;
                Ok(Self::FlashSr(ToggleArg::parse_opt(arg)?))
            }
            "pcnsf" => {
                reject_extra(1)?;
                Ok(Self::PcNsf(ToggleArg::parse_opt(arg)?))
            }
            "mode" => {
                reject_extra(1)?;
                Ok(Self::Mode(ModeArg::parse_opt(arg)?))
            }
            "preset" => {
                // Preserve exact internal spacing for custom preset names (e.g. "My  Voice").
                let name = trimmed[parts[0].len()..].trim();
                if name.is_empty() {
                    Err("missing preset name".into())
                } else {
                    Ok(Self::Preset(name.to_string()))
                }
            }
            "persona" => {
                reject_extra(1)?;
                Ok(Self::Persona(ToggleArg::parse_opt(arg)?))
            }
            "hud" => {
                reject_extra(1)?;
                Ok(Self::Hud(ToggleArg::parse_opt(arg)?))
            }
            "workspace" => {
                reject_extra(1)?;
                let raw = arg.unwrap_or("");
                match raw.parse::<i32>() {
                    Ok(widx) if (0..=5).contains(&widx) => Ok(Self::Workspace(widx as u8)),
                    Ok(widx) => Err(format!("workspace out of range: {widx}")),
                    Err(_) => Err(format!("invalid workspace: {raw}")),
                }
            }
            _ => Err(format!("unknown command: {cmd}")),
        }
    }
}

impl std::fmt::Display for ControlCommand {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Status => f.write_str("status"),
            Self::Focus => f.write_str("focus"),
            Self::Toggle => f.write_str("toggle"),
            Self::Start => f.write_str("start"),
            Self::Stop => f.write_str("stop"),
            Self::Bypass(t) => write!(f, "bypass {}", t.as_str()),
            Self::Monitor(t) => write!(f, "monitor {}", t.as_str()),
            Self::Mute(t) => write!(f, "mute {}", t.as_str()),
            Self::FlashSr(t) => write!(f, "flashsr {}", t.as_str()),
            Self::PcNsf(t) => write!(f, "pcnsf {}", t.as_str()),
            Self::Mode(m) => write!(f, "mode {}", m.as_str()),
            Self::Preset(name) => write!(f, "preset {name}"),
            Self::Persona(t) => write!(f, "persona {}", t.as_str()),
            Self::Hud(t) => write!(f, "hud {}", t.as_str()),
            Self::Workspace(idx) => write!(f, "workspace {idx}"),
        }
    }
}

/// Typed `/status` payload shared between GUI, IPC, and local HTTP API.
#[derive(Debug, Clone, PartialEq)]
pub struct StatusSnapshot {
    pub version: String,
    pub state: String,
    pub live: bool,
    pub mode: String,
    pub preset: String,
    pub bypass: bool,
    pub muted: bool,
    pub monitor: bool,
    pub flashsr: bool,
    pub pcnsf: bool,
    pub persona: bool,
    pub engine: String,
    pub f0_in: f64,
    pub f0_out: f64,
    pub lat_ms: f64,
    pub connected_apps: Vec<String>,
}

impl StatusSnapshot {
    pub fn to_json_value(&self) -> Value {
        json!({
            "version": self.version,
            "state": self.state,
            "live": self.live,
            "mode": self.mode,
            "preset": self.preset,
            "bypass": self.bypass,
            "muted": self.muted,
            "monitor": self.monitor,
            "flashsr": self.flashsr,
            "pcnsf": self.pcnsf,
            "persona": self.persona,
            "engine": self.engine,
            "f0_in": self.f0_in,
            "f0_out": self.f0_out,
            "lat_ms": self.lat_ms,
            "connected_apps": self.connected_apps,
        })
    }
}

/// Canonical JSON reply structure shared between IPC and HTTP API endpoints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReply {
    pub ok: bool,
    pub msg: String,
}

impl CommandReply {
    pub fn ok() -> Self {
        Self {
            ok: true,
            msg: String::new(),
        }
    }

    pub fn from_tuple((ok, msg): (bool, String)) -> Self {
        Self { ok, msg }
    }

    pub fn to_json_value(&self) -> Value {
        let mut payload = json!({ "ok": self.ok });
        if !self.msg.is_empty() {
            if let Some(obj) = payload.as_object_mut() {
                obj.insert(
                    if self.ok { "msg" } else { "error" }.to_string(),
                    Value::String(self.msg.clone()),
                );
            }
        }
        payload
    }

    pub fn to_json_line(&self) -> String {
        let mut s = self.to_json_value().to_string();
        s.push('\n');
        s
    }
}

/// Sends a CLI control command to a running N3K0 instance and returns either the JSON reply
/// or a human-readable error message. Shared by `n3k0vc-ctl` and `n3k0-voice-changer --ctl`.
pub fn run_ctl_command(cmd: &str, timeout_ms: u64) -> Result<String, String> {
    match send_ipc_command(cmd, timeout_ms) {
        None => Err("N3K0 Voice Changer is not running.".into()),
        Some(resp) if resp.trim().is_empty() => {
            Err("empty or timed-out IPC response from N3K0 Voice Changer.".into())
        }
        Some(resp) => {
            if let Ok(val) = serde_json::from_str::<Value>(&resp) {
                if val.get("ok").and_then(|v| v.as_bool()) == Some(false) {
                    let msg = val
                        .get("error")
                        .and_then(|e| e.as_str())
                        .unwrap_or("command failed")
                        .to_string();
                    return Err(format!("{resp}\n{msg}"));
                }
            }
            Ok(resp)
        }
    }
}

/// Returns the platform-specific IPC endpoint name (Unix socket path or Windows pipe path).
pub fn ipc_server_name() -> String {
    let base = if let Ok(ov) = std::env::var("N3K0_IPC_NAME") {
        let t = ov.trim().to_string();
        if !t.is_empty() {
            t
        } else {
            default_ipc_base()
        }
    } else {
        default_ipc_base()
    };

    #[cfg(unix)]
    {
        if base.starts_with('/') {
            return base;
        }
        posix_ipc_dir(&base)
            .join(&base)
            .to_string_lossy()
            .into_owned()
    }
    #[cfg(windows)]
    {
        if base.starts_with(r"\\.\pipe\") {
            base
        } else {
            format!(r"\\.\pipe\{base}")
        }
    }
}

pub type StatusProvider = Arc<dyn Fn() -> Value + Send + Sync>;
pub type CommandDispatcher = Arc<dyn Fn(String) -> (bool, String) + Send + Sync>;

#[cfg(windows)]
struct WinStopEvent(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for WinStopEvent {}
#[cfg(windows)]
unsafe impl Sync for WinStopEvent {}
#[cfg(windows)]
impl Drop for WinStopEvent {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

pub struct LocalIpcServer {
    endpoint: String,
    stop_flag: Arc<AtomicBool>,
    #[cfg(unix)]
    wake_wr: std::os::unix::io::RawFd,
    #[cfg(windows)]
    stop_ev: Arc<WinStopEvent>,
    thread: Option<JoinHandle<()>>,
}

impl LocalIpcServer {
    pub fn start(
        status_provider: StatusProvider,
        cmd_dispatcher: CommandDispatcher,
    ) -> Result<Self, String> {
        let ep = ipc_server_name();
        #[cfg(unix)]
        {
            let uid = unsafe { libc::geteuid() };
            let parent_ok = Path::new(&ep)
                .parent()
                .is_some_and(|d| is_private_owned_dir(d, uid));
            if !parent_ok {
                return Err("IPC directory is missing or not privately owned by current user".into());
            }
        }
        Self::start_at(ep, status_provider, cmd_dispatcher)
    }

    pub fn start_at(
        endpoint: String,
        status_provider: StatusProvider,
        cmd_dispatcher: CommandDispatcher,
    ) -> Result<Self, String> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = stop_flag.clone();
        let ep_bg = endpoint.clone();

        #[cfg(unix)]
        {
            use std::os::unix::fs::{FileTypeExt, PermissionsExt};
            use std::os::unix::io::AsRawFd;
            use std::os::unix::net::UnixListener;

            let p = Path::new(&endpoint);
            if let Some(parent) = p.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(meta) = fs::symlink_metadata(p) {
                if meta.file_type().is_socket() {
                    let _ = fs::remove_file(p);
                } else {
                    return Err("IPC path exists and is not a socket".into());
                }
            }
            let listener = UnixListener::bind(p).map_err(|e| format!("bind unix socket: {e}"))?;
            fs::set_permissions(p, fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("chmod unix socket: {e}"))?;
            listener
                .set_nonblocking(true)
                .map_err(|e| format!("nonblocking unix socket: {e}"))?;

            let mut wake_fds = [-1i32; 2];
            if unsafe { libc::pipe(wake_fds.as_mut_ptr()) } != 0 {
                return Err("pipe failed for unix IPC wakeup".into());
            }
            unsafe {
                for fd in wake_fds {
                    let fl = libc::fcntl(fd, libc::F_GETFL);
                    if fl >= 0 {
                        let _ = libc::fcntl(fd, libc::F_SETFL, fl | libc::O_NONBLOCK);
                    }
                    let cl = libc::fcntl(fd, libc::F_GETFD);
                    if cl >= 0 {
                        let _ = libc::fcntl(fd, libc::F_SETFD, cl | libc::FD_CLOEXEC);
                    }
                }
            }
            let (wake_rd, wake_wr) = (wake_fds[0], wake_fds[1]);

            let my_uid = unsafe { libc::geteuid() };
            let th = match thread::Builder::new()
                .name("n3k0-ipc".into())
                .spawn(move || {
                    while !stop_bg.load(Ordering::Relaxed) {
                        let mut pfds = [
                            libc::pollfd {
                                fd: listener.as_raw_fd(),
                                events: libc::POLLIN,
                                revents: 0,
                            },
                            libc::pollfd {
                                fd: wake_rd,
                                events: libc::POLLIN,
                                revents: 0,
                            },
                        ];
                        let pr = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
                        if pr < 0 {
                            if std::io::Error::last_os_error().kind()
                                == std::io::ErrorKind::Interrupted
                            {
                                continue;
                            }
                            break;
                        }
                        if stop_bg.load(Ordering::Relaxed)
                            || (pfds[1].revents
                                & (libc::POLLIN | libc::POLLERR | libc::POLLHUP | libc::POLLNVAL))
                                != 0
                            || (pfds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL))
                                != 0
                        {
                            break;
                        }
                        if (pfds[0].revents & libc::POLLIN) == 0 {
                            continue;
                        }
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                if !peer_uid_matches(stream.as_raw_fd(), my_uid) {
                                    continue;
                                }
                                let _ = stream.set_nonblocking(false);
                                let _ = stream.set_read_timeout(Some(Duration::from_millis(250)));
                                let _ = stream.set_write_timeout(Some(Duration::from_millis(500)));
                                if let Some(line) = handle_ipc_stream(
                                    &mut stream,
                                    &status_provider,
                                    &cmd_dispatcher,
                                    &stop_bg,
                                ) {
                                    let _ = stream.write_all(line.as_bytes());
                                    let _ = stream.flush();
                                }
                            }
                            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => continue,
                            Err(_) => {
                                if stop_bg.load(Ordering::Relaxed) {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(50));
                            }
                        }
                    }
                    unsafe {
                        libc::close(wake_rd);
                    }
                    if let Ok(meta) = fs::symlink_metadata(&ep_bg) {
                        if meta.file_type().is_socket() {
                            let _ = fs::remove_file(&ep_bg);
                        }
                    }
                }) {
                Ok(t) => t,
                Err(e) => {
                    unsafe {
                        libc::close(wake_rd);
                        libc::close(wake_wr);
                    }
                    return Err(format!("spawn ipc thread: {e}"));
                }
            };

            Ok(Self {
                endpoint,
                stop_flag,
                wake_wr,
                thread: Some(th),
            })
        }

        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{LocalFree, INVALID_HANDLE_VALUE};
            use windows_sys::Win32::Security::Authorization::{
                ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
            };
            use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
            use windows_sys::Win32::Storage::FileSystem::{
                FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
            };
            use windows_sys::Win32::System::Pipes::{
                CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
                PIPE_WAIT,
            };
            use windows_sys::Win32::System::Threading::CreateEventW;

            let raw_ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
            if raw_ev.is_null() {
                return Err("CreateEventW failed for IPC stop event".into());
            }
            let stop_ev = Arc::new(WinStopEvent(raw_ev));

            let sddl: Vec<u16> = "D:P(A;;GA;;;OW)".encode_utf16().chain(std::iter::once(0)).collect();
            let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
            let sd_ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    sddl.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    std::ptr::null_mut(),
                )
            };
            if sd_ok == 0 || sd.is_null() {
                return Err("Failed to build owner-only Named Pipe security descriptor".into());
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd,
                bInheritHandle: 0,
            };
            let wide: Vec<u16> = ep_bg.encode_utf16().chain(std::iter::once(0)).collect();
            let raw_pipe = unsafe {
                CreateNamedPipeW(
                    wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    8192,
                    8192,
                    1000,
                    &sa,
                )
            };
            unsafe { LocalFree(sd) };
            if raw_pipe == INVALID_HANDLE_VALUE {
                return Err("CreateNamedPipeW failed (pipe already squatted or invalid name)".into());
            }
            let pipe_handle = WinPipeHandle(raw_pipe);
            let stop_ev_bg = stop_ev.clone();
            let th = thread::Builder::new()
                .name("n3k0-ipc".into())
                .spawn(move || {
                    win_ipc_server_loop(pipe_handle, &stop_bg, &stop_ev_bg, &status_provider, &cmd_dispatcher);
                })
                .map_err(|e| format!("spawn win ipc thread: {e}"))?;
            Ok(Self {
                endpoint,
                stop_flag,
                stop_ev,
                thread: Some(th),
            })
        }
    }

    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        if self.wake_wr >= 0 {
            let b: u8 = 1;
            loop {
                let rc = unsafe {
                    libc::write(self.wake_wr, &b as *const u8 as *const libc::c_void, 1)
                };
                if rc < 0
                    && std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
                {
                    continue;
                }
                break;
            }
            // Close the write end before joining so POLLHUP guarantees poll(..., -1) wakes
            // even if the non-blocking write could not enqueue a byte.
            unsafe {
                libc::close(self.wake_wr);
            }
            self.wake_wr = -1;
        }
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Threading::SetEvent(self.stop_ev.0);
        }
        if let Some(th) = self.thread.take() {
            let _ = th.join();
        }
        #[cfg(unix)]
        {
            if self.wake_wr >= 0 {
                unsafe {
                    libc::close(self.wake_wr);
                }
                self.wake_wr = -1;
            }
            use std::os::unix::fs::FileTypeExt;
            if let Ok(meta) = fs::symlink_metadata(&self.endpoint) {
                if meta.file_type().is_socket() {
                    let _ = fs::remove_file(&self.endpoint);
                }
            }
        }
    }
}

impl Drop for LocalIpcServer {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(target_os = "linux")]
fn peer_uid_matches(fd: std::os::unix::io::RawFd, expected_uid: u32) -> bool {
    let mut cred = libc::ucred {
        pid: 0,
        uid: u32::MAX,
        gid: u32::MAX,
    };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut cred as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    rc == 0 && cred.uid == expected_uid
}

#[cfg(all(unix, not(target_os = "linux")))]
fn peer_uid_matches(fd: std::os::unix::io::RawFd, expected_uid: u32) -> bool {
    let mut euid: libc::uid_t = u32::MAX;
    let mut egid: libc::gid_t = u32::MAX;
    let rc = unsafe { libc::getpeereid(fd, &mut euid, &mut egid) };
    rc == 0 && euid == expected_uid
}

fn process_ipc_line(
    raw: &str,
    status_provider: &StatusProvider,
    cmd_dispatcher: &CommandDispatcher,
) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.eq_ignore_ascii_case("status") {
        let mut s = status_provider().to_string();
        s.push('\n');
        return Some(s);
    }
    let reply = CommandReply::from_tuple(cmd_dispatcher(trimmed.to_string()));
    Some(reply.to_json_line())
}

#[cfg(unix)]
fn handle_ipc_stream<R: Read>(
    stream: &mut R,
    status_provider: &StatusProvider,
    cmd_dispatcher: &CommandDispatcher,
    stop: &AtomicBool,
) -> Option<String> {
    let deadline = Instant::now() + Duration::from_millis(1200);
    let mut buf = Vec::with_capacity(256);
    let mut chunk = [0u8; 512];
    let mut got_nl = false;

    while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                let slice = &chunk[..n];
                if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                    if buf.len() + pos > 4096 {
                        return None;
                    }
                    buf.extend_from_slice(&slice[..pos]);
                    got_nl = true;
                    break;
                }
                if buf.len() + n > 4096 {
                    return None;
                }
                buf.extend_from_slice(slice);
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(_) => return None,
        }
    }
    if !got_nl {
        return None;
    }
    let line = String::from_utf8_lossy(&buf);
    process_ipc_line(&line, status_provider, cmd_dispatcher)
}

#[cfg(windows)]
struct WinPipeHandle(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
unsafe impl Send for WinPipeHandle {}
#[cfg(windows)]
impl Drop for WinPipeHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.0);
            }
        }
    }
}

#[cfg(windows)]
fn win_wait_overlapped(
    pipe: windows_sys::Win32::Foundation::HANDLE,
    ov: &mut windows_sys::Win32::System::IO::OVERLAPPED,
    stop_ev: Option<windows_sys::Win32::Foundation::HANDLE>,
    timeout_ms: u32,
) -> Option<u32> {
    use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
    use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult};
    use windows_sys::Win32::System::Threading::{WaitForMultipleObjects, WaitForSingleObject};

    let wait_res = unsafe {
        if let Some(sev) = stop_ev {
            let handles = [ov.hEvent, sev];
            WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms)
        } else {
            WaitForSingleObject(ov.hEvent, timeout_ms)
        }
    };
    if wait_res == WAIT_OBJECT_0 {
        let mut xfer: u32 = 0;
        let ok = unsafe { GetOverlappedResult(pipe, ov, &mut xfer, 0) };
        if ok != 0 {
            return Some(xfer);
        }
    } else {
        unsafe {
            CancelIoEx(pipe, ov);
            let mut xfer: u32 = 0;
            let _ = GetOverlappedResult(pipe, ov, &mut xfer, 1);
        }
    }
    None
}

#[cfg(windows)]
fn win_ipc_server_loop(
    pipe_guard: WinPipeHandle,
    stop_flag: &AtomicBool,
    stop_ev: &WinStopEvent,
    status_provider: &StatusProvider,
    cmd_dispatcher: &CommandDispatcher,
) {
    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED,
    };
    use windows_sys::Win32::Storage::FileSystem::{ReadFile, WriteFile};
    use windows_sys::Win32::System::IO::OVERLAPPED;
    use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe};
    use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent};

    let io_ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
    if io_ev.is_null() {
        return;
    }
    let pipe = pipe_guard.0;

    while !stop_flag.load(Ordering::Relaxed) {
        unsafe { ResetEvent(io_ev) };
        let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
        ov.hEvent = io_ev;
        let conn_ok = unsafe { ConnectNamedPipe(pipe, &mut ov) };
        let connected = if conn_ok != 0 {
            true
        } else {
            let err = unsafe { GetLastError() };
            if err == ERROR_PIPE_CONNECTED {
                true
            } else if err == ERROR_IO_PENDING {
                win_wait_overlapped(pipe, &mut ov, Some(stop_ev.0), 0xFFFF_FFFF).is_some()
            } else {
                false
            }
        };

        if !connected || stop_flag.load(Ordering::Relaxed) {
            unsafe {
                DisconnectNamedPipe(pipe);
            }
            if stop_flag.load(Ordering::Relaxed) {
                break;
            }
            thread::sleep(Duration::from_millis(20));
            continue;
        }

        let deadline = Instant::now() + Duration::from_millis(1200);
        let mut buf = Vec::with_capacity(256);
        let mut tmp = [0u8; 512];
        let mut got_nl = false;
        while Instant::now() < deadline && buf.len() <= 4096 && !stop_flag.load(Ordering::Relaxed) {
            let rem_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, 1200) as u32;
            unsafe { ResetEvent(io_ev) };
            let mut rov: OVERLAPPED = unsafe { std::mem::zeroed() };
            rov.hEvent = io_ev;
            let mut got: u32 = 0;
            let rok = unsafe {
                ReadFile(pipe, tmp.as_mut_ptr(), tmp.len() as u32, &mut got, &mut rov)
            };
            let n = if rok != 0 {
                got
            } else if unsafe { GetLastError() } == ERROR_IO_PENDING {
                match win_wait_overlapped(pipe, &mut rov, Some(stop_ev.0), rem_ms) {
                    Some(v) => v,
                    None => break,
                }
            } else {
                break;
            };
            if n == 0 {
                break;
            }
            let slice = &tmp[..n as usize];
            if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                if buf.len() + pos <= 4096 {
                    buf.extend_from_slice(&slice[..pos]);
                    got_nl = true;
                }
                break;
            }
            if buf.len() + n as usize > 4096 {
                break;
            }
            buf.extend_from_slice(slice);
        }

        if got_nl {
            let line = String::from_utf8_lossy(&buf);
            if let Some(resp) = process_ipc_line(&line, status_provider, cmd_dispatcher) {
                let bytes = resp.as_bytes();
                unsafe { ResetEvent(io_ev) };
                let mut wov: OVERLAPPED = unsafe { std::mem::zeroed() };
                wov.hEvent = io_ev;
                let mut written: u32 = 0;
                let wok = unsafe {
                    WriteFile(pipe, bytes.as_ptr(), bytes.len() as u32, &mut written, &mut wov)
                };
                if wok == 0 && unsafe { GetLastError() } == ERROR_IO_PENDING {
                    let _ = win_wait_overlapped(pipe, &mut wov, Some(stop_ev.0), 800);
                }
                let mut drain_b = [0u8; 1];
                unsafe { ResetEvent(io_ev) };
                let mut dov: OVERLAPPED = unsafe { std::mem::zeroed() };
                dov.hEvent = io_ev;
                let mut dgot: u32 = 0;
                let dok = unsafe { ReadFile(pipe, drain_b.as_mut_ptr(), 1, &mut dgot, &mut dov) };
                if dok == 0 && unsafe { GetLastError() } == ERROR_IO_PENDING {
                    let _ = win_wait_overlapped(pipe, &mut dov, Some(stop_ev.0), 250);
                }
            }
        }
        unsafe {
            DisconnectNamedPipe(pipe);
        }
    }

    unsafe {
        CloseHandle(io_ev);
    }
    drop(pipe_guard);
}

/// Send a single-line command to an already-running N3K0 instance.
pub fn send_ipc_command(cmd: &str, timeout_ms: u64) -> Option<String> {
    send_ipc_command_to(&ipc_server_name(), cmd, timeout_ms)
}

#[cfg(windows)]
fn win_pipe_owner_matches_current_user(handle: windows_sys::Win32::Foundation::HANDLE) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, LocalFree, ERROR_SUCCESS, HANDLE};
    use windows_sys::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TokenOwner, TokenUser, OWNER_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, TOKEN_OWNER, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    unsafe {
        let mut pipe_owner: PSID = std::ptr::null_mut();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        let rc = GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            &mut pipe_owner,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut sd,
        );
        if rc != ERROR_SUCCESS || pipe_owner.is_null() {
            if !sd.is_null() {
                LocalFree(sd);
            }
            return false;
        }

        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            LocalFree(sd);
            return false;
        }

        let mut matched = false;
        // 1) Check TokenUser (standard UAC-filtered user accounts)
        let mut needed_u: u32 = 0;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed_u);
        if needed_u >= std::mem::size_of::<TOKEN_USER>() as u32 && needed_u <= 65536 {
            let words = (needed_u as usize).div_ceil(std::mem::size_of::<usize>());
            let mut buf = vec![0usize; words];
            if GetTokenInformation(
                token,
                TokenUser,
                buf.as_mut_ptr().cast(),
                needed_u,
                &mut needed_u,
            ) != 0
            {
                let tu = std::ptr::read_unaligned(buf.as_ptr() as *const TOKEN_USER);
                if !tu.User.Sid.is_null() && EqualSid(pipe_owner, tu.User.Sid) != 0 {
                    matched = true;
                }
            }
        }
        // 2) Also check TokenOwner (elevated Administrator tokens stamp BUILTIN\Administrators as object owner)
        if !matched {
            let mut needed_o: u32 = 0;
            GetTokenInformation(token, TokenOwner, std::ptr::null_mut(), 0, &mut needed_o);
            if needed_o >= std::mem::size_of::<TOKEN_OWNER>() as u32 && needed_o <= 65536 {
                let words = (needed_o as usize).div_ceil(std::mem::size_of::<usize>());
                let mut buf = vec![0usize; words];
                if GetTokenInformation(
                    token,
                    TokenOwner,
                    buf.as_mut_ptr().cast(),
                    needed_o,
                    &mut needed_o,
                ) != 0
                {
                    let to = std::ptr::read_unaligned(buf.as_ptr() as *const TOKEN_OWNER);
                    if !to.Owner.is_null() && EqualSid(pipe_owner, to.Owner) != 0 {
                        matched = true;
                    }
                }
            }
        }

        CloseHandle(token);
        LocalFree(sd);
        matched
    }
}

pub fn send_ipc_command_to(endpoint: &str, cmd: &str, timeout_ms: u64) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        use std::os::unix::io::AsRawFd;
        use std::os::unix::net::UnixStream;
        let my_uid = unsafe { libc::geteuid() };
        let meta = fs::symlink_metadata(endpoint).ok()?;
        if meta.file_type().is_symlink() || !meta.file_type().is_socket() || meta.uid() != my_uid {
            return None;
        }
        let mut stream = UnixStream::connect(endpoint).ok()?;
        if !peer_uid_matches(stream.as_raw_fd(), my_uid) {
            return None;
        }
        let dur = Duration::from_millis(timeout_ms.max(100));
        let _ = stream.set_read_timeout(Some(dur));
        let _ = stream.set_write_timeout(Some(dur));
        let clean_cmd: String = cmd
            .trim()
            .chars()
            .filter(|&c| c != '\r' && c != '\n' && c != '\0')
            .collect();
        let payload = format!("{clean_cmd}\n");
        stream.write_all(payload.as_bytes()).ok()?;
        let _ = stream.flush();

        let mut reader = BufReader::new(stream.take(65536));
        let mut resp = String::new();
        match reader.read_line(&mut resp) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(resp.trim().to_string()),
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{
            CloseHandle, GetLastError, ERROR_IO_PENDING, ERROR_PIPE_BUSY, INVALID_HANDLE_VALUE,
        };
        use windows_sys::Win32::Storage::FileSystem::{
            CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_GENERIC_READ,
            FILE_GENERIC_WRITE, OPEN_EXISTING, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
        };
        use windows_sys::Win32::System::IO::OVERLAPPED;
        use windows_sys::Win32::System::Pipes::WaitNamedPipeW;
        use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent};

        let tmo = timeout_ms.clamp(100, 5000) as u32;
        let wide: Vec<u16> = endpoint.encode_utf16().chain(std::iter::once(0)).collect();
        let connect_deadline = Instant::now() + Duration::from_millis(tmo as u64);
        let handle = loop {
            let h = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    FILE_GENERIC_READ | FILE_GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                    std::ptr::null_mut(),
                )
            };
            if h != INVALID_HANDLE_VALUE {
                break h;
            }
            if unsafe { GetLastError() } != ERROR_PIPE_BUSY {
                return None;
            }
            let rem = connect_deadline
                .saturating_duration_since(Instant::now())
                .as_millis() as u32;
            if rem == 0 {
                return None;
            }
            if unsafe { WaitNamedPipeW(wide.as_ptr(), rem) } == 0 {
                return None;
            }
        };
        if !win_pipe_owner_matches_current_user(handle) {
            unsafe { CloseHandle(handle) };
            return None;
        }
        let io_ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if io_ev.is_null() {
            unsafe { CloseHandle(handle) };
            return None;
        }

        let clean_cmd: String = cmd
            .trim()
            .chars()
            .filter(|&c| c != '\r' && c != '\n' && c != '\0')
            .collect();
        let payload = format!("{clean_cmd}\n");
        let bytes = payload.as_bytes();
        let mut wov: OVERLAPPED = unsafe { std::mem::zeroed() };
        wov.hEvent = io_ev;
        let mut written: u32 = 0;
        let wok = unsafe {
            WriteFile(handle, bytes.as_ptr(), bytes.len() as u32, &mut written, &mut wov)
        };
        let wrote_ok = if wok != 0 {
            true
        } else if unsafe { GetLastError() } == ERROR_IO_PENDING {
            win_wait_overlapped(handle, &mut wov, None, tmo).is_some()
        } else {
            false
        };
        if !wrote_ok {
            unsafe {
                CloseHandle(io_ev);
                CloseHandle(handle);
            }
            return None;
        }

        let deadline = Instant::now() + Duration::from_millis(tmo as u64);
        let mut out = Vec::with_capacity(512);
        let mut chunk = [0u8; 1024];
        let mut got_nl = false;
        while out.len() < 65536 && Instant::now() < deadline {
            let rem_ms = deadline
                .saturating_duration_since(Instant::now())
                .as_millis()
                .clamp(1, tmo as u128) as u32;
            unsafe { ResetEvent(io_ev) };
            let mut rov: OVERLAPPED = unsafe { std::mem::zeroed() };
            rov.hEvent = io_ev;
            let mut got: u32 = 0;
            let rok = unsafe {
                ReadFile(handle, chunk.as_mut_ptr(), chunk.len() as u32, &mut got, &mut rov)
            };
            let n = if rok != 0 {
                got
            } else if unsafe { GetLastError() } == ERROR_IO_PENDING {
                match win_wait_overlapped(handle, &mut rov, None, rem_ms) {
                    Some(v) => v,
                    None => break,
                }
            } else {
                break;
            };
            if n == 0 {
                break;
            }
            let slice = &chunk[..n as usize];
            if let Some(pos) = slice.iter().position(|&b| b == b'\n') {
                out.extend_from_slice(&slice[..pos]);
                got_nl = true;
                break;
            }
            out.extend_from_slice(slice);
        }
        unsafe {
            CloseHandle(io_ev);
            CloseHandle(handle);
        }
        if !got_nl && out.is_empty() {
            return None;
        }
        Some(String::from_utf8_lossy(&out).trim().to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::str::FromStr;

    #[test]
    fn control_command_parse_and_display_roundtrip() {
        let cases = [
            ("status", ControlCommand::Status),
            ("FOCUS", ControlCommand::Focus),
            ("toggle", ControlCommand::Toggle),
            ("start", ControlCommand::Start),
            ("stop", ControlCommand::Stop),
            ("bypass", ControlCommand::Bypass(ToggleArg::Toggle)),
            ("bypass on", ControlCommand::Bypass(ToggleArg::On)),
            ("bypass 0", ControlCommand::Bypass(ToggleArg::Off)),
            ("monitor true", ControlCommand::Monitor(ToggleArg::On)),
            ("mute off", ControlCommand::Mute(ToggleArg::Off)),
            ("flashsr toggle", ControlCommand::FlashSr(ToggleArg::Toggle)),
            ("pcnsf", ControlCommand::PcNsf(ToggleArg::Toggle)),
            ("pcnsf on", ControlCommand::PcNsf(ToggleArg::On)),
            ("pcnsf 0", ControlCommand::PcNsf(ToggleArg::Off)),
            ("mode fem", ControlCommand::Mode(ModeArg::Feminine)),
            ("mode masculine", ControlCommand::Mode(ModeArg::Masculine)),
            ("mode toggle", ControlCommand::Mode(ModeArg::Toggle)),
            ("preset Light", ControlCommand::Preset("Light".into())),
            ("preset My Custom Voice", ControlCommand::Preset("My Custom Voice".into())),
            ("preset My  Double  Space", ControlCommand::Preset("My  Double  Space".into())),
            ("persona show", ControlCommand::Persona(ToggleArg::On)),
            ("hud 1", ControlCommand::Hud(ToggleArg::On)),
            ("workspace 3", ControlCommand::Workspace(3)),
        ];
        for (raw, expected) in cases {
            let parsed = ControlCommand::from_str(raw).expect(raw);
            assert_eq!(parsed, expected, "input={raw}");
            let rt = ControlCommand::from_str(&parsed.to_string()).expect("roundtrip");
            assert_eq!(rt, expected, "roundtrip={parsed}");
        }
        assert!(ControlCommand::from_str("").is_err());
        assert!(ControlCommand::from_str("preset").is_err());
        assert!(ControlCommand::from_str("workspace 9").is_err());
        assert!(ControlCommand::from_str("workspace abc").is_err());
        assert!(ControlCommand::from_str("bogus_cmd").is_err());
        assert!(ControlCommand::from_str("mute ttrue").is_err());
        assert!(ControlCommand::from_str("bypass maybe").is_err());
        assert!(ControlCommand::from_str("mode invalid").is_err());
        // Strict arity & control-character guards (Loop 2 regression)
        assert!(ControlCommand::from_str("status extra").is_err());
        assert!(ControlCommand::from_str("focus now").is_err());
        assert!(ControlCommand::from_str("toggle 1").is_err());
        assert!(ControlCommand::from_str("start now").is_err());
        assert!(ControlCommand::from_str("stop please").is_err());
        assert!(ControlCommand::from_str("bypass on bogus").is_err());
        assert!(ControlCommand::from_str("mute off extra").is_err());
        assert!(ControlCommand::from_str("pcnsf on extra").is_err());
        assert!(ControlCommand::from_str("mode fem extra").is_err());
        assert!(ControlCommand::from_str("workspace 2 extra").is_err());
        assert!(ControlCommand::from_str("preset Foo\nstop").is_err());
        assert!(ControlCommand::from_str("status\r").is_err());
        assert!(ControlCommand::from_str("preset Foo\0Bar").is_err());

        assert!(ToggleArg::On.apply(false));
        assert!(!ToggleArg::Off.apply(true));
        assert!(ToggleArg::Toggle.apply(false));
        assert!(!ToggleArg::Toggle.apply(true));
    }

    #[test]
    fn hex_lower_and_command_reply_format() {
        assert_eq!(hex_lower(&[0x00, 0x0a, 0xde, 0xad, 0xff]), "000adeadff");
        let ok = CommandReply::ok().to_json_value();
        assert_eq!(ok["ok"], json!(true));
        assert!(ok.get("msg").is_none());
        let err = CommandReply::from_tuple((false, "bad".into())).to_json_value();
        assert_eq!(err["ok"], json!(false));
        assert_eq!(err["error"], json!("bad"));
    }

    #[test]
    fn ipc_server_roundtrip_sanitization_and_instant_stop() {
        let ep = {
            #[cfg(unix)]
            {
                std::env::temp_dir()
                    .join(format!("n3k0-ipc-crate-ut-{}.sock", std::process::id()))
                    .to_string_lossy()
                    .into_owned()
            }
            #[cfg(windows)]
            {
                format!(r"\\.\pipe\n3k0-ipc-crate-ut-{}", std::process::id())
            }
        };
        #[cfg(unix)]
        let _ = fs::remove_file(&ep);

        let st: StatusProvider = Arc::new(|| json!({ "live": true, "mode": "feminine" }));
        let cmd: CommandDispatcher = Arc::new(|line| match ControlCommand::from_str(&line) {
            Ok(ControlCommand::Preset(name)) => (true, format!("applied:{name}")),
            Ok(_) => (true, String::new()),
            Err(e) => (false, e),
        });
        let mut srv = LocalIpcServer::start_at(ep.clone(), st, cmd).expect("start ipc");

        let status_resp = send_ipc_command_to(&ep, "status", 1200).expect("status reply");
        let v: Value = serde_json::from_str(&status_resp).unwrap();
        assert_eq!(v["live"], json!(true));

        let status_upper = send_ipc_command_to(&ep, "STATUS", 1200).expect("STATUS reply");
        let vu: Value = serde_json::from_str(&status_upper).unwrap();
        assert_eq!(vu["live"], json!(true));

        let snap = StatusSnapshot {
            version: "4.3.0".into(),
            state: "live".into(),
            live: true,
            mode: "Feminine".into(),
            preset: "Medium".into(),
            bypass: false,
            muted: false,
            monitor: true,
            flashsr: false,
            pcnsf: false,
            persona: false,
            engine: "Pure DSP".into(),
            f0_in: 120.0,
            f0_out: 205.0,
            lat_ms: 84.0,
            connected_apps: vec!["Discord".into()],
        }
        .to_json_value();
        assert_eq!(snap["live"], json!(true));
        assert_eq!(snap["mode"], json!("Feminine"));
        assert_eq!(snap["connected_apps"], json!(["Discord"]));

        // Embedded CR/LF must be stripped so two commands cannot be smuggled in one send
        let preset_resp =
            send_ipc_command_to(&ep, "preset Soft\nstop", 1200).expect("preset reply");
        let pv: Value = serde_json::from_str(&preset_resp).unwrap();
        assert_eq!(pv["ok"], json!(true));
        assert_eq!(pv["msg"], json!("applied:Softstop"));

        let t0 = Instant::now();
        srv.stop();
        assert!(
            t0.elapsed().as_millis() < 500,
            "IPC stop should wake immediately (took {:?})",
            t0.elapsed()
        );
        #[cfg(unix)]
        let _ = fs::remove_file(&ep);
    }
}
