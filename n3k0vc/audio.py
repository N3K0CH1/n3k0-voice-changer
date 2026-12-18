"""PipeWire helpers: device lists, the virtual microphone and the DSP engine process."""
from __future__ import annotations

import ctypes
import json
import os
import signal
import subprocess
import sys
import threading
import time

from PySide6.QtCore import QObject, Signal

from .config import (CONFIG_DIR, ECHO_CONF_PATH, ECHO_MIC, ECHO_MIC_DESC, ENGINE_BIN, VIRTUAL_MIC, VIRTUAL_MIC_DESC,
                     VIRTUAL_SINK, VIRTUAL_SINK_DESC)


def set_pdeathsig() -> None:
    """Child processes die together with the GUI (no orphaned virtual devices)."""
    try:
        libc = ctypes.CDLL("libc.so.6", use_errno=True)
        libc.prctl(1, signal.SIGTERM)  # PR_SET_PDEATHSIG
    except Exception:
        pass


def pactl(*args: str) -> str:
    env = dict(os.environ, LC_ALL="C")
    return subprocess.check_output(["pactl", *args], env=env, text=True, timeout=5)


def list_devices(kind: str) -> list[tuple[str, str]]:
    """(name, description) of real sources ('sources') or sinks ('sinks')."""
    items: list[tuple[str, str]] = []
    try:
        for d in json.loads(pactl("-f", "json", "list", kind)):
            items.append((d.get("name", ""), d.get("description") or d.get("name", "")))
    except Exception:
        try:
            cur = None
            for raw in pactl("list", kind).splitlines():
                line = raw.strip()
                if line.startswith("Name:"):
                    cur = line.split(":", 1)[1].strip()
                    items.append((cur, cur))
                elif line.startswith("Description:") and cur:
                    items[-1] = (cur, line.split(":", 1)[1].strip())
        except Exception:
            return []
    return [(n, d) for n, d in items
            if n and not n.endswith(".monitor") and n not in (VIRTUAL_MIC, VIRTUAL_SINK, ECHO_MIC)]


def default_device(kind: str) -> str:
    try:
        return pactl("get-default-source" if kind == "sources" else "get-default-sink").strip()
    except Exception:
        return ""


def set_default_source(name: str) -> None:
    pactl("set-default-source", name)


def sink_exists(name: str) -> bool:
    try:
        return any(len(cols) > 1 and cols[1] == name
                   for cols in (l.split("\t") for l in pactl("list", "short", "sinks").splitlines()))
    except Exception:
        return False


def source_exists(name: str) -> bool:
    try:
        return any(len(cols) > 1 and cols[1] == name
                   for cols in (l.split("\t") for l in pactl("list", "short", "sources").splitlines()))
    except Exception:
        return False


class EchoCancel:
    """Owns a PipeWire WebRTC echo-cancel client in monitor mode (cancels PC playback from the mic)."""

    def __init__(self) -> None:
        self.proc: subprocess.Popen | None = None
        self.mic: str = ""

    def ensure(self, mic_name: str) -> bool:
        if self.proc and self.proc.poll() is None and self.mic == mic_name and source_exists(ECHO_MIC):
            return True
        self.close()
        CONFIG_DIR.mkdir(parents=True, exist_ok=True)
        cfg = f"""context.properties = {{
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
            aec.args = {{
                webrtc.gain_control      = false
                webrtc.noise_suppression = false
                webrtc.high_pass_filter  = false
            }}
            capture.props = {{
                node.name     = "{ECHO_MIC}_Cap"
                target.object = {json.dumps(mic_name)}
                node.passive  = true
            }}
            source.props = {{
                node.name        = "{ECHO_MIC}"
                node.description = "{ECHO_MIC_DESC}"
                node.virtual     = true
            }}
            sink.props = {{
                node.name           = "{ECHO_MIC}_Mon"
                node.passive        = true
                stream.capture.sink = true
            }}
        }}
    }}
]
"""
        try:
            ECHO_CONF_PATH.write_text(cfg)
            self.proc = subprocess.Popen(
                ["pipewire", "-c", str(ECHO_CONF_PATH)],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, preexec_fn=set_pdeathsig)
        except OSError:
            self.proc = None
            return False
        self.mic = mic_name
        for _ in range(60):
            if source_exists(ECHO_MIC):
                return True
            if self.proc.poll() is not None:
                self.close()
                return False
            time.sleep(0.05)
        ok = source_exists(ECHO_MIC)
        if not ok:
            self.close()
        return ok

    def close(self) -> None:
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        self.proc = None
        self.mic = ""


class VirtualMic:
    """Owns a pw-loopback pair: an internal sink the engine plays into, and a virtual source apps record."""

    def __init__(self) -> None:
        self.proc: subprocess.Popen | None = None

    def ensure(self) -> bool:
        if self.proc and self.proc.poll() is None:
            if sink_exists(VIRTUAL_SINK):
                return True
            self.close()
        if sink_exists(VIRTUAL_SINK):
            return True
        try:
            self.proc = subprocess.Popen(
                ["pw-loopback", "-n", "N3K0_VoiceChanger",
                 "--capture-props",
                 f'media.class=Audio/Sink node.name={VIRTUAL_SINK} node.description="{VIRTUAL_SINK_DESC}" '
                 "audio.position=[FL FR]",
                 "--playback-props",
                 f'media.class=Audio/Source node.name={VIRTUAL_MIC} node.description="{VIRTUAL_MIC_DESC}" '
                 "audio.position=[FL FR]"],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, preexec_fn=set_pdeathsig)
        except FileNotFoundError:
            return False
        for _ in range(60):
            if sink_exists(VIRTUAL_SINK):
                return True
            if self.proc.poll() is not None:
                return False
            time.sleep(0.05)
        ok = sink_exists(VIRTUAL_SINK)
        if not ok:
            self.close()
        return ok

    def close(self) -> None:
        if self.proc and self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                self.proc.kill()
        self.proc = None


class Engine(QObject):
    """Runs voicechanger_engine; telemetry arrives on the GUI thread through queued signals."""

    ready = Signal(object, dict)
    meter = Signal(object, dict)
    warning = Signal(object, str)
    error = Signal(object, str)
    exited = Signal(object, int)

    def __init__(self) -> None:
        super().__init__()
        self.proc: subprocess.Popen | None = None
        self.lock = threading.Lock()

    @property
    def alive(self) -> bool:
        return self.proc is not None and self.proc.poll() is None

    def start(self, args: list[str]) -> None:
        self.proc = subprocess.Popen(
            [str(ENGINE_BIN), *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, bufsize=1, preexec_fn=set_pdeathsig)
        proc = self.proc
        t_err = threading.Thread(target=self._read_err, args=(proc,), daemon=True)
        t_err.start()
        threading.Thread(target=self._read_out, args=(proc, t_err), daemon=True).start()

    def _read_out(self, proc: subprocess.Popen, t_err: threading.Thread) -> None:
        assert proc.stdout is not None
        for line in proc.stdout:
            if line.startswith("METER "):
                vals = {}
                for kv in line.split()[1:]:
                    k, _, v = kv.partition("=")
                    try:
                        vals[k] = float(v)
                    except ValueError:
                        pass
                self.meter.emit(proc, vals)
        rc = proc.wait()
        t_err.join(timeout=1.0)  # deliver error text before the exit notification
        self.exited.emit(proc, rc)

    def _read_err(self, proc: subprocess.Popen) -> None:
        assert proc.stderr is not None
        for line in proc.stderr:
            line = line.strip()
            if not line:
                continue
            if line.startswith("READY"):
                self.ready.emit(proc, dict(kv.split("=", 1) for kv in line.split()[1:] if "=" in kv))
            elif line.startswith("WARN"):
                self.warning.emit(proc, line[5:])
            else:
                print(f"[engine] {line}", file=sys.stderr)
                self.error.emit(proc, line[6:] if line.startswith("ERROR") else line)

    def send(self, key: str, value: float) -> None:
        with self.lock:
            if self.proc and self.proc.poll() is None and self.proc.stdin:
                try:
                    self.proc.stdin.write(f"set {key} {value:.6f}\n")
                    self.proc.stdin.flush()
                except (BrokenPipeError, OSError, ValueError):
                    pass

    def stop(self) -> None:
        with self.lock:
            proc, self.proc = self.proc, None
        if not proc:
            return
        try:
            if proc.poll() is None and proc.stdin:
                proc.stdin.write("quit\n")
                proc.stdin.flush()
                proc.stdin.close()
            proc.wait(timeout=2)
        except Exception:
            try:
                proc.terminate()
                proc.wait(timeout=1)
            except Exception:
                proc.kill()
