"""Acoustic profile of voice recordings (reference analysis with Praat) vs. the engine's own trackers."""
import json
import os
import subprocess
import sys
import tempfile

import numpy as np
import parselmouth
from parselmouth.praat import call

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
ENGINE = os.path.join(ROOT, "voicechanger_engine.exe" if sys.platform == "win32" else "voicechanger_engine")
SR = 48000


def load(path):
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-ac", "1", "-ar", str(SR), "-f", "f32le", "-"],
                         capture_output=True, check=True).stdout
    return np.frombuffer(raw, np.float32).copy()


def profile(x, label=""):
    snd = parselmouth.Sound(x.astype(np.float64), SR)
    pitch = snd.to_pitch_ac(time_step=0.01, pitch_floor=60, pitch_ceiling=500)
    f0 = pitch.selected_array["frequency"]
    t_p = pitch.xs()
    v = f0 > 0
    f0v = f0[v]
    if len(f0v) == 0:
        return None
    st = 12 * np.log2(f0v / np.median(f0v))
    fmt = snd.to_formant_burg(time_step=0.01, max_number_of_formants=5, maximum_formant=5000 if np.median(f0v) < 160 else 5500)
    F = {1: [], 2: [], 3: []}
    for t in t_p[v]:
        vals = [call(fmt, "Get value at time", k, t, "hertz", "Linear") for k in (1, 2, 3)]
        if all(np.isfinite(vals)):
            for k, val in zip((1, 2, 3), vals):
                F[k].append(val)
    if not F[1]:
        return None
    F1, F2, F3 = (np.median(F[k]) for k in (1, 2, 3))
    gm_frames = np.exp(np.mean(np.log(np.array([F[1], F[2], F[3]])), axis=0))
    # H1-H2 on voiced frames
    h12 = []
    win = int(0.04 * SR)
    for t, f in zip(t_p[v][::5], f0v[::5]):
        i = int(t * SR) - win // 2
        if i < 0 or i + win > len(x):
            continue
        seg = x[i:i + win] * np.hanning(win)
        spec = np.abs(np.fft.rfft(seg, 8192))
        fr = np.fft.rfftfreq(8192, 1 / SR)

        def peak(c):
            m = (fr > c * 0.85) & (fr < c * 1.15)
            return 20 * np.log10(spec[m].max() + 1e-12)
        h12.append(peak(f) - peak(2 * f))
    # level / noise
    blk = 512
    rms = 10 * np.log10(np.array([np.mean(x[i:i + blk] ** 2) for i in range(0, len(x) - blk, blk)]) + 1e-12)
    out = dict(
        label=label, dur=len(x) / SR, f0_median=float(np.median(f0v)), f0_p10=float(np.percentile(f0v, 10)),
        f0_p90=float(np.percentile(f0v, 90)), f0_sd_st=float(np.std(st)), voiced_frac=float(v.mean()),
        F1=float(F1), F2=float(F2), F3=float(F3), formant_gm_median=float(np.median(gm_frames)),
        formant_gm_logmean=float(np.exp(np.mean(np.log(gm_frames)))),
        h1_h2_db=float(np.median(h12)) if h12 else 0.0, peak_dbfs=float(20 * np.log10(np.max(np.abs(x)) + 1e-9)),
        speech_rms_db=float(np.percentile(rms, 90)), noise_db=float(np.percentile(rms, 10)),
    )
    return out


def engine_estimates(x, sets=None):
    with tempfile.TemporaryDirectory() as td:
        fi, fo = os.path.join(td, "i.f32"), os.path.join(td, "o.f32")
        x.astype(np.float32).tofile(fi)
        cmd = [ENGINE, "--offline", fi, fo]
        for k, val in (sets or {}).items():
            cmd += ["--set", f"{k}={val}"]
        r = subprocess.run(cmd, capture_output=True, text=True, check=True)
    return dict(kv.split("=") for line in r.stderr.splitlines() if line.startswith("DONE") for kv in line.split()[1:])


if __name__ == "__main__":
    if sys.argv[1:]:
        paths = sys.argv[1:]
    else:
        rec_dir = os.path.join(ROOT, "calibration", "recordings")
        if not os.path.isdir(rec_dir):
            print(f"No recordings found: {rec_dir} does not exist. Pass audio paths as CLI arguments.", file=sys.stderr)
            sys.exit(1)
        paths = sorted(os.path.join(rec_dir, f) for f in os.listdir(rec_dir) if f.endswith(".mp3"))
        if not paths:
            print(f"No .mp3 files found in {rec_dir}. Pass audio paths as CLI arguments.", file=sys.stderr)
            sys.exit(1)
    results = []
    for p in paths:
        x = load(p)
        prof = profile(x, os.path.basename(p))
        if prof is None:
            print(f"Skipping {os.path.basename(p)}: no voiced frames with valid formants", file=sys.stderr)
            continue
        prof["engine"] = engine_estimates(x)
        results.append(prof)
        print(json.dumps(prof, indent=1))
