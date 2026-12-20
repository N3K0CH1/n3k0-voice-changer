"""Speaker-adaptation checks: timbre / pitch estimates for synthetic male vs female voices and a real stem."""
import os
import shutil
import subprocess
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(__file__))
from offline_test import ENGINE, SR, MALE_VOWELS, glottal, resonate, run  # noqa: E402

MEDIUM = dict(formant=1.19, pitch_mode=2, target_hz=185, max_st=8, body=-3, eq_pres=1.5,
              eq_sib=-0.5, eq_air=1.5, comp=0.28, auto_formant=1, auto_gate=1, auto_level=1,
              intonation=1.25, warp=0.5, light=0.3, breath=0.3, fric=1.0)


def speech(f0, fscale, dur=12.0, seed=3):
    r = np.random.default_rng(seed)
    n = int(SR * dur)
    out = np.zeros(n)
    t = int(0.3 * SR)
    k = 0
    while t < n - int(0.6 * SR):
        seg = int(r.uniform(0.25, 0.45) * SR)
        tt = np.arange(seg) / SR
        contour = f0 * (1 + 0.12 * np.sin(2 * np.pi * r.uniform(1.5, 3) * tt + r.uniform(0, 6)))
        forms = [(fc * fscale, bw * fscale) for fc, bw in MALE_VOWELS[k % 4]]
        v = resonate(glottal(contour), forms)
        env = np.minimum(1, np.minimum(tt / 0.02, (tt[-1] - tt) / 0.04))
        out[t:t + seg] += v / (np.max(np.abs(v)) + 1e-9) * 0.3 * env
        t += seg + int(r.uniform(0.15, 0.4) * SR)
        k += 1
    out += 10 ** (-62 / 20) * r.standard_normal(n)
    return out.astype(np.float32)


def expected_gm(fscale):
    g = [np.mean(np.log2([f for f, _ in v])) for v in MALE_VOWELS]
    return 2 ** np.mean(g) * fscale


ok = True
for label, f0, fs in [("male 105 Hz", 105, 1.0), ("deep male 90 Hz", 90, 0.92), ("female 205 Hz", 205, 1.17)]:
    y, info, _, _ = run(speech(f0, fs), MEDIUM)
    print(f"[{label}] timbre est={info['timbre']} Hz (true vowel-set GM {expected_gm(fs):.0f})  "
          f"f0_est={info['f0_est']}  shift={info['shift_st']} st  formant={info['formant']}  "
          f"noise={info['noise']} dB gate_thr={info['gthr']} dB level={info['lvl']} dB")
    ok &= bool(np.isfinite(y).all()) and int(info["underflows_dry"]) == 0 and int(info["ps_underflows"]) == 0

# ratio check: female/male timbre estimate (synthetic 3-formant vowels lack F4, so allow +-0.08)
ym, im, _, _ = run(speech(105, 1.0), MEDIUM)
yf, iff, _, _ = run(speech(205, 1.17), MEDIUM)
ratio = float(iff["timbre"]) / float(im["timbre"])
print(f"female/male timbre ratio measured {ratio:.3f} (true 1.170)")
ok &= abs(ratio - 1.17) < 0.08
ok &= float(iff["formant"]) < float(im["formant"])  # female speaker gets less timbre shift
ok &= float(iff["shift_st"]) < 0.5                  # and essentially no pitch shift

# high-pitch regression check: F0 (~255 Hz) must not be mistaken for F1 and collapse timbre
yh, ih, _, _ = run(speech(255, 1.17), MEDIUM)
print(f"[high female 255 Hz] timbre est={ih['timbre']} Hz f0_est={ih['f0_est']} Hz formant={ih['formant']}")
ok &= float(ih["timbre"]) > 1350.0 and float(ih["formant"]) < 1.10

# sustained single-vowel stress test: holding /u/ must not bias the balanced vowel-cluster estimate
base_sp = speech(105, 1.0, dur=6.0, seed=7)
r_u = np.random.default_rng(11)
tt_u = np.arange(int(SR * 4.0)) / SR
u_wav = resonate(glottal(105.0 * (1 + 0.04 * np.sin(2 * np.pi * 2 * tt_u))), MALE_VOWELS[2])
u_wav = (u_wav / (np.max(np.abs(u_wav)) + 1e-9) * 0.3 + 10 ** (-62 / 20) * r_u.standard_normal(len(tt_u))).astype(np.float32)
_, ib, _, _ = run(base_sp, MEDIUM)
_, iu, _, _ = run(np.concatenate([base_sp, u_wav]), MEDIUM)
drift_pct = 100.0 * abs(float(iu["timbre"]) - float(ib["timbre"])) / float(ib["timbre"])
print(f"[sustained /u/ stress] base={ib['timbre']} Hz -> after 4s /u/={iu['timbre']} Hz (drift {drift_pct:.2f}%, sw={iu['sw']})")
ok &= drift_pct < 4.0 and int(float(iu["sw"])) == 0

# falsetto / laugh burst immunity: 1.0 s +1 octave pitch spike with SAME vocal tract must NOT reset profile
sp1 = speech(105, 1.0, dur=5.0, seed=5)
fal = speech(220, 1.0, dur=1.2, seed=9)
sp2 = speech(105, 1.0, dur=4.0, seed=13)
_, ifal, _, _ = run(np.concatenate([sp1, fal, sp2]), MEDIUM)
print(f"[falsetto burst] f0_est={ifal['f0_est']} Hz timbre={ifal['timbre']} Hz sw={ifal['sw']}")
ok &= int(float(ifal["sw"])) == 0 and float(ifal["f0_est"]) < 130.0

# male <-> female speaker swap (~1 octave apart): MUST break old octave-folding lockup and switch cleanly
sw_in = np.concatenate([speech(105, 1.0, dur=6.0, seed=21), speech(210, 1.17, dur=6.0, seed=22)])
_, isw, _, _ = run(sw_in, MEDIUM)
print(f"[speaker swap M->F 1 oct] f0_est={isw['f0_est']} Hz timbre={isw['timbre']} Hz formant={isw['formant']} sw={isw['sw']}")
ok &= int(float(isw["sw"])) >= 1 and float(isw["f0_est"]) > 180.0 and float(isw["formant"]) < 1.10

# masculine mode check: female speaker gets lowered pitch + formants; already-male speaker passes near 1.0x / 0 st
MASC_MEDIUM = dict(voice_mode=1, formant=0.81, pitch_mode=2, target_hz=110, max_st=9,
                   body=3.0, eq_pres=0.5, eq_sib=-1.5, eq_air=-2.0, comp=0.30, auto_formant=1, auto_gate=1,
                   auto_level=1, intonation=0.78, warp=0.5, light=0.35, breath=0.0, fric=0.91)
ymf, imf, _, _ = run(speech(205, 1.17), MASC_MEDIUM)
ymm, imm, _, _ = run(speech(105, 1.0), MASC_MEDIUM)
print(f"[masc female 205 Hz] shift={imf['shift_st']} st formant={imf['formant']} h1boost={imf['h1boost']}")
print(f"[masc male 105 Hz]   shift={imm['shift_st']} st formant={imm['formant']} h1boost={imm['h1boost']}")
ok &= float(imf["shift_st"]) < -6.0 and float(imf["formant"]) < 0.86
ok &= float(imm["shift_st"]) > -0.5 and float(imm["formant"]) > float(imf["formant"]) + 0.08
ok &= bool(np.isfinite(ymf).all()) and bool(np.isfinite(ymm).all())
ok &= (int(imf["underflows_dry"]) == 0 and int(imf["ps_underflows"]) == 0
       and int(imm["underflows_dry"]) == 0 and int(imm["ps_underflows"]) == 0)

stem = os.environ.get("N3K0_TEST_STEM", "")
if stem and os.path.exists(stem) and shutil.which("ffmpeg"):
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", stem, "-ac", "1", "-ar", "48000", "-f", "f32le", "-"],
                         capture_output=True, check=True).stdout
    x = np.frombuffer(raw, np.float32)[:SR * 40]
    y, info, _, _ = run(x, MEDIUM)
    print(f"[real vocal stem (singing)] timbre est={info['timbre']} Hz f0_est={info['f0_est']} Hz "
          f"shift={info['shift_st']} st formant={info['formant']}")

print("ADAPT OK" if ok else "ADAPT CHECKS FAILED")
sys.exit(0 if ok else 1)
