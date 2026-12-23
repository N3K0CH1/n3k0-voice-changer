"""Isolated live PipeWire GUI + IPC smoke test for the native Rust+Slint binary."""
from __future__ import annotations

import atexit
import json
import os
import shutil
import signal
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def _find_bin(name: str) -> Path:
    for cand in (ROOT / "target" / "release" / name, ROOT / "target" / "debug" / name, ROOT / name):
        if cand.is_file():
            return cand
    raise SystemExit(f"FAIL binary '{name}' not found — run `./build.sh` or `cargo build --release` first")


def main() -> None:
    if sys.platform == "win32":
        print("SKIP isolated PipeWire live smoke test is Linux-only")
        return

    for tool in ("pw-loopback", "pactl"):
        if not shutil.which(tool):
            raise SystemExit(f"FAIL missing required PipeWire tool: {tool}")

    app_bin = _find_bin("n3k0-voice-changer")
    ctl_bin = _find_bin("n3k0vc-ctl")

    tmp = Path(tempfile.mkdtemp(prefix="n3k0-live-smoke-"))
    atexit.register(shutil.rmtree, tmp, True)

    pid = os.getpid()
    prefix = f"N3K0_Smoke_{pid}"
    ipc_name = f"n3k0-smoke-{pid}"
    dummy_base = f"{prefix}_DummyIn"
    dummy_src = f"{dummy_base}_Src"
    vmic_name = f"{prefix}_Mic"

    env = dict(os.environ)
    env["XDG_CONFIG_HOME"] = str(tmp / "cfg")
    env["XDG_DATA_HOME"] = str(tmp / "data")
    env["N3K0_IPC_NAME"] = ipc_name
    env["N3K0_VIRTUAL_PREFIX"] = prefix

    # Pre-seed config so live smoke test never opens the first-run wizard or touches the user's real mic
    cfg_dir = tmp / "cfg" / "n3k0-voice-changer"
    cfg_dir.mkdir(parents=True, exist_ok=True)
    (cfg_dir / "config.json").write_text(json.dumps({
        "first_run_done": True,
        "input_device": dummy_src,
        "tray": False,
        "global_hotkeys": False,
    }) + "\n", encoding="utf-8")

    # Isolated dummy loopback source so live smoke test never touches user's physical microphone
    dummy = subprocess.Popen(
        [
            "pw-loopback", "-n", dummy_base,
            "--capture-props",
            f'media.class=Audio/Sink node.name={dummy_base}_Sink node.description="N3K0 Smoke Dummy In" '
            "audio.position=[FL FR] priority.session=0 priority.driver=0",
            "--playback-props",
            f'media.class=Audio/Source node.name={dummy_src} node.description="N3K0 Smoke Dummy Mic" '
            "audio.position=[FL FR] priority.session=0 priority.driver=0",
        ],
        stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
    )

    def _cleanup() -> None:
        if dummy.poll() is None:
            dummy.terminate()
            try:
                dummy.wait(timeout=2)
            except subprocess.TimeoutExpired:
                dummy.kill()

    atexit.register(_cleanup)

    # Wait for dummy source
    dl = time.monotonic() + 3.0
    ready = False
    while time.monotonic() < dl and dummy.poll() is None:
        out = subprocess.check_output(["pactl", "list", "short", "sources"], text=True, stderr=subprocess.DEVNULL)
        if any(len(c) > 1 and c[1] == dummy_src for c in (ln.split("\t") for ln in out.splitlines())):
            ready = True
            break
        time.sleep(0.05)
    if not ready:
        raise SystemExit(f"FAIL isolated dummy mic '{dummy_src}' failed to register in PipeWire")

    app = subprocess.Popen([str(app_bin)], cwd=str(ROOT), env=env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
    failures: list[str] = []

    def check(cond: bool, msg: str) -> None:
        print(("OK   " if cond else "FAIL ") + msg)
        if not cond:
            failures.append(msg)

    def ctl(*args: str) -> dict:
        r = subprocess.run([str(ctl_bin), *args], env=env, capture_output=True, text=True, timeout=5)
        check(r.returncode == 0, f"n3k0vc-ctl {' '.join(args)} (rc={r.returncode})")
        try:
            return json.loads(r.stdout.strip()) if r.stdout.strip() else {}
        except json.JSONDecodeError:
            return {}

    try:
        # Wait for IPC readiness
        st: dict = {}
        dl = time.monotonic() + 6.0
        while time.monotonic() < dl and app.poll() is None:
            r = subprocess.run([str(ctl_bin), "status"], env=env, capture_output=True, text=True, timeout=2)
            if r.returncode == 0 and r.stdout.strip():
                st = json.loads(r.stdout.strip())
                break
            time.sleep(0.1)
        check(bool(st) and st.get("version") is not None, f"IPC reachable (status={st})")

        # Start live engine
        ctl("start")
        live = False
        dl = time.monotonic() + 5.0
        while time.monotonic() < dl and app.poll() is None:
            r = subprocess.run([str(ctl_bin), "status"], env=env, capture_output=True, text=True, timeout=2)
            if r.returncode == 0 and r.stdout.strip():
                st = json.loads(r.stdout.strip())
                if st.get("live"):
                    live = True
                    break
            time.sleep(0.15)
        check(live, f"engine went live (status={st})")

        sources = subprocess.check_output(["pactl", "list", "short", "sources"], text=True, stderr=subprocess.DEVNULL)
        check(vmic_name in sources, f"isolated virtual mic '{vmic_name}' registered in PipeWire")

        # Exercise live preset, bypass, mute, mode switch, and stop
        ctl("preset", "Strong")
        ctl("bypass", "on")
        ctl("mute", "on")
        ctl("mode", "masc")
        st2 = ctl("status")
        check(st2.get("mode") == "Masculine", f"switched live to masculine mode ({st2.get('mode')})")
        check(st2.get("bypass") is True and st2.get("muted") is True, f"bypass & mute active ({st2})")

        ctl("mode", "fem")
        ctl("bypass", "off")
        ctl("mute", "off")
        ctl("stop")
        time.sleep(0.4)
        st3 = ctl("status")
        check(st3.get("live") is False, f"engine stopped cleanly ({st3})")
    finally:
        if app.poll() is None:
            app.send_signal(signal.SIGTERM)
            try:
                rc = app.wait(timeout=5)
            except subprocess.TimeoutExpired:
                app.kill()
                rc = app.wait(timeout=2)
        else:
            rc = app.returncode
        check(rc == 0, f"clean SIGTERM shutdown (exit code={rc})")

    time.sleep(0.3)
    sources_after = subprocess.check_output(["pactl", "list", "short", "sources"], text=True, stderr=subprocess.DEVNULL)
    check(vmic_name not in sources_after, f"no leaked virtual mic '{vmic_name}' after exit")
    _cleanup()

    if failures:
        raise SystemExit(f"SMOKE TEST FAILED ({len(failures)} failure(s)): " + "; ".join(failures))
    print("LIVE SMOKE OK")


if __name__ == "__main__":
    main()
