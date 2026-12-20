"""Calibrate the engine's timbre (formant geometric-mean) estimator on male vs female speakers."""
import json
import sys
from pathlib import Path

import numpy as np

sys.path.insert(0, str(Path(__file__).resolve().parent))
from evaluate import build_testset  # noqa: E402
import subprocess, tempfile, os  # noqa: E402

ENGINE = Path(__file__).resolve().parent.parent / ("voicechanger_engine.exe" if sys.platform == "win32" else "voicechanger_engine")
labels = json.loads(Path(sys.argv[1]).read_text())["input"] if len(sys.argv) > 1 else {}
rows = []
for name, x in build_testset():
    with tempfile.TemporaryDirectory() as td:
        fi = os.path.join(td, "i.f32")
        x.tofile(fi)
        r = subprocess.run([str(ENGINE), "--offline", fi, os.path.join(td, "o.f32")], capture_output=True, text=True)
        if r.returncode != 0:
            raise SystemExit(f"Engine failed on {name} (rc={r.returncode}):\n{r.stderr.strip()}")
    done = dict(kv.split("=") for l in r.stderr.splitlines() if l.startswith("DONE") for kv in l.split()[1:])
    pf = labels.get(name, [None])[0]
    rows.append((name, float(done["timbre"]), float(done["f0_est"]), pf))
    print(f"{name:20s} timbre={done['timbre']:>5s} f0={done['f0_est']:>6s} P(f)={pf}")
male = [t for n, t, f, p in rows if n.startswith("libri") and p is not None and p < 0.5]
fem = [t for n, t, f, p in rows if n.startswith("libri") and p is not None and p >= 0.5]
if male:
    print(f"male   median timbre {np.median(male):.0f} (n={len(male)})  IQR {np.percentile(male,25):.0f}-{np.percentile(male,75):.0f}")
else:
    print("male   median timbre n/a (n=0)")
if fem:
    print(f"female median timbre {np.median(fem):.0f} (n={len(fem)})  IQR {np.percentile(fem,25):.0f}-{np.percentile(fem,75):.0f}")
else:
    print("female median timbre n/a (n=0)")
if male and fem and np.median(male) > 0:
    print(f"ratio {np.median(fem)/np.median(male):.3f}")
