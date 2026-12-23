//! Ecosystem integrations for N3K0 Voice Changer v4.0 (Hardened Pass 1):
//! - Single-instance lock (flock on Linux, CreateMutexW on Windows)
//! - Local IPC server & client (`n3k0vc-ctl` wire-compatible with v3.x):
//!   * Linux: private 0700 dir + symlink-safe socket check + SO_PEERCRED uid check + bounded deadline
//!   * Windows: owner-only SDDL DACL + PIPE_REJECT_REMOTE_CLIENTS + FILE_FLAG_OVERLAPPED + stop event
//! - Localhost HTTP API (`127.0.0.1` TcpListener with strict timeouts, Host DNS-rebinding check,
//!   Origin/Sec-Fetch-Site CSRF guard, 4 KiB cap, zero Slowloris shutdown hang) + `/overlay`
//! - Localhost VRChat UDP OSC listener (`rosc` recursive `#bundle`, `WSAEMSGSIZE`/`EINTR` resilient)
//! - System Tray (`ksni` StatusNotifierItem on Linux, `tray-icon` on Windows with full queue drain)
//! - Windows Global Hotkeys (`RegisterHotKey` message thread)
//! - HTTPS-only GitHub release checker & SHA-256 + byte-capped streaming RVC base downloader
//! - Sanitized Diagnostics & Bug Report builder (case-insensitive & boundary-aware redaction)

use std::fs::{self, File};
#[cfg(not(target_os = "windows"))]
use std::io::{BufRead, BufReader};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(not(target_os = "windows"))]
use std::path::PathBuf;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use crate::config::{
    AppConfig, AppPaths, APP_NAME, DENOISE_GTCRN, MODE_MASC, RVC_BASE_DOWNLOADS, RVC_FCPE_FILENAME,
    RVC_VEC_FILENAME, VERSION,
};
use crate::engine_ffi::FullTelemetry;

// ============================================================================
// IPC Server Name & Path Resolution (100% wire-compatible with v3.x)
// ============================================================================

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
fn posix_ipc_dir(base_name: &str) -> PathBuf {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, PermissionsExt};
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
    // Private 0700 per-user subdir inside temp_dir rather than bare world-writable /tmp
    let sub = std::env::temp_dir().join(format!("n3k0-ipc-{uid}"));
    let _ = fs::DirBuilder::new().mode(0o700).create(&sub);
    // Verify ownership & non-symlink BEFORE calling set_permissions (chmod follows symlinks!)
    if let Ok(meta) = fs::symlink_metadata(&sub) {
        if !meta.file_type().is_symlink() && meta.is_dir() && meta.uid() == uid {
            if (meta.mode() & 0o077) != 0 {
                let _ = fs::set_permissions(&sub, fs::Permissions::from_mode(0o700));
            }
            if is_private_owned_dir(&sub, uid) && sub.join(base_name).to_string_lossy().len() < 96 {
                return sub;
            }
        }
    }
    std::env::temp_dir()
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

fn default_ipc_base() -> String {
    #[cfg(unix)]
    {
        let uid = unsafe { libc::geteuid() };
        format!("n3k0-voice-changer-v3-ipc-{uid}")
    }
    #[cfg(windows)]
    {
        let user = std::env::var("USERNAME")
            .or_else(|_| std::env::var("USER"))
            .unwrap_or_else(|_| "user".to_string());
        let mut h = Sha256::new();
        h.update(user.as_bytes());
        let dig = hex_lower(&h.finalize());
        format!("n3k0-voice-changer-v3-ipc-{}", &dig[..12])
    }
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

// ============================================================================
// Single-Instance Lock
// ============================================================================

pub struct InstanceLock {
    #[cfg(unix)]
    _file: File,
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}

#[cfg(windows)]
unsafe impl Send for InstanceLock {}

impl InstanceLock {
    /// Attempt to acquire the per-user single-instance lock.
    /// Returns `Ok(Some(lock))` if acquired, `Ok(None)` if another instance is already running.
    pub fn try_acquire(paths: &AppPaths) -> Result<Option<Self>, String> {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let _ = fs::create_dir_all(&paths.config_dir);
            let lock_path = &paths.lock_path;
            let file = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .open(lock_path)
                .map_err(|e| format!("open instance.lock: {e}"))?;
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(libc::EWOULDBLOCK)
                    || err.raw_os_error() == Some(libc::EAGAIN)
                {
                    return Ok(None);
                }
                return Err(format!("flock failed: {err}"));
            }
            Ok(Some(Self { _file: file }))
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::{GetLastError, ERROR_ALREADY_EXISTS};
            use windows_sys::Win32::System::Threading::CreateMutexW;
            let _ = paths;
            let name = format!("Local\\N3K0VoiceChangerSingleInstance-{}", default_ipc_base());
            let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let h = unsafe { CreateMutexW(std::ptr::null(), 1, wide.as_ptr()) };
            if h.is_null() {
                return Err("CreateMutexW failed".into());
            }
            let last_err = unsafe { GetLastError() };
            if last_err == ERROR_ALREADY_EXISTS {
                unsafe { windows_sys::Win32::Foundation::CloseHandle(h) };
                return Ok(None);
            }
            Ok(Some(Self { handle: h }))
        }
    }
}

#[cfg(windows)]
impl Drop for InstanceLock {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            unsafe {
                windows_sys::Win32::Foundation::CloseHandle(self.handle);
            }
        }
    }
}

// ============================================================================
// Local IPC Server & Client
// ============================================================================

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
    #[cfg(windows)]
    stop_ev: Arc<WinStopEvent>,
    thread: Option<JoinHandle<()>>,
}

impl LocalIpcServer {
    pub fn start(
        status_provider: StatusProvider,
        cmd_dispatcher: CommandDispatcher,
    ) -> Result<Self, String> {
        Self::start_at(ipc_server_name(), status_provider, cmd_dispatcher)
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
            // Only remove an existing entry if it is actually a Unix socket (never unlink regular files/symlinks)
            if let Ok(meta) = fs::symlink_metadata(p) {
                if meta.file_type().is_socket() {
                    let _ = fs::remove_file(p);
                } else {
                    return Err("IPC path exists and is not a socket".into());
                }
            }
            let listener = UnixListener::bind(p).map_err(|e| format!("bind unix socket: {e}"))?;
            // Enforce owner-only socket permissions immediately (fail closed if chmod fails)
            fs::set_permissions(p, fs::Permissions::from_mode(0o600))
                .map_err(|e| format!("chmod unix socket: {e}"))?;
            listener
                .set_nonblocking(true)
                .map_err(|e| format!("nonblocking unix socket: {e}"))?;

            let my_uid = unsafe { libc::geteuid() };
            let th = thread::Builder::new()
                .name("n3k0-ipc".into())
                .spawn(move || {
                    while !stop_bg.load(Ordering::Relaxed) {
                        match listener.accept() {
                            Ok((mut stream, _)) => {
                                // Verify peer effective UID via SO_PEERCRED (eliminates any TOCTOU connect window!)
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
                            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(25));
                            }
                            Err(_) => {
                                if stop_bg.load(Ordering::Relaxed) {
                                    break;
                                }
                                thread::sleep(Duration::from_millis(50));
                            }
                        }
                    }
                    if let Ok(meta) = fs::symlink_metadata(&ep_bg) {
                        if meta.file_type().is_socket() {
                            let _ = fs::remove_file(&ep_bg);
                        }
                    }
                })
                .map_err(|e| format!("spawn ipc thread: {e}"))?;

            Ok(Self {
                endpoint,
                stop_flag,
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

            // Fail closed if we cannot construct an owner-only protected DACL ("D:P(A;;GA;;;OW)")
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
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::System::Threading::SetEvent(self.stop_ev.0);
        }
        if let Some(th) = self.thread.take() {
            let _ = th.join();
        }
        #[cfg(unix)]
        {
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
fn peer_uid_matches(_fd: std::os::unix::io::RawFd, _expected_uid: u32) -> bool {
    true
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
    if trimmed == "status" {
        let mut s = status_provider().to_string();
        s.push('\n');
        return Some(s);
    }
    let (ok, msg) = cmd_dispatcher(trimmed.to_string());
    let mut payload = json!({ "ok": ok });
    if !msg.is_empty() {
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                if ok { "msg" } else { "error" }.to_string(),
                Value::String(msg),
            );
        }
    }
    let mut s = payload.to_string();
    s.push('\n');
    Some(s)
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
    // Never execute a truncated command if newline was never received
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
        // Cancel and synchronously await IRP completion on timeout, stop_ev, OR WAIT_FAILED
        // so stack-allocated OVERLAPPED / I/O buffers are never referenced after return.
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

        // Bounded overlapped read with strict overall deadline (1200 ms)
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
                // Bounded overlapped drain wait instead of blocking FlushFileBuffers:
                // completes immediately when the client reads the reply and closes its handle,
                // or times out cleanly after 250 ms (or stop_ev).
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
        // Keep the single persistent pipe instance alive across clients (no zero-instance gap!)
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

pub fn send_ipc_command_to(endpoint: &str, cmd: &str, timeout_ms: u64) -> Option<String> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        let mut stream = UnixStream::connect(endpoint).ok()?;
        let dur = Duration::from_millis(timeout_ms.max(100));
        let _ = stream.set_read_timeout(Some(dur));
        let _ = stream.set_write_timeout(Some(dur));
        let payload = format!("{}\n", cmd.trim());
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
            FILE_GENERIC_WRITE, OPEN_EXISTING,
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
                    FILE_FLAG_OVERLAPPED,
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
        let io_ev = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if io_ev.is_null() {
            unsafe { CloseHandle(handle) };
            return None;
        }

        let payload = format!("{}\n", cmd.trim());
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

// ============================================================================
// Local HTTP API + Transparent OBS Browser Source Overlay
// (Stdlib TcpListener with strict timeouts, Host DNS-rebinding & CSRF guards)
// ============================================================================

pub const OBS_OVERLAY_HTML: &str = r#"<!doctype html>
<html><head><meta charset="utf-8"><title>N3K0 Live Overlay</title>
<style>
body{margin:0;background:transparent;font-family:Inter,system-ui,sans-serif;color:#f1f3fa;overflow:hidden}
.pill{display:inline-flex;align-items:center;gap:12px;padding:10px 18px;border-radius:16px;
background:rgba(15,17,28,0.86);border:1px solid rgba(255,255,255,0.14);backdrop-filter:blur(10px)}
.dot{width:11px;height:11px;border-radius:50%;background:#22c55e;box-shadow:0 0 10px #22c55e;flex-shrink:0}
.dot.off{background:#64748b;box-shadow:none}.dot.byp{background:#f59e0b;box-shadow:0 0 10px #f59e0b}
.dot.mute,.dot.err{background:#f87171;box-shadow:0 0 10px #f87171}
.title{font-weight:700;font-size:15px;letter-spacing:-0.01em}
.sub{font-family:ui-monospace,monospace;font-size:12.5px;color:#c4b5fd}
</style></head><body>
<div class="pill"><div id="d" class="dot off"></div><div><div id="t" class="title">N3K0 Voice Changer</div>
<div id="s" class="sub">Connecting…</div></div></div>
<script>
async function poll(){try{const r=await fetch('/status');if(!r.ok)throw new Error();const j=await r.json();
const d=document.getElementById('d');const st=j.state||'stopped';
d.className='dot '+(j.muted?'mute':(st==='error'?'err':(j.bypass||st==='reconnecting'||st==='starting'?'byp':(j.live?'':'off'))));
const tag=j.persona?' · Persona':(j.flashsr?' · Hybrid':'');
document.getElementById('t').textContent=(j.mode||'Feminine')+' · '+(j.preset||'Medium')+tag;
let sub='Stopped';
if(j.muted)sub='Muted';
else if(st==='reconnecting')sub='Reconnecting…';
else if(st==='starting')sub='Starting…';
else if(st==='error')sub='Engine error';
else if(j.live&&j.bypass)sub='Bypassed (original voice)';
else if(j.live)sub=(j.f0_out>0?Math.round(j.f0_out)+' Hz':'silent')+' · '+Math.round(j.lat_ms||0)+' ms';
document.getElementById('s').textContent=sub;
}catch(e){document.getElementById('d').className='dot off';document.getElementById('s').textContent='Disconnected';}}setInterval(poll,250);poll();
</script></body></html>"#;

struct ActiveHttpServer {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl ActiveHttpServer {
    fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(th) = self.thread.take() {
            let _ = th.join();
        }
    }
}

pub struct LocalApiServer {
    status_provider: StatusProvider,
    cmd_dispatcher: CommandDispatcher,
    active: Option<ActiveHttpServer>,
}

impl LocalApiServer {
    pub fn new(status_provider: StatusProvider, cmd_dispatcher: CommandDispatcher) -> Self {
        Self {
            status_provider,
            cmd_dispatcher,
            active: None,
        }
    }

    pub fn port(&self) -> u16 {
        self.active.as_ref().map(|a| a.port).unwrap_or(0)
    }

    /// Binds the new port FIRST so a busy port leaves any existing server untouched.
    pub fn start(&mut self, port: u16) -> bool {
        if let Some(ref a) = self.active {
            if port > 0 && a.port == port {
                return true;
            }
        }
        let listener = match TcpListener::bind(("127.0.0.1", port)) {
            Ok(l) => l,
            Err(_) => return false,
        };
        if listener.set_nonblocking(true).is_err() {
            return false;
        }
        let bound_port = match listener.local_addr() {
            Ok(a) => a.port(),
            Err(_) => port,
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let status_fn = self.status_provider.clone();
        let cmd_fn = self.cmd_dispatcher.clone();

        let th = match thread::Builder::new()
            .name("n3k0-http".into())
            .spawn(move || {
                http_accept_loop(listener, stop_bg, bound_port, status_fn, cmd_fn);
            }) {
            Ok(t) => t,
            Err(_) => return false,
        };

        let old = self.active.replace(ActiveHttpServer {
            port: bound_port,
            stop,
            thread: Some(th),
        });
        if let Some(prev) = old {
            thread::Builder::new()
                .name("n3k0-http-stop".into())
                .spawn(move || prev.shutdown())
                .ok();
        }
        true
    }

    pub fn stop(&mut self) {
        if let Some(prev) = self.active.take() {
            prev.shutdown();
        }
    }
}

impl Drop for LocalApiServer {
    fn drop(&mut self) {
        self.stop();
    }
}

struct HttpConnGuard(Arc<std::sync::atomic::AtomicUsize>);
impl Drop for HttpConnGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn http_accept_loop(
    listener: TcpListener,
    stop: Arc<AtomicBool>,
    bound_port: u16,
    status_provider: StatusProvider,
    cmd_dispatcher: CommandDispatcher,
) {
    let active_conns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    while !stop.load(Ordering::Relaxed) {
        match listener.accept() {
            Ok((stream, _addr)) => {
                // Cap concurrent connection threads to bound resource usage against local flood
                if active_conns.load(Ordering::Acquire) >= 16 {
                    drop(stream);
                    continue;
                }
                active_conns.fetch_add(1, Ordering::AcqRel);
                let guard = HttpConnGuard(active_conns.clone());
                let st_fn = status_provider.clone();
                let cm_fn = cmd_dispatcher.clone();
                let stop_c = stop.clone();
                let _ = thread::Builder::new()
                    .name("n3k0-http-conn".into())
                    .spawn(move || {
                        let _guard = guard;
                        handle_http_conn(stream, bound_port, &st_fn, &cm_fn, &stop_c);
                    });
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                thread::sleep(Duration::from_millis(40));
            }
        }
    }
}

fn send_http_response(stream: &mut TcpStream, code: u16, reason: &str, ctype: &str, body: &[u8]) {
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn is_allowed_host(host: &str, port: u16) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "127.0.0.1"
        || h == "localhost"
        || h == format!("127.0.0.1:{port}")
        || h == format!("localhost:{port}")
}

fn handle_http_conn(
    mut stream: TcpStream,
    bound_port: u16,
    status_provider: &StatusProvider,
    cmd_dispatcher: &CommandDispatcher,
    stop: &AtomicBool,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1000)));

    let deadline = Instant::now() + Duration::from_millis(2000);
    let mut raw = Vec::with_capacity(1024);
    let mut tmp = [0u8; 1024];
    let mut header_end: Option<usize> = None;

    // 1. Read request headers up to 8 KiB within strict deadline
    while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            header_end = Some(pos + 4);
            break;
        }
        if raw.len() > 8192 {
            send_http_response(&mut stream, 431, "Headers Too Large", "application/json", br#"{"ok":false}"#);
            return;
        }
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&tmp[..n]),
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut => continue,
            Err(_) => return,
        }
    }
    let Some(hdr_end) = header_end else { return; };

    let hdr_str = String::from_utf8_lossy(&raw[..hdr_end]);
    let mut lines = hdr_str.split("\r\n");
    let req_line = lines.next().unwrap_or("");
    let mut parts = req_line.split_whitespace();
    let method = parts.next().unwrap_or("");
    let target = parts.next().unwrap_or("/");
    let path = target.split('?').next().unwrap_or("/");

    let mut host = String::new();
    let mut origin = String::new();
    let mut sec_site = String::new();
    let mut content_len: Option<usize> = None;

    for line in lines {
        if line.is_empty() {
            break;
        }
        if let Some((k, v)) = line.split_once(':') {
            let kl = k.trim().to_ascii_lowercase();
            let vt = v.trim();
            match kl.as_str() {
                "host" => host = vt.to_string(),
                "origin" => origin = vt.trim_end_matches('/').to_string(),
                "sec-fetch-site" => sec_site = vt.to_ascii_lowercase(),
                "content-length" => {
                    if let Ok(n) = vt.parse::<usize>() {
                        content_len = Some(n);
                    } else {
                        send_http_response(&mut stream, 400, "Bad Request", "application/json", br#"{"ok":false}"#);
                        return;
                    }
                }
                _ => {}
            }
        }
    }

    // Defeat DNS rebinding on ALL routes
    if !host.is_empty() && !is_allowed_host(&host, bound_port) {
        send_http_response(
            &mut stream,
            403,
            "Forbidden",
            "application/json",
            br#"{"ok":false,"error":"forbidden_host"}"#,
        );
        return;
    }

    let allow_1 = format!("http://127.0.0.1:{bound_port}");
    let allow_2 = format!("http://localhost:{bound_port}");

    match (method, path) {
        ("GET", "/overlay") => {
            send_http_response(&mut stream, 200, "OK", "text/html; charset=utf-8", OBS_OVERLAY_HTML.as_bytes());
        }
        ("GET", "/status") => {
            let body = status_provider().to_string();
            send_http_response(&mut stream, 200, "OK", "application/json", body.as_bytes());
        }
        ("POST", "/cmd") => {
            let bad_origin = !origin.is_empty() && origin != allow_1 && origin != allow_2;
            let bad_sec = !sec_site.is_empty() && sec_site != "same-origin" && sec_site != "none";
            if bad_origin || bad_sec {
                send_http_response(
                    &mut stream,
                    403,
                    "Forbidden",
                    "application/json",
                    br#"{"ok":false,"error":"forbidden_origin"}"#,
                );
                return;
            }
            let clen = content_len.unwrap_or(0);
            if clen > 4096 {
                send_http_response(
                    &mut stream,
                    413,
                    "Payload Too Large",
                    "application/json",
                    br#"{"ok":false,"error":"payload_too_large"}"#,
                );
                return;
            }
            let mut body = raw[hdr_end..].to_vec();
            while body.len() < clen && Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
                let want = (clen - body.len()).min(tmp.len());
                match stream.read(&mut tmp[..want]) {
                    Ok(0) => break,
                    Ok(n) => body.extend_from_slice(&tmp[..n]),
                    Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(ref e)
                        if e.kind() == std::io::ErrorKind::WouldBlock
                            || e.kind() == std::io::ErrorKind::TimedOut => continue,
                    Err(_) => return,
                }
            }
            if body.len() < clen {
                send_http_response(&mut stream, 408, "Request Timeout", "application/json", br#"{"ok":false}"#);
                return;
            }
            body.truncate(clen);
            let raw_body = String::from_utf8_lossy(&body).trim().to_string();
            let cmd = if raw_body.starts_with('{') {
                serde_json::from_str::<Value>(&raw_body)
                    .ok()
                    .and_then(|v| v.get("cmd").and_then(|c| c.as_str()).map(|s| s.trim().to_string()))
                    .unwrap_or_default()
            } else {
                raw_body
            };
            if cmd.is_empty() {
                send_http_response(&mut stream, 400, "Bad Request", "application/json", br#"{"ok":false}"#);
                return;
            }
            let (ok, msg) = cmd_dispatcher(cmd);
            let mut payload = json!({ "ok": ok });
            if !msg.is_empty() {
                if let Some(obj) = payload.as_object_mut() {
                    obj.insert(
                        if ok { "msg" } else { "error" }.to_string(),
                        Value::String(msg),
                    );
                }
            }
            let (code, reason) = if ok { (200, "OK") } else { (400, "Bad Request") };
            send_http_response(&mut stream, code, reason, "application/json", payload.to_string().as_bytes());
        }
        ("GET", _) => {
            send_http_response(&mut stream, 404, "Not Found", "application/json", br#"{"error":"not_found"}"#);
        }
        _ => {
            send_http_response(&mut stream, 404, "Not Found", "application/json", br#"{"ok":false}"#);
        }
    }
}

// ============================================================================
// VRChat UDP OSC Listener (with recursive #bundle unpacking)
// ============================================================================

#[derive(Debug, Clone, PartialEq)]
pub enum OscArg {
    Bool(bool),
    Int(i32),
    Float(f32),
    Str(String),
}

impl OscArg {
    pub fn as_bool(&self, default: bool) -> bool {
        match self {
            OscArg::Bool(b) => *b,
            OscArg::Int(i) => *i != 0,
            OscArg::Float(f) => *f != 0.0,
            OscArg::Str(s) => match s.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => true,
                "0" | "false" | "off" | "no" => false,
                _ => default,
            },
        }
    }

    pub fn as_str_owned(&self) -> String {
        match self {
            OscArg::Str(s) => s.clone(),
            OscArg::Int(i) => i.to_string(),
            OscArg::Float(f) => format!("{f}"),
            OscArg::Bool(b) => if *b { "true" } else { "false" }.to_string(),
        }
    }
}

/// Parse an OSC 1.0 UDP packet (single message or recursive `#bundle`) into `(address, args)`.
pub fn parse_osc_packets(data: &[u8]) -> Vec<(String, Vec<OscArg>)> {
    let mut out = Vec::new();
    if let Ok((_rem, pkt)) = rosc::decoder::decode_udp(data) {
        collect_osc_packet(pkt, 0, &mut out);
    }
    out
}

fn collect_osc_packet(pkt: rosc::OscPacket, depth: usize, out: &mut Vec<(String, Vec<OscArg>)>) {
    if depth > 8 {
        return;
    }
    match pkt {
        rosc::OscPacket::Message(msg) => {
            if !msg.addr.starts_with('/') {
                return;
            }
            let mut args = Vec::with_capacity(msg.args.len());
            for a in msg.args {
                match a {
                    rosc::OscType::Bool(b) => args.push(OscArg::Bool(b)),
                    rosc::OscType::Int(i) => args.push(OscArg::Int(i)),
                    rosc::OscType::Float(f) if f.is_finite() => args.push(OscArg::Float(f)),
                    rosc::OscType::Double(d) if d.is_finite() && (d as f32).is_finite() => {
                        args.push(OscArg::Float(d as f32))
                    }
                    rosc::OscType::String(s) => args.push(OscArg::Str(s)),
                    _ => {}
                }
            }
            out.push((msg.addr, args));
        }
        rosc::OscPacket::Bundle(bundle) => {
            for item in bundle.content {
                collect_osc_packet(item, depth + 1, out);
            }
        }
    }
}

pub type OscCallback = Arc<dyn Fn(String, Vec<OscArg>) + Send + Sync>;

pub struct VrchatOscListener {
    callback: OscCallback,
    port: Arc<AtomicU16>,
    stop: Option<Arc<AtomicBool>>,
    thread: Option<JoinHandle<()>>,
}

impl VrchatOscListener {
    pub fn new(callback: OscCallback) -> Self {
        Self {
            callback,
            port: Arc::new(AtomicU16::new(0)),
            stop: None,
            thread: None,
        }
    }

    pub fn port(&self) -> u16 {
        self.port.load(Ordering::Relaxed)
    }

    /// Binds new UDP port first; preserves existing listener if bind fails.
    pub fn start(&mut self, port: u16) -> bool {
        if self.thread.is_some() && port > 0 && self.port() == port {
            return true;
        }
        let sock = match std::net::UdpSocket::bind(("127.0.0.1", port)) {
            Ok(s) => s,
            Err(_) => return false,
        };
        if sock.set_read_timeout(Some(Duration::from_millis(200))).is_err() {
            return false;
        }
        let bound_port = sock.local_addr().map(|a| a.port()).unwrap_or(port);

        // Stop old listener only after new bind succeeded.
        self.stop();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let port_bg = self.port.clone();
        let cb = self.callback.clone();
        let th = match thread::Builder::new()
            .name("n3k0-osc".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop_bg.load(Ordering::Relaxed) {
                    match sock.recv_from(&mut buf) {
                        Ok((n, _addr)) if n > 0 => {
                            for (addr, args) in parse_osc_packets(&buf[..n]) {
                                cb(addr, args);
                            }
                        }
                        Ok(_) => {}
                        Err(ref e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                || e.kind() == std::io::ErrorKind::TimedOut
                                || e.kind() == std::io::ErrorKind::Interrupted
                                || matches!(e.raw_os_error(), Some(10040 | 10054)) => {}
                        Err(_) => break,
                    }
                }
                port_bg.store(0, Ordering::Relaxed);
            }) {
            Ok(t) => t,
            Err(_) => return false,
        };

        self.port.store(bound_port, Ordering::Relaxed);
        self.stop = Some(stop);
        self.thread = Some(th);
        true
    }

    pub fn stop(&mut self) {
        if let Some(s) = self.stop.take() {
            s.store(true, Ordering::SeqCst);
        }
        if let Some(th) = self.thread.take() {
            let _ = th.join();
        }
        self.port.store(0, Ordering::Relaxed);
    }
}

impl Drop for VrchatOscListener {
    fn drop(&mut self) {
        self.stop();
    }
}

// ============================================================================
// System Tray (Linux ksni StatusNotifierItem / Windows tray-icon)
// ============================================================================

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
                label: if st.live { "Stop Voice Changer" } else { "Start Voice Changer" }.into(),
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

pub struct SystemTrayController {
    state: Arc<Mutex<TrayState>>,
    #[cfg(target_os = "linux")]
    handle: Option<ksni::blocking::Handle<LinuxKsniTray>>,
    #[cfg(target_os = "windows")]
    icon: Option<tray_icon::TrayIcon>,
    #[cfg(target_os = "windows")]
    stop_flag: Option<Arc<AtomicBool>>,
    #[cfg(target_os = "windows")]
    thread: Option<JoinHandle<()>>,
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
            use tray_icon::menu::{Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem};
            use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};

            let menu = Menu::new();
            let _ = menu.append(&MenuItem::with_id(MenuId::new("show"), "Show / Hide Window", true, None));
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&MenuItem::with_id(MenuId::new("live"), "Start / Stop", true, None));
            let _ = menu.append(&MenuItem::with_id(MenuId::new("bypass"), "Toggle A/B Bypass", true, None));
            let _ = menu.append(&MenuItem::with_id(MenuId::new("mute"), "Toggle Mute", true, None));
            let _ = menu.append(&MenuItem::with_id(MenuId::new("monitor"), "Toggle Monitor", true, None));
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&MenuItem::with_id(MenuId::new("light"), "Preset: Light", true, None));
            let _ = menu.append(&MenuItem::with_id(MenuId::new("medium"), "Preset: Medium", true, None));
            let _ = menu.append(&MenuItem::with_id(MenuId::new("strong"), "Preset: Strong", true, None));
            let _ = menu.append(&MenuItem::with_id(MenuId::new("mode"), "Switch Feminine / Masculine", true, None));
            let _ = menu.append(&MenuItem::with_id(MenuId::new("hud"), "Toggle Mini-HUD", true, None));
            let _ = menu.append(&PredefinedMenuItem::separator());
            let _ = menu.append(&MenuItem::with_id(MenuId::new("quit"), "Quit", true, None));

            let st = state.lock().map(|g| g.clone()).unwrap_or_default();
            let (rgba, w, h) = build_tray_rgba(&st);
            let icon_img = Icon::from_rgba(rgba, w, h).map_err(|e| format!("tray icon: {e}"))?;

            let tray = TrayIconBuilder::new()
                .with_menu(Box::new(menu))
                .with_tooltip(APP_NAME)
                .with_icon(icon_img)
                .build()
                .map_err(|e| format!("tray build: {e}"))?;

            let stop_flag = Arc::new(AtomicBool::new(false));
            let stop_bg = stop_flag.clone();
            let cb = on_action;
            let th = thread::Builder::new()
                .name("n3k0-tray-win".into())
                .spawn(move || {
                    let menu_rx = MenuEvent::receiver();
                    let icon_rx = TrayIconEvent::receiver();
                    while !stop_bg.load(Ordering::Relaxed) {
                        while let Ok(ev) = menu_rx.try_recv() {
                            let act = match ev.id.0.as_str() {
                                "show" => Some(TrayAction::ToggleShow),
                                "live" => Some(TrayAction::ToggleLive),
                                "bypass" => Some(TrayAction::ToggleBypass),
                                "mute" => Some(TrayAction::ToggleMute),
                                "monitor" => Some(TrayAction::ToggleMonitor),
                                "light" => Some(TrayAction::Preset("Light")),
                                "medium" => Some(TrayAction::Preset("Medium")),
                                "strong" => Some(TrayAction::Preset("Strong")),
                                "mode" => Some(TrayAction::ToggleMode),
                                "hud" => Some(TrayAction::ToggleHud),
                                "quit" => Some(TrayAction::Quit),
                                _ => None,
                            };
                            if let Some(a) = act {
                                cb(a);
                            }
                        }
                        while let Ok(ev) = icon_rx.try_recv() {
                            if matches!(ev, TrayIconEvent::DoubleClick { .. }) {
                                cb(TrayAction::ToggleShow);
                            }
                        }
                        thread::sleep(Duration::from_millis(50));
                    }
                })
                .ok();

            Ok(Self {
                state,
                icon: Some(tray),
                stop_flag: Some(stop_flag),
                thread: th,
            })
        }
    }

    pub fn update(&mut self, next: TrayState) {
        if let Ok(mut g) = self.state.lock() {
            *g = next.clone();
        }
        #[cfg(target_os = "linux")]
        if let Some(ref h) = self.handle {
            h.update(|_| {});
        }
        #[cfg(target_os = "windows")]
        if let Some(ref icon) = self.icon {
            let (rgba, w, h) = build_tray_rgba(&next);
            if let Ok(img) = tray_icon::Icon::from_rgba(rgba, w, h) {
                let _ = icon.set_icon(Some(img));
            }
            let status = if next.muted {
                "Muted"
            } else if next.bypass {
                "Bypassed"
            } else if next.live {
                "Live"
            } else {
                "Stopped"
            };
            let _ = icon.set_tooltip(Some(format!("{APP_NAME} — {status}")));
        }
    }

    pub fn stop(&mut self) {
        #[cfg(target_os = "linux")]
        if let Some(h) = self.handle.take() {
            h.shutdown();
        }
        #[cfg(target_os = "windows")]
        {
            if let Some(s) = self.stop_flag.take() {
                s.store(true, Ordering::SeqCst);
            }
            self.icon.take();
            if let Some(th) = self.thread.take() {
                let _ = th.join();
            }
        }
    }
}

impl Drop for SystemTrayController {
    fn drop(&mut self) {
        self.stop();
    }
}

// ============================================================================
// Windows Global Hotkeys (Ctrl+Alt+Space/B/M/U/P/1/2/3/G)
// ============================================================================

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
}

pub struct GlobalHotkeyManager {
    #[cfg(windows)]
    thread_id: u32,
    #[cfg(windows)]
    thread: Option<JoinHandle<()>>,
}

impl GlobalHotkeyManager {
    pub fn start(on_hotkey: Arc<dyn Fn(HotkeyAction) + Send + Sync>) -> Option<Self> {
        #[cfg(not(windows))]
        {
            let _ = on_hotkey;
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

            let (tx, rx) = mpsc::sync_channel::<(u32, bool)>(1);
            let th = thread::Builder::new()
                .name("n3k0-hotkeys".into())
                .spawn(move || {
                    let tid = unsafe { GetCurrentThreadId() };
                    let mut msg: MSG = unsafe { std::mem::zeroed() };
                    unsafe {
                        PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE);
                    }
                    let mods = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT;
                    let bindings: [(i32, u32, HotkeyAction); 9] = [
                        (101, 0x20, HotkeyAction::ToggleLive),
                        (102, 0x42, HotkeyAction::ToggleBypass),
                        (103, 0x4D, HotkeyAction::ToggleMonitor),
                        (104, 0x31, HotkeyAction::PresetLight),
                        (105, 0x32, HotkeyAction::PresetMedium),
                        (106, 0x33, HotkeyAction::PresetStrong),
                        (107, 0x47, HotkeyAction::ToggleMode),
                        (108, 0x55, HotkeyAction::ToggleMute),
                        (109, 0x50, HotkeyAction::TogglePersona),
                    ];
                    let mut any_ok = false;
                    for (id, vk, _) in &bindings {
                        let ok = unsafe { RegisterHotKey(std::ptr::null_mut(), *id, mods, *vk) };
                        if ok != 0 {
                            any_ok = true;
                        }
                    }
                    let _ = tx.send((tid, any_ok));
                    if !any_ok {
                        return;
                    }
                    while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
                        if msg.message == WM_HOTKEY {
                            let id = msg.wParam as i32;
                            if let Some((_, _, act)) = bindings.iter().find(|(bid, _, _)| *bid == id) {
                                on_hotkey(*act);
                            }
                        }
                    }
                    for (id, _, _) in &bindings {
                        unsafe {
                            UnregisterHotKey(std::ptr::null_mut(), *id);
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

// ============================================================================
// HTTPS-Only TLS Client + GitHub Release Checker + RVC Base Model Downloader
// ============================================================================

pub(crate) fn build_http_agent(recv_timeout_secs: u64, total_timeout_secs: u64) -> Result<ureq::Agent, String> {
    #[allow(deprecated)]
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let tls_cfg = ureq::tls::TlsConfig::builder()
        .provider(ureq::tls::TlsProvider::Rustls)
        .unversioned_rustls_crypto_provider(provider)
        .root_certs(ureq::tls::RootCerts::WebPki)
        .build();

    let cfg = ureq::config::Config::builder()
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(20)))
        .timeout_per_read(Some(Duration::from_secs(recv_timeout_secs)))
        .timeout_global(Some(Duration::from_secs(total_timeout_secs)))
        .tls_config(tls_cfg)
        .user_agent(format!("N3K0-Voice-Changer/{VERSION}"))
        .build();
    Ok(cfg.new_agent())
}

#[derive(Debug, Clone)]
pub struct UpdateCheckResult {
    pub latest_tag: String,
    pub html_url: String,
    pub is_newer: bool,
}

pub fn check_github_updates() -> Result<UpdateCheckResult, String> {
    let agent = build_http_agent(10, 15)?;
    let mut resp = agent
        .get("https://api.github.com/repos/N3K0CH1/n3k0-voice-changer/releases/latest")
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("GitHub request failed: {e}"))?;
    let mut body = String::new();
    resp.body_mut()
        .as_reader()
        .take(512 * 1024)
        .read_to_string(&mut body)
        .map_err(|e| format!("read response: {e}"))?;
    let val: Value = serde_json::from_str(&body).map_err(|e| format!("invalid JSON: {e}"))?;
    let tag = val
        .get("tag_name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim_start_matches(['v', 'V'])
        .to_string();
    let html_url = val
        .get("html_url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let safe_url = if html_url.starts_with("https://github.com/") {
        html_url
    } else {
        String::new()
    };
    let remote = crate::config::parse_semver(&tag);
    let local = crate::config::parse_semver(VERSION);
    let is_newer = matches!((remote, local), (Some(r), Some(l)) if r > l);
    Ok(UpdateCheckResult {
        latest_tag: tag,
        html_url: safe_url,
        is_newer,
    })
}

pub fn min_base_file_size(fname: &str) -> u64 {
    if fname == RVC_VEC_FILENAME {
        100_000_000
    } else if fname == RVC_FCPE_FILENAME {
        10_000_000
    } else {
        1_000_000
    }
}

pub fn max_base_file_size(fname: &str) -> u64 {
    if fname == RVC_VEC_FILENAME {
        600_000_000 // ~378 MB ContentVec + generous margin
    } else if fname == RVC_FCPE_FILENAME {
        120_000_000 // ~41 MB FCPE + margin
    } else {
        150_000_000
    }
}

pub fn valid_base_file(path: &Path) -> bool {
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let min_sz = min_base_file_size(fname);
    let max_sz = max_base_file_size(fname);
    fs::metadata(path)
        .map(|m| m.is_file() && m.len() >= min_sz && m.len() <= max_sz)
        .unwrap_or(false)
}

pub struct BaseModelDownloader {
    cancel_flag: Arc<AtomicBool>,
    running: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl BaseModelDownloader {
    pub fn start(
        paths: AppPaths,
        verify_existing: bool,
        on_progress: Arc<dyn Fn(u32, String) + Send + Sync>,
        on_done: Arc<dyn Fn(bool, String) + Send + Sync>,
    ) -> Self {
        let cancel_flag = Arc::new(AtomicBool::new(false));
        let running = Arc::new(AtomicBool::new(true));
        let c_bg = cancel_flag.clone();
        let r_bg = running.clone();

        let th = thread::Builder::new()
            .name("n3k0-dl".into())
            .spawn(move || {
                let res = run_base_download(&paths, verify_existing, &c_bg, &on_progress);
                r_bg.store(false, Ordering::SeqCst);
                match res {
                    Ok(msg) => on_done(true, msg),
                    Err(msg) => on_done(false, msg),
                }
            })
            .ok();

        Self {
            cancel_flag,
            running,
            thread: th,
        }
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire)
    }

    pub fn cancel(&self) {
        self.cancel_flag.store(true, Ordering::SeqCst);
    }

    pub fn join(&mut self) {
        self.cancel();
        if let Some(th) = self.thread.take() {
            let _ = th.join();
        }
    }
}

impl Drop for BaseModelDownloader {
    fn drop(&mut self) {
        self.cancel();
    }
}

fn run_base_download(
    paths: &AppPaths,
    verify_existing: bool,
    cancel: &AtomicBool,
    on_progress: &Arc<dyn Fn(u32, String) + Send + Sync>,
) -> Result<String, String> {
    fs::create_dir_all(&paths.rvc_models_dir)
        .map_err(|e| format!("Could not create models folder: {e}"))?;
    fs::create_dir_all(&paths.rvc_voices_dir)
        .map_err(|e| format!("Could not create voices folder: {e}"))?;

    // Per-chunk receive timeout 20 s so cancelling a stalled download never blocks 30 minutes
    let agent = build_http_agent(20, 1800)?;
    let total_files = RVC_BASE_DOWNLOADS.len().max(1);

    for (idx, item) in RVC_BASE_DOWNLOADS.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Download cancelled".into());
        }
        let dst = paths.rvc_models_dir.join(item.filename);
        if valid_base_file(&dst) {
            if verify_existing && !item.sha256.is_empty() {
                on_progress(
                    (100 * idx / total_files) as u32,
                    format!("Verifying SHA-256 of {}…", item.filename),
                );
                if verify_file_sha256(&dst, item.sha256, cancel)? {
                    on_progress(
                        (100 * (idx + 1) / total_files) as u32,
                        format!("Verified OK: {}", item.filename),
                    );
                    continue;
                }
            } else {
                on_progress(
                    (100 * (idx + 1) / total_files) as u32,
                    format!("Already installed: {}", item.filename),
                );
                continue;
            }
        }

        let tmp = dst.with_extension("onnx.part");
        let min_sz = min_base_file_size(item.filename);
        let max_sz = max_base_file_size(item.filename);
        let dl_res: Result<(), String> = (|| {
            let mut resp = agent
                .get(item.url)
                .call()
                .map_err(|e| format!("HTTP error: {e}"))?;
            let total: u64 = resp
                .headers()
                .get("content-length")
                .and_then(|v| v.to_str().ok())
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0);
            if total > max_sz {
                return Err(format!("remote file exceeds safety size limit ({total} bytes)"));
            }

            let mut reader = resp.body_mut().as_reader();
            let mut file = File::create(&tmp).map_err(|e| format!("create part file: {e}"))?;
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 262_144];
            let mut done: u64 = 0;

            loop {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Download cancelled".into());
                }
                let n = reader.read(&mut buf).map_err(|e| format!("read stream: {e}"))?;
                if n == 0 {
                    break;
                }
                done = done.saturating_add(n as u64);
                if done > max_sz {
                    return Err(format!("stream exceeded safety size limit ({max_sz} bytes)"));
                }
                file.write_all(&buf[..n])
                    .map_err(|e| format!("write part file: {e}"))?;
                hasher.update(&buf[..n]);

                let mb_done = done as f64 / (1024.0 * 1024.0);
                if total > 0 {
                    let mb_tot = total as f64 / (1024.0 * 1024.0);
                    let frac = (idx as f64 + (done as f64 / total as f64)) / total_files as f64;
                    on_progress(
                        (frac * 100.0).min(99.0) as u32,
                        format!(
                            "Downloading {} ({mb_done:.1} / {mb_tot:.1} MB) — {}",
                            item.filename, item.desc
                        ),
                    );
                } else {
                    on_progress(
                        (100 * idx / total_files) as u32,
                        format!("Downloading {} ({mb_done:.1} MB)…", item.filename),
                    );
                }
            }
            file.flush().map_err(|e| format!("flush: {e}"))?;
            drop(file);

            if cancel.load(Ordering::Relaxed) {
                return Err("Download cancelled".into());
            }
            if total > 0 && done < total {
                return Err(format!("incomplete download ({done} / {total} bytes)"));
            }
            if done < min_sz {
                return Err(format!("downloaded file unexpectedly small ({done} bytes)"));
            }
            if !item.sha256.is_empty() {
                let got = hex_lower(&hasher.finalize());
                if got != item.sha256.to_ascii_lowercase() {
                    return Err(format!(
                        "SHA-256 checksum mismatch for {} (expected {}…, got {}…)",
                        item.filename,
                        &item.sha256[..12.min(item.sha256.len())],
                        &got[..12.min(got.len())]
                    ));
                }
            }
            fs::rename(&tmp, &dst).map_err(|e| format!("rename model: {e}"))?;
            Ok(())
        })();

        if let Err(err) = dl_res {
            let _ = fs::remove_file(&tmp);
            if cancel.load(Ordering::Relaxed) {
                return Err("Download cancelled".into());
            }
            return Err(format!("Failed downloading {}: {err}", item.filename));
        }
    }

    on_progress(100, "Base models ready (ContentVec + SwiftF0/FCPE)".into());
    Ok("RVC v2 base models downloaded and ready".into())
}

fn verify_file_sha256(path: &Path, expected: &str, cancel: &AtomicBool) -> Result<bool, String> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(_) => return Ok(false),
    };
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 524_288];
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err("Verification cancelled".into());
        }
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return Ok(false),
        }
    }
    Ok(hex_lower(&hasher.finalize()) == expected.to_ascii_lowercase())
}

// ============================================================================
// Diagnostics & Privacy Redaction
// ============================================================================

fn replace_case_insensitive_ascii(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() || !needle.is_ascii() {
        return haystack.replace(needle, replacement);
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.len() > hb.len() {
        return haystack.to_string();
    }
    let mut out = String::with_capacity(haystack.len());
    let mut i = 0;
    while i < hb.len() {
        if i + nb.len() <= hb.len() && hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            out.push_str(replacement);
            i += nb.len();
        } else if let Some(ch) = haystack[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

fn find_substr(haystack: &str, needle: &str, case_insensitive: bool) -> Option<usize> {
    if !case_insensitive || !needle.is_ascii() {
        return haystack.find(needle);
    }
    let hb = haystack.as_bytes();
    let nb = needle.as_bytes();
    if nb.is_empty() || nb.len() > hb.len() {
        return None;
    }
    let mut i = 0;
    while i + nb.len() <= hb.len() {
        if hb[i..i + nb.len()].eq_ignore_ascii_case(nb) {
            return Some(i);
        }
        i += haystack[i..].chars().next().map_or(1, char::len_utf8);
    }
    None
}

/// Strip local home paths and OS usernames from diagnostic lines before sharing.
pub fn redact_sensitive(text: &str) -> String {
    let mut out = text.to_string();
    for env_h in ["HOME", "USERPROFILE"] {
        if let Ok(home) = std::env::var(env_h) {
            let trimmed = home.trim();
            if trimmed.len() > 1 {
                out = if cfg!(windows) {
                    replace_case_insensitive_ascii(&out, trimmed, "<HOME>")
                } else {
                    out.replace(trimmed, "<HOME>")
                };
                let slash = trimmed.replace('\\', "/");
                if slash != trimmed {
                    out = if cfg!(windows) {
                        replace_case_insensitive_ascii(&out, &slash, "<HOME>")
                    } else {
                        out.replace(&slash, "<HOME>")
                    };
                }
            }
        }
    }
    for env_k in ["USER", "USERNAME", "LOGNAME"] {
        if let Ok(u) = std::env::var(env_k) {
            let trimmed = u.trim();
            if trimmed.len() >= 2 {
                for sep in ['/', '\\'] {
                    let pat = format!("{sep}{trimmed}");
                    let mut rebuilt = String::with_capacity(out.len());
                    let mut rest = out.as_str();
                    while let Some(idx) = find_substr(rest, &pat, cfg!(windows)) {
                        let after = idx + pat.len();
                        let end_ok = rest[after..]
                            .chars()
                            .next()
                            .is_none_or(|c| matches!(c, '/' | '\\' | ' ' | ':' | ';' | ',' | '\'' | '"' | ')' | ']' | '\n' | '\r'));
                        rebuilt.push_str(&rest[..idx]);
                        if end_ok {
                            rebuilt.push(sep);
                            rebuilt.push_str("<USER>");
                            rest = &rest[after..];
                        } else {
                            rebuilt.push_str(&rest[idx..after]);
                            rest = &rest[after..];
                        }
                    }
                    rebuilt.push_str(rest);
                    out = rebuilt;
                }
            }
        }
    }
    out
}

pub fn build_diagnostics_report(
    paths: &AppPaths,
    cfg: &AppConfig,
    state: &str,
    last_meter: &FullTelemetry,
    connected_apps: &[String],
    warnings: &[String],
) -> String {
    let models_dir = paths.assets_dir.join("models");
    let has_flashsr = models_dir.join("flashsr.onnx").exists();
    let has_gtcrn = models_dir.join("gtcrn_simple.onnx").exists();
    let has_swiftf0 = models_dir.join("swiftf0.onnx").exists();

    let bk_label = if last_meter.rvc_state == 1 {
        "RVC v2"
    } else if last_meter.backend == 0 {
        "TRUE-ENV CEP"
    } else {
        "HNM-PSOLA"
    };

    let mut lines = vec![
        format!("{APP_NAME} v{VERSION} (Native Rust + Slint Studio, In-Process C11 Engine)"),
        format!("OS: {} ({})", std::env::consts::OS, std::env::consts::ARCH),
        format!("Engine state: {state}"),
        format!(
            "Voice mode: {} | Preset: {}",
            if cfg.voice_mode == MODE_MASC {
                "Masculine"
            } else {
                "Feminine"
            },
            cfg.preset
        ),
        format!(
            "Denoiser: strength={:.0}%, mode={}",
            cfg.denoise * 100.0,
            if cfg.denoise_mode == DENOISE_GTCRN {
                "GTCRN Neural"
            } else {
                "Bark DSP"
            }
        ),
        format!(
            "FlashSR Neural Polish: {} | RVC Persona enabled: {}",
            cfg.neural_polish, cfg.rvc_enable
        ),
        format!(
            "Low latency: {} | Echo cancel: {}",
            cfg.low_latency, cfg.echo_cancel
        ),
        format!(
            "Bundled ONNX models: flashsr={has_flashsr}, gtcrn={has_gtcrn}, swiftf0={has_swiftf0}"
        ),
        format!(
            "Connected apps: {}",
            if connected_apps.is_empty() {
                "none detected".to_string()
            } else {
                connected_apps.join(", ")
            }
        ),
        format!(
            "Last telemetry: lat={:.0} ms | bk={bk_label} | noise={:.1} dB | gr={:.1} dB | rvc={} ({:.1} ms)",
            last_meter.lat_ms,
            last_meter.noise_db,
            last_meter.comp_gr_db,
            last_meter.rvc_state,
            last_meter.rvc_ms,
        ),
        String::new(),
        "Recent warnings / events:".to_string(),
    ];
    if warnings.is_empty() {
        lines.push("  (none)".to_string());
    } else {
        let start = warnings.len().saturating_sub(15);
        for w in &warnings[start..] {
            lines.push(redact_sensitive(w));
        }
    }
    lines.join("\n")
}
