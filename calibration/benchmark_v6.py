"""Comprehensive multi-metric benchmark suite for N3K0 Voice Changer (v6 research & verification).

Addresses all blind spots of single-metric (16 kHz UTMOS-only) evaluation:
  1. Multi-judge neural naturalness:
     - UTMOS (utmos22_strong, 16 kHz VoiceMOS)
     - DNSMOS P.835 (SIG speech quality, BAK noise/hiss cleanliness, OVRL overall)
     - DNSMOS P.808 MOS
  2. Dual-direction gender convincingness (ECAPA-TDNN):
     - Male->Female P(female) mean & worst-case across custom + LibriSpeech males
     - Female->Male P(male) mean & worst-case across LibriSpeech females
  3. True 48 kHz wideband & Praat acoustic ground-truth metrics:
     - Iseli-Alwan formant-corrected H1*-H2* (vocal weight) & H1*-A3* (glottal return-phase tilt)
     - Praat HNR (dB), F0 median, F0 glitch rate (% voiced 10 ms jumps > 5 st — vocal-fry detector)
     - Formant medians F1..F4 & geometric mean
     - Unvoiced sibilant /s/ Center of Gravity (Hz, 2..14 kHz)
     - HNM crossover band continuity anomaly (5.5-7.5 vs 7.5-10.5 kHz dB step vs dry)
     - Wideband 8-16 kHz HF air balance (dB relative to 1-4 kHz)
     - Unvoiced transient crest preservation ratio (plosive sharpness vs dry)
     - Chunk-seam discontinuity energy (dB, for RVC / Hybrid / Streaming VC)
  4. Runtime RTF & exact algorithmic latency (ms)
"""
from __future__ import annotations

import argparse
import json
import math
import os
import re
import subprocess
import sys
import tempfile
import time
import warnings
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

warnings.filterwarnings("ignore")

import numpy as np
import onnxruntime as ort
import parselmouth
from parselmouth.praat import call
import soundfile as sf
import torch
import torchaudio
import torchaudio.functional as AF

ROOT = Path(__file__).resolve().parent.parent
DEFAULT_ENGINE = ROOT / ("voicechanger_engine.exe" if sys.platform == "win32" else "voicechanger_engine")
CACHE = Path.home() / ".cache" / "n3k0-calib"
HF_HUB = Path.home() / ".cache" / "huggingface" / "hub"
SR = 48000
SKIP_S = 4.0

sys.path.insert(0, str(CACHE / "vgc"))


def find_hf_file(repo_dir: str, filename: str) -> Path | None:
    base = HF_HUB / repo_dir / "snapshots"
    if not base.exists():
        return None
    for snap in sorted(base.iterdir()):
        p = snap / filename
        if p.exists():
            return p.resolve()
    return None


def load_any(path: Path, sr: int = SR) -> np.ndarray:
    raw = subprocess.run(
        ["ffmpeg", "-nostdin", "-v", "error", "-i", str(path), "-ac", "1", "-ar", str(sr), "-f", "f32le", "-"],
        capture_output=True, check=True,
    ).stdout
    return np.frombuffer(raw, np.float32).copy()


def resample_np(x: np.ndarray, sr_in: int, sr_out: int) -> np.ndarray:
    if sr_in == sr_out:
        return x.astype(np.float32, copy=False)
    return AF.resample(torch.from_numpy(x.astype(np.float32))[None], sr_in, sr_out)[0].numpy()


def build_testset(fast: bool = False, seconds: float = 12.0) -> list[tuple[str, np.ndarray]]:
    items: list[tuple[str, np.ndarray]] = []
    for p in sorted((ROOT / "calibration" / "recordings").glob("*.mp3")):
        items.append((f"custom:{p.stem}", load_any(p)))
    libri = CACHE / "LibriSpeech" / "dev-clean-2"
    if libri.exists():
        spks = sorted(p for p in libri.iterdir() if p.is_dir())
        for spk in spks:
            files = sorted(spk.rglob("*.flac"))
            chunks, total = [], 0.0
            for f in files:
                x, sr = sf.read(f, dtype="float32")
                chunks.append(x)
                total += len(x) / sr
                if total >= seconds:
                    break
            if not chunks:
                continue
            x = np.concatenate(chunks)
            x = resample_np(x, 16000, SR)
            x *= 10 ** (-24 / 20) / (np.sqrt(np.mean(x ** 2)) + 1e-9)
            items.append((f"libri:{spk.name}", x.astype(np.float32)))
    if fast and len(items) > 15:
        # We'll balance male/female after scoring inputs; return all first, caller can filter
        pass
    return items


def run_engine(
    engine: Path,
    x: np.ndarray,
    sets: dict,
    extra_args: list[str] | None = None,
    low_latency: bool = False,
) -> tuple[np.ndarray, dict]:
    with tempfile.TemporaryDirectory() as td:
        fi, fo = os.path.join(td, "i.f32"), os.path.join(td, "o.f32")
        x.astype(np.float32).tofile(fi)
        cmd = [str(engine), "--offline", fi, fo]
        if low_latency:
            cmd += ["--low-latency", "1"]
        if extra_args:
            cmd += extra_args
        for k, v in sets.items():
            cmd += ["--set", f"{k}={v}"]
        t0 = time.perf_counter()
        r = subprocess.run(cmd, capture_output=True, text=True)
        elapsed = time.perf_counter() - t0
        if r.returncode != 0 or "WARN bad --set" in r.stderr:
            raise RuntimeError(f"Engine failed ({r.returncode}):\n{r.stderr}")
        meta: dict[str, float | str] = {"rtf": elapsed / max(len(x) / SR, 1e-6)}
        for line in r.stderr.splitlines():
            if line.startswith("READY ") or line.startswith("DONE "):
                for tok in line.split()[1:]:
                    if "=" in tok:
                        kk, vv = tok.split("=", 1)
                        try:
                            meta[kk] = float(vv)
                        except ValueError:
                            meta[kk] = vv
        lat = int(meta.get("final_latency", meta.get("latency_samples", 0)))
        y = np.fromfile(fo, dtype=np.float32)
    out = y[lat:lat + len(x)]
    if len(out) < len(x):
        out = np.pad(out, (0, len(x) - len(out)))
    return out, meta


def _formant_resp_db(f: float, fk: float, bk: float) -> float:
    if fk <= 0.0 or bk <= 0.0:
        return 0.0
    r = math.exp(-math.pi * bk / SR)
    w = 2.0 * math.pi * f / SR
    wk = 2.0 * math.pi * fk / SR
    num = 1.0 - 2.0 * r * math.cos(wk) + r * r
    d1 = 1.0 - 2.0 * r * math.cos(w - wk) + r * r
    d2 = 1.0 - 2.0 * r * math.cos(w + wk) + r * r
    return 10.0 * math.log10((num * num) / max(d1 * d2, 1e-20))


def acoustic_metrics(x48: np.ndarray, dry48: np.ndarray | None = None, seam_period_ms: float = 0.0) -> dict[str, float]:
    skip = int(SKIP_S * SR)
    x = x48[skip:] if len(x48) > skip + SR // 2 else x48
    dry = (dry48[skip:skip + len(x)] if (dry48 is not None and len(dry48) >= skip + len(x)) else dry48)
    x64 = x.astype(np.float64)
    snd = parselmouth.Sound(x64, SR)

    # Pitch & glitch rate (down to 45 Hz to catch vocal fry)
    pitch = snd.to_pitch_ac(time_step=0.01, pitch_floor=45, pitch_ceiling=550)
    f0 = pitch.selected_array["frequency"]
    t_p = pitch.xs()
    v = f0 > 0
    f0v = f0[v]
    f0_med = float(np.median(f0v)) if len(f0v) > 5 else 0.0

    # Voiced frame-to-frame pitch glitches (> 5 semitones between adjacent voiced 10 ms frames)
    glitches, v_pairs = 0, 0
    for i in range(1, len(f0)):
        if f0[i] > 0 and f0[i - 1] > 0:
            v_pairs += 1
            if abs(12.0 * math.log2(f0[i] / f0[i - 1])) > 5.0:
                glitches += 1
    f0_glitch_pct = 100.0 * glitches / max(v_pairs, 1)

    # HNR (dB)
    harm = snd.to_harmonicity_cc(time_step=0.01, minimum_pitch=60)
    hvals = harm.values[0]
    hvals = hvals[(hvals > -100) & np.isfinite(hvals)]
    hnr_db = float(np.median(hvals)) if len(hvals) > 5 else 0.0

    # Formants F1..F4 + bandwidths B1, B2
    max_fmt = 5000.0 if (f0_med > 0 and f0_med < 160.0) else 5500.0
    fmt = snd.to_formant_burg(time_step=0.01, max_number_of_formants=5, maximum_formant=max_fmt)
    F = {1: [], 2: [], 3: [], 4: []}
    h12_star_list, h1_a3_list = [], []
    win = int(0.040 * SR)
    hann = np.hanning(win)
    fr = np.fft.rfftfreq(8192, 1.0 / SR)

    voiced_idx = np.where(v)[0]
    for idx in voiced_idx[::3]:
        t = float(t_p[idx])
        f = float(f0[idx])
        vals = [call(fmt, "Get value at time", k, t, "hertz", "Linear") for k in (1, 2, 3, 4)]
        b1 = call(fmt, "Get bandwidth at time", 1, t, "hertz", "Linear")
        b2 = call(fmt, "Get bandwidth at time", 2, t, "hertz", "Linear")
        if all(np.isfinite(vals[:3])) and vals[0] > 150:
            for k in (1, 2, 3):
                F[k].append(vals[k])
            if np.isfinite(vals[3]) and vals[3] > vals[2]:
                F[4].append(vals[3])
            # Iseli-Alwan H1*-H2* and H1*-A3*
            i0 = int(t * SR) - win // 2
            if 0 <= i0 and i0 + win <= len(x64) and np.isfinite(b1) and np.isfinite(b2) and vals[0] > 1.8 * f:
                seg = x64[i0:i0 + win] * hann
                spec = np.abs(np.fft.rfft(seg, 8192))
                def _pk(fc: float, rel: float = 0.14) -> float:
                    m = (fr >= fc * (1.0 - rel)) & (fr <= fc * (1.0 + rel))
                    return float(20.0 * np.log10(spec[m].max() + 1e-12)) if np.any(m) else -120.0
                h1 = _pk(f)
                h2 = _pk(2.0 * f)
                a3 = _pk(vals[2], 0.12)
                corr12 = (_formant_resp_db(f, vals[0], b1) + _formant_resp_db(f, vals[1], b2)) - (
                    _formant_resp_db(2 * f, vals[0], b1) + _formant_resp_db(2 * f, vals[1], b2)
                )
                h12_s = (h1 - h2) - corr12
                if -30.0 < h12_s < 40.0:
                    h12_star_list.append(h12_s)
                h1_a3_list.append(h1 - a3)

    F1 = float(np.median(F[1])) if F[1] else 0.0
    F2 = float(np.median(F[2])) if F[2] else 0.0
    F3 = float(np.median(F[3])) if F[3] else 0.0
    F4 = float(np.median(F[4])) if F[4] else 0.0
    gm = float((F1 * F2 * F3) ** (1.0 / 3.0)) if (F1 > 0 and F2 > 0 and F3 > 0) else 0.0
    h12_star = float(np.median(h12_star_list)) if h12_star_list else 0.0
    h1_a3 = float(np.median(h1_a3_list)) if h1_a3_list else 0.0

    # Wideband 48 kHz STFT diagnostics (1024-pt, hop 256)
    nfft = 1024
    hop = 256
    w = np.hanning(nfft)
    nf = max(1, (len(x64) - nfft) // hop)
    freqs = np.fft.rfftfreq(nfft, 1.0 / SR)
    m_1_4 = (freqs >= 1000) & (freqs < 4000)
    m_55_75 = (freqs >= 5500) & (freqs < 7500)
    m_75_105 = (freqs >= 7500) & (freqs < 10500)
    m_8_16 = (freqs >= 8000) & (freqs < 16000)
    m_2_14 = (freqs >= 2000) & (freqs <= 14000)
    m_hf3 = freqs >= 3000

    e_1_4_v, e_55_75_v, e_75_105_v, e_8_16_v = 1e-18, 1e-18, 1e-18, 1e-18
    sib_cogs = []
    hf_en_series = np.zeros(nf, dtype=np.float64)
    rms_all = np.sqrt(np.mean(x64 ** 2)) + 1e-9

    for fi in range(nf):
        s0 = fi * hop
        seg = x64[s0:s0 + nfft]
        frm_rms = math.sqrt(float(np.mean(seg * seg)) + 1e-18)
        if frm_rms < 0.08 * rms_all:
            continue
        p = np.abs(np.fft.rfft(seg * w)) ** 2
        ptot = float(np.sum(p)) + 1e-18
        phf = float(np.sum(p[m_hf3]))
        hf_en_series[fi] = phf
        t_mid = (s0 + nfft * 0.5) / SR
        pidx = min(int(t_mid / 0.01), len(f0) - 1) if len(f0) > 0 else -1
        is_voiced = pidx >= 0 and f0[pidx] > 0
        if is_voiced:
            e_1_4_v += float(np.sum(p[m_1_4]))
            e_55_75_v += float(np.sum(p[m_55_75]))
            e_75_105_v += float(np.sum(p[m_75_105]))
            e_8_16_v += float(np.sum(p[m_8_16]))
        elif phf / ptot > 0.45 and frm_rms > 0.15 * rms_all:
            p2 = p[m_2_14]
            s2 = float(np.sum(p2))
            if s2 > 1e-15:
                sib_cogs.append(float(np.sum(freqs[m_2_14] * p2) / s2))

    sib_cog = float(np.median(sib_cogs)) if len(sib_cogs) >= 3 else 0.0
    hnm_step_db = float(10.0 * math.log10((e_75_105_v / (m_75_105.sum() + 1e-9)) / max(e_55_75_v / (m_55_75.sum() + 1e-9), 1e-18)))
    hf_air_db = float(10.0 * math.log10((e_8_16_v / (m_8_16.sum() + 1e-9)) / max(e_1_4_v / (m_1_4.sum() + 1e-9), 1e-18)))

    # Transient onset crest ratio (sharpness of unvoiced/plosive bursts)
    pos_en = hf_en_series[hf_en_series > 1e-12]
    trans_crest = 0.0
    if len(pos_en) > 10:
        # Compare 98th percentile of positive 1-hop HF energy jumps to 70th percentile
        jumps = np.maximum(hf_en_series[1:] - hf_en_series[:-1], 0.0)
        nz = jumps[jumps > 1e-12]
        if len(nz) > 5:
            trans_crest = float(10.0 * math.log10(np.percentile(nz, 98) / max(np.percentile(nz, 60), 1e-15)))

    # Sub-period comb/rattle metric on voiced segments (checks energy at ~0.5*T0 autocorrelation)
    rattle_scores = []
    for idx in voiced_idx[::6]:
        f = float(f0[idx])
        if 65.0 <= f <= 165.0:
            T0 = int(round(SR / f))
            half_T = T0 // 2
            c = int(t_p[idx] * SR)
            if c - T0 >= 0 and c + T0 + half_T < len(x64):
                seg0 = x64[c - half_T:c + half_T]
                seg_h = x64[c:c + 2 * half_T]
                # High-pass emphasize > 1 kHz to isolate secondary glottal impulse echo
                d0 = np.diff(seg0)
                dh = np.diff(seg_h)
                n0 = float(np.sum(d0 * d0))
                nh = float(np.sum(dh * dh))
                if n0 > 1e-10 and nh > 1e-10:
                    cc = abs(float(np.sum(d0 * dh))) / math.sqrt(n0 * nh)
                    rattle_scores.append(cc)
    rattle_cc = float(np.median(rattle_scores)) if len(rattle_scores) >= 5 else 0.0

    # Chunk seam click metric: boundary max(|d2|) vs matched interior max(|d2|) in same-width 64-sample windows
    # 0.0 dB = perfectly seamless; > +2 dB = audible boundary click/discontinuity
    seam_db = 0.0
    if seam_period_ms > 10.0 and len(x64) > SR:
        d2 = np.abs(np.diff(x64, n=2))
        per = int(round(seam_period_ms * SR / 1000.0))
        hw = 32
        ratios = []
        for k in range(1, len(d2) // per):
            p0 = k * per
            mid = p0 - per // 2
            if p0 + hw < len(d2) and mid - hw >= 0:
                b_pk = float(np.max(d2[p0 - hw:p0 + hw]))
                i_pk = float(np.max(d2[mid - hw:mid + hw]))
                if i_pk > 1e-5:
                    ratios.append(20.0 * math.log10(max(b_pk, 1e-9) / i_pk))
        if ratios:
            seam_db = float(np.median(ratios))

    # Unvoiced consonant HF preservation (3-12 kHz energy on frames that were unvoiced fricatives in dry input)
    uv_hf_db = 0.0
    if dry is not None and len(dry) >= len(x64):
        dry64 = dry[:len(x64)].astype(np.float64)
        e_dry_uv, e_wet_uv = 1e-18, 1e-18
        m_3_12 = (freqs >= 3000) & (freqs <= 12000)
        for fi in range(nf):
            s0 = fi * hop
            t_mid = (s0 + nfft * 0.5) / SR
            pidx = min(int(t_mid / 0.01), len(f0) - 1) if len(f0) > 0 else -1
            if pidx >= 0 and f0[pidx] == 0:
                dseg = dry64[s0:s0 + nfft] * w
                dp = np.abs(np.fft.rfft(dseg)) ** 2
                if float(np.sum(dp[m_3_12])) / (float(np.sum(dp)) + 1e-18) > 0.35:
                    wseg = x64[s0:s0 + nfft] * w
                    wp = np.abs(np.fft.rfft(wseg)) ** 2
                    e_dry_uv += float(np.sum(dp[m_3_12]))
                    e_wet_uv += float(np.sum(wp[m_3_12]))
        if e_dry_uv > 1e-12:
            uv_hf_db = float(10.0 * math.log10(e_wet_uv / e_dry_uv))

    return {
        "f0_med": f0_med,
        "f0_glitch_pct": f0_glitch_pct,
        "hnr_db": hnr_db,
        "F1": F1, "F2": F2, "F3": F3, "F4": F4, "gm": gm,
        "h12_star": h12_star,
        "h1_a3": h1_a3,
        "sib_cog": sib_cog,
        "hnm_step_db": hnm_step_db,
        "hf_air_db": hf_air_db,
        "trans_crest": trans_crest,
        "rattle_cc": rattle_cc,
        "seam_db": seam_db,
        "uv_hf_db": uv_hf_db,
    }


class MultiJudge:
    def __init__(self) -> None:
        from model import ECAPA_gender
        self.gender = ECAPA_gender.from_pretrained("JaesungHuh/voice-gender-classifier").eval()
        self.utmos = torch.hub.load("tarepan/SpeechMOS:v1.2.0", "utmos22_strong", trust_repo=True).eval()
        so = ort.SessionOptions()
        so.intra_op_num_threads = 4
        dns_dir = CACHE / "seed-vc" / "baselines" / "dnsmos"
        self.dns_p835 = ort.InferenceSession(str(dns_dir / "sig_bak_ovr.onnx"), so, providers=["CPUExecutionProvider"])
        self.dns_p808 = ort.InferenceSession(str(dns_dir / "model_v8.onnx"), so, providers=["CPUExecutionProvider"])
        self.mel_p808 = torchaudio.transforms.MelSpectrogram(
            sample_rate=16000, hop_length=160, n_fft=321, n_mels=120, mel_scale="slaney"
        )
        self.p_ovr = np.poly1d([-0.06766283, 1.11546468, 0.04602535])
        self.p_sig = np.poly1d([-0.08397278, 1.22083953, 0.0052439])
        self.p_bak = np.poly1d([-0.13166888, 1.60915514, -0.39604546])

    def _dnsmos(self, x16: np.ndarray) -> tuple[float, float, float, float]:
        # Official Microsoft DNSMOS P.835 + P.808 on 9.01s hops
        fs = 16000
        req = int(round(9.01 * fs))
        a = x16.astype(np.float32)
        if np.max(np.abs(a)) > 1e-6:
            # Normalize lightly to -26 dBFS RMS (matches DNSMOS calibration range without clipping)
            rms = float(np.sqrt(np.mean(a * a)))
            if rms > 1e-6:
                a = np.clip(a * (0.05 / rms), -0.99, 0.99)
        while len(a) < req:
            a = np.concatenate([a, a])
        n_hops = max(1, min(3, int(math.floor(len(a) / fs) - 9.01) + 1))
        sigs, baks, ovrs, p808s = [], [], [], []
        for idx in range(n_hops):
            seg = a[idx * fs:idx * fs + req]
            if len(seg) < req:
                continue
            s_raw, b_raw, o_raw = self.dns_p835.run(None, {"input_1": seg[None, :]})[0][0]
            sigs.append(float(self.p_sig(s_raw)))
            baks.append(float(self.p_bak(b_raw)))
            ovrs.append(float(self.p_ovr(o_raw)))
            # P.808
            mel = self.mel_p808(torch.from_numpy(seg[:-160])).numpy()
            mel_db = (10.0 * np.log10(np.maximum(mel, 1e-10) / max(float(mel.max()), 1e-10)) + 40.0) / 40.0
            mel_db = np.clip(mel_db, -1.0, 1.0).T[None, :, :].astype(np.float32)
            p808s.append(float(self.dns_p808.run(None, {"input_1": mel_db})[0][0][0]))
        return float(np.mean(sigs)), float(np.mean(baks)), float(np.mean(ovrs)), float(np.mean(p808s))

    @torch.no_grad()
    def score(self, x48: np.ndarray, dry48: np.ndarray | None = None, seam_ms: float = 0.0) -> dict[str, float]:
        skip = int(SKIP_S * SR)
        x = x48[skip:] if len(x48) > skip + SR // 4 else x48
        x16 = resample_np(x, SR, 16000)
        t = torch.from_numpy(x16)[None].float()
        logits = self.gender(t)
        pf = float(torch.softmax(logits, dim=1)[0, 1].item())
        utmos = float(self.utmos(t, 16000).item())
        sig, bak, ovrl, p808 = self._dnsmos(x16)
        ac = acoustic_metrics(x48, dry48, seam_period_ms=seam_ms)
        return {
            "pf": pf, "utmos": utmos,
            "dns_sig": sig, "dns_bak": bak, "dns_ovrl": ovrl, "p808": p808,
            **ac,
        }


def get_presets(suite: str) -> dict[str, dict]:
    """Return {name: {'target': 'fem'|'masc', 'sets': {...}, 'extra': [...], 'low_latency': bool, 'seam_ms': float}}"""
    fem_l = dict(voice_mode=0, formant=1.13, pitch_mode=2, target_hz=165, max_st=6, body=-2.0, eq_pres=1.0,
                 eq_sib=0.0, eq_air=1.0, comp=0.25, intonation=1.15, warp=0.50, light=0.25, breath=0.25, fric=1.00)
    fem_m = dict(voice_mode=0, formant=1.19, pitch_mode=2, target_hz=185, max_st=8, body=-3.0, eq_pres=1.5,
                 eq_sib=-0.5, eq_air=1.5, comp=0.28, intonation=1.25, warp=0.50, light=0.30, breath=0.30, fric=1.00)
    fem_s = dict(voice_mode=0, formant=1.25, pitch_mode=2, target_hz=205, max_st=10, body=-4.0, eq_pres=2.0,
                 eq_sib=-1.0, eq_air=2.0, comp=0.32, intonation=1.30, warp=0.50, light=0.35, breath=0.40, fric=1.03)
    masc_l = dict(voice_mode=1, formant=0.86, pitch_mode=2, target_hz=122, max_st=8, body=2.5, eq_pres=0.5,
                  eq_sib=-1.0, eq_air=-1.0, comp=0.28, intonation=0.88, warp=0.50, light=0.30, breath=0.00, fric=0.95)
    masc_m = dict(voice_mode=1, formant=0.81, pitch_mode=2, target_hz=110, max_st=9, body=3.0, eq_pres=0.5,
                  eq_sib=-1.5, eq_air=-2.0, comp=0.30, intonation=0.78, warp=0.50, light=0.35, breath=0.00, fric=0.91)
    masc_s = dict(voice_mode=1, formant=0.79, pitch_mode=2, target_hz=96, max_st=11, body=3.5, eq_pres=0.0,
                  eq_sib=-2.0, eq_air=-2.5, comp=0.32, intonation=0.70, warp=0.50, light=0.45, breath=0.00, fric=0.88)
    cep_m = dict(fem_m, pitch_mode=0, pitch_st=0.0)

    out: dict[str, dict] = {}
    if suite in ("pure", "all"):
        out["Fem Light"] = dict(target="fem", sets=fem_l)
        out["Fem Medium"] = dict(target="fem", sets=fem_m)
        out["Fem Strong"] = dict(target="fem", sets=fem_s)
        out["Masc Light"] = dict(target="masc", sets=masc_l)
        out["Masc Medium"] = dict(target="masc", sets=masc_m)
        out["Masc Strong"] = dict(target="masc", sets=masc_s)
        out["Cepstral 0st Fem"] = dict(target="fem", sets=cep_m)
    if suite in ("hybrid", "all"):
        out["Hybrid Fem Med"] = dict(target="fem", sets=dict(fem_m, neural_polish=1), seam_ms=16.0)
        out["Hybrid Fem Str"] = dict(target="fem", sets=dict(fem_s, neural_polish=1), seam_ms=16.0)
        out["Hybrid Masc Med"] = dict(target="masc", sets=dict(masc_m, neural_polish=1), seam_ms=16.0)
    if suite in ("rvc", "all"):
        vec = find_hf_file("models--ozada--onnx_rvc", "vec-768-layer-12.onnx")
        w1 = find_hf_file("models--ozada--onnx_rvc", "woman_1.onnx")
        w2 = find_hf_file("models--ozada--onnx_rvc", "woman_2.onnx")
        drk = find_hf_file("models--ozada--onnx_rvc", "drake.onnx")
        fcpe = find_hf_file("models--Scicom-intl--fcpe-onnx", "fcpe.onnx")
        if vec and w1:
            base_rvc = dict(rvc_enable=1, rvc_ep=1, rvc_protect=0.33, rvc_rms_mix=0.25)
            out["RVC woman1 120ms (SwiftF0)"] = dict(
                target="fem",
                sets=dict(base_rvc, voice_mode=0, rvc_chunk_ms=120, rvc_auto_pitch=1, target_hz=205),
                extra=["--rvc-voice", str(w1), "--rvc-vec", str(vec)],
                seam_ms=120.0,
            )
            out["RVC woman1 80ms (SwiftF0)"] = dict(
                target="fem",
                sets=dict(base_rvc, voice_mode=0, rvc_chunk_ms=80, rvc_auto_pitch=1, target_hz=205),
                extra=["--rvc-voice", str(w1), "--rvc-vec", str(vec)],
                seam_ms=80.0,
            )
            if fcpe:
                out["RVC woman1 120ms (FCPE)"] = dict(
                    target="fem",
                    sets=dict(base_rvc, voice_mode=0, rvc_chunk_ms=120, rvc_auto_pitch=1, target_hz=205),
                    extra=["--rvc-voice", str(w1), "--rvc-vec", str(vec), "--rvc-fcpe", str(fcpe)],
                    seam_ms=120.0,
                )
            if w2:
                out["RVC woman2 120ms (SwiftF0)"] = dict(
                    target="fem",
                    sets=dict(base_rvc, voice_mode=0, rvc_chunk_ms=120, rvc_auto_pitch=1, target_hz=205),
                    extra=["--rvc-voice", str(w2), "--rvc-vec", str(vec)],
                    seam_ms=120.0,
                )
                out["RVC morph w1+w2 50%"] = dict(
                    target="fem",
                    sets=dict(base_rvc, voice_mode=0, rvc_chunk_ms=120, rvc_auto_pitch=1, target_hz=205, rvc_morph=0.5),
                    extra=["--rvc-voice", str(w1), "--rvc-voice2", str(w2), "--rvc-vec", str(vec)],
                    seam_ms=120.0,
                )
    if suite in ("meanvc", "all"):
        mvc_dir = None
        mvc_root = HF_HUB / "models--moonbox-dev--MeanVC2-ONNX" / "snapshots"
        if mvc_root.exists():
            cands = sorted(mvc_root.glob("*/int8"))
            if cands:
                mvc_dir = cands[0]
        if mvc_dir and (mvc_dir / "dit_120ms.onnx").exists():
            ref_dir = CACHE / "meanvc2_refs"
            ref_dir.mkdir(parents=True, exist_ok=True)
            ref_f = ref_dir / "ref_fem_1462.wav"
            ref_f2 = ref_dir / "ref_fem_1988.wav"
            ref_m = ref_dir / "ref_masc_1272.wav"
            ref_self = ref_dir / "ref_self_fem_02.wav"
            if not (ref_f.exists() and ref_f2.exists() and ref_m.exists()):
                ds = dict(build_testset(fast=False, seconds=12.0))
                if "libri:1462" in ds:
                    sf.write(ref_f, ds["libri:1462"][:6 * SR], SR, subtype="PCM_16")
                if "libri:1988" in ds:
                    sf.write(ref_f2, ds["libri:1988"][:6 * SR], SR, subtype="PCM_16")
                if "libri:1272" in ds:
                    sf.write(ref_m, ds["libri:1272"][:6 * SR], SR, subtype="PCM_16")
            if not ref_self.exists() and DEFAULT_ENGINE.exists():
                ds = dict(build_testset(fast=False, seconds=12.0))
                if "custom:02_medium" in ds:
                    y_self, _ = run_engine(DEFAULT_ENGINE, ds["custom:02_medium"][:8 * SR], fem_m)
                    sf.write(ref_self, y_self[2 * SR:8 * SR], SR, subtype="PCM_16")
            out["MeanVC2 120ms M->F"] = dict(
                target="fem",
                sets=dict(meanvc_enable=1, meanvc_preset=0, meanvc_steps=2, voice_mode=0),
                extra=["--meanvc-dir", str(mvc_dir), "--meanvc-ref", str(ref_f)],
                seam_ms=120.0,
            )
            out["MeanVC2 120ms + FlashSR"] = dict(
                target="fem",
                sets=dict(meanvc_enable=1, meanvc_preset=0, meanvc_steps=2, neural_polish=1, voice_mode=0),
                extra=["--meanvc-dir", str(mvc_dir), "--meanvc-ref", str(ref_f)],
                seam_ms=120.0,
            )
            out["MeanVC2 40ms M->F"] = dict(
                target="fem",
                sets=dict(meanvc_enable=1, meanvc_preset=1, meanvc_steps=2, voice_mode=0),
                extra=["--meanvc-dir", str(mvc_dir), "--meanvc-ref", str(ref_f)],
                seam_ms=80.0,
            )
            out["MeanVC2 120ms F->M"] = dict(
                target="masc",
                sets=dict(meanvc_enable=1, meanvc_preset=0, meanvc_steps=2, voice_mode=1),
                extra=["--meanvc-dir", str(mvc_dir), "--meanvc-ref", str(ref_m)],
                seam_ms=120.0,
            )
            if ref_self.exists():
                out["MeanVC2 Self-Voice M->F"] = dict(
                    target="fem",
                    sets=dict(meanvc_enable=1, meanvc_preset=0, meanvc_steps=2, voice_mode=0),
                    extra=["--meanvc-dir", str(mvc_dir), "--meanvc-ref", str(ref_self)],
                    seam_ms=120.0,
                )
            if ref_f2.exists():
                out["MeanVC2 Dual-Ref Morph"] = dict(
                    target="fem",
                    sets=dict(meanvc_enable=1, meanvc_preset=0, meanvc_steps=2, meanvc_morph=0.5, voice_mode=0),
                    extra=["--meanvc-dir", str(mvc_dir), "--meanvc-ref", str(ref_f), "--meanvc-ref2", str(ref_f2)],
                    seam_ms=120.0,
                )
    return out


def aggregate(rows: dict[str, dict], names: list[str], target: str) -> dict[str, float]:
    if not names:
        return {}
    keys = [
        "utmos", "dns_sig", "dns_bak", "dns_ovrl", "p808",
        "f0_med", "f0_glitch_pct", "hnr_db", "gm", "h12_star", "h1_a3",
        "sib_cog", "hnm_step_db", "hf_air_db", "trans_crest", "rattle_cc", "seam_db", "uv_hf_db",
        "rtf", "latency_ms",
    ]
    out: dict[str, float] = {}
    p_tgts = [(rows[n]["pf"] if target == "fem" else (1.0 - rows[n]["pf"])) for n in names]
    out["p_tgt"] = float(np.mean(p_tgts))
    out["p_tgt_min"] = float(np.min(p_tgts))
    wb_names = [n for n in names if n.startswith("custom:")]
    for k in keys:
        # Wideband >8 kHz metrics must use native 48 kHz recordings when available (LibriSpeech is 16 kHz bandlimited)
        src_names = wb_names if (k in ("sib_cog", "hnm_step_db", "hf_air_db") and wb_names) else names
        vals = [rows[n][k] for n in src_names if k in rows[n] and np.isfinite(rows[n][k])]
        if k == "sib_cog":
            vals = [v for v in vals if v > 1000.0]
        if k == "rattle_cc":
            vals = [v for v in vals if v > 0.0]
        out[k] = float(np.mean(vals)) if vals else 0.0
    return out


def print_table(summary: dict[str, dict], compare: dict[str, dict] | None = None) -> None:
    hdr = (
        f"{'Config':26s} | {'P(tgt)':6s} {'min':4s} | {'UTMOS':5s} {'OVRL':4s} {'SIG':4s} {'BAK':4s} {'P808':4s} | "
        f"{'H1*H2':5s} {'H1A3':5s} {'HNR':4s} {'Glit%':5s} | {'SibHz':5s} {'HNMdB':5s} {'Air':5s} {'Ratl':4s} {'Seam':4s} | {'Lat':5s} {'RTF':5s}"
    )
    print(hdr)
    print("-" * len(hdr))
    for cname, m in summary.items():
        if not m:
            continue
        print(
            f"{cname:26s} | {m['p_tgt']:6.3f} {m['p_tgt_min']:4.2f} | "
            f"{m['utmos']:5.3f} {m['dns_ovrl']:4.2f} {m['dns_sig']:4.2f} {m['dns_bak']:4.2f} {m['p808']:4.2f} | "
            f"{m['h12_star']:+5.1f} {m['h1_a3']:+5.1f} {m['hnr_db']:4.1f} {m['f0_glitch_pct']:5.2f} | "
            f"{m['sib_cog']:5.0f} {m['hnm_step_db']:+5.1f} {m['hf_air_db']:+5.1f} {m['rattle_cc']:4.2f} {m['seam_db']:4.1f} | "
            f"{m.get('latency_ms', 0):5.1f} {m.get('rtf', 0):5.3f}"
        )
        if compare and cname in compare:
            b = compare[cname]
            print(
                f"  {'Δ vs baseline':24s} | {m['p_tgt']-b['p_tgt']:+6.3f} {m['p_tgt_min']-b['p_tgt_min']:+4.2f} | "
                f"{m['utmos']-b['utmos']:+5.3f} {m['dns_ovrl']-b['dns_ovrl']:+4.2f} "
                f"{m['dns_sig']-b['dns_sig']:+4.2f} {m['dns_bak']-b['dns_bak']:+4.2f} {m['p808']-b['p808']:+4.2f} | "
                f"{m['h12_star']-b['h12_star']:+5.1f} {m['h1_a3']-b['h1_a3']:+5.1f} "
                f"{m['hnr_db']-b['hnr_db']:+4.1f} {m['f0_glitch_pct']-b['f0_glitch_pct']:+5.2f} | "
                f"{m['sib_cog']-b['sib_cog']:+5.0f} {m['hnm_step_db']-b['hnm_step_db']:+5.1f} "
                f"{m['hf_air_db']-b['hf_air_db']:+5.1f} {m['rattle_cc']-b['rattle_cc']:+4.2f} {m['seam_db']-b['seam_db']:+4.1f} |"
            )


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--engine", default=str(DEFAULT_ENGINE))
    ap.add_argument("--suite", default="pure", choices=["pure", "hybrid", "rvc", "meanvc", "all"])
    ap.add_argument("--fast", action="store_true", help="3 custom + 6 male + 6 female LibriSpeech (faster iterations)")
    ap.add_argument("--json", help="Save full JSON results")
    ap.add_argument("--compare", help="Compare against baseline JSON")
    ap.add_argument("--export-audio", help="Export comparison WAVs into this directory")
    ap.add_argument("--only", help="Comma-separated substring filter for config names")
    ap.add_argument("--extra-set", action="append", default=[], help="Extra key=val override for all configs")
    ap.add_argument("--inp-cache", default=str(CACHE / "bench_v6_inputs_cache.json"), help="Cache dry input scores")
    args = ap.parse_args()

    engine = Path(args.engine)
    items_all = build_testset(fast=False, seconds=12.0)
    judge = MultiJudge()

    # Score raw inputs (or load cached dry scores so iterations take ~25 s instead of 100 s!)
    dry_map = dict(items_all)
    inp_cache_p = Path(args.inp_cache) if args.inp_cache else None
    inp_rows: dict[str, dict] = {}
    if inp_cache_p and inp_cache_p.exists():
        cached = json.loads(inp_cache_p.read_text())
        if all(n in cached and "uv_hf_db" in cached[n] for n, _ in items_all):
            inp_rows = cached
    if not inp_rows:
        for name, x in items_all:
            inp_rows[name] = judge.score(x, None)
        if inp_cache_p:
            inp_cache_p.parent.mkdir(parents=True, exist_ok=True)
            inp_cache_p.write_text(json.dumps(inp_rows, indent=1))

    custom_names = [n for n, _ in items_all if n.startswith("custom:")]
    male_names = [n for n, _ in items_all if n.startswith("libri:") and inp_rows[n]["pf"] < 0.5]
    female_names = [n for n, _ in items_all if n.startswith("libri:") and inp_rows[n]["pf"] >= 0.5]
    if args.fast:
        male_names = male_names[:6]
        female_names = female_names[:6]
    active_names = set(custom_names + male_names + female_names)
    items = [(n, x) for n, x in items_all if n in active_names]
    print(f"Dataset: {len(custom_names)} custom, {len(male_names)} male LibriSpeech, {len(female_names)} female LibriSpeech")

    presets = get_presets(args.suite)
    if args.only:
        toks = [t.strip().lower() for t in args.only.split(",") if t.strip()]
        presets = {k: v for k, v in presets.items() if any(t in k.lower() for t in toks)}

    extra_overrides = {}
    for kv in args.extra_set:
        k, v = kv.split("=", 1)
        try:
            extra_overrides[k] = float(v)
        except ValueError:
            extra_overrides[k] = v

    summary: dict[str, dict] = {
        "Input (Male+Custom)": aggregate(inp_rows, custom_names + male_names, "fem"),
        "Input (Female)": aggregate(inp_rows, female_names, "masc"),
    }
    full_data: dict[str, dict] = {"_meta": {"engine": str(engine), "suite": args.suite, "fast": args.fast},
                                  "input": inp_rows, "summary": summary, "configs": {}}

    export_dir = Path(args.export_audio) if args.export_audio else None
    if export_dir:
        export_dir.mkdir(parents=True, exist_ok=True)
        # Export dry originals once
        for name in custom_names + male_names[:2] + female_names[:2]:
            safe = name.replace(":", "_")
            y = dry_map[name]
            sf.write(export_dir / f"{safe}__DRY.wav", y / max(1.0, float(np.max(np.abs(y)))), SR, subtype="PCM_16")

    for cname, cfg in presets.items():
        target = cfg["target"]
        eval_names = (custom_names + male_names) if target == "fem" else female_names
        # For RVC / MeanVC2, limit to 3 custom + 3 male / 4 female in fast mode so it finishes quickly
        if args.suite in ("rvc", "meanvc") or cname.startswith("RVC") or cname.startswith("MeanVC2"):
            eval_names = (custom_names + male_names[:3]) if target == "fem" else female_names[:4]
        eval_items = [(n, dry_map[n]) for n in eval_names]
        sets = dict(cfg["sets"])
        sets.update(extra_overrides)
        extra = cfg.get("extra", [])
        ll = bool(cfg.get("low_latency", False))
        seam_ms = float(cfg.get("seam_ms", 0.0))

        # Run engine across speakers (parallel for DSP/Hybrid, fewer workers for RVC/MeanVC2 ONNX to avoid thread contention)
        max_w = 2 if (cname.startswith("RVC") or cname.startswith("MeanVC2")) else min(8, os.cpu_count() or 4)
        def _job(it):
            nm, x = it
            y, meta = run_engine(engine, x, sets, extra_args=extra, low_latency=ll)
            return nm, y, meta

        with ThreadPoolExecutor(max_workers=max_w) as ex:
            outs = list(ex.map(_job, eval_items))

        rows: dict[str, dict] = {}
        for nm, y, meta in outs:
            if cname.startswith("RVC") and meta.get("backend") != "rvc":
                raise RuntimeError(f"Expected RVC backend for {cname}, got {meta.get('backend')!r} (model load failed!)")
            if cname.startswith("MeanVC2") and meta.get("backend") != "meanvc2":
                raise RuntimeError(f"Expected MeanVC2 backend for {cname}, got {meta.get('backend')!r} (model load failed!)")
            sc = judge.score(y, dry_map[nm], seam_ms=seam_ms)
            sc["rtf"] = float(meta.get("rtf", 0.0))
            sc["latency_ms"] = float(meta.get("latency_ms", 0.0))
            rows[nm] = sc
            if export_dir and (nm in custom_names or nm in male_names[:2] or nm in female_names[:2]):
                safe_n = nm.replace(":", "_")
                safe_c = re.sub(r"[^A-Za-z0-9._-]+", "_", cname).strip("_")
                pk = max(1.0, float(np.max(np.abs(y))))
                sf.write(export_dir / f"{safe_n}__{safe_c}.wav", y / pk, SR, subtype="PCM_16")

        full_data["configs"][cname] = rows
        summary[cname] = aggregate(rows, eval_names, target)

    cmp_summary = None
    if args.compare and Path(args.compare).exists():
        cmp_summary = json.loads(Path(args.compare).read_text()).get("summary")
    print_table(summary, cmp_summary)

    if args.json:
        Path(args.json).parent.mkdir(parents=True, exist_ok=True)
        Path(args.json).write_text(json.dumps(full_data, indent=1))


if __name__ == "__main__":
    main()
