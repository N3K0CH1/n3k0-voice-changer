"""Live GUI smoke test: real engine + virtual mic; cycles presets, modes and toggles, then quits."""
import atexit
import json as _json
import os
import shutil
import subprocess
import sys
import tempfile
import time as _time

_TMP_CFG = tempfile.mkdtemp(prefix="n3k0cfg-")
atexit.register(shutil.rmtree, _TMP_CFG, True)
os.environ["XDG_CONFIG_HOME"] = _TMP_CFG
os.environ["XDG_DATA_HOME"] = _TMP_CFG
os.environ["N3K0_IPC_NAME"] = f"n3k0-smoke-{os.getpid()}"
_TEST_PREFIX = f"N3K0_Smoke_{os.getpid()}"
os.environ["N3K0_VIRTUAL_PREFIX"] = _TEST_PREFIX
if sys.platform == "win32":
    os.environ["APPDATA"] = _TMP_CFG

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from n3k0vc import audio, config as C  # noqa: E402
from n3k0vc import theme  # noqa: E402

# Snapshot any pre-existing user-launched instances BEFORE spawning our own dummy mic or MainWindow
_pre_pids: set[str] = set()
if shutil.which("pgrep"):
    _pre = subprocess.run(["pgrep", "-f", f"voicechanger_engine|{_TEST_PREFIX}|N3K0_VoiceChanger"], capture_output=True, text=True)
    _pre_pids = {ln.strip() for ln in _pre.stdout.splitlines() if ln.strip()}

# On Linux, create an isolated dummy input loopback so smoke tests NEVER capture the user's live mic
# or collide with a live N3K0_VoiceChanger_Sink / VRChat / Discord session!
_DUMMY_IN_PROC = None
_DUMMY_IN_SRC = ""


def _cleanup_dummy_in():
    global _DUMMY_IN_PROC
    proc, _DUMMY_IN_PROC = _DUMMY_IN_PROC, None
    if proc and proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=2)
        except subprocess.TimeoutExpired:
            proc.kill()
            try:
                proc.wait(timeout=1)
            except subprocess.TimeoutExpired:
                pass


atexit.register(_cleanup_dummy_in)

if not C.IS_WIN:
    if not shutil.which("pw-loopback"):
        print("FAIL pw-loopback is required for isolated Linux smoke test", file=sys.stderr)
        sys.exit(1)
    _dummy_base = f"{_TEST_PREFIX}_DummyIn"
    _DUMMY_IN_SRC = f"{_dummy_base}_Src"
    _DUMMY_IN_PROC = subprocess.Popen(
        [
            "pw-loopback", "-n", _dummy_base,
            "--capture-props",
            f'media.class=Audio/Sink node.name={_dummy_base}_Sink node.description="N3K0 Smoke Dummy In" '
            "audio.position=[FL FR] priority.session=0 priority.driver=0",
            "--playback-props",
            f'media.class=Audio/Source node.name={_DUMMY_IN_SRC} node.description="N3K0 Smoke Dummy Mic" '
            "audio.position=[FL FR] priority.session=0 priority.driver=0",
        ],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, preexec_fn=audio.set_pdeathsig,
    )
    _ready = False
    _dl = _time.monotonic() + 3.0
    while _time.monotonic() < _dl and _DUMMY_IN_PROC.poll() is None:
        try:
            _out = subprocess.check_output(["pactl", "list", "short", "sources"], text=True, stderr=subprocess.DEVNULL)
            if any(len(c) > 1 and c[1] == _DUMMY_IN_SRC for c in (ln.split("\t") for ln in _out.splitlines())):
                _ready = True
                break
        except Exception:
            break
        _time.sleep(0.05)
    if not _ready:
        _cleanup_dummy_in()
        print(f"FAIL isolated dummy mic '{_DUMMY_IN_SRC}' failed to register in PipeWire; aborting to protect live audio", file=sys.stderr)
        sys.exit(1)

# Pre-seed first_run_done (and isolated dummy mic on Linux) so smoke tests stay 100% hermetic
_cfg_sub = os.path.join(_TMP_CFG, "n3k0-voice-changer")
os.makedirs(_cfg_sub, exist_ok=True)
with open(os.path.join(_cfg_sub, "config.json"), "w", encoding="utf-8") as _fp:
    _seed = {"first_run_done": True}
    if _DUMMY_IN_SRC:
        _seed["input_device"] = _DUMMY_IN_SRC
    _fp.write(_json.dumps(_seed) + "\n")

from PySide6.QtCore import QTimer  # noqa: E402
from PySide6.QtWidgets import QApplication  # noqa: E402

app = QApplication(sys.argv)
theme.FONT_FAMILY = theme.pick_font_family()
app.setStyleSheet(theme.stylesheet((C.ASSETS / "chevron.svg").as_posix()))
from n3k0vc.main_window import MainWindow  # noqa: E402

win = MainWindow()
win.show()
log, meters = [], []
win.engine.meter.connect(lambda _p, m: meters.append(m))
failures = []


def check(cond, msg):
    log.append(("OK   " if cond else "FAIL ") + msg)
    if not cond:
        failures.append(msg)


steps = []


def after(ms):
    def deco(fn):
        steps.append((ms, fn))
        return fn
    return deco


@after(300)
def _():
    if not C.IS_WIN:
        sel = win._sel(win.in_combo, win.sources)
        check(sel == _DUMMY_IN_SRC, f"isolated dummy mic selected (got={sel!r}, want={_DUMMY_IN_SRC!r})")
        if sel != _DUMMY_IN_SRC:
            win.quit_app()
            return
    win.start()


@after(3200)
def _():
    check(win.state == "live", f"engine live (state={win.state}, detail={win.status_detail.text()})")
    if not C.IS_WIN:
        check(win.vmic.proc is None or win.vmic.proc.poll() is None,
              f"virtual mic process alive (rc={win.vmic.proc.poll() if win.vmic.proc else 'none'})")
        check(audio.source_exists(C.VIRTUAL_MIC), "virtual mic source registered in PipeWire")
    check(len(meters) > 20, f"telemetry flowing ({len(meters)} meter lines)")
    last = meters[-1] if meters else {}
    check(last.get("bk") == 1.0, f"speech mode runs the PSOLA backend (bk={last.get('bk')})")
    check(all(k in last for k in ("f0", "formant", "timbre", "gthr", "lvl", "ct", "h1", "vbins", "sw", "h12", "conf", "rep", "np",
                                   "f1", "f2", "dn", "dnm", "dng", "gr", "rvc", "rvc_ms", "rvc_ep", "rvc_sr", "xrun")),
          "telemetry has adaptation, character, formant, denoiser, GR, RVC, and xrun keys")
    check(all(k in win.rows for k in C.CHARACTER_KEYS), "character tab sliders exist")
    win.apply_preset("Strong")
    win.rows["breath"].set_value(0.55, emit=True)
    check(win.preset_cards["Strong"].modified, "preset shows 'edited' after character slider change")
    win.apply_preset("Strong")
    check(not win.preset_cards["Strong"].modified, "preset 'edited' clears on re-apply")
    win.mode.set_value(C.PITCH_FIXED, animate=False, emit=True)
    win.bypass_btn.setChecked(True)


@after(700)
def _():
    win.bypass_btn.setChecked(False)
    win.mode.set_value(C.PITCH_OFF, animate=False, emit=True)
    win.rows["formant"].set_value(1.2, emit=True)
    check(win.preset_cards["Strong"].modified, "preset shows 'edited' after manual change")
    win.adapt.toggle.setChecked(False)
    win.autogate.toggle.setChecked(False)
    check(win.rows["gate"].isEnabled(), "manual gate slider enabled when auto gate is off")
    win.relearn()


@after(800)
def _():
    last = meters[-1] if meters else {}
    check(abs(last.get("formant", 0) - 1.2) < 0.02, f"manual timbre applied in engine ({last.get('formant')})")
    check(last.get("bk") == 0.0, f"singing mode switched to the Cepstral backend (bk={last.get('bk')})")
    check("ms" in win.lat_lbl.text(), f"latency label follows backend: {win.lat_lbl.text()}")
    win.adapt.toggle.setChecked(True)
    win.autogate.toggle.setChecked(True)
    win.mode.set_value(C.PITCH_AUTO, animate=False, emit=True)
    win.apply_preset("Medium")
    win.lowlat.toggle.setChecked(True)  # live restart


@after(3000)
def _():
    check(win.state == "live", "live again after low-latency restart")
    check("ms" in win.lat_lbl.text(), f"latency label: {win.lat_lbl.text()}")
    last = meters[-1] if meters else {}
    check(last.get("bk") == 1.0, f"back on PSOLA in auto mode (bk={last.get('bk')})")
    # verify live Feminine -> Masculine -> Feminine switch + instant snap + saved per-mode profile
    win.rows["formant"].set_value(1.07, emit=True)
    win.voice_mode_seg.set_value(C.MODE_MASC, animate=False, emit=True)
    check(theme.ACTIVE_MODE == 1, "masculine theme activated")
    check(abs(win.rows["formant"].value() - 0.81) < 0.01, f"masculine preset loaded ({win.rows['formant'].value()})")


@after(700)
def _():
    last = meters[-1] if meters else {}
    check(abs(last.get("formant", 0) - 0.81) < 0.02,
          f"engine snapped to masculine formant immediately ({last.get('formant')})")
    win.voice_mode_seg.set_value(C.MODE_FEM, animate=False, emit=True)
    check(theme.ACTIVE_MODE == 0, "feminine theme restored")
    check(abs(win.rows["formant"].value() - 1.07) < 0.01,
          f"custom feminine profile preserved ({win.rows['formant'].value()})")
    win.stop()
    check(win.state in ("stopping", "stopped"), f"stop initiated (state={win.state})")


@after(800)
def _():
    check(win.state == "stopped", f"stopped cleanly (state={win.state})")


@after(300)
def _():
    win.quit_app()


def _run_step(idx: int) -> None:
    if idx >= len(steps):
        return
    delay_ms, fn = steps[idx]

    def _go() -> None:
        fn()
        _run_step(idx + 1)

    QTimer.singleShot(delay_ms, _go)


_run_step(0)
app.exec()
win.shutdown()
_cleanup_dummy_in()
print("\n".join(log))
leftover = []
if shutil.which("pgrep"):
    left = subprocess.run(["pgrep", "-fa", f"voicechanger_engine|{_TEST_PREFIX}|N3K0_VoiceChanger"], capture_output=True, text=True)
    my_pid = str(os.getpid())
    parent_pid = str(os.getppid())
    leftover = [
        l for l in left.stdout.splitlines()
        if "pgrep" not in l
        and not l.startswith(my_pid + " ")
        and not l.startswith(parent_pid + " ")
        and (l.split(" ", 1)[0] not in _pre_pids)
        and "voicechanger_engine.c" not in l
    ]
print("leftover processes:", leftover or "none")
sys.exit(1 if failures or leftover else 0)
