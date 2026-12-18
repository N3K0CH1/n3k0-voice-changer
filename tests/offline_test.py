"""Offline verification of voicechanger_engine (alignment, pitch, formants, gate, dropouts)."""
import os
import subprocess
import sys
import tempfile
import time

import numpy as np
from scipy.signal import lfilter

ENGINE = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "voicechanger_engine")
SR = 48000
rng = np.random.default_rng(1)


def resonate(x, formants):
    for fc, bw in formants:
        r = np.exp(-np.pi * bw / SR)
        th = 2 * np.pi * fc / SR
        x = lfilter([1 - r], [1, -2 * r * np.cos(th), r * r], x)
    return x


def glottal(f0_curve):
    phase = np.cumsum(f0_curve / SR)
    saw = (phase % 1.0)
    pulse = np.diff(np.concatenate([[0], (saw < np.roll(saw, 1)).astype(float)]))
    src = np.zeros_like(f0_curve)
    src[np.where(np.diff(np.floor(phase), prepend=0) > 0)] = 1.0
    return lfilter([1], [1, -0.97], src)  # spectral tilt


MALE_VOWELS = [((730, 90), (1090, 110), (2440, 160)),   # a
               ((270, 60), (2290, 120), (3010, 170)),   # i
               ((300, 60), (870, 90), (2240, 160)),     # u
               ((530, 70), (1840, 110), (2480, 160))]   # e


def male_speech(dur=8.0, f0=112.0):
    n = int(SR * dur)
    out = np.zeros(n)
    t = int(0.30 * SR)
    onsets = []
    k = 0
    while t < n - int(0.6 * SR):
        seg = int(rng.uniform(0.25, 0.45) * SR)
        tt = np.arange(seg) / SR
        contour = f0 * (1 + 0.12 * np.sin(2 * np.pi * rng.uniform(1.5, 3.0) * tt + rng.uniform(0, 6)))
        v = resonate(glottal(contour), MALE_VOWELS[k % 4])
        env = np.minimum(1, np.minimum(tt / 0.02, (tt[-1] - tt) / 0.04))
        v = v / (np.max(np.abs(v)) + 1e-9) * 0.35 * env
        out[t:t + seg] += v
        onsets.append(t)
        t += seg
        if k % 3 == 2:  # sibilant "s"
            s = int(0.12 * SR)
            noise = rng.standard_normal(s)
            noise = resonate(noise, [(6500, 1500)])
            noise = noise / np.max(np.abs(noise)) * 0.12 * np.hanning(s)
            out[t:t + s] += noise
            t += s
        t += int(rng.uniform(0.15, 0.4) * SR)  # pause
        k += 1
    out += 10 ** (-66 / 20) * rng.standard_normal(n)  # room noise floor
    return out.astype(np.float32), onsets


def run(x, sets, low_latency=0, f0_init=0):
    with tempfile.TemporaryDirectory() as td:
        fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
        x.astype(np.float32).tofile(fi)
        cmd = [ENGINE, "--offline", fi, fo, "--low-latency", str(low_latency), "--f0-init", str(f0_init)]
        for k, v in sets.items():
            cmd += ["--set", f"{k}={v}"]
        t0 = time.perf_counter()
        r = subprocess.run(cmd, capture_output=True, text=True, check=True)
        el = time.perf_counter() - t0
        y = np.fromfile(fo, dtype=np.float32)
    info = dict(kv.split("=") for line in r.stderr.split("\n") for kv in line.split()[1:] if "=" in kv)
    return y, info, el, r.stdout


def yin_f0(seg):
    seg = seg.astype(np.float64)
    W = 1200
    maxlag = SR // 60
    d = np.array([np.sum((seg[:W] - seg[t:t + W]) ** 2) for t in range(1, maxlag)])
    cm = d * np.arange(1, maxlag) / np.cumsum(d)
    lo = SR // 550
    idx = np.where(cm[lo:] < 0.15)[0]
    if len(idx) == 0:
        return 0.0
    t = lo + idx[0]
    while t + 1 < len(cm) and cm[t + 1] < cm[t]:
        t += 1
    return SR / (t + 1)


def median_f0(y, onsets, lat):
    vals = []
    for o in onsets[3:]:
        s = o + lat + int(0.08 * SR)
        if s + 4000 < len(y):
            f = yin_f0(y[s:s + 4000])
            if f > 0:
                vals.append(f)
    return float(np.median(vals)) if vals else 0.0


FLAT = dict(formant=1.0, pitch_mode=0, body=0, eq_pres=0, eq_sib=0, eq_air=0, comp=0, gate=-90, wet=1,
            auto_formant=0, auto_gate=0, auto_level=0)
PRESETS = {
    "light": dict(formant=1.08, pitch_mode=2, target_hz=155, max_st=6, crossover=5000, body=-2, eq_pres=1, eq_sib=0, eq_air=1, comp=0.4),
    "medium": dict(formant=1.13, pitch_mode=2, target_hz=180, max_st=8, crossover=5000, body=-3, eq_pres=1.5, eq_sib=-0.5, eq_air=1.5, comp=0.5),
    "strong": dict(formant=1.17, pitch_mode=2, target_hz=205, max_st=10, crossover=5200, body=-4, eq_pres=2, eq_sib=-1, eq_air=2, comp=0.55),
}

def main():
    ok = True
    x, onsets = male_speech()
    print(f"input: {len(x)/SR:.1f}s, input median F0 {median_f0(x, onsets, 0):.1f} Hz")

    # 1) Transparency / alignment: formant 1.0, pitch off, flat EQ, no gate/comp
    for ll in (0, 1):
        noise = (0.1 * rng.standard_normal(SR * 4)).astype(np.float32)
        y, info, el, _ = run(noise, FLAT, low_latency=ll)
        lat = int(info["latency_samples"])
        a, b = noise[SR:3 * SR], y[SR + lat:3 * SR + lat]
        c = np.corrcoef(a, b)[0, 1]
        A = np.abs(np.fft.rfft(a * np.hanning(len(a)))) ** 2
        B = np.abs(np.fft.rfft(b * np.hanning(len(b)))) ** 2
        f = np.fft.rfftfreq(len(a), 1 / SR)
        bands = [(100, 1000), (1000, 4000), (4000, 6000), (6000, 12000)]
        resp = [10 * np.log10(B[(f >= lo) & (f < hi)].sum() / A[(f >= lo) & (f < hi)].sum()) for lo, hi in bands]
        print(f"[transparency ll={ll}] latency={info['latency_ms']}ms corr={c:.3f} band gains dB={np.round(resp, 2)} underflows={info['underflows_a']}/{info['underflows_b']}")
        ok &= int(info["underflows_a"]) == 0 and max(abs(r) for r in resp) < 1.5

    # 2) Presets on synthetic male speech (auto pitch learns the speaker)
    for name, sets in PRESETS.items():
        y, info, el, meters = run(x, sets)
        lat = int(float(info["latency_ms"]) * SR / 1000) if "latency_samples" not in info else int(info["latency_samples"])
        f0_out = median_f0(y, onsets, lat)
        rt = el / (len(x) / SR)
        print(f"[{name}] f0_est={info['f0_est']}Hz shift={info['shift_st']}st  output median F0={f0_out:.1f}Hz "
              f"(target {sets['target_hz']}) underflows={info['underflows_a']}/{info['underflows_b']} CPU={100*rt:.1f}% peak={20*np.log10(np.max(np.abs(y))+1e-9):.1f}dBFS")
        ok &= int(info["underflows_a"]) == 0 and int(info["underflows_b"]) == 0
        ok &= np.max(np.abs(y)) <= 10 ** (-0.5 / 20) + 1e-4

    # 3) Fixed +5 st with formant 1.13 -> F0 x1.335
    sets = dict(PRESETS["medium"], pitch_mode=1, pitch_st=5)
    y, info, el, _ = run(x, sets)
    print(f"[fixed +5st] output median F0={median_f0(y, onsets, int(info['latency_samples'])):.1f}Hz expected ~{112*2**(5/12):.0f}")

    # 4) Gate look-ahead: word onsets must not be clipped
    sets = dict(FLAT, gate=-50)
    y, info, el, _ = run(x, sets)
    lat = int(info["latency_samples"])
    ratios = []
    for o in onsets[1:]:
        a = x[o:o + int(0.015 * SR)]
        b = y[o + lat:o + lat + int(0.015 * SR)]
        ratios.append(np.sqrt(np.mean(b ** 2)) / (np.sqrt(np.mean(a ** 2)) + 1e-12))
    silence = y[lat + int(0.05 * SR): lat + int(0.25 * SR)]
    print(f"[gate] first-15ms onset level ratio median={np.median(ratios):.2f} min={np.min(ratios):.2f}; "
          f"silence level={20*np.log10(np.sqrt(np.mean(silence**2))+1e-12):.1f} dBFS (input floor -66)")
    ok &= np.median(ratios) > 0.7

    print("ALL OK" if ok else "SOME CHECKS FAILED")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
