//! Localhost VRChat UDP OSC listener with recursive `#bundle` unpacking.

use std::sync::atomic::{AtomicBool, AtomicU16, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
        self.port.load(Ordering::Acquire)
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

        self.stop();

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let port_bg = self.port.clone();
        let cb = self.callback.clone();
        // Publish bound_port BEFORE spawning so an early thread error-exit cannot be overwritten!
        self.port.store(bound_port, Ordering::Release);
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
                port_bg.store(0, Ordering::Release);
            }) {
            Ok(t) => t,
            Err(_) => {
                self.port.store(0, Ordering::Release);
                return false;
            }
        };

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
        self.port.store(0, Ordering::Release);
    }
}

impl Drop for VrchatOscListener {
    fn drop(&mut self) {
        self.stop();
    }
}
