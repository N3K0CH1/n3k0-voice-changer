"""Power-user ecosystem integrations (v3.0):
- Single-instance QLocalServer + `n3k0vc-ctl` CLI socket protocol
- Optional local 127.0.0.1 HTTP API + live OBS Browser-Source Overlay (`/overlay`)
- Optional local 127.0.0.1 VRChat UDP OSC listener (`/avatar/change`, `/n3k0/*`)
"""
from __future__ import annotations

import hashlib
import json
import math
import os
import socket
import struct
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from typing import Callable

from PySide6.QtCore import QObject, QTimer, Signal
from PySide6.QtNetwork import QLocalServer, QLocalSocket


def _posix_ipc_dir(base_name: str) -> str:
    """Prefer private per-user $XDG_RUNTIME_DIR (mode 0700) over world-writable /tmp to avoid pre-creation DoS."""
    xdg = os.environ.get("XDG_RUNTIME_DIR", "").strip()
    if xdg and os.path.isdir(xdg) and hasattr(os, "getuid"):
        try:
            st = os.stat(xdg)
            cand = os.path.join(xdg, base_name)
            if st.st_uid == os.getuid() and (st.st_mode & 0o077) == 0 and len(cand.encode("utf-8")) < 96:
                return xdg
        except OSError:
            pass
    return tempfile.gettempdir()


def ipc_server_name() -> str:
    override = os.environ.get("N3K0_IPC_NAME", "").strip()
    if override:
        base = override
    elif hasattr(os, "getuid"):
        base = f"n3k0-voice-changer-v3-ipc-{os.getuid()}"
    else:
        user = os.environ.get("USERNAME") or os.environ.get("USER") or "user"
        tag = hashlib.sha256(user.encode("utf-8", errors="ignore")).hexdigest()[:12]
        base = f"n3k0-voice-changer-v3-ipc-{tag}"
    if os.name == "posix":
        if base.startswith("/"):
            return base
        return os.path.join(_posix_ipc_dir(base), base)
    return base


IPC_SERVER_NAME = ipc_server_name()


# --------------------------------------------------------------------------- Single-Instance Local IPC
class LocalIPCServer(QObject):
    """QLocalServer allowing `n3k0vc-ctl` CLI and second app launches to control the live window."""

    commandReceived = Signal(str)

    def __init__(self, status_provider: Callable[[], dict], parent: QObject | None = None,
                 command_handler: Callable[[str], tuple[bool, str]] | None = None) -> None:
        super().__init__(parent)
        self._status_provider = status_provider
        self._command_handler = command_handler
        self._server = QLocalServer(self)
        self._server.setSocketOptions(QLocalServer.SocketOption.UserAccessOption)
        self._server.newConnection.connect(self._on_conn)

    def start(self) -> bool:
        name = ipc_server_name()
        QLocalServer.removeServer(name)
        return self._server.listen(name)

    def stop(self) -> None:
        self._server.close()

    def _on_conn(self) -> None:
        while self._server.hasPendingConnections():
            sock = self._server.nextPendingConnection()
            if sock is None:
                break
            buf = bytearray()
            done = [False]
            idle = QTimer(sock)
            idle.setSingleShot(True)
            idle.timeout.connect(lambda s=sock: s.disconnectFromServer())
            idle.start(1500)
            sock.readyRead.connect(lambda s=sock, b=buf, d=done, tm=idle: self._handle_socket(s, b, d, tm))
            sock.disconnected.connect(sock.deleteLater)
            if sock.bytesAvailable() > 0:
                self._handle_socket(sock, buf, done, idle)

    def _handle_socket(self, sock: QLocalSocket, buf: bytearray, done: list[bool], idle: QTimer) -> None:
        if done[0]:
            return
        chunk = bytes(sock.readAll())
        if not chunk:
            return
        buf.extend(chunk)
        if len(buf) > 4096:
            done[0] = True
            idle.stop()
            sock.disconnectFromServer()
            return
        if b"\n" not in buf:
            return
        done[0] = True
        idle.stop()
        raw = buf.split(b"\n", 1)[0].decode("utf-8", errors="replace").strip()
        if not raw:
            sock.disconnectFromServer()
            return
        if raw == "status":
            resp = json.dumps(self._status_provider())
            sock.write((resp + "\n").encode("utf-8"))
        elif self._command_handler is not None:
            ok, msg = self._command_handler(raw)
            payload = {"ok": bool(ok)}
            if msg:
                payload["msg" if ok else "error"] = msg
            sock.write((json.dumps(payload) + "\n").encode("utf-8"))
        else:
            self.commandReceived.emit(raw)
            sock.write(b'{"ok":true}\n')
        sock.flush()
        sock.waitForBytesWritten(300)
        # Let the client read the response and close first; on Windows named pipes an
        # immediate DisconnectNamedPipe() can drop unread bytes before ReadFile() sees them.
        idle.start(300)


def send_ipc_command(cmd: str, timeout_ms: int = 800) -> str | None:
    """Send a single-line command to an already-running N3K0 instance; return response or None."""
    sock = QLocalSocket()
    sock.connectToServer(ipc_server_name())
    if not sock.waitForConnected(timeout_ms):
        return None
    sock.write((cmd.strip() + "\n").encode("utf-8"))
    sock.flush()
    sock.waitForBytesWritten(timeout_ms)
    buf = bytearray()
    # Drain any bytes buffered before/after waitForReadyRead (prevents Windows named-pipe short-read race)
    while len(buf) < 65536:
        if sock.bytesAvailable() > 0:
            chunk = bytes(sock.readAll())
            if chunk:
                buf.extend(chunk)
                if b"\n" in buf:
                    break
                continue
        if not sock.waitForReadyRead(timeout_ms):
            if sock.bytesAvailable() > 0:
                buf.extend(bytes(sock.readAll()))
            break
    sock.disconnectFromServer()
    return buf.decode("utf-8", errors="replace").strip()


# --------------------------------------------------------------------------- Local HTTP + OBS Overlay Server
_OBS_OVERLAY_HTML = """<!doctype html>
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
</script></body></html>"""


class _LocalHTTPServer(ThreadingHTTPServer):
    allow_reuse_address = (os.name != "nt")


class LocalAPIServer(QObject):
    """Localhost-only HTTP API for Stream Deck, Touch Portal, scripts, and OBS Browser Source overlay.
    NOTE: `status_provider` MUST return a thread-safe plain dict (never touch QWidgets from worker threads!)."""

    commandReceived = Signal(str)
    commandWithResult = Signal(str, object, object)  # (cmd, threading.Event, result_box)

    def __init__(self, status_provider: Callable[[], dict], parent: QObject | None = None) -> None:
        super().__init__(parent)
        self._status_provider = status_provider
        self._srv: ThreadingHTTPServer | None = None
        self._th: threading.Thread | None = None
        self._use_sync_cmd = False
        self.port = 0

    def enable_sync_dispatch(self, enabled: bool = True) -> None:
        self._use_sync_cmd = bool(enabled)

    @staticmethod
    def _shutdown_async(srv: ThreadingHTTPServer, th: threading.Thread | None) -> None:
        def _run() -> None:
            try:
                srv.shutdown()
                srv.server_close()
            except Exception:
                pass
            if th is not None and th.is_alive():
                th.join(timeout=1.0)
        threading.Thread(target=_run, daemon=True, name="n3k0-http-stop").start()

    def start(self, port: int) -> bool:
        target_port = int(port)
        if self._srv is not None and target_port > 0 and self.port == target_port:
            return True
        outer = self
        allowed_origins: set[str] = set()

        class Handler(BaseHTTPRequestHandler):
            def setup(self):
                self.request.settimeout(5.0)
                super().setup()

            def log_message(self, _fmt, *_args):
                return

            def _send(self, code: int, body: bytes, ctype: str) -> None:
                self.send_response(code)
                self.send_header("Content-Type", ctype)
                self.send_header("Content-Length", str(len(body)))
                self.send_header("Cache-Control", "no-store")
                self.end_headers()
                self.wfile.write(body)

            def do_GET(self):
                path = self.path.split("?", 1)[0]
                if path == "/overlay":
                    self._send(200, _OBS_OVERLAY_HTML.encode("utf-8"), "text/html; charset=utf-8")
                elif path == "/status":
                    data = json.dumps(outer._status_provider()).encode("utf-8")
                    self._send(200, data, "application/json")
                else:
                    self._send(404, b'{"error":"not_found"}', "application/json")

            def do_POST(self):
                path = self.path.split("?", 1)[0]
                if path != "/cmd":
                    self._send(404, b'{"ok":false}', "application/json")
                    return
                # Block cross-site browser CSRF requests (plain scripts / curl / Stream Deck omit Origin)
                origin = (self.headers.get("Origin") or "").strip().rstrip("/")
                sec_site = (self.headers.get("Sec-Fetch-Site") or "").strip().lower()
                if (origin and origin not in allowed_origins) or sec_site == "cross-site":
                    self._send(403, b'{"ok":false,"error":"forbidden_origin"}', "application/json")
                    return
                try:
                    ln = int(self.headers.get("Content-Length") or 0)
                except ValueError:
                    self._send(400, b'{"ok":false}', "application/json")
                    return
                if ln < 0:
                    self._send(400, b'{"ok":false}', "application/json")
                    return
                if ln > 4096:
                    self._send(413, b'{"ok":false,"error":"payload_too_large"}', "application/json")
                    return
                raw = self.rfile.read(ln).decode("utf-8", errors="replace").strip()
                cmd = raw
                if raw.startswith("{"):
                    try:
                        parsed = json.loads(raw)
                        val = parsed.get("cmd") if isinstance(parsed, dict) else None
                        cmd = val.strip() if isinstance(val, str) else ""
                    except Exception:
                        cmd = ""
                if not cmd:
                    self._send(400, b'{"ok":false}', "application/json")
                    return
                try:
                    if outer._use_sync_cmd:
                        done_ev = threading.Event()
                        box: dict = {"ok": True, "msg": ""}
                        outer.commandWithResult.emit(cmd, done_ev, box)
                        if done_ev.wait(timeout=0.5):
                            ok = bool(box.get("ok", True))
                            payload = {"ok": ok}
                            if box.get("msg"):
                                payload["msg" if ok else "error"] = str(box["msg"])
                            self._send(200 if ok else 400, json.dumps(payload).encode("utf-8"), "application/json")
                            return
                    else:
                        outer.commandReceived.emit(cmd)
                except RuntimeError:
                    self._send(503, b'{"ok":false}', "application/json")
                    return
                self._send(200, b'{"ok":true}', "application/json")

        # Bind the new port FIRST so a busy port leaves any existing server untouched
        try:
            new_srv = _LocalHTTPServer(("127.0.0.1", target_port), Handler)
            new_srv.daemon_threads = True
        except OSError:
            return False
        bound_port = int(new_srv.server_address[1])
        allowed_origins.update({f"http://127.0.0.1:{bound_port}", f"http://localhost:{bound_port}"})
        old_srv, old_th = self._srv, self._th
        self._srv = new_srv
        self.port = bound_port
        self._th = threading.Thread(
            target=new_srv.serve_forever, kwargs={"poll_interval": 0.1}, daemon=True, name="n3k0-http"
        )
        self._th.start()
        if old_srv is not None:
            self._shutdown_async(old_srv, old_th)
        return True

    def stop(self) -> None:
        srv, self._srv = self._srv, None
        th, self._th = self._th, None
        self.port = 0
        if srv is not None:
            try:
                srv.shutdown()
                srv.server_close()
            except Exception:
                pass
        if th is not None and th.is_alive():
            th.join(timeout=1.0)


# --------------------------------------------------------------------------- VRChat UDP OSC Listener
def _parse_osc_message(data: bytes) -> tuple[str, list]:
    """Parse a single OSC 1.0 message (strings, ints, floats, bools)."""
    end = data.find(b"\x00")
    if end <= 0 or not data.startswith(b"/"):
        return "", []
    addr = data[:end].decode("utf-8", errors="replace")
    pos = (end + 4) & ~3
    if pos >= len(data) or data[pos:pos + 1] != b",":
        return addr, []
    tend = data.find(b"\x00", pos)
    if tend < 0:
        return addr, []
    tags = data[pos + 1:tend].decode("ascii", errors="ignore")
    pos = (tend + 4) & ~3
    args: list = []
    for t in tags:
        if t == "i":
            if pos + 4 > len(data):
                break
            args.append(struct.unpack(">i", data[pos:pos + 4])[0])
            pos += 4
        elif t == "f":
            if pos + 4 > len(data):
                break
            fv = struct.unpack(">f", data[pos:pos + 4])[0]
            if not math.isfinite(fv):
                break
            args.append(fv)
            pos += 4
        elif t == "s":
            se = data.find(b"\x00", pos)
            if se < 0:
                break
            args.append(data[pos:se].decode("utf-8", errors="replace"))
            pos = (se + 4) & ~3
        elif t == "T":
            args.append(True)
        elif t == "F":
            args.append(False)
        else:
            break  # unknown tag size — stop instead of misaligning remaining fields
    return addr, args


def _parse_osc_packets(data: bytes, _depth: int = 0) -> list[tuple[str, list]]:
    """Parse an OSC 1.0 message OR recursive `#bundle` packet into `(address, args)` pairs."""
    if _depth > 8 or not data:
        return []
    if data.startswith(b"#bundle\x00"):
        if len(data) < 16:
            return []
        pos = 16  # 8-byte "#bundle\0" + 8-byte timetag
        out: list[tuple[str, list]] = []
        while pos + 4 <= len(data):
            sz = struct.unpack(">I", data[pos:pos + 4])[0]
            pos += 4
            if sz == 0 or pos + sz > len(data):
                break
            out.extend(_parse_osc_packets(data[pos:pos + sz], _depth + 1))
            pos += sz
        return out
    addr, args = _parse_osc_message(data)
    return [(addr, args)] if addr else []


def _parse_osc_packet(data: bytes) -> tuple[str, list]:
    """Minimal zero-dependency OSC 1.0 message parser (handles single messages and bundles)."""
    pkts = _parse_osc_packets(data)
    return pkts[0] if pkts else ("", [])


class VRChatOSCListener(QObject):
    """Listens on 127.0.0.1:<port> for VRChat `/avatar/change` and `/n3k0/*` OSC commands."""

    oscEvent = Signal(str, list)  # (address, args)

    def __init__(self, parent: QObject | None = None) -> None:
        super().__init__(parent)
        self._sock: socket.socket | None = None
        self._stop_ev = threading.Event()
        self._th: threading.Thread | None = None
        self.port = 0

    def start(self, port: int = 9001) -> bool:
        target_port = int(port)
        if self._sock is not None and target_port > 0 and self.port == target_port:
            return True
        sock: socket.socket | None = None
        try:
            sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            if os.name != "nt":
                sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
            sock.bind(("127.0.0.1", target_port))
            sock.settimeout(0.25)
        except OSError:
            if sock is not None:
                try:
                    sock.close()
                except OSError:
                    pass
            return False
        # Only stop the previous listener after the new port bound cleanly
        self.stop()
        self._sock = sock
        self._stop_ev = threading.Event()
        self.port = int(sock.getsockname()[1])
        self._th = threading.Thread(target=self._loop, args=(sock, self._stop_ev), daemon=True, name="n3k0-osc")
        self._th.start()
        return True

    def _loop(self, sock: socket.socket, stop_ev: threading.Event) -> None:
        while not stop_ev.is_set():
            try:
                pkt, _addr = sock.recvfrom(4096)
            except socket.timeout:
                continue
            except OSError:
                break
            for addr, args in _parse_osc_packets(pkt):
                try:
                    self.oscEvent.emit(addr, args)
                except RuntimeError:
                    return

    def stop(self) -> None:
        self._stop_ev.set()
        sock, self._sock = self._sock, None
        th, self._th = self._th, None
        self.port = 0
        if sock is not None:
            try:
                sock.close()
            except OSError:
                pass
        if th is not None and th.is_alive():
            th.join(timeout=1.0)
