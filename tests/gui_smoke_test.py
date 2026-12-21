"""Live GUI smoke test: real engine + virtual mic; cycles presets, modes and toggles, then quits."""
import atexit
import os
import shutil
import subprocess
import sys
import tempfile

_TMP_CFG = tempfile.mkdtemp(prefix="n3k0cfg-")
atexit.register(shutil.rmtree, _TMP_CFG, True)
os.environ["XDG_CONFIG_HOME"] = _TMP_CFG
os.environ["XDG_DATA_HOME"] = _TMP_CFG
os.environ["N3K0_IPC_NAME"] = f"n3k0-smoke-{os.getpid()}"
if sys.platform == "win32":
    os.environ["APPDATA"] = _TMP_CFG
# Pre-seed first_run_done so the modal first-run setup wizard never blocks automated smoke runs
_cfg_sub = os.path.join(_TMP_CFG, "n3k0-voice-changer")
os.makedirs(_cfg_sub, exist_ok=True)
with open(os.path.join(_cfg_sub, "config.json"), "w", encoding="utf-8") as _fp:
    _fp.write('{"first_run_done": true}\n')
ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, ROOT)

from PySide6.QtCore import QTimer  # noqa: E402
from PySide6.QtWidgets import QApplication  # noqa: E402

from n3k0vc import audio, config as C  # noqa: E402
from n3k0vc import theme  # noqa: E402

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


# Snapshot any pre-existing user-launched instances so we only fail on processes leaked by THIS test run
_pre_pids: set[str] = set()
if shutil.which("pgrep"):
    _pre = subprocess.run(["pgrep", "-f", "voicechanger_engine|N3K0_VoiceChanger"], capture_output=True, text=True)
    _pre_pids = {ln.strip() for ln in _pre.stdout.splitlines() if ln.strip()}


@after(300)
def _():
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
print("\n".join(log))
leftover = []
if shutil.which("pgrep"):
    left = subprocess.run(["pgrep", "-fa", "voicechanger_engine|N3K0_VoiceChanger"], capture_output=True, text=True)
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
