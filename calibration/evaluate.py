"""Objective evaluation harness for voice-changer settings.

Metrics on converted speech (after a 4 s adaptation window):
  * P(female)  - ECAPA-TDNN gender classifier (JaesungHuh/voice-gender-classifier, VoxCeleb2)
  * UTMOS      - neural MOS predictor (naturalness proxy, 1..5)
These neural models are used for *evaluation only*; the voice changer itself is pure DSP.

Usage: python calibration/evaluate.py [--previews] [--configs NAME] [--json OUT]
Test set: custom recordings in calibration/recordings/*.mp3 plus Mini LibriSpeech dev-clean-2
(CC BY 4.0) speakers from ~/.cache/n3k0-calib/LibriSpeech/dev-clean-2 if present.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import subprocess
import sys
import tempfile
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

import numpy as np
import soundfile as sf
import torch

ROOT = Path(__file__).resolve().parent.parent
ENGINE = ROOT / ("voicechanger_engine.exe" if sys.platform == "win32" else "voicechanger_engine")
CACHE = Path.home() / ".cache" / "n3k0-calib"
SR = 48000
SKIP_S = 4.0

sys.path.insert(0, str(CACHE / "vgc"))


def load_any(path: Path, sr: int = SR) -> np.ndarray:
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", str(path), "-ac", "1", "-ar", str(sr), "-f", "f32le", "-"],
                         capture_output=True, check=True).stdout
    return np.frombuffer(raw, np.float32).copy()


def resample(x: np.ndarray, sr_in: int, sr_out: int) -> np.ndarray:
    import torchaudio.functional as AF
    return AF.resample(torch.from_numpy(x)[None], sr_in, sr_out)[0].numpy()


def build_testset(max_libri: int = 16, seconds: float = 14.0) -> list[tuple[str, np.ndarray]]:
    items = []
    for p in sorted((ROOT / "calibration" / "recordings").glob("*.mp3")):
        items.append((f"custom:{p.stem}", load_any(p)))
    libri = CACHE / "LibriSpeech" / "dev-clean-2"
    if libri.exists():
        for spk in sorted(p for p in libri.iterdir() if p.is_dir())[:max_libri * 2]:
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
            x = resample(x, 16000, SR)
            x *= 10 ** (-24 / 20) / (np.sqrt(np.mean(x ** 2)) + 1e-9)  # ~-24 dBFS RMS like a mic
            items.append((f"libri:{spk.name}", x.astype(np.float32)))
    return items


def run_engine(x: np.ndarray, sets: dict) -> np.ndarray:
    with tempfile.TemporaryDirectory() as td:
        fi, fo = os.path.join(td, "i.f32"), os.path.join(td, "o.f32")
        x.astype(np.float32).tofile(fi)
        cmd = [str(ENGINE), "--offline", fi, fo] + (["--low-latency", "1"] if os.environ.get("LOWLAT") else [])
        for k, v in sets.items():
            cmd += ["--set", f"{k}={v}"]
        r = subprocess.run(cmd, capture_output=True, text=True)
        if r.returncode != 0 or "WARN bad --set" in r.stderr:
            raise RuntimeError(r.stderr)
        lat_tok = next((kv.split("=")[1] for kv in r.stderr.split() if kv.startswith("latency_samples=")), None)
        if lat_tok is None:
            raise RuntimeError(f"Missing latency_samples in engine output:\n{r.stderr}")
        lat = int(lat_tok)
        y = np.fromfile(fo, dtype=np.float32)
    return y[lat:lat + len(x)]


class Judge:
    def __init__(self) -> None:
        from model import ECAPA_gender
        self.gender = ECAPA_gender.from_pretrained("JaesungHuh/voice-gender-classifier").eval()
        self.mos = torch.hub.load("tarepan/SpeechMOS:v1.2.0", "utmos22_strong", trust_repo=True).eval()

    @torch.no_grad()
    def score(self, x48: np.ndarray) -> tuple[float, float]:
        x = x48[int(SKIP_S * SR):]
        x16 = resample(x, SR, 16000)
        t = torch.from_numpy(x16)[None].float()
        logits = self.gender(t)
        pf = torch.softmax(logits, dim=1)[0, 1].item()
        mos = float(self.mos(t, 16000).item())
        return pf, mos


BASE_OFF = dict(intonation=1.0, warp=0.0, light=0.0, breath=0.0, fric=1.0)


def preset(name: str, **over) -> dict:
    p = {
        "light": dict(formant=1.08, pitch_mode=2, target_hz=155, max_st=6, body=-2, eq_pres=1,
                      eq_sib=0, eq_air=1, comp=0.4),
        "medium": dict(formant=1.13, pitch_mode=2, target_hz=180, max_st=8, body=-3, eq_pres=1.5,
                       eq_sib=-0.5, eq_air=1.5, comp=0.5),
        "strong": dict(formant=1.17, pitch_mode=2, target_hz=205, max_st=10, body=-4, eq_pres=2,
                       eq_sib=-1, eq_air=2, comp=0.55),
    }[name].copy()
    p.update(over)
    return p


def evaluate(configs: dict[str, dict | None], items, judge: Judge, previews: Path | None = None) -> dict:
    results: dict[str, dict] = {}
    for cname, sets in configs.items():
        def job(item):
            name, x = item
            return name, (x if sets is None else run_engine(x, sets))
        with ThreadPoolExecutor(max_workers=os.cpu_count() or 4) as ex:
            outs = list(ex.map(job, items))
        rows = {}
        for name, y in outs:
            pf, mos = judge.score(y)
            rows[name] = (pf, mos)
            if previews is not None and name.startswith("custom:"):
                previews.mkdir(parents=True, exist_ok=True)
                safe_c = re.sub(r"[^A-Za-z0-9._-]+", "_", cname).strip("_") or "config"
                sf.write(previews / f"{name[7:]}__{safe_c}.wav", y / max(1.0, np.max(np.abs(y))), SR, subtype="PCM_16")
        results[cname] = rows
    return results


def summarize(results: dict, input_rows: dict) -> None:
    groups = {
        "custom": [n for n in input_rows if n.startswith("custom:")],
        "male": [n for n in input_rows if n.startswith("libri:") and input_rows[n][0] < 0.5],
        "female": [n for n in input_rows if n.startswith("libri:") and input_rows[n][0] >= 0.5],
    }
    print(f"{'config':28s} | " + " | ".join(f"{g}: P(f)  MOS " for g in groups) + "| min P(f) male/custom")
    for cname, rows in results.items():
        cells = []
        for g, names in groups.items():
            if not names:
                cells.append(" " * 17)
                continue
            pf = np.mean([rows[n][0] for n in names])
            mos = np.mean([rows[n][1] for n in names])
            cells.append(f"{g}: {pf:5.2f} {mos:4.2f}")
        worst = min([rows[n][0] for n in groups["male"] + groups["custom"]] or [0])
        print(f"{cname:28s} | " + " | ".join(cells) + f" | {worst:.2f}")


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--previews", action="store_true")
    ap.add_argument("--configs", default="default")
    ap.add_argument("--json")
    args = ap.parse_args()
    items = build_testset()
    judge = Judge()
    import calibration_configs as CC  # noqa
    configs = getattr(CC, args.configs)
    inp = evaluate({"input": None}, items, judge)["input"]
    res = evaluate(configs, items, judge, ROOT / "calibration" / "previews" if args.previews else None)
    res = {"input": inp, **res}
    summarize(res, inp)
    for n, (pf, mos) in inp.items():
        if n.startswith("custom:"):
            print(f"  input {n}: P(female)={pf:.2f} MOS={mos:.2f}")
    if args.json:
        Path(args.json).write_text(json.dumps(res, indent=1))


if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parent))
    main()
