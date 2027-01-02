//! Localhost HTTP API + transparent OBS Browser Source `/overlay`.
//! Hardened against DNS rebinding (`Host` validation), cross-site CSRF (`Origin` / `Sec-Fetch-Site`),
//! Slowloris shutdown hangs (strict per-connection deadlines), and connection flooding (16-conn cap).

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use n3k0_ipc::{CommandDispatcher, StatusProvider};
use serde_json::Value;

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
const eng=j.engine||(j.persona?'Persona':(j.pcnsf?'PC-NSF':(j.flashsr?'Hybrid':'Pure DSP')));
const tag=eng!=='Pure DSP'?' · '+eng:'';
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

#[cfg(unix)]
use super::task_util::{unix_wake_pipe, UnixWakeRead, UnixWakeWrite};

struct ActiveHttpServer {
    port: u16,
    stop: Arc<AtomicBool>,
    #[cfg(unix)]
    wake_wr: UnixWakeWrite,
    thread: Option<JoinHandle<()>>,
}

impl ActiveHttpServer {
    fn shutdown(mut self) {
        self.stop.store(true, Ordering::SeqCst);
        #[cfg(unix)]
        self.wake_wr.wake_and_close();
        #[cfg(windows)]
        {
            // Poke loopback listener so blocking accept() wakes immediately (0 ms shutdown).
            let _ = TcpStream::connect(("127.0.0.1", self.port));
        }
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
        #[cfg(unix)]
        if listener.set_nonblocking(true).is_err() {
            return false;
        }
        let bound_port = match listener.local_addr() {
            Ok(a) => a.port(),
            Err(_) => port,
        };

        #[cfg(unix)]
        let (wake_rd, wake_wr) = match unix_wake_pipe() {
            Ok(p) => p,
            Err(_) => return false,
        };

        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let status_fn = self.status_provider.clone();
        let cmd_fn = self.cmd_dispatcher.clone();

        let th = match thread::Builder::new()
            .name("n3k0-http".into())
            .spawn(move || {
                #[cfg(unix)]
                http_accept_loop(listener, stop_bg, bound_port, status_fn, cmd_fn, wake_rd);
                #[cfg(not(unix))]
                http_accept_loop(listener, stop_bg, bound_port, status_fn, cmd_fn);
            }) {
            Ok(t) => t,
            Err(_) => return false,
        };

        let old = self.active.replace(ActiveHttpServer {
            port: bound_port,
            stop,
            #[cfg(unix)]
            wake_wr,
            thread: Some(th),
        });
        if let Some(prev) = old {
            prev.shutdown();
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

struct HttpConnGuard(Arc<AtomicUsize>);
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
    #[cfg(unix)] wake_rd: UnixWakeRead,
) {
    let active_conns = Arc::new(AtomicUsize::new(0));
    while !stop.load(Ordering::Relaxed) {
        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            let mut pfds = [
                libc::pollfd {
                    fd: listener.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
                libc::pollfd {
                    fd: wake_rd.as_raw_fd(),
                    events: libc::POLLIN,
                    revents: 0,
                },
            ];
            let pr = unsafe { libc::poll(pfds.as_mut_ptr(), 2, -1) };
            if pr < 0 {
                if std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                break;
            }
            if stop.load(Ordering::Relaxed)
                || (pfds[1].revents
                    & (libc::POLLIN | libc::POLLERR | libc::POLLHUP | libc::POLLNVAL))
                    != 0
                || (pfds[0].revents & (libc::POLLERR | libc::POLLHUP | libc::POLLNVAL)) != 0
            {
                break;
            }
            if (pfds[0].revents & libc::POLLIN) == 0 {
                continue;
            }
        }
        match listener.accept() {
            Ok((stream, _addr)) => {
                if stop.load(Ordering::Relaxed) {
                    drop(stream);
                    break;
                }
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
                #[cfg(not(unix))]
                thread::sleep(Duration::from_millis(20));
                continue;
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

fn send_http_response(
    stream: &mut TcpStream,
    code: u16,
    reason: &str,
    ctype: &str,
    extra_headers: &str,
    body: &[u8],
) {
    let head = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n{extra_headers}Connection: close\r\n\r\n",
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

    while Instant::now() < deadline && !stop.load(Ordering::Relaxed) {
        match stream.read(&mut tmp) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&tmp[..n]);
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    if pos + 4 > 8192 {
                        send_http_response(&mut stream, 431, "Headers Too Large", "application/json", "", br#"{"ok":false}"#);
                        return;
                    }
                    header_end = Some(pos + 4);
                    break;
                }
                if raw.len() > 8192 {
                    send_http_response(&mut stream, 431, "Headers Too Large", "application/json", "", br#"{"ok":false}"#);
                    return;
                }
            }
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
    let (Some(method), Some(target), Some(version), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"malformed_request_line"}"#);
        return;
    };
    if !matches!(version, "HTTP/1.0" | "HTTP/1.1") {
        send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"unsupported_http_version"}"#);
        return;
    }
    let path = target.split('?').next().unwrap_or("/");

    let mut host: Option<String> = None;
    let mut origin: Option<String> = None;
    let mut sec_site: Option<String> = None;
    let mut content_len: Option<usize> = None;

    for line in lines {
        if line.is_empty() {
            break;
        }
        let Some((k, v)) = line.split_once(':') else {
            send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"malformed_header"}"#);
            return;
        };
        let kl = k.trim().to_ascii_lowercase();
        let vt = v.trim();
        match kl.as_str() {
            "host" => {
                if host.is_some() || vt.is_empty() {
                    send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"invalid_host"}"#);
                    return;
                }
                host = Some(vt.to_string());
            }
            "origin" => {
                if origin.is_some() || vt.is_empty() {
                    send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"invalid_origin"}"#);
                    return;
                }
                origin = Some(vt.trim_end_matches('/').to_ascii_lowercase());
            }
            "sec-fetch-site" => {
                if sec_site.is_some() || vt.is_empty() {
                    send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"invalid_sec_fetch_site"}"#);
                    return;
                }
                sec_site = Some(vt.to_ascii_lowercase());
            }
            "transfer-encoding" => {
                send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"unsupported_transfer_encoding"}"#);
                return;
            }
            "content-length" => {
                if content_len.is_some() {
                    send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"duplicate_content_length"}"#);
                    return;
                }
                if !vt.is_empty() && vt.bytes().all(|b| b.is_ascii_digit()) {
                    if let Ok(n) = vt.parse::<usize>() {
                        content_len = Some(n);
                    } else {
                        send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false}"#);
                        return;
                    }
                } else {
                    send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false}"#);
                    return;
                }
            }
            _ => {}
        }
    }

    let is_http11 = version == "HTTP/1.1";
    let require_host = is_http11 || method == "POST";
    let host_str = match host.as_deref() {
        Some(h) => h,
        None if require_host => {
            send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false,"error":"missing_host"}"#);
            return;
        }
        None => "",
    };

    if !host_str.is_empty() && !is_allowed_host(host_str, bound_port) {
        send_http_response(
            &mut stream,
            403,
            "Forbidden",
            "application/json",
            "",
            br#"{"ok":false,"error":"forbidden_host"}"#,
        );
        return;
    }

    let origin = origin.unwrap_or_default();
    let sec_site = sec_site.unwrap_or_default();

    let allow_1 = format!("http://127.0.0.1:{bound_port}");
    let allow_2 = format!("http://localhost:{bound_port}");

    match (method, path) {
        ("GET", "/overlay") => {
            send_http_response(
                &mut stream,
                200,
                "OK",
                "text/html; charset=utf-8",
                "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src 'self'; frame-ancestors 'none'\r\n",
                OBS_OVERLAY_HTML.as_bytes(),
            );
        }
        ("GET", "/status") => {
            let body = status_provider().to_string();
            send_http_response(&mut stream, 200, "OK", "application/json", "", body.as_bytes());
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
                    "",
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
                    "",
                    br#"{"ok":false,"error":"payload_too_large"}"#,
                );
                return;
            }
            let mut body = raw[hdr_end..].to_vec();
            let body_deadline = Instant::now() + Duration::from_millis(2000);
            while body.len() < clen
                && Instant::now() < body_deadline
                && !stop.load(Ordering::Relaxed)
            {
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
                send_http_response(&mut stream, 408, "Request Timeout", "application/json", "", br#"{"ok":false}"#);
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
                send_http_response(&mut stream, 400, "Bad Request", "application/json", "", br#"{"ok":false}"#);
                return;
            }
            if matches!(cmd.parse::<n3k0_ipc::ControlCommand>(), Ok(n3k0_ipc::ControlCommand::Status)) {
                let body = status_provider().to_string();
                send_http_response(&mut stream, 200, "OK", "application/json", "", body.as_bytes());
                return;
            }
            let reply = n3k0_ipc::CommandReply::from_tuple(cmd_dispatcher(cmd));
            let (code, reason) = if reply.ok { (200, "OK") } else { (400, "Bad Request") };
            send_http_response(
                &mut stream,
                code,
                reason,
                "application/json",
                "",
                reply.to_json_value().to_string().as_bytes(),
            );
        }
        ("GET", _) => {
            send_http_response(&mut stream, 404, "Not Found", "application/json", "", br#"{"error":"not_found"}"#);
        }
        _ => {
            send_http_response(&mut stream, 404, "Not Found", "application/json", "", br#"{"ok":false}"#);
        }
    }
}
