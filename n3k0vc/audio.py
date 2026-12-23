"""Audio helpers: device lists, the virtual microphone and the DSP engine process."""
from __future__ import annotations

import ctypes
import json
import math
import os
import queue
import shutil
import signal
import subprocess
import sys
import threading
import time

from PySide6.QtCore import QObject, Qt, Signal

from .config import (ALL_VIRTUAL_NAMES, ALL_VIRTUAL_SINKS, ALL_VIRTUAL_SOURCES, CONFIG_DIR, ECHO_CONF_PATH, ECHO_MIC,
                     ECHO_MIC_DESC, ENGINE_BIN, IS_WIN, PW_CAP_NODE, PW_MON_NODE, PW_OUT_NODE, VBCABLE_HINT,
                     VIRTUAL_MIC, VIRTUAL_MIC_DESC, VIRTUAL_SINK, VIRTUAL_SINK_DESC, WIN_VIRTUAL_SINKS, _VP)

CREATE_NO_WINDOW = 0x08000000 if IS_WIN else 0
IS_FLATPAK = (not IS_WIN) and (bool(os.environ.get("FLATPAK_ID")) or os.path.exists("/.flatpak-info"))
_WIN_JOB = None


def _ensure_win_job():
    """Create a Win32 Job Object that kills child processes if the GUI crashes or exits."""
    global _WIN_JOB
    if _WIN_JOB is not None or not IS_WIN:
        return _WIN_JOB
    try:
        k32 = ctypes.windll.kernel32
        k32.CreateJobObjectW.argtypes = [ctypes.c_void_p, ctypes.c_wchar_p]
        k32.CreateJobObjectW.restype = ctypes.c_void_p
        k32.SetInformationJobObject.argtypes = [ctypes.c_void_p, ctypes.c_int, ctypes.c_void_p, ctypes.c_uint32]
        k32.SetInformationJobObject.restype = ctypes.c_int
        job = k32.CreateJobObjectW(None, None)
        if not job:
            return None

        class IO_COUNTERS(ctypes.Structure):
            _fields_ = [(n, ctypes.c_uint64) for n in
                        ("ReadOperationCount", "WriteOperationCount", "OtherOperationCount",
                         "ReadTransferCount", "WriteTransferCount", "OtherTransferCount")]

        class BASIC_LIMIT(ctypes.Structure):
            _fields_ = [
                ("PerProcessUserTimeLimit", ctypes.c_int64),
                ("PerJobUserTimeLimit", ctypes.c_int64),
                ("LimitFlags", ctypes.c_uint32),
                ("MinimumWorkingSetSize", ctypes.c_size_t),
                ("MaximumWorkingSetSize", ctypes.c_size_t),
                ("ActiveProcessLimit", ctypes.c_uint32),
                ("Affinity", ctypes.c_size_t),
                ("PriorityClass", ctypes.c_uint32),
                ("SchedulingClass", ctypes.c_uint32),
            ]

        class EXTENDED_LIMIT(ctypes.Structure):
            _fields_ = [
                ("BasicLimitInformation", BASIC_LIMIT),
                ("IoInfo", IO_COUNTERS),
                ("ProcessMemoryLimit", ctypes.c_size_t),
                ("JobMemoryLimit", ctypes.c_size_t),
                ("PeakProcessMemoryUsed", ctypes.c_size_t),
                ("PeakJobMemoryUsed", ctypes.c_size_t),
            ]

        info = EXTENDED_LIMIT()
        info.BasicLimitInformation.LimitFlags = 0x2000  # JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE
        k32.SetInformationJobObject(job, 9, ctypes.byref(info), ctypes.sizeof(info))
        _WIN_JOB = job
        return job
    except Exception:
        return None


def _attach_win_job(proc: subprocess.Popen) -> None:
    if not IS_WIN:
        return
    job = _ensure_win_job()
    if not job:
        return
    try:
        k32 = ctypes.windll.kernel32
        k32.AssignProcessToJobObject.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
        k32.AssignProcessToJobObject.restype = ctypes.c_int
        k32.AssignProcessToJobObject(job, ctypes.c_void_p(int(proc._handle)))
    except Exception:
        pass


_LIBC_PRCTL = None
if not IS_WIN:
    try:
        _LIBC_PRCTL = ctypes.CDLL("libc.so.6", use_errno=True).prctl
    except Exception:
        _LIBC_PRCTL = None


def set_pdeathsig() -> None:
    """Child processes die together with the GUI (no orphaned virtual devices)."""
    if _LIBC_PRCTL is not None:
        try:
            _LIBC_PRCTL(1, signal.SIGTERM)  # PR_SET_PDEATHSIG
        except Exception:
            pass


_SPAWN_LOCK = threading.Lock()
_SPAWN_QUEUE: queue.Queue | None = None


def _spawner_loop(q: queue.Queue) -> None:
    """Persistent process-lifetime thread so Linux PR_SET_PDEATHSIG binds to a thread that never exits early."""
    while True:
        cmd, kwargs, box, done = q.get()
        try:
            box["proc"] = subprocess.Popen(cmd, **kwargs)
        except BaseException as exc:
            box["exc"] = exc
        finally:
            done.set()


def spawn_daemon_child(cmd: list[str], **kwargs) -> subprocess.Popen:
    """Spawn a long-lived Linux helper (pw-loopback / pipewire AEC) with PR_SET_PDEATHSIG on a persistent thread.

    On Linux, PR_SET_PDEATHSIG fires when the *spawning OS thread* exits — calling Popen(..., preexec_fn=set_pdeathsig)
    from a short-lived QThread/AsyncWorker would immediately SIGTERM the child when the worker returns!
    """
    if IS_WIN:
        return subprocess.Popen(cmd, **kwargs)
    global _SPAWN_QUEUE
    with _SPAWN_LOCK:
        if _SPAWN_QUEUE is None:
            _SPAWN_QUEUE = queue.Queue()
            t = threading.Thread(target=_spawner_loop, args=(_SPAWN_QUEUE,), daemon=True, name="n3k0-spawner")
            t.start()
        q = _SPAWN_QUEUE
    kwargs = dict(kwargs, preexec_fn=set_pdeathsig)
    box: dict = {}
    done = threading.Event()
    q.put((cmd, kwargs, box, done))
    done.wait()
    if "exc" in box:
        raise box["exc"]
    return box["proc"]


def _popen_kwargs(is_engine: bool = False) -> dict:
    if IS_WIN:
        return {"creationflags": CREATE_NO_WINDOW}
    # voicechanger_engine calls prctl(PR_SET_PDEATHSIG, SIGTERM) itself in main()
    return {} if is_engine else {"preexec_fn": set_pdeathsig}


def pactl(*args: str) -> str:
    env = dict(os.environ, LC_ALL="C")
    return subprocess.check_output(
        ["pactl", *args], env=env, text=True, encoding="utf-8", errors="replace",
        stderr=subprocess.DEVNULL, timeout=5,
    )


def _pw_relink_capture(capture_node: str, bad_sources: set[str], real_mic: str) -> bool:
    """Relink a PipeWire capture node away from virtual loopback sources onto real_mic via pw-link.

    PipeWire-Pulse rejects `pactl move-source-output` with EINVAL on streams pinned with
    `node.dont-reconnect=true` (native PipeWire streams and module-echo-cancel capture).
    """
    if IS_WIN or not capture_node or not real_mic or not shutil.which("pw-link"):
        return False
    try:
        out_ports = [
            ln.strip() for ln in subprocess.check_output(
                ["pw-link", "-o"], text=True, encoding="utf-8", errors="replace",
                stderr=subprocess.DEVNULL, timeout=4,
            ).splitlines()
            if ln.strip().startswith(f"{real_mic}:")
        ]
        in_ports = [
            ln.strip() for ln in subprocess.check_output(
                ["pw-link", "-i"], text=True, encoding="utf-8", errors="replace",
                stderr=subprocess.DEVNULL, timeout=4,
            ).splitlines()
            if ln.strip().startswith(f"{capture_node}:")
        ]
        links_txt = subprocess.check_output(
            ["pw-link", "-l"], text=True, encoding="utf-8", errors="replace",
            stderr=subprocess.DEVNULL, timeout=4,
        )
    except Exception:
        return False

    cur_port = ""
    unlinked = 0
    for raw in links_txt.splitlines():
        if not raw.startswith(" "):
            cur_port = raw.strip()
        elif cur_port.startswith(f"{capture_node}:") and "|<-" in raw:
            src_port = raw.split("|<-", 1)[1].strip()
            src_node = src_port.rsplit(":", 1)[0]
            if src_node in bad_sources:
                try:
                    r = subprocess.run(
                        ["pw-link", "-d", src_port, cur_port],
                        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=4, check=False,
                    )
                    if r.returncode == 0:
                        unlinked += 1
                except Exception:
                    pass

    if not out_ports or not in_ports:
        return unlinked > 0
    linked = 0
    pairs = (
        [(outp, in_ports[0]) for outp in out_ports]
        if (len(in_ports) == 1 and len(out_ports) > 1)
        else [(out_ports[min(i, len(out_ports) - 1)], inp) for i, inp in enumerate(in_ports)]
    )
    for outp, inp in pairs:
        try:
            r = subprocess.run(
                ["pw-link", outp, inp],
                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=4, check=False,
            )
            if r.returncode == 0:
                linked += 1
        except Exception:
            pass
    return (unlinked > 0) or (linked > 0)


_WIN_DEV_LOCK = threading.Lock()
_WIN_DEV_CACHE: tuple[float, dict[str, list[tuple[str, str]]]] = (0.0, {"sources": [], "sinks": []})


def _win_raw_devices(force: bool = False) -> dict[str, list[tuple[str, str]]]:
    global _WIN_DEV_CACHE
    now = time.monotonic()
    with _WIN_DEV_LOCK:
        cached_ts, cached_val = _WIN_DEV_CACHE
    if not force and now - cached_ts < 1.5 and (cached_val["sources"] or cached_val["sinks"]):
        return cached_val
    if not ENGINE_BIN.exists():
        return {"sources": [], "sinks": []}
    try:
        out = subprocess.check_output(
            [str(ENGINE_BIN), "--list-devices"], text=True, encoding="utf-8", errors="replace", timeout=6,
            stderr=subprocess.DEVNULL, creationflags=CREATE_NO_WINDOW)
        data = json.loads(out)
        res = {
            "sources": [(a, b) for a, b in data.get("sources", []) if a],
            "sinks": [(a, b) for a, b in data.get("sinks", []) if a],
        }
        with _WIN_DEV_LOCK:
            _WIN_DEV_CACHE = (time.monotonic(), res)
        return res
    except Exception:
        return {"sources": [], "sinks": []}


def find_vbcable_sink(force: bool = False) -> str:
    """Return the exact Windows virtual playback sink name (VB-Cable or Virtual-Audio-Driver), or ''."""
    if not IS_WIN:
        return VIRTUAL_SINK
    sinks = _win_raw_devices(force=force)["sinks"]
    for play_hint, _cap_hint, _label in WIN_VIRTUAL_SINKS:
        for name, _desc in sinks:
            if play_hint in name.lower():
                return name
    hint = VBCABLE_HINT.lower()
    for name, _desc in sinks:
        if hint in name.lower():
            return name
    return ""


def virtual_mic_display_name(force: bool = False) -> str:
    """User-facing virtual microphone name shown in the hero card."""
    if not IS_WIN:
        return VIRTUAL_MIC_DESC
    sinks = _win_raw_devices(force=force)["sinks"]
    for play_hint, _cap_hint, label in WIN_VIRTUAL_SINKS:
        if any(play_hint in n.lower() for n, _d in sinks):
            return label
    return VIRTUAL_MIC_DESC


def is_own_virtual_mic(name: str) -> bool:
    """Return True if `name` is one of our own virtual loopback endpoints (capturing it causes feedback)."""
    if not name:
        return False
    if name in ALL_VIRTUAL_NAMES:
        return True
    if IS_WIN:
        low = name.lower()
        return any(cap_hint in low for _play_hint, cap_hint, _label in WIN_VIRTUAL_SINKS)
    return False


def list_devices(kind: str, force: bool = False) -> list[tuple[str, str]]:
    """(name, description) of real sources ('sources') or sinks ('sinks')."""
    if IS_WIN:
        raw = _win_raw_devices(force=force).get(kind, [])
        skips = tuple(cap if kind == "sources" else play for play, cap, _lbl in WIN_VIRTUAL_SINKS)
        return [(n, d) for n, d in raw if not any(s in n.lower() for s in skips)]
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
            if n and not n.endswith(".monitor") and n not in ALL_VIRTUAL_NAMES]


def default_device(kind: str) -> str:
    if IS_WIN:
        return ""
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


def _pactl_list_json(kind: str) -> list[dict]:
    try:
        data = json.loads(pactl("-f", "json", "list", kind))
        return data if isinstance(data, list) else []
    except Exception:
        return []


def _parse_pid(val) -> int | None:
    try:
        return int(val) if val is not None and str(val).strip() else None
    except (TypeError, ValueError):
        return None


def _pid_alive(pid: int | None) -> bool:
    if pid is None or pid <= 0 or IS_WIN or IS_FLATPAK:
        return True
    try:
        os.kill(pid, 0)
        return True
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    except OSError:
        return True


def list_sink_writers(
    sink_name: str = VIRTUAL_SINK,
    *,
    sinks: list[dict] | None = None,
    sink_inputs: list[dict] | None = None,
) -> list[dict]:
    """Return active playback streams currently writing into `sink_name` (Linux PipeWire/Pulse)."""
    if IS_WIN or not sink_name:
        return []
    if sinks is None:
        sinks = _pactl_list_json("sinks")
    target_idxs = {s.get("index") for s in sinks if s.get("name") == sink_name}
    if not target_idxs:
        return []
    if sink_inputs is None:
        sink_inputs = _pactl_list_json("sink-inputs")
    n3k0_out_nodes = {PW_OUT_NODE, PW_MON_NODE, "n3k0_processed_voice", "n3k0_voice_monitor"}
    writers: list[dict] = []
    for si in sink_inputs:
        if si.get("sink") not in target_idxs:
            continue
        props = si.get("properties") or {}
        app = (props.get("application.name") or "").strip()
        node = (props.get("node.name") or "").strip()
        pid = _parse_pid(props.get("application.process.id"))
        if pid is not None and not _pid_alive(pid):
            continue
        is_n3k0 = (app == "N3K0 Voice Changer") or (node in n3k0_out_nodes)
        writers.append({
            "index": si.get("index"),
            "app": app or node or "Unknown app",
            "node": node,
            "pid": pid,
            "is_n3k0": is_n3k0,
        })
    return writers


def evacuate_stray_sink_writers(sink_name: str = VIRTUAL_SINK, fallback_sink: str = "") -> list[str]:
    """Move non-N3K0 playback streams accidentally routed to `sink_name` back to a real output sink."""
    if IS_WIN or not sink_name:
        return []
    writers = [w for w in list_sink_writers(sink_name) if not w["is_n3k0"] and w["index"] is not None]
    if not writers:
        return []
    bad_sinks = ALL_VIRTUAL_SINKS | {sink_name}
    target = fallback_sink
    if not target or target in bad_sinks or not sink_exists(target):
        cur = default_device("sinks")
        if cur and cur not in bad_sinks:
            target = cur
        else:
            reals = list_devices("sinks", force=True)
            target = reals[0][0] if reals else ""
    if not target or target in bad_sinks:
        return []
    moved: list[str] = []
    for w in writers:
        try:
            pactl("move-sink-input", str(w["index"]), target)
            moved.append(w["app"])
        except Exception:
            pass
    return moved


def inspect_virtual_graph(my_engine_pid: int | None = None) -> dict:
    """Inspect N3K0's live PipeWire graph in one pass to detect connected apps and double-voice/feedback risks."""
    empty = {
        "connected_apps": [],
        "n3k0_writers": [],
        "duplicate_n3k0": False,
        "stray_writers": [],
        "self_capture": False,
        "aec_bad_mon": False,
    }
    if IS_WIN:
        return empty
    sources = _pactl_list_json("sources")
    sinks = _pactl_list_json("sinks")
    source_outputs = _pactl_list_json("source-outputs")
    sink_inputs = _pactl_list_json("sink-inputs")

    vm_idxs = {s.get("index") for s in sources if s.get("name") == VIRTUAL_MIC}
    vmon_idxs = {s.get("index") for s in sources if s.get("name") == f"{VIRTUAL_SINK}.monitor"}
    bad_cap_idxs = {
        s.get("index") for s in sources
        if s.get("name") in (ALL_VIRTUAL_SOURCES - {ECHO_MIC, "N3K0_VoiceChanger_AEC"})
    } | vm_idxs | vmon_idxs
    cap_nodes = {PW_CAP_NODE, "n3k0_mic_capture", f"{ECHO_MIC}_Cap"}
    skip_nodes = cap_nodes | {f"{ECHO_MIC}_Mon"}

    apps: list[str] = []
    seen: set[str] = set()
    self_capture = False
    aec_bad_mon = False
    for so in source_outputs:
        src = so.get("source")
        props = so.get("properties") or {}
        app = (props.get("application.name") or "").strip()
        node = (props.get("node.name") or "").strip()
        if src in bad_cap_idxs:
            if app == "N3K0 Voice Changer" or node in cap_nodes:
                self_capture = True
            elif node == f"{ECHO_MIC}_Mon" and src in vmon_idxs:
                aec_bad_mon = True
        if src in vm_idxs:
            name = app or node
            if not name or name == "N3K0 Voice Changer" or node in skip_nodes:
                continue
            low = name.lower()
            if low not in seen:
                seen.add(low)
                apps.append(name[:28])

    writers = list_sink_writers(VIRTUAL_SINK, sinks=sinks, sink_inputs=sink_inputs)
    n3k0_writers = [w for w in writers if w["is_n3k0"]]
    stray_writers = [w for w in writers if not w["is_n3k0"]]
    duplicate_n3k0 = len(n3k0_writers) > 1 or (
        not IS_FLATPAK
        and my_engine_pid is not None
        and any(w["pid"] is not None and w["pid"] != my_engine_pid for w in n3k0_writers)
    )
    return {
        "connected_apps": apps,
        "n3k0_writers": n3k0_writers,
        "duplicate_n3k0": duplicate_n3k0,
        "stray_writers": stray_writers,
        "self_capture": self_capture,
        "aec_bad_mon": aec_bad_mon,
    }


def list_connected_apps() -> list[str]:
    """Return names of external apps currently capturing from N3K0's virtual microphone (Linux PipeWire/Pulse)."""
    if IS_WIN:
        return []
    sources = _pactl_list_json("sources")
    vm_idxs = {s.get("index") for s in sources if s.get("name") == VIRTUAL_MIC}
    if not vm_idxs:
        return []
    apps: list[str] = []
    seen: set[str] = set()
    for so in _pactl_list_json("source-outputs"):
        if so.get("source") not in vm_idxs:
            continue
        props = so.get("properties") or {}
        name = (props.get("application.name") or props.get("node.name") or "").strip()
        if not name or name == "N3K0 Voice Changer":
            continue
        low = name.lower()
        if low not in seen:
            seen.add(low)
            apps.append(name[:28])
    return apps


def ensure_no_feedback(real_mic: str, echo_active: bool = False) -> int:
    """Move any of our own capture streams off virtual loopback sources onto real_mic (or ECHO_MIC when AEC is active)."""
    if IS_WIN or not real_mic or real_mic in ALL_VIRTUAL_NAMES:
        return 0
    sources = _pactl_list_json("sources")
    bad_source_names = (ALL_VIRTUAL_SOURCES - {ECHO_MIC, "N3K0_VoiceChanger_AEC"})
    bad_idxs = {
        s.get("index")
        for s in sources
        if s.get("name") in bad_source_names
    }
    bad_pw_nodes = bad_source_names | ALL_VIRTUAL_SINKS
    cap_nodes = {PW_CAP_NODE, "n3k0_mic_capture", f"{ECHO_MIC}_Cap"}
    use_aec = bool(echo_active) and source_exists(ECHO_MIC)
    moved = 0
    for so in _pactl_list_json("source-outputs"):
        src = so.get("source")
        if src not in bad_idxs:
            continue
        props = so.get("properties") or {}
        app = props.get("application.name") or ""
        node = props.get("node.name") or ""
        if app == "N3K0 Voice Changer" or node in cap_nodes:
            # AEC's own capture must always target real_mic; the engine's capture targets ECHO_MIC when AEC is active
            target_src = ECHO_MIC if (use_aec and node != f"{ECHO_MIC}_Cap") else real_mic
            idx = so.get("index")
            dont_rec = str(props.get("node.dont-reconnect") or "").lower() == "true"
            done = False
            if idx is not None and not dont_rec:
                try:
                    pactl("move-source-output", str(idx), target_src)
                    done = True
                except Exception:
                    done = False
            if not done and node:
                done = _pw_relink_capture(node, set(bad_pw_nodes), target_src)
            if done:
                moved += 1
    return moved


def detach_virtual_clients(fallback_source: str = "") -> int:
    """Smoothly move external apps (e.g. VRChat/Proton, Discord, OBS) off our virtual devices before teardown.

    Destroying N3K0_VoiceChanger_Mic while Wine/Proton/Vivox holds it open can crash VRChat;
    relinking active streams to a real microphone first keeps those apps running seamlessly.
    """
    if IS_WIN:
        return 0
    moved = 0
    sources = _pactl_list_json("sources")
    vm_idxs = {s.get("index") for s in sources if s.get("name") == VIRTUAL_MIC}
    if vm_idxs:
        target = fallback_source
        if not target or target in ALL_VIRTUAL_NAMES or not source_exists(target):
            cur = default_device("sources")
            if cur and cur not in ALL_VIRTUAL_NAMES:
                target = cur
            else:
                reals = list_devices("sources", force=True)
                target = reals[0][0] if reals else ""
        if target:
            for so in _pactl_list_json("source-outputs"):
                if so.get("source") in vm_idxs and so.get("index") is not None:
                    try:
                        pactl("move-source-output", str(so["index"]), target)
                        moved += 1
                    except Exception:
                        pass
    # Also evacuate any accidental playback stream targeting our internal sink
    sinks = _pactl_list_json("sinks")
    vs_idxs = {s.get("index") for s in sinks if s.get("name") == VIRTUAL_SINK}
    if vs_idxs:
        def_sink = default_device("sinks")
        if not def_sink or def_sink in ALL_VIRTUAL_SINKS:
            real_sinks = list_devices("sinks", force=True)
            def_sink = real_sinks[0][0] if real_sinks else ""
        if def_sink and def_sink not in ALL_VIRTUAL_SINKS:
            for si in _pactl_list_json("sink-inputs"):
                if si.get("sink") in vs_idxs and si.get("index") is not None:
                    props = si.get("properties") or {}
                    if (props.get("application.name") or "") == "N3K0 Voice Changer":
                        continue
                    try:
                        pactl("move-sink-input", str(si["index"]), def_sink)
                        moved += 1
                    except Exception:
                        pass
    return moved


class EchoCancel:
    """Owns a PipeWire WebRTC echo-cancel client on Linux; tracks in-engine AEC3 on Windows."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self.proc: subprocess.Popen | None = None
        self.mic: str = ""
        self.mon_sink: str = ""
        self._win_active: bool = False
        self._gen: int = 0

    @property
    def generation(self) -> int:
        with self._lock:
            return self._gen

    @property
    def active(self) -> bool:
        if IS_WIN:
            return self._win_active
        with self._lock:
            return self.proc is not None and self.proc.poll() is None

    def set_win_active(self, on: bool) -> None:
        with self._lock:
            self._win_active = bool(on)
            if on:
                self._gen += 1

    def ensure(self, mic_name: str, mon_sink: str = "") -> bool:
        if IS_WIN:
            with self._lock:
                self._gen += 1
            return True
        with self._lock:
            self._gen += 1
            target_mon = mon_sink if (mon_sink and mon_sink not in ALL_VIRTUAL_SINKS and sink_exists(mon_sink)) else ""
            if not target_mon:
                def_sink = default_device("sinks")
                if def_sink and def_sink not in ALL_VIRTUAL_SINKS:
                    target_mon = def_sink
                else:
                    reals = list_devices("sinks", force=True)
                    if reals:
                        target_mon = reals[0][0]
            if (self.proc and self.proc.poll() is None and self.mic == mic_name
                    and self.mon_sink == target_mon and source_exists(ECHO_MIC)):
                return True
            had_old = self.proc is not None
            self._close_locked()
            if had_old:
                # Wait briefly for PipeWire to unregister the old ECHO_MIC node so we don't observe a stale node below
                wait_end = time.monotonic() + 0.5
                while time.monotonic() < wait_end and source_exists(ECHO_MIC):
                    time.sleep(0.03)
            CONFIG_DIR.mkdir(parents=True, exist_ok=True)
            mon_target_line = (
                f"                target.object       = {json.dumps(target_mon)}\n"
                if target_mon else ""
            )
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
            audio.channels = 1
            audio.position = [ MONO ]
            aec.args = {{
                webrtc.gain_control      = false
                webrtc.noise_suppression = false
                webrtc.high_pass_filter  = false
            }}
            capture.props = {{
                node.name           = "{ECHO_MIC}_Cap"
                target.object       = {json.dumps(mic_name)}
                node.passive        = true
                node.dont-reconnect = true
                node.dont-fallback  = true
            }}
            source.props = {{
                node.name        = "{ECHO_MIC}"
                node.description = "{ECHO_MIC_DESC}"
                node.virtual     = true
                priority.session = 0
                priority.driver  = 0
            }}
            sink.props = {{
                node.name           = "{ECHO_MIC}_Mon"
{mon_target_line}                node.passive        = true
                node.dont-reconnect = true
                node.dont-fallback  = true
                stream.capture.sink = true
            }}
        }}
    }}
]
"""
            try:
                ECHO_CONF_PATH.write_text(cfg, encoding="utf-8")
                proc = spawn_daemon_child(
                    ["pipewire", "-c", str(ECHO_CONF_PATH)],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except OSError:
                self.proc = None
                return False
            self.proc = proc
            self.mic = mic_name
            self.mon_sink = target_mon
            deadline = time.monotonic() + 3.0
            while time.monotonic() < deadline:
                if source_exists(ECHO_MIC):
                    return True
                if proc.poll() is not None:
                    proc.wait()
                    self._close_locked()
                    return False
                time.sleep(0.05)
            ok = source_exists(ECHO_MIC)
            if not ok:
                self._close_locked()
            return ok

    def _close_locked(self) -> None:
        self._win_active = False
        proc, self.proc = self.proc, None
        self.mic = ""
        self.mon_sink = ""
        if proc and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()
                try:
                    proc.wait(timeout=1)
                except (subprocess.TimeoutExpired, OSError):
                    pass

    def close(self, expected_gen: int | None = None) -> None:
        with self._lock:
            if expected_gen is not None and self._gen != expected_gen:
                return
            self._close_locked()


class VirtualMic:
    """Linux: owns a pw-loopback virtual mic pair. Windows: checks for VB-Cable / Virtual-Audio-Driver."""

    def __init__(self) -> None:
        self._lock = threading.Lock()
        self.proc: subprocess.Popen | None = None

    @property
    def owned(self) -> bool:
        """True if this process owns the running Linux pw-loopback virtual mic."""
        if IS_WIN:
            return False
        with self._lock:
            return self.proc is not None and self.proc.poll() is None

    def ensure(self) -> bool:
        if IS_WIN:
            return bool(find_vbcable_sink())
        with self._lock:
            if self.proc and self.proc.poll() is None:
                if sink_exists(VIRTUAL_SINK) and source_exists(VIRTUAL_MIC):
                    return True
                self._close_locked()
            if sink_exists(VIRTUAL_SINK) and source_exists(VIRTUAL_MIC):
                print(f"audio: reusing existing sink '{VIRTUAL_SINK}' (not owned by this instance)", file=sys.stderr)
                return True
            loop_name = VIRTUAL_SINK[:-5] if VIRTUAL_SINK.endswith("_Sink") else "N3K0_VoiceChanger"
            src_extra = " priority.session=0 priority.driver=0" if _VP else ""
            try:
                proc = spawn_daemon_child(
                    ["pw-loopback", "-n", loop_name,
                     "--capture-props",
                     f'media.class=Audio/Sink node.name={VIRTUAL_SINK} node.description="{VIRTUAL_SINK_DESC}" '
                     "audio.position=[FL FR] priority.session=0 priority.driver=0",
                     "--playback-props",
                     f'media.class=Audio/Source node.name={VIRTUAL_MIC} node.description="{VIRTUAL_MIC_DESC}" '
                     f"audio.position=[FL FR]{src_extra}"],
                    stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            except OSError:
                return False
            self.proc = proc
            deadline = time.monotonic() + 3.0
            while time.monotonic() < deadline:
                if sink_exists(VIRTUAL_SINK) and source_exists(VIRTUAL_MIC):
                    return True
                if proc.poll() is not None:
                    proc.wait(timeout=1)
                    self.proc = None
                    return False
                time.sleep(0.05)
            ok = sink_exists(VIRTUAL_SINK) and source_exists(VIRTUAL_MIC)
            if not ok:
                self._close_locked()
            return ok

    def _close_locked(self) -> None:
        proc, self.proc = self.proc, None
        if proc and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=2)
            except subprocess.TimeoutExpired:
                proc.kill()
                try:
                    proc.wait(timeout=1)
                except (subprocess.TimeoutExpired, OSError):
                    pass

    def close(self) -> None:
        with self._lock:
            self._close_locked()


class Engine(QObject):
    """Runs voicechanger_engine; telemetry arrives on the GUI thread through queued signals."""

    ready = Signal(object, dict)
    meter = Signal(object, dict)
    spectrum = Signal(object, list, list)
    warning = Signal(object, str)
    error = Signal(object, str)
    exited = Signal(object, int)

    def __init__(self) -> None:
        super().__init__()
        self.proc: subprocess.Popen | None = None
        self.lock = threading.Lock()

    @property
    def alive(self) -> bool:
        with self.lock:
            return self.proc is not None and self.proc.poll() is None

    @property
    def pid(self) -> int | None:
        with self.lock:
            return self.proc.pid if (self.proc is not None and self.proc.poll() is None) else None

    def start(self, args: list[str]) -> None:
        proc = subprocess.Popen(
            [str(ENGINE_BIN), *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            text=True, encoding="utf-8", errors="replace", bufsize=1, **_popen_kwargs(is_engine=True))
        _attach_win_job(proc)
        with self.lock:
            self.proc = proc
        t_err = threading.Thread(target=self._read_err, args=(proc,), daemon=True)
        t_err.start()
        threading.Thread(target=self._read_out, args=(proc, t_err), daemon=True).start()

    def _safe_emit(self, sig, *args) -> None:
        try:
            sig.emit(*args)
        except RuntimeError:
            pass  # QObject already destroyed during shutdown

    def _read_out(self, proc: subprocess.Popen, t_err: threading.Thread) -> None:
        assert proc.stdout is not None
        try:
            for line in proc.stdout:
                if line.startswith("METER "):
                    vals = {}
                    for kv in line.split()[1:]:
                        k, _, v = kv.partition("=")
                        try:
                            fv = float(v)
                            if math.isfinite(fv):
                                vals[k] = fv
                        except ValueError:
                            pass
                    self._safe_emit(self.meter, proc, vals)
                elif line.startswith("SPEC "):
                    pre_l: list[float] = []
                    post_l: list[float] = []
                    try:
                        for tok in line.split()[1:]:
                            if tok.startswith("pre="):
                                pre_l = [float(x) for x in tok[4:].split(",") if x]
                            elif tok.startswith("post="):
                                post_l = [float(x) for x in tok[5:].split(",") if x]
                    except ValueError:
                        pre_l, post_l = [], []
                    if (len(pre_l) == 32 and len(post_l) == 32
                            and all(math.isfinite(x) for x in pre_l)
                            and all(math.isfinite(x) for x in post_l)):
                        self._safe_emit(self.spectrum, proc, pre_l, post_l)
        finally:
            try:
                proc.stdout.close()
            except OSError:
                pass
            rc = proc.wait()
            t_err.join(timeout=1.0)  # deliver error text before the exit notification
            self._safe_emit(self.exited, proc, rc)

    def _read_err(self, proc: subprocess.Popen) -> None:
        assert proc.stderr is not None
        try:
            for line in proc.stderr:
                line = line.strip()
                if not line:
                    continue
                if line == "READY" or line.startswith("READY "):
                    self._safe_emit(self.ready, proc, dict(kv.split("=", 1) for kv in line.split()[1:] if "=" in kv))
                elif line.startswith("WARN "):
                    self._safe_emit(self.warning, proc, line[5:])
                elif line.startswith("INFO "):
                    print(f"[engine] {line}", file=sys.stderr)
                elif line.startswith("ERROR "):
                    print(f"[engine] {line}", file=sys.stderr)
                    self._safe_emit(self.error, proc, line[6:])
                else:
                    print(f"[engine] {line}", file=sys.stderr)
        finally:
            try:
                proc.stderr.close()
            except OSError:
                pass

    def send(self, key: str, value: float) -> None:
        self.send_line(f"set {key} {value:.6f}")

    def send_batch(self, pairs: dict[str, float]) -> None:
        if not pairs:
            return
        body = ";".join(f"{k}={v:.6f}" for k, v in pairs.items() if math.isfinite(v))
        if body:
            self.send_line(f"batch {body}")

    def send_line(self, line: str) -> None:
        if "\n" in line or "\r" in line:
            return
        with self.lock:
            if self.proc and self.proc.poll() is None and self.proc.stdin:
                try:
                    self.proc.stdin.write(f"{line}\n")
                    self.proc.stdin.flush()
                except (BrokenPipeError, OSError, ValueError):
                    pass

    def detach(self) -> subprocess.Popen | None:
        """Atomically detach self.proc on the GUI thread so queued stale signals are ignored."""
        with self.lock:
            proc, self.proc = self.proc, None
            return proc

    @staticmethod
    def stop_proc(proc: subprocess.Popen | None) -> None:
        if not proc:
            return
        try:
            if proc.stdin:
                try:
                    if proc.poll() is None:
                        proc.stdin.write("quit\n")
                        proc.stdin.flush()
                finally:
                    try:
                        proc.stdin.close()
                    except OSError:
                        pass
            proc.wait(timeout=2)
        except Exception:
            try:
                proc.terminate()
                proc.wait(timeout=1)
            except Exception:
                try:
                    proc.kill()
                    proc.wait(timeout=1)
                except Exception:
                    pass

    def stop(self) -> None:
        self.stop_proc(self.detach())


class AsyncWorker(QObject):
    """Runs a single blocking callable (e.g. PipeWire/WASAPI start/stop/device probe) off the GUI thread.

    Uses a daemon Python thread instead of QThread so a stuck OS/network call that outlives
    shutdown()'s join timeout can never trigger Qt's fatal `~QThread()` SIGABRT during process exit.
    """

    done = Signal(object, object)  # (result, error_or_None)
    finished = Signal()
    _thread_done = Signal()

    def __init__(self, fn, parent: QObject | None = None) -> None:
        super().__init__(parent)
        self._fn = fn
        self._res = None
        self._err: Exception | None = None
        self._thread: threading.Thread | None = None
        self._thread_done.connect(self._deliver, Qt.ConnectionType.QueuedConnection)

    def start(self) -> None:
        if self._thread is not None:
            return
        self._thread = threading.Thread(target=self._run, daemon=True, name="n3k0-async")
        self._thread.start()

    def isRunning(self) -> bool:
        t = self._thread
        return t is not None and t.is_alive()

    def wait(self, msecs: int = 3000) -> bool:
        t = self._thread
        if t is None:
            return True
        if msecs < 0:
            t.join()
        else:
            t.join(msecs / 1000.0)
        return not t.is_alive()

    def _run(self) -> None:
        try:
            self._res = self._fn()
            self._err = None
        except Exception as exc:
            self._res = None
            self._err = exc
        finally:
            try:
                self._thread_done.emit()
            except RuntimeError:
                pass

    def _deliver(self) -> None:
        # `done` is always delivered synchronously on the GUI thread strictly before `finished` cleanup.
        self.done.emit(self._res, self._err)
        self.finished.emit()
