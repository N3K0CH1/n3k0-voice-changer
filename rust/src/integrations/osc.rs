//! Localhost VRChat UDP OSC listener with recursive `#bundle` unpacking.

use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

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

/// Iteratively validates a leaf OSC message header (address + bounded type-tag array depth)
/// before handing it to `rosc::decoder::decode_udp` so untrusted nested `[` tags cannot
/// exhaust the call stack.
fn osc_leaf_is_safe(leaf: &[u8]) -> bool {
    if leaf.is_empty() || leaf.len() > 4096 || leaf[0] != b'/' {
        return false;
    }
    let Some(nul1) = leaf.iter().position(|&b| b == 0) else {
        return false;
    };
    let next = (nul1 + 4) & !3;
    if next >= leaf.len() || leaf[next] != b',' {
        return false;
    }
    let Some(rel_nul) = leaf[next..].iter().position(|&b| b == 0) else {
        return false;
    };
    let tags = &leaf[next + 1..next + rel_nul];
    if tags.len() > 32 {
        return false;
    }
    let mut bracket_depth = 0usize;
    for &t in tags {
        match t {
            b'[' => {
                bracket_depth += 1;
                if bracket_depth > 2 {
                    return false;
                }
            }
            b']' => {
                if bracket_depth == 0 {
                    return false;
                }
                bracket_depth -= 1;
            }
            _ => {}
        }
    }
    bracket_depth == 0
}

/// Parse an OSC 1.0 UDP packet (single message or iteratively unpacked `#bundle`) into
/// `(address, args)` with strict packet-size, bundle-depth (<= 8), and message-count (<= 32) caps.
pub fn parse_osc_packets(data: &[u8]) -> Vec<(String, Vec<OscArg>)> {
    const MAX_PACKET: usize = 4096;
    const MAX_DEPTH: usize = 8;
    const MAX_MSGS: usize = 32;

    let mut out = Vec::new();
    if data.is_empty() || data.len() > MAX_PACKET {
        return out;
    }
    let mut stack: Vec<(&[u8], usize)> = Vec::with_capacity(16);
    stack.push((data, 0));

    while let Some((slice, depth)) = stack.pop() {
        if out.len() >= MAX_MSGS || depth > MAX_DEPTH || slice.is_empty() {
            continue;
        }
        if slice.len() >= 16 && &slice[..8] == b"#bundle\0" {
            // Iteratively unpack `#bundle\0` + 8-byte timetag + [u32_be len][elem]...
            let mut elems: Vec<&[u8]> = Vec::new();
            let mut pos = 16usize;
            while pos + 4 <= slice.len() && elems.len() < MAX_MSGS {
                let sz = u32::from_be_bytes([
                    slice[pos],
                    slice[pos + 1],
                    slice[pos + 2],
                    slice[pos + 3],
                ]) as usize;
                pos += 4;
                if sz == 0 || (sz & 3) != 0 || sz > slice.len().saturating_sub(pos) {
                    break;
                }
                elems.push(&slice[pos..pos + sz]);
                pos += sz;
            }
            // Push in reverse so earlier bundle elements emit in wire order
            for elem in elems.into_iter().rev() {
                if depth < MAX_DEPTH && stack.len() < MAX_MSGS * 2 {
                    stack.push((elem, depth + 1));
                }
            }
            continue;
        }
        if !osc_leaf_is_safe(slice) {
            continue;
        }
        if let Ok((_rem, rosc::OscPacket::Message(msg))) = rosc::decoder::decode_udp(slice) {
            if !msg.addr.starts_with('/') {
                continue;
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
    }
    out
}

pub type OscCallback = Arc<dyn Fn(String, Vec<OscArg>) + Send + Sync>;

struct ActiveOscServer {
    port: Arc<AtomicU16>,
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    wake_wr: std::os::unix::io::RawFd,
    thread: Option<JoinHandle<()>>,
}

impl ActiveOscServer {
    fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        if self.wake_wr >= 0 {
            let b: u8 = 1;
            unsafe {
                let _ = libc::write(self.wake_wr, &b as *const u8 as *const libc::c_void, 1);
            }
        }
        #[cfg(windows)]
        {
            let p = self.port.load(Ordering::Acquire);
            if p > 0 {
                if let Ok(poke) = std::net::UdpSocket::bind(("127.0.0.1", 0)) {
                    let _ = poke.send_to(&[], ("127.0.0.1", p));
                }
            }
        }
        if let Some(th) = self.thread.take() {
            let _ = th.join();
        }
        #[cfg(unix)]
        if self.wake_wr >= 0 {
            unsafe {
                libc::close(self.wake_wr);
            }
            self.wake_wr = -1;
        }
        self.port.store(0, Ordering::Release);
    }
}

pub struct VrchatOscListener {
    callback: OscCallback,
    active: Option<ActiveOscServer>,
}

impl VrchatOscListener {
    pub fn new(callback: OscCallback) -> Self {
        Self {
            callback,
            active: None,
        }
    }

    pub fn port(&self) -> u16 {
        self.active
            .as_ref()
            .map(|a| a.port.load(Ordering::Acquire))
            .unwrap_or(0)
    }

    /// Builds and spawns the new UDP listener FIRST; preserves existing listener on any failure.
    pub fn start(&mut self, port: u16) -> bool {
        if let Some(ref a) = self.active {
            if port > 0 && a.port.load(Ordering::Acquire) == port {
                return true;
            }
        }
        let sock = match std::net::UdpSocket::bind(("127.0.0.1", port)) {
            Ok(s) => s,
            Err(_) => return false,
        };
        #[cfg(unix)]
        if sock.set_nonblocking(true).is_err() {
            return false;
        }
        #[cfg(windows)]
        let _ = sock.set_read_timeout(Some(std::time::Duration::from_millis(250)));
        let bound_port = sock.local_addr().map(|a| a.port()).unwrap_or(port);

        #[cfg(unix)]
        let (wake_rd, wake_wr) = {
            let mut fds = [-1i32; 2];
            if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
                return false;
            }
            unsafe {
                for fd in fds {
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
            (fds[0], fds[1])
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let port_arc = Arc::new(AtomicU16::new(bound_port));
        let port_bg = port_arc.clone();
        let cb = self.callback.clone();
        let th = match thread::Builder::new()
            .name("n3k0-osc".into())
            .spawn(move || {
                let mut buf = [0u8; 4096];
                while !stop_bg.load(Ordering::Relaxed) {
                    #[cfg(unix)]
                    {
                        use std::os::unix::io::AsRawFd;
                        let mut pfds = [
                            libc::pollfd {
                                fd: sock.as_raw_fd(),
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
                    }
                    match sock.recv_from(&mut buf) {
                        Ok((n, _addr)) if n > 0 => {
                            if stop_bg.load(Ordering::Relaxed) {
                                break;
                            }
                            for (addr, args) in parse_osc_packets(&buf[..n]) {
                                if addr.starts_with("/n3k0/") || addr == "/avatar/change" {
                                    cb(addr, args);
                                }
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
                #[cfg(unix)]
                if wake_rd >= 0 {
                    unsafe {
                        libc::close(wake_rd);
                    }
                }
                port_bg.store(0, Ordering::Release);
            }) {
            Ok(t) => t,
            Err(_) => {
                #[cfg(unix)]
                unsafe {
                    libc::close(wake_rd);
                    libc::close(wake_wr);
                }
                return false;
            }
        };

        let next = ActiveOscServer {
            port: port_arc,
            stop,
            #[cfg(unix)]
            wake_wr,
            thread: Some(th),
        };
        if let Some(old) = self.active.replace(next) {
            old.shutdown();
        }
        true
    }

    pub fn stop(&mut self) {
        if let Some(old) = self.active.take() {
            old.shutdown();
        }
    }
}

impl Drop for VrchatOscListener {
    fn drop(&mut self) {
        self.stop();
    }
}
