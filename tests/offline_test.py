"""Offline verification of voicechanger_engine (alignment, pitch, formants, gate, dropouts)."""
import os
import subprocess
import sys
import tempfile
import time

import numpy as np
from scipy.signal import lfilter

ENGINE = os.path.join(
    os.path.dirname(os.path.dirname(os.path.abspath(__file__))),
    "voicechanger_engine.exe" if sys.platform == "win32" else "voicechanger_engine",
)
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


def run(x, sets, low_latency=0, f0_init=0, extra=()):
    with tempfile.TemporaryDirectory() as td:
        fi, fo = os.path.join(td, "in.f32"), os.path.join(td, "out.f32")
        x.astype(np.float32).tofile(fi)
        cmd = [ENGINE, "--offline", fi, fo, "--low-latency", str(low_latency), "--f0-init", str(f0_init), *extra]
        for k, v in sets.items():
            cmd += ["--set", f"{k}={v}"]
        t0 = time.perf_counter()
        r = subprocess.run(cmd, capture_output=True, text=True, check=True)
        if "WARN bad --set" in r.stderr:
            raise AssertionError(f"Engine rejected --set option:\n{r.stderr}")
        el = time.perf_counter() - t0
        y = np.fromfile(fo, dtype=np.float32)
    info = dict(
        kv.split("=", 1)
        for line in r.stderr.split("\n")
        if line.startswith(("READY ", "DONE "))
        for kv in line.split()[1:]
        if "=" in kv
    )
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


ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))

FLAT = dict(formant=1.0, pitch_mode=0, body=0, eq_pres=0, eq_sib=0, eq_air=0, comp=0, gate=-90, wet=1,
            auto_formant=0, auto_gate=0, auto_level=0, intonation=1.0, warp=0.0, light=0.0,
            breath=0.0, fric=1.0)
# Mirrors canonical FEM_PRESETS in rust/src/config.rs
PRESETS = {
    "light": dict(
        pitch_mode=2, formant=1.13, target_hz=165.0, max_st=6.0,
        body=-2.0, eq_pres=1.0, eq_sib=0.0, eq_air=1.0, comp=0.25,
        intonation=1.15, warp=0.50, light=0.25, breath=0.25, fric=1.00,
    ),
    "medium": dict(
        pitch_mode=2, formant=1.19, target_hz=185.0, max_st=8.0,
        body=-3.0, eq_pres=1.5, eq_sib=-0.5, eq_air=1.5, comp=0.28,
        intonation=1.25, warp=0.50, light=0.30, breath=0.30, fric=1.00,
    ),
    "strong": dict(
        pitch_mode=2, formant=1.25, target_hz=205.0, max_st=10.0,
        body=-4.0, eq_pres=2.0, eq_sib=-1.0, eq_air=2.0, comp=0.32,
        intonation=1.30, warp=0.50, light=0.35, breath=0.40, fric=1.03,
    ),
}

def main():
    ok = True
    x, onsets = male_speech()
    print(f"input: {len(x)/SR:.1f}s, input median F0 {median_f0(x, onsets, 0):.1f} Hz")

    # 1) Transparency / alignment: formant 1.0, no pitch change, flat EQ, no gate/comp
    #    (singing backend = True-Envelope Cepstral, and speech backend = PSOLA with its identity bypass)
    for ll in (0, 1):
        for label, flat in (("singing/CEP", FLAT), ("speech/PSOLA", dict(FLAT, pitch_mode=1, pitch_st=0))):
            noise = (0.1 * rng.standard_normal(SR * 4)).astype(np.float32)
            y, info, el, _ = run(noise, flat, low_latency=ll)
            lat = int(info["latency_samples"])
            a, b = noise[SR:3 * SR], y[SR + lat:3 * SR + lat]
            c = np.corrcoef(a, b)[0, 1]
            A = np.abs(np.fft.rfft(a * np.hanning(len(a)))) ** 2
            B = np.abs(np.fft.rfft(b * np.hanning(len(b)))) ** 2
            f = np.fft.rfftfreq(len(a), 1 / SR)
            bands = [(100, 1000), (1000, 4000), (4000, 6000), (6000, 12000)]
            resp = [10 * np.log10(B[(f >= lo) & (f < hi)].sum() / A[(f >= lo) & (f < hi)].sum()) for lo, hi in bands]
            print(f"[transparency {label} ll={ll}] backend={info['backend']} latency={info['latency_ms']}ms "
                  f"(~{float(info['latency_ms']) + 16:.0f} ms end-to-end) corr={c:.3f} band gains dB={np.round(resp, 2)} "
                  f"underflows={info['underflows_dry']}/{info['ps_underflows']}")
            ok &= (int(info["underflows_dry"]) == 0 and int(info["ps_underflows"]) == 0
                   and max(abs(r) for r in resp) < 1.5)
            ok &= float(info["latency_ms"]) + 16.0 <= 150.0  # DSP + PA I/O stays within 150 ms budget
            if label.startswith("singing"):
                ok &= info["backend"] == "cepstral" and c > 0.95 and float(info["latency_ms"]) + 16.0 <= 60.0
            if label.startswith("speech"):
                ok &= info["backend"] == "psola" and float(info["latency_ms"]) + 16.0 <= 125.0

    # 2) Presets on synthetic male speech (auto pitch learns the speaker)
    for name, sets in PRESETS.items():
        y, info, el, meters = run(x, sets)
        lat = int(float(info["latency_ms"]) * SR / 1000) if "latency_samples" not in info else int(info["latency_samples"])
        f0_out = median_f0(y, onsets, lat)
        rt = el / (len(x) / SR)
        print(f"[{name}] backend={info['backend']} f0_est={info['f0_est']}Hz shift={info['shift_st']}st  "
              f"output median F0={f0_out:.1f}Hz (target {sets['target_hz']}) "
              f"underflows={info['underflows_dry']}/{info['ps_underflows']} "
              f"CPU={100*rt:.1f}% peak={20*np.log10(np.max(np.abs(y))+1e-9):.1f}dBFS")
        ok &= int(info["underflows_dry"]) == 0 and int(info["ps_underflows"]) == 0
        ok &= info["backend"] == "psola"
        ok &= abs(12 * np.log2(f0_out / sets["target_hz"])) < 1.0  # output pitch within 1 st of the target
        ok &= np.max(np.abs(y)) <= 10 ** (-0.5 / 20) + 1e-4

    # 3) Fixed +5 st -> F0 x1.335
    sets = dict(PRESETS["medium"], pitch_mode=1, pitch_st=5, intonation=1.0)
    y, info, el, _ = run(x, sets)
    f_fix = median_f0(y, onsets, int(info['latency_samples']))
    f_in = median_f0(x, onsets, 0)
    print(f"[fixed +5st] output median F0={f_fix:.1f}Hz expected ~{f_in*2**(5/12):.0f}")
    ok &= abs(12 * np.log2(f_fix / (f_in * 2 ** (5 / 12)))) < 0.5

    # 3b) very deep voice (78 Hz): PSOLA latency budget must hold (no output underflows)
    xd, od = male_speech(dur=6.0, f0=78.0)
    for ll in (0, 1):
        y, info, _, _ = run(xd, dict(PRESETS["strong"], pitch_mode=1, pitch_st=10), low_latency=ll)
        print(f"[deep 78 Hz voice ll={ll}] ps_underflows={info['ps_underflows']} ps_voiced={info['ps_voiced']} "
              f"output F0={median_f0(y, od, int(info['latency_samples'])):.0f}Hz (expected ~{78*2**(10/12):.0f})")
        ok &= int(info["ps_underflows"]) == 0

    # 3c) switching speech <-> singing backends while running: no glitches left behind, latency follows
    y, info, _, meters = run(x, dict(PRESETS["medium"], pitch_mode=1, pitch_st=6),
                             extra=("--set-at", "2:pitch_mode=0", "--set-at", "4.5:pitch_mode=2", "--set-at", "6.5:pitch_mode=0"))
    lats = sorted({kv.split("=")[1] for line in meters.splitlines() for kv in line.split() if kv.startswith("lat=")})
    print(f"[backend switching] final backend={info['backend']} final_latency={info['final_latency']} "
          f"latencies seen={lats} nan={bool(np.isnan(y).any())} underflows={info['underflows_dry']}/{info['ps_underflows']}")
    ok &= info["backend"] == "cepstral" and np.isfinite(y).all() and len(lats) >= 2
    ok &= int(info["underflows_dry"]) == 0 and int(info["ps_underflows"]) == 0

    # 3d) soft COLA RMS-energy regression pin (+6 st, F=1.19) and 4th sinc anti-aliasing tier (F=1.40)
    cola_sets = dict(FLAT, pitch_mode=1, pitch_st=6, formant=1.19, auto_formant=0, auto_level=0, comp=0, intonation=1.0)
    yc, infoc, _, _ = run(x, cola_sets)
    latc = int(infoc["latency_samples"])
    a_c = x[int(0.5 * SR):int(3.5 * SR)]
    b_c = yc[int(0.5 * SR) + latc:int(3.5 * SR) + latc]
    rms_ratio = float(np.sqrt(np.mean(b_c ** 2)) / (np.sqrt(np.mean(a_c ** 2)) + 1e-12))
    print(f"[COLA +6st F=1.19] rms_out/rms_in={rms_ratio:.3f} (expected 0.74..0.90) ps_underflows={infoc['ps_underflows']}")
    ok &= 0.74 <= rms_ratio <= 0.90 and int(infoc["ps_underflows"]) == 0
    y4, info4, _, _ = run(x, dict(cola_sets, formant=1.40))
    peak4 = float(np.max(np.abs(y4)))
    print(f"[sinc tier 3 F=1.40] finite={bool(np.isfinite(y4).all())} peak={peak4:.3f} ps_underflows={info4['ps_underflows']}")
    ok &= bool(np.isfinite(y4).all()) and 0.05 < peak4 <= 10 ** (-0.5 / 20) + 1e-4 and int(info4["ps_underflows"]) == 0

    # 3e) downward-shift Masculine F0 + low-F0 cushion check (exercises bidirectional PSOLA rho < 0.98 + 70 Hz floor)
    xf_m, of_m = male_speech(dur=6.0, f0=210.0)
    ym_d, info_md, _, _ = run(xf_m, dict(FLAT, voice_mode=1, pitch_mode=1, pitch_st=-9, formant=0.81,
                                         warp=0.5, light=0.35, body=3.0, fric=0.91))
    f_md = median_f0(ym_d, of_m, int(info_md["latency_samples"]))
    f_m_in = median_f0(xf_m, of_m, 0)
    print(f"[masc -9st F=0.81] output median F0={f_md:.1f}Hz expected ~{f_m_in*2**(-9/12):.0f} "
          f"finite={bool(np.isfinite(ym_d).all())} underflows={info_md['underflows_dry']}/{info_md['ps_underflows']}")
    ok &= (bool(np.isfinite(ym_d).all()) and int(info_md["underflows_dry"]) == 0 and int(info_md["ps_underflows"]) == 0
           and abs(12 * np.log2(f_md / (f_m_in * 2 ** (-9 / 12)))) < 1.0)

    # 4) Gate look-ahead: word onsets must not be clipped and silence must be attenuated
    sets = dict(FLAT, gate=-50)
    y, info, el, _ = run(x, sets)
    lat = int(info["latency_samples"])
    ratios = []
    for o in onsets[1:]:
        a = x[o:o + int(0.015 * SR)]
        b = y[o + lat:o + lat + int(0.015 * SR)]
        ratios.append(np.sqrt(np.mean(b ** 2)) / (np.sqrt(np.mean(a ** 2)) + 1e-12))
    silence = y[lat + int(0.05 * SR): lat + int(0.25 * SR)]
    sil_db = float(20 * np.log10(np.sqrt(np.mean(silence ** 2)) + 1e-12))
    print(f"[gate] first-15ms onset level ratio median={np.median(ratios):.2f} min={np.min(ratios):.2f}; "
          f"silence level={sil_db:.1f} dBFS (input floor -66)")
    ok &= np.median(ratios) > 0.7 and sil_db < -80.0

    # 4b) Gate look-ahead in singing (cepstral) mode + high-F0 soprano stability
    y_cg, info_cg, _, _ = run(x, dict(FLAT, pitch_mode=0, formant=1.19, gate=-50))
    lat_cg = int(info_cg["latency_samples"])
    ratios_cg = [
        np.sqrt(np.mean(y_cg[o + lat_cg:o + lat_cg + int(0.015 * SR)] ** 2))
        / (np.sqrt(np.mean(x[o:o + int(0.015 * SR)] ** 2)) + 1e-12)
        for o in onsets[1:]
    ]
    xsop, _ = male_speech(dur=2.5, f0=520.0)
    y_sop, info_sop, _, _ = run(xsop, dict(FLAT, pitch_mode=0, formant=1.19, warp=0.5, light=0.3, breath=0.3))
    sop_lat = int(info_sop["latency_samples"])
    # Compare AC energy (>= 100 Hz) since synthetic unipolar glottal pulses carry large DC stripped by the 80 Hz HPF
    def ac_rms(sig):
        S = np.abs(np.fft.rfft(sig)) ** 2
        ff = np.fft.rfftfreq(len(sig), 1 / SR)
        return float(np.sqrt(S[ff >= 100.0].sum()))
    sop_db = 20 * np.log10((ac_rms(y_sop[SR // 2 + sop_lat:2 * SR + sop_lat]) + 1e-9)
                           / (ac_rms(xsop[SR // 2:2 * SR]) + 1e-9))
    print(f"[cepstral gate + 520Hz] onset ratio median={np.median(ratios_cg):.2f} soprano_AC_dRMS={sop_db:+.1f}dB")
    ok &= np.median(ratios_cg) > 0.7 and not np.isnan(y_sop).any() and abs(sop_db) < 6.0

    # 5) 60 Hz mains hum rejection: female voice + strong 60 Hz hum must not lock onto 60 Hz
    t_all = np.arange(len(x)) / SR
    xf, _ = male_speech(dur=6.0, f0=215.0)
    xf_hum = (xf + 0.08 * np.sin(2 * np.pi * 60.0 * t_all[:len(xf)])).astype(np.float32)
    y_hum, info_hum, _, _ = run(xf_hum, PRESETS["medium"])
    print(f"[60Hz hum rejection] f0_est={info_hum['f0_est']}Hz shift={info_hum['shift_st']}st (expected ~215 Hz, 0 st)")
    ok &= float(info_hum["f0_est"]) > 180.0 and float(info_hum["shift_st"]) < 0.5

    # 6) Source-filter cues active on voiced speech + sibilant fricative lift
    y_sf, info_sf, _, _ = run(x, PRESETS["medium"])
    sib = resonate(rng.standard_normal(SR * 2), [(5500, 1400)])
    sib = (sib / (np.max(np.abs(sib)) + 1e-9) * 0.2).astype(np.float32)
    y_s0, _, _, _ = run(sib, dict(FLAT, fric=1.0))
    y_s1, info_s1, _, _ = run(sib, dict(FLAT, fric=1.15))
    def centroid(sig):
        S = np.abs(np.fft.rfft(sig[SR // 2:3 * SR // 2])) ** 2
        ff = np.fft.rfftfreq(SR, 1 / SR)
        m = (ff >= 2000) & (ff <= 12000)
        return float((ff[m] * S[m]).sum() / (S[m].sum() + 1e-12))
    c0, c1 = centroid(y_s0), centroid(y_s1)
    print(f"[source-filter] sf_voiced={info_sf['sf_voiced']} h1boost={info_sf['h1boost']} "
          f"sib_fric={info_s1['sf_fric']} centroid={c0:.0f}->{c1:.0f}Hz")
    ok &= float(info_sf["sf_voiced"]) > 0.2 and float(info_s1["sf_fric"]) > 0.5 and c1 > c0 + 250.0

    print("ALL OK" if ok else "SOME CHECKS FAILED")
    sys.exit(0 if ok else 1)


if __name__ == "__main__":
    main()
